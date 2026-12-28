//! The rewritten shaders (`crate::even_better`) against a real card, without the game. Run alone in a fresh
//! process, with `PROSECCO_EVEN_BETTER=3`, `LARP_TEST_EVEN_BETTER=<even-better>`,
//! `LARP_TEST_SHADER_FILE=<the title's shaders.rpf>` and the usual `LARP_SHADER_REPLACE`. Only names and counts
//! are printed. All cache files are test-owned.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use super::Shader;
use super::host::{GraphicsState, HostPipeline};

fn unpack(packed: &[u8], size: usize) -> Option<Vec<u8>> {
    let mut state = zlib_rs::Inflate::new(false, 15);
    let mut out = vec![0u8; size + 1];
    let (mut i, mut o) = (0usize, 0usize);
    loop {
        let status = state.decompress(&packed[i..], &mut out[o..], zlib_rs::InflateFlush::NoFlush).ok()?;
        let (ni, no) = (state.total_in() as usize, state.total_out() as usize);
        match status {
            zlib_rs::Status::StreamEnd => {
                out.truncate(no);
                return (no == size).then_some(out);
            }
            zlib_rs::Status::Ok if ni != i || no != o => (i, o) = (ni, no),
            _ => return None,
        }
    }
}

/// The containers of `wanted` (a stage each) in the title's shader file, and one vertex program.
fn containers(data: &[u8], wanted: &HashMap<u64, &'static str>) -> HashMap<u64, Vec<u8>> {
    let mut found = HashMap::new();
    let mut take = |bytes: &[u8]| {
        let Ok(c) = larp_shader::Container::parse(bytes) else { return };
        let Some(bytes) = bytes.get(..c.size) else { return };
        let hash = u64::from_be_bytes(blake3::hash(bytes).as_bytes()[..8].try_into().unwrap());
        if wanted.contains_key(&hash) {
            found.entry(hash).or_insert_with(|| bytes.to_vec());
        }
    };
    let word = |at: usize| data.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
    for at in 0..data.len().saturating_sub(12) {
        if data[at..at + 4] == *b"DXBC" {
            take(&data[at..]);
        } else if data[at..at + 4] == 0x000D_DCE7u32.to_le_bytes()
            && let (Some(n), Some(again), Some(size)) = (at.checked_sub(4).and_then(word), word(at + 4), word(at + 8))
            && n == again
            && n >= 12
            && size <= 64 << 20
            && let Some(bytes) = data.get(at + 12..at + n).and_then(|p| unpack(p, size))
        {
            take(&bytes);
        }
    }
    found
}

