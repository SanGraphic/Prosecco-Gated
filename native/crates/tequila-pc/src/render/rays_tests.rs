//! The memory of structures and its books, sizes, and the programs that unpack geometry against what a processor makes of the same bytes.
//! (Builds and what rays hit: `structures_tests.rs`.)
use super::*;
use crate::render::testgpu::{Gpu, committed};

fn rays() -> Option<(Gpu, Rays)> {
    let gpu = Gpu::get()?;
    let rays = Rays::new(&gpu.device, &crate::render::mapper::Mapper::new(&gpu.device).unwrap()).expect("structures for rays");
    Some((gpu, rays))
}

#[test]
fn memory_goes_to_who_gives_it_back() {
    let Some((gpu, r)) = rays() else { return };
    let quiet = r.structures.bytes().0;
    let a = r.take(1000).unwrap();
    let b = r.take(300).unwrap();
    assert!(r.holds(a) && r.holds(b) && !r.holds(0) && !r.holds(a.wrapping_sub(1 << 40)));
    assert_eq!((a % ALIGN, b % ALIGN, r.at(a), r.at(b), r.at(a + 256)), (0, 0, Some((1000, None)), Some((300, None)), None));
    // It is dealt out again only when no list can use it any more.
    assert!(r.given_back(a, "") && !r.given_back(0x1234_5600, ""));
    assert_eq!(r.at(a), None);
    assert_ne!(r.take(1000).unwrap(), a);
    (0..=super::super::field::FRAMES).for_each(|_| r.frame());
    assert_eq!(r.take(1000).unwrap(), a);

    // A stretch the engine deals out: pieces are its own to give back, the whole is ours.
    let stretch = r.take_stretch(1 << 20).unwrap();
    assert_eq!(r.at(stretch), None);
    assert!(r.piece(stretch, 4096) && r.piece(stretch + 8192, 256) && !r.piece(0x7000, 16));
    assert_eq!(r.at(stretch + 8192), Some((256, None)));
    assert!(!r.given_back(stretch + 8192, ""), "the engine's books have to hear of it");
    assert_eq!(r.at(stretch + 8192), None);
    assert!(r.piece(stretch + 8192, 512));
    assert!(!r.given_back(stretch, ""), "its first piece");
    assert!(r.given_back(stretch, ""), "all of it");
    assert_eq!(r.at(stretch + 8192), None);

    for at in [b, a] {
        r.given_back(at, "");
    }
    (0..=super::super::field::FRAMES).for_each(|_| r.frame());
    // (The second thousand is still taken.)
    assert_eq!(r.structures.bytes().0, quiet + 1024, "{}", r.line());
    let said = gpu.complaints();
    assert!(said.is_empty(), "{}", said.join(" | "));
}

/// The API's description of a geometry of triangles with the engine's formats in it.
pub(super) fn triangles(formats: [u32; 2], counts: [u32; 2], numbers_at: u64, corners_at: u64, stride: u64) -> Geometry {
    let both = |a: [u32; 2]| u64::from(a[0]) | u64::from(a[1]) << 32;
    Geometry([1 << 32, 0, both(formats), both(counts), numbers_at, corners_at, stride])
}

#[test]
fn v713_ray_inputs_stop_at_unbacked_tail_until_mapped() {
    use crate::render::space::{Space, GRANULE, STEP};
    let Some(gpu) = Gpu::get() else { return };
    let space = Space::new(&gpu.device).expect("space");
    let base = 15 * STEP;
    space.back(base, GRANULE).expect("first tile");
    space.back(base + 2 * GRANULE, GRANULE).expect("separate tile");
    assert_ne!(space.va(base), 0);
    assert_eq!(space.backed_prefix(base + GRANULE - 4, 12), 4);
    assert_eq!(space.backed_prefix(base + GRANULE, 8), 0);
    assert_eq!(space.backed_prefix(base, u64::MAX), GRANULE);
    space.back(base + GRANULE, GRANULE).expect("remapped middle tile");
    assert_eq!(space.backed_prefix(base + GRANULE - 4, 12), 12);
    assert_eq!(space.backed_prefix(base, u64::MAX), 3 * GRANULE);
    assert_eq!(space.backed_prefix(u64::MAX, 8), 0);
    assert!(gpu.complaints().is_empty(), "{:?}", gpu.complaints());
}

