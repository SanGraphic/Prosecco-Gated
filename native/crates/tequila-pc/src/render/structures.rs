//! The recorder's part of [`super::super::rays`]: structures are built, brought up to date, made smaller, and bound.
use super::super::fast::Map;
use super::super::rays::{self, ALLOW_COMPACTION, ALLOW_UPDATE, Built, Geometry, Inputs, NOWHERE, PACKED_HEAD, Program as Step, SMALL_HEAD, TOP};
use super::super::records;
use super::*;

/// Room for builds to work in, at first. A build that needs more gets it.
const BENCH: u64 = 32 << 20;
/// Threads of a group of our programs, and what one thread of the unpacking of triangles does.
const THREADS: u32 = 64;
const TRIANGLES_A_THREAD: u32 = 2;

fn structures_opt() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_PC_STRUCTURES_OPT").map_or(true, |v| rays::enabled(&v)))
}

const SIZE_SLOTS: usize = 256;
const SIZE_WAYS: usize = 4;
const MAX_GEOMETRIES: usize = 32;

#[derive(Clone, Copy)]
pub(super) struct Opt2(pub(super) bool);

impl Default for Opt2 {
    fn default() -> Opt2 {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        Opt2(*ON.get_or_init(|| super::super::dlss_inputs::says("LARP_PC_STRUCTURES_OPT2")))
    }
}

#[derive(Default)]
struct Prebuild {
    key: Option<(u32, u32, u32)>,
    shapes: Vec<[u64; 5]>,
    sizes: [u64; 3],
}

fn shape(g: &Geometry) -> [u64; 5] {
    let [kind_flags, transform_or_count, formats, counts, ..] = g.0;
    if g.of_triangles() {
        [kind_flags, u64::from(transform_or_count != 0), formats, counts, g.stride()]
    } else {
        [kind_flags, transform_or_count, 0, 0, g.stride()]
    }
}

#[derive(Default)]
struct SizeCache {
    slots: Vec<Prebuild>,
}

impl SizeCache {
    fn get(&mut self, opt2: Opt2, of: &Inputs, geometry: &[Geometry], sum: u64, ask: impl FnOnce() -> [u64; 3]) -> [u64; 3] {
        if geometry.len() > MAX_GEOMETRIES {
            return ask();
        }
        let ways = if opt2.0 { SIZE_WAYS } else { 1 };
        if self.slots.len() != SIZE_SLOTS * ways {
            self.slots.resize_with(SIZE_SLOTS * ways, Prebuild::default);
        }
        let first = (sum as usize ^ of.count as usize) % SIZE_SLOTS * ways;
        let slot = &mut self.slots[first..first + ways];
        let key = (of.kind, of.wanted(), of.count);
        if let Some(i) = slot.iter().position(|s| s.key == Some(key) && s.shapes.iter().copied().eq(geometry.iter().map(shape))) {
            slot[..=i].rotate_right(1);
            return slot[0].sizes;
        }
        let sizes = ask();
        slot.rotate_right(1);
        let slot = &mut slot[0];
        slot.shapes.clear();
        slot.shapes.extend(geometry.iter().map(shape));
        slot.key = Some(key);
        slot.sizes = sizes;
        sizes
    }
}

fn four_corners(words: &[u32]) -> bool {
    let [count, at, end, 8, _] = *words else { return false };
    count >= THREADS * 4 && at == 0 && SMALL_HEAD + 8 * u64::from(count) <= u64::from(end)
}

fn corner_pipeline(device: &ID3D12Device, signature: &ID3D12RootSignature, code: &[u8]) -> windows::core::Result<ID3D12PipelineState> {
    let mut desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
        pRootSignature: std::mem::ManuallyDrop::new(Some(signature.clone())),
        CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
        ..Default::default()
    };
    // SAFETY: both references live through creation. Release the extra COM reference on either path.
    unsafe {
        let result = device.CreateComputePipelineState(&desc);
        std::mem::ManuallyDrop::drop(&mut desc.pRootSignature);
        result
    }
}

const CORNERS4: &[u8] = include_bytes!("../../shaders/programs/rays_corners4.dxil");

enum RunWords {
    Inline([u32; 24], u8),
    Heap(Vec<u32>),
}

impl RunWords {
    fn new<const N: usize>(words: [u32; N], inline: bool) -> Self {
        const { assert!(N <= 24) };
        if !inline {
            return Self::Heap(words.to_vec());
        }
        let mut data = [0; 24];
        data[..N].copy_from_slice(&words);
        Self::Inline(data, N as u8)
    }
}

impl std::ops::Deref for RunWords {
    type Target = [u32];
    fn deref(&self) -> &[u32] {
        match self {
            Self::Inline(data, len) => &data[..*len as usize],
            Self::Heap(data) => data,
        }
    }
}

fn by_program(runs: &[Run], grouped: bool, kind: impl Fn(&Run) -> u32 + Copy) -> impl Iterator<Item = (u32, &Run)> {
    let kinds = runs.iter().fold(0u8, |all, run| all | 1 << kind(run));
    let whole = !grouped || kinds.count_ones() < 2;
    (0..8)
        .filter(move |&k| if whole { k == 0 } else { kinds >> k & 1 != 0 })
        .flat_map(move |k| runs.iter().map(move |run| (kind(run), run)).filter(move |&(of, _)| whole || of == k))
}

