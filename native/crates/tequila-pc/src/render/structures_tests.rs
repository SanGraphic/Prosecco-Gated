//! Structures from the engine's records to what rays hit in them: built, brought up to date, made smaller, traced, and the corners of what was
//! hit looked up.
use super::super::super::rays::{ALLOW_COMPACTION, ALLOW_UPDATE, Inputs, TOP};
use super::super::super::records;
use super::*;

const TRACES: u64 = 0x7ace;
/// A ray for each of eight places along x, two apart. For each: how far away it hit and what (a hundred numbers of instances, geometries and
/// triangles), and the hit triangle's corners as they are kept in the pool.
const RAYS: &str = "
    RaytracingAccelerationStructure scene : register(t248, space1);
    RWByteAddressBuffer places : register(u248, space1);
    RWByteAddressBuffer pool : register(u254, space1);
    RWByteAddressBuffer o : register(u4, space1);
    [numthreads(8, 1, 1)] void main(uint n : SV_DispatchThreadID) {
        RayDesc ray;
        ray.Origin = float3(2 * n + 0.25, 0.25, -10);
        ray.Direction = float3(0, 0, 1);
        ray.TMin = 0;
        ray.TMax = 1000;
        RayQuery<RAY_FLAG_FORCE_OPAQUE> q;
        q.TraceRayInline(scene, 0, 0xff, ray);
        q.Proceed();
        uint2 hit = 0;
        float3 corner[3] = { float3(0, 0, 0), float3(0, 0, 0), float3(0, 0, 0) };
        uint all = 0;
        if (q.CommittedStatus() == COMMITTED_TRIANGLE_HIT) {
            uint g = q.CommittedGeometryIndex(), t = q.CommittedPrimitiveIndex();
            hit = uint2(asuint(q.CommittedRayT()), q.CommittedInstanceID() * 10000 + g * 100 + t);
            uint at = places.Load(4 * q.CommittedInstanceIndex());
            if (at == 0xffffffff) all = 0xffffffff;
            else {
                uint count = pool.Load(at), first = pool.Load(at + 4 + 4 * g);
                all = pool.Load(at + 4 + 4 * count);
                for (uint c = 0; c < 3; ++c) corner[c] = asfloat(pool.Load3(at + 4 * (count + 2) + 36 * (first + t) + 12 * c));
            }
        }
        o.Store2(48 * n, hit);
        o.Store(48 * n + 8, all);
        for (uint c = 0; c < 3; ++c) o.Store3(48 * n + 12 + 12 * c, asuint(corner[c]));
    }";

#[derive(Debug, PartialEq, Clone, Copy)]
struct Hit {
    far: f32,
    what: u32,
    all: u32,
    corners: [[f32; 3]; 3],
}
const MISS: Hit = Hit { far: 0.0, what: 0, all: 0, corners: [[0.0; 3]; 3] };

/// Where the test has its things, behind [`HIGH`].
const INSTANCES: u64 = HIGH + 0x4000;
const SIZES: u64 = RESULTS + 0x4000;

struct Scene {
    d: Desk,
    program: usize,
}

impl Scene {
    fn new() -> Option<Scene> {
        let code = compiled("cs_6_6", RAYS)?;
        let data = Data {
            stage: COMPUTE,
            roots: [vec![], vec![248], vec![ROOT_UAV, 248, 254]],
            raw_srvs: vec![[248, u32::from(TABLE_A), 1, 1]],
            ..Data::default()
        };
        let object = Object { programs: vec![(5, TRACES)], parts: vec![] };
        let mut d = Desk::new("rays", &[(TRACES, 3, 0, data.written(), code)], &[object])?;
        let table = d.layout(2, &[(3, 1)], &[], &[]);
        let program = d.m.take(0x130);
        put(program + 0x108, [0xffu8, 0xff, TABLE_A, 0xff]);
        put(program + 0xe8 + 16, table);
        put(program + 0x10e, [CONSTANTS, 1]);
        put(program + 0x112, [ROOT_UAV, 1]);
        put(program + 0x120, 1usize);
        d.set(at::PROGRAM, program);
        let (_, _, _, unordered) = Pipe::Compute.values();
        d.set(unordered, RESULTS);
        Some(Scene { d, program })
    }

    /// A geometry of triangles in the engine's own words.
    fn geometry(&self, formats: [u32; 2], counts: [u32; 2], transform: u64, numbers_at: u64, corners_at: u64, stride: u64) -> [u64; 7] {
        let both = |a: [u32; 2]| u64::from(a[0]) | u64::from(a[1]) << 32;
        [1 << 32, transform, both(formats), both(counts), numbers_at, corners_at, stride]
    }

    /// The engine's record of a structure, and memory for it as the engine takes it.
    fn record(&mut self, flags: u32, geometries: &[[u64; 7]], size_to: usize) -> (usize, u64) {
        let list = self.d.m.take(56 * geometries.len());
        geometries.iter().enumerate().for_each(|(i, g)| put(list + 56 * i, *g));
        self.record_of(Inputs::new(1, flags, geometries.len() as u32, list as u64), size_to)
    }

    fn record_of(&mut self, of: Inputs, size_to: usize) -> (usize, u64) {
        let record = self.d.m.take(0x40);
        put(record + 0x20, size_to);
        put(record + 0x28, of);
        // SAFETY: what was just written.
        let sizes = unsafe { self.d.r.rays.sizes_of(record + 0x28) };
        put(record, sizes);
        (record, self.d.r.rays.take(sizes[0]).expect("memory for a structure"))
    }