#[test]
fn v713_geometry_handles_padding_packed_inputs_and_overflow() {
    let mut g = Geometry([0, 0, (FLOATS_3 as u64) << 32 | NUMBERS_16 as u64, 3 << 32 | 3, 0, 0, 32]);
    assert_eq!(g.checked_bytes(), Some([6, 76]));
    g.0[6] = 8;
    assert_eq!(g.checked_bytes(), None);
    g.0[2] = (u64::from(SMALL) << 32) | u64::from(PACKED);
    assert_eq!(g.checked_bytes(), Some([PACKED_HEAD + 4, 24]));
    let boxes = Geometry([1, 3, 0x1234, 32, 0, 0, 0]);
    assert_eq!(boxes.checked_bytes(), Some([0, 88]));
    assert_eq!(Geometry([1, u64::MAX, 1, 32, 0, 0, 0]).checked_bytes(), None);
}

#[test]
fn what_is_kept_beside_a_structure_follows_it() {
    let Some((_gpu, r)) = rays() else { return };
    let is = Built {
        flags: ALLOW_COMPACTION,
        sum: 7,
        small: false,
        compact_floor: 0,
        topology_hash: 0,
        refit_streak: 0,
        guarded_no_compact: false,
        build_gen: 0,
    };
    let (a, b) = (r.take(4096).unwrap(), r.take(4096).unwrap());
    // SAFETY: the mapping of the test's own.
    let place = |at: u64| unsafe { ((r.places.cpu + ((at - r.structures.va) / ALIGN * 4) as usize) as *const u32).read() };
    assert_eq!((place(a), r.beside(a)), (NOWHERE, None));
    let first = r.built(a, is, 5000, false);
    assert!(first != 0 && first != NOWHERE);
    assert_eq!((place(a), r.beside(a)), (first, Some(first.into())));
    assert_eq!(r.built(a, is, 4900, false), first, "the same place as long as it serves");
    // Fast-path updated() reuses storage for matching kind/metadata and keeps TLAS unpublished as geometry.
    assert_eq!(r.updated(a, is, 4900, false), first);
    let instances = r.updated(a, is, 8192, true);
    assert_eq!(place(a), NOWHERE);
    assert_eq!(r.updated(a, is, 8188, true), instances);
    let larger = r.updated(a, is, 16384, true);
    assert_ne!(larger, instances);
    assert_eq!(place(a), NOWHERE);
    assert_eq!(r.updated(a, is, 16384, false), larger);
    assert_eq!(place(a), larger);
    let more = r.built(a, is, 6000, false);
    assert_ne!(more, first);
    r.made_small(a, b);
    assert_eq!((place(b), r.beside(b), r.beside(a), r.at(b)), (more, Some(more.into()), None, Some((4096, Some(Built { small: true, ..is })))));
    // Built, with nothing kept: the list says so, for those who only ask whether there is a structure. Given back, it says there is none.
    assert_eq!((r.built(b, is, 0, false), place(b)), (NOWHERE, UNKEPT));
    // (Not before the card is through with the frames that name it.)
    r.given_back(b, "");
    for _ in 1..super::super::field::FRAMES {
        r.frame();
        assert_eq!(place(b), UNKEPT, "a list of instances on its way still finds it");
    }
    r.frame();
    assert_eq!(place(b), NOWHERE);
    // Pieces of the engine's stretch are dealt out again when it likes. One built at the same place meanwhile stays; one that lies over another
    // ends it at once.
    let stretch = r.take_stretch(1 << 20).unwrap();
    assert!(r.piece(stretch, 1024));
    r.built(stretch, is, 0, false);
    r.given_back(stretch, "");
    assert!(r.piece(stretch, 1024));
    assert_eq!(place(stretch), UNKEPT);
    r.built(stretch, is, 0, false);
    (0..=super::super::field::FRAMES).for_each(|_| r.frame());
    assert_eq!(place(stretch), UNKEPT, "the new one's");
    r.piece(stretch + 1024, 1024);
    r.built(stretch + 1024, is, 0, false);
    r.given_back(stretch + 1024, "");
    assert!(r.piece(stretch + 1536, 1024));
    assert_eq!((place(stretch), place(stretch + 1024)), (UNKEPT, NOWHERE));
    // A smaller same-start rebuild can be followed by a new tenant of the
    // tail before the old 4096-byte structure's retirement grace expires.
    for (i, compact) in [false, true].into_iter().enumerate() {
        let x = stretch + 0x10000 * (1 + i as u64);
        assert!(r.piece(x, 4096));
        r.built(x, is, 0, false);
        r.given_back(x, "");
        assert!(r.piece(x, 1024));
        if compact {
            let src = r.take(4096).unwrap();
            r.built(src, is, 1024, false);
            r.made_small(src, x);
        } else {
            r.built(x, is, 0, false);
        }
        let live = place(x);
        assert_ne!(live, NOWHERE);
        assert!(r.piece(x + 2048, 1024));
        assert_eq!(place(x), live, "a former tail cannot erase a live replacement");
        (0..=super::super::field::FRAMES).for_each(|_| r.frame());
        assert_eq!(place(x), live);
    }
    assert_eq!(r.built(0x1230_0000, is, 100, false), NOWHERE, "memory of somebody else");
}