unsafe fn dispatch_runs(list: &ID3D12GraphicsCommandList7, rays: &rays::Rays, runs: &[Run], wide: Option<&ID3D12PipelineState>, opt: bool) {
    let kind = |run: &Run| (run.step as u32) << 1 | u32::from(wide.is_some() && run.step == Step::Corners && four_corners(&run.words));
    let (mut last, mut outputs) = (None, [0; 2]);
    for (kind, run) in by_program(runs, opt, kind) {
        let wide = wide.filter(|_| kind & 1 != 0);
        // SAFETY: the caller's; programs of ours, whose root signature has these parameters.
        unsafe {
            if last != Some(kind) {
                last = Some(kind);
                list.SetPipelineState(wide.unwrap_or_else(|| rays.program(run.step)));
            }
            list.SetComputeRoot32BitConstants(0, run.words.len() as u32, run.words.as_ptr().cast(), 0);
            list.SetComputeRootShaderResourceView(1, run.from[0]);
            list.SetComputeRootShaderResourceView(2, run.from[1]);
            for (i, to) in [run.to, if run.beside != 0 { run.beside } else { run.to }].into_iter().enumerate() {
                if !opt || outputs[i] != to {
                    outputs[i] = to;
                    list.SetComputeRootUnorderedAccessView(3 + i as u32, to);
                }
            }
            list.Dispatch(if wide.is_some() { run.groups.div_ceil(4) } else { run.groups }, 1, 1);
        }
    }
}

const SHELVES: usize = 11;
const SHELVED: usize = 1024 * MAX_GEOMETRIES;
const GROUPED: usize = 64 * 256;

#[derive(Default)]
pub(super) struct Spare {
    pub(super) opt2: Opt2,
    sizes: SizeCache,
    corners: std::sync::OnceLock<Option<ID3D12PipelineState>>,
    descriptions: Vec<Vec<D3D12_RAYTRACING_GEOMETRY_DESC>>,
    shelves: [Vec<Vec<D3D12_RAYTRACING_GEOMETRY_DESC>>; SHELVES],
    shelved: usize,
    groups: Vec<Vec<Build>>,
    jobs: Vec<Job>,
    geometry: Vec<Geometry>,
    targets: Map<u64, ()>,
}

impl Spare {
    fn wide_corners(&self, device: &ID3D12Device, signature: &ID3D12RootSignature) -> Option<&ID3D12PipelineState> {
        if !structures_opt() || std::env::var("LARP_PC_RT_CORNERS").is_ok_and(|v| rays::enabled(&v)) {
            return None;
        }
        self.corners.get_or_init(|| corner_pipeline(device, signature, CORNERS4).ok()).as_ref()
    }

    fn jobs(&mut self) -> Vec<Job> {
        if rays::cpu_opt2() { std::mem::take(&mut self.jobs) } else { Vec::new() }
    }

    fn keep_jobs(&mut self, mut jobs: Vec<Job>) {
        if rays::cpu_opt2() && jobs.capacity() <= 1024 {
            jobs.clear();
            self.jobs = jobs;
        }
    }

    fn descriptions(&mut self, count: usize) -> Vec<D3D12_RAYTRACING_GEOMETRY_DESC> {
        if self.opt2.0 && (1..=1 << (SHELVES - 1)).contains(&count) {
            let size = count.next_power_of_two();
            let shelf = size.ilog2() as usize;
            let Some(v) = self.shelves[shelf..(shelf + 2).min(SHELVES)].iter_mut().find_map(Vec::pop) else {
                return Vec::with_capacity(size);
            };
            self.shelved -= v.capacity();
            return v;
        }
        if count == 0 || count > MAX_GEOMETRIES {
            return Vec::with_capacity(count);
        }
        let mut v = self.descriptions.pop().unwrap_or_default();
        v.reserve(count);
        v
    }

    fn clear(&mut self, group: &mut Vec<Build>) {
        for mut build in group.drain(..) {
            if self.opt2.0 {
                let room = build.geometries.capacity();
                if (1..1 << SHELVES).contains(&room) && self.shelved + room <= SHELVED {
                    build.geometries.clear();
                    self.shelved += room;
                    self.shelves[room.ilog2() as usize].push(build.geometries);
                }
                continue;
            }
            if self.descriptions.len() < 1024 && (1..=MAX_GEOMETRIES).contains(&build.geometries.capacity()) {
                build.geometries.clear();
                self.descriptions.push(build.geometries);
            }
        }
    }

    fn reclaim(&mut self, groups: &mut Vec<Vec<Build>>) {
        for mut group in groups.drain(..) {
            self.clear(&mut group);
            let keep = if self.opt2.0 {
                group.capacity() != 0 && self.groups.iter().map(Vec::capacity).sum::<usize>() + group.capacity() <= GROUPED
            } else {
                group.capacity() <= 256
            };
            if self.groups.len() < 64 && keep {
                self.groups.push(group);
            }
        }
    }
}

/// Memory of the card's for what lies between the engine's data and a structure: unpacked triangles and corners, the builder's own notes, and
/// the sizes structures can be made smaller to. What one build wrote there is of no use to the next.
pub(super) struct Bench {
    buffer: ID3D12Resource,
    va: u64,
    bytes: u64,
    used: u64,
}

fn checked_input(base: u64, head: u64, bytes: u64) -> Option<(u64, u64)> {
    let start = base.checked_sub(head)?;
    let size = bytes.checked_add(head)?;
    (start != 0 && bytes != 0 && size <= super::super::space::STEP && start.checked_add(size).is_some()).then_some((start, size))
}

// A successful mapping request is not a proof of contiguous backing. Recheck it.
fn ensure_input(bytes: u64, mut prefix: impl FnMut() -> u64, reach: impl FnOnce()) -> bool {
    if prefix() == bytes { return true; }
    reach();
    prefix() == bytes
}

#[test]
fn v713_ray_input_checks_the_tail_and_rechecks_mapping() {
    assert_eq!(checked_input(31, SMALL_HEAD, 8), None);
    assert_eq!(checked_input(0x1000, SMALL_HEAD, 8), Some((0xfe0, 40)));
    assert_eq!(checked_input(u64::MAX - 1, 0, 8), None);
    assert_eq!(checked_input(0x1000, SMALL_HEAD, u64::MAX), None);
    assert!(!ensure_input(72, || 64, || {}));
    let mapped = std::cell::Cell::new(64);
    assert!(ensure_input(72, || mapped.get(), || mapped.set(72)));
    assert!(ensure_input(72, || 72, || panic!("unexpected remap")));
}

/// A structure the engine wants built.
struct Job {
    of: Inputs,
    to: u64,
    /// It is there already and its corners moved.
    again: bool,
    /// The engine's buffer that takes the size it can be made smaller to (0: none).
    size_to: usize,
    of_file: bool,
}