#[test]
#[ignore = "requires an NVIDIA card, the rewritten shaders and the title's shader file"]
fn the_card_takes_every_rewritten_shader_with_our_bindings() {
    let data = std::fs::read(std::env::var_os("LARP_TEST_SHADER_FILE").expect("the title's shader file")).unwrap();
    let root = std::env::temp_dir().join(format!("prosecco-even-better-card-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    crate::shader_cache::use_shader_cache(root.join("shaders"));
    crate::shader_replace::open().unwrap();
    crate::shader_cache::pipeline_host().unwrap();
    let (singles, pairs) = crate::even_better::in_use().expect("PROSECCO_EVEN_BETTER and LARP_TEST_EVEN_BETTER");
    let mut wanted: HashMap<u64, &'static str> = singles.iter().copied().collect();
    wanted.extend(pairs.iter().flat_map(|&(ms, ps)| [(ms, "mesh"), (ps, "pixel")]));
    let found = containers(&data, &wanted);
    drop(data);
    println!("{} singles, {} pairs; {} of {} programs found", singles.len(), pairs.len(), found.len(), wanted.len());

    let shaders: HashMap<u64, Arc<Shader>> =
        found.iter().map(|(hash, bytes)| (*hash, super::shader(wanted[hash], bytes))).collect();
    // (a pixel or mesh program alone is checked beside any other stage: whether what they hand each other is as
    // in our translation, and what it reads; the card compiles pairs and compute programs)
    let any = |stage| shaders.values().find(|s| s.stage == stage).cloned();
    let (any_mesh, any_pixel) = (any("mesh"), any("pixel"));
    let mut jobs: Vec<(&str, Vec<Arc<Shader>>, bool)> = Vec::new();
    for (hash, stage) in &singles {
        let Some(shader) = shaders.get(hash).cloned() else { continue };
        match *stage {
            "compute" => jobs.push(("compute", vec![shader], true)),
            "pixel" => jobs.push(("pixel", any_mesh.iter().cloned().chain([shader]).collect(), false)),
            _ => jobs.push(("mesh", [shader].into_iter().chain(any_pixel.clone()).collect(), false)),
        }
    }
    for (ms, ps) in &pairs {
        if let (Some(ms), Some(ps)) = (shaders.get(ms), shaders.get(ps)) {
            jobs.push(("pair", vec![ms.clone(), ps.clone()], true));
        }
    }
    let next = AtomicUsize::new(0);
    let done: Mutex<BTreeMap<&str, [usize; 3]>> = Mutex::default();
    let (views, words) = (Mutex::new(BTreeMap::<usize, usize>::new()), Mutex::new(BTreeMap::<usize, usize>::new()));
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()).min(8) {
            s.spawn(|| {
                while let Some((kind, stages, build)) = jobs.get(next.fetch_add(1, Relaxed)) {
                    let at = if *build {
                        let state = (*kind == "pair").then(GraphicsState::default);
                        match HostPipeline::new(stages, state.as_ref(), false) {
                            Some(p) if p.stages.iter().all(|s| s.foreign.is_some()) => {
                                for s in &p.stages {
                                    let n = s.promoted_bundle.as_ref().map_or(0, |b| b.entries.len());
                                    *views.lock().unwrap().entry(n).or_default() += 1;
                                    let n = s.flat.len() + s.promoted_cbvs.len();
                                    *words.lock().unwrap().entry(n).or_default() += 1;
                                }
                                0
                            }
                            Some(_) => 1,
                            None => 2,
                        }
                    } else {
                        let stages: Vec<&Shader> = stages.iter().map(|s| &**s).collect();
                        let wanted = usize::from(*kind == "pixel" && stages.len() == 2);
                        usize::from(crate::even_better::of(&stages).get(wanted).copied().flatten().is_none())
                    };
                    done.lock().unwrap().entry(kind).or_default()[at] += 1;
                }
            });
        }
    });
    println!("kind: [rewritten, our own instead, no pipeline]\n{:?}", done.lock().unwrap());
    println!("stages by views in one table: {:?}", views.lock().unwrap());
    println!("stages by constant views: {:?}", words.lock().unwrap());
    let mut left = std::mem::take(&mut *crate::even_better::LEFT_OUT.lock().unwrap());
    left.sort();
    for line in &left {
        println!("  {line}");
    }
    let _ = std::fs::remove_dir_all(&root);
    assert!(done.lock().unwrap().values().all(|n| n[2] == 0), "a pipeline was not made at all");
    let compute = done.lock().unwrap()["compute"];
    assert!(compute[0] > compute[1] * 4, "the card or our bindings refuse the rewritten programs");
}

/// What a program finds in an entry of a table: `(slot, entry, unordered, typed)`; the rest are constants.
type Seen = (u8, u32, bool, bool);

/// Compute programs that read and write only buffers, with the views the rewritten program takes from the heap
/// (read from its own resource declarations).
const BUFFERS_ONLY: [(u64, &[Seen]); 8] = [
    (0x2809_db6c_31de_483d, &[(1, 0, false, true), (1, 1, true, true), (1, 2, true, false), (1, 3, true, true)]),
    (0x51b2_cf55_e244_b3f5, &[(0, 35, false, false), (1, 1, false, true), (1, 2, true, true)]),
    (0x5ee3_4f7a_7bda_e85b, &[(1, 1, false, false), (1, 2, true, false)]),
    (
        0x66d8_f8f6_a74f_eddb,
        &[(0, 7, false, true), (1, 0, false, true), (1, 2, false, false), (1, 3, true, true), (1, 4, true, false)],
    ),
    (
        0x9d1d_228b_02e5_6a96,
        &[(0, 129, false, false), (1, 0, false, true), (1, 1, true, false), (1, 2, true, true), (1, 3, true, true)],
    ),
    (
        0xb2ef_a9e5_3e9a_a087,
        &[(0, 22, false, true), (1, 0, false, true), (1, 1, true, true), (1, 2, true, true), (1, 3, true, false)],
    ),
    (0xb8f3_f797_9d6b_bc50, &[(0, 60, true, true), (1, 1, true, false), (1, 2, true, false)]),
    (0xd3c3_3084_7c59_7f3c, &[(1, 0, false, false), (1, 1, true, false), (1, 2, true, true)]),
];