#[test]
fn wave_d3_cached_unpacked_ibs_reuse_cap_trim_and_static_compact_budget() {
    assert_eq!(ib_cache_span_for(6144 << 20), 32 << 20);
    assert_eq!(ib_cache_span_for(8192 << 20), 128 << 20);
    let Some((gpu, r)) = rays() else { return };
    if cache_ib_on() {
        assert!(r.ib_cache_limit <= (128 << 20));
        let (a, b) = (r.take(4096).unwrap(), r.take(4096).unwrap());
        let key = (0x1000, 32, 64, false);
        let list_a = super::super::listing::number();
        let list_b = super::super::listing::number();
        let list_c = super::super::listing::number();
        let (va0, hit0) = r.cached_ib(a, 0, key, 256, false, list_a).unwrap();
        assert!(!hit0);
        assert_eq!(r.cached_ib(a, 0, key, 256, true, list_a), Some((va0, true)));
        let (va_b, hit_b) = r.cached_ib(a, 0, key, 256, true, list_b).unwrap();
        assert!(!hit_b && va_b != va0);
        ran(list_b);
        assert_eq!(r.cached_ib(a, 0, key, 256, true, list_c), Some((va_b, true)));
        let key2 = (0x2000, 32, 64, true);
        let (va2, hit2) = r.cached_ib(a, 0, key2, 256, true, list_c).unwrap();
        assert!(!hit2 && va2 != va_b);
        let is = Built {
            flags: ALLOW_UPDATE | ALLOW_COMPACTION,
            sum: 9,
            small: false,
            compact_floor: 0,
            refit_streak: 0,
            topology_hash: 0,
            guarded_no_compact: false,
            build_gen: 1,
        };
        r.built(a, is, 0, false);
        r.set_update_scratch(a, 512);
        r.made_small(a, b);
        assert_eq!(r.update_scratch(b), 512);
        ran(list_c);
        let list_d = super::super::listing::number();
        assert_eq!(r.cached_ib(b, 0, key2, 256, true, list_d), Some((va2, true)));
        r.clear_cached_ibs(b);
        let (_, hit_after_clear) = r.cached_ib(b, 0, key2, 256, true, list_d).unwrap();
        assert!(!hit_after_clear);
        assert!(r.given_back(a, "") && r.given_back(b, ""));
        (0..=super::super::field::FRAMES).for_each(|_| r.frame());
        assert_eq!(r.ib_cache.bytes().0, 0);
        let _ = r.trim_empties(std::time::Duration::ZERO);
    }
    // Budgeted static compact drain enforces count and byte caps without deadlocking on large items.
    for i in 0..10u64 {
        r.queue_static_compact(0x1000 + i * 256, 2 << 20, i + 1, i as u16);
    }
    (0..super::super::field::FRAMES).for_each(|_| r.frame());
    assert!(r.has_ready_static_compacts());
    let batch1 = r.take_ready_static_compacts_budgeted(8, 6 << 20);
    assert_eq!(batch1.len(), 3, "6 MiB byte budget drains 3 x 2 MiB items");
    assert!(r.has_ready_static_compacts());
    let batch2 = r.take_ready_static_compacts_budgeted(4, 64 << 20);
    assert_eq!(batch2.len(), 4, "count cap drains 4 items");
    let batch3 = r.take_ready_static_compacts_budgeted(0, 0);
    assert_eq!(batch3.len(), 3, "unbounded drains remaining 3 items");
    assert!(!r.has_ready_static_compacts());
    let said = gpu.complaints();
    assert!(said.is_empty(), "{}", said.join(" | "));
}