    /// A buffer of the engine's that takes a size.
    fn size_object(&mut self, at: u64) -> usize {
        let object = self.d.m.take(0x40);
        put(object + 0x38, at);
        object
    }

    /// Instances (an identity moved along x, its number, its structure) and a structure of them, bound to the program.
    fn top(&mut self, instances: &[(f32, u32, u64)]) {
        for (i, &(x, number, of)) in instances.iter().enumerate() {
            let rows = [1.0, 0.0, 0.0, x, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0].map(f32::to_bits);
            let mut words = rows.to_vec();
            words.extend([number | 0xff << 24, 0, of as u32, (of >> 32) as u32]);
            self.d.write(INSTANCES + 64 * i as u64, &words);
        }
        let (record, to) = self.record_of(Inputs::new(TOP, 8, instances.len() as u32, INSTANCES), 0);
        // SAFETY: records of the test's.
        unsafe { self.d.rec.build(&[record], &[to], &[]) };
        self.show(to);
    }

    /// The view of a structure, bound to the program.
    fn show(&mut self, at: u64) {
        let mut desc = [0u32; 10];
        (desc[1], desc[4], desc[5]) = (11, at as u32, (at >> 32) as u32);
        let words = records::of_object(false, Name::default(), Some(&desc), records::NOWHERE).expect("a view of a structure");
        assert_eq!(records::structure_of(&words), Some(at));
        let record = self.d.m.of(words);
        self.d.bind(0, 3, record);
        self.d.raise(engine::DISPATCH_MASK);
    }

    fn hits(&mut self) -> Vec<Hit> {
        // SAFETY: the context is as the engine leaves it before a dispatch, and this is its thread.
        unsafe { self.d.rec.dispatch([1, 1, 1], None) };
        let float = |w: &u32| f32::from_bits(*w);
        let hit = |w: &[u32]| Hit { far: float(&w[0]), what: w[1], all: w[2], corners: std::array::from_fn(|c| std::array::from_fn(|i| float(&w[3 + 3 * c + i]))) };
        self.d.results(96).chunks(12).map(hit).collect()
    }
}

/// A triangle over the first ray's place, `x` to the right, `z` away, with its corners in this order.
fn corners(x: f32, z: f32) -> [[f32; 3]; 3] {
    [[x, 0.0, z], [x + 1.0, 0.0, z], [x, 1.0, z]]
}
fn hit(what: u32, z: f32, all: u32, x: f32) -> Hit {
    Hit { far: z + 10.0, what, all, corners: corners(x, z) }
}

/// Builds that end with their list run beside the ones that follow. By then the card may have other corners where they were, and the instances may
/// be others: they are of what was there when the engine asked for them.
#[test]
fn builds_beside_the_graphics_queue_are_of_what_was_there() {
    let Some(mut s) = Scene::new() else { return };
    let floats = |c: [[f32; 3]; 3]| c.iter().flatten().map(|f| f.to_bits()).collect::<Vec<_>>();
    let counts = |s: &Scene| {
        let c = &s.d.r.rays.counts;
        [&c.apart, &c.in_line, &c.copied].map(|c| c.load(Relaxed))
    };
    let (plain, numbers) = (HIGH + 0x100, HIGH + 0x400);
    s.d.write(plain, &floats(corners(0.0, 5.0)));
    s.d.write(numbers, &[1 << 16, 2]);
    let one = s.geometry([57, 6], [3, 3], 0, numbers, plain, 12);
    let size = s.size_object(SIZES);
    let (a, a_at) = s.record(ALLOW_UPDATE | ALLOW_COMPACTION | 4, &[one], size);
    let space = s.d.r.clone();
    let spoils = move |words: Vec<u32>, at: u64| -> Option<Box<dyn FnOnce() + Send>> {
        let r = space.clone();
        // SAFETY: the test's own words, in memory it holds.
        Some(Box::new(move || unsafe { r.space.write(at, words.as_ptr().cast(), 4 * words.len() as u64) }.expect("written")))
    };

    // Of geometry: the corners are elsewhere before the builds run.
    s.d.ran.lock().unwrap().meanwhile = spoils(floats(corners(2.0, 9.0)), plain);
    // SAFETY: records of the test's.
    unsafe { s.d.rec.build(&[a], &[a_at], &[0]) };
    s.d.rec.end();
    assert!(s.d.ran.lock().unwrap().meanwhile.is_none(), "the builds ran in the list itself");
    // (Three numbers of two bytes, and three corners.)
    assert_eq!(counts(&s), [1, 0, 6 + 36]);
    // Of instances, in another list; and one that is used in the list it is asked for in is built there.
    let away: Vec<u32> = [1.0f32, 0.0, 0.0, 6.0].map(f32::to_bits).to_vec();
    s.d.ran.lock().unwrap().meanwhile = spoils(away, INSTANCES);
    s.top(&[(0.0, 1, a_at)]);
    s.d.rec.end();
    assert_eq!(counts(&s)[..2], [2, 0]);
    let of = |got: Vec<Hit>| [(got[0].far, got[0].what), (got[1].far, got[1].what)];
    assert_eq!(of(s.hits()), [(15.0, 10000), (0.0, 0)]);
    assert!(s.d.memory(SIZES, 1)[0] > 0x40, "its smaller size");
    // What lies there by now, built where it is used.
    // SAFETY: as above.
    unsafe { s.d.rec.build(&[a], &[a_at], &[1]) };
    s.top(&[(0.0, 2, a_at)]);
    assert_eq!(of(s.hits()), [(0.0, 0), (19.0, 20000)]);
    assert_eq!(counts(&s)[..2], [2, 1]);
    // Without a list to run beside the others they stay in their own.
    // SAFETY: as above.
    unsafe { s.d.rec.build(&[a], &[a_at], &[1]) };
    s.d.ran.lock().unwrap().refuse_next = true;
    s.d.rec.end();
    assert_eq!(counts(&s)[..2], [2, 2]);
    s.d.r.whys.lock().unwrap().clear();
    s.d.rec.segment();
    s.d.quiet();
}