/// Bytes of every entry's own memory, the most a constant buffer shows.
const SPAN: usize = 0x1_0000;
/// Entries of each of the two tables.
const ENTRIES: usize = 160;

/// Tables of made-up views over made-up memory, as the title would describe them.
struct Scene {
    memory: *mut u8,
    len: usize,
    first: Vec<u32>,
    records: Box<[[u64; 4]]>,
    layouts: [Vec<u8>; 2],
    /// Where each entry's memory begins, by table and entry.
    at: BTreeMap<(u8, u32), usize>,
}

impl Scene {
    fn new(id: usize, seen: &[Seen], shader: &Shader) -> Scene {
        use larp_shader::RootType;
        use larp_shader::native::ResourceType;
        let kinds: BTreeMap<(u8, u32), (bool, bool)> = seen.iter().map(|s| ((s.0, s.1), (s.2, s.3))).collect();
        // (SRV, UAV, CBV: as a layout has them)
        let mut classes: BTreeMap<(u8, u32), usize> =
            kinds.iter().map(|(k, (unordered, _))| (*k, usize::from(*unordered))).collect();
        for u in shader.translated().unwrap().used.iter().filter(|u| u.root == RootType::Table && u.slot < 2) {
            let class = match u.kind {
                ResourceType::Srv => 0,
                ResourceType::Uav => 1,
                ResourceType::Cbv => 2,
                _ => continue,
            };
            classes.entry((u.slot, u.table_offset_dwords / 8)).or_insert(class);
        }
        let len = classes.len() * SPAN;
        // SAFETY: a size that is not zero; never freed, since the layer keeps copies of it by address.
        let memory = unsafe { std::alloc::alloc_zeroed(std::alloc::Layout::from_size_align(len, SPAN).unwrap()) };
        assert!(!memory.is_null());
        // Small whole numbers: as counts and indices they stay small, as floats they are nothing.
        let first: Vec<u32> = (0..len as u32 / 4).map(|i| (i.wrapping_mul(7) + i / 16_384) % 13).collect();
        let mut records = vec![[0u64; 4]; 2 * ENTRIES].into_boxed_slice();
        let mut layouts = [const { Vec::new() }; 2];
        for (slot, layout) in layouts.iter_mut().enumerate() {
            layout.resize(24, 0u8);
            layout[8] = ENTRIES as u8;
            for (class, at) in [(0, 11), (1, 13), (2, 15)] {
                for ((_, entry), _) in classes.iter().filter(|((s, _), c)| usize::from(*s) == slot && **c == class) {
                    layout[at] += 1;
                    layout.extend_from_slice(&(entry << 16).to_le_bytes());
                }
            }
        }
        let mut at = BTreeMap::new();
        for (n, (&(slot, entry), &class)) in classes.iter().enumerate() {
            at.insert((slot, entry), n * SPAN);
            let address = memory as u64 + (n * SPAN) as u64;
            let [low, high] = [address as u32, (address >> 32) as u32];
            let handle = std::ptr::from_mut(&mut records[usize::from(slot) * ENTRIES + entry as usize]) as u64;
            let mut resource = [0; 14];
            (resource[0], resource[4]) = (1, SPAN as u32);
            let mut desc = [0; 16];
            // A typed view of floats, or raw bytes.
            let typed = kinds.get(&(slot, entry)).is_some_and(|k| k.1);
            (desc[0], desc[1], desc[8]) = if typed { (41, 1, 0) } else { (39, 1, 1) };
            (desc[10], desc[11]) = (low, high);
            let null = std::ptr::null_mut();
            match class {
                0 => {
                    (desc[2], desc[6]) = (5768, SPAN as u32 / 4);
                    crate::descriptor::create_placed_srv(null, &resource, &desc, handle);
                }
                1 => {
                    desc[4] = SPAN as u32 / 4;
                    crate::descriptor::create_placed_uav(null, &resource, &desc, handle);
                }
                _ => crate::descriptor::create_cbv(null, &[low, high, SPAN as u32, 0], handle),
            }
        }
        let scene = Scene { memory, len, first, records, layouts, at };
        scene.fill();
        crate::shadow::register(id, memory as u64, len as u64);
        scene
    }