#[test]
fn a_structure_is_as_big_as_what_the_card_takes_for_it() {
    let Some((gpu, r)) = rays() else { return };
    let size = |g: &[Geometry], flags| {
        let of = Inputs::new(BOTTOM, flags, g.len() as u32, g.as_ptr() as u64);
        // SAFETY: a description and geometries of the test's.
        unsafe { r.sizes_of(std::ptr::from_ref(&of) as usize) }
    };
    let plain = triangles([NUMBERS_16, FLOATS_3], [300, 200], 0x10, 0x20, 12);
    let own = triangles([PACKED, SMALL], [300, 200], 0x10, 0x20, 0x8008);
    assert!(own.packed() && own.small() && own.turned() && own.stride() == 8 && own.triangles() == 100);
    let [result, notes, _] = size(&[plain], FAST_TRACE);
    assert!(result > 4096 && notes > 0 && result % ALIGN == 0, "{result} {notes}");
    assert_eq!(size(&[own], FAST_TRACE), size(&[plain], FAST_TRACE), "the engine's formats are a PC's when it is built");
    assert!(size(&[plain, plain], FAST_TRACE)[0] > result);
    assert_eq!(size(&[plain], FAST_TRACE | 0x100), size(&[plain], FAST_TRACE), "flags a PC does not have");
    // Descriptions behind a list of addresses.
    let list = [&raw const plain as u64, &raw const own as u64];
    let of = Inputs { layout: 1, ..Inputs::new(BOTTOM, 0, 2, list.as_ptr() as u64) };
    // SAFETY: as above.
    assert_eq!(unsafe { of.geometries() }, [plain, own]);
    let tops = Inputs::new(TOP, FAST_BUILD, 500, 0x1000);
    assert_eq!(tops.wanted(), FAST_TRACE);
    assert!(r.sizes(&tops, &[])[0] >= 64 * 500);
    // Numbers change from frame to frame, what it is made of does not.
    let sum = |g: Geometry, flags| Inputs::new(BOTTOM, flags, 1, 0).sum(&[g]);
    let mut moved = plain;
    moved.0[5] += 512;
    assert_eq!(sum(plain, 1), sum(moved, 1));
    moved.0[3] += 3;
    assert!(sum(plain, 1) != sum(moved, 1) && sum(plain, 1) != sum(plain, 5));
    let said = gpu.complaints();
    assert!(said.is_empty(), "{}", said.join(" | "));
}

/// Numbers that look like chance and are the same every time.
fn chance(seed: &mut u64) -> u32 {
    *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    (*seed >> 33) as u32
}

/// Runs one of the programs over bytes: its constants, how many groups, how many words it writes.
fn run(gpu: &Gpu, r: &Rays, which: Program, source: &[u8], words: &[u32], groups: u32, out: usize) -> Vec<u32> {
    let from = committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, source.len() as u64 + 16, D3D12_RESOURCE_FLAG_NONE);
    let to = own_buffer(&gpu.device, 4 * out as u64 + 256).unwrap();
    gpu.write_buffer(&from, 0, source);
    // SAFETY: buffers of the test's; a program of ours, with its parameters.
    gpu.run(|l| unsafe {
        l.SetComputeRootSignature(&r.signature);
        l.SetPipelineState(r.program(which));
        l.SetComputeRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
        l.SetComputeRootShaderResourceView(1, from.GetGPUVirtualAddress());
        l.SetComputeRootShaderResourceView(2, from.GetGPUVirtualAddress());
        l.SetComputeRootUnorderedAccessView(3, to.GetGPUVirtualAddress());
        l.Dispatch(groups, 1, 1);
    });
    gpu.read_buffer(&to, 0, 4 * out as u64).chunks(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect()
}

