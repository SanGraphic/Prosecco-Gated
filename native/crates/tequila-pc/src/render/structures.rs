//! The recorder's part of [`super::super::rays`]: structures are built, brought up to date, made smaller, and bound.
use super::super::fast::Map;
pub(crate) use super::super::rays::rt_pool_stats;
pub(super) use super::super::rays::structures_opt;
use super::super::rays::{self, ALLOW_COMPACTION, ALLOW_UPDATE, Built, FAST_BUILD, FAST_TRACE, Geometry, Inputs, MAX_GEOMETRIES, NOWHERE, PACKED_HEAD, PERFORM_UPDATE, Prebuild, Program as Step, SMALL_HEAD, TOP};
use super::super::records;
use super::*;

/// Steady high-watermark ceiling for per-recorder RT `Bench` buffers (`32 MiB`).
/// Only freak single-build spikes strictly above `BENCH` decay back down under default zero-churn mode.
const BENCH: u64 = 32 << 20;
/// Wave D3.4 zero-churn initial per-recorder RT `Bench` size (`16 MiB`, kill-switch `LARP_RT_BENCH_INIT_16=0` -> `32 MiB`).
/// Low/medium workers stay permanently at `16 MiB` (saving `~64–96 MiB` vs `32 MiB`); heavy workers grow monotonically
/// once to `32 MiB` and never oscillate (`0` runtime shrink/grow `CreateCommittedResource` churn).
const BENCH_INIT: u64 = 16 << 20;
/// Lower scratch floor used ONLY when opt-in `LARP_RT_BENCH_SHRINK=1` is explicitly enabled under VRAM pressure.
const BENCH_PRESSURE_FLOOR: u64 = 4 << 20;
/// Active low-demand shrink window under pressure (`60` frames = 2 s at 30 FPS).
const BENCH_ACTIVE_SHRINK_FRAMES: usize = 60;
/// Consecutive zero-build idle frames before full `0 MiB` bench release under pressure (`90`f = 3 s over budget,
/// `60`f = 2 s when over physical VRAM).
const BENCH_IDLE_RELEASE_FRAMES: u64 = 90;
const BENCH_IDLE_RELEASE_OVER_PHYS: u64 = 60;
/// Threads of a group of our programs, and what one thread of the unpacking of triangles does.
const THREADS: u32 = 64;
const TRIANGLES_A_THREAD: u32 = 2;

/// Keep the previous decode table, scratch reservations and position/build ordering with LARP_PC_RT_BATCH_OPT=0.
fn batch_opt() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| super::super::dlss_inputs::says("LARP_PC_RT_BATCH_OPT"))
}

// A refit reads the old BLAS in place. For the observed NVIDIA fast-build
// class we can instead build from the current vertices. A compacted result
// has its own size contract and must never be treated as a full allocation.
fn hf29_plan(guard: bool, compatible: bool, small: bool, room: u64, sizes: [u64; 3]) -> Result<(bool, u64), &'static str> {
    // A guarded allocation keeps full capacity through compaction. A legacy
    // compact allocation below the bound can only take an in-place update.
    let again = compatible && (!guard || (small && room < sizes[0]));
    if !again && sizes[0] > room {
        return Err("a structure that takes more than its memory");
    }
    if room == 0 || sizes[0] == 0 {
        return Err("V72_HF29 empty acceleration structure allocation");
    }
    let scratch = sizes[if again { 2 } else { 1 }]
        .max(256)
        .checked_next_multiple_of(256)
        .ok_or("V72_HF29 invalid scratch size")?;
    Ok((again, scratch))
}

#[test]
fn hf29_destination_and_scratch_follow_the_selected_operation() {
    let sizes = [8192, 4097, 1536];
    assert_eq!(hf29_plan(true, true, false, 8192, sizes), Ok((false, 4352)));
    assert_eq!(hf29_plan(true, true, true, 4096, sizes), Ok((true, 1536)));
    assert_eq!(hf29_plan(true, true, true, 8192, sizes), Ok((false, 4352)));
    assert!(hf29_plan(true, false, true, 4096, sizes).is_err());
    assert!(hf29_plan(true, true, false, 8191, sizes).is_err());
    assert!(hf29_plan(true, true, true, 0, sizes).is_err());
    assert!(hf29_plan(true, true, false, 8192, [0; 3]).is_err());
    assert!(hf29_plan(true, true, false, 8192, [8192, u64::MAX, 0]).is_err());
    assert_eq!(hf29_plan(false, true, false, 8192, sizes), Ok((true, 1536)));
    assert_eq!(hf29_plan(true, false, false, 8192, sizes), Ok((false, 4352)));
}

#[allow(clippy::too_many_arguments)]
fn hf29_smart_plan(
    guard: bool,
    smart_refit: bool,
    compatible: bool,
    topology_match: bool,
    small: bool,
    refit_streak: u16,
    refit_period: u16,
    room: u64,
    sizes: [u64; 3],
) -> Result<(bool, u64), &'static str> {
    if !guard || !smart_refit {
        return hf29_plan(guard, compatible, small, room, sizes);
    }
    if room == 0 || sizes[0] == 0 {
        return Err("V72_HF29 empty acceleration structure allocation");
    }
    let update_scratch = sizes[2].max(256).checked_next_multiple_of(256);
    let can_refit = compatible
        && topology_match
        && !small
        && room >= sizes[0]
        && refit_streak < refit_period
        && sizes[2] > 0
        && update_scratch.is_some();
    if can_refit {
        return Ok((true, update_scratch.unwrap()));
    }
    if sizes[0] > room {
        return Err("a structure that takes more than its memory");
    }
    let scratch = sizes[1]
        .max(256)
        .checked_next_multiple_of(256)
        .ok_or("V72_HF29 invalid scratch size")?;
    Ok((false, scratch))
}

const SIZE_SLOTS: usize = 256;
const SIZE_WAYS: usize = 4;

#[derive(Clone, Copy)]
pub(super) struct Opt2(pub(super) bool);

impl Default for Opt2 {
    fn default() -> Opt2 {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        Opt2(*ON.get_or_init(|| super::super::dlss_inputs::says("LARP_PC_STRUCTURES_OPT2")))
    }
}

#[derive(Default)]
struct SizeCache {
    slots: Vec<Prebuild>,
}