    fn fill(&self) {
        // SAFETY: the memory is ours and as long as `first`; nothing of the card's is under way.
        unsafe { std::ptr::copy_nonoverlapping(self.first.as_ptr().cast::<u8>(), self.memory, self.len) };
    }

    /// One group of `p` over the memory as it was at first; the memory after it.
    fn run(&self, p: &HostPipeline) -> Option<Vec<u32>> {
        self.run_groups(p, 1)
    }

    fn run_groups(&self, p: &HostPipeline, gx: u32) -> Option<Vec<u32>> {
        use crate::barriers::{Wait, wait};
        use crate::hostmem::Pool;
        self.fill();
        let host = crate::host::host().expect("D3D12 host");
        let size = self.len as u64;
        let shadow = crate::shadow::find(self.memory as u64, size).expect("a copy on the card");
        let (upload, mapped) = host.upload_buffer(Pool::Diagnostics, size).unwrap();
        // SAFETY: the buffer is mapped and `size` bytes long.
        unsafe { std::ptr::copy_nonoverlapping(self.first.as_ptr().cast::<u8>(), mapped, self.len) };
        let back = host.read_back_buffer(Pool::ReadBack, size).unwrap();
        let list = host.new_list().unwrap();
        list.note_gpu_work();
        wait(&list, Wait::CopyBefore);
        // SAFETY: an open list and live buffers as long as what is copied.
        unsafe { list.list.CopyBufferRegion(&shadow.buffer, shadow.offset(self.memory as u64), &upload, 0, size) };
        wait(&list, Wait::CopyAfter);

        let heap = crate::descriptor::test_view_heap_at(&self.records);
        let mut state = Box::<crate::draw::State>::default();
        state.set_heaps(&[std::ptr::from_ref(heap.as_ref()).cast()]);
        // The parameters after the two tables, where a program has any.
        for slot in 2..8 {
            state.set_constants(true, slot, &[1; 16], 0);
        }
        for (slot, layout) in self.layouts.iter().enumerate() {
            let table = heap.start + (slot * ENTRIES * 32) as u64;
            crate::tablefill::filled(table, layout.as_ptr() as u64);
            state.set_table(true, slot as u32, table);
        }
        let bound = state.bind(&list, p, true);
        if bound {
            // SAFETY: an open list with everything set.
            unsafe { list.list.Dispatch(gx, 1, 1) };
        }
        list.note_gpu_work();
        wait(&list, Wait::CopyBefore);
        // SAFETY: as above.
        unsafe { list.list.CopyBufferRegion(&back, 0, &shadow.buffer, shadow.offset(self.memory as u64), size) };
        wait(&list, Wait::CopyAfter);
        state.settle_before_close(&list);
        list.close();
        host.execute(&[&list]);
        let mut out = vec![0u32; self.first.len()];
        let mut data = std::ptr::null_mut();
        // SAFETY: the submission has finished, and the buffer is as long as `out`.
        unsafe {
            back.Map(0, None, Some(&mut data)).unwrap();
            std::ptr::copy_nonoverlapping(data.cast::<u8>(), out.as_mut_ptr().cast::<u8>(), self.len);
            back.Unmap(0, None);
        }
        // The heap's host side is used until here; the list's memory stays with it.
        std::mem::forget(heap);
        bound.then_some(out)
    }
}