/// A packed buffer as the processor reads it, from what the console's format is: three corners a triangle.
fn unpacked(bytes: &[u8], count: u32, most: u32, turned: bool) -> Vec<u16> {
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let (blocks, described) = ((word(0) & 0x1ffff) as usize, word(4));
    let (list, numbers) = (12 + 16 * blocks, 12 + 16 * blocks + 4 * described as usize);
    (0..count)
        .flat_map(|t| {
            if t >= described {
                return [0; 3];
            }
            let w = word(list + 4 * t as usize);
            let block = (w >> 21) as usize;
            if block >= blocks {
                return [0; 3];
            }
            let record = 12 + 16 * block;
            let first = ((word(record) >> 14 & 1) << 16 | word(record + 4) & 0xffff) as usize;
            let mut c = [0, 7, 14].map(|shift| {
                let at = numbers + 2 * (first + (w >> shift & 0x7f) as usize);
                u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
            });
            if turned {
                c.swap(0, 2);
            }
            if c.iter().any(|&c| u32::from(c) >= most) { [0; 3] } else { c }
        })
        .collect()
}

#[test]
fn packed_triangles_come_out_as_they_were_put_in() {
    let Some((gpu, r)) = rays() else { return };
    let mut seed = 7;
    for (blocks, described, count, turned, shift) in [(3u32, 77u32, 77u32, false, 0usize), (9, 1001, 1001, true, 12), (2, 20, 31, false, 4), (3, 77, 13, false, 4), (300, 5000, 5000, false, 8), (0, 0, 5, true, 0)] {
        // Each block has places for 128 numbers; one of them lies past 65,536.
        let numbers = if blocks == 300 { 70_000 } else { 128 * blocks.max(1) };
        let mut bytes = vec![0u8; shift];
        let mut words = vec![blocks | 0xabc << 17, described, chance(&mut seed)];
        for b in 0..blocks {
            let first = if b == 299 { 66_000 } else { 128 * b };
            words.extend([(first >> 16) << 14 | 0x3fff, first & 0xffff | 0x7777 << 16, chance(&mut seed), chance(&mut seed)]);
        }
        for t in 0..described {
            // (One triangle names a block that is not there.)
            let block = if t == 3 { 2047 } else { chance(&mut seed) % blocks };
            words.push((0..3).fold(block << 21, |w, i| w | (chance(&mut seed) & 0x7f) << (7 * i)));
        }
        bytes.extend(words.iter().flat_map(|w| w.to_le_bytes()));
        bytes.extend((0..numbers).flat_map(|_| ((chance(&mut seed) % 2000) as u16).to_le_bytes()));
        bytes.resize(bytes.len().next_multiple_of(4), 0);
        let most = 1990;
        let want = unpacked(&bytes[shift..], count, most, turned);
        let out = 3 * count.div_ceil(2) as usize;
        let constants = [count, shift as u32, bytes.len() as u32, most, u32::from(turned)];
        let got: Vec<u16> = run(&gpu, &r, Program::Triangles, &bytes, &constants, count.div_ceil(128), out).iter().flat_map(|w| [*w as u16, (*w >> 16) as u16]).collect();
        assert!(got[..want.len()] == want, "{blocks} blocks, {described} triangles");
        // The bytes end early: nothing is read behind them, and what is missing is nothing.
        let end = (shift + 12 + 16 * blocks as usize + 4 * described as usize) as u32;
        let none = run(&gpu, &r, Program::Triangles, &bytes, &[count, shift as u32, end, most, 0], count.div_ceil(128), out);
        assert!(none.iter().all(|&w| w == 0));
    }
    let said = gpu.complaints();
    assert!(said.is_empty(), "{}", said.join(" | "));
}