/// One of our programs, with what it reads and writes.
struct Run {
    step: Step,
    words: RunWords,
    from: [u64; 2],
    to: u64,
    /// The second thing it writes, if it does.
    beside: u64,
    groups: u32,
}

/// Bytes of the engine's that a build reads as they are: from which title address, to where on the bench, how many.
struct Taken {
    buffer: ID3D12Resource,
    from: u64,
    to: u64,
    len: u64,
}

/// Resolve the entire source before recording a single copy. Each destination
/// is relative to the start of its validated input until the bench is reserved.
fn covered(mut len: u64, mut part: impl FnMut(u64, u64) -> u64) -> bool {
    let mut offset = 0;
    while len != 0 {
        let n = part(offset, len);
        if n == 0 || n > len { return false; }
        len -= n;
        offset += n;
    }
    true
}

#[test]
fn v713_split_inputs_require_complete_progress() {
    assert!(covered(80, |_, left| left.min(32)));
    assert!(!covered(80, |offset, _| if offset == 0 { 64 } else { 0 }));
    assert!(!covered(80, |_, left| left + 1));
    assert!(covered(0, |_, _| panic!("empty span")));
}

/// Builds that can run beside each other, and what has to run before them.
#[derive(Default)]
struct Batch {
    /// Its builds may run apart ([`Recorder::goes_apart`]): all they read is on the bench.
    apart: bool,
    taken: Vec<Taken>,
    unpacking: Vec<Run>,
    /// What reads the same as the builds.
    beside: Vec<Run>,
    builds: Vec<Build>,
}

pub(super) struct Build {
    to: u64,
    of: Inputs,
    again: bool,
    /// Instances, where they are on the card.
    instances: u64,
    geometries: Vec<D3D12_RAYTRACING_GEOMETRY_DESC>,
    notes: u64,
    /// Where on the bench its smaller size goes, and the engine's buffer for that.
    size: Option<(u64, usize)>,
}

/// An address on the card as our programs take one: on 16 bytes, and what is left of it.
fn split(va: u64) -> (u64, u32) {
    (va & !15, (va & 15) as u32)
}

impl Recorder {
    /// The engine builds structures: for each its record (its sizes, the buffer for its smaller size, what it is made of), where it goes, and
    /// whether it is there already (empty: none of them).
    ///
    /// # Safety
    /// As [`Recorder::begin`]; records of the engine's.
    pub(crate) unsafe fn build(&mut self, records: &[usize], to: &[u64], again: &[u8]) {
        let job = |(i, (&record, &to)): (usize, (&usize, &u64))| {
            let again = again.get(i).is_some_and(|&a| a != 0);
            // SAFETY: the caller's.
            let (of, size_to) = unsafe { (get::<Inputs>(record + 0x28), get::<usize>(record + 0x20)) };
            let small = !again && of.kind != TOP && of.flags & ALLOW_COMPACTION != 0;
            Job { of, to, again, size_to: if small { size_to } else { 0 }, of_file: false }
        };
        let mut jobs = self.spare.jobs();
        jobs.extend(records.iter().zip(to).enumerate().map(job));
        // SAFETY: the caller's.
        unsafe { self.structures(&jobs) };
        self.spare.keep_jobs(jobs);
    }

    /// The engine unpacks structures of the game's files: they are built out of the geometry that came with them.
    ///
    /// # Safety
    /// As [`Self::build`].
    pub(crate) unsafe fn unpack(&mut self, to: &[u64], records: &[usize]) {
        let known = records.iter().zip(to).filter(|(record, to)| **record != 0 && **to != 0);
        let mut jobs = self.spare.jobs();
        // SAFETY: the caller's.
        jobs.extend(known.map(|(&record, &to)| Job { of: unsafe { get(record + 0x28) }, to, again: false, size_to: 0, of_file: true }));
        // SAFETY: the caller's.
        unsafe { self.structures(&jobs) };
        self.spare.keep_jobs(jobs);
    }

    /// The engine makes structures smaller: from where, to where.
    ///
    /// Large streaming bursts are split into preemptible command-list chunks (`LARP_RT_COMPACT_CHUNK`, default 16; 0 = unchunked)
    /// while still compacting 100% of requested destinations before returning so every `to` remains immediately valid for TLAS references.
    ///
    /// # Safety
    /// As [`Recorder::begin`].
    pub(crate) unsafe fn make_small(&mut self, from: &[u64], to: &[u64]) {
        // SAFETY: the caller's, all the way down.
        unsafe {
            self.make_small_chunked(from, to, compact_chunk());
        }
    }

    pub(super) unsafe fn make_small_chunked(&mut self, from: &[u64], to: &[u64], chunk: usize) {
        // SAFETY: the caller's, all the way down.
        unsafe {
            if from.is_empty() || !self.shared().rays.on() || !self.begin() {
                return;
            }
            self.barriers();
            self.traces();
            let mut list = self.list();
            self.mark(clock::COMPACT, || "Acceleration structure compaction".into());
            if super::layouts::narrow() {
                self.tracker.emit(&list);
                rays::before_compact(&list);
            } else {
                self.tracker.memory();
                self.tracker.emit(&list);
            }
            let total = from.len().min(to.len());
            let mut in_chunk = 0usize;
            for (idx, (&from_va, &to_va)) in from.iter().zip(to).enumerate() {
                let r = self.shared();
                let (Some((_, Some(source))), Some((room, _))) = (r.rays.at(from_va), r.rays.at(to_va)) else {
                    r.why("a structure to be made smaller that was never built, or has no memory of ours");
                    continue;
                };
                if source.flags & ALLOW_COMPACTION == 0 || source.small {
                    r.why("a structure to be made smaller that was not built for it");
                    self.structures(&[Job { of: Inputs::of_nothing(), to: to_va, again: false, size_to: 0, of_file: false }]);
                    continue;
                }
                debug_assert!(room != 0);
                list.CopyRaytracingAccelerationStructure(to_va, from_va, D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_COMPACT);
                r.rays.made_small(from_va, to_va);
                r.rays.counts.made_small.fetch_add(1, Relaxed);
                in_chunk += 1;
                if chunk > 0 && in_chunk >= chunk && idx + 1 < total {
                    rays::after_compact(&list);
                    self.worked = true;
                    self.split();
                    if !self.begin() {
                        self.shared().why("no list for compaction chunk");
                        return;
                    }
                    list = self.list();
                    self.mark(clock::COMPACT, || "Acceleration structure compaction".into());
                    // Flush any `enter(false)` barrier on the newly opened chunk list and re-establish AS compact sync.
                    self.tracker.emit(&list);
                    if super::layouts::narrow() && (self.compute_queue || listing::on()) {
                        rays::before_compact(&list);
                    }
                    in_chunk = 0;
                }
            }
            if in_chunk > 0 {
                rays::after_compact(&list);
                self.worked = true;
            }
        }
    }