#[test]
fn rays_hit_what_the_engine_described() {
    exercise_rebuild_and_compaction(4, false);
}

#[test]
fn hf29_fast_build_moved_vertices_and_compacted_update() {
    exercise_rebuild_and_compaction(8, false);
}

/// Reproduce the command shapes seen together in the stress log. Synthetic
/// geometry only. Validate both the ray hits and the renderer's retained corners.
#[test]
fn hf29_engine_order_mixed_28_update_and_6_new() {
    let Some(mut s) = Scene::new() else { return };
    s.d.ran.lock().unwrap().engine_order = true;
    let flags = ALLOW_UPDATE | ALLOW_COMPACTION | 8;
    let guarded = s.d.r.rays.guarded(&Inputs::new(1, flags, 28, 0));
    let plain = HIGH + 0x100;
    let positions = |x: f32, z: f32| corners(x, z).into_iter().flatten().map(f32::to_bits).collect::<Vec<_>>();
    let mut parts = Vec::new();
    let indices = HIGH + 0x3000;
    s.d.write(indices, &[1 << 16, 2]);
    for i in 0..34 {
        let at = plain + i * 64;
        s.d.write(at, &positions(2.0 * i as f32, 5.0));
        parts.push(s.geometry([57, 6], [3, 3], 0, indices, at, 12));
    }
    let (old, a) = s.record(flags, &parts[..28], 0);
    let (fresh, b) = s.record(flags, &parts[28..], 0);
    // SAFETY: the records and inputs belong to the scene and stay alive.
    unsafe { s.d.rec.build(&[old], &[a], &[0]) };
    s.top(&[(0.0, 1, a)]);
    assert_eq!(s.hits()[0], hit(10000, 5.0, 28, 0.0));
    for i in 0..16 {
        let z = 6.0 + (i % 4) as f32;
        s.d.write(plain, &positions(0.0, z));
        s.d.write(plain + 28 * 64, &positions(2.0, 2.0));
        // SAFETY: each previous dispatch has completed and owns no further reads.
        unsafe { s.d.rec.build(&[old, fresh], &[a, b], &[1, 0]) };
        s.top(&[(0.0, 1, a), (0.0, 2, b)]);
        let hits = s.hits();
        assert_eq!(hits[0], hit(10000, z, 28, 0.0));
        assert_eq!(hits[1], hit(20000, 2.0, 6, 2.0));
        assert_eq!(hits[2], hit(10200, 5.0, 28, 4.0));
    }
    let counts = &s.d.r.rays.counts;
    assert_eq!(counts.apart.load(Relaxed), 0);
    if guarded {
        if crate::render::rays::smart_refit_on() {
            assert_eq!(counts.hf29_compact_updates.load(Relaxed), 16);
            assert_eq!(counts.hf29_rebuilds.load(Relaxed), 0);
        } else {
            assert_eq!(counts.hf29_rebuilds.load(Relaxed), 16);
        }
    }
    s.d.rec.segment();
    s.d.quiet();
}

#[test]
fn shared_packed_inputs_follow_refits_and_same_address_rebuilds() {
    let Some(mut s) = Scene::new() else { return };
    let (plain, packed) = (HIGH + 0x100, HIGH + 0x404);
    let g = s.geometry([53, 6], [3, 6], 0, packed, plain, 12);
    let [(a, left), (b, right)] = std::array::from_fn(|_| s.record(ALLOW_UPDATE | 4, &[g], 0));
    for frame in 0..4 {
        let z = 3.0 + frame as f32;
        let vertices = [corners(0.0, z), corners(0.0, z + 8.0)].concat();
        s.d.write(plain, &vertices.iter().flatten().map(|f| f.to_bits()).collect::<Vec<_>>());
        let first = if frame < 2 { 0 } else { 3 };
        s.d.write(packed, &[1, 1, 0, 0, 0, 0, 0, 1 << 7 | 2 << 14, first | (first + 1) << 16, first + 2]);
        // SAFETY: two distinct destinations, sharing the test's input ranges.
        unsafe {
            if frame % 2 == 0 {
                s.d.rec.unpack(&[left, right], &[a, b]);
            } else {
                s.d.rec.build(&[a, b], &[left, right], &[1, 1]);
            }
        }
        s.top(&[(0.0, 1, left), (2.0, 2, right)]);
        let expected = if frame < 2 { z } else { z + 8.0 };
        assert_eq!(s.hits()[..3], [hit(10000, expected, 1, 0.0), hit(20000, expected, 1, 0.0), MISS]);
        s.d.rec.end();
    }
    let c = &s.d.r.rays.counts;
    let sharing = crate::render::rays::rt_opt();
    let cache_ib = crate::render::rays::cache_ib_on();
    assert_eq!(c.unpacked.load(Relaxed), if sharing || cache_ib { 4 } else { 8 });
    assert_eq!(
        c.indices_reused.each_ref().map(|n| n.load(Relaxed)),
        if sharing { [2, if cache_ib { 0 } else { 2 }] } else { [0, 0] }
    );
    assert_eq!(c.repeated_files.load(Relaxed), 2);
    assert_eq!(c.updated.load(Relaxed), 4);
    if crate::render::recorder::structures::beside_on() {
        assert_eq!(c.copied.load(Relaxed), 72 * if sharing { 4 } else { 8 });
    }
    s.d.rec.segment();
    s.d.quiet();
}