#[test]
fn small_corners_come_out_where_they_were() {
    let Some((gpu, r)) = rays() else { return };
    let mut seed = 11;
    for (order, stride, shift) in [(0u32, 8usize, 0usize), (1, 8, 4), (2, 12, 8), (77, 20, 12)] {
        let (begin, step) = ([-100.5f32, 20.25, 3.0], [1.0f32 / 1024.0, 0.5, 0.125]);
        let count = 150;
        let mut bytes = vec![0u8; shift];
        let head = [begin[0].to_bits(), begin[1].to_bits(), begin[2].to_bits(), order, step[0].to_bits(), step[1].to_bits(), step[2].to_bits(), 9];
        bytes.extend(head.iter().flat_map(|w| w.to_le_bytes()));
        let mut want = Vec::new();
        for _ in 0..count {
            let n = [chance(&mut seed) >> 8 & 0xff_ffff, chance(&mut seed) & 0xff_ffff, chance(&mut seed) & 0xffff];
            let at = bytes.len();
            bytes.extend((n[0] << 8 | n[1] & 0xff).to_le_bytes());
            bytes.extend((n[2] << 16 | n[1] >> 8).to_le_bytes());
            bytes.resize(at + stride, 0xcc);
            let p: [f32; 3] = std::array::from_fn(|i| n[i] as f32 * step[i] + begin[i]);
            want.extend(match order {
                0 => [p[2], p[1], p[0]],
                1 => [p[1], p[2], p[0]],
                _ => p,
            });
        }
        let got = run(&gpu, &r, Program::Corners, &bytes, &[count, shift as u32, bytes.len() as u32, stride as u32, 0], count.div_ceil(64), want.len());
        for (i, (got, want)) in got.iter().map(|&w| f32::from_bits(w)).zip(&want).enumerate() {
            assert!((got - want).abs() <= want.abs() * 1e-6, "number {i} of order {order}: {got} is not {want}");
        }
    }
    // What is no number, or nowhere near a world, is none, whole.
    let head = [0f32.to_bits(), f32::NAN.to_bits(), 0, 2, 1f32.to_bits(), 1f32.to_bits(), 1f32.to_bits(), 0];
    let bytes: Vec<u8> = head.iter().chain(&[0u32, 0]).flat_map(|w| w.to_le_bytes()).collect();
    let got = run(&gpu, &r, Program::Corners, &bytes, &[1, 0, bytes.len() as u32, 8, 0], 1, 3);
    assert!(got.iter().all(|&w| f32::from_bits(w).is_nan()), "{got:x?}");
    let said = gpu.complaints();
    assert!(said.is_empty(), "{}", said.join(" | "));
}

/// Every narrowed AS barrier helper must execute with zero D3D12-Debug complaints on BOTH Direct and Compute command lists.
#[test]
fn narrowed_as_barriers_are_d3d12_valid_on_direct_and_compute_lists() {
    let Some(gpu) = Gpu::get() else { return };
    let src = own_buffer(&gpu.device, 256).unwrap();
    let dst = own_buffer(&gpu.device, 256).unwrap();
    // 1. Direct command list (with real copy work between barriers so D3D12 does not emit a barrier-only list warning).
    gpu.run(|l| unsafe {
        before_unpack(l);
        l.CopyBufferRegion(&dst, 0, &src, 0, 16);
        before_build(l);
        l.CopyBufferRegion(&dst, 16, &src, 16, 16);
        after_build(l, false, false);
        after_build(l, true, false);
        after_build(l, false, true);
        after_build(l, true, true);
        l.CopyBufferRegion(&dst, 32, &src, 32, 16);
        after_postbuild_copy(l);
        before_compact(l);
        l.CopyBufferRegion(&dst, 48, &src, 48, 16);
        after_compact(l);
    });
    // 2. Async Compute command list (must never emit ALL_SHADING or graphics-only sync bits).
    unsafe {
        let qdesc = D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COMPUTE, ..Default::default() };
        let queue: ID3D12CommandQueue = gpu.device.CreateCommandQueue(&qdesc).unwrap();
        let alloc: ID3D12CommandAllocator = gpu.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COMPUTE).unwrap();
        let list: ID3D12GraphicsCommandList7 = gpu.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COMPUTE, &alloc, None).unwrap();
        before_unpack(&list);
        list.CopyBufferRegion(&dst, 64, &src, 64, 16);
        before_build(&list);
        list.CopyBufferRegion(&dst, 80, &src, 80, 16);
        after_build(&list, false, false);
        after_build(&list, true, false);
        after_build(&list, false, true);
        after_build(&list, true, true);
        list.CopyBufferRegion(&dst, 96, &src, 96, 16);
        after_postbuild_copy(&list);
        before_compact(&list);
        list.CopyBufferRegion(&dst, 112, &src, 112, 16);
        after_compact(&list);
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
        let fence: ID3D12Fence = gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        queue.Signal(&fence, 1).unwrap();
        fence.SetEventOnCompletion(1, Default::default()).unwrap();
    }
    let said = gpu.complaints();
    assert!(said.is_empty(), "{}", said.join(" | "));
}