    /// The structure an entry of a table names. One that was never built is one with nothing in it.
    ///
    /// # Safety
    /// As [`Recorder::begin`].
    pub(super) unsafe fn structure_of(&mut self, n: usize, i: usize, entry: u32) -> u64 {
        // SAFETY: the caller's.
        unsafe { self.traces() };
        let r = self.shared();
        // SAFETY: the caller's.
        match unsafe { self.structure_named(n, i, entry) } {
            Some(at) if r.rays.at(at).is_some_and(|(_, built)| built.is_some()) => at,
            // (Nothing is shown there, or nobody built it. While a world loads the engine's programs name structures it has memory for and has never
            // had built: there is nothing in them.)
            other => {
                if let Some(at) = other
                    && r.rays.on()
                {
                    if r.rays.at(at).is_some() {
                        r.rays.counts.early.fetch_add(1, Relaxed);
                    } else {
                        r.why_of("a structure for rays where none has memory", || format!("{at:#x}"));
                    }
                }
                r.rays.nothing
            }
        }
    }

    /// The address in the record there, whether something is built at it or not.
    ///
    /// # Safety
    /// As [`Recorder::begin`].
    pub(super) unsafe fn structure_named(&mut self, n: usize, i: usize, entry: u32) -> Option<u64> {
        // SAFETY: the caller's; a record of ours has eight words.
        let at = unsafe {
            let record = self.cell(n, i, entry).record;
            if record == 0 { None } else { records::structure_of(&get::<records::Words>(record as usize)) }
        };
        at.filter(|&at| at != 0)
    }

    unsafe fn structures(&mut self, jobs: &[Job]) {
        // SAFETY: the caller's, all the way down.
        unsafe {
            if jobs.is_empty() || !self.shared().rays.on() || !self.begin() {
                return;
            }
            self.barriers();
            if self.apart.is_empty() {
                // (From the start of the bench: builds of an earlier list that work there have to be through.)
                self.traces();
                if let Some(b) = &mut self.bench {
                    b.used = 0;
                }
            }
            let r = self.shared();
            let mut batch = Batch { apart: self.goes_apart(), ..Default::default() };
            for job in jobs {
                if let Err(why) = self.prepare(&mut batch, job) {
                    r.why(&why);
                    // Rays may come to it nevertheless: then there is nothing in it.
                    if let Some((room, None)) = r.rays.at(job.to)
                        && room >= r.rays.least
                        && job.of.count != 0
                    {
                        let _ = self.prepare(&mut batch, &Job { of: Inputs::of_nothing(), to: job.to, again: false, size_to: 0, of_file: false });
                    }
                }
            }
            self.finish(&mut batch);
            if listing::rays() {
                for job in jobs.iter().filter(|j| j.of.kind == TOP) {
                    let mut instances = vec![0u8; 64 * job.of.count as usize];
                    if r.space.read(r.space.title_address(job.of.at), instances.as_mut_ptr(), instances.len() as u64) {
                        listing::lay(format!("-top-{:x}.bin", job.to), instances);
                    }
                }
            }
            if listing::on() {
                let pipe = if self.compute_queue { Pipe::Async } else { Pipe::Compute };
                let what: Vec<String> = jobs.iter().map(|j| format!("{:#x}{} of {}", j.to, if j.again { " again" } else { "" }, j.of.count)).collect();
                self.write_down(pipe, &format!("structures {}", what.join(", ")), None, None, None);
            }
        }
    }

    /// Keeps all that rays can hit for files beside the frame's list, if it is wanted ([`listing::rays`]).
    ///
    /// # Safety
    /// As [`Recorder::begin`].
    pub(crate) unsafe fn keep_rays(&mut self) {
        // SAFETY: the caller's; buffers that live as long as the renderer.
        unsafe {
            if !listing::rays() || !self.begin() {
                return;
            }
            self.barriers();
            self.traces();
            let (list, r) = (self.list(), self.shared());
            self.tracker.memory();
            self.tracker.emit(&list);
            for (end, buffer, bytes) in r.rays.all() {
                listing::keep(&list, &r.device, end.into(), buffer, 0, bytes);
            }
            listing::lay("-structures.txt".into(), r.rays.text().into_bytes());
            listing::lay("-past.txt".into(), r.rays.past().into_bytes());
            self.tracker.memory();
            self.worked = true;
        }
    }

    /// The card's address of bytes of the engine's (0: they are nowhere).
    fn on_card(&mut self, address: u64, len: u64) -> u64 {
        let space = &self.shared().space;
        let address = space.title_address(address);
        if len == 0 || len > super::super::space::STEP || !Space::holds(address, len)
            || !ensure_input(len, || space.backed_prefix(address, len), || self.reach("a ray structure's input", address, len)) {
            static SKIPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = SKIPPED.fetch_add(1, Relaxed) + 1;
            if n.is_power_of_two() {
                tracing::warn!(n, len, backed = space.backed_prefix(address, len.min(super::super::space::STEP)), "V713_DXR rejected an incomplete ray input");
            }
            return 0;
        }
        let va = space.va(address);
        if va != 0 { self.reads_at(address, len); }
        va
    }