#[test]
fn wave_d29_hf29_smart_refit_and_static_file_compaction() {
    let Some(mut s) = Scene::new() else { return };
    let floats = |c: &[[f32; 3]]| c.iter().flatten().map(|f| f.to_bits()).collect::<Vec<_>>();
    let stats0 = crate::render::rays::rt_pool_stats();

    // Part A: Dynamic HF29 `0xb` build -> `0x9` initial -> `0x29` refits -> periodic clean full rebuild.
    let (plain, numbers) = (HIGH + 0x100, HIGH + 0x400);
    s.d.write(plain, &floats(&corners(0.0, 5.0)));
    s.d.write(numbers, &[1 << 16, 2]);
    let one = s.geometry([57, 6], [3, 3], 0, numbers, plain, 12);
    let dyn_flags = ALLOW_UPDATE | ALLOW_COMPACTION | 8;
    let guarded = s.d.r.rays.guarded(&Inputs::new(1, dyn_flags, 1, 0));
    let smart = crate::render::rays::smart_refit_on();
    let (dyn_rec, dyn_va) = s.record(dyn_flags, &[one], 0);
    // SAFETY: valid test record and destination VA.
    unsafe { s.d.rec.build(&[dyn_rec], &[dyn_va], &[0]) };
    s.top(&[(0.0, 1, dyn_va)]);
    assert_eq!(s.hits()[0], hit(10000, 5.0, 1, 0.0));
    if guarded && smart {
        let initial = s.d.r.rays.at(dyn_va).unwrap().1.unwrap();
        let expected_flags = if crate::render::rays::hf29_fast_trace_on() { ALLOW_UPDATE | 4 } else { ALLOW_UPDATE | 8 };
        assert_eq!(initial.flags, expected_flags);
        assert_eq!(initial.refit_streak, 0);

        let period = crate::render::rays::hf29_refit_period();
        for step in 1..=period {
            let z = 5.0 + 0.01 * f32::from(step);
            if step == 1 || step == period {
                s.d.rec.end();
                s.d.write(plain, &floats(&corners(0.0, z)));
            }
            // SAFETY: valid test record and synchronized vertex data.
            unsafe { s.d.rec.build(&[dyn_rec], &[dyn_va], &[1]) };
            let built = s.d.r.rays.at(dyn_va).unwrap().1.unwrap();
            assert_eq!(built.refit_streak, step);
            if step == 1 || step == period {
                s.top(&[(0.0, 1, dyn_va)]);
                assert_eq!(s.hits()[0], hit(10000, z, 1, 0.0));
            }
        }
        // One more update after `period` triggers periodic clean full rebuild and resets `refit_streak = 0`.
        let z_rebuild = 6.5;
        s.d.rec.end();
        s.d.write(plain, &floats(&corners(0.0, z_rebuild)));
        // SAFETY: valid test record.
        unsafe { s.d.rec.build(&[dyn_rec], &[dyn_va], &[1]) };
        let rebuilt = s.d.r.rays.at(dyn_va).unwrap().1.unwrap();
        assert_eq!(rebuilt.refit_streak, 0);
        s.top(&[(0.0, 2, dyn_va)]);
        assert_eq!(s.hits()[0], hit(20000, z_rebuild, 1, 0.0));
        let stats1 = crate::render::rays::rt_pool_stats();
        assert!(stats1.refits >= stats0.refits + u64::from(period));
        assert!(stats1.full_rebuilds >= stats0.full_rebuilds + 1);
    }

    // Part B: Static `of_file` >= 64 KiB -> geometry-key dedup -> internal POSTBUILD_INFO_COMPACTED_SIZE -> MODE_COMPACT.
    const TRIS: usize = 4096;
    let mut verts: Vec<[f32; 3]> = Vec::with_capacity(TRIS + 2);
    verts.push([0.0, 0.0, 5.0]);
    verts.push([1.0, 0.0, 5.0]);
    verts.push([0.0, 1.0, 5.0]);
    for i in 3..TRIS + 2 {
        let x = 20.0 + (i % 128) as f32 * 0.5;
        let y = ((i / 128) as f32) * 0.5;
        verts.push([x, y, 5.0 + ((i & 7) as f32) * 0.25]);
    }
    let mut idx16: Vec<u16> = Vec::with_capacity(TRIS * 3);
    idx16.extend_from_slice(&[0, 1, 2]);
    for t in 1..TRIS {
        let base = t as u16;
        idx16.extend_from_slice(&[base, base + 1, base + 2]);
    }
    let idx_words: Vec<u32> = idx16.chunks_exact(2).map(|c| u32::from(c[0]) | (u32::from(c[1]) << 16)).collect();
    let static_verts = HIGH + 0x1_8000;
    let static_idx = HIGH + 0x1_0000;
    s.d.write(static_verts, &floats(&verts));
    s.d.write(static_idx, &idx_words);
    let static_geom = s.geometry([57, 6], [(TRIS * 3) as u32, verts.len() as u32], 0, static_idx, static_verts, 12);
    let (static_rec, static_va) = s.record(4, &[static_geom], 0);
    let (room, _) = s.d.r.rays.at(static_va).expect("static blas slot");
    assert!(room >= (64 << 10), "expected >= 64 KiB static BLAS for compaction test, got {room}");

    // Initial static `of_file` unpack build + postbuild compacted-size readback.
    // SAFETY: valid test records.
    unsafe { s.d.rec.unpack(&[static_va], &[static_rec]) };
    s.d.rec.end();
    let repeated_before = s.d.r.rays.counts.repeated_files.load(Relaxed);
    // Identical static `of_file` unpack at same VA with unchanged source bytes skips redundant rebuild.
    // SAFETY: valid test records.
    unsafe { s.d.rec.unpack(&[static_va], &[static_rec]) };
    s.d.rec.end();
    if crate::render::rays::static_blas_compact_on() {
        assert_eq!(s.d.r.rays.counts.repeated_files.load(Relaxed), repeated_before + 1);
    }

    // Retire build fence frames, then compact ready static BLASes via internal readback + MODE_COMPACT.
    (0..8).for_each(|_| s.d.r.frame());
    // SAFETY: valid recording context.
    unsafe { s.d.rec.compact_static_pending() };
    s.d.rec.end();

    // Trace the compacted static BLAS through TLAS and assert 0 D3D12 Debug Layer errors.
    s.top(&[(0.0, 7, static_va)]);
    let got = s.hits();
    assert_eq!(got[0], hit(70000, 5.0, TRIS as u32, 0.0));
    if crate::render::rays::static_blas_compact_on() {
        let stats2 = crate::render::rays::rt_pool_stats();
        assert!(stats2.static_compacted > stats0.static_compacted, "expected static auto-compaction win: {stats2:?}");
        assert!(stats2.static_saved_bytes > stats0.static_saved_bytes, "expected non-zero saved bytes: {stats2:?}");
    }
    s.d.rec.segment();
    s.d.quiet();
}