#[test]
fn wave_d35_hf29_fast_trace_vs_fast_build_prebuild_and_d3d12_validity() {
    // V4.1: `PROSECCO_HF29_FAST_TRACE` is strictly opt-in OFF (default 0x9/0x29 FAST_BUILD).
    assert!(!hf29_fast_trace_from(None));
    assert!(!hf29_fast_trace_from(Some("")));
    assert!(!hf29_fast_trace_from(Some("0")));
    assert!(!hf29_fast_trace_from(Some("off")));
    assert!(hf29_fast_trace_from(Some("1")));
    assert!(hf29_fast_trace_from(Some("on")));
    assert!(hf29_fast_trace_from(Some("TRUE")));
    assert!(hf29_fast_trace_from(Some("yes")));

    // V4.1: adaptive refit period is 64f healthy, 128f under cliff/over-physical pressure, env overrides verbatim.
    assert_eq!(hf29_refit_period_for(0, 0, None), 64);
    assert_eq!(hf29_refit_period_for(5200 << 20, 5920 << 20, None), 64);
    assert_eq!(hf29_refit_period_for(5759 << 20, 5920 << 20, None), 64);
    assert_eq!(hf29_refit_period_for(5760 << 20, 5920 << 20, None), 128);
    assert_eq!(hf29_refit_period_for(6050 << 20, 5920 << 20, None), 128);
    assert_eq!(hf29_refit_period_for(7840 << 20, 8000 << 20, None), 128);
    assert_eq!(hf29_refit_period_for(5200 << 20, 5920 << 20, Some(32)), 32);
    assert_eq!(hf29_refit_period_for(6050 << 20, 5920 << 20, Some(16)), 16);

    assert_eq!(hf29_smart_flags_with(true, BOTTOM, 0xb, false, true, true), ALLOW_UPDATE | FAST_TRACE);
    assert_eq!(hf29_smart_flags_with(true, BOTTOM, 0xb, true, true, true), ALLOW_UPDATE | FAST_TRACE | PERFORM_UPDATE);
    assert_eq!(hf29_smart_flags_with(true, BOTTOM, 0xb, false, true, false), ALLOW_UPDATE | FAST_BUILD);
    assert_eq!(hf29_smart_flags_with(true, BOTTOM, 0xb, true, true, false), ALLOW_UPDATE | FAST_BUILD | PERFORM_UPDATE);
    let Some((gpu, r)) = rays() else { return };
    for tris in [100u32, 1000, 5000, 20_000] {
        let g = triangles([NUMBERS_16, FLOATS_3], [tris * 3, tris + 2], 0x10, 0x20, 12);
        let of = Inputs::new(BOTTOM, 0, 1, 0);
        let s_0x9 = r.raw_sizes_with_flags(&of, &[g], ALLOW_UPDATE | FAST_BUILD);
        let s_0x5 = r.raw_sizes_with_flags(&of, &[g], ALLOW_UPDATE | FAST_TRACE);
        assert!(s_0x5[0] > 0 && s_0x5[1] > 0 && s_0x5[2] > 0);
        assert!(s_0x9[0] > 0 && s_0x9[1] > 0 && s_0x9[2] > 0);
    }
    let said = gpu.complaints();
    assert!(said.is_empty(), "{}", said.join(" | "));
}