    /// Direct reads require one resource. A bench copy can safely join multiple
    /// independently backed runs. A rejected job drops the entire local plan.
    fn ray_source(&mut self, address: u64, len: u64, copy: bool, plan: &mut Vec<Taken>) -> u64 {
        if !copy { return self.on_card(address, len); }
        let space = &self.shared().space;
        let base = space.title_address(address);
        if len == 0 || len > super::super::space::STEP || !Space::holds(base, len) { return 0; }
        let complete = covered(len, |offset, left| {
            let address = base + offset;
            let mut n = space.backed_prefix(address, left);
            if n == 0 {
                self.reach("a ray copy segment", address, left);
                n = space.backed_prefix(address, left);
            }
            if n == 0 { return 0; }
            let Some((resource, from)) = space.place(address) else { return 0 };
            self.reads_at(address, n);
            plan.push(Taken { buffer: resource.clone(), from, to: offset, len: n });
            n
        });
        if complete { space.va(base) } else { 0 }
    }

    /// Room on the bench, which was seen to have it.
    fn bench(&mut self, bytes: u64) -> u64 {
        let b = self.bench.as_mut().expect("a bench");
        let at = b.used;
        b.used = (at + bytes).next_multiple_of(256);
        debug_assert!(b.used <= b.bytes);
        b.va + at
    }

    /// Adds a job to those that can run beside each other. What is in the way of it runs first.
    unsafe fn prepare(&mut self, batch: &mut Batch, job: &Job) -> Result<(), String> {
        let r = self.shared();
        let all = &r.rays;
        let reuse = rays::cpu_opt();
        let (room, before) = all.at(job.to).ok_or("a structure without memory of ours")?;
        let top = job.of.kind == TOP;
        let mut geometries = if reuse { std::mem::take(&mut self.spare.geometry) } else { Vec::new() };
        // SAFETY: the caller's: geometry the engine has described.
        unsafe { job.of.geometries_into(&mut geometries) };
        let res = unsafe { self.prepare_geoms(batch, job, room, before, top, reuse, &geometries) };
        if reuse && geometries.capacity() <= 1024 {
            geometries.clear();
            self.spare.geometry = geometries;
        }
        res
    }