fn exercise_rebuild_and_compaction(preference: u32, require_guard: bool) {
    let Some(mut s) = Scene::new() else {
        assert!(!require_guard, "HF29 requires a real GPU scene and shader compiler");
        return;
    };
    // Nothing is shown, and then something nobody built: rays hit nothing.
    assert_eq!(s.hits(), [MISS; 8]);
    let unbuilt = s.d.r.rays.take(4096).expect("memory for a structure");
    s.show(unbuilt);
    assert_eq!((s.hits(), s.d.r.rays.counts.early.load(Relaxed)), (vec![MISS; 8], 1));
    s.d.quiet();
    let floats = |c: &[[f32; 3]]| c.iter().flatten().map(|f| f.to_bits()).collect::<Vec<_>>();

    // Plain: two triangles in one geometry, and one in another, moved by a transform of the record's (3 to the right and 1 away).
    let (plain, numbers) = (HIGH + 0x100, HIGH + 0x400);
    s.d.write(plain, &floats(&[corners(0.0, 5.0), corners(2.0, 6.0)].concat()));
    s.d.write(numbers, &[1 << 16, 2 | 3 << 16, 4 | 5 << 16]);
    let moved = s.d.m.of([1.0f32, 0.0, 0.0, 4.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0]);
    let first = s.geometry([57, 6], [6, 6], 0, numbers, plain, 12);
    let second = s.geometry([0, 6], [0, 3], moved as u64, 0, plain, 12);
    let flags = ALLOW_UPDATE | ALLOW_COMPACTION | preference;
    let guarded = s.d.r.rays.guarded(&Inputs::new(1, flags, 2, 0));
    assert!(!require_guard || guarded, "HF29 requires the NVIDIA guard path");
    let size = s.size_object(SIZES);
    s.d.write(SIZES, &[77, 77]);
    let (a, a_at) = s.record(flags, &[first, second], size);
    // The console's: small corners behind their head (z, y, x in steps), triangles packed in two blocks.
    let small = HIGH + 0x800;
    let head = [1.0f32.to_bits(), 0, (-1f32).to_bits(), 0, 0.5f32.to_bits(), 0.25f32.to_bits(), 1f32.to_bits(), 0];
    let one = |[x, y, z]: [f32; 3]| {
        let n = [((z - 1.0) / 0.5) as u32, (y / 0.25) as u32, (x + 1.0) as u32];
        [n[0] << 8 | n[1] & 0xff, n[2] << 16 | n[1] >> 8]
    };
    s.d.write(small, &head);
    let own: Vec<u32> = [corners(0.0, 3.0), corners(1.0, 4.0)].concat().into_iter().flat_map(one).collect();
    s.d.write(small + 32, &own);
    let packed = HIGH + 0xc04;
    // Two blocks: the numbers of the first begin at 1, those of the second at 4. Triangle 0 from the second, 1 from the first.
    let blocks = [2, 2, 9, 0, 1, 0, 0, 0, 4, 0, 0, 1 << 21 | 1 << 7 | 2 << 14, 1 << 7 | 2 << 14];
    s.d.write(packed, &blocks);
    s.d.write(packed + 52, &[7, 1 | 2 << 16, 3 | 4 << 16, 5]);
    let own = s.geometry([53, 16], [6, 6], 0, packed, small + 32, 8);
    let (b, b_at) = s.record(4, &[own], 0);
    // SAFETY: records of the test's.
    unsafe { s.d.rec.build(&[a, b], &[a_at, b_at], &[0, 0]) };
    s.top(&[(0.0, 1, a_at), (8.0, 2, b_at), (12.0, 3, 0)]);
    let want = [
        hit(10000, 5.0, 3, 0.0),
        hit(10001, 6.0, 3, 2.0),
        // (What is kept is where it lies in its structure: moved by the geometry's transform, not by the instance's.)
        hit(10100, 6.0, 3, 4.0),
        MISS,
        Hit { corners: corners(0.0, 3.0), ..hit(20001, 3.0, 2, 0.0) },
        MISS,
        MISS,
        MISS,
    ];
    // Numbers of the packed ones: block 0 from 1 on: 1, 2, 3 (of 0-based corners 1, 2, 3); block 1 from 4 on.
    let got = s.hits();
    assert_eq!(got[..4], want[..4]);
    assert!(got[4].what / 10000 == 2 && got[4].all == 2, "{:?}", got[4]);
    assert_eq!(got[5..], want[5..]);
    // SAFETY: a program of the test's.
    assert_eq!(unsafe { get::<usize>(s.program + 0x120) }, 1);

    // Its smaller size is where the engine reads it, for the one that can be.
    let size = s.d.memory(SIZES, 2);
    // SAFETY: the record of the test's.
    let whole = unsafe { get::<u64>(a) };
    assert!(size[1] == 0 && size[0] > 0x40 && u64::from(size[0]) <= whole, "{size:?} of {whole}");
    if guarded { assert_eq!(u64::from(size[0]), whole, "a refit may rebuild before compaction"); }

    // Moved corners: brought up to date.
    s.d.write(plain, &floats(&corners(0.0, 7.5)));
    // SAFETY: as above.
    unsafe { s.d.rec.build(&[a], &[a_at], &[1]) };
    s.top(&[(0.0, 1, a_at)]);
    let got = s.hits();
    assert_eq!((got[0], got[1], got[2]), (hit(10000, 7.5, 3, 0.0), want[1], hit(10100, 8.5, 3, 4.0)));

    // Made smaller; the first one goes. It can still be brought up to date.
    let small = s.d.r.rays.take(size[0].into()).unwrap();
    if guarded {
        let floor = s.d.r.rays.at(a_at).unwrap().1.unwrap().compact_floor;
        assert_eq!(floor, whole);
        assert!(s.d.r.rays.at(small).unwrap().0 >= floor);
    }
    // SAFETY: as above.
    unsafe { s.d.rec.make_small(&[a_at], &[small]) };
    s.top(&[(0.0, 4, small)]);
    let got = s.hits();
    assert_eq!((got[0], got[1]), (hit(40000, 7.5, 3, 0.0), Hit { what: 40001, ..want[1] }));
    assert!(s.d.r.rays.given_back(a_at, ""));
    (0..8).for_each(|_| s.d.r.frame());
    s.d.write(plain, &floats(&corners(0.0, 2.0)));
    // SAFETY: as above.
    unsafe { s.d.rec.build(&[a], &[small], &[1]) };
    s.top(&[(2.0, 5, small)]);
    let got = s.hits();
    assert_eq!((got[0], got[1]), (MISS, hit(50000, 2.0, 3, 0.0)));
    s.d.rec.tell();
    let line = s.d.r.rays.line();
    if guarded {
        if crate::render::rays::smart_refit_on() {
            assert!(line.contains("2 built (0 of the game's files, 0 in place of an update), 2 brought up to date, 4 of instances (6 instances), 1 made smaller; 2 buffers unpacked"), "{line}");
            assert!(line.contains("V72_HF29 rebuilt=0 compact_updates=2"), "{line}");
        } else {
            assert!(line.contains("4 built (0 of the game's files, 2 in place of an update), 0 brought up to date, 4 of instances (6 instances), 1 made smaller; 2 buffers unpacked"), "{line}");
            assert!(line.contains("V72_HF29 rebuilt=2 compact_updates=0"), "{line}");
        }
    } else {
        assert!(line.contains("2 built (0 of the game's files, 0 in place of an update), 2 brought up to date, 4 of instances (6 instances), 1 made smaller; 2 buffers unpacked"), "{line}");
    }

    // Instances the card's builder must not see (it may never come back from them): of a structure that was given back, of memory nothing was
    // built in, of an address that is not ours or in the middle of ours, and one that lies nowhere. The good one behind them is hit.
    let unbuilt = s.d.r.rays.take(0x1000).unwrap();
    s.top(&[(0.0, 1, a_at), (0.0, 2, unbuilt), (0.0, 3, HIGH), (0.0, 4, small + 8), (f32::NAN, 5, small), (2.0, 6, small)]);
    let got = s.hits();
    assert_eq!((got[0], got[1]), (MISS, hit(60000, 2.0, 3, 0.0)));
    s.d.rec.segment();
    s.d.quiet();
}