/// The rewritten programs are given the same bytes ours are: the same tables, the same memory, one group, and what
/// each leaves behind. Our translation is the measure, since its picture is known to be right.
#[test]
#[ignore = "requires an NVIDIA card, the rewritten shaders and the title's shader file"]
fn rewritten_compute_programs_write_what_ours_do() {
    let data = std::fs::read(std::env::var_os("LARP_TEST_SHADER_FILE").expect("the title's shader file")).unwrap();
    let root = std::env::temp_dir().join(format!("prosecco-even-better-same-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    crate::shader_cache::use_shader_cache(root.join("shaders"));
    crate::shader_replace::open().unwrap();
    crate::shader_cache::pipeline_host().unwrap();
    crate::even_better::in_use().expect("PROSECCO_EVEN_BETTER and LARP_TEST_EVEN_BETTER");
    let found = containers(&data, &BUFFERS_ONLY.iter().map(|(hash, _)| (*hash, "compute")).collect());
    drop(data);
    let (mut wrote, mut same) = (0, 0);
    let (mut checked_native, mut matched_controls) = (0, 0);
    for (n, (hash, seen)) in BUFFERS_ONLY.iter().enumerate() {
        let Some(bytes) = found.get(hash) else {
            println!("{hash:016x}: not in the shader file");
            continue;
        };
        let shader = super::shader("compute", bytes);
        let made = (HostPipeline::of_compute(&shader, false), HostPipeline::of_compute(&shader, true));
        let (Some(ours), Some(theirs)) = made else {
            println!("{hash:016x}: no pipeline");
            continue;
        };
        assert!(ours.stages[0].foreign.is_none());
        let protected = crate::even_better::incompatible_compute(*hash);
        if !protected && theirs.stages[0].foreign.is_none() {
            println!("{hash:016x}: native pipeline retained");
            continue;
        }
        let scene = Scene::new(n + 1, seen, &shader);
        let a = scene.run(&ours).expect("bind the original");
        let again = scene.run(&ours).expect("repeat the original");
        let b = scene.run(&theirs).expect("bind the selected pipeline");
        if protected {
            assert!(theirs.stages[0].foreign.is_none(), "{hash:016x} must use the original");
            assert!(a == again && a == b, "{hash:016x}: native fallback bytes changed");
            checked_native += 1;
            println!("{hash:016x}: native fallback matches on the original input");
            if matches!(*hash, 0x9d1d_228b_02e5_6a96 | 0xb2ef_a9e5_3e9a_a087) {
                // Retain the failing input above. Also compare the actual rewrite
                // with the same kind of view or the same amount of logical work.
                let raw = crate::even_better::inspect_raw(*hash, || HostPipeline::of_compute(&shader, true)).unwrap();
                assert!(raw.stages[0].foreign.is_some());
                let actual = scene.run(&raw).unwrap();
                let diff = a.iter().zip(&actual).filter(|(x, y)| x != y).count();
                println!("{hash:016x}: unguarded, {diff} differing words on original input");
                if *hash == 0xb2ef_a9e5_3e9a_a087 {
                    let two = scene.run_groups(&ours, 2).unwrap();
                    assert!(two == actual && two != scene.first, "two logical groups must match");
                    println!("{hash:016x}: two native groups match one packed group");
                } else {
                    // Entry 129 is a CBV in the original translation. Removing
                    // the raw-view override restores the shader's native layout.
                    assert_eq!(seen[0], (0, 129, false, false));
                    let cbv = Scene::new(n + 100, &seen[1..], &shader);
                    let expected = cbv.run(&ours).unwrap();
                    let got = cbv.run(&raw).unwrap();
                    assert!(expected == got && got != cbv.first, "constant view output must match");
                    println!("{hash:016x}: both versions match on a constant view");
                }
                matched_controls += 1;
            }
            continue;
        }
        let mut all_same = true;
        let mut any = false;
        for (&(slot, entry), &at) in &scene.at {
            let span = at / 4..(at + SPAN) / 4;
            let (first, a, again, b) = (&scene.first[span.clone()], &a[span.clone()], &again[span.clone()], &b[span]);
            let count = |x: &[u32], y: &[u32]| x.iter().zip(y).filter(|(x, y)| x != y).count();
            let sorted = |x: &[u32]| {
                let mut x = x.to_vec();
                x.sort_unstable();
                x
            };
            let (w, wb, d) = (count(first, a), count(first, b), count(a, b));
            if w == 0 && wb == 0 {
                continue;
            }
            any = true;
            // (records several waves append come in any order)
            let order = d != 0 && sorted(a) == sorted(b);
            all_same &= d == 0 || order;
            println!(
                "{hash:016x} table {slot} entry {entry}: ours wrote {w} words, theirs {wb}, {d} differ{}; ours twice {} differ",
                if order { " in order only" } else { "" },
                count(a, again)
            );
        }
        if !any {
            println!("{hash:016x}: neither wrote anything");
        }
        wrote += usize::from(any);
        same += usize::from(any && all_same);
    }
    let _ = std::fs::remove_dir_all(&root);
    println!("{same} of {wrote} programs that wrote anything left the same bytes as ours");
    assert_eq!((checked_native, matched_controls), (4, 2));
    assert!(wrote >= 2 && same == wrote, "a rewritten program does not do what ours does");
}