    unsafe fn prepare_geoms(
        &mut self,
        batch: &mut Batch,
        job: &Job,
        room: u64,
        before: Option<Built>,
        top: bool,
        reuse: bool,
        geometries: &[Geometry],
    ) -> Result<(), String> {
        let r = self.shared();
        let all = &r.rays;
        if geometries.iter().any(|g| g.checked_bytes().is_none()) {
            return Err("V713_DXR invalid ray input stride or span".into());
        }
        let sum = job.of.sum(geometries);
        let again = job.again && before.is_some_and(|b| b.sum == sum && b.flags & ALLOW_UPDATE != 0);
        // (Asked now: what the engine was told once may have been for fewer instances.)
        let ask = || all.sizes(&job.of, geometries);
        let sizes = if structures_opt() { self.spare.sizes.get(self.spare.opt2, &job.of, geometries, sum, ask) } else { ask() };
        if !again && sizes[0] > room {
            return Err("a structure that takes more than its memory".into());
        }
        let notes = sizes[if again { 2 } else { 1 }].max(256).next_multiple_of(256);

        // Where everything is, before anything is written down of it.
        let instances = if top { self.on_card(job.of.at, 64 * u64::from(job.of.count)) } else { 0 };
        if top && job.of.count != 0 && instances == 0 {
            return Err("a structure whose instances are nowhere".into());
        }
        let mut places = Vec::with_capacity(geometries.len());
        let mut plan = Vec::new();
        for g in geometries {
            let [numbers, corners] = g.bytes();
            let start_part = plan.len();
            let numbers_at = if numbers != 0 && g.of_triangles() && g.counts().0 != 0 {
                self.ray_source(g.numbers_at(), numbers, batch.apart && !g.packed(), &mut plan)
            } else { 0 };
            let middle = plan.len();
            // (What says how to read small corners lies in front of them.)
            let head = if g.small() { SMALL_HEAD } else { 0 };
            let corners_at = if corners != 0 {
                let (start, len) = checked_input(g.corners_at(), head, corners).ok_or("V713_DXR invalid corner span")?;
                let at = self.ray_source(start, len, batch.apart && !g.small(), &mut plan);
                if at == 0 { 0 } else { at + head }
            } else { 0 };
            if numbers != 0 && g.counts().0 != 0 && numbers_at == 0 || corners != 0 && corners_at == 0 {
                return Err("V713_DXR incomplete geometry backing, skipped build".into());
            }
            places.push(([numbers_at, corners_at], [middle - start_part, plan.len() - middle]));
        }

        if top && crash::on() {
            // SAFETY: the caller's.
            unsafe { self.look_at(job) };
        }
        let descriptions = if top { 64 * u64::from(job.of.count) } else { 0 };
        // (What the builder would read where the engine has it is taken from there first: a build that runs apart may still read when the card
        // writes the next corners there.)
        let apart = batch.apart;
        let taken = |g: &Geometry, i: usize| if apart && g.unpacked()[i] == 0 { g.bytes()[i].next_multiple_of(256) } else { 0 };
        let taken_bytes: u64 = geometries.iter().map(|g| taken(g, 0) + taken(g, 1)).sum();
        let needs = notes + 512 + descriptions + taken_bytes + geometries.iter().map(|g| g.unpacked().iter().sum::<u64>()).sum::<u64>();
        // SAFETY: the caller's.
        unsafe { self.make_room(batch, needs, job.to) }?;
        if reuse && batch.builds.capacity() == 0 {
            batch.builds = self.spare.groups.pop().unwrap_or_default();
        }
        let descriptors = if reuse { self.spare.descriptions(geometries.len()) } else { Vec::with_capacity(geometries.len()) };
        let mut build = Build { to: job.to, of: job.of, again, instances, geometries: descriptors, notes: 0, size: None };
        let triangles: u32 = geometries.iter().map(Geometry::triangles).sum();
        let kept = if top { 4 * u64::from(job.of.count) } else { 4 * (geometries.len() as u64 + 2) + 36 * u64::from(triangles) };
        let is = Built { flags: job.of.wanted(), sum, small: again && before.is_some_and(|b| b.small) };
        let place = if reuse && again && !top { all.updated(job.to, is, kept) } else { all.built(job.to, is, kept, top) };

        let mut first = 0;
        let mut parts = plan.into_iter();
        for (i, (g, &([mut numbers_at, mut corners_at], counts))) in geometries.iter().zip(&places).enumerate() {
            let [numbers, corners] = g.unpacked();
            if numbers != 0 {
                let to = self.bench(numbers);
                let (from, at) = split(numbers_at);
                // The packed header can describe more triangles than this job reads.
                // Never infer the end of its index table from this job's count.
                let end = self.end_of(g.numbers_at(), at, u64::MAX);
                let words = RunWords::new([g.triangles(), at, end, g.counts().1, u32::from(g.turned())], reuse);
                batch.unpacking.push(Run { step: Step::Triangles, words, from: [from; 2], to, beside: 0, groups: g.triangles().div_ceil(THREADS * TRIANGLES_A_THREAD) });
                numbers_at = to;
            } else {
                if g.turned() {
                    r.why("a geometry whose triangles are turned and not packed");
                }
                if numbers_at != 0 && taken(g, 0) != 0 {
                    numbers_at = self.take(batch, g.bytes()[0], parts.by_ref().take(counts[0]));
                }
            }
            if corners != 0 {
                let to = self.bench(corners);
                let (from, at) = split(corners_at - SMALL_HEAD);
                let end = self.end_of(g.corners_at() - SMALL_HEAD, at, SMALL_HEAD + g.bytes()[1]);
                let words = RunWords::new([g.counts().1, at, end, g.stride() as u32, 0], reuse);
                batch.unpacking.push(Run { step: Step::Corners, words, from: [from; 2], to, beside: 0, groups: g.counts().1.div_ceil(THREADS) });
                corners_at = to;
            } else if corners_at != 0 && taken(g, 1) != 0 {
                corners_at = self.take(batch, g.bytes()[1], parts.by_ref().take(counts[1]));
            }
            // (Rows of four floats, in the record itself.)
            let rows = match g.transform() {
                0 => [1.0f32, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
                // SAFETY: the caller's.
                at => unsafe { get(at as usize) },
            };
            let moved = if g.transform() == 0 {
                0
            } else {
                let (at, to) = self.room(48, 16);
                // SAFETY: room for them.
                unsafe { to.cast::<[f32; 12]>().write_unaligned(rows) };
                r.views.tables.va + at
            };
            build.geometries.push(g.for_card([moved, numbers_at, corners_at]));
            if place != NOWHERE {
                let ((from, at), (others, numbers_from)) = (split(corners_at), split(numbers_at));
                let here = if g.counts().1 == 0 { 0 } else { g.triangles() };
                let mut words = [0u32; 24];
                words[..12].copy_from_slice(&rows.map(f32::to_bits));
                words[12..16].copy_from_slice(&[here, first, i as u32, geometries.len() as u32]);
                words[16..20].copy_from_slice(&[g.corners_format(), if g.small() { 12 } else { g.stride() as u32 }, at, g.counts().1]);
                words[20..].copy_from_slice(&[g.number_bytes(), numbers_from, place, triangles]);
                let words = RunWords::new(words, reuse);
                let of_nothing = r.nothing.va;
                let from = [if from == 0 { of_nothing } else { from }, if others == 0 { of_nothing } else { others }];
                batch.beside.push(Run { step: Step::Positions, words, from, to: all.pool(), beside: 0, groups: here.div_ceil(THREADS).max(1) });
            }
            first += g.triangles();
        }
        if top && job.of.count != 0 {
            let (table, [low, high, entries]) = all.places();
            let (from, at) = split(instances);
            let words = RunWords::new([job.of.count, at, place, low, high, entries], reuse);
            let beside = self.bench(descriptions);
            build.instances = beside;
            batch.unpacking.push(Run { step: Step::Instances, words, from: [from, table], to: all.pool(), beside, groups: job.of.count.div_ceil(THREADS) });
        }
        build.notes = self.bench(notes);
        if job.size_to != 0 {
            build.size = Some((self.bench(8), job.size_to));
        }
        batch.builds.push(build);
        if rays::cpu_opt2() {
            self.spare.targets.insert(job.to, ());
        }

        let c = &all.counts;
        if top {
            c.of_instances.fetch_add(1, Relaxed);
            c.instances.fetch_add(job.of.count.into(), Relaxed);
        } else {
            if again { &c.updated } else { &c.built }.fetch_add(1, Relaxed);
            c.anew.fetch_add(u64::from(job.again && !again), Relaxed);
            c.of_files.fetch_add(u64::from(job.of_file), Relaxed);
            c.triangles.fetch_add(triangles.into(), Relaxed);
        }
        Ok(())
    }

    /// What the instances of a structure name that the builder must not see ([`crash`]): read from the card's memory, slowly.
    unsafe fn look_at(&self, job: &Job) {
        let r = self.shared();
        for i in 0..job.of.count {
            let mut d = [0u32; 16];
            // SAFETY: our own words; memory that was seen to be there.
            if !unsafe { r.space.read(r.space.title_address(job.of.at + 64 * u64::from(i)), d.as_mut_ptr().cast(), 64) } {
                r.why("instances that cannot be read");
                return;
            }
            let at = u64::from(d[14]) | u64::from(d[15]) << 32;
            let bad = match r.rays.at(at) {
                Some((_, Some(built))) if built.flags & !0x3f == 0 => None,
                Some((_, Some(_))) => Some("an instance of a structure with odd flags"),
                Some((_, None)) => Some("an instance of a structure nobody built"),
                None if at == 0 => Some("an instance of no structure"),
                None if r.rays.holds(at) => Some("an instance of a structure that was given back or never taken"),
                None => Some("an instance of a structure that is not ours"),
            };
            if let Some(why) = bad {
                r.why_of(why, || format!("{i} of {} for {:#x}: {d:x?}", job.of.count, job.to));
            }
            if d[..12].iter().any(|f| f & 0x7f80_0000 == 0x7f80_0000) {
                r.why_of("an instance that lies nowhere", || format!("{i} of {} for {:#x}: {d:x?}", job.of.count, job.to));
            }
        }
    }

    /// How far a program of ours may read from an address of the engine's on, counted from the 16 bytes it lies in (`at` behind them).
    fn end_of(&self, address: u64, at: u32, maximum: u64) -> u32 {
        let space = &self.shared().space;
        (space.backed_prefix(space.title_address(address), maximum) + u64::from(at)).min(0xffff_fff0) as u32 & !3
    }

    /// Sees to it that the bench has room for a build. (`to`: what is built there twice is built one after the other.)
    unsafe fn make_room(&mut self, batch: &mut Batch, bytes: u64, to: u64) -> Result<(), String> {
        let full = self.bench.as_ref().is_none_or(|b| b.used + bytes > b.bytes);
        let twice = if rays::cpu_opt2() {
            self.spare.targets.contains_key(&to)
        } else {
            batch.builds.iter().chain(self.apart.iter().flatten()).any(|b| b.to == to)
        };
        if full || twice {
            // SAFETY: the caller's.
            unsafe {
                self.finish(batch);
                self.build_here();
            }
        }
        if self.bench.as_ref().is_none_or(|b| bytes > b.bytes) {
            let r = self.shared();
            let bytes = bytes.next_power_of_two().max(BENCH);
            let buffer = rays::own_buffer(&r.device, bytes)?;
            // SAFETY: a plain query.
            let va = unsafe { buffer.GetGPUVirtualAddress() };
            if let Some(old) = self.bench.replace(Bench { buffer, va, bytes, used: 0 }) {
                r.rays.no_longer(old.buffer);
            }
        }
        Ok(())
    }

    /// Whether what is built now can run on its paired async `BESIDE` queue, beside the lists that follow this one.
    /// Compute-queue builds in GTA VI immediately emit `Order::Write` (0/31,680 live overlap at 50.6 GiB bench copy cost),
    /// so async `BESIDE` is restricted to graphics-queue builds unless `LARP_T4_P78_BUILDS=all` is explicitly requested.
    fn goes_apart(&self) -> bool {
        // (A frame that is written down has everything in its lists.)
        let allow_queue = !self.compute_queue || beside_compute_on();
        allow_queue && beside_on() && !listing::on() && self.shared().lists.beside()
    }

    /// Bytes at a title address, taken to the bench. Where they are then.
    fn take(&mut self, batch: &mut Batch, len: u64, parts: impl Iterator<Item = Taken>) -> u64 {
        let to = self.bench(len);
        batch.taken.extend(parts.map(|mut part| {
            part.to += to;
            part
        }));
        to
    }

    /// What comes next in the list reads or changes structures: those that are being built are waited for ([`Open::traces`]), and those that
    /// wait for the list's end are built now.
    ///
    /// # Safety
    /// As [`Recorder::begin`].
    pub(super) unsafe fn traces(&mut self) {
        if let Some(open) = &mut self.open {
            open.traces = true;
        }
        if !self.apart.is_empty() {
            // SAFETY: the caller's.
            unsafe { self.build_here() };
        }
    }

    /// Records the builds that wait into the open list. (They change nothing that is set for draws or dispatches.)
    unsafe fn build_here(&mut self) {
        let mut groups = std::mem::take(&mut self.apart);
        if !groups.is_empty() && self.open.is_some() {
            rays::before_build(&self.list());
            // SAFETY: the caller's.
            unsafe { self.builds(&groups) };
            if rays::cpu_opt() {
                self.spare.reclaim(&mut groups);
                self.apart = groups;
            }
            self.shared().rays.counts.in_line.fetch_add(1, Relaxed);
        }
        self.spare.targets.clear();
        if let Some(b) = &mut self.bench {
            b.used = 0;
        }
    }

    /// The builds that wait, in a list by itself for the paired `BESIDE + which` async compute queue. It runs behind the list that was just sent,
    /// which put everything they read on the bench; whoever reads or changes structures waits for it.
    ///
    /// # Safety
    /// As [`Recorder::begin`]; no list is open.
    pub(super) unsafe fn build_apart(&mut self, mut open: Open) {
        let mut groups = std::mem::take(&mut self.apart);
        let r = self.shared();
        open.name = listing::number();
        work::begins(&open);
        self.open = Some(open);
        // (What the builds before these wrote.)
        rays::before_build(&self.list());
        // SAFETY: the caller's.
        unsafe { self.builds(&groups) };
        self.spare.targets.clear();
        if rays::cpu_opt() {
            self.spare.reclaim(&mut groups);
            self.apart = groups;
        }
        let Some(mut open) = self.open.take() else { return };
        if let Some(clock) = clock::running() {
            clock.close(&mut open);
        }
        work::ends(&open);
        trail::ends(&open);
        // SAFETY: a list of ours, recorded on this thread.
        if let Err(e) = unsafe { open.list.Close() } {
            r.why(&format!("a list of builds that does not close: {e}"));
            r.lists.drop_broken(open);
            return;
        }
        crash::sent(&mut open);
        r.rays.counts.apart.fetch_add(1, Relaxed);
        r.lists.send_beside(open, self.token);
    }

    /// Records everything of a batch but its builds. Those wait for the list's end, or come right behind it.
    unsafe fn finish(&mut self, batch: &mut Batch) {
        let next = Batch { apart: batch.apart, ..Default::default() };
        let batch = std::mem::replace(batch, next);
        if batch.builds.is_empty() {
            return;
        }
        let r = self.shared();
        let list = self.list();
        if !batch.unpacking.is_empty() || !batch.beside.is_empty() || !batch.taken.is_empty() {
            self.mark(clock::UNPACKING, || "structures for rays: unpacking".into());
        }
        if super::layouts::narrow() {
            self.tracker.emit(&list);
            if !batch.unpacking.is_empty() || !batch.beside.is_empty() || !batch.taken.is_empty() {
                rays::before_unpack(&list);
            }
        } else {
            self.tracker.memory();
            self.tracker.emit(&list);
        }
        // SAFETY: the caller's list; buffers that live as long as it runs; programs of ours, whose root signature has these parameters.
        unsafe {
            let opt = structures_opt();
            let wide = self.spare.wide_corners(&r.device, &r.rays.signature);
            if !batch.unpacking.is_empty() || !batch.beside.is_empty() {
                list.SetComputeRootSignature(&r.rays.signature);
                self.state = 0;
                self.sets[1] = Set::default();
            }
            if let Some(bench) = &self.bench {
                for t in &batch.taken {
                    r.rays.counts.copied.fetch_add(t.len, Relaxed);
                    list.CopyBufferRegion(&bench.buffer, t.to - bench.va, &t.buffer, t.from, t.len);
                }
            }
            dispatch_runs(&list, &r.rays, &batch.unpacking, wide, opt);
            if !batch.unpacking.is_empty() || !batch.taken.is_empty() {
                rays::before_build(&list);
                r.rays.counts.unpacked.fetch_add(batch.unpacking.iter().filter(|r| r.step != Step::Instances).count() as u64, Relaxed);
            }
            dispatch_runs(&list, &r.rays, &batch.beside, wide, opt);
        }
        if super::layouts::narrow() {
            let after = if self.compute_queue {
                super::waits::Wait::COMPUTE_DONE.for_compute().unwrap_or(super::waits::Wait::FULL)
            } else {
                super::waits::Wait::COMPUTE_DONE
            };
            self.tracker.wait(after);
        } else {
            self.tracker.memory();
        }
        self.worked = true;
        self.apart.push(batch.builds);
        if !batch.apart {
            // SAFETY: the caller's.
            unsafe { self.build_here() };
        }
    }

    /// Records builds, each group behind the one before it.
    unsafe fn builds(&mut self, groups: &[Vec<Build>]) {
        let list = self.list();
        for group in groups {
            // SAFETY: the caller's.
            unsafe { self.group(&list, group) };
        }
    }

    unsafe fn group(&mut self, list: &ID3D12GraphicsCommandList7, builds: &[Build]) {
        let r = self.shared();
        // SAFETY: the caller's list; buffers that live as long as it runs.
        unsafe {
            for b in builds {
                let (id, label) = match (b.of.kind == TOP, b.again) {
                    (true, true) => (clock::TOP_REFIT, "TLAS refit"),
                    (true, false) => (clock::TOPS, "TLAS build"),
                    (false, true) => (clock::REFIT, "BLAS refit"),
                    (false, false) => (clock::STRUCTURES, "BLAS build"),
                };
                self.mark(id, || label.into());
                self.crumb(|| format!("build {:#x} kind {} of {} flags {:#x}{}", b.to, b.of.kind, b.of.count, b.of.wanted(), if b.again { " again" } else { "" }));
                let flags = if b.again { r.rays.again(b.of.wanted()) } else { b.of.wanted() };
                let count = if b.of.kind == TOP { b.of.count } else { b.geometries.len() as u32 };
                let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                    DestAccelerationStructureData: b.to,
                    Inputs: rays::inputs(b.of.kind, flags, count, b.instances, &b.geometries),
                    SourceAccelerationStructureData: if b.again { b.to } else { 0 },
                    ScratchAccelerationStructureData: b.notes,
                };
                let size = b.size.map(|(at, _)| D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC {
                    DestBuffer: at,
                    InfoType: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_COMPACTED_SIZE,
                });
                list.BuildRaytracingAccelerationStructure(&desc, size.as_ref().map(std::slice::from_ref));
            }
            let has_sizes = builds.iter().any(|b| b.size.is_some());
            rays::after_build(list, has_sizes);
            // The engine's processor reads the sizes some frames from now. Until then they say nothing.
            let mut copied = false;
            for (at, object) in builds.iter().filter_map(|b| b.size) {
                let address = r.space.title_address(self.arguments_in(object, 0));
                self.reach("a ray structure's size", address, 8);
                self.answers_at(address, 8);
                // Synchronize with live `Space::compact_step()` via `relocate_lock.read()` + `wait_relocation()`.
                let _ = r.space.write_zero_u64(address);
                let (Some((buffer, to)), Some(bench)) = (r.space.place(address), &self.bench) else {
                    r.why("a structure's smaller size has nowhere to go");
                    continue;
                };
                list.CopyBufferRegion(buffer, to, &bench.buffer, at - bench.va, 8);
                copied = true;
            }
            if copied {
                rays::after_postbuild_copy(list);
            }
        }
    }
}