#[test]
fn make_small_chunks_large_bursts_and_keeps_every_structure_valid() {
    let Some(mut s) = Scene::new() else { return };
    let floats = |c: [[f32; 3]; 3]| c.iter().flatten().map(|f| f.to_bits()).collect::<Vec<_>>();
    let (plain, numbers) = (HIGH + 0x100, HIGH + 0x400);
    s.d.write(plain, &floats(corners(0.0, 5.0)));
    s.d.write(numbers, &[1 << 16, 2]);
    let one = s.geometry([57, 6], [3, 3], 0, numbers, plain, 12);
    const N: usize = 10;
    let mut records = Vec::with_capacity(N);
    let mut srcs = Vec::with_capacity(N);
    for i in 0..N {
        let size = s.size_object(SIZES + 16 * i as u64);
        let (rec, at) = s.record(ALLOW_UPDATE | ALLOW_COMPACTION | 4, &[one], size);
        records.push(rec);
        srcs.push(at);
    }
    let again = vec![0u8; N];
    // SAFETY: test records.
    unsafe { s.d.rec.build(&records, &srcs, &again) };
    s.d.rec.end();
    let mut dsts = Vec::with_capacity(N);
    for i in 0..N {
        let sz = s.d.memory(SIZES + 16 * i as u64, 2);
        assert!(sz[0] > 0x40, "compacted size {i}: {sz:?}");
        dsts.push(s.d.r.rays.take(sz[0].into()).expect("compacted destination"));
    }
    // Force 3 chunks (4 + 4 + 2) so split submission is exercised across the burst.
    // SAFETY: valid test sources and destinations.
    unsafe { s.d.rec.make_small_chunked(&srcs, &dsts, 4) };
    s.d.rec.end();
    assert_eq!(s.d.r.rays.counts.made_small.load(Relaxed), N as u64);
    // Verify the first, middle, and last compacted destinations all trace cleanly.
    s.top(&[(0.0, 1, dsts[0]), (2.0, 2, dsts[N / 2]), (4.0, 3, dsts[N - 1])]);
    let got = s.hits();
    assert_eq!((got[0].what, got[1].what, got[2].what), (10000, 20000, 30000));
    s.d.rec.segment();
    s.d.quiet();
}