impl SizeCache {
    fn get(&mut self, opt2: Opt2, kind: u32, flags: u32, count: u32, geometry: &[Geometry], sum: u64, ask: impl FnOnce() -> [u64; 3]) -> [u64; 3] {
        if geometry.len() > MAX_GEOMETRIES {
            return ask();
        }
        let ways = if opt2.0 { SIZE_WAYS } else { 1 };
        if self.slots.len() != SIZE_SLOTS * ways {
            self.slots.resize_with(SIZE_SLOTS * ways, Prebuild::default);
        }
        let first = (sum as usize ^ count as usize ^ flags as usize) % SIZE_SLOTS * ways;
        let slot = &mut self.slots[first..first + ways];
        let key = (kind, flags, count);
        if let Some(i) = slot.iter().position(|s| s.matches(key, geometry)) {
            slot[..=i].rotate_right(1);
            return slot[0].sizes;
        }
        let sizes = ask();
        slot.rotate_right(1);
        slot[0].remember(key, geometry, sizes);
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

/// After VK v0.9.2 (#20, GPL-3.0-or-later). All refreshes precede dispatch, and
/// decoded ranges stay read-only through both the position pass and the builds.
/// Keep only indices into the current unpacking list, never GPU addresses across
/// flushes. Even on a refit the same address can contain different bytes next time.
struct Decodes {
    slots: [[[u32; 2]; 256]; 2],
    batch: bool,
    v2: bool,
}

impl Default for Decodes {
    fn default() -> Self {
        Self { slots: [[[0; 2]; 256]; 2], batch: batch_opt(), v2: rays::rt_v2() }
    }
}

impl Decodes {
    /// Return the output and whether it was shared. make_room still budgets the
    /// full job before a possible flush, after which no producer can be assumed.
    fn output(&mut self, runs: &mut Vec<Run>, step: Step, from: u64, words: [u32; 5], reserve: impl FnOnce() -> u64, opt: bool) -> (u64, bool) {
        debug_assert!(matches!(step, Step::Triangles | Step::Corners));
        if opt {
            // A collision or an old slot is harmless. Only an exact match against
            // a live producer in this batch can supply the output.
            let index = (from.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> if self.batch { 56 } else { 59 }) as usize;
            let slot = &mut self.slots[usize::from(step == Step::Corners)][index];
            let find = |i: u32| runs.get(i as usize).filter(|run| run.step == step && run.from[0] == from && *run.words == words);
            if let Some(run) = find(slot[0]) {
                if !self.batch {
                    reserve();
                }
                return (run.to, true);
            }
            if self.v2 && self.batch {
                if slot[1] != slot[0]
                    && let Some(run) = find(slot[1])
                {
                    slot.swap(0, 1);
                    return (run.to, true);
                }
                slot[1] = slot[0];
            }
            slot[0] = runs.len() as u32;
        }
        let to = reserve();
        let per_group = if step == Step::Triangles { THREADS * TRIANGLES_A_THREAD } else { THREADS };
        let groups = words[0].div_ceil(per_group);
        let words = RunWords::new(words, rays::cpu_opt());
        runs.push(Run { step, words, from: [from; 2], to, beside: 0, groups });
        (to, false)
    }
}

/// Publish build/refit and triangle totals once per batch instead of two atomic adds per BLAS.
#[derive(Default)]
struct Bottoms {
    built: u64,
    updated: u64,
    triangles: u64,
}

impl Bottoms {
    fn publish(self, counts: &rays::Counts) {
        for (counter, n) in [(&counts.built, self.built), (&counts.updated, self.updated), (&counts.triangles, self.triangles)] {
            if n != 0 {
                counter.fetch_add(n, Relaxed);
            }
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

unsafe fn dispatch_runs(list: &ID3D12GraphicsCommandList7, rays: &rays::Rays, runs: &[Run], wide: Option<&ID3D12PipelineState>, opt: bool, v2: bool) {
    let bind_changes = rays::rt_opt();
    let used_only = bind_changes && v2;
    let mut inputs = [None; 2];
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
            // All PSOs here share the bound root signature. Start afresh for each phase.
            // Both decode kernels (also vector and four-corner) use only t0 and u0.
            // Positions needs t1 for indices. Only Instances writes u1.
            for (i, from) in run.from.into_iter().enumerate() {
                if used_only && i == 1 && matches!(run.step, Step::Triangles | Step::Corners) {
                    continue;
                }
                if !bind_changes || inputs[i] != Some(from) {
                    inputs[i] = Some(from);
                    list.SetComputeRootShaderResourceView(1 + i as u32, from);
                }
            }
            for (i, to) in [run.to, if run.beside != 0 { run.beside } else { run.to }].into_iter().enumerate() {
                if used_only && i == 1 && run.step != Step::Instances {
                    continue;
                }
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
    decodes: Decodes,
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

const BENCH_WINDOW_FRAMES: usize = 300;
const STATIC_COMPACT_MIN_BYTES: u64 = 64 << 10;

fn is_vram_pressure_elevated(used: u64, physical: u64) -> bool {
    used > (5000 << 20) || (physical > 0 && used > physical.saturating_sub(900 << 20))
}

fn local_vram_pressure_elevated() -> bool {
    let snap = crate::render::card::local_vram_snapshot();
    is_vram_pressure_elevated(snap.used, snap.physical)
}

/// Sliding 300-frame peak demand tracker for idle `Bench` scratch ring shrinking.
pub(super) struct BenchWindow {
    history: [u64; BENCH_WINDOW_FRAMES],
    cursor: usize,
    filled: usize,
    window_peak: u64,
    current_frame_peak: u64,
    last_frame: u64,
    excess_frames: u64,
    idle_frames: u64,
    recent_excess_frames: u64,
}

impl BenchWindow {
    pub(super) fn new(frame_now: u64) -> Self {
        Self {
            history: [0; BENCH_WINDOW_FRAMES],
            cursor: 0,
            filled: 0,
            window_peak: 0,
            current_frame_peak: 0,
            last_frame: frame_now,
            excess_frames: 0,
            idle_frames: 0,
            recent_excess_frames: 0,
        }
    }

    pub(super) fn note_used(&mut self, used: u64) {
        self.current_frame_peak = self.current_frame_peak.max(used);
    }

    fn recent_peak(&self, frames: usize) -> u64 {
        let count = self.filled.min(frames);
        let mut peak = 0u64;
        for offset in 1..=count {
            let idx = (self.cursor + BENCH_WINDOW_FRAMES - offset) % BENCH_WINDOW_FRAMES;
            peak = peak.max(self.history[idx]);
        }
        peak
    }

    fn push_sample(&mut self, sample: u64) {
        let evicted = if self.filled < BENCH_WINDOW_FRAMES {
            self.filled += 1;
            0
        } else {
            self.history[self.cursor]
        };
        self.history[self.cursor] = sample;
        self.cursor = (self.cursor + 1) % BENCH_WINDOW_FRAMES;
        if sample == 0 {
            self.idle_frames = self.idle_frames.saturating_add(1);
        } else {
            self.idle_frames = 0;
        }
        if sample >= self.window_peak {
            self.window_peak = sample;
        } else if evicted == self.window_peak {
            self.window_peak = self.history[..self.filled].iter().copied().max().unwrap_or(0);
        }
    }

    pub(super) fn advance_frame(&mut self, frame_now: u64, retained_bytes: u64) {
        self.advance_frame_with(frame_now, retained_bytes, BENCH);
    }

    pub(super) fn advance_frame_with(&mut self, frame_now: u64, retained_bytes: u64, floor: u64) {
        if frame_now <= self.last_frame {
            return;
        }
        let delta = frame_now - self.last_frame;
        let first = std::mem::take(&mut self.current_frame_peak);
        let update_excess = |this: &mut Self| {
            let legacy_threshold = BENCH.max(this.window_peak.saturating_mul(2));
            if retained_bytes > legacy_threshold {
                this.excess_frames = this.excess_frames.saturating_add(1);
            } else {
                this.excess_frames = 0;
            }
            let recent = this.recent_peak(BENCH_ACTIVE_SHRINK_FRAMES);
            let recent_threshold = if recent == 0 && floor < BENCH {
                0
            } else {
                floor.max(recent.saturating_mul(2))
            };
            if retained_bytes > recent_threshold {
                this.recent_excess_frames = this.recent_excess_frames.saturating_add(1);
            } else {
                this.recent_excess_frames = 0;
            }
        };
        self.push_sample(first);
        update_excess(self);
        let idle = delta - 1;
        let step_idle = idle.min(BENCH_WINDOW_FRAMES as u64);
        for _ in 0..step_idle {
            self.push_sample(0);
            update_excess(self);
        }
        if idle > step_idle {
            let extra = idle - step_idle;
            self.idle_frames = self.idle_frames.saturating_add(extra);
            if retained_bytes > BENCH {
                self.excess_frames = self.excess_frames.saturating_add(extra);
            } else {
                self.excess_frames = 0;
            }
            if retained_bytes > 0 {
                self.recent_excess_frames = self.recent_excess_frames.saturating_add(extra);
            } else {
                self.recent_excess_frames = 0;
            }
        }
        self.last_frame = frame_now;
    }

    pub(super) fn window_peak(&self) -> u64 {
        self.window_peak
    }

    pub(super) fn shrink_target(&self, retained_bytes: u64, pressure_elevated: bool) -> Option<u64> {
        if !pressure_elevated || self.excess_frames < BENCH_WINDOW_FRAMES as u64 {
            return None;
        }
        let threshold = BENCH.max(self.window_peak.saturating_mul(2));
        if retained_bytes <= threshold {
            return None;
        }
        let target = threshold.next_multiple_of(64 << 10).max(BENCH);
        (target < retained_bytes).then_some(target)
    }

    /// Wave D3.3 pressure-aware action: releases completely (`0 MiB`) after `90` idle frames over budget
    /// (`60` frames when over physical VRAM) or shrinks active low-demand recorders after `60` excess frames
    /// down to `BENCH_PRESSURE_FLOOR` (`4 MiB`, power-of-two `>= 2 * recent_peak`).
    pub(super) fn shrink_action(&self, retained_bytes: u64, pressure_elevated: bool, over_physical: bool, shrink_v2: bool) -> BenchAction {
        if !shrink_v2 {
            return self.shrink_target(retained_bytes, pressure_elevated).map_or(BenchAction::Keep, BenchAction::Shrink);
        }
        if !pressure_elevated {
            return BenchAction::Keep;
        }
        let release_after = if over_physical {
            BENCH_IDLE_RELEASE_OVER_PHYS
        } else {
            BENCH_IDLE_RELEASE_FRAMES
        };
        if self.idle_frames >= release_after {
            return BenchAction::Release;
        }
        if self.recent_excess_frames < BENCH_ACTIVE_SHRINK_FRAMES as u64 {
            return BenchAction::Keep;
        }
        let peak = self.recent_peak(BENCH_ACTIVE_SHRINK_FRAMES);
        let threshold = BENCH_PRESSURE_FLOOR.max(peak.saturating_mul(2));
        let target = threshold.next_power_of_two().max(BENCH_PRESSURE_FLOOR);
        if target < retained_bytes {
            BenchAction::Shrink(target)
        } else {
            BenchAction::Keep
        }
    }

    pub(super) fn reset_after_shrink(&mut self) {
        self.excess_frames = 0;
        self.recent_excess_frames = 0;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BenchAction {
    Keep,
    Shrink(u64),
    Release,
}

/// RAII accounting guard for live per-recorder `Bench` scratch bytes (ensures `RT_POOL_BENCH_LIVE_BYTES` stays exact
/// across shrink, growth, release, and recorder drop without preventing field moves).
struct BenchLiveGuard(u64);

impl Drop for BenchLiveGuard {
    fn drop(&mut self) {
        rays::note_bench_free(self.0);
    }
}

/// Memory of the card's for what lies between the engine's data and a structure: unpacked triangles and corners, the builder's own notes, and
/// the sizes structures can be made smaller to. What one build wrote there is of no use to the next.
pub(super) struct Bench {
    buffer: ID3D12Resource,
    va: u64,
    bytes: u64,
    used: u64,
    window: BenchWindow,
    _live: BenchLiveGuard,
}

impl Bench {
    fn new(buffer: ID3D12Resource, va: u64, bytes: u64, window: BenchWindow) -> Self {
        rays::note_bench_alloc(bytes);
        Self { buffer, va, bytes, used: 0, window, _live: BenchLiveGuard(bytes) }
    }

    fn reserve(&mut self, bytes: u64) -> u64 {
        let at = self.used;
        self.used = (at + bytes).next_multiple_of(256);
        debug_assert!(self.used <= self.bytes);
        self.window.note_used(self.used);
        self.va + at
    }

    fn note_used(&mut self) {
        self.window.note_used(self.used);
    }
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
    indices_reused: [u64; 2],
    bottoms: Bottoms,
    has_top: bool,
    /// What reads the same as the builds.
    beside: Vec<Run>,
    builds: Vec<Build>,
}

pub(super) struct Build {
    to: u64,
    of: Inputs,
    again: bool,
    room: u64,
    scratch_bytes: u64,
    small: bool,
    flags_override: Option<u32>,
    /// Instances, where they are on the card.
    instances: u64,
    geometries: Vec<D3D12_RAYTRACING_GEOMETRY_DESC>,
    notes: u64,
    /// Where on the bench its smaller size goes, and the engine's buffer for that.
    size: Option<(u64, usize)>,
    /// A guarded build sends the full bound through the same deferred readback.
    size_upload: Option<(ID3D12Resource, u64)>,
    /// Static `of_file` BLAS (`>= 64 KiB`, `size_to == 0`) internal postbuild compacted-size readback.
    static_compact: Option<(u64, ID3D12Resource, u64, u16, u64, u64)>,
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
        if self.shared().rays.has_ready_static_compacts() {
            // SAFETY: the caller's recording context.
            unsafe { self.compact_static_pending() };
        }
        let known = records.iter().zip(to).filter(|(record, to)| **record != 0 && **to != 0);
        let mut jobs = self.spare.jobs();
        // SAFETY: the caller's.
        jobs.extend(known.map(|(&record, &to)| Job { of: unsafe { get(record + 0x28) }, to, again: false, size_to: 0, of_file: true }));
        // SAFETY: the caller's.
        unsafe { self.structures(&jobs) };
        self.spare.keep_jobs(jobs);
    }

    /// Compacts ready static `of_file` BLASes whose `POSTBUILD_INFO_COMPACTED_SIZE` fence has retired
    /// and yielded >= 15% savings (`compacted_size <= 85%` of `original_size`).
    ///
    /// # Safety
    /// As [`Recorder::begin`].
    pub(crate) unsafe fn compact_static_pending(&mut self) {
        let ready = {
            let r = self.shared();
            if !r.rays.on() || !rays::static_blas_compact_on() {
                return;
            }
            r.rays.take_ready_static_compacts()
        };
        if ready.is_empty() {
            return;
        }
        let mut from_vas = Vec::new();
        let mut staging_vas = Vec::new();
        let mut compact_sizes = Vec::new();
        let mut saved_bytes = Vec::new();
        {
            let r = self.shared();
            for pending in ready {
                let compacted_size = r.rays.read_static_readback(pending.slot);
                r.rays.release_static_readback(pending.slot);
                let Some((room, Some(source))) = r.rays.at(pending.source_va) else {
                    continue;
                };
                if source.build_gen != pending.build_gen
                    || source.small
                    || source.flags & ALLOW_COMPACTION == 0
                    || room < pending.original_size
                {
                    continue;
                }
                if compacted_size == 0 || compacted_size > (pending.original_size.saturating_mul(85)) / 100 {
                    continue;
                }
                let compact_aligned = compacted_size.next_multiple_of(super::super::field::ALIGN);
                if compact_aligned == 0 || compact_aligned > room {
                    continue;
                }
                if !r.rays.set_static_compact_floor(pending.source_va, compact_aligned) {
                    continue;
                }
                let Some(staging_va) = r.rays.take(compact_aligned) else {
                    continue;
                };
                from_vas.push(pending.source_va);
                staging_vas.push(staging_va);
                compact_sizes.push(compact_aligned);
                saved_bytes.push(pending.original_size.saturating_sub(compacted_size));
            }
        }
        if from_vas.is_empty() {
            return;
        }
        // SAFETY: validated live sources and fresh compact destinations >= compact_floor.
        unsafe { self.make_small_chunked(&from_vas, &staging_vas, compact_chunk()) };
        // Clone compacted BLASes back onto their engine-referenced source VAs and release the vacated tail in `Field`,
        // then free staging.
        // SAFETY: caller's recording context; make_small_chunked already emitted after_compact barriers.
        unsafe {
            if self.begin() {
                self.barriers();
                let list = self.list();
                self.mark(clock::COMPACT, || "Static BLAS compact finalize".into());
                if super::layouts::narrow() {
                    self.tracker.emit(&list);
                    rays::before_compact(&list);
                } else {
                    self.tracker.memory();
                    self.tracker.emit(&list);
                }
                let r = self.shared();
                for (((&src_va, &stg_va), compact_aligned), saved) in from_vas.iter().zip(&staging_vas).zip(compact_sizes).zip(saved_bytes) {
                    if r.rays.at(stg_va).is_some_and(|(_, b)| b.is_some_and(|b| b.small)) {
                        list.CopyRaytracingAccelerationStructure(src_va, stg_va, D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_CLONE);
                        r.rays.clone_static_back(stg_va, src_va, compact_aligned);
                        rays::note_static_compact(saved);
                    }
                    r.rays.given_back(stg_va, "static compact staging");
                }
                rays::after_compact(&list);
                self.worked = true;
            } else {
                let r = self.shared();
                for stg_va in staging_vas {
                    r.rays.given_back(stg_va, "static compact staging");
                }
            }
        }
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
                if room < source.compact_floor {
                    r.why("V72_HF29 refused a stale compacted size");
                    continue;
                }
                if source.guarded_no_compact && !source.small {
                    debug_assert!(room != 0);
                    list.CopyRaytracingAccelerationStructure(to_va, from_va, D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_CLONE);
                    r.rays.made_cloned(from_va, to_va);
                    r.rays.counts.made_small.fetch_add(1, Relaxed);
                } else if source.flags & ALLOW_COMPACTION == 0 || source.small {
                    r.why("a structure to be made smaller that was not built for it");
                    self.structures(&[Job { of: Inputs::of_nothing(), to: to_va, again: false, size_to: 0, of_file: false }]);
                    continue;
                } else {
                    debug_assert!(room != 0);
                    list.CopyRaytracingAccelerationStructure(to_va, from_va, D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_COMPACT);
                    r.rays.made_small(from_va, to_va);
                    r.rays.counts.made_small.fetch_add(1, Relaxed);
                }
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
                    b.note_used();
                    b.used = 0;
                }
                self.maybe_shrink_bench();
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
        if va != 0 {
            if rays::rt_opt() {
                if let Some(touch) = self.touch().filter(|_| address != 0) {
                    touch.bytes(va, len, false);
                }
            } else {
                self.reads_at(address, len);
            }
        }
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
        self.bench.as_mut().expect("a bench").reserve(bytes)
    }

    fn maybe_shrink_bench(&mut self) {
        let shrink_v2 = rays::bench_shrink_on();
        // Wave D3.4 default zero-churn fast path: when opt-in shrinking is OFF, `16 MiB` and `32 MiB` benches
        // stay monotonic permanently (0 reallocations, 0 VidMm teardown churn); only freak `> 32 MiB` spikes decay.
        if !self.apart.is_empty()
            || self.bench.as_ref().is_none_or(|b| b.used != 0 || (!shrink_v2 && b.bytes <= BENCH))
        {
            return;
        }
        let frame_now = self.shared().rays.frame_now();
        let pressure = local_vram_pressure_elevated();
        let over_phys = crate::render::card::physical_overflow_bytes() > 0;
        let floor = if shrink_v2 { BENCH_PRESSURE_FLOOR } else { BENCH };
        let action = {
            let Some(b) = self.bench.as_mut() else { return };
            b.window.advance_frame_with(frame_now, b.bytes, floor);
            b.window.shrink_action(b.bytes, pressure, over_phys, shrink_v2)
        };
        match action {
            BenchAction::Keep => {}
            BenchAction::Release => {
                let old = self.bench.take().expect("bench present");
                let old_bytes = old.bytes;
                self.shared().rays.no_longer(old.buffer);
                rays::note_bench_shrunk(old_bytes);
            }
            BenchAction::Shrink(new_bytes) => {
                let old = self.bench.take().expect("bench present");
                let old_bytes = old.bytes;
                let mut window = old.window;
                window.reset_after_shrink();
                let new_buffer = rays::own_buffer(&self.shared().device, new_bytes);
                let r = self.shared();
                match new_buffer {
                    Ok(buffer) => {
                        // SAFETY: plain GPU VA query.
                        let va = unsafe { buffer.GetGPUVirtualAddress() };
                        r.rays.no_longer(old.buffer);
                        self.bench = Some(Bench::new(buffer, va, new_bytes, window));
                        rays::note_bench_shrunk(old_bytes.saturating_sub(new_bytes));
                    }
                    Err(_) => {
                        // Under extreme OOM, retire the oversized bench completely and recreate on next demand.
                        r.rays.no_longer(old.buffer);
                        rays::note_bench_shrunk(old_bytes);
                    }
                }
            }
        }
    }

    /// Retires excess idle `Bench` scratch chunks when sustained idle demand and VRAM pressure qualify.
    ///
    /// # Safety
    /// As [`Recorder::begin`].
    pub(crate) unsafe fn shrink_idle_bench(&mut self) {
        self.maybe_shrink_bench();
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
        let opt = rays::rt_opt();
        if geometries.iter().any(|g| g.checked_bytes().is_none()) {
            return Err("V713_DXR invalid ray input stride or span".into());
        }
        let sum = job.of.sum(geometries);
        let topology_hash = rays::topology_hash(geometries);
        let compatible = job.again && before.is_some_and(|b| b.sum == sum && b.flags & ALLOW_UPDATE != 0);
        let topology_match = before.is_some_and(|b| b.topology_hash == topology_hash);
        let refit_streak = before.map_or(0, |b| b.refit_streak);
        let guarded = all.guarded(&job.of);
        let smart_refit = rays::smart_refit_on();
        let small = before.is_some_and(|b| b.small);
        let static_file = job.of_file && !job.again && job.size_to == 0 && !top && (job.of.wanted() & ALLOW_UPDATE == 0) && rays::static_blas_compact_on();
        let initial_flags = all.submitted_flags(&job.of, false);
        let mut flags_override = None;
        let mut static_compact_size = None;
        let can_use_cached_scratch = !top
            && compatible
            && (!guarded || (smart_refit && topology_match && !small && refit_streak < rays::hf29_refit_period()));
        let cached_scratch = if can_use_cached_scratch { all.update_scratch(job.to) } else { 0 };
        let (sizes, update_scratch, again, notes) = if cached_scratch != 0 && room != 0 {
            let notes = cached_scratch
                .max(256)
                .checked_next_multiple_of(256)
                .ok_or("V72_HF29 invalid scratch size")?;
            let result_floor = before.map_or(room, |b| b.compact_floor.max(room));
            // Preserve exact build-time flags on refit if the initial build fell back from `0x5` to `0x9`.
            if let Some(prev) = before
                && prev.flags != initial_flags
            {
                flags_override = Some(prev.flags | PERFORM_UPDATE);
            }
            ([result_floor, notes, cached_scratch], cached_scratch, true, notes)
        } else {
            // (Asked now: what the engine was told once may have been for fewer instances.)
            let ask = || all.sizes_with_flags(&job.of, geometries, initial_flags);
            let mut sizes = if structures_opt() {
                self.spare.sizes.get(self.spare.opt2, job.of.kind, initial_flags, job.of.count, geometries, sum, ask)
            } else {
                ask()
            };
            // Wave D3.5 safety fallback: if a tightly-sized engine-dealt `0xb` slot has `room < sizes_0x5[0]`
            // under `FAST_TRACE | ALLOW_UPDATE` (`0x5`), fall back cleanly to `FAST_BUILD | ALLOW_UPDATE` (`0x9`).
            if guarded && smart_refit && initial_flags == (ALLOW_UPDATE | FAST_TRACE) && sizes[0] > room {
                let fb_flags = ALLOW_UPDATE | FAST_BUILD;
                let fb_sizes = if structures_opt() {
                    let ask_fb = || all.sizes_with_flags(&job.of, geometries, fb_flags);
                    self.spare.sizes.get(self.spare.opt2, job.of.kind, fb_flags, job.of.count, geometries, sum, ask_fb)
                } else {
                    all.sizes_with_flags(&job.of, geometries, fb_flags)
                };
                if fb_sizes[0] <= room {
                    sizes = fb_sizes;
                    flags_override = Some(fb_flags);
                }
            }
            if static_file {
                let compact_flags = FAST_TRACE | ALLOW_COMPACTION;
                let compact_sizes = if compact_flags == initial_flags {
                    sizes
                } else if structures_opt() {
                    let ask_compact = || all.sizes_with_flags(&job.of, geometries, compact_flags);
                    self.spare.sizes.get(self.spare.opt2, job.of.kind, compact_flags, job.of.count, geometries, sum, ask_compact)
                } else {
                    all.sizes_with_flags(&job.of, geometries, compact_flags)
                };
                if compact_sizes[0] >= STATIC_COMPACT_MIN_BYTES && compact_sizes[0] <= room {
                    sizes = compact_sizes;
                    flags_override = Some(compact_flags);
                    static_compact_size = Some(compact_sizes[0]);
                }
            }
            let (again, notes) = hf29_smart_plan(
                guarded,
                smart_refit,
                compatible,
                topology_match,
                small,
                refit_streak,
                rays::hf29_refit_period(),
                room,
                sizes,
            )?;
            if again {
                if let Some(prev) = before
                    && prev.flags != initial_flags
                {
                    flags_override = Some(prev.flags | PERFORM_UPDATE);
                } else if let Some(ov) = flags_override {
                    flags_override = Some(ov | PERFORM_UPDATE);
                }
            }
            (sizes, if top { 0 } else { sizes[2] }, again, notes)
        };

        // Where everything is, before anything is written down of it.
        let instances = if top { self.on_card(job.of.at, 64 * u64::from(job.of.count)) } else { 0 };
        if top && job.of.count != 0 && instances == 0 {
            return Err("a structure whose instances are nowhere".into());
        }
        let mut places = Vec::with_capacity(geometries.len());
        let mut plan = Vec::new();
        // Both fresh builds and refits have appeared in the affected batches.
        // Route plain geometry through the existing checked scratch-copy path
        // even in engine order. Packed data already unpacks into this batch.
        let snapshot = batch.apart || guarded;
        let mut triangles = 0u32;
        let mut scratch = 0u64;
        for g in geometries {
            let [numbers, corners] = g.bytes();
            if opt {
                // Size decoded outputs and deferred snapshots while their source
                // lengths are in hand, without three more walks of the geometry.
                triangles += g.triangles();
                let [indices, vertices] = g.unpacked();
                scratch += if snapshot && indices == 0 { numbers.next_multiple_of(256) } else { indices };
                scratch += if snapshot && vertices == 0 { corners.next_multiple_of(256) } else { vertices };
            }
            let start_part = plan.len();
            let numbers_at = if numbers != 0 && g.of_triangles() && g.counts().0 != 0 {
                self.ray_source(g.numbers_at(), numbers, snapshot && !g.packed(), &mut plan)
            } else { 0 };
            let middle = plan.len();
            // (What says how to read small corners lies in front of them.)
            let head = if g.small() { SMALL_HEAD } else { 0 };
            let corners_at = if corners != 0 {
                let (start, len) = checked_input(g.corners_at(), head, corners).ok_or("V713_DXR invalid corner span")?;
                let at = self.ray_source(start, len, snapshot && !g.small(), &mut plan);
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
        let taken = |g: &Geometry, i: usize| if snapshot && g.unpacked()[i] == 0 { g.bytes()[i].next_multiple_of(256) } else { 0 };
        if !opt {
            let taken_bytes: u64 = geometries.iter().map(|g| taken(g, 0) + taken(g, 1)).sum();
            scratch = taken_bytes + geometries.iter().map(|g| g.unpacked().iter().sum::<u64>()).sum::<u64>();
            triangles = geometries.iter().map(Geometry::triangles).sum();
        }
        // The title can consume a compacted-size query several frames later,
        // after a rebuild of the same geometry. The old compact size is then
        // stale. Report the full upper bound, ordered like the normal readback.
        // Allocate before make_room so nothing fallible follows target registration.
        let compact_floor = if guarded { sizes[0] } else { 0 };
        let size_upload = if guarded && job.size_to != 0 { Some(r.uploads.size_bound(compact_floor)?) } else { None };
        let needs = notes + 512 + descriptions + scratch;
        // SAFETY: the caller's.
        unsafe { self.make_room(batch, needs, job.to) }?;
        if reuse && batch.builds.capacity() == 0 {
            batch.builds = self.spare.groups.pop().unwrap_or_default();
        }
        let descriptors = if reuse { self.spare.descriptions(geometries.len()) } else { Vec::with_capacity(geometries.len()) };
        let build_gen = all.next_build_gen();
        let static_compact = if let Some(orig_size) = static_compact_size
            && let Some((res, off, slot)) = all.alloc_static_readback()
        {
            Some((self.bench(8), res, off, slot, orig_size, build_gen))
        } else {
            None
        };
        let mut build = Build {
            to: job.to,
            of: job.of,
            again,
            room,
            scratch_bytes: notes,
            small,
            flags_override,
            instances,
            geometries: descriptors,
            notes: 0,
            size: None,
            size_upload,
            static_compact,
        };
        let kept = if top { 4 * u64::from(job.of.count) } else { 4 * (geometries.len() as u64 + 2) + 36 * u64::from(triangles) };
        let built_flags = flags_override.map_or(initial_flags, |f| f & !PERFORM_UPDATE);
        let new_refit_streak = if !top && again { refit_streak.saturating_add(1) } else { 0 };
        let is = Built {
            flags: built_flags,
            sum,
            small: again && before.is_some_and(|b| b.small),
            compact_floor,
            refit_streak: new_refit_streak,
            topology_hash,
            guarded_no_compact: guarded && smart_refit,
            build_gen,
        };
        let same = before.is_some_and(|b| b.same_descriptor(&is));
        let place = if (reuse && again && !top) || (opt && same) { all.updated(job.to, is, kept, top) } else { all.built(job.to, is, kept, top) };
        all.set_update_scratch(job.to, update_scratch);
        // A structure that may be brought up to date keeps its unpacked indices across refits (capped <= 32 MiB on 6 GB).
        let use_ib_cache = !top && (is.flags & ALLOW_UPDATE) != 0 && rays::cache_ib_on();
        if !top && (!again || !use_ib_cache) {
            all.clear_cached_ibs(job.to);
        }

        let mut first = 0;
        let mut parts = plan.into_iter();
        for (i, (g, &([mut numbers_at, mut corners_at], counts))) in geometries.iter().zip(&places).enumerate() {
            let [numbers, corners] = g.unpacked();
            if numbers != 0 {
                let key = (g.numbers_at(), g.triangles(), g.counts().1, g.turned());
                let hit = (use_ib_cache && again).then(|| all.cached_ib_hit(job.to, i, key, numbers, self.number)).flatten();
                if let Some(va) = hit {
                    numbers_at = va;
                } else {
                    let (from, at) = split(numbers_at);
                    // The packed header can describe more triangles than this job reads.
                    // Never infer the end of its index table from this job's count.
                    let end = Self::end_of_in(&r.space, g.numbers_at(), at, u64::MAX);
                    let words = [g.triangles(), at, end, g.counts().1, u32::from(g.turned())];
                    let bench = self.bench.as_mut().expect("a bench");
                    let list_num = self.number;
                    let reserve = || {
                        let own = use_ib_cache.then(|| all.cached_ib(job.to, i, key, numbers, false, list_num)).flatten();
                        own.map_or_else(|| bench.reserve(numbers), |(va, _)| va)
                    };
                    let (output, shared) = self.spare.decodes.output(&mut batch.unpacking, Step::Triangles, from, words, reserve, opt);
                    if shared && use_ib_cache {
                        all.forget_cached_ib(job.to, i);
                    }
                    numbers_at = output;
                    batch.indices_reused[usize::from(again)] += u64::from(shared);
                }
            } else {
                if g.turned() {
                    r.why("a geometry whose triangles are turned and not packed");
                }
                if numbers_at != 0 && taken(g, 0) != 0 {
                    numbers_at = self.take(batch, g.bytes()[0], counts[0], parts.by_ref().take(counts[0]));
                }
            }
            if corners != 0 {
                let (from, at) = split(corners_at - SMALL_HEAD);
                let end = Self::end_of_in(&r.space, g.corners_at() - SMALL_HEAD, at, SMALL_HEAD + g.bytes()[1]);
                let words = [g.counts().1, at, end, g.stride() as u32, 0];
                let bench = self.bench.as_mut().expect("a bench");
                corners_at = self.spare.decodes.output(&mut batch.unpacking, Step::Corners, from, words, || bench.reserve(corners), opt).0;
            } else if corners_at != 0 && taken(g, 1) != 0 {
                corners_at = self.take(batch, g.bytes()[1], counts[1], parts.by_ref().take(counts[1]));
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
            build.size = Some((if guarded { 0 } else { self.bench(8) }, job.size_to));
        }
        batch.builds.push(build);
        if rays::cpu_opt2() && !opt {
            self.spare.targets.insert(job.to, ());
        }

        let c = &all.counts;
        if guarded && compatible {
            let count = if again { &c.hf29_compact_updates } else { &c.hf29_rebuilds };
            if count.fetch_add(1, Relaxed) == 0 {
                tracing::info!("V72_HF29 first guarded BLAS refit={again} compacted={small} room={room} full={} scratch={notes} flags={:#x}", sizes[0], all.submitted_flags(&job.of, again));
            }
        }
        if top {
            batch.has_top = true;
            c.of_instances.fetch_add(1, Relaxed);
            c.instances.fetch_add(job.of.count.into(), Relaxed);
        } else {
            if again {
                rays::note_refit();
            } else if before.is_some() || job.again {
                rays::note_full_rebuild();
            }
            if batch_opt() {
                if again {
                    batch.bottoms.updated += 1;
                } else {
                    batch.bottoms.built += 1;
                }
                batch.bottoms.triangles += u64::from(triangles);
            } else {
                if again { &c.updated } else { &c.built }.fetch_add(1, Relaxed);
                c.triangles.fetch_add(triangles.into(), Relaxed);
            }
            if !opt || job.again && !again {
                c.anew.fetch_add(u64::from(job.again && !again), Relaxed);
            }
            if !opt || job.of_file {
                c.of_files.fetch_add(u64::from(job.of_file), Relaxed);
                if job.of_file && same {
                    c.repeated_files.fetch_add(1, Relaxed);
                }
            }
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
    fn end_of_in(space: &Space, address: u64, at: u32, maximum: u64) -> u32 {
        (space.backed_prefix(space.title_address(address), maximum) + u64::from(at)).min(0xffff_fff0) as u32 & !3
    }

    /// Sees to it that the bench has room for a build. (`to`: what is built there twice is built one after the other.)
    unsafe fn make_room(&mut self, batch: &mut Batch, bytes: u64, to: u64) -> Result<(), String> {
        let full = self.bench.as_ref().is_none_or(|b| b.used + bytes > b.bytes);
        let scan = || batch.builds.iter().chain(self.apart.iter().flatten()).any(|b| b.to == to);
        // With room already on the bench there is no fallible preparation left.
        // Register the target in the same probe that tests for a duplicate.
        let register = rays::cpu_opt2() && rays::rt_opt();
        let twice = if rays::cpu_opt2() {
            let known = if register && !full { self.spare.targets.insert(to, ()).is_some() } else { self.spare.targets.contains_key(&to) };
            debug_assert_eq!(known, scan());
            known
        } else {
            scan()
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
            let shrink_v2 = rays::bench_shrink_on();
            let base = if shrink_v2 && local_vram_pressure_elevated() {
                BENCH_PRESSURE_FLOOR
            } else if rays::bench_init_16_on() {
                BENCH_INIT
            } else {
                BENCH
            };
            let bytes = bytes.next_power_of_two().max(base);
            let buffer = rays::own_buffer(&r.device, bytes)?;
            // SAFETY: a plain query.
            let va = unsafe { buffer.GetGPUVirtualAddress() };
            let now = r.rays.frame_now();
            let floor = if shrink_v2 { BENCH_PRESSURE_FLOOR } else { BENCH };
            let window = match self.bench.take() {
                Some(old) => {
                    let mut w = old.window;
                    w.note_used(old.used);
                    w.advance_frame_with(now, bytes, floor);
                    w.reset_after_shrink();
                    r.rays.no_longer(old.buffer);
                    w
                }
                None => BenchWindow::new(now),
            };
            self.bench = Some(Bench::new(buffer, va, bytes, window));
        }
        if register && (full || twice) {
            // build_here cleared the previous group. Publish only after allocation succeeded.
            self.spare.targets.insert(to, ());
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
    fn take(&mut self, batch: &mut Batch, len: u64, count: usize, mut parts: impl Iterator<Item = Taken>) -> u64 {
        if rays::rt_opt() && count == 1 && let Some(part) = parts.next() {
            // Both copies resolve the exact same single resource range in finish(), before any consumer can run.
            if let Some(t) = batch
                .taken
                .iter()
                .rev()
                .take(2)
                .find(|t| t.buffer.as_raw() == part.buffer.as_raw() && t.from == part.from && t.len == part.len)
            {
                let reused = t.to;
                if !batch_opt() {
                    self.bench(len);
                }
                return reused;
            }
            let to = self.bench(len);
            batch.taken.push(Taken { to: part.to + to, ..part });
            return to;
        }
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
            b.note_used();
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
        let mut batch = std::mem::replace(batch, next);
        if batch.builds.is_empty() {
            return;
        }
        let r = self.shared();
        let list = self.list();
        let inline = !batch.apart && rays::cpu_opt() && self.apart.is_empty();
        let reuse_list = inline && rays::rt_opt();
        let batched = batch_opt();
        let has_top = std::mem::take(&mut batch.has_top);
        if batched {
            std::mem::take(&mut batch.bottoms).publish(&r.rays.counts);
        }
        // Positions and BLAS both read the decoded inputs. Positions writes only
        // the separate triangle pool. BeforeBuild covers unpacking for both readers,
        // and after_build(with_positions=true) waits for both writers.
        // With plain geometry there is no unpack producer; move the AS wait ahead of Positions too.
        let together = batched
            && reuse_list
            && !has_top
            && !batch.beside.is_empty()
            && (!batch.unpacking.is_empty() || rays::rt_v2() && batch.taken.is_empty());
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
            let v2 = rays::rt_v2();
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
            let (dispatch, copy) = (!batch.unpacking.is_empty(), !batch.taken.is_empty());
            if dispatch {
                dispatch_runs(&list, &r.rays, &batch.unpacking, wide, opt, v2);
            }
            if together {
                rays::before_build(&list);
            }
            if dispatch || copy {
                // With no position pass (notably TLAS), BeforeBuild right before inline group()
                // covers all unpacking. Deferred builds still need this barrier.
                if !together && (!reuse_list || !batch.beside.is_empty()) {
                    if dispatch && !copy {
                        rays::barrier_after_unpack(&list);
                    } else {
                        rays::before_build(&list);
                    }
                }
                let unpacked = if batched && !has_top {
                    batch.unpacking.len()
                } else {
                    batch.unpacking.iter().filter(|r| r.step != Step::Instances).count()
                } as u64;
                if unpacked != 0 || !reuse_list {
                    r.rays.counts.unpacked.fetch_add(unpacked, Relaxed);
                }
                for (counter, hits) in r.rays.counts.indices_reused.iter().zip(std::mem::take(&mut batch.indices_reused)) {
                    if hits != 0 {
                        counter.fetch_add(hits, Relaxed);
                    }
                }
            }
            if !batch.beside.is_empty() {
                dispatch_runs(&list, &r.rays, &batch.beside, wide, opt, v2);
            }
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
        if inline {
            // SAFETY: the same open list and live inputs as above. Reuse its COM reference directly.
            unsafe {
                if reuse_list {
                    if !together {
                        rays::before_build(&list);
                    }
                    self.group(&list, &batch.builds, together);
                } else {
                    rays::before_build(&list);
                    self.group(&list, &batch.builds, false);
                }
            }
            self.spare.clear(&mut batch.builds);
            if batch.builds.capacity() != 0 && self.spare.groups.len() < 64 {
                self.spare.groups.push(batch.builds);
            }
            self.spare.targets.clear();
            if let Some(b) = &mut self.bench {
                b.note_used();
                b.used = 0;
            }
            self.maybe_shrink_bench();
            r.rays.counts.in_line.fetch_add(1, Relaxed);
            return;
        }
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
            unsafe { self.group(&list, group, false) };
        }
    }

    unsafe fn group(&mut self, list: &ID3D12GraphicsCommandList7, builds: &[Build], with_positions: bool) {
        let r = self.shared();
        // SAFETY: the caller's list; buffers that live as long as it runs.
        unsafe {
            // The clock already coalesces adjacent marks of one kind. Keep every
            // individual marker when either diagnostic stream is active.
            let detailed = !rays::rt_opt() || crash::on() || trail::on();
            let mut previous = None;
            for b in builds {
                let kind_key = (b.of.kind == TOP, b.again);
                if detailed || previous != Some(kind_key) {
                    let (id, label) = match kind_key {
                        (true, true) => (clock::TOP_REFIT, "TLAS refit"),
                        (true, false) => (clock::TOPS, "TLAS build"),
                        (false, true) => (clock::REFIT, "BLAS refit"),
                        (false, false) => (clock::STRUCTURES, "BLAS build"),
                    };
                    self.mark(id, || label.into());
                    previous = Some(kind_key);
                }
                let flags = b.flags_override.unwrap_or_else(|| r.rays.submitted_flags(&b.of, b.again));
                let count = if b.of.kind == TOP { b.of.count } else { b.geometries.len() as u32 };
                if detailed {
                    self.crumb(|| {
                        format!(
                            "build {:#x} kind {} of {count} flags {flags:#x}{} requested={:#x} room={} scratch={:#x}+{} prior_compact={}",
                            b.to,
                            b.of.kind,
                            if b.again { " again" } else { "" },
                            b.of.wanted(),
                            b.room,
                            b.notes,
                            b.scratch_bytes,
                            b.small
                        )
                    });
                }
                let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                    DestAccelerationStructureData: b.to,
                    Inputs: rays::inputs(b.of.kind, flags, count, b.instances, &b.geometries),
                    SourceAccelerationStructureData: if b.again { b.to } else { 0 },
                    ScratchAccelerationStructureData: b.notes,
                };
                let postbuild_at = b.size.filter(|_| b.size_upload.is_none()).map(|(at, _)| at)
                    .or_else(|| b.static_compact.as_ref().map(|(at, ..)| *at));
                let size = postbuild_at.map(|at| D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC {
                    DestBuffer: at,
                    InfoType: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_COMPACTED_SIZE,
                });
                list.BuildRaytracingAccelerationStructure(&desc, size.as_ref().map(std::slice::from_ref));
            }
            let has_sizes = builds.iter().any(|b| (b.size.is_some() && b.size_upload.is_none()) || b.static_compact.is_some());
            rays::after_build(list, has_sizes, with_positions);
            // The engine's processor reads the sizes some frames from now. Until then they say nothing.
            let mut copied = false;
            for b in builds {
                if let Some((at, ref readback, offset, slot, orig_size, build_gen)) = b.static_compact
                    && let Some(bench) = &self.bench
                {
                    list.CopyBufferRegion(readback, offset, &bench.buffer, at - bench.va, 8);
                    r.rays.queue_static_compact(b.to, orig_size, build_gen, slot);
                    copied = true;
                }
                let Some((at, object)) = b.size else { continue };
                let address = r.space.title_address(self.arguments_in(object, 0));
                self.reach("a ray structure's size", address, 8);
                self.answers_at(address, 8);
                // Synchronize with live `Space::compact_step()` via `relocate_lock.read()` + `wait_relocation()`.
                let _ = r.space.write_zero_u64(address);
                let (Some((buffer, to)), Some(bench)) = (r.space.place(address), &self.bench) else {
                    r.why("a structure's smaller size has nowhere to go");
                    continue;
                };
                if let Some((upload, offset)) = &b.size_upload {
                    list.CopyBufferRegion(buffer, to, upload, *offset, 8);
                } else {
                    list.CopyBufferRegion(buffer, to, &bench.buffer, at - bench.va, 8);
                }
                copied = true;
            }
            if copied {
                rays::after_postbuild_copy(list);
            }
        }
    }
}

#[cfg(test)]
mod decode_tests {
    use super::*;

    #[test]
    fn decode_reuse_needs_a_live_producer_and_every_shader_input() {
        let mut cache = Decodes::default();
        let mut runs = Vec::new();
        let words = [129, 4, 4096, 8, 0];
        for step in [Step::Triangles, Step::Corners] {
            runs.clear();
            assert_eq!(cache.output(&mut runs, step, 16, words, || 256, true), (256, false));
            assert_eq!(cache.output(&mut runs, step, 16, words, || 512, true), (256, true));
            assert_eq!(cache.output(&mut runs, step, 16, words, || 768, false), (768, false));
            assert_eq!(cache.output(&mut runs, step, 32, words, || 1024, true), (1024, false));
            for i in 0..5 {
                let mut changed = words;
                changed[i] ^= 1;
                runs.clear();
                cache.output(&mut runs, step, 16, words, || 256, true);
                assert_eq!(cache.output(&mut runs, step, 16, changed, || 512, true), (512, false));
                assert_eq!(runs.len(), 2);
            }
        }
        runs.clear();
        cache.output(&mut runs, Step::Triangles, 16, words, || 256, true);
        assert_eq!(cache.output(&mut runs, Step::Corners, 16, words, || 512, true), (512, false));
        runs.clear();
        assert_eq!(cache.output(&mut runs, Step::Triangles, 16, words, || 1024, true), (1024, false));
        assert_eq!(runs.len(), 1);
    }

    #[test]
    fn interleaved_decodes_share_only_live_outputs_and_their_scratch() {
        let measure = |batch: bool, v2: bool, distinct: u64| {
            let mut cache = Decodes { batch, v2, ..Default::default() };
            let mut runs = Vec::new();
            let mut used = 0;
            for i in 0..192 {
                let from = 0x1_0000_0000 + (i % distinct) * 16384;
                let reserve = || {
                    used += 6144;
                    used
                };
                let before = runs.len();
                let (to, shared) = cache.output(&mut runs, Step::Triangles, from, [1024, 0, 16384, 2048, 0], reserve, true);
                let producer = runs.iter().find(|r| r.to == to).unwrap();
                assert_eq!(producer.from[0], from);
                assert_eq!(shared, runs.len() == before);
            }
            (runs.len(), used)
        };
        let [old, new, v2] = [(false, false), (true, false), (true, true)].map(|(batch, v2)| measure(batch, v2, 64));
        assert!(new.0 < old.0 && new.1 < old.1);
        assert_eq!(old.1, 192 * 6144);
        assert_eq!(new.1, new.0 as u64 * 6144);
        assert!(v2.0 < new.0);
        assert_eq!(v2, (64, 64 * 6144));
        for (batch, v2) in [(false, false), (true, false), (true, true)] {
            assert_eq!(measure(batch, v2, 192), (192, 192 * 6144));
        }
    }

    #[test]
    fn a_second_decode_requires_every_word_and_a_live_producer_after_flush() {
        let mut cache = Decodes { batch: true, v2: true, ..Default::default() };
        let mut runs = Vec::new();
        for step in [Step::Triangles, Step::Corners] {
            for i in 0..5 {
                let a = [129, 4, 4096, 8, 0];
                let mut b = a;
                b[i] ^= 1;
                runs.clear();
                assert_eq!(cache.output(&mut runs, step, 16, a, || 256, true), (256, false));
                assert_eq!(cache.output(&mut runs, step, 16, b, || 512, true), (512, false));
                for (words, address) in [(a, 256), (b, 512)] {
                    assert_eq!(cache.output(&mut runs, step, 16, words, || panic!("extra scratch"), true), (address, true));
                }
                runs.clear();
                assert_eq!(cache.output(&mut runs, step, 16, b, || 768, true), (768, false));
                assert_eq!(cache.output(&mut runs, step, 16, a, || 1024, true), (1024, false));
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

#[cfg(test)]
mod d29_tests {
    use super::*;

    #[test]
    fn wave_d29_hf29_smart_refit_period_and_killswitch() {
        // 1. Wave V4.1 default (`fast_trace=false`, opt-in OFF): keeps NVIDIA DXR dynamic `0xb -> 0x9` / `0x29`.
        assert!(!rays::hf29_fast_trace_from(None));
        assert_eq!(rays::hf29_smart_flags_with(true, 1, 0xb, false, true, false), 0x9);
        assert_eq!(rays::hf29_smart_flags_with(true, 1, 0xb, true, true, false), 0x29);
        // 2. Opt-in `PROSECCO_HF29_FAST_TRACE=1` (`fast_trace=true`): promotes `0xb -> 0x5` / `0x25`.
        assert_eq!(rays::hf29_smart_flags_with(true, 1, 0xb, false, true, true), 0x5);
        assert_eq!(rays::hf29_smart_flags_with(true, 1, 0xb, true, true, true), 0x25);
        // 3. Kill-switch (`PROSECCO_HF29_SMART_REFIT=0` -> smart=false) reverts 100% to D2.8 (`0xb` / `0x29`).
        assert_eq!(rays::hf29_smart_flags_with(true, 1, 0xb, false, false, true), 0xb);
        assert_eq!(rays::hf29_smart_flags_with(true, 1, 0xb, true, false, true), 0x29);

        let sizes = [8192, 4097, 1536];
        let period = rays::hf29_refit_period_for(5200 << 20, 5920 << 20, None);
        assert_eq!(period, 64);
        assert_eq!(rays::hf29_refit_period_for(5800 << 20, 5920 << 20, None), 128);
        // 4. Refits 1..=64 succeed with `again = true` and update scratch, 65th forces clean full rebuild (`again = false`).
        let mut streak = 0u16;
        for step in 1..=period {
            assert_eq!(
                hf29_smart_plan(true, true, true, true, false, streak, period, 8192, sizes),
                Ok((true, 1536)),
                "refit step {step} (streak={streak}) should refit"
            );
            streak += 1;
        }
        assert_eq!(streak, period);
        assert_eq!(
            hf29_smart_plan(true, true, true, true, false, streak, period, 8192, sizes),
            Ok((false, 4352)),
            "65th update must trigger periodic clean full rebuild"
        );

        // 4. Topology mismatch forces clean full rebuild even at streak=0.
        let g_base = Geometry([1 << 32, 0, 57 | (6 << 32), 3 | (3 << 32), 0x1000, 0x2000, 12]);
        let g_more_verts = Geometry([1 << 32, 0, 57 | (6 << 32), 3 | (4 << 32), 0x1000, 0x2000, 12]);
        let g_diff_stride = Geometry([1 << 32, 0, 57 | (6 << 32), 3 | (3 << 32), 0x1000, 0x2000, 16]);
        let g_diff_fmt = Geometry([1 << 32, 0, 42 | (6 << 32), 3 | (3 << 32), 0x1000, 0x2000, 12]);
        let g_diff_flags = Geometry([0, 0, 57 | (6 << 32), 3 | (3 << 32), 0x1000, 0x2000, 12]);
        let h_base = rays::topology_hash(&[g_base]);
        assert_ne!(h_base, rays::topology_hash(&[g_base, g_base]));
        assert_ne!(h_base, rays::topology_hash(&[g_more_verts]));
        assert_ne!(h_base, rays::topology_hash(&[g_diff_stride]));
        assert_ne!(h_base, rays::topology_hash(&[g_diff_fmt]));
        assert_ne!(h_base, rays::topology_hash(&[g_diff_flags]));
        assert_eq!(
            hf29_smart_plan(true, true, true, false, false, 0, period, 8192, sizes),
            Ok((false, 4352)),
            "topology mismatch must force full rebuild"
        );

        // 5. Compacted (`small = true`) or insufficient room forces full rebuild / errors cleanly.
        assert_eq!(hf29_smart_plan(true, true, true, true, true, 0, period, 8192, sizes), Ok((false, 4352)));
        assert!(hf29_smart_plan(true, true, true, true, false, 0, period, 4096, sizes).is_err());

        // 6. Smart-refit disabled (`PROSECCO_HF29_SMART_REFIT=0`) reverts to D2.8 forced full rebuild.
        assert_eq!(hf29_smart_plan(true, false, true, true, false, 0, period, 8192, sizes), Ok((false, 4352)));
    }

    #[test]
    fn wave_d29_bench_idle_shrink_under_pressure() {
        let mut w = BenchWindow::new(0);
        let retained = 128 << 20;
        // Frame 1 transient build spike of 96 MiB.
        w.note_used(96 << 20);
        w.advance_frame(1, retained);
        assert_eq!(w.window_peak(), 96 << 20);

        // For the next 299 frames, the 96 MiB spike remains inside the 300-frame sliding window (2*96 = 192 > 128).
        for f in 2..=300 {
            w.advance_frame(f, retained);
            assert_eq!(w.shrink_target(retained, true), None, "must not shrink while spike is in 300-frame window (frame {f})");
        }
        // Frame 301 evicts the spike: window_peak drops to 0, threshold drops to 32 MiB, excess counter starts at 1.
        for f in 301..=599 {
            w.advance_frame(f, retained);
            assert_eq!(w.shrink_target(retained, true), None, "must not shrink before 300 consecutive excess frames (frame {f})");
        }
        // Frame 600 reaches 300 consecutive excess frames above threshold.
        w.advance_frame(600, retained);
        // Without VRAM pressure, retains buffer.
        assert!(!is_vram_pressure_elevated(4000 << 20, 6144 << 20));
        assert_eq!(w.shrink_target(retained, false), None);
        // With elevated VRAM pressure (> 5000 MiB or > physical - 900 MiB), shrinks to 32 MiB.
        assert!(is_vram_pressure_elevated(5001 << 20, 8192 << 20));
        assert!(is_vram_pressure_elevated(5300 << 20, 6144 << 20));
        assert_eq!(w.shrink_target(retained, true), Some(BENCH));
        w.reset_after_shrink();
        assert_eq!(w.shrink_target(BENCH, true), None);

        // Steady moderate demand (20 MiB) sets target = max(32 MiB, 2*20 MiB) = 40 MiB.
        let mut w2 = BenchWindow::new(0);
        for f in 1..=600 {
            w2.note_used(20 << 20);
            w2.advance_frame(f, retained);
        }
        assert_eq!(w2.window_peak(), 20 << 20);
        assert_eq!(w2.shrink_target(retained, true), Some(40 << 20));
    }

    #[test]
    fn wave_d32_bench_idle_zero_release_and_8m_pressure_floor() {
        assert_eq!(BENCH_PRESSURE_FLOOR, 4 << 20);
        // 1. Recorder with 0 RT builds releases completely after 60f over physical VRAM and 90f over budget!
        let mut idle = BenchWindow::new(0);
        let retained = BENCH;
        for f in 1..=59 {
            idle.advance_frame_with(f, retained, BENCH_PRESSURE_FLOOR);
            assert_eq!(idle.shrink_action(retained, true, true, true), BenchAction::Keep);
        }
        idle.advance_frame_with(60, retained, BENCH_PRESSURE_FLOOR);
        assert_eq!(idle.shrink_action(retained, false, true, true), BenchAction::Keep, "healthy VRAM keeps bench");
        assert_eq!(idle.shrink_action(retained, true, true, false), BenchAction::Keep, "kill-switch LARP_RT_BENCH_SHRINK=0 keeps 32 MiB floor");
        assert_eq!(idle.shrink_action(retained, true, true, true), BenchAction::Release, "60 idle frames over physical releases 32 MiB -> 0 MiB");
        assert_eq!(idle.shrink_action(retained, true, false, true), BenchAction::Shrink(BENCH_PRESSURE_FLOOR), "60f over budget (not over phys) shrinks to 4 MiB first");
        for f in 61..=89 {
            idle.advance_frame_with(f, BENCH_PRESSURE_FLOOR, BENCH_PRESSURE_FLOOR);
            assert_eq!(idle.shrink_action(BENCH_PRESSURE_FLOOR, true, false, true), BenchAction::Keep);
        }
        idle.advance_frame_with(90, BENCH_PRESSURE_FLOOR, BENCH_PRESSURE_FLOOR);
        assert_eq!(idle.shrink_action(BENCH_PRESSURE_FLOOR, true, false, true), BenchAction::Release, "90 idle frames over budget releases 4 MiB -> 0 MiB");

        // 2. Active low-demand recorder (1.5 MiB peak -> 2*1.5 = 3 -> floor 4 MiB) shrinks 32 -> 4 MiB in 60 frames!
        let mut active = BenchWindow::new(0);
        for f in 1..=60 {
            active.note_used(1536 << 10);
            active.advance_frame_with(f, retained, BENCH_PRESSURE_FLOOR);
        }
        assert_eq!(active.shrink_action(retained, true, false, true), BenchAction::Shrink(BENCH_PRESSURE_FLOOR));
        assert_eq!(active.shrink_action(BENCH_PRESSURE_FLOOR, true, false, true), BenchAction::Keep);

        // 3. Moderate active demand (3 MiB peak -> 2*3 = 6 -> next_power_of_two = 8 MiB) shrinks 32 -> 8 MiB.
        let mut mid = BenchWindow::new(0);
        for f in 1..=60 {
            mid.note_used(3 << 20);
            mid.advance_frame_with(f, retained, BENCH_PRESSURE_FLOOR);
        }
        assert_eq!(mid.shrink_action(retained, true, false, true), BenchAction::Shrink(8 << 20));
    }

    #[test]
    fn wave_d34_bench_opt_in_shrink_and_monotonic_16m_init() {
        // 1. `LARP_RT_BENCH_SHRINK` is strictly opt-in OFF by default (zero runtime realloc churn).
        assert!(!rays::bench_shrink_from(None));
        assert!(!rays::bench_shrink_from(Some("")));
        assert!(!rays::bench_shrink_from(Some("0")));
        assert!(!rays::bench_shrink_from(Some("off")));
        assert!(rays::bench_shrink_from(Some("1")));
        assert!(rays::bench_shrink_from(Some("on")));
        assert!(rays::bench_shrink_from(Some("true")));
        assert!(rays::bench_shrink_from(Some("yes")));
        assert_eq!(BENCH_INIT, 16 << 20);

        // 2. With shrink_v2=false (default), neither 16 MiB nor 32 MiB EVER shrinks or releases under any VRAM pressure.
        let mut w16 = BenchWindow::new(0);
        for f in 1..=600 {
            w16.advance_frame_with(f, BENCH_INIT, BENCH);
            assert_eq!(w16.shrink_action(BENCH_INIT, true, true, false), BenchAction::Keep);
        }
        let mut w32 = BenchWindow::new(0);
        for f in 1..=600 {
            w32.advance_frame_with(f, BENCH, BENCH);
            assert_eq!(w32.shrink_action(BENCH, true, true, false), BenchAction::Keep);
        }
        // 3. Only freak > 32 MiB spikes (e.g. 64 MiB) still decay once back to 32 MiB after 300 excess frames.
        let mut w64 = BenchWindow::new(0);
        for f in 1..=300 {
            w64.advance_frame_with(f, 64 << 20, BENCH);
        }
        assert_eq!(w64.shrink_action(64 << 20, true, true, false), BenchAction::Shrink(BENCH));
    }
}