/// Maximum BLAS compactions per command-list chunk before splitting (`LARP_RT_COMPACT_CHUNK`, default 16; 0 = unchunked).
fn compact_chunk() -> usize {
    static CHUNK: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CHUNK.get_or_init(|| {
        std::env::var("LARP_RT_COMPACT_CHUNK")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(16)
    })
}

/// Whether builds may run on a queue of their own beside the graphics queue: `LARP_T4_P78_BUILDS=1` (graphics only) or `all` (graphics + compute).
/// The idea and its switch are the classic version's (`crates/larp-gpu/src/t4.rs`).
pub(super) fn beside_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        // (The tests are of builds that run there.)
        let on = cfg!(test) || matches!(std::env::var("LARP_T4_P78_BUILDS").as_deref().map(str::trim), Ok("1" | "on" | "true" | "yes" | "all"));
        tracing::info!(
            "PC renderer: structures for rays are built {}",
            if on && beside_compute_on() {
                "beside all queues (graphics + async compute)"
            } else if on {
                "beside the graphics queue"
            } else {
                "in the engine's order"
            }
        );
        on
    })
}

fn beside_compute_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_T4_P78_BUILDS")
            .is_ok_and(|v| v.trim().eq_ignore_ascii_case("all"))
    })
}

/// (The least a packed buffer is, for a source that says nothing.)
const _: () = assert!(PACKED_HEAD == 12 && NOWHERE == u32::MAX);