#[test]
fn dynamic_packed_blas_reuses_unpacked_indices_and_update_scratch() {
    let Some(mut s) = Scene::new() else { return };
    let floats = |c: &[[f32; 3]]| c.iter().flatten().map(|f| f.to_bits()).collect::<Vec<_>>();
    let verts = HIGH + 0x100;
    s.d.write(verts, &floats(&[corners(0.0, 5.0), corners(2.0, 6.0)].concat()));

    let packed = HIGH + 0x504;
    let blocks = [2, 2, 0, 0, 0, 0, 0, 0, 3, 0, 0, 1 << 7 | 2 << 14, 1 << 21 | 1 << 7 | 2 << 14];
    s.d.write(packed, &blocks);
    s.d.write(packed + 52, &[1 << 16, 2 | 3 << 16, 4 | 5 << 16]);

    let geom = s.geometry([53, 6], [6, 6], 0, packed, verts, 12);
    let size = s.size_object(SIZES);
    s.d.write(SIZES, &[0, 0]);
    let (rec, at) = s.record(ALLOW_UPDATE | ALLOW_COMPACTION | 4, &[geom], size);

    // SAFETY: record of the test's.
    unsafe { s.d.rec.build(&[rec], &[at], &[0]) };
    let unpacked_after_build = s.d.r.rays.counts.unpacked.load(Relaxed);
    assert_eq!(unpacked_after_build, 1);

    s.top(&[(0.0, 1, at)]);
    let got = s.hits();
    assert_eq!((got[0], got[1]), (hit(10000, 5.0, 2, 0.0), hit(10001, 6.0, 2, 2.0)));

    // Refit: moved corners, the same indices.
    s.d.write(verts, &floats(&[corners(0.0, 7.5), corners(2.0, 8.5)].concat()));
    let asked_before_refit = s.d.r.rays.counts.asked.load(Relaxed);
    // SAFETY: as above.
    unsafe { s.d.rec.build(&[rec], &[at], &[1]) };
    if crate::render::rays::cache_ib_on() {
        assert_eq!(s.d.r.rays.counts.unpacked.load(Relaxed), unpacked_after_build, "packed IB should not be unpacked again on refit");
    }
    assert_eq!(s.d.r.rays.counts.asked.load(Relaxed), asked_before_refit, "update scratch size should be cached across refits");
    s.top(&[(0.0, 2, at)]);
    let got = s.hits();
    assert_eq!((got[0], got[1]), (hit(20000, 7.5, 2, 0.0), hit(20001, 8.5, 2, 2.0)));

    // A full rebuild unpacks again.
    let unpacked_before_rebuild = s.d.r.rays.counts.unpacked.load(Relaxed);
    // SAFETY: as above.
    unsafe { s.d.rec.build(&[rec], &[at], &[0]) };
    let unpacked_after_rebuild = s.d.r.rays.counts.unpacked.load(Relaxed);
    assert_eq!(unpacked_after_rebuild, unpacked_before_rebuild + 1, "full rebuild should clear IB cache and re-unpack");
    s.d.rec.segment();

    // Made smaller, what is kept follows it.
    let compact_size = s.d.memory(SIZES, 2)[0];
    assert!(compact_size > 0x40);
    let small = s.d.r.rays.take(compact_size.into()).unwrap();
    // SAFETY: as above.
    unsafe { s.d.rec.make_small(&[at], &[small]) };
    assert!(s.d.r.rays.given_back(at, ""));
    (0..8).for_each(|_| s.d.r.frame());
    s.d.write(verts, &floats(&[corners(0.0, 3.0), corners(2.0, 4.0)].concat()));
    let asked_before_compact_refit = s.d.r.rays.counts.asked.load(Relaxed);
    // SAFETY: as above.
    unsafe { s.d.rec.build(&[rec], &[small], &[1]) };
    if crate::render::rays::cache_ib_on() {
        assert_eq!(s.d.r.rays.counts.unpacked.load(Relaxed), unpacked_after_rebuild, "cached IB should follow compaction");
    }
    assert_eq!(s.d.r.rays.counts.asked.load(Relaxed), asked_before_compact_refit, "cached update scratch should follow compaction");
    s.top(&[(0.0, 3, small)]);
    let got = s.hits();
    assert_eq!((got[0], got[1]), (hit(30000, 3.0, 2, 0.0), hit(30001, 4.0, 2, 2.0)));

    // Wasted rebuild list must not make a later list reuse an unfilled cached IB.
    let (rec2, at2) = s.record(ALLOW_UPDATE | 4, &[geom], 0);
    // SAFETY: as above.
    unsafe { s.d.rec.build(&[rec2], &[at2], &[0]) };
    s.d.rec.segment();
    let unpacked_before_wasted = s.d.r.rays.counts.unpacked.load(Relaxed);
    // SAFETY: as above.
    unsafe { s.d.rec.build(&[rec2], &[at2], &[0]) };
    assert_eq!(s.d.r.rays.counts.unpacked.load(Relaxed), unpacked_before_wasted + 1);
    if let Some(open) = s.d.rec.open.take() {
        // SAFETY: test-owned list closed before wasting.
        let _ = unsafe { open.list.Close() };
        s.d.r.lists.waste(open);
    }
    s.d.rec.worked = false;
    s.d.write(verts, &floats(&[corners(0.0, 9.0), corners(2.0, 10.0)].concat()));
    // SAFETY: as above.
    unsafe { s.d.rec.build(&[rec2], &[at2], &[1]) };
    assert_eq!(s.d.r.rays.counts.unpacked.load(Relaxed), unpacked_before_wasted + 2, "refit after an unsubmitted rebuild list must re-unpack");
    s.top(&[(0.0, 4, at2)]);
    let got = s.hits();
    assert_eq!((got[0], got[1]), (hit(40000, 9.0, 2, 0.0), hit(40001, 10.0, 2, 2.0)));

    s.d.rec.segment();
    s.d.quiet();
}

/// Verifies Wave D3.5 tightly-sized `0xb` fallback (`0x5 -> 0x9`) preserves exact build-time flags on initial
/// build AND every subsequent `PERFORM_UPDATE` refit (`0x29`) with zero D3D12 Debug Layer complaints.
#[test]
fn wave_d35_tight_room_falls_back_from_fast_trace_to_fast_build_cleanly() {
    let Some(mut s) = Scene::new() else { return };
    let floats = |c: &[[f32; 3]]| c.iter().flatten().map(|f| f.to_bits()).collect::<Vec<_>>();
    let (plain, numbers) = (HIGH + 0x100, HIGH + 0x400);
    s.d.write(plain, &floats(&corners(0.0, 5.0)));
    s.d.write(numbers, &[1 << 16, 2]);
    let one = s.geometry([57, 6], [3, 3], 0, numbers, plain, 12);
    let dyn_flags = ALLOW_UPDATE | ALLOW_COMPACTION | 8;
    let guarded = s.d.r.rays.guarded(&Inputs::new(1, dyn_flags, 1, 0));
    if !guarded || !crate::render::rays::smart_refit_on() || !crate::render::rays::hf29_fast_trace_on() {
        return;
    }
    let list = s.d.m.take(56);
    put(list, one);
    let of = Inputs::new(1, dyn_flags, 1, list as u64);
    let geoms = [crate::render::rays::Geometry(one)];
    let s_0x9 = s.d.r.rays.raw_sizes_with_flags(&of, &geoms, ALLOW_UPDATE | 8);
    let s_0x5 = s.d.r.rays.raw_sizes_with_flags(&of, &geoms, ALLOW_UPDATE | 4);
    let rec = s.d.m.take(0x40);
    put(rec + 0x20, 0usize);
    put(rec + 0x28, of);
    put(rec, s_0x9);
    let va = s.d.r.rays.take(s_0x9[0]).expect("tight 0x9-sized slot");
    // SAFETY: valid test record and destination VA.
    unsafe { s.d.rec.build(&[rec], &[va], &[0]) };
    s.top(&[(0.0, 1, va)]);
    assert_eq!(s.hits()[0], hit(10000, 5.0, 1, 0.0));
    let built = s.d.r.rays.at(va).unwrap().1.unwrap();
    if s_0x5[0] > s_0x9[0] {
        assert_eq!(built.flags, ALLOW_UPDATE | 8, "tight room must fall back from 0x5 to 0x9");
    }
    // Subsequent refits MUST keep matching `0x29` flags without D3D12 Debug Layer mismatch!
    for step in 1..=3u16 {
        let z = 5.0 + 0.5 * f32::from(step);
        s.d.rec.end();
        s.d.write(plain, &floats(&corners(0.0, z)));
        // SAFETY: valid synchronized update.
        unsafe { s.d.rec.build(&[rec], &[va], &[1]) };
        s.top(&[(0.0, 1, va)]);
        assert_eq!(s.hits()[0], hit(10000, z, 1, 0.0));
        let updated = s.d.r.rays.at(va).unwrap().1.unwrap();
        assert_eq!(updated.flags, built.flags);
        assert_eq!(updated.refit_streak, step);
    }
    s.d.rec.segment();
    s.d.quiet();
}
