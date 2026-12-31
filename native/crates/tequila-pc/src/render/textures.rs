//! The textures the game draws into and computes, as ordinary textures of the card (`docs/PC_RENDER.md`, "Textures").
//!
//! A texture object of the title that is a target, a depth texture or one shaders write gets a texture of its own here, made from the
//! title's description when something is first done with it: it is bound as a target, copied into, or a barrier of the engine's says that
//! shaders write it next ([`Textures::of`]). The engine makes all it might ever need while it starts, 4 GB at 2560x1440, and works in half of
//! that; until then the views of it show nothing (`views.rs`). Between lists every one of them lies in the layout COMMON: shaders read it and copies take it
//! there without a barrier, on any queue (`barriers.rs` moves it out and home within a list).

use std::borrow::Cow;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::atomic::{
    AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed, Release, SeqCst},
};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{HSTRING, Interface};

struct AllocationKey(D3D12_RESOURCE_DESC1);

impl PartialEq for AllocationKey {
    fn eq(&self, other: &Self) -> bool {
        let (a, b) = (&self.0, &other.0);
        (a.Dimension.0, a.Alignment, a.Width, a.Height, a.DepthOrArraySize, a.MipLevels, a.Format.0, a.SampleDesc.Count, a.Flags.0)
            == (b.Dimension.0, b.Alignment, b.Width, b.Height, b.DepthOrArraySize, b.MipLevels, b.Format.0, b.SampleDesc.Count, b.Flags.0)
    }
}

impl Eq for AllocationKey {}

impl std::hash::Hash for AllocationKey {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        let d = &self.0;
        (d.Dimension.0, d.Alignment, d.Width, d.Height, d.DepthOrArraySize, d.MipLevels, d.Format.0, d.SampleDesc.Count, d.Flags.0).hash(h);
    }
}

#[derive(Default)]
pub(super) struct AllocationSizes {
    known: std::sync::RwLock<Map<AllocationKey, D3D12_RESOURCE_ALLOCATION_INFO>>,
    pub(super) hits: AtomicU64,
}

impl AllocationSizes {
    pub(super) fn of(&self, device: &ID3D12Device10, desc: &D3D12_RESOURCE_DESC1) -> D3D12_RESOURCE_ALLOCATION_INFO {
        let key = AllocationKey(*desc);
        let enabled = super::files::stream_opt();
        if enabled && let Some(info) = self.known.read().unwrap_or_else(|e| e.into_inner()).get(&key).copied() {
            self.hits.fetch_add(1, Relaxed);
            return info;
        }
        // SAFETY: one live description. No cache or heap lock spans the call to the driver.
        let info = unsafe { device.GetResourceAllocationInfo2(0, 1, desc, None) };
        if enabled && info.SizeInBytes != u64::MAX && info.SizeInBytes != 0 {
            let mut known = self.known.write().unwrap_or_else(|e| e.into_inner());
            if known.len() < 4096 {
                known.insert(key, info);
            }
        }
        info
    }
}

use super::alias_heap::{ALIAS_MIN_BYTES, ALIAS_V2_MAX_HEIGHT, ALIAS_V2_MAX_WIDTH, AliasManager, AliasMode, AliasSlot, PlannedPlacement, RtdsLease};
use super::card;
use super::decode::{self, Part, family, members, pc_format, typeless};
use super::fast::Map;
use super::resources::{self, Name, Way, What};
use super::slow::{self, On};
use super::space::{Space, Wants};
use crate::d3d::err;

pub(crate) const TARGET: u32 = 1;
pub(crate) const DEPTH: u32 = 2;
pub(crate) const UNORDERED: u32 = 4;
/// `D3D12_RESOURCE_FLAGS` the PC knows of the title's.
const PC_FLAGS: u32 = 0xf;
/// Making a texture that takes so long is told of: whoever records waits for it.
const LONG: Duration = Duration::from_millis(5);
/// Frames after which no list uses a texture that was let go.
const FRAMES: u64 = 6;
/// Of so many MiB made or given up in one frame the log hears.
const MANY: u64 = 64;
/// When so many bytes wait for their frames to pass, they go before the engine makes others ([`Textures::make_room`]).
/// `WAITING_SOFT` (32 MiB) triggers non-blocking expired-`gone` + idle-pool reclamation with zero GPU stall;
/// `WAITING_SHORT` (128 MiB) / `WAITING` (256 MiB) gate the blocking all-queue `Submission::still()` drain.
const WAITING: u64 = 256 << 20;
const WAITING_SHORT: u64 = 128 << 20;
const WAITING_SOFT: u64 = 32 << 20;
/// Placed texture pool thresholds:
/// - Buckets 0..3 (`HIGH` residency priority): `flags & UNORDERED != 0` compute UAVs & lazy depth-UAV twins.
///   - 0: `4 KiB`-aligned tiny (`<= 256 KiB`) in `4 MiB` heaps.
///   - 1: `64 KiB`-aligned small (`<= 256 KiB`) in `4 MiB` heaps.
///   - 2: `64 KiB`-aligned medium (`<= 16 MiB`) in `32 MiB` heaps.
/// - Buckets 3..6 (`NORMAL` residency priority): read-only `flags & UNORDERED == 0` non-RT/DS textures (static SRVs
///   & `in place of a file's` copies), keeping `MAX+HIGH` working set strictly lean under 6 GB VRAM budgets.
const POOL_SMALL_STEP: u64 = 4 << 10;
const POOL_STEP: u64 = 64 << 10;
const POOL_SMALL_MAX: u64 = 256 << 10;
const POOL_MED_MAX: u64 = 16 << 20;
const POOL_STEPS: [u64; 6] = [POOL_SMALL_STEP, POOL_STEP, POOL_STEP, POOL_SMALL_STEP, POOL_STEP, POOL_STEP];
const POOL_HEAP_BYTES: [u64; 6] = [4 << 20, 4 << 20, 32 << 20, 4 << 20, 4 << 20, 32 << 20];
/// Cold RT/DS residency demotion thresholds (Wave D2.6.3 / D2.7.0 / D2.7.4 / D2.8a): standalone committed RT/DS
/// textures >= 1 MiB untouched for >= 600 frames (20 s) demote `HIGH -> MINIMUM` strictly when over DXGI budget
/// (`over_budget_bytes() > 0`) and atomically promote back to `HIGH` on first reuse (`Textures::touch`).
/// Wave D2.8a reverts `COLD_RTDS_FRAMES_OVER_PHYS` from `300` back to `600` (D2.7.4 68.5k-frame marathon proved
/// `300 f` bumped repromotes `75% -> 82.9%` and shrunk cold RT/DS savings from `211 MiB -> 127 MiB`).
const COLD_RTDS_FRAMES: u64 = 600;
const COLD_RTDS_FRAMES_OVER_PHYS: u64 = 600;
/// Wave D2.9.2: faster cold demotion (`300 f` = 10 s) strictly for large modal standalone RTs (`>= 16 MiB` or
/// `>= 2560x1440`, e.g. Pause Map / Cutscene / Photo Mode targets) so closing the Pause Map frees 220+ MiB fast
/// without causing ping-pong on regular `< 16 MiB` RTs (which remain at `600 f`).
const COLD_MODAL_RTDS_FRAMES: u64 = 300;
const COLD_MODAL_MIN_BYTES: u64 = 16 << 20;
/// Wave D2.9.2: post-boot large RT/DS allocations (`frame > 1200 && bytes >= 4 MiB`, e.g. Pause Map / Cutscene RTs)
/// stay standalone committed so W8 cold demotion evicts 100% of their VRAM individually when the modal closes.
const POST_BOOT_MODAL_FRAME: u64 = 1200;
const POST_BOOT_MODAL_MIN_BYTES: u64 = 4 << 20;
const COLD_RTDS_MIN_BYTES: u64 = 1 << 20;
const COLD_RTDS_SWEEP_PERIOD: u64 = 60;
const COLD_RTDS_MAX_REPROMOTES: u8 = 2;
/// Wave D3.2/D3.4 (`P4`): size-tiered cold RT/DS policy + 3x exponential idle backoff + per-sweep burst cap (`<= 8`).
/// - Modal (`>= 16 MiB` or `>= 2560x1440`): `300f` (10 s) -> `900f` after 1st repromote, max `2` repromotes.
/// - Medium (`4–16 MiB`): `900f` (30 s, or `600f` over physical VRAM) -> `3x` backoff, max `2` repromotes.
/// - Small (`1–4 MiB`): `1,800f` (60 s) -> permanent `HIGH` after `1` repromote (kills `+28 dem / +24 prom` bursts!).
/// - Over-budget trigger margin (`128 MiB`): skips false-trigger sweeps barely above DXGI budget (`5,159–5,261 MB`).
const COLD_RTDS_MED_MIN_BYTES: u64 = 4 << 20;
const COLD_RTDS_MED_FRAMES: u64 = 900;
const COLD_RTDS_SMALL_FRAMES: u64 = 1800;
const COLD_RTDS_SMALL_MAX_REPROMOTES: u8 = 1;
const COLD_RTDS_MIN_OVER_BUDGET: u64 = 128 << 20;
const COLD_RTDS_REPROMOTE_BACKOFF_MULT: u64 = 3;
const COLD_RTDS_MAX_DEMOTE_PER_SWEEP: usize = 8;

/// Wave D3.2/D3.3/D3.4 (`P3`): 3-tier pressure-aware standalone committed RT/DS recycle cache (`1–16 MiB` single-sample
/// retired targets) eliminating repeated mid-play `CreateCommittedResource3` stalls (`1920x1088` 8 MiB film RTs, etc.):
/// - Healthy (`<= physical VRAM`): `6` entries / `32 MiB` / `3` per key / `3,600f` (`120 s` TTL).
/// - Mild over-physical (`<= +128 MiB`): `2` entries / `20 MiB` (holds a full double-buffered pair of `1920x1088` film
///   RTs without mutual eviction) / `2` per key / `1,200f` (`40 s` TTL).
/// - Severe over-physical (`> +128 MiB`, i.e. `> 6,048 MiB` on 6 GB): immediate async drain to `0 MiB`.
const RECYCLE_MIN_BYTES: u64 = 1 << 20;
const RECYCLE_MAX_BYTES_ONE: u64 = 16 << 20;
/// Wave V4.1: healthy-VRAM cap bumped `32 -> 36 MiB` and `max_per_key 3 -> 4` so RAGE's quad-buffered
/// `1920x1088` film RT chain (`4 × ~8.5 MiB = 34 MiB`) parks without mutual eviction; over-physical caps
/// remain strictly `20 MiB / 2` entries and `> +128 MiB` immediately drains to `0 MiB`.
const RECYCLE_CAP_ENTRIES: usize = 8;
const RECYCLE_CAP_BYTES: u64 = 36 << 20;
const RECYCLE_MAX_PER_KEY: usize = 4;
const RECYCLE_TTL_FRAMES: u64 = 3600;
const RECYCLE_CAP_ENTRIES_OVER: usize = 2;
const RECYCLE_CAP_BYTES_OVER: u64 = 20 << 20;
const RECYCLE_MAX_PER_KEY_OVER: usize = 2;
const RECYCLE_TTL_FRAMES_OVER: u64 = 1200;
/// Sustained severe over-physical threshold (`> +128 MiB` for `RECYCLE_SEVERE_SWEEPS` consecutive sweeps,
/// or immediate drain at `> +256 MiB`) so 1-frame transient cutscene spikes don't evict parked `1920x1088`
/// film RTs seconds before playback.
const RECYCLE_DRAIN_OVER_PHYS: u64 = 128 << 20;
const RECYCLE_INSTANT_DRAIN_OVER_PHYS: u64 = 256 << 20;
const RECYCLE_SEVERE_SWEEPS: u8 = 3;

#[inline]
fn cold_rtds_idle_frames(phys_overflow_bytes: u64) -> u64 {
    if phys_overflow_bytes > 0 { COLD_RTDS_FRAMES_OVER_PHYS } else { COLD_RTDS_FRAMES }
}

#[inline]
fn cold_rtds_pressure_due(over_budget_bytes: u64, phys_overflow_bytes: u64, backoff_on: bool) -> bool {
    if backoff_on {
        phys_overflow_bytes > 0 || over_budget_bytes >= COLD_RTDS_MIN_OVER_BUDGET
    } else {
        over_budget_bytes > 0
    }
}

#[inline]
fn cold_rtds_tier_idle(
    base_idle: u64,
    bytes: u64,
    is_modal: bool,
    over_phys: bool,
    repromotes: u8,
    backoff_on: bool,
) -> Option<u64> {
    if !backoff_on {
        return (repromotes < COLD_RTDS_MAX_REPROMOTES)
            .then(|| if is_modal { base_idle.min(COLD_MODAL_RTDS_FRAMES) } else { base_idle });
    }
    if is_modal {
        if repromotes >= COLD_RTDS_MAX_REPROMOTES {
            return None;
        }
        let first = base_idle.min(COLD_MODAL_RTDS_FRAMES);
        return Some(if repromotes == 1 { first.saturating_mul(COLD_RTDS_REPROMOTE_BACKOFF_MULT) } else { first });
    }
    if bytes < COLD_RTDS_MED_MIN_BYTES {
        if repromotes >= COLD_RTDS_SMALL_MAX_REPROMOTES {
            return None;
        }
        return Some(base_idle.max(COLD_RTDS_SMALL_FRAMES));
    }
    if repromotes >= COLD_RTDS_MAX_REPROMOTES {
        return None;
    }
    let first = if over_phys { base_idle } else { base_idle.max(COLD_RTDS_MED_FRAMES) };
    Some(if repromotes == 1 { first.saturating_mul(COLD_RTDS_REPROMOTE_BACKOFF_MULT) } else { first })
}

/// Kill-switch for Wave D3.2 W8 cold RT/DS 3x backoff & per-sweep burst cap (`LARP_COLD_RTDS_BACKOFF=0` disables).
fn cold_rtds_backoff_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("LARP_COLD_RTDS_BACKOFF"))
}

/// Kill-switch for Wave D3.2 standalone RT/DS recycle cache (`LARP_PC_RTDS_RECYCLE=0` disables).
fn rtds_recycle_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("LARP_PC_RTDS_RECYCLE"))
}

fn pool_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_TEX_POOL")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// Demotes cold standalone committed RT/DS targets to `MINIMUM` priority under VRAM pressure (`LARP_COLD_RTDS_DEMOTE=0` disables).
fn cold_rtds_demote_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_COLD_RTDS_DEMOTE")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// Preserves sRGB transfer function on default SRV reads of sRGB+UAV targets (v7.2.0 SELFIE + Tequila 0.8.1 fix; `LARP_SELFIE_SRGB=0` or `LARP_PC_SRGB_DEFAULT_VIEW=0` disables).
fn selfie_srgb_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_SELFIE_SRGB")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
            && super::dlss_inputs::says("LARP_PC_SRGB_DEFAULT_VIEW")
    })
}

/// Coalescing best-fit free list over a single placed texture heap.
#[derive(Default)]
struct Stretches {
    free: BTreeMap<u64, u64>,
    longest: u64,
}

impl Stretches {
    fn of(bytes: u64) -> Self {
        Self { free: BTreeMap::from([(0, bytes)]), longest: bytes }
    }

    fn take(&mut self, bytes: u64) -> Option<u64> {
        if self.longest < bytes {
            return None;
        }
        let (&at, &len) = self.free.iter().filter(|(_, len)| **len >= bytes).min_by_key(|(at, len)| (**len, **at))?;
        self.free.remove(&at);
        if len > bytes {
            self.free.insert(at + bytes, len - bytes);
        }
        if len == self.longest {
            self.longest = self.free.values().copied().max().unwrap_or(0);
        }
        Some(at)
    }

    fn give(&mut self, at: u64, bytes: u64) {
        let (mut at, mut len) = (at, bytes);
        if let Some((&before, &its)) = self.free.range(..at).next_back()
            && before + its == at
        {
            self.free.remove(&before);
            (at, len) = (before, its + len);
        }
        if let Some(its) = self.free.remove(&(at + len)) {
            len += its;
        }
        self.free.insert(at, len);
        self.longest = self.longest.max(len);
    }
}

struct PoolHeap {
    heap: ID3D12Heap,
    bytes: u64,
    used: u64,
    stretches: Stretches,
    empty: Option<Instant>,
}

/// Suballocates placed non-RT/DS D3D12 textures (compute UAVs, SRV textures, lazy depth-UAV twins) into shared
/// `4 MiB` (`4 KiB` & `64 KiB` stepped) / `32 MiB` default heaps to eliminate per-resource WDDM padding & churn without RT/DS compression init hazards.
/// Buckets `0..3` hold `UNORDERED` (UAV/twin) textures at `HIGH` priority; buckets `3..6` hold read-only SRV textures at `NORMAL` priority.
struct TexPool {
    device: ID3D12Device10,
    sizes: Arc<AllocationSizes>,
    buckets: Mutex<[Vec<Option<PoolHeap>>; 6]>,
    placed_alive: AtomicU64,
}

// SAFETY: D3D12 devices and heaps are free-threaded; internal buckets are mutex-guarded.
unsafe impl Send for TexPool {}
// SAFETY: as above.
unsafe impl Sync for TexPool {}

struct PlacedLease {
    pool: Arc<TexPool>,
    bucket: usize,
    heap_idx: usize,
    offset: u64,
    bytes: u64,
    /// Keeps the underlying `ID3D12Heap` alive strictly longer than the `ID3D12Resource` dropped ahead of this lease.
    _heap: ID3D12Heap,
}

// SAFETY: D3D12 heaps are free-threaded.
unsafe impl Send for PlacedLease {}
// SAFETY: as above.
unsafe impl Sync for PlacedLease {}

impl Drop for PlacedLease {
    fn drop(&mut self) {
        self.pool.give(self.bucket, self.heap_idx, self.offset, self.bytes);
    }
}

impl TexPool {
    fn new(_device: &ID3D12Device, device10: ID3D12Device10, sizes: Arc<AllocationSizes>) -> Arc<Self> {
        Arc::new(Self { device: device10, sizes, buckets: Mutex::default(), placed_alive: AtomicU64::new(0) })
    }

    fn bucket_for(&self, alloc_bytes: u64, small_4k: bool, flags: u32) -> Option<(usize, u64, u64, D3D12_HEAP_FLAGS)> {
        // Keep RT/DS textures committed: D3D12 forbids reading/copying from any placed RT/DS texture before
        // Discard/Clear/Copy initializes its compression metadata, whereas the title reads fresh RT/DS targets
        // assuming committed zero-init. Non-RT/DS textures (compute UAVs, SRV uploads, LUTs, lazy depth-UAV twins)
        // have no RT/DS metadata hazard and pack cleanly into shared heaps across Tier 1 & Tier 2 GPUs.
        if !pool_on() || flags & (TARGET | DEPTH) != 0 || alloc_bytes == 0 || alloc_bytes > POOL_MED_MAX {
            return None;
        }
        let size_class = if small_4k && alloc_bytes <= POOL_SMALL_MAX {
            0
        } else if alloc_bytes <= POOL_SMALL_MAX {
            1
        } else {
            2
        };
        let bucket = size_class + if flags & UNORDERED != 0 { 0 } else { 3 };
        let step = POOL_STEPS[bucket];
        let heap_bytes = POOL_HEAP_BYTES[bucket];
        Some((bucket, step, heap_bytes, D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES | D3D12_HEAP_FLAG_CREATE_NOT_ZEROED))
    }

    fn take(self: &Arc<Self>, alloc_bytes: u64, small_4k: bool, flags: u32) -> Option<(ID3D12Heap, u64, PlacedLease)> {
        let (bucket, step, heap_bytes, heap_flags) = self.bucket_for(alloc_bytes, small_4k, flags)?;
        let alloc_bytes = alloc_bytes.next_multiple_of(step);
        if alloc_bytes > heap_bytes {
            return None;
        }
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        // First-fit across existing heaps keeps lower-index heaps packed so tail heaps drain empty and return to Windows.
        for (heap_idx, slot) in buckets[bucket].iter_mut().enumerate() {
            if let Some(h) = slot
                && let Some(offset) = h.stretches.take(alloc_bytes)
            {
                h.used += alloc_bytes;
                h.empty = None;
                let heap = h.heap.clone();
                self.placed_alive.fetch_add(1, Relaxed);
                return Some((
                    heap.clone(),
                    offset,
                    PlacedLease { pool: self.clone(), bucket, heap_idx, offset, bytes: alloc_bytes, _heap: heap },
                ));
            }
        }
        drop(buckets);

        let make_heap = |flags: D3D12_HEAP_FLAGS| -> windows::core::Result<Option<ID3D12Heap>> {
            let desc = D3D12_HEAP_DESC {
                SizeInBytes: heap_bytes,
                Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                Alignment: D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT as u64,
                Flags: flags,
            };
            let mut heap: Option<ID3D12Heap> = None;
            // SAFETY: plain D3D12 heap creation.
            unsafe { self.device.CreateHeap(&desc, &mut heap) }.map(|()| heap)
        };
        let made = card::again(
            || make_heap(heap_flags).or_else(|_| make_heap(heap_flags & !D3D12_HEAP_FLAG_CREATE_NOT_ZEROED)),
            || {
                self.empties();
                super::files_card::empties();
            },
        )
        .ok()
        .flatten()?;
        // Elevate compute UAV & lazy depth-UAV twin heaps (`buckets 0..3`) to `HIGH`; read-only SRV heaps (`buckets 3..6`)
        // remain `NORMAL` so static file-replacement textures do not bloat the `MAX+HIGH` residency working set.
        if bucket < 3
            && let Ok(base) = self.device.cast::<ID3D12Device>()
        {
            card::stays(&base, &made, false);
        }
        let mut stretches = Stretches::of(heap_bytes);
        let offset = stretches.take(alloc_bytes)?;
        let new_heap = PoolHeap { heap: made.clone(), bytes: heap_bytes, used: alloc_bytes, stretches, empty: None };
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let heap_idx = match buckets[bucket].iter().position(Option::is_none) {
            Some(i) => {
                buckets[bucket][i] = Some(new_heap);
                i
            }
            None => {
                buckets[bucket].push(Some(new_heap));
                buckets[bucket].len() - 1
            }
        };
        self.placed_alive.fetch_add(1, Relaxed);
        Some((
            made.clone(),
            offset,
            PlacedLease { pool: self.clone(), bucket, heap_idx, offset, bytes: alloc_bytes, _heap: made },
        ))
    }

    fn give(&self, bucket: usize, heap_idx: usize, offset: u64, bytes: u64) {
        self.placed_alive.fetch_sub(1, Relaxed);
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(h)) = buckets[bucket].get_mut(heap_idx) {
            h.stretches.give(offset, bytes);
            h.used = h.used.saturating_sub(bytes);
            if h.used == 0 {
                h.empty = Some(Instant::now());
            }
        }
    }

    fn empties(&self) {
        let Ok(mut buckets) = self.buckets.try_lock() else { return };
        let gone: Vec<_> = buckets.iter_mut().flatten().filter_map(|h| h.take_if(|h| h.empty.is_some())).collect();
        drop(buckets);
        drop(gone);
    }

    /// Non-blocking selective empty-heap trim for Wave D2.7.3/D2.7.4 multi-pool `SpillGuard`: detaches placed texture
    /// heaps empty for at least `min_age` while keeping up to `keep_spare_per_bucket` warm spare(s) per bucket,
    /// returning `(heaps_to_drop, bytes_freed)` so caller can offload COM drops onto `pc-texture-drop`.
    fn take_trimmed_empties(&self, min_age: Duration, keep_spare_per_bucket: usize) -> (Vec<ID3D12Heap>, u64) {
        let Ok(mut buckets) = self.buckets.try_lock() else { return (Vec::new(), 0) };
        let mut gone = Vec::new();
        let mut freed_bytes = 0u64;
        for bucket in buckets.iter_mut() {
            let mut kept = 0usize;
            for slot in bucket.iter_mut() {
                if let Some(inner) = slot.as_ref()
                    && let Some(since) = inner.empty
                {
                    if since.elapsed() < min_age || kept < keep_spare_per_bucket {
                        kept += 1;
                        continue;
                    }
                    if let Some(h) = slot.take() {
                        freed_bytes += h.bytes;
                        gone.push(h.heap);
                    }
                }
            }
        }
        (gone, freed_bytes)
    }

    /// Reclaims empty placed texture heaps once `card::is_done_with(e)` elapses (`1.5 s` under `short`, `5 s` healthy),
    /// returning detached `ID3D12Heap`s so caller can drop synchronously (`force = true`) or via `pc-texture-drop`.
    fn take_tidy(&self, force: bool) -> Vec<ID3D12Heap> {
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        buckets
            .iter_mut()
            .flatten()
            .filter_map(|h| h.take_if(|h| h.empty.is_some_and(|e| force || card::is_done_with(e))).map(|h| h.heap))
            .collect()
    }

    /// Reclaims empty placed texture heaps synchronously (used by tests / teardown).
    #[cfg(test)]
    fn tidy(&self, force: bool) {
        drop(self.take_tidy(force));
    }

    fn stats(&self) -> (u64, usize, u64, u64) {
        let buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let (heaps, all, free) = buckets
            .iter()
            .flatten()
            .flatten()
            .fold((0usize, 0u64, 0u64), |(n, all, free), h| (n + 1, all + h.bytes, free + h.bytes.saturating_sub(h.used)));
        (self.placed_alive.load(Relaxed), heaps, all, free)
    }

    fn create_placed(
        self: &Arc<Self>,
        desc: &D3D12_RESOURCE_DESC1,
        flags: u32,
        list: &[DXGI_FORMAT],
    ) -> Result<Option<(ID3D12Resource, u64, PlacedLease)>, windows::core::Error> {
        // MSAA or RT/DS textures stay committed.
        if !pool_on() || desc.SampleDesc.Count > 1 || flags & (TARGET | DEPTH) != 0 {
            return Ok(None);
        }
        // Query standard alignment first: D3D12 forbids probing 4 KiB small-resource alignment when mip0 exceeds 64 KiB.
        let info = self.sizes.of(&self.device, desc);
        if info.SizeInBytes == 0 || info.SizeInBytes == u64::MAX || info.Alignment > POOL_STEP || info.SizeInBytes > POOL_MED_MAX {
            return Ok(None);
        }
        let (use_desc, info, small_4k) = if matches!(desc.Dimension, D3D12_RESOURCE_DIMENSION_TEXTURE2D | D3D12_RESOURCE_DIMENSION_TEXTURE3D)
            && info.SizeInBytes <= POOL_STEP
        {
            let small_desc = D3D12_RESOURCE_DESC1 { Alignment: POOL_SMALL_STEP, ..*desc };
            // Total texture fits inside one 64 KiB tile (`<= 16` 4 KiB tiles), so 4 KiB alignment is legal.
            let small_info = self.sizes.of(&self.device, &small_desc);
            if small_info.Alignment == POOL_SMALL_STEP && small_info.SizeInBytes > 0 && small_info.SizeInBytes <= POOL_SMALL_MAX {
                (small_desc, small_info, true)
            } else {
                (*desc, info, false)
            }
        } else {
            (*desc, info, false)
        };
        let Some((heap, offset, lease)) = self.take(info.SizeInBytes, small_4k, flags) else {
            return Ok(None);
        };
        let mut r: Option<ID3D12Resource> = None;
        // SAFETY: heap slice `[offset, offset + lease.bytes)` is exclusively owned by `lease` and properly aligned.
        let res = unsafe {
            self.device.CreatePlacedResource2(
                &heap,
                offset,
                &use_desc,
                D3D12_BARRIER_LAYOUT_COMMON,
                None,
                if list.is_empty() { None } else { Some(list) },
                &mut r,
            )
        };
        match res {
            Ok(()) => Ok(r.map(|r| (r, lease.bytes, lease))),
            Err(e) => {
                drop(lease);
                Err(e)
            }
        }
    }
}

/// One lazily materialized depth-UAV twin plane. `resource` is declared BEFORE `_placed` so it drops first!
pub(crate) struct TwinPlane {
    pub(crate) resource: ID3D12Resource,
    _placed: Option<PlacedLease>,
}
/// Depth formats and the typeless ones shaders read them through.
const DEPTH_FORMATS: [(u32, u32); 4] = [(20, 19), (40, 39), (45, 44), (55, 53)];
/// Formats shaders cannot write, and the ones they write them through.
const SRGB: [(u32, u32); 3] = [(29, 28), (91, 87), (93, 88)];
/// Formats the title writes as whole numbers and reads as another family (written, read).
const CASTS: [(u32, u32); 1] = [(42, 67)];
/// Formats some cards do not both render to and let shaders write, and what stands in.
const STAND_INS: [(u32, u32); 3] = [(86, 28), (115, 28), (67, 10)];

/// The title's description of a texture, read out of `D3D12_RESOURCE_DESC`'s words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Shape {
    pub(crate) dimension: u32,
    pub(crate) width: u64,
    pub(crate) height: u32,
    /// Slices, or a volume's depth.
    pub(crate) depth: u32,
    pub(crate) mips: u32,
    pub(crate) format: u32,
    pub(crate) samples: u32,
    pub(crate) flags: u32,
}

impl Shape {
    pub(crate) fn of(words: &[u32; 14]) -> Shape {
        Shape {
            dimension: words[0],
            width: u64::from(words[4]) | u64::from(words[5]) << 32,
            height: words[6],
            depth: words[7] & 0xffff,
            mips: words[7] >> 16,
            format: words[8],
            samples: words[9].max(1),
            flags: words[12] & PC_FLAGS,
        }
    }
    pub(crate) fn volume(&self) -> bool {
        self.dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D.0 as u32
    }
    /// Slices a barrier or a view counts (a volume is one).
    pub(crate) fn slices(&self) -> u32 {
        if self.volume() { 1 } else { self.depth.max(1) }
    }
    /// The game draws or computes into it.
    pub(crate) fn drawn(&self) -> bool {
        self.flags & (TARGET | DEPTH | UNORDERED) != 0
    }
}

/// Where the title's processor may read a texture that the card writes: in the title's memory, row by row, as in a buffer of the card's. (On the
/// console it is the texture itself that lies there. What a frame wrote goes there at its end, `Recorder::rows_in_place`: the title looks a frame
/// or more later.) It does read there only if it knows where that is, which its object can tell ([`InPlace::wanted`]).
pub(crate) struct InPlace {
    pub(crate) rows: Rows,
    /// The title's object.
    name: Name,
    /// So many copies were made, and so many were left out.
    copies: AtomicU32,
    left: AtomicU32,
    /// What was written last was left out ([`GRAPHICS`] or [`COMPUTE`]: by which queue; 0: it was not).
    owed: AtomicU8,
    /// [`InPlace::NOT_YET`], [`InPlace::SHOWN`] or [`InPlace::GIVEN_UP`].
    stage: AtomicU8,
    /// Frames' ends at which the card still had memory of its own there.
    waited: AtomicU8,
    /// The last frame it was brought in, and whether a list behind a word did ([`InPlace::again`]).
    last: AtomicU64,
    /// It was brought more than once in a frame, some time.
    often: AtomicBool,
}

/// Queues, for [`InPlace::owed`].
pub(super) const GRAPHICS: u8 = 1;
pub(super) const COMPUTE: u8 = 2;
/// So many copies of a texture are made before anybody asks where it lies. (Whoever has it made and drawn into, and looks after some frames, finds
/// what he would without all this.)
const UNASKED: u32 = 64;
/// Of so many textures the log hears how the title came by their address.
const TOLD: u32 = 300;

/// For people: `LARP_PC_RENDER_ROWS_SAID=1` says each copy of those that is made.
pub(super) fn rows_watched() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_PC_RENDER_ROWS_SAID").is_ok_and(|v| v.trim() == "1"))
}

/// Rows of a texture in the title's memory.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rows {
    pub(crate) address: u64,
    pub(crate) bytes: u64,
    pub(crate) footprint: D3D12_SUBRESOURCE_FOOTPRINT,
}

impl InPlace {
    const NOT_YET: u8 = 0;
    const SHOWN: u8 = 1;
    const GIVEN_UP: u8 = 2;
    /// So many frames' ends it waits for memory of the card's to go. (What nobody holds any more goes after six frames, see `space.rs`.)
    const WAITS: u8 = 60;

    /// The card has memory of its own there: whether that may go soon, and the rows are to be brought there at a later frame's end.
    pub(crate) fn waits(&self) -> bool {
        self.waited.fetch_update(AcqRel, Acquire, |n| (n < Self::WAITS).then_some(n + 1)).is_ok()
    }

    /// The title's memory there is shown to the card from now on, for as long as the engine has the texture. `Ok(false)`: not now, because the card
    /// has memory of its own there yet.
    pub(crate) fn show(&self, space: &Space) -> Result<bool, String> {
        if self.stage.load(Acquire) == Self::SHOWN {
            return Ok(true);
        }
        let shown = space.show(self.rows.address, self.rows.bytes, Wants::Buffer)?;
        if shown && self.stage.compare_exchange(Self::NOT_YET, Self::SHOWN, AcqRel, Acquire).is_err() {
            // (Another list was first, or it was given up meanwhile.)
            space.no_longer(self.rows.address, self.rows.bytes);
        }
        Ok(shown)
    }

    /// It is brought in `frame` (counted from 1), behind a word if that may be (`goes_late`). Whether it goes with its list instead, because it is one that
    /// is written more than once in a frame; and whether something of this frame's may yet come behind this.
    pub(super) fn again(&self, frame: u64, goes_late: bool) -> [bool; 2] {
        let mut late = false;
        let first = self.last.fetch_update(AcqRel, Acquire, |was| {
            late = was == frame << 1 | 1;
            (was >> 1 != frame).then_some(frame << 1 | u64::from(goes_late && !self.often.load(Relaxed)))
        });
        if first.is_err() {
            self.often.store(true, Relaxed);
        }
        [self.often.load(Relaxed), first.is_err() && late]
    }

    pub(crate) fn given_up(&self) -> bool {
        self.stage.load(Acquire) == Self::GIVEN_UP
    }

    /// Somebody has the address, or could have it.
    pub(super) fn asked(&self) -> bool {
        self.name.asked().is_some_and(|(way, _)| way != Way::NotSoFar)
    }

    /// Whether what the card writes is to be there for the title's processor.
    pub(super) fn wanted(&self) -> bool {
        self.copies.load(Relaxed) < UNASKED || self.asked()
    }

    /// How the title came by the address, for the log.
    fn way(&self) -> String {
        let Some((way, by)) = self.name.asked() else { return "its object is gone".into() };
        let way = match way {
            Way::NotSoFar => return format!("nobody asked for its address so far, and unless somebody does only the first {UNASKED} copies are made"),
            Way::Made => return "whoever had it made may have its address".into(),
            Way::Address => "its address was asked for",
            Way::Lock => "it was locked",
        };
        let by: Vec<_> = by.iter().take_while(|&&at| at != 0).map(|at| format!("{at:#x}")).collect();
        if by.is_empty() { way.into() } else { format!("{way} at title+{}", by.join(" < ")) }
    }

    /// The engine gave the texture up. Whether the memory was shown for it.
    fn give_up(&self) -> bool {
        self.stage.swap(Self::GIVEN_UP, AcqRel) == Self::SHOWN
    }
}

/// A texture of ours.
/// Drop order invariant: `resource` MUST precede `_placed`, `_rtds_lease`, and `recycle_arm` so the
/// `ID3D12Resource` releases before its heap slice returns (and for eligible standalone RT/DS, `recycle_arm`
/// retains the final COM reference to park cleanly into `CommittedRecycleCache` after `FRAMES = 6` retirement).
pub(crate) struct Tex {
    pub(crate) resource: ID3D12Resource,
    _placed: Option<PlacedLease>,
    _rtds_lease: Option<RtdsLease>,
    recycle_arm: Option<TexRecycleArm>,
    /// True for placed/aliased RT/DS textures created with `InitialLayout = UNDEFINED` until their first GPU `DISCARD`/clear init.
    needs_init: AtomicBool,
    /// Told apart for good (an object's address is used again).
    pub(crate) id: u32,
    /// The title's description it was made from.
    pub(crate) title: Shape,
    /// The card's format, and those it may be viewed in besides.
    pub(crate) format: u32,
    pub(crate) casts: Cow<'static, [u32]>,
    /// Its flags on the card.
    pub(crate) flags: u32,
    pub(crate) planes: u32,
    /// Whether this depth texture may be written by shaders through lazy UAV twin textures.
    pub(crate) can_twin: bool,
    /// The card has no depth texture that shaders write. They write these of the same texels, one for each plane, which lie at home as well;
    /// allocated lazily on the first actual UAV use or `Layout::Written` transition so read-only depth/shadow maps spend zero twin VRAM.
    twins: OnceLock<[Option<TwinPlane>; 2]>,
    twin_init: Mutex<()>,
    twin_device: Option<ID3D12Device10>,
    twin_pool: Option<Arc<TexPool>>,
    twin_counts: Option<Arc<Counts>>,
    twin_born: Option<Arc<OnceLock<Box<dyn Fn(usize) + Send + Sync>>>>,
    twin_object: AtomicUsize,
    /// Memory of the card behind the base texture, plus lazily materialized depth twins.
    pub(crate) bytes: u64,
    pub(crate) twin_bytes: AtomicU64,
    pub(crate) in_place: Option<InPlace>,
    /// How the title lays it out in its memory (`D3D12_TEXTURE_LAYOUT`, its own numbers and all).
    pub(crate) laid: u32,
    /// Most recent renderer frame this texture was looked up/bound (used for cold RT/DS residency demotion).
    last_used: AtomicU64,
    /// True while a cold standalone committed RT/DS texture is demoted to `D3D12_RESIDENCY_PRIORITY_MINIMUM`.
    residency_low: AtomicBool,
    /// Number of times this RT/DS target was demoted and re-promoted (`>= COLD_RTDS_MAX_REPROMOTES` exempts it).
    repromote_count: AtomicU8,
    /// True once an SRV or `Layout::Home` read (copy source / upscaler) has ever bound this texture (Gate 3 alias guard).
    srv_exposed: AtomicBool,
    /// Renderer frame at which `Textures::retire()` released this texture (0 while live); used by `Views::reap_retired_ours()`.
    retired_frame: AtomicU64,
}

// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for Tex {}
// SAFETY: as above.
unsafe impl Sync for Tex {}

/// The plain numbers shaders write in place of plane `plane` of a depth texture made in the typeless `format`.
fn twin_format(format: u32, plane: u32) -> u32 {
    match (format, plane) {
        (53, _) => 56,
        (19, 1) => 62,
        _ => 41,
    }
}

impl Tex {
    pub(crate) fn depth(&self) -> bool {
        self.flags & DEPTH != 0
    }

    #[inline]
    pub(crate) fn is_rtds_placed(&self) -> bool {
        self._rtds_lease.is_some()
    }

    #[inline]
    pub(crate) fn is_aliased(&self) -> bool {
        self._rtds_lease.as_ref().is_some_and(RtdsLease::is_aliased)
    }

    #[inline]
    pub(crate) fn alias_slot(&self) -> Option<AliasSlot> {
        self._rtds_lease.as_ref().and_then(RtdsLease::alias_slot)
    }

    #[inline]
    pub(crate) fn needs_init(&self) -> bool {
        self.needs_init.load(Acquire)
    }

    #[inline]
    pub(crate) fn take_needs_init(&self) -> bool {
        self.needs_init.swap(false, AcqRel)
    }

    /// Cold fallback for compute-first access to an uninitialized placed RT/DS texture.
    pub(crate) fn init_to_common_sync(&self) -> windows::core::Result<()> {
        if let Some(lease) = &self._rtds_lease {
            lease.init_to_common_sync(&self.resource, self.depth())?;
        }
        Ok(())
    }

    #[inline]
    pub(crate) fn object(&self) -> usize {
        self.twin_object.load(Acquire)
    }

    /// Stamps that this texture has been bound as an SRV or read in `Layout::Home` (copy source / upscaler),
    /// permanently exempting it from Phase 5B intra-frame aliasing (Zero-Trust Gate 3).
    #[inline]
    pub(crate) fn mark_srv_exposed(&self) {
        if !self.srv_exposed.load(Relaxed) {
            self.srv_exposed.store(true, Relaxed);
        }
    }

    #[inline]
    pub(crate) fn is_srv_exposed(&self) -> bool {
        self.srv_exposed.load(Relaxed)
    }

    /// Whether `raw` matches the underlying COM interface pointer of this texture or any materialized depth UAV twin.
    #[inline]
    pub(super) fn has_resource_raw(&self, raw: usize) -> bool {
        self.resource.as_raw() as usize == raw
            || self.twins.get().is_some_and(|twins| twins.iter().flatten().any(|t| t.resource.as_raw() as usize == raw))
    }

    /// Whether `Textures::retire()` released this texture at least `min_frames` ago (safe for `Views` zombie reaping).
    #[inline]
    pub(crate) fn is_retired_for(&self, tex_frame: u64, min_frames: u64) -> bool {
        let r = self.retired_frame.load(Acquire);
        r != 0 && tex_frame.saturating_sub(r) >= min_frames
    }

    /// Total card bytes backing this texture including any lazily materialized depth-UAV twins.
    #[inline]
    pub(crate) fn total_bytes(&self) -> u64 {
        self.bytes + self.twin_bytes.load(Acquire)
    }

    /// Whether depth-UAV twins have already been materialized on the card.
    #[inline]
    pub(crate) fn has_twins(&self) -> bool {
        self.twins.get().is_some_and(|t| t[0].is_some())
    }

    /// Raw pointer of a materialized depth-UAV twin plane (0 if none or not yet materialized; never allocates).
    #[inline]
    pub(crate) fn twin_raw(&self, plane: usize) -> usize {
        self.twins
            .get()
            .and_then(|t| t.get(plane))
            .and_then(Option::as_ref)
            .map_or(0, |r| Interface::as_raw(&r.resource) as usize)
    }

    /// Returns a clone of the materialized twin resource for `plane` (materializing lazily if needed).
    pub(crate) fn twin_resource(&self, plane: usize) -> Option<ID3D12Resource> {
        self.ensure_twins()?.get(plane)?.as_ref().map(|t| t.resource.clone())
    }

    /// Materializes depth-UAV twin resources on first actual UAV write/transition. Lock-free fast path once initialized.
    pub(crate) fn ensure_twins(&self) -> Option<&[Option<TwinPlane>; 2]> {
        if !self.can_twin {
            return None;
        }
        if let Some(t) = self.twins.get() {
            return Some(t);
        }
        let notify = {
            let _guard = self.twin_init.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(t) = self.twins.get() {
                return Some(t);
            }
            let device = self.twin_device.as_ref()?;
            let desc = |format: u32| D3D12_RESOURCE_DESC1 {
                Dimension: D3D12_RESOURCE_DIMENSION(self.title.dimension as i32),
                Width: self.title.width,
                Height: self.title.height,
                DepthOrArraySize: self.title.depth.max(1) as u16,
                MipLevels: self.title.mips as u16,
                Format: DXGI_FORMAT(format as i32),
                SampleDesc: DXGI_SAMPLE_DESC { Count: self.title.samples, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                Flags: D3D12_RESOURCE_FLAGS(UNORDERED as i32),
                ..Default::default()
            };
            let mut made: [Option<TwinPlane>; 2] = [None, None];
            let mut extra_bytes = 0u64;
            for (plane, slot) in made.iter_mut().enumerate().take(self.planes as usize) {
                let format = family(twin_format(self.format, plane as u32));
                let d = desc(format);
                let placed = self.twin_pool.as_ref().and_then(|p| p.create_placed(&d, UNORDERED, &[]).ok().flatten());
                let (r, b, lease) = match placed {
                    Some((r, b, lease)) => (r, b, Some(lease)),
                    None => {
                        let created = card::again(
                            || {
                                let mut r: Option<ID3D12Resource> = None;
                                // SAFETY: plain committed UAV twin creation matching the depth texture's shape.
                                unsafe {
                                    device.CreateCommittedResource3(
                                        &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                                        D3D12_HEAP_FLAG_NONE,
                                        &d,
                                        D3D12_BARRIER_LAYOUT_COMMON,
                                        None,
                                        None,
                                        None,
                                        &mut r,
                                    )?;
                                }
                                Ok(r)
                            },
                            || {
                                if let Some(p) = &self.twin_pool {
                                    p.empties();
                                }
                                super::files_card::empties();
                            },
                        );
                        match created {
                            Ok(Some(r)) => {
                                // SAFETY: plain allocation info query on a valid texture description.
                                let b = unsafe { device.GetResourceAllocationInfo2(0, 1, &d, None) }.SizeInBytes;
                                (r, b, None)
                            }
                            Ok(None) => return None,
                            Err(why) => {
                                tracing::warn!(id = self.id, plane, %why, "PC renderer: lazy depth UAV twin could not be made");
                                return None;
                            }
                        }
                    }
                };
                extra_bytes += b;
                if super::crash::watched() {
                    let name = HSTRING::from(format!("picture {} twin {plane}, {}x{}x{} format {}", self.id, self.title.width, self.title.height, self.title.depth, format));
                    // SAFETY: live texture; the name is copied.
                    let _ = unsafe { r.SetName(&name) };
                }
                *slot = Some(TwinPlane { resource: r, _placed: lease });
            }
            let _ = self.twins.set(made);
            if let Some(arm) = &self.recycle_arm {
                arm.disarmed.store(true, Release);
            }
            self.twin_bytes.store(extra_bytes, Release);
            if let Some(counts) = &self.twin_counts {
                counts.twins.fetch_add(1, Relaxed);
                counts.bytes.fetch_add(extra_bytes, Relaxed);
            }
            true
        };
        if notify
            && let Some(tell) = self.twin_born.as_ref().and_then(|c| c.get())
        {
            let obj = self.twin_object.load(Acquire);
            if obj != 0 {
                tell(obj);
            }
        }
        self.twins.get()
    }

    /// Shaders may write it.
    pub(crate) fn written(&self) -> bool {
        self.flags & UNORDERED != 0 || self.can_twin
    }

    /// The texture a view for shaders is of, whose plane is `plane`.
    pub(crate) fn viewed(&self, unordered: bool, plane: u32) -> &ID3D12Resource {
        if unordered && self.can_twin {
            if let Some(r) = self.ensure_twins().and_then(|t| t.get(plane as usize)).and_then(Option::as_ref) {
                return &r.resource;
            }
        }
        &self.resource
    }

    /// Whether it is what the title's description asks for. (The number of levels may be given as "all".)
    pub(crate) fn fits(&self, shape: &Shape) -> bool {
        Shape { mips: shape.mips, ..self.title } == *shape
    }

    /// The format a view asks for, as the card can show it of this texture; `None`: it cannot.
    pub(super) fn view_format(&self, asked: u32, unordered: bool, plane: u32) -> Option<u32> {
        self.view_format_with(asked, unordered, plane, selfie_srgb_on())
    }

    fn view_format_with(&self, asked: u32, unordered: bool, plane: u32, selfie: bool) -> Option<u32> {
        let mut f = pc_format(asked);
        if unordered && self.can_twin {
            // (Its depth format, or none: the plain numbers. 16-bit depth beside a stencil is 32-bit here, the same number.)
            let plain = twin_format(self.format, plane);
            let own = f == 0 || f == self.format || matches!(f, 20..=22 | 40 | 55) || (self.format, plane, f) == (19, 0, 56);
            let f = if own { plain } else { f };
            return (family(f) == family(plain)).then_some(f);
        }
        if self.depth() {
            // Each plane is read in the one colour format it has.
            return Some(match (self.format, plane) {
                (19, 1) => 22,
                (44, 1) => 47,
                (19, _) if f == 22 => 22,
                (44, _) if f == 47 => 47,
                (19, _) => 21,
                (44, _) => 46,
                (39, _) => 41,
                (53, _) => 56,
                _ => return None,
            });
        }
        if f == 0 {
            // Wave D2.2 (v7.2.0 SELFIE) + Tequila 0.8.1: default SRV/RTV views of sRGB+UAV targets keep the title's
            // sRGB transfer function while UAV writes stay linear, including after a typeless allocation fallback.
            let title_format = pc_format(self.title.format);
            f = if selfie
                && asked == 0
                && self.flags & UNORDERED != 0
                && let Some(&(_, plain)) = SRGB.iter().find(|&&(srgb, _)| srgb == title_format)
            {
                if unordered { plain } else { title_format }
            } else {
                self.format
            };
        }
        if unordered && let Some(&(_, plain)) = SRGB.iter().find(|&&(s, _)| s == f) {
            f = plain;
        }
        if f == self.format && !typeless(f) || self.casts.contains(&f) {
            return Some(f);
        }
        if STAND_INS.iter().any(|&(of, by)| of == f && by == self.format) {
            return Some(self.format);
        }
        // A typeless texture shows as any of its family.
        (typeless(self.format) && family(f) == self.format && f != self.format).then_some(f)
    }

    /// Whether a view of this dimension can be of it (`D3D12_SRV_DIMENSION`; those for shaders' writes and for targets have the same numbers). One
    /// that cannot takes the card down.
    fn shows_as(&self, dimension: u32) -> bool {
        let t = &self.title;
        let flat = |samples: bool| t.dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D.0 as u32 && (t.samples > 1) == samples;
        match dimension {
            2 | 3 => t.dimension == D3D12_RESOURCE_DIMENSION_TEXTURE1D.0 as u32,
            4 | 5 => flat(false),
            6 | 7 => flat(true),
            8 => t.volume(),
            9 | 10 => flat(false) && t.depth >= 6 && t.width == u64::from(t.height),
            _ => false,
        }
    }

    /// The whole texture as a shader view's words, for a view with none of its own.
    fn whole(&self, unordered: bool) -> [u32; 10] {
        let array = self.title.slices() > 1;
        let kind = match (self.title.dimension, array, self.title.samples > 1) {
            (2, false, _) => 2,
            (2, true, _) => 3,
            (4, _, _) => 8,
            (_, false, false) => 4,
            (_, true, false) => 5,
            (_, false, true) => 6,
            (_, true, true) => 7,
        };
        let mut w = [0u32; 10];
        w[1] = kind;
        if unordered {
            match kind {
                8 => w[4] = u32::MAX,
                3 | 5 => w[4] = self.title.slices(),
                7 => w[3] = self.title.slices(),
                _ => {}
            }
        } else {
            w[2] = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
            match kind {
                7 => w[5] = self.title.slices(),
                6 => {}
                3 | 5 => (w[5], w[7]) = (u32::MAX, self.title.slices()),
                _ => w[5] = u32::MAX,
            }
        }
        w
    }

    /// A shader (`unordered`: unordered access) view's words as the card takes them, and the part of the texture they name.
    pub(crate) fn view(&self, words: Option<&[u32; 10]>, unordered: bool) -> Option<([u32; 10], Part)> {
        if unordered && !self.written() {
            return None;
        }
        let mut w = words.copied().unwrap_or_else(|| self.whole(unordered));
        if !self.shows_as(w[1]) {
            return None;
        }
        let depth = if self.title.volume() { self.title.depth } else { self.title.slices() };
        let mut part = decode::part(&w, unordered, self.title.mips, depth, self.title.volume())?;
        if part.plane >= self.planes {
            return None;
        }
        // Resolve a stencil format before choosing the writable twin. The title can leave
        // PlaneSlice at zero even for format 120 (PC 22). The twin itself has only plane zero.
        let format = pc_format(w[0]);
        let bytes = matches!(format, 60..=62);
        if self.planes == 2 && (bytes || matches!((self.format, format), (19, 22) | (44, 47))) {
            part.plane = 1;
        }
        w[0] = self.view_format(w[0], unordered, part.plane)?;
        if !self.depth() {
            return Some((w, part));
        }
        if unordered {
            // (What shaders write has one plane.)
            match w[1] {
                4 => w[3] = 0,
                5 => w[5] = 0,
                _ => {}
            }
        } else if matches!(w[0], 22 | 47) {
            part.plane = 1;
            match w[1] {
                4 => w[6] = 1,
                5 => w[8] = 1,
                _ => {}
            }
            if bytes {
                // The card shows a stencil in green, a view of plain bytes has it in red.
                let of = |n: u32| [1, 4, 4, 5, 4, 5, 6, 7][(w[2] >> (3 * n) & 7) as usize] << (3 * n);
                w[2] = w[2] & !0xfff | of(0) | of(1) | of(2) | of(3);
            }
        }
        Some((w, part))
    }

    /// The words of a target view (`depth`: a depth view) and the part they name.
    pub(crate) fn target_view(&self, words: Option<&[u32; 6]>, depth: bool) -> Option<([u32; 6], Part)> {
        if self.flags & if depth { DEPTH } else { TARGET } == 0 {
            return None;
        }
        let slices = self.title.slices();
        let multi = self.title.samples > 1;
        let mut w = words.copied().unwrap_or_else(|| {
            let mut w = [0u32; 6];
            if depth {
                w[1] = match (slices > 1, multi) {
                    (false, false) => 3,
                    (true, false) => 4,
                    (false, true) => 5,
                    (true, true) => 6,
                };
                match w[1] {
                    4 => w[5] = slices,
                    6 => w[4] = slices,
                    _ => {}
                }
            } else {
                w[1] = match (self.title.volume(), slices > 1, multi) {
                    (true, _, _) => 8,
                    (_, false, false) => 4,
                    (_, true, false) => 5,
                    (_, false, true) => 6,
                    (_, true, true) => 7,
                };
                match w[1] {
                    5 | 8 => w[4] = if w[1] == 8 { u32::MAX } else { slices },
                    7 => w[3] = slices,
                    _ => {}
                }
            }
            w
        });
        // (The dimensions of depth views are one behind.)
        if !self.shows_as(w[1] + u32::from(depth)) {
            return None;
        }
        let part = |mip: u32, first: u32, count: u32| -> Option<Part> {
            let count = if count == u32::MAX { slices.checked_sub(first)? } else { count };
            (mip < self.title.mips.max(1) && count > 0 && first < slices && count <= slices - first)
                .then_some(Part { first_mip: mip, mips: 1, first_slice: first, slices: count, plane: 0 })
        };
        let part = if depth {
            // (Word 2: the flags.)
            match w[1] {
                1 | 3 => part(w[3], 0, 1),
                2 | 4 => part(w[3], w[4], w[5]),
                5 => part(0, 0, 1),
                6 => part(0, w[3], w[4]),
                _ => None,
            }
        } else {
            match w[1] {
                2 | 4 | 8 => part(w[2], 0, 1),
                3 | 5 => part(w[2], w[3], w[4]),
                6 => part(0, 0, 1),
                7 => part(0, w[2], w[3]),
                _ => None,
            }
        }?;
        w[0] = if depth {
            DEPTH_FORMATS.iter().find(|&&(_, typeless)| typeless == self.format).map(|&(typed, _)| typed).unwrap_or(self.format)
        } else {
            self.view_format(w[0], false, 0)?
        };
        Some((w, part))
    }
}

/// What the card says of formats, asked once.
struct Cards {
    /// Of [`STAND_INS`]: whether the other one is needed.
    stand_in: [bool; 3],
    device: ID3D12Device10,
    share_casts: bool,
    sizes: Arc<AllocationSizes>,
}

type Casts = (Vec<u32>, Vec<DXGI_FORMAT>);
fn cast_formats(format: u32, unordered: bool, shared: bool) -> (Cow<'static, [u32]>, Cow<'static, [DXGI_FORMAT]>) {
    static FORMATS: [[OnceLock<Casts>; 2]; 100] = [const { [const { OnceLock::new() }; 2] }; 100];
    let build = || {
        let mut casts: Vec<u32> = if typeless(format) { Vec::new() } else { members(format).filter(|&m| m != format).collect() };
        if unordered {
            casts.extend(CASTS.iter().filter(|c| c.0 == format).map(|c| c.1));
        }
        let list = casts.iter().copied().map(|f| DXGI_FORMAT(f as i32)).collect();
        (casts, list)
    };
    if shared && let Some(entry) = FORMATS.get(format as usize) {
        let (casts, list) = entry[usize::from(unordered)].get_or_init(build);
        (Cow::Borrowed(casts), Cow::Borrowed(list))
    } else {
        let (casts, list) = build();
        (Cow::Owned(casts), Cow::Owned(list))
    }
}

#[derive(Default)]
struct Index {
    objects: Map<u32, usize>,
    bytes: u64,
}

/// One lock publishes both directions together. The secondary index never holds a texture alive.
struct Live {
    by_object: Map<usize, Arc<Tex>>,
    index: Option<Index>,
}

enum Published {
    Already(Arc<Tex>),
    New { replaced: Option<Arc<Tex>> },
}

impl Live {
    // A concurrent creation may have won while the driver was working. Reuse
    // the probe under the write lock for both that check and publication.
    fn publish(&mut self, object: usize, tex: &Arc<Tex>, opt2: bool) -> Published {
        let before = if opt2 {
            match self.by_object.entry(object) {
                Entry::Occupied(e) if e.get().fits(&tex.title) => return Published::Already(e.get().clone()),
                Entry::Occupied(mut e) => Some(e.insert(tex.clone())),
                Entry::Vacant(e) => {
                    e.insert(tex.clone());
                    None
                }
            }
        } else {
            if let Some(first) = self.by_object.get(&object).filter(|t| t.fits(&tex.title)) {
                return Published::Already(first.clone());
            }
            self.by_object.insert(object, tex.clone())
        };
        if let Some(index) = &mut self.index {
            if let Some(old) = &before {
                index.objects.remove(&old.id);
                index.bytes -= old.bytes;
            }
            index.objects.insert(tex.id, object);
            index.bytes += tex.bytes;
        }
        Published::New { replaced: before }
    }

    fn remove(&mut self, object: usize, id: u32, opt2: bool) -> Option<Arc<Tex>> {
        let tex = if opt2 {
            match self.by_object.entry(object) {
                Entry::Occupied(e) if e.get().id == id => e.remove(),
                _ => return None,
            }
        } else {
            if self.by_object.get(&object)?.id != id {
                return None;
            }
            self.by_object.remove(&object)?
        };
        if let Some(index) = &mut self.index {
            index.objects.remove(&id);
            index.bytes -= tex.bytes;
        }
        Some(tex)
    }
}

/// A texture that was given up: in which frame, whether it was held, its queued byte count, and the texture itself.
struct Gone {
    frame: u64,
    held: bool,
    bytes: u64,
    tex: Arc<Tex>,
}

/// Only the final D3D releases can stall in VidMm. Keep neither a texture reference
/// nor any of the renderer's locks while the driver gives the memory back.
/// Tuple field order preserves drop order: `ID3D12Resource` drops before `Option<PlacedLease>`.
enum DropBatch {
    Resources(Vec<(ID3D12Resource, Option<PlacedLease>, Option<[Option<TwinPlane>; 2]>)>),
    Heaps(Vec<ID3D12Heap>),
    Drain(SyncSender<()>),
}

struct TextureDrops {
    send: SyncSender<DropBatch>,
    worker: std::thread::JoinHandle<()>,
}

impl TextureDrops {
    fn new() -> Option<Self> {
        // At most two frames waiting behind the one being freed, even on a stalled driver.
        let (send, receive) = sync_channel(2);
        let work = move || {
            for batch in receive {
                match batch {
                    DropBatch::Resources(resources) => drop(resources),
                    DropBatch::Heaps(heaps) => drop(heaps),
                    DropBatch::Drain(done) => {
                        let _ = done.send(());
                    }
                }
            }
        };
        match std::thread::Builder::new().name("pc-texture-drop".into()).spawn(work) {
            Ok(worker) => Some(Self { send, worker }),
            Err(why) => {
                tracing::warn!("PC renderer: cannot release textures in the background: {why}");
                None
            }
        }
    }

    /// Releases completed `Gone` textures asynchronously and returns how many retired `Arc<Tex>` handles remained
    /// externally retained (`strong_count > 1`) past the `FRAMES` grace window (Wave D2.7.4 zombie-reaper watch).
    fn release(&self, done: Vec<Gone>) -> u64 {
        // End weak lookups (overlap, RR) on the usual frame. If a view still owns
        // the texture, it keeps the resource, lease, and twins just as before.
        let mut retained = 0u64;
        let resources: Vec<_> = done
            .into_iter()
            .filter_map(|g| match Arc::into_inner(g.tex) {
                Some(t) => Some((t.resource, t._placed, t.twins.into_inner())),
                None => {
                    retained += 1;
                    None
                }
            })
            .collect();
        if resources.is_empty() {
            return retained;
        }
        // Never wait for queue space or lose a batch. On overload, free it here.
        match self.send.try_send(DropBatch::Resources(resources)) {
            Ok(()) => {}
            Err(TrySendError::Full(batch)) => drop(batch),
            Err(TrySendError::Disconnected(batch)) => {
                tracing::warn!("PC renderer: texture release worker stopped, freeing textures here");
                drop(batch);
            }
        }
        retained
    }

    fn release_raw(&self, resources: Vec<(ID3D12Resource, Option<PlacedLease>, Option<[Option<TwinPlane>; 2]>)>) {
        if resources.is_empty() {
            return;
        }
        match self.send.try_send(DropBatch::Resources(resources)) {
            Ok(()) => {}
            Err(TrySendError::Full(batch)) => drop(batch),
            Err(TrySendError::Disconnected(batch)) => {
                tracing::warn!("PC renderer: texture release worker stopped, freeing textures here");
                drop(batch);
            }
        }
    }

    fn release_plain(&self, resources: Vec<ID3D12Resource>) {
        if resources.is_empty() {
            return;
        }
        self.release_raw(resources.into_iter().map(|r| (r, None, None)).collect());
    }

    fn release_heaps(&self, heaps: Vec<ID3D12Heap>) {
        if heaps.is_empty() {
            return;
        }
        match self.send.try_send(DropBatch::Heaps(heaps)) {
            Ok(()) => {}
            Err(TrySendError::Full(batch)) => drop(batch),
            Err(TrySendError::Disconnected(batch)) => {
                tracing::warn!("PC renderer: texture release worker stopped, freeing heaps here");
                drop(batch);
            }
        }
    }

    /// Before retrying a refused allocation, reclaim even the batches already handed off.
    fn drain(&self) {
        let (done, wait) = sync_channel(0);
        if self.send.send(DropBatch::Drain(done)).is_ok() {
            let _ = wait.recv();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct RecycleKey {
    title: Shape,
    used_format: u32,
    flags: u32,
    has_casts: bool,
}

struct RecycledEntry {
    key: RecycleKey,
    resource: ID3D12Resource,
    bytes: u64,
    parked_frame: u64,
}

#[derive(Default)]
struct RecycleInner {
    entries: VecDeque<RecycledEntry>,
    total_bytes: u64,
    severe_streak: u8,
}

/// Bounded FIFO/MRU cache for GPU-retired (`FRAMES = 6`, `Arc::strong_count == 1`, `COMMON` layout)
/// standalone committed single-sample RT/DS resources (`1–16 MiB`).
/// Leaf mutex invariant: all COM `ID3D12Resource` drops are returned to the caller and dropped off-lock.
#[derive(Default)]
struct CommittedRecycleCache {
    inner: Mutex<RecycleInner>,
}

// SAFETY: `ID3D12Resource` is free-threaded; cache state is protected by a leaf mutex.
unsafe impl Send for CommittedRecycleCache {}
// SAFETY: as above.
unsafe impl Sync for CommittedRecycleCache {}

impl CommittedRecycleCache {
    #[inline]
    fn limits(phys_overflow_bytes: u64) -> (usize, u64, u64, usize) {
        if phys_overflow_bytes > RECYCLE_DRAIN_OVER_PHYS {
            (0, 0, 0, 0)
        } else if phys_overflow_bytes > 0 {
            (RECYCLE_CAP_ENTRIES_OVER, RECYCLE_CAP_BYTES_OVER, RECYCLE_TTL_FRAMES_OVER, RECYCLE_MAX_PER_KEY_OVER)
        } else {
            (RECYCLE_CAP_ENTRIES, RECYCLE_CAP_BYTES, RECYCLE_TTL_FRAMES, RECYCLE_MAX_PER_KEY)
        }
    }

    fn try_take(&self, key: RecycleKey) -> Option<(ID3D12Resource, u64)> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let idx = inner.entries.iter().rposition(|e| e.key == key)?;
        let entry = inner.entries.remove(idx)?;
        inner.total_bytes = inner.total_bytes.saturating_sub(entry.bytes);
        Some((entry.resource, entry.bytes))
    }

    fn try_park(
        &self,
        key: RecycleKey,
        resource: ID3D12Resource,
        bytes: u64,
        frame: u64,
        phys_overflow_bytes: u64,
    ) -> (bool, Vec<ID3D12Resource>) {
        let (max_entries, max_bytes, _, max_per_key) = Self::limits(phys_overflow_bytes);
        if bytes > max_bytes || max_entries == 0 || max_per_key == 0 {
            return (false, vec![resource]);
        }
        let mut evicted = Vec::new();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let same_key = inner.entries.iter().filter(|e| e.key == key).count();
        if same_key >= max_per_key
            && let Some(idx) = inner.entries.iter().position(|e| e.key == key)
            && let Some(old) = inner.entries.remove(idx)
        {
            inner.total_bytes = inner.total_bytes.saturating_sub(old.bytes);
            evicted.push(old.resource);
        }
        while inner.entries.len() >= max_entries || inner.total_bytes + bytes > max_bytes {
            let Some(old) = inner.entries.pop_front() else { break };
            inner.total_bytes = inner.total_bytes.saturating_sub(old.bytes);
            evicted.push(old.resource);
        }
        inner.total_bytes += bytes;
        inner.entries.push_back(RecycledEntry { key, resource, bytes, parked_frame: frame });
        (true, evicted)
    }

    fn sweep(&self, frame: u64, phys_overflow_bytes: u64) -> Vec<ID3D12Resource> {
        let mut evicted = Vec::new();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let (max_entries, max_bytes, ttl, _) = if phys_overflow_bytes > RECYCLE_INSTANT_DRAIN_OVER_PHYS {
            inner.severe_streak = RECYCLE_SEVERE_SWEEPS;
            (0, 0, 0, 0)
        } else if phys_overflow_bytes > RECYCLE_DRAIN_OVER_PHYS {
            inner.severe_streak = inner.severe_streak.saturating_add(1);
            if inner.severe_streak >= RECYCLE_SEVERE_SWEEPS {
                (0, 0, 0, 0)
            } else {
                // Transient 1–2 sweep spike: cap to 2 entries (20 MiB) instead of nuking film RTs before cutscene playback.
                (RECYCLE_CAP_ENTRIES_OVER, RECYCLE_CAP_BYTES_OVER, RECYCLE_TTL_FRAMES_OVER, RECYCLE_MAX_PER_KEY_OVER)
            }
        } else {
            inner.severe_streak = 0;
            Self::limits(phys_overflow_bytes)
        };
        if inner.entries.is_empty() {
            return evicted;
        }
        if max_entries == 0 || max_bytes == 0 {
            inner.total_bytes = 0;
            return inner.entries.drain(..).map(|e| e.resource).collect();
        }
        let mut kept = VecDeque::with_capacity(inner.entries.len());
        let mut bytes = 0u64;
        for entry in inner.entries.drain(..) {
            if frame.saturating_sub(entry.parked_frame) >= ttl {
                evicted.push(entry.resource);
            } else {
                bytes += entry.bytes;
                kept.push_back(entry);
            }
        }
        while kept.len() > max_entries || bytes > max_bytes {
            let Some(old) = kept.pop_front() else { break };
            bytes = bytes.saturating_sub(old.bytes);
            evicted.push(old.resource);
        }
        inner.entries = kept;
        inner.total_bytes = bytes;
        evicted
    }

    fn drain_all_with_bytes(&self) -> (Vec<ID3D12Resource>, u64) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let bytes = std::mem::take(&mut inner.total_bytes);
        (inner.entries.drain(..).map(|e| e.resource).collect(), bytes)
    }

    fn drain_all(&self) -> Vec<ID3D12Resource> {
        self.drain_all_with_bytes().0
    }

    fn stats(&self) -> (usize, u64) {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        (inner.entries.len(), inner.total_bytes)
    }
}

/// Shared retirement sink owned by `Textures` and referenced by eligible standalone `1–16 MiB` RT/DS `TexRecycleArm`
/// guards so textures whose final `Arc<Tex>` drops later inside `Views` (past `FRAMES = 6`) park and recycle cleanly.
struct RecycleSink {
    recycle: CommittedRecycleCache,
    parked_rtds: AtomicU64,
    frame: Arc<AtomicU64>,
    drops: Mutex<Option<SyncSender<DropBatch>>>,
    closed: AtomicBool,
}

impl RecycleSink {
    fn new(frame: Arc<AtomicU64>, drops: Option<SyncSender<DropBatch>>) -> Arc<Self> {
        Arc::new(Self {
            recycle: CommittedRecycleCache::default(),
            parked_rtds: AtomicU64::new(0),
            frame,
            drops: Mutex::new(drops),
            closed: AtomicBool::new(false),
        })
    }

    fn park_or_evict(&self, key: RecycleKey, resource: ID3D12Resource, bytes: u64) -> Vec<ID3D12Resource> {
        if self.closed.load(Acquire) {
            return vec![resource];
        }
        let now = self.frame.load(Relaxed);
        let phys_overflow = card::physical_overflow_bytes();
        let (parked, evicted) = self.recycle.try_park(key, resource, bytes, now, phys_overflow);
        if parked {
            self.parked_rtds.fetch_add(1, Relaxed);
        }
        evicted
    }

    fn drop_plain(&self, resources: Vec<ID3D12Resource>) {
        if resources.is_empty() {
            return;
        }
        let batch = DropBatch::Resources(resources.into_iter().map(|r| (r, None, None)).collect());
        let guard = self.drops.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(send) = guard.as_ref() {
            match send.try_send(batch) {
                Ok(()) => return,
                Err(TrySendError::Full(b)) | Err(TrySendError::Disconnected(b)) => {
                    drop(guard);
                    drop(b);
                    return;
                }
            }
        }
        drop(guard);
        drop(batch);
    }

    /// Closes the sink, drains all cached resources, and drops the cloned `DropBatch` sender BEFORE
    /// `Textures::drop()` joins the `pc-texture-drop` worker thread (prevents shutdown deadlock).
    fn shutdown(&self) {
        self.closed.store(true, Release);
        let drained = self.recycle.drain_all();
        *self.drops.lock().unwrap_or_else(|e| e.into_inner()) = None;
        drop(drained);
    }
}

/// Drop guard attached ONLY to eligible `1–16 MiB` single-sample standalone RT/DS `Tex` instances.
/// Strictly gated by `ready` (set ONLY in `Textures::release_gone()` AFTER `FRAMES = 6` GPU retirement)
/// so an in-flight GPU resource can NEVER be parked early, while catching delayed final drops from `Views`.
struct TexRecycleArm {
    sink: Arc<RecycleSink>,
    resource: Option<ID3D12Resource>,
    key: RecycleKey,
    bytes: u64,
    ready: AtomicBool,
    disarmed: AtomicBool,
}

// SAFETY: `ID3D12Resource` is free-threaded; all fields are Send + Sync.
unsafe impl Send for TexRecycleArm {}
// SAFETY: as above.
unsafe impl Sync for TexRecycleArm {}

impl Drop for TexRecycleArm {
    fn drop(&mut self) {
        let Some(res) = self.resource.take() else { return };
        if self.ready.load(Acquire) && !self.disarmed.load(Acquire) {
            let evicted = self.sink.park_or_evict(self.key, res, self.bytes);
            if !evicted.is_empty() {
                self.sink.drop_plain(evicted);
            }
        } else {
            drop(res);
        }
    }
}

/// Takes the textures with these numbers out of every view when no list is begun that the card is not through with. An error: it did not come to
/// that, and nothing was done; so many lists were not sent, and so many the card had.
type Room = dyn Fn(&HashSet<u32>) -> Result<(), [usize; 2]> + Send + Sync;

/// See the module.
pub(crate) struct Textures {
    cards: Cards,
    opt2: bool,
    pool: Arc<TexPool>,
    alias: Arc<AliasManager>,
    recycle_sink: Arc<RecycleSink>,
    live: RwLock<Live>,
    /// Objects of textures the card writes, by the address of their memory: the last that was made there.
    targets: RwLock<Map<u64, usize>>,
    /// Objects of textures that are only copied into, by the address of their memory or their handle.
    copied: RwLock<Map<u64, usize>>,
    next: AtomicU32,
    /// Those with a place in the title's memory ([`Tex::in_place`]) that the frame's lists wrote so far.
    wrote: Mutex<Vec<Arc<Tex>>>,
    /// Those somebody asked for after a copy on the compute queue was left out: whether a frame ended since, and how many copies there were.
    late: Mutex<Vec<(Arc<Tex>, bool, u32)>>,
    /// Of how many the log heard ([`TOLD`]).
    told: AtomicU32,
    pub(crate) counts: Arc<Counts>,
    /// The last few creations that failed, for the report.
    failed: Mutex<Vec<String>>,
    /// Released or made anew: lists in flight may still use them. The bytes of those that are not held, and with how many they do not wait for the
    /// frames.
    gone: Mutex<VecDeque<Gone>>,
    drops: Option<TextureDrops>,
    retired_bytes: Option<AtomicU64>,
    pub(super) waiting: AtomicU64,
    pub(super) enough: AtomicU64,
    room: OnceLock<Box<Room>>,
    /// The frame in which it did not come to that. (Held by whoever makes room.)
    in_vain: Mutex<Option<u64>>,
    /// Serializes cold RT/DS residency priority demotions (`HIGH -> MINIMUM`) against instant reuse promotions (`MINIMUM -> HIGH`).
    residency_lock: Mutex<()>,
    /// Monotonic counter bumped whenever a retired `Arc<Tex>` finishes its `FRAMES = 6` grace window with
    /// `strong_count > 1` (externally pinned), letting `Views::frame()` skip 64-shard zombie scans in `~1 ns`
    /// when `0` retired textures are retained (Wave D2.7.4).
    retained_after_retire: AtomicU64,
    frame: Arc<AtomicU64>,
    /// Is told the objects of textures just made.
    born: OnceLock<Box<dyn Fn(usize) + Send + Sync>>,
    /// Is told `(old_id, object)` when a live RT/DS texture is repacked into an Alias Heap or promoted back (`object == 0` = retired).
    rebind: OnceLock<Box<dyn Fn(u32, usize) + Send + Sync>>,
    /// Is told the objects of depth textures whose lazy UAV twins were just materialized.
    twin_born: Arc<OnceLock<Box<dyn Fn(usize) + Send + Sync>>>,
    /// Is told the bytes of the title's memory that were shown for a texture ([`InPlace::show`]) when it is given up.
    left: OnceLock<Box<dyn Fn(u64, u64) + Send + Sync>>,
}

impl Drop for Textures {
    fn drop(&mut self) {
        self.recycle_sink.shutdown();
        if let Some(drops) = self.drops.take() {
            // Close the only producer. The worker drains the bounded queue before the device goes.
            drop(drops.send);
            if drops.worker.join().is_err() {
                tracing::warn!("PC renderer: texture release worker panicked");
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Counts {
    pub(crate) made: AtomicU64,
    pub(crate) again: AtomicU64,
    pub(crate) failed: AtomicU64,
    pub(crate) released: AtomicU64,
    pub(crate) twins: AtomicU64,
    /// Textures of the files' kind the game copied into.
    pub(crate) taken_over: AtomicU64,
    pub(crate) bytes: AtomicU64,
    /// Textures the title's processor reads in place; copies of rows for it, and their bytes.
    pub(crate) in_place: AtomicU64,
    pub(crate) rows: AtomicU64,
    pub(crate) row_bytes: AtomicU64,
    /// Copies put off to the next frame's end, because the card had memory of its own there.
    pub(crate) rows_later: AtomicU64,
    /// Copies left out, because nobody has the address, and their bytes.
    pub(crate) rows_left: AtomicU64,
    pub(crate) left_bytes: AtomicU64,
    /// The frame, and copies, bytes, copies left out and their bytes until then, when it was last told of them ([`Textures::line`]).
    said: Mutex<[u64; 5]>,
    /// Bytes given up so far.
    given_up: AtomicU64,
    /// Bytes made and given up until the frame before.
    before: [AtomicU64; 2],
    /// Cold RT/DS residency demotions (`HIGH -> MINIMUM`) and reuse promotions (`MINIMUM -> HIGH`).
    demoted_rtds: AtomicU64,
    promoted_rtds: AtomicU64,
    /// Standalone RT/DS recycle cache hits (Wave D3.2/D3.3 `P3`).
    recycled_rtds: AtomicU64,
}

impl Textures {
    pub(crate) fn new(device: &ID3D12Device) -> Result<Textures, String> {
        Self::with_async_drop(device, super::dlss_inputs::says("LARP_PC_TEX_ASYNC_DROP"))
    }

    fn with_async_drop(device: &ID3D12Device, async_drop: bool) -> Result<Textures, String> {
        let stand_in = STAND_INS.map(|(f, _)| {
            let mut s = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: DXGI_FORMAT(f as i32), ..Default::default() };
            let both = D3D12_FORMAT_SUPPORT1_RENDER_TARGET.0 | D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW.0;
            // SAFETY: a plain query into our own structure.
            let r = unsafe { device.CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT, (&raw mut s).cast(), size_of_val(&s) as u32) };
            r.is_err() || s.Support1.0 & both != both
        });
        let on = super::dlss_inputs::says;
        let device10: ID3D12Device10 = device.cast().map_err(err("the device is no ID3D12Device10"))?;
        let sizes = Arc::new(AllocationSizes::default());
        let pool = TexPool::new(device, device10.clone(), sizes.clone());
        let alias = AliasManager::new(device10.clone());
        let drops = if async_drop { TextureDrops::new() } else { None };
        let frame = Arc::new(AtomicU64::new(0));
        let recycle_sink = RecycleSink::new(frame.clone(), drops.as_ref().map(|d| d.send.clone()));
        Ok(Textures {
            cards: Cards { stand_in, device: device10, share_casts: on("LARP_PC_TEXTURES_CASTS"), sizes },
            opt2: on("LARP_PC_TEXTURES_OPT2"),
            pool,
            alias,
            recycle_sink,
            live: RwLock::new(Live { by_object: Map::default(), index: on("LARP_PC_TEXTURES_INDEX").then(Index::default) }),
            targets: RwLock::default(),
            copied: RwLock::default(),
            next: AtomicU32::new(1),
            wrote: Mutex::default(),
            late: Mutex::default(),
            told: AtomicU32::new(0),
            counts: Arc::new(Counts::default()),
            failed: Mutex::new(Vec::new()),
            gone: Mutex::new(VecDeque::new()),
            drops,
            retired_bytes: on("LARP_PC_TEXTURES_RETIRE").then(AtomicU64::default),
            waiting: AtomicU64::new(0),
            enough: AtomicU64::new(WAITING),
            room: OnceLock::new(),
            in_vain: Mutex::default(),
            residency_lock: Mutex::default(),
            retained_after_retire: AtomicU64::new(0),
            frame,
            born: OnceLock::new(),
            rebind: OnceLock::new(),
            twin_born: Arc::new(OnceLock::new()),
            left: OnceLock::new(),
        })
    }

    /// Who is told the object of each texture that is made, on the thread that needed it. (Once.)
    pub(crate) fn on_birth(&self, tell: Box<dyn Fn(usize) + Send + Sync>) {
        let _ = self.born.set(tell);
    }

    /// Who refreshes persistent SRV/UAV slots when a live RT/DS texture is repacked (`object != 0`) or forgets it (`object == 0`). (Once.)
    pub(crate) fn on_rebind(&self, tell: Box<dyn Fn(u32, usize) + Send + Sync>) {
        let _ = self.rebind.set(tell);
    }

    /// Who is told the object of each depth texture when its lazy UAV twin is materialized. (Once.)
    pub(crate) fn on_twin(&self, tell: Box<dyn Fn(usize) + Send + Sync>) {
        let _ = self.twin_born.set(tell);
    }

    /// Who is told of memory that was shown for a texture and needs to be no longer. (Once.)
    pub(crate) fn on_leaving(&self, tell: Box<dyn Fn(u64, u64) + Send + Sync>) {
        let _ = self.left.set(tell);
    }

    /// Returns the Wave D2.9 `P5` RT/DS placed pool & pass-lifetime alias heap coordinator.
    #[inline]
    pub(crate) fn alias(&self) -> &Arc<AliasManager> {
        &self.alias
    }

    /// Non-blocking selective empty placed-heap trim for `card::SpillGuard` during over-physical VRAM surges,
    /// offloading `ID3D12Heap::Release` to `pc-texture-drop` so `card::look()` never stalls the present thread.
    pub(super) fn trim_empties(&self, min_age: Duration, keep_spare_per_bucket: usize) -> (u32, u64) {
        let (mut gone, mut freed_bytes) = self.pool.take_trimmed_empties(min_age, keep_spare_per_bucket);
        let (rtds_gone, rtds_freed) = self.alias.take_trimmed_empties(min_age, keep_spare_per_bucket.min(1));
        gone.extend(rtds_gone);
        freed_bytes += rtds_freed;
        // Wave D3.4.1: gentle pre-cliff / warm-spare trims (`keep_spare_per_bucket > 0`, firing every 2 s above
        // 5,570 MiB) must NOT wipe `CommittedRecycleCache` (3-tier `sweep()` handles `<= 5,920M` / `<= 6,048M` /
        // `> 6,048M` limits); only zero-spare emergency trims (`keep_spare_per_bucket == 0`) drain it to 0 MiB.
        let (recycled_gone, recycled_freed) = if keep_spare_per_bucket == 0 {
            self.recycle_sink.recycle.drain_all_with_bytes()
        } else {
            (Vec::new(), 0)
        };
        freed_bytes += recycled_freed;
        let freed_count = gone.len() as u32 + recycled_gone.len() as u32;
        if let Some(drops) = &self.drops {
            drops.release_heaps(gone);
            drops.release_plain(recycled_gone);
        } else {
            drop(gone);
            drop(recycled_gone);
        }
        (freed_count, freed_bytes)
    }

    fn release_gone(&self, done: Vec<Gone>, allow_async: bool) {
        if done.is_empty() {
            return;
        }
        let try_recycle = allow_async && rtds_recycle_on();
        if !try_recycle {
            for g in &done {
                if let Some(arm) = &g.tex.recycle_arm {
                    arm.disarmed.store(true, Release);
                }
            }
            if allow_async && let Some(drops) = &self.drops {
                let retained = drops.release(done);
                if retained > 0 {
                    self.retained_after_retire.fetch_add(retained, Release);
                }
                return;
            }
            let mut retained = 0u64;
            for g in done {
                if Arc::strong_count(&g.tex) > 1 {
                    retained += 1;
                }
                drop(g);
            }
            if retained > 0 {
                self.retained_after_retire.fetch_add(retained, Release);
            }
            return;
        }
        let mut retained = 0u64;
        let mut to_drop: Vec<(ID3D12Resource, Option<PlacedLease>, Option<[Option<TwinPlane>; 2]>)> = Vec::new();
        for g in done {
            // Strictly mark `recycle_arm.ready = true` ONLY here (post-`FRAMES = 6` GPU completion fence) so
            // delayed final drops from `Views` park cleanly while in-flight GPU resources can NEVER park early.
            if let Some(arm) = &g.tex.recycle_arm {
                if g.tex.in_place.is_none() && !g.tex.has_twins() && !g.tex.residency_low.load(Acquire) {
                    arm.ready.store(true, Release);
                } else {
                    arm.disarmed.store(true, Release);
                }
            }
            match Arc::into_inner(g.tex) {
                Some(mut t) => {
                    if let Some(mut arm) = t.recycle_arm.take() {
                        // Drop extra COM ref (`2 -> 1`) cleanly while `t.resource` still owns the resource.
                        drop(arm.resource.take());
                        if arm.ready.load(Acquire) && !arm.disarmed.load(Acquire) {
                            let evicted = self.recycle_sink.park_or_evict(arm.key, t.resource, arm.bytes);
                            to_drop.extend(evicted.into_iter().map(|r| (r, None, None)));
                        } else {
                            to_drop.push((t.resource, t._placed, t.twins.into_inner()));
                        }
                    } else {
                        to_drop.push((t.resource, t._placed, t.twins.into_inner()));
                    }
                }
                None => {
                    retained += 1;
                }
            }
        }
        if !to_drop.is_empty() {
            if let Some(drops) = &self.drops {
                drops.release_raw(to_drop);
            } else {
                drop(to_drop);
            }
        }
        if retained > 0 {
            self.retained_after_retire.fetch_add(retained, Release);
        }
    }

    /// Non-zero whenever at least one retired `Arc<Tex>` survived past `FRAMES` with an external strong reference.
    #[inline]
    pub(crate) fn retained_retired_epoch(&self) -> u64 {
        self.retained_after_retire.load(Acquire)
    }

    /// Clears the zombie-watch epoch only if no new retained retirement arrived while `Views` was scanning.
    #[inline]
    pub(crate) fn clear_retained_retired_if(&self, expected: u64) {
        if expected != 0 {
            let _ = self.retained_after_retire.compare_exchange(expected, 0, AcqRel, Relaxed);
        }
    }

    /// Who makes room before many are made ([`Self::make_room`]). (Once.)
    pub(crate) fn on_want_of_room(&self, make: Box<Room>) {
        let _ = self.room.set(make);
    }

    /// The card's effective format and flags.
    fn plan(&self, t: &Shape) -> (u32, u32) {
        let mut flags = t.flags;
        let mut format = pc_format(t.format);
        if flags & DEPTH != 0 {
            // A PC depth texture is never written by shaders.
            flags &= !UNORDERED;
            if let Some(&(_, typeless)) = DEPTH_FORMATS.iter().find(|&&(typed, _)| typed == format) {
                format = typeless;
            }
            return (format, flags);
        }
        if flags & (TARGET | UNORDERED) != 0
            && let Some(i) = STAND_INS.iter().position(|&(f, _)| f == format)
            && self.cards.stand_in[i]
        {
            format = STAND_INS[i].1;
        }
        // (An sRGB texture shaders write is made in its plain twin: the views say which is meant.)
        if flags & UNORDERED != 0 && let Some(&(_, plain)) = SRGB.iter().find(|&&(s, _)| s == format) {
            format = plain;
        }
        (format, flags)
    }

    /// Makes a texture for a description (auto-routing non-RT/DS to `TexPool` and eligible RT/DS to Phase 5A `RtdsPool`).
    pub(crate) fn make(&self, title: Shape) -> Result<Tex, String> {
        self.make_placed_mode(title, None, false)
    }

    fn make_placed_mode(
        &self,
        title: Shape,
        alias_place: Option<(u32, &ID3D12Heap, u64, u64)>,
        force_dedicated: bool,
    ) -> Result<Tex, String> {
        let (format, flags) = self.plan(&title);
        let (mut casts, list) = if flags & DEPTH == 0 {
            cast_formats(format, flags & UNORDERED != 0, self.cards.share_casts)
        } else {
            (Cow::default(), Cow::default())
        };
        let desc = |format: u32, flags: u32| D3D12_RESOURCE_DESC1 {
            Dimension: D3D12_RESOURCE_DIMENSION(title.dimension as i32),
            Width: title.width,
            Height: title.height,
            DepthOrArraySize: title.depth.max(1) as u16,
            MipLevels: title.mips as u16,
            Format: DXGI_FORMAT(format as i32),
            SampleDesc: DXGI_SAMPLE_DESC { Count: title.samples, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAGS(flags as i32),
            ..Default::default()
        };
        let create = |format: u32, flags: u32, list: &[DXGI_FORMAT]| -> windows::core::Result<Option<ID3D12Resource>> {
            let mut r: Option<ID3D12Resource> = None;
            // SAFETY: a plain creation; the descriptions and the list live for the call.
            unsafe {
                self.cards.device.CreateCommittedResource3(
                    &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    &desc(format, flags),
                    D3D12_BARRIER_LAYOUT_COMMON,
                    None,
                    None,
                    if list.is_empty() { None } else { Some(list) },
                    &mut r,
                )?;
            }
            Ok(r)
        };
        let mut used = format;
        let mut lease: Option<PlacedLease> = None;
        let mut rtds_lease: Option<RtdsLease> = None;
        let mut placed_bytes = 0u64;
        let mut from_recycle = false;
        let mut cached_info: Option<(u32, u64)> = None;

        let resource = if let Some((slab_id, heap, offset, slot_bytes)) = alias_place {
            let d1 = desc(format, flags);
            let first = self.alias.create_aliased(slab_id, heap, offset, slot_bytes, &d1, &list);
            if let Ok(Some((r, rl))) = first {
                rtds_lease = Some(rl);
                placed_bytes = slot_bytes;
                r
            } else if first.is_err() && !casts.is_empty() {
                let fam = family(format);
                if let Ok(Some((r, rl))) = self.alias.create_aliased(slab_id, heap, offset, slot_bytes, &desc(fam, flags), &[]) {
                    casts = Cow::Borrowed(&[]);
                    used = fam;
                    rtds_lease = Some(rl);
                    placed_bytes = slot_bytes;
                    r
                } else {
                    return Err(format!("{title:?}: aliased placement failed"));
                }
            } else {
                return Err(format!("{title:?}: aliased placement failed"));
            }
        } else if !force_dedicated && flags & (TARGET | DEPTH) != 0 && title.samples == 1 {
            let d1 = desc(format, flags);
            let info = self.cards.sizes.of(&self.cards.device, &d1);
            cached_info = Some((format, info.SizeInBytes));
            let cur_frame = self.frame.load(Relaxed);
            // Wave D2.9.2: post-boot large RT/DS creations (Pause Map, Cutscene, Photo Mode) bypass `RtdsPool`
            // so they remain standalone committed and W8-demotable to `0 MiB` local VRAM when closed.
            let is_post_boot_modal = cur_frame > POST_BOOT_MODAL_FRAME && info.SizeInBytes >= POST_BOOT_MODAL_MIN_BYTES;
            let first_rtds = if is_post_boot_modal || self.alias.mode() == AliasMode::Off {
                Ok(None)
            } else {
                self.alias.create_pooled(&d1, info.SizeInBytes, info.Alignment, &list, cur_frame)
            };
            if let Ok(Some((r, b, rl))) = first_rtds {
                rtds_lease = Some(rl);
                placed_bytes = b;
                r
            } else {
                let retry_rtds = if !is_post_boot_modal
                    && self.alias.mode() != AliasMode::Off
                    && first_rtds.is_err()
                    && !casts.is_empty()
                {
                    let fam = family(format);
                    let df = desc(fam, flags);
                    let finfo = self.cards.sizes.of(&self.cards.device, &df);
                    match self.alias.create_pooled(&df, finfo.SizeInBytes, finfo.Alignment, &[], cur_frame) {
                        Ok(Some((r, b, rl))) => {
                            casts = Cow::Borrowed(&[]);
                            used = fam;
                            rtds_lease = Some(rl);
                            placed_bytes = b;
                            Some(r)
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(r) = retry_rtds {
                    r
                } else if rtds_recycle_on()
                    && title.mips != 0
                    && info.SizeInBytes >= RECYCLE_MIN_BYTES
                    && info.SizeInBytes <= RECYCLE_MAX_BYTES_ONE
                    && let Some((r, b)) = self.recycle_sink.recycle.try_take(RecycleKey {
                        title,
                        used_format: format,
                        flags,
                        has_casts: !list.is_empty(),
                    })
                {
                    self.counts.recycled_rtds.fetch_add(1, Relaxed);
                    placed_bytes = b;
                    from_recycle = true;
                    r
                } else {
                    let mut made = card::again(
                        || create(format, flags, &list),
                        || {
                            drop(self.recycle_sink.recycle.drain_all());
                            if let Some(drops) = &self.drops {
                                drops.drain();
                            }
                            self.pool.empties();
                            super::files_card::empties();
                        },
                    );
                    if !matches!(made, Ok(Some(_))) && !casts.is_empty() {
                        casts = Cow::Borrowed(&[]);
                        used = family(format);
                        if rtds_recycle_on()
                            && title.mips != 0
                            && info.SizeInBytes >= RECYCLE_MIN_BYTES
                            && info.SizeInBytes <= RECYCLE_MAX_BYTES_ONE
                            && let Some((r, b)) = self.recycle_sink.recycle.try_take(RecycleKey {
                                title,
                                used_format: used,
                                flags,
                                has_casts: false,
                            })
                        {
                            self.counts.recycled_rtds.fetch_add(1, Relaxed);
                            placed_bytes = b;
                            from_recycle = true;
                            made = Ok(Some(r));
                        } else {
                            made = create(used, flags, &[]);
                        }
                    }
                    match made {
                        Ok(Some(r)) => r,
                        Ok(None) => return Err(format!("{title:?}: nothing came back")),
                        Err(e) => return Err(format!("{title:?} as format {used}: {e}")),
                    }
                }
            }
        } else {
            let first_placed = if force_dedicated {
                Ok(None)
            } else {
                self.pool.create_placed(&desc(format, flags), flags, &list)
            };
            if let Ok(Some((r, b, l))) = first_placed {
                lease = Some(l);
                placed_bytes = b;
                r
            } else {
                // If `CreatePlacedResource2` rejected `casts` (e.g. E_INVALIDARG on cast list), retry placed with
                // `family(format)` BEFORE falling back to standalone committed `CreateCommittedResource3`.
                let retry_placed = if !force_dedicated && first_placed.is_err() && !casts.is_empty() {
                    let fam = family(format);
                    match self.pool.create_placed(&desc(fam, flags), flags, &[]) {
                        Ok(Some((r, b, l))) => {
                            casts = Cow::Borrowed(&[]);
                            used = fam;
                            lease = Some(l);
                            placed_bytes = b;
                            Some(r)
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(r) = retry_placed {
                    r
                } else {
                    let mut made = card::again(
                        || create(format, flags, &list),
                        || {
                            drop(self.recycle_sink.recycle.drain_all());
                            if let Some(drops) = &self.drops {
                                drops.drain();
                            }
                            self.pool.empties();
                            super::files_card::empties();
                        },
                    );
                    if !matches!(made, Ok(Some(_))) && !casts.is_empty() {
                        // Typeless shows as all of its family; only what other families read is lost.
                        casts = Cow::Borrowed(&[]);
                        used = family(format);
                        if !force_dedicated
                            && let Ok(Some((r, b, l))) = self.pool.create_placed(&desc(used, flags), flags, &[])
                        {
                            lease = Some(l);
                            placed_bytes = b;
                            made = Ok(Some(r));
                        } else {
                            made = create(used, flags, &[]);
                        }
                    }
                    match made {
                        Ok(Some(r)) => r,
                        Ok(None) => return Err(format!("{title:?}: nothing came back")),
                        Err(e) => return Err(format!("{title:?} as format {used}: {e}")),
                    }
                }
            }
        };
        // Wave D2.5.3: protect standalone committed RT/DS render targets (`TARGET | DEPTH`, ~1,079 MiB at 720p) with
        // `D3D12_RESIDENCY_PRIORITY_HIGH` so WDDM never evicts active G-buffer/depth/lighting/reflection targets
        // ahead of `LOW`-priority streamed `files_card` heaps. (Placed/aliased resources inherit priority from their heap,
        // and recycled resources were never parked while `residency_low`.)
        if !from_recycle
            && lease.is_none()
            && rtds_lease.is_none()
            && flags & (TARGET | DEPTH) != 0
            && let Ok(base) = self.cards.device.cast::<ID3D12Device>()
        {
            card::stays_resource(&base, &resource, false);
        }
        let all = if placed_bytes != 0 {
            placed_bytes
        } else if let Some((fmt, bytes)) = cached_info
            && fmt == used
        {
            bytes
        } else {
            self.cards.sizes.of(&self.cards.device, &desc(used, flags)).SizeInBytes
        };
        let planes = if matches!(used, 19 | 44) { 2 } else { 1 };
        // (24-bit depth is copied to and from nothing else; the console has none.)
        // Twins are allocated lazily on first actual UAV write/transition (`Tex::ensure_twins`).
        let can_twin = title.flags & (DEPTH | UNORDERED) == DEPTH | UNORDERED && matches!(used, 19 | 39 | 53) && title.samples == 1;
        let mips = if super::files::stream_opt() && title.mips as u16 != 0 {
            u32::from(title.mips as u16)
        } else {
            // SAFETY: the live resource knows how many levels D3D chose when the title requested all of them.
            unsafe { resource.GetDesc() }.MipLevels.into()
        };
        self.counts.bytes.fetch_add(all, Relaxed);
        let id = self.next.fetch_add(1, Relaxed);
        super::listing::made(id, title.width, title.height, format);
        if super::crash::watched() {
            let name = HSTRING::from(format!("picture {id}, {}x{}x{} format {format}", title.width, title.height, title.depth));
            // SAFETY: a texture just made; the name is copied.
            let _ = unsafe { resource.SetName(&name) };
        }
        // Phase 5B aliased RT/DS textures start in `D3D12_BARRIER_LAYOUT_UNDEFINED` and initialize inline on first GPU
        // use (`UNDEFINED + DISCARD` clear or `discard_init_on_list`); Phase 5A non-aliased `RtdsPool` textures start
        // directly in `D3D12_BARRIER_LAYOUT_COMMON` just like committed RTs (zero creation fence stalls).
        let needs_init = rtds_lease.as_ref().is_some_and(RtdsLease::is_aliased);
        let final_title = Shape { mips, ..title };
        let recycle_arm = if rtds_recycle_on()
            && lease.is_none()
            && rtds_lease.is_none()
            && title.samples == 1
            && mips != 0
            && flags & (TARGET | DEPTH) != 0
            && all >= RECYCLE_MIN_BYTES
            && all <= RECYCLE_MAX_BYTES_ONE
        {
            Some(TexRecycleArm {
                sink: self.recycle_sink.clone(),
                resource: Some(resource.clone()),
                key: RecycleKey {
                    title: final_title,
                    used_format: used,
                    flags,
                    has_casts: !casts.is_empty(),
                },
                bytes: all,
                ready: AtomicBool::new(false),
                disarmed: AtomicBool::new(false),
            })
        } else {
            None
        };
        Ok(Tex {
            resource,
            _placed: lease,
            _rtds_lease: rtds_lease,
            recycle_arm,
            needs_init: AtomicBool::new(needs_init),
            id,
            title: final_title,
            format: used,
            casts,
            flags,
            planes,
            can_twin,
            twins: OnceLock::new(),
            twin_init: Mutex::new(()),
            twin_device: can_twin.then(|| self.cards.device.clone()),
            twin_pool: can_twin.then(|| self.pool.clone()),
            twin_counts: can_twin.then(|| self.counts.clone()),
            twin_born: can_twin.then(|| self.twin_born.clone()),
            twin_object: AtomicUsize::new(0),
            bytes: all,
            twin_bytes: AtomicU64::new(0),
            in_place: None,
            laid: 0,
            last_used: AtomicU64::new(self.frame.load(Relaxed)),
            residency_low: AtomicBool::new(false),
            repromote_count: AtomicU8::new(0),
            srv_exposed: AtomicBool::new(false),
            retired_frame: AtomicU64::new(0),
        })
    }

    /// Whether the title's processor reads the texture in place, and where: the title lays those out in plain rows (which begin on 256 bytes, as a
    /// copy's into a buffer do), and nothing else that the card writes.
    fn in_place(&self, t: &Tex, object: usize, words: &[u32; 14]) -> Option<InPlace> {
        /// `D3D12_TEXTURE_LAYOUT_ROW_MAJOR`, and the console's own word for it.
        const PLAIN: [u32; 2] = [1, 0x100];
        let simple = t.title.mips == 1 && t.title.depth <= 1 && t.title.samples == 1 && !t.depth() && family(t.format) == family(pc_format(t.title.format));
        if !PLAIN.contains(&words[11]) || !simple {
            return None;
        }
        let Some(What::Texture { address, .. }) = resources::what(object) else { return None };
        if address == 0 || super::files::is_handle(address) || super::files::word(address).is_none() {
            return None;
        }
        let (mut at, mut rows) = (D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(), 0);
        // SAFETY: plain questions about a live texture.
        unsafe { self.cards.device.GetCopyableFootprints(&t.resource.GetDesc(), 0, 1, 0, Some(&mut at), Some(&mut rows), None, None) };
        let bytes = u64::from(at.Footprint.RowPitch) * u64::from(rows);
        Some(InPlace {
            rows: Rows { address, bytes, footprint: at.Footprint },
            name: Name::of(object),
            copies: AtomicU32::new(0),
            left: AtomicU32::new(0),
            owed: AtomicU8::new(0),
            stage: AtomicU8::new(InPlace::NOT_YET),
            waited: AtomicU8::new(0),
            last: AtomicU64::new(0),
            often: AtomicBool::new(false),
        })
    }

    /// The texture of the title's object at `object`, if something was done with it already. (One of another object that had the address
    /// before goes.)
    pub(crate) fn fitting(&self, object: usize, words: &[u32; 14]) -> Option<Arc<Tex>> {
        self.check_fit(object, words, self.get_raw(object)?)
    }

    /// A view that already looked up this object can check the very same Arc without a second RwLock lookup.
    pub(super) fn check_fit(&self, object: usize, words: &[u32; 14], t: Arc<Tex>) -> Option<Arc<Tex>> {
        if t.fits(&Shape::of(words)) {
            self.touch(&t);
            return Some(t);
        }
        self.counts.again.fetch_add(1, Relaxed);
        self.released(object, t.id);
        None
    }

    /// Lock-light texture ID lookup without cloning the `Arc<Tex>`.
    #[inline]
    pub(super) fn id_of(&self, object: usize) -> Option<u32> {
        if self.opt2 {
            self.live.read().unwrap_or_else(|e| e.into_inner()).by_object.get(&object).map(|t| t.id)
        } else {
            self.get_raw(object).map(|t| t.id)
        }
    }

    /// The same for whoever draws, computes or copies into it: made now if it is not there.
    ///
    /// It is made outside the lock: that takes 0.05 to 0.5 ms, and every draw of every other list looks textures up meanwhile. When two lists want
    /// the same one at the same time, the one that is there first stays.
    #[inline]
    pub(crate) fn of(&self, object: usize, words: &[u32; 14]) -> Option<Arc<Tex>> {
        let shape = Shape::of(words);
        {
            let live = self.live.read().unwrap_or_else(|e| e.into_inner());
            if let Some(t) = live.by_object.get(&object).filter(|t| t.fits(&shape)) {
                let t = t.clone();
                drop(live);
                self.touch(&t);
                return Some(t);
            }
        }
        self.create(object, words, shape)
    }

    #[cold]
    fn create(&self, object: usize, words: &[u32; 14], shape: Shape) -> Option<Arc<Tex>> {
        let began = Instant::now();
        let made = self.make(shape);
        let took = began.elapsed();
        slow::spent(On::Targets, took);
        if took >= LONG {
            tracing::info!("PC renderer: {:.1} ms to make a texture of the engine's: {shape:?}", took.as_secs_f64() * 1000.0);
        }
        match made {
            Ok(mut t) => {
                (t.laid, t.in_place) = (words[11], self.in_place(&t, object, words));
                if t.in_place.is_some()
                    && let Some(mut arm) = t.recycle_arm.take()
                {
                    drop(arm.resource.take());
                }
                t.twin_object.store(object, Release);
                let t = Arc::new(t);
                #[cfg(test)]
                tests::MEANWHILE.take().into_iter().for_each(|f| f());
                let published = self.live.write().unwrap_or_else(|e| e.into_inner()).publish(object, &t, self.opt2);
                let before = match published {
                    Published::Already(first) => {
                        // (Nobody has seen this one.)
                        self.counts.given_up.fetch_add(t.total_bytes(), Relaxed);
                        return Some(first);
                    }
                    Published::New { replaced } => replaced,
                };
                self.counts.made.fetch_add(1, Relaxed);
                self.counts.in_place.fetch_add(t.in_place.is_some().into(), Relaxed);
                if let Some(before) = before {
                    self.counts.again.fetch_add(1, Relaxed);
                    self.retire(before);
                }
                if self.alias.is_v2_mode()
                    && t._placed.is_none()
                    && t._rtds_lease.is_none()
                    && t.in_place.is_none()
                    && !t.has_twins()
                    && !t.can_twin
                    && t.title.samples == 1
                    && t.title.mips == 1
                    && t.title.depth <= 1
                    && t.flags & (TARGET | DEPTH) != 0
                    && t.bytes >= ALIAS_MIN_BYTES
                    && t.title.width <= ALIAS_V2_MAX_WIDTH
                    && t.title.height <= ALIAS_V2_MAX_HEIGHT
                {
                    self.alias.register_candidate(t.id, object, t.bytes);
                }
                if let Some(tell) = self.born.get() {
                    tell(object);
                }
                Some(t)
            }
            Err(why) => {
                self.counts.failed.fetch_add(1, Relaxed);
                let mut f = self.failed.lock().unwrap_or_else(|e| e.into_inner());
                if f.len() < 16 && !f.contains(&why) {
                    tracing::warn!(why, "PC renderer: a texture could not be made");
                    f.push(why);
                }
                None
            }
        }
    }

    /// The engine made an object for a texture the card writes, whose memory begins at `address`.
    pub(crate) fn made_at(&self, address: u64, object: usize) {
        if address != 0 {
            self.targets.write().unwrap_or_else(|e| e.into_inner()).insert(address, object);
        }
    }
    /// The last one it made there, for a view that names it by the address.
    pub(crate) fn target_at(&self, address: u64) -> Option<usize> {
        if self.opt2 && address == 0 {
            return None;
        }
        self.targets.read().unwrap_or_else(|e| e.into_inner()).get(&address).copied()
    }

    /// The engine gave up an object, whose memory is at `address`: its texture goes when the last list and view that hold it are done, and no view
    /// finds it by the address.
    pub(crate) fn let_go(&self, object: usize, address: u64) {
        // Neither address book admits zero. Other objects may have reused a
        // nonzero address between the shared lookup and taking the write lock.
        if address != 0 || !self.opt2 {
            self.forget_address(object, address);
        }
        if let Some(id) = self.id_of(object) {
            self.released(object, id);
        }
    }

    fn forget_address(&self, object: usize, address: u64) {
        for book in [&self.targets, &self.copied] {
            // (Most stand in neither.)
            let its = |all: &Map<u64, usize>| all.get(&address) == Some(&object);
            if its(&book.read().unwrap_or_else(|e| e.into_inner())) {
                let mut all = book.write().unwrap_or_else(|e| e.into_inner());
                if self.opt2 {
                    if let Entry::Occupied(e) = all.entry(address) && *e.get() == object {
                        e.remove();
                    }
                } else if its(&all) {
                    all.remove(&address);
                }
            }
        }
    }

    /// Texture `id` is an object's no longer: it goes as said above. (The object may have another by now.)
    fn released(&self, object: usize, id: u32) {
        let removed = self.live.write().unwrap_or_else(|e| e.into_inner()).remove(object, id, self.opt2);
        if let Some(t) = removed {
            self.counts.released.fetch_add(1, Relaxed);
            self.retire(t);
        }
    }

    /// A list wrote these, which the title's processor reads in place.
    pub(crate) fn wrote(&self, these: Vec<Arc<Tex>>) {
        if !these.is_empty() {
            let mut all = self.wrote.lock().unwrap_or_else(|e| e.into_inner());
            self.merge_written(&mut all, these);
        }
    }

    fn merge_written(&self, all: &mut Vec<Arc<Tex>>, these: Vec<Arc<Tex>>) {
        // written() hands off the allocation every frame. The first list's
        // tracker normally supplies distinct IDs, so keep its allocation.
        if self.opt2 && all.is_empty() && !these.is_empty()
            && these.iter().enumerate().all(|(i, t)| !these[..i].iter().any(|o| o.id == t.id))
        {
            *all = these;
            return;
        }
        for t in these {
            // The last write goes last: two textures may lie in the same memory.
            if self.opt2 {
                if let Some(i) = all.iter().position(|o| o.id == t.id) {
                    all.remove(i);
                }
            } else {
                all.retain(|o| o.id != t.id);
            }
            all.push(t);
        }
    }

    pub(crate) fn has_written(&self) -> bool {
        !self.wrote.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    /// All of those since the last time it was asked.
    pub(crate) fn written(&self) -> Vec<Arc<Tex>> {
        std::mem::take(&mut *self.wrote.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// The rows of one of them are on their way to the title's memory.
    pub(super) fn brought(&self, t: &Tex) {
        if let Some(p) = &t.in_place
            && p.copies.fetch_add(1, Relaxed) == 0
        {
            self.tell(t, "the first copy", p);
        }
    }

    /// One that `queue` wrote stays where it is, because nobody has the address of the title's memory for it.
    pub(super) fn left_out(&self, t: &Arc<Tex>, queue: u8) {
        let Some(p) = &t.in_place else { return };
        // (If somebody asks at this moment, either he finds this or it is found below that he did.)
        p.owed.store(queue, SeqCst);
        if p.asked() {
            return self.owed(t, p);
        }
        self.counts.rows_left.fetch_add(1, Relaxed);
        self.counts.left_bytes.fetch_add(p.rows.bytes, Relaxed);
        if p.left.fetch_add(1, Relaxed) == 0 {
            self.tell(t, "left out from now on", p);
        }
    }

    /// The title has the address of the texture at `object` from now on ([`Way`]). What was left out before goes there at the next frame's end.
    pub(crate) fn asked(&self, object: usize) {
        if let Some(t) = self.get(object)
            && let Some(p) = &t.in_place
        {
            if p.left.load(Relaxed) != 0 {
                self.tell(&t, "copied again", p);
            }
            self.owed(&t, p);
        }
    }

    /// What was brought of it last may be overtaken by what was brought before: unless it is written again, it goes there once more, when all of
    /// this frame is through.
    pub(super) fn once_more(&self, t: &Arc<Tex>) {
        if let Some(p) = &t.in_place {
            self.late.lock().unwrap_or_else(|e| e.into_inner()).push((t.clone(), false, p.copies.load(Relaxed)));
        }
    }

    fn owed(&self, t: &Arc<Tex>, p: &InPlace) {
        match p.owed.swap(0, SeqCst) {
            0 => {}
            // (A list of that queue may write it at the frame's end, and the copy is on the other one: see `Recorder::put_in_place`.)
            COMPUTE => self.late.lock().unwrap_or_else(|e| e.into_inner()).push((t.clone(), false, p.copies.load(Relaxed))),
            _ => self.wrote(vec![t.clone()]),
        }
    }

    /// The frame's end: which of those that were written since the last one are copied now. The others are left out.
    pub(crate) fn choose(&self) {
        let mut due = Vec::new();
        self.late.lock().unwrap_or_else(|e| e.into_inner()).retain_mut(|(t, ended, copies)| {
            // (One that was written again since, by a list that knew of it, is there; one that was given up is nobody's.)
            let still = t.in_place.as_ref().is_some_and(|p| !p.given_up() && p.copies.load(Relaxed) == *copies);
            if still && *ended {
                due.push(t.clone());
            }
            still && !std::mem::replace(ended, true)
        });
        let mut left = Vec::new();
        if self.opt2 {
            // Merge and partition under one lock. Move the old references out
            // before left_out, which can itself enqueue a new write.
            let mut all = self.wrote.lock().unwrap_or_else(|e| e.into_inner());
            self.merge_written(&mut all, due);
            left.extend(all.extract_if(.., |t| !t.in_place.as_ref().is_some_and(InPlace::wanted)));
        } else {
            self.wrote(due);
            self.wrote.lock().unwrap_or_else(|e| e.into_inner()).retain(|t| {
                let wanted = t.in_place.as_ref().is_some_and(InPlace::wanted);
                if !wanted {
                    left.push(t.clone());
                }
                wanted
            });
        }
        left.iter().for_each(|t| self.left_out(t, GRAPHICS));
    }

    fn tell(&self, t: &Tex, what: &str, p: &InPlace) {
        if self.told.fetch_add(1, Relaxed) < TOLD {
            tracing::info!(
                "PC renderer: rows for the title's processor: {what} of tex{} {}x{} format {}, {} KiB at {:#x} ({} copied, {} left out): {}",
                t.id, t.title.width, t.title.height, t.title.format, p.rows.bytes >> 10, p.rows.address, p.copies.load(Relaxed), p.left.load(Relaxed), p.way()
            );
        }
    }

    fn retire(&self, t: Arc<Tex>) {
        if self.alias.is_v2_mode() {
            self.alias.forget_texture(t.id);
        }
        if self.alias.is_full()
            && let Some(rebind) = self.rebind.get()
        {
            rebind(t.id, 0);
        }
        if let Some(p) = &t.in_place {
            // (Nobody reads it there any more, and by the frame's end the memory may be somebody else's.)
            self.wrote.lock().unwrap_or_else(|e| e.into_inner()).retain(|o| o.id != t.id);
            if p.give_up()
                && let Some(tell) = self.left.get()
            {
                tell(p.rows.address, p.rows.bytes);
            }
        }
        let bytes = t.total_bytes();
        self.counts.given_up.fetch_add(bytes, Relaxed);
        let mut gone = self.gone.lock().unwrap_or_else(|e| e.into_inner());
        // Sample `frame` while holding `gone` so `frame()`'s `partition_point` stays strictly monotonic.
        let now = self.frame.load(Relaxed);
        t.retired_frame.store(now.max(1), Release);
        self.waiting.fetch_add(bytes, Relaxed);
        if let Some(retired) = &self.retired_bytes {
            retired.fetch_add(bytes, Relaxed);
        }
        gone.push_back(Gone { frame: now, held: false, bytes, tex: t });
    }

    /// How many bytes were given up and are not gone yet.
    pub(crate) fn given_up(&self) -> u64 {
        if let Some(retired) = &self.retired_bytes {
            return retired.load(Relaxed);
        }
        self.gone.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|g| g.bytes).sum()
    }

    /// The engine is about to make a texture the card writes. If much was given up and waits for its frames to pass, that goes first: when a setting
    /// wants other pictures it gives up 2 GB and makes as much in one frame, more than a card has beside the rest; and whoever goes through such a
    /// setting's values in a menu would have one set more with each of them, until there is no memory at all.
    ///
    /// The engine puts the new ones into the memory of the old, so at this moment nobody uses them any more, neither the card nor who records for it.
    /// (Later, when lists are begun again, there is no such moment: they may look at places that still show an old one.)
    pub(crate) fn make_room(&self) {
        let threshold = || {
            let base = self.enough.load(Relaxed);
            if card::short() { base.min(WAITING_SHORT) } else { base }
        };
        let soft_threshold = threshold().min(WAITING_SOFT);
        if self.waiting.load(Relaxed) < soft_threshold {
            return;
        }
        // Always reclaim already frame-expired `gone` textures and idle placed heaps non-blockingly at 32 MiB
        // (zero GPU/queue stall) before ever considering the blocking `Submission::still()` drain at 128/256 MiB.
        {
            let now = self.frame.load(Relaxed);
            let mut expired = Vec::new();
            {
                let mut gone = self.gone.lock().unwrap_or_else(|e| e.into_inner());
                let mut total_bytes = 0u64;
                let mut waiting_bytes = 0u64;
                while gone.front().is_some_and(|g| g.frame + FRAMES <= now) {
                    if let Some(g) = gone.pop_front() {
                        total_bytes += g.bytes;
                        if !g.held {
                            waiting_bytes += g.bytes;
                        }
                        expired.push(g);
                    }
                }
                if waiting_bytes != 0 {
                    self.waiting.fetch_sub(waiting_bytes, Relaxed);
                }
                if total_bytes != 0
                    && let Some(retired) = &self.retired_bytes
                {
                    retired.fetch_sub(total_bytes, Relaxed);
                }
            }
            self.release_gone(expired, false);
            drop(self.recycle_sink.recycle.drain_all());
            self.pool.empties();
        }
        self.make_room_at(threshold());
    }

    /// Renderer installs Submission::still here. It requires every begun list to be through and excludes new recordings
    /// while the views are detached.
    fn make_room_at(&self, enough: u64) {
        let much = || self.waiting.load(Relaxed) >= enough;
        if !much() {
            return;
        }
        let Some(room) = self.room.get() else { return };
        let mut in_vain = self.in_vain.lock().unwrap_or_else(|e| e.into_inner());
        let frame = Some(self.frame.load(Relaxed));
        // (Another thread may have made room meanwhile, or waited in vain.)
        if !much() || *in_vain == frame {
            return;
        }
        let these: HashSet<u32> = self.gone.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|g| g.tex.id).collect();
        let began = Instant::now();
        let still = room(&these);
        let after = began.elapsed().as_secs_f32() * 1e3;
        if let Err([unsent, sent]) = still {
            *in_vain = frame;
            tracing::warn!(
                "PC renderer: pictures anew: {} given up wait for their frames: {unsent} lists were not sent, the card had {sent}, after {after:.1} ms",
                these.len()
            );
            return;
        }
        let (mut went, mut held, mut bytes) = (Vec::new(), 0, 0);
        {
            let mut gone = self.gone.lock().unwrap_or_else(|e| e.into_inner());
            let mut keep = |mut g: Gone| {
                // The callback ran without this lock. New arrivals were not covered by the all-lists check.
                if !these.contains(&g.tex.id) {
                    return Some(g);
                }
                // Who still has one may begin a list with it: that waits as before. (Nobody comes to have one any more.)
                if !g.held {
                    self.waiting.fetch_sub(g.bytes, Relaxed);
                }
                if Arc::strong_count(&g.tex) == 1 {
                    bytes += g.bytes;
                    went.push(g.tex);
                    None
                } else {
                    if !g.held {
                        held += g.bytes;
                        g.held = true;
                    }
                    Some(g)
                }
            };
            if let Some(retired) = &self.retired_bytes {
                // Keep the deque allocation and FIFO order. Only the original prefix is examined.
                for _ in 0..gone.len() {
                    let Some(g) = gone.pop_front() else {
                        tracing::warn!("PC renderer: fewer textures given up than were counted");
                        break;
                    };
                    if let Some(g) = keep(g) {
                        gone.push_back(g);
                    }
                }
                retired.fetch_sub(bytes, Relaxed);
            } else {
                let previous = std::mem::take(&mut *gone);
                gone.extend(previous.into_iter().filter_map(keep));
            }
        }
        let count = went.len();
        // (Released outside the lock.)
        drop(went);
        tracing::info!(
            "PC renderer: pictures anew: {count} given up went before others are made, {} MiB (and {} are held), after {after:.1} + {:.1} ms",
            bytes >> 20,
            held >> 20,
            began.elapsed().as_secs_f32() * 1e3 - after
        );
    }

    /// Current renderer frame number (for cross-module retirement age checks).
    #[inline]
    pub(crate) fn current_frame(&self) -> u64 {
        self.frame.load(Relaxed)
    }

    /// Lock-free hot-path recency mark: at most one `SeqCst` store per frame per texture; only takes `residency_lock`
    /// on the cold path when promoting a previously demoted RT/DS target (or `RtdsPool` slab) back from `MINIMUM` to `HIGH`.
    #[inline]
    fn touch(&self, t: &Tex) {
        let now = self.frame.load(Relaxed);
        if t.last_used.load(Relaxed) != now {
            t.last_used.store(now, SeqCst);
        }
        if t.residency_low.load(SeqCst) {
            self.promote_rtds(t);
        }
        if let Some(lease) = &t._rtds_lease {
            lease.touch(now);
        }
    }

    #[cold]
    fn promote_rtds(&self, t: &Tex) {
        let _guard = self.residency_lock.lock().unwrap_or_else(|e| e.into_inner());
        if t.residency_low.swap(false, SeqCst)
            && let Ok(base) = self.cards.device.cast::<ID3D12Device>()
        {
            card::stays_resource(&base, &t.resource, false);
            if let Some(arm) = &t.recycle_arm
                && !t.has_twins()
                && t.in_place.is_none()
            {
                arm.disarmed.store(false, Release);
            }
            t.repromote_count.fetch_add(1, Relaxed);
            self.counts.promoted_rtds.fetch_add(1, Relaxed);
        }
    }

    /// Demotes cold standalone committed RT/DS targets (`>= COLD_RTDS_MIN_BYTES`) from `HIGH` to `MINIMUM` priority
    /// using Wave D3.4 size-tiered idle windows & repromote limits (`LARP_COLD_RTDS_BACKOFF=0` reverts to flat 600f):
    /// - Modal (`>= 16 MiB` or `>= 2560x1440`): `300f -> 900f` (3x backoff), max `2` repromotes.
    /// - Medium (`4–16 MiB`): `900f` (`600f` over physical) `-> 2,700f` (`1,800f`), max `2` repromotes.
    /// - Small (`1–4 MiB`): `1,800f`, permanent `HIGH` after `1` repromote; sweeps cap at `<= 8` largest targets.
    fn demote_cold_rtds(&self, now: u64, min_idle_frames: u64) -> usize {
        self.demote_cold_rtds_with(now, min_idle_frames, card::physical_overflow_bytes() > 0, cold_rtds_backoff_on())
    }

    fn demote_cold_rtds_with(&self, now: u64, min_idle_frames: u64, over_phys: bool, backoff_on: bool) -> usize {
        let mut candidates: Vec<(Arc<Tex>, u64)> = {
            let live = self.live.read().unwrap_or_else(|e| e.into_inner());
            live.by_object
                .values()
                .filter_map(|t| {
                    if t._placed.is_some()
                        || t._rtds_lease.is_some()
                        || t.flags & (TARGET | DEPTH) == 0
                        || t.bytes < COLD_RTDS_MIN_BYTES
                        || t.residency_low.load(Relaxed)
                    {
                        return None;
                    }
                    let repromotes = t.repromote_count.load(Relaxed);
                    let is_modal = t.bytes >= COLD_MODAL_MIN_BYTES || t.title.width >= 2560 || t.title.height >= 1440;
                    let needed = cold_rtds_tier_idle(min_idle_frames, t.bytes, is_modal, over_phys, repromotes, backoff_on)?;
                    (now.saturating_sub(t.last_used.load(Relaxed)) >= needed).then(|| (t.clone(), needed))
                })
                .collect()
        };
        if candidates.is_empty() {
            return 0;
        }
        if backoff_on && candidates.len() > COLD_RTDS_MAX_DEMOTE_PER_SWEEP {
            candidates.sort_by(|a, b| b.0.bytes.cmp(&a.0.bytes).then(a.0.id.cmp(&b.0.id)));
            candidates.truncate(COLD_RTDS_MAX_DEMOTE_PER_SWEEP);
        }
        let Ok(base) = self.cards.device.cast::<ID3D12Device>() else { return 0 };
        let _guard = self.residency_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut demoted = 0usize;
        for (t, needed) in candidates {
            if !t.residency_low.swap(true, SeqCst) {
                // Dekker SeqCst double-check: if a render thread touched `t` concurrently, keep it `HIGH`.
                if now.saturating_sub(t.last_used.load(SeqCst)) < needed {
                    t.residency_low.store(false, SeqCst);
                    continue;
                }
                card::minimum_priority_resource(&base, &t.resource);
                if let Some(arm) = &t.recycle_arm {
                    arm.disarmed.store(true, Release);
                }
                self.counts.demoted_rtds.fetch_add(1, Relaxed);
                demoted += 1;
            }
        }
        demoted
    }

    #[inline]
    fn get_raw(&self, object: usize) -> Option<Arc<Tex>> {
        self.live.read().unwrap_or_else(|e| e.into_inner()).by_object.get(&object).cloned()
    }

    /// The texture of an object, if it has one.
    #[inline]
    pub(crate) fn get(&self, object: usize) -> Option<Arc<Tex>> {
        let t = self.get_raw(object)?;
        self.touch(&t);
        Some(t)
    }

    /// A texture in memory at `address` is ours because something is copied into it.
    pub(crate) fn copied(&self, address: u64, object: usize) {
        if address != 0 {
            self.copied.write().unwrap_or_else(|e| e.into_inner()).insert(address, object);
        }
    }
    /// Its object, for a view that names it by the address.
    pub(crate) fn copied_at(&self, address: u64) -> Option<usize> {
        if self.opt2 && address == 0 {
            return None;
        }
        let object = *self.copied.read().unwrap_or_else(|e| e.into_inner()).get(&address)?;
        self.id_of(object).map(|_| object)
    }

    /// A frame ended: what was released [`FRAMES`] ago is used by no list.
    pub(crate) fn frame(&self) {
        let now = self.frame.fetch_add(1, Relaxed) + 1;
        let mut done = Vec::new();
        let mut bytes = 0;
        {
            let mut gone = self.gone.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(retired) = &self.retired_bytes {
                if gone.front().is_some_and(|g| g.frame + FRAMES <= now) {
                    // retire samples the frame while holding gone. A room check preserves this order.
                    let n = gone.partition_point(|g| g.frame + FRAMES <= now);
                    let mut waiting = 0;
                    done.reserve(n);
                    for g in gone.drain(..n) {
                        bytes += g.bytes;
                        if !g.held {
                            waiting += g.bytes;
                        }
                        done.push(g);
                    }
                    self.waiting.fetch_sub(waiting, Relaxed);
                    retired.fetch_sub(bytes, Relaxed);
                }
            } else {
                while gone.front().is_some_and(|g| g.frame + FRAMES <= now) {
                    done.extend(gone.pop_front());
                }
                self.waiting.fetch_sub(done.iter().filter(|g| !g.held).map(|g| g.bytes).sum(), Relaxed);
                bytes = done.iter().map(|g| g.bytes).sum();
            }
        }
        self.tell_of_many(bytes);
        // Only ordinary frame retirement is deferred. make_room frees immediately.
        self.release_gone(done, true);
        if card::short() || now.is_multiple_of(30) {
            // Respect `card::is_done_with` (1.5 s under `short`, 5 s healthy) and offload empty heap COM drops.
            let mut gone = self.pool.take_tidy(false);
            let min_age = if card::short() { Duration::from_millis(1500) } else { Duration::from_secs(5) };
            let (rtds_gone, _) = self.alias.take_trimmed_empties(min_age, 1);
            gone.extend(rtds_gone);
            let recycle_evicted = self.recycle_sink.recycle.sweep(now, card::physical_overflow_bytes());
            if let Some(drops) = &self.drops {
                drops.release_heaps(gone);
                drops.release_plain(recycle_evicted);
            } else {
                drop(gone);
                drop(recycle_evicted);
            }
        }
        // Wave D3.2 (`P1` AliasManager V2): 1) immediately promote any aliased texture that tripped the
        // submission-order safety net; 2) advance bounded V2 observation window and repack proven disjoint
        // transient RT/DS targets (including SRV-read targets with verified full-surface clears) into Alias Heaps.
        if self.alias.is_v2_mode() {
            if self.alias.is_full() {
                let fallbacks = self.alias.take_pending_fallbacks();
                if !fallbacks.is_empty() {
                    self.promote_alias_fallbacks(&fallbacks);
                }
            }
            if let Some((placements, slab_sizes)) = self.alias.end_frame_v2(now, super::frames::world_drawn()) {
                self.apply_alias_repack(&placements, &slab_sizes);
            }
        }
        let phys_overflow = card::physical_overflow_bytes();
        if cold_rtds_demote_on()
            && card::residency_priority_on()
            && now.is_multiple_of(COLD_RTDS_SWEEP_PERIOD)
            && cold_rtds_pressure_due(card::over_budget_bytes(), phys_overflow, cold_rtds_backoff_on())
        {
            let min_idle = cold_rtds_idle_frames(phys_overflow);
            self.demote_cold_rtds(now, min_idle);
            self.alias.demote_cold_slabs(now, min_idle);
        }
    }

    /// Reverts any aliased RT/DS object that experienced an unexpected pre-clear read back to dedicated committed storage
    /// without stalling on `Submission::still()` (`Views::rebind_texture` refreshes persistent SRVs while `retire()` keeps
    /// the old resource alive across `FRAMES = 6` in-flight frames).
    fn promote_alias_fallbacks(&self, fallbacks: &[(usize, u32)]) {
        for &(object, expected_id) in fallbacks {
            let Some(old) = self.get_raw(object).filter(|t| t.id == expected_id && t.is_aliased()) else { continue };
            let Ok(mut replacement) = self.make_placed_mode(old.title, None, true) else { continue };
            replacement.laid = old.laid;
            replacement.twin_object.store(object, Release);
            let replacement = Arc::new(replacement);
            let old_removed = {
                let mut live = self.live.write().unwrap_or_else(|e| e.into_inner());
                if live.by_object.get(&object).is_none_or(|cur| cur.id != expected_id) {
                    continue;
                }
                match live.publish(object, &replacement, self.opt2) {
                    Published::New { replaced } => replaced,
                    Published::Already(_) => None,
                }
            };
            if let Some(rebind) = self.rebind.get() {
                rebind(expected_id, object);
            }
            if let Some(tell) = self.born.get() {
                tell(object);
            }
            if let Some(prev) = old_removed {
                self.retire(prev);
            }
        }
    }

    /// Migrates proven disjoint single-mip transient RT/DS targets into overlapping physical Alias Heaps with
    /// zero `Submission::still()` frame stalls and guaranteed zero-leak cleanup via `prune_empty_slabs`.
    fn apply_alias_repack(&self, placements: &[PlannedPlacement], slab_sizes: &[u64]) {
        // Snapshot still-live targets matching the exact proven `tex_id` and strict V2 eligibility criteria.
        let mut live_targets: Vec<(PlannedPlacement, Arc<Tex>)> = Vec::with_capacity(placements.len());
        {
            let live = self.live.read().unwrap_or_else(|e| e.into_inner());
            for &p in placements {
                if let Some(t) = live.by_object.get(&p.object)
                    && t.id == p.tex_id
                    && !t.is_aliased()
                    && t.in_place.is_none()
                    && !t.has_twins()
                    && !t.can_twin
                    && t.title.samples == 1
                    && t.title.mips == 1
                    && t.title.depth <= 1
                    && t.title.width <= ALIAS_V2_MAX_WIDTH
                    && t.title.height <= ALIAS_V2_MAX_HEIGHT
                    && t.flags & (TARGET | DEPTH) != 0
                {
                    live_targets.push((p, t.clone()));
                }
            }
        }
        if live_targets.len() < 2 {
            return;
        }
        let Ok(slabs) = self.alias.allocate_alias_slabs(slab_sizes) else { return };
        let slab_ids: Vec<u32> = slabs.iter().map(|s| s.0).collect();
        let mut swapped = 0usize;
        let mut logical_sum = 0u64;
        for (p, old) in live_targets {
            let Some(&(slab_id, ref heap, _)) = slabs.get(p.slab_idx) else { continue };
            let Ok(mut new_tex) = self.make_placed_mode(old.title, Some((slab_id, heap, p.offset, p.bytes)), false) else {
                continue;
            };
            new_tex.laid = old.laid;
            new_tex.twin_object.store(p.object, Release);
            let new_id = new_tex.id;
            let new_tex = Arc::new(new_tex);
            let replaced = {
                let mut live = self.live.write().unwrap_or_else(|e| e.into_inner());
                if live.by_object.get(&p.object).is_none_or(|cur| cur.id != old.id) {
                    continue;
                }
                match live.publish(p.object, &new_tex, self.opt2) {
                    Published::New { replaced } => replaced,
                    Published::Already(_) => None,
                }
            };
            if let Some(prev) = replaced {
                self.alias.mark_aliased(old.id, new_id, AliasSlot { slab_id, offset: p.offset, bytes: p.bytes }, p.object, p.bytes);
                if let Some(rebind) = self.rebind.get() {
                    rebind(old.id, p.object);
                }
                if let Some(tell) = self.born.get() {
                    tell(p.object);
                }
                logical_sum += p.bytes;
                swapped += 1;
                // Retire safely across `FRAMES = 6` in-flight GPU frames so active lists finish cleanly on `prev`,
                // then drop `prev` and free its dedicated commitment back to WDDM with zero frame stall!
                self.retire(prev);
            }
        }
        let phys_sum: u64 = slabs.iter().map(|s| s.2).sum();
        drop(slabs);
        // Unconditionally prune any alias slab with `active_count == 0` so a partial/aborted repack can NEVER leak VRAM!
        self.alias.prune_empty_slabs(&slab_ids);
        if swapped > 0 {
            tracing::info!(
                swapped,
                slabs = slab_sizes.len(),
                logical_mib = logical_sum >> 20,
                physical_mib = phys_sum >> 20,
                saved_mib = logical_sum.saturating_sub(phys_sum) >> 20,
                "PC renderer: alias_heap repacked transient RT/DS targets"
            );
        }
    }

    /// The log hears of a frame in which the game made its pictures anew (after some of its settings changed): both the old and the new ones take
    /// memory of the card for a while.
    fn tell_of_many(&self, freed: u64) {
        let c = &self.counts;
        let [made, given_up] = [&c.bytes, &c.given_up].map(|n| n.load(Relaxed));
        let [made, given_up] = [made - c.before[0].swap(made, Relaxed), given_up - c.before[1].swap(given_up, Relaxed)].map(|n| n >> 20);
        let freed = freed >> 20;
        if made.max(given_up).max(freed) >= MANY {
            let memory = super::card::memory().map(super::card::memory_line).unwrap_or_default();
            tracing::info!("PC renderer: pictures anew in frame {}: {made} MiB made, {given_up} given up, {freed} freed; {memory}", self.frame.load(Relaxed));
        }
    }

    /// Every texture there is, for the debug view.
    pub(crate) fn all(&self) -> Vec<(usize, Arc<Tex>)> {
        self.live.read().unwrap_or_else(|e| e.into_inner()).by_object.iter().map(|(&o, t)| (o, t.clone())).collect()
    }

    /// The one with this number.
    pub(super) fn numbered(&self, id: u32) -> Option<Arc<Tex>> {
        let live = self.live.read().unwrap_or_else(|e| e.into_inner());
        match &live.index {
            Some(index) => live.by_object.get(index.objects.get(&id)?).cloned(),
            None => live.by_object.values().find(|t| t.id == id).cloned(),
        }
    }

    /// The bytes of those that are there (counting aliased RT/DS slabs strictly once by physical footprint).
    pub(super) fn bytes_there(&self) -> u64 {
        let live = self.live.read().unwrap_or_else(|e| e.into_inner());
        let alias_st = self.alias.alias_stats();
        let non_aliased: u64 = live
            .by_object
            .values()
            .filter(|t| !t.is_aliased())
            .map(|t| t.total_bytes())
            .sum();
        non_aliased + alias_st.alias_physical_bytes
    }

    pub(crate) fn line(&self) -> String {
        let c = &self.counts;
        let now = [self.frame.load(Relaxed), c.rows.load(Relaxed), c.row_bytes.load(Relaxed), c.rows_left.load(Relaxed), c.left_bytes.load(Relaxed)];
        let before = std::mem::replace(&mut *c.said.lock().unwrap_or_else(|e| e.into_inner()), now);
        let since: [f64; 5] = std::array::from_fn(|i| now[i].saturating_sub(before[i]) as f64);
        let a_frame = |i: usize| since[i] / since[0].max(1.0);
        const MIB: f64 = (1 << 20) as f64;
        let (there, bytes, rt_ds_n, rt_ds_bytes, cold_n, cold_bytes, other_comm_n, other_comm_bytes) =
            self.live.read().unwrap_or_else(|e| e.into_inner()).by_object.values().fold(
                (0u64, 0u64, 0u64, 0u64, 0u64, 0u64, 0u64, 0u64),
                |(n, all, rn, rb, cn, cb, on, ob), t| {
                    let tb = t.total_bytes();
                    if t._placed.is_some() || t._rtds_lease.is_some() {
                        (n + 1, all + if t.is_aliased() { 0 } else { tb }, rn, rb, cn, cb, on, ob)
                    } else if t.flags & (TARGET | DEPTH) != 0 {
                        let cold = t.residency_low.load(Relaxed);
                        (n + 1, all + tb, rn + 1, rb + tb, cn + u64::from(cold), cb + if cold { tb } else { 0 }, on, ob)
                    } else {
                        (n + 1, all + tb, rn, rb, cn, cb, on + 1, ob + tb)
                    }
                },
            );
        let (placed_alive, pool_heaps, pool_bytes, pool_free) = self.pool.stats();
        let a_st = self.alias.alias_stats();
        let (rec_n, rec_bytes) = self.recycle_sink.recycle.stats();
        let physical_bytes = bytes + a_st.alias_physical_bytes + rec_bytes;
        format!(
            "textures: {there} there with {} MiB (placed {placed_alive} in {pool_heaps} heaps: {} MiB, {} free; rtds_pool: {} heaps {} MiB, {} free ({} cold {} MiB, {} dem / {} prom); rtds_recycle: {} hits, {} parked ({rec_n} live {} MiB); alias_heaps: {} tex in {} slabs {} -> {} MiB, saved {} MiB, {} barriers, {} fallbacks (v2_obs f={}/240 trk={} ban={} srv={} clean={}={}MiB disq=pcr:{}/pcw:{}({}MiB)/q:{}/ext:{} bindless={}); committed: {rt_ds_n} RT/DS {} MiB ({cold_n} cold {} MiB, {} demoted / {} promoted), {other_comm_n} non-RT/DS {} MiB); {} made ({} at a used address, {} released, {} failed, {} depth ones with another for shaders to write, {} in place of a file's), {} MiB asked for in all; {} the title's processor \
             may read, for which {} copies carried {} MiB ({} put off by a frame, {} with {} MiB left out as nobody has the address; in each of the last {} frames {:.1} with {:.2} MiB, and {:.1} \
             with {:.2} MiB left out); {} MiB retired, {} allocation queries reused",
            physical_bytes >> 20,
            pool_bytes >> 20,
            pool_free >> 20,
            a_st.pool_heaps,
            a_st.pool_committed_bytes >> 20,
            a_st.pool_slack_bytes >> 20,
            a_st.pool_cold_slabs,
            a_st.pool_cold_bytes >> 20,
            a_st.pool_demoted,
            a_st.pool_promoted,
            c.recycled_rtds.load(Relaxed),
            self.recycle_sink.parked_rtds.load(Relaxed),
            rec_bytes >> 20,
            a_st.alias_textures,
            a_st.alias_heaps,
            a_st.alias_logical_bytes >> 20,
            a_st.alias_physical_bytes >> 20,
            a_st.alias_saved_bytes >> 20,
            a_st.alias_barriers,
            a_st.fallback_promotions,
            a_st.obs_frames_done,
            a_st.obs_tracked,
            a_st.obs_banned,
            a_st.obs_srv_exposed,
            a_st.obs_clean_ready,
            a_st.obs_clean_bytes >> 20,
            a_st.disq_preclear_read,
            a_st.disq_preclear_write,
            a_st.disq_preclear_write_bytes >> 20,
            a_st.disq_queue,
            a_st.disq_external,
            a_st.bindless_lists,
            rt_ds_bytes >> 20,
            cold_bytes >> 20,
            c.demoted_rtds.load(Relaxed),
            c.promoted_rtds.load(Relaxed),
            other_comm_bytes >> 20,
            c.made.load(Relaxed),
            c.again.load(Relaxed),
            c.released.load(Relaxed),
            c.failed.load(Relaxed),
            c.twins.load(Relaxed),
            c.taken_over.load(Relaxed),
            c.bytes.load(Relaxed) >> 20,
            c.in_place.load(Relaxed),
            c.rows.load(Relaxed),
            c.row_bytes.load(Relaxed) >> 20,
            c.rows_later.load(Relaxed),
            now[3],
            now[4] >> 20,
            since[0],
            a_frame(1),
            a_frame(2) / MIB,
            a_frame(3),
            a_frame(4) / MIB,
            self.given_up() >> 20,
            self.cards.sizes.hits.load(Relaxed)
        )
    }
}

/// A view description from its words.
pub(crate) fn as_desc<T, const N: usize>(words: &[u32; N]) -> T {
    assert!(size_of::<T>() <= size_of::<[u32; N]>());
    // SAFETY: the D3D12 view descriptions are plain words in this order (`decode`'s test holds the layout to it).
    unsafe { words.as_ptr().cast::<T>().read_unaligned() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::testgpu::Gpu;

    thread_local! {
        /// What another thread does while a texture is made and not known yet ([`Textures::of`]).
        pub(super) static MEANWHILE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    }

    fn words(dimension: u32, width: u32, height: u32, depth: u32, mips: u32, format: u32, samples: u32, flags: u32) -> [u32; 14] {
        [dimension, 0, 0, 0, width, 0, height, depth | mips << 16, format, samples, 0, 0, flags, 0]
    }

    #[test]
    fn a_description_reads_as_the_api_lays_it_out() {
        let d = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE3D,
            Alignment: 65536,
            Width: 64,
            Height: 32,
            DepthOrArraySize: 16,
            MipLevels: 3,
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        };
        // SAFETY: 56 bytes of plain data.
        let w: [u32; 14] = unsafe { std::mem::transmute(d) };
        let s = Shape::of(&w);
        assert_eq!((s.dimension, s.width, s.height, s.depth, s.mips, s.format, s.samples, s.flags), (4, 64, 32, 16, 3, 10, 1, 4));
        assert!(s.volume() && s.slices() == 1 && s.drawn());
    }

    /// While one thread makes a texture others find theirs, and the same one if they want it: the first in stays.
    #[test]
    fn nobody_waits_while_a_texture_is_made() {
        let Some(gpu) = Gpu::get() else { return };
        let all = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let born = Arc::new(Mutex::new(Vec::new()));
        let told = born.clone();
        all.on_birth(Box::new(move |object| told.lock().unwrap().push(object)));
        let shape = words(3, 64, 64, 1, 1, 10, 1, TARGET);
        let other = all.of(0x1000, &shape).unwrap();
        // (A lock held here would stop this thread for good.)
        let (find, seen) = (all.clone(), Arc::new(Mutex::new(None)));
        let first = seen.clone();
        MEANWHILE.set(Some(Box::new(move || {
            assert_eq!(find.get(0x1000).map(|t| t.id), Some(other.id));
            assert!(find.get(0x2000).is_none());
            *first.lock().unwrap() = find.of(0x2000, &shape);
        })));
        let mine = all.of(0x2000, &shape).unwrap();
        let first = seen.lock().unwrap().take().expect("made meanwhile");
        assert!(Arc::ptr_eq(&mine, &first) && Arc::ptr_eq(&mine, &all.get(0x2000).unwrap()));
        assert_eq!(*born.lock().unwrap(), [0x1000, 0x2000]);
        let c = &all.counts;
        assert_eq!([&c.made, &c.again, &c.released].map(|n| n.load(Relaxed)), [2, 0, 0]);
        // One of another shape is put in its place, and the one before goes with the frames.
        let next = all.of(0x2000, &words(3, 128, 64, 1, 1, 10, 1, TARGET)).unwrap();
        assert!(next.id != first.id && all.given_up() == first.bytes);
        assert_eq!([&c.made, &c.again].map(|n| n.load(Relaxed)), [3, 1]);
        let said = gpu.complaints();
        assert!(said.is_empty(), "{}", said.join(" | "));
    }

    /// Every kind of texture the game draws into, made on the card, with views of every kind made of it: the debug layer has no word
    /// against any (`TEQUILA_D3D_DEBUG=1`), and formats turn out as the views need them.
    #[test]
    fn textures_and_their_views_are_what_the_card_takes() {
        let Some(gpu) = Gpu::get() else { return };
        let all = Textures::new(&gpu.device).expect("textures");
        // SAFETY: heaps of our own; views of live textures.
        unsafe {
            let heap = |ty| -> D3D12_CPU_DESCRIPTOR_HANDLE {
                let h: ID3D12DescriptorHeap =
                    gpu.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: ty, NumDescriptors: 1, ..Default::default() }).expect("heap");
                let at = h.GetCPUDescriptorHandleForHeapStart();
                std::mem::forget(h);
                at
            };
            let (views, targets, depths) = (heap(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV), heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV), heap(D3D12_DESCRIPTOR_HEAP_TYPE_DSV));
            let cases = [
                (words(3, 256, 256, 1, 1, 10, 1, TARGET | UNORDERED), "a half-float target shaders write"),
                (words(3, 256, 256, 1, 9, 29, 1, TARGET | UNORDERED), "an sRGB target shaders write"),
                (words(3, 256, 256, 1, 1, 91, 1, TARGET), "a BGRA sRGB target"),
                (words(3, 256, 256, 4, 1, 40, 1, DEPTH), "a depth array"),
                (words(3, 256, 256, 1, 1, 20, 1, DEPTH | UNORDERED), "depth with a stencil plane the title says shaders write"),
                (words(3, 256, 256, 1, 1, 55, 1, DEPTH), "16-bit depth"),
                (words(3, 128, 128, 6, 1, 53, 1, DEPTH | UNORDERED), "16-bit depth shaders write"),
                (words(3, 128, 128, 1, 1, 40, 1, DEPTH | UNORDERED), "32-bit depth shaders write"),
                (words(3, 256, 128, 1, 1, 118, 1, DEPTH | UNORDERED), "16-bit depth with stencil shaders write"),
                (words(3, 256, 256, 1, 1, 42, 1, UNORDERED), "whole numbers read as shared exponents"),
                (words(3, 256, 256, 1, 1, 67, 1, TARGET), "shared exponents rendered to"),
                (words(4, 64, 64, 64, 4, 10, 1, UNORDERED), "a volume"),
                (words(3, 256, 256, 6, 3, 26, 1, TARGET | UNORDERED), "a cube"),
                (words(3, 256, 256, 1, 1, 27, 1, TARGET | UNORDERED), "a typeless one"),
                (words(2, 256, 1, 1, 1, 41, 1, UNORDERED), "one dimension"),
                (words(3, 256, 256, 1, 1, 61, 1, TARGET | UNORDERED), "one channel of eight bits"),
                (words(3, 256, 256, 1, 1, 24, 1, TARGET | UNORDERED), "ten bits a channel"),
                (words(3, 256, 256, 1, 1, 10, 4, TARGET), "four samples"),
            ];
            for (n, (w, name)) in cases.iter().enumerate() {
                let t = all.of(0x1000 + n, w).unwrap_or_else(|| panic!("{name}: not made: {:?} {:?}", all.failed.lock().unwrap(), gpu.complaints()));
                assert!(Arc::ptr_eq(&t, &all.of(0x1000 + n, w).unwrap()), "{name}: made twice");
                if t.title.format == 29 && t.flags & UNORDERED != 0 {
                    let fallback = (!typeless(t.format)).then_some(28);
                    assert_eq!(t.view_format_with(0, false, 0, false), fallback);
                    assert_eq!(t.view_format_with(0, false, 0, true), Some(29));
                    assert_eq!(t.view_format_with(28, false, 0, true), Some(28));
                    assert_eq!(t.view_format_with(0, true, 0, true), fallback);
                }
                // A view of everything needs a format where the texture has none itself.
                let typed = |w: &mut Option<[u32; 10]>, unordered: bool| {
                    if typeless(t.format) && !t.depth() {
                        let mut all = t.whole(unordered);
                        all[0] = 28;
                        *w = Some(all);
                    }
                };
                let mut asked = None;
                typed(&mut asked, false);
                let (d, _) = t.view(asked.as_ref(), false).unwrap_or_else(|| panic!("{name}: no shader view"));
                gpu.device.CreateShaderResourceView(&t.resource, Some(&as_desc::<D3D12_SHADER_RESOURCE_VIEW_DESC, 10>(&d)), views);
                for cast in t.casts.iter().copied() {
                    let mut asked = t.whole(false);
                    asked[0] = cast;
                    let (d, _) = t.view(Some(&asked), false).unwrap_or_else(|| panic!("{name}: no view as {cast}"));
                    gpu.device.CreateShaderResourceView(&t.resource, Some(&as_desc::<D3D12_SHADER_RESOURCE_VIEW_DESC, 10>(&d)), views);
                }
                if t.written() {
                    let mut asked = None;
                    typed(&mut asked, true);
                    let (d, _) = t.view(asked.as_ref(), true).unwrap_or_else(|| panic!("{name}: no unordered view"));
                    gpu.device.CreateUnorderedAccessView(t.viewed(true, 0), None, Some(&as_desc::<D3D12_UNORDERED_ACCESS_VIEW_DESC, 10>(&d)), views);
                } else {
                    assert!(t.view(None, true).is_none(), "{name}");
                }
                if t.flags & TARGET != 0 {
                    let mut asked = None;
                    if t.format == 27 {
                        asked = Some([28, 4, 0, 0, 0, 0]);
                    }
                    let (d, _) = t.target_view(asked.as_ref(), false).unwrap_or_else(|| panic!("{name}: no target view"));
                    gpu.device.CreateRenderTargetView(&t.resource, Some(&as_desc::<D3D12_RENDER_TARGET_VIEW_DESC, 6>(&d)), targets);
                }
                if t.flags & DEPTH != 0 {
                    let (d, _) = t.target_view(None, true).unwrap_or_else(|| panic!("{name}: no depth view"));
                    gpu.device.CreateDepthStencilView(&t.resource, Some(&as_desc::<D3D12_DEPTH_STENCIL_VIEW_DESC, 6>(&d)), depths);
                }
                let said = gpu.complaints();
                assert!(said.is_empty(), "{name}: {:?} casts {:?}: {}", t.format, t.casts, said.join(" | "));
            }
            // The stencil plane, named by its format alone.
            let t = all.of(0x1004, &cases[4].0).unwrap();
            let mut stencil = t.whole(false);
            stencil[0] = 22;
            let (d, part) = t.view(Some(&stencil), false).expect("the stencil plane");
            assert_eq!((d[0], d[6], part.plane, t.planes), (22, 1, 1, 2));
            gpu.device.CreateShaderResourceView(&t.resource, Some(&as_desc::<D3D12_SHADER_RESOURCE_VIEW_DESC, 10>(&d)), views);
            // The engine's 16-bit depth with stencil: compute programs write its halves as 16-bit numbers and as bytes, others read the
            // stencil as bytes, in red.
            let (n, _) = cases.iter().enumerate().find(|(_, c)| c.0[8] == 118).expect("a case");
            let t = all.of(0x1000 + n, &cases[n].0).unwrap();
            for (asked, plane, is, dimension) in [
                (56, 0, 41, 4), (62, 1, 62, 4), (62, 0, 62, 4), (62, 1, 62, 5),
                // Depth and stencil named by format alone, including the console's 16-bit pair.
                (119, 0, 41, 4), (120, 0, 62, 4), (22, 0, 62, 5), (120, 1, 62, 5),
            ] {
                let asked = if dimension == 4 { [asked, 4, 0, plane, 0, 0, 0, 0, 0, 0] } else { [asked, 5, 0, 0, 1, plane, 0, 0, 0, 0] };
                let (d, part) = t.view(Some(&asked), true).expect("a half shaders write");
                assert_eq!((d[0], part.plane, d[if dimension == 4 { 3 } else { 5 }]), (is, u32::from(is == 62), 0), "{asked:?}");
                let of = t.viewed(true, part.plane);
                gpu.device.CreateUnorderedAccessView(of, None, Some(&as_desc::<D3D12_UNORDERED_ACCESS_VIEW_DESC, 10>(&d)), views);
            }
            let mut asked = t.whole(false);
            (asked[0], asked[6]) = (62, 1);
            let (d, part) = t.view(Some(&asked), false).expect("the stencil as bytes");
            assert_eq!((d[0], d[2] & 0xfff, d[6], part.plane), (22, 0o5441, 1, 1));
            gpu.device.CreateShaderResourceView(&t.resource, Some(&as_desc::<D3D12_SHADER_RESOURCE_VIEW_DESC, 10>(&d)), views);
            let said = gpu.complaints();
            assert!(said.is_empty(), "{}", said.join(" | "));
            gpu.device.GetDeviceRemovedReason().expect("every view was one the card takes");
        }
        // An address used again with another shape is another texture; a released one goes.
        let first = all.of(0x1000, &cases_first()).unwrap();
        let other = all.of(0x1000, &words(3, 128, 128, 1, 1, 10, 1, TARGET)).unwrap();
        assert_ne!(first.id, other.id);
        // (Word of the first one that comes late does not take the second away.)
        all.released(0x1000, first.id);
        assert_eq!(all.get(0x1000).map(|t| t.id), Some(other.id));
        all.released(0x1000, other.id);
        assert!(all.get(0x1000).is_none());
        assert_eq!((all.counts.again.load(Relaxed), all.counts.released.load(Relaxed), all.counts.failed.load(Relaxed)), (1, 1, 0));
        println!("{}", all.line());
    }

    fn cases_first() -> [u32; 14] {
        words(3, 256, 256, 1, 1, 10, 1, TARGET | UNORDERED)
    }

    #[test]
    fn lazy_depth_twins_and_placed_pool_pass_debug_validation() {
        let Some(gpu) = Gpu::get() else { return };
        let all = Textures::new(&gpu.device).expect("textures");

        // 1. A1: DEPTH | UNORDERED textures start with ZERO twin allocation until actually UAV-written.
        let d32_uav = words(3, 512, 512, 1, 1, 40, 1, DEPTH | UNORDERED);
        let d32s8_uav = words(3, 512, 512, 1, 1, 20, 1, DEPTH | UNORDERED);
        let t1 = all.of(0x9001, &d32_uav).expect("d32");
        let t2 = all.of(0x9002, &d32s8_uav).expect("d32s8");
        assert!(t1.can_twin && !t1.has_twins() && t1.twin_raw(0) == 0);
        assert!(t2.can_twin && !t2.has_twins() && t2.twin_raw(0) == 0 && t2.twin_raw(1) == 0);
        assert_eq!(all.counts.twins.load(Relaxed), 0);
        assert_eq!(t1.total_bytes(), t1.bytes);

        // Materializing twins on t2 allocates both planes lazily and fires on_twin callback.
        let twin_notified = Arc::new(Mutex::new(Vec::new()));
        let tn = twin_notified.clone();
        all.on_twin(Box::new(move |obj| tn.lock().unwrap().push(obj)));
        assert!(t2.ensure_twins().is_some());
        assert!(t2.has_twins() && t2.twin_raw(0) != 0 && t2.twin_raw(1) != 0);
        assert!(!t1.has_twins(), "untouched depth texture must remain twin-free");
        assert_eq!(all.counts.twins.load(Relaxed), 1);
        assert!(t2.total_bytes() > t2.bytes);
        assert_eq!(*twin_notified.lock().unwrap(), vec![0x9002]);

        // 2. A2.1 + D2.4.2: Placed TexPool packs tiny (4 KiB bucket 0) and small/medium (64 KiB buckets 1..2)
        // non-RT/DS textures tightly when `pool_on()` and stays strictly committed when `LARP_TEX_POOL=0`.
        let uav_shape = words(3, 256, 256, 1, 1, 28, 1, UNORDERED);
        let tiny_shape = words(3, 32, 32, 1, 1, 28, 1, UNORDERED);
        let mut uavs = Vec::new();
        for i in 0..12 {
            let t = all.of(0xA000 + i, &uav_shape).expect("placed uav");
            assert_eq!(t._placed.is_some(), pool_on(), "256x256 RGBA8 non-RT/DS UAV placed parity");
            uavs.push(t);
        }
        let tiny = all.of(0xA100, &tiny_shape).expect("tiny 4k uav");
        assert_eq!(tiny._placed.is_some(), pool_on(), "32x32 RGBA8 non-RT/DS UAV 4 KiB placed parity");
        if pool_on() {
            assert_eq!(tiny._placed.as_ref().unwrap().bucket, 0, "32x32 RGBA8 UAV should pack into 4 KiB bucket 0");
            assert!(tiny.bytes <= 8192, "expected 4 KiB small-resource packing, got {} bytes", tiny.bytes);
        }
        let (placed_alive, pool_heaps, _, _) = all.pool.stats();
        if pool_on() {
            assert!(placed_alive >= 15 && pool_heaps >= 2, "expected 12 UAVs + 1 tiny 4 KiB UAV + 2 twins in pool, got alive={placed_alive} heaps={pool_heaps}");
        } else {
            assert_eq!((placed_alive, pool_heaps), (0, 0), "LARP_TEX_POOL=0 must not allocate placed pool heaps");
        }
        drop(tiny);
        all.let_go(0xA100, 0);
        drop(uavs);
        for i in 0..12 {
            all.let_go(0xA000 + i, 0);
        }
        all.let_go(0x9001, 0);
        all.let_go(0x9002, 0);
        drop(t1);
        drop(t2);
        for _ in 0..FRAMES + 1 {
            all.frame();
        }
        if let Some(drops) = &all.drops {
            drops.drain();
        }
        all.pool.tidy(true);
        let (after_alive, after_heaps, _, _) = all.pool.stats();
        assert_eq!((after_alive, after_heaps), (0, 0), "emptied placed heaps should return to Windows");

        // 3. RT/DS/MSAA textures remain standalone committed (zero compression metadata hazards) and receive
        // `HIGH` residency priority (`stays_resource`) cleanly under D3D12-Debug.
        let big_msaa = words(3, 256, 256, 1, 1, 10, 4, TARGET);
        let big = all.of(0xB001, &big_msaa).expect("msaa");
        assert!(big._placed.is_none(), "MSAA texture must remain standalone committed");
        let line = all.line();
        assert!(line.contains("committed: 1 RT/DS"), "expected committed RT/DS breakdown in line: {line}");
        drop(big);
        all.let_go(0xB001, 0);

        // 4. Wave D2.5.3: 2-stage `make_room()` reclaims frame-expired `gone` non-blockingly at WAITING_SOFT (32 MiB)
        // without calling the blocking `room` callback, and exercises `card::low_priority()` on a default heap cleanly.
        let room_calls = Arc::new(AtomicUsize::new(0));
        let rc = room_calls.clone();
        all.on_want_of_room(Box::new(move |_| {
            rc.fetch_add(1, Relaxed);
            Ok(())
        }));
        let big_rt = words(3, 2048, 2048, 1, 1, 10, 1, TARGET); // 32 MiB RGBA16F RT
        let rt = all.of(0xB002, &big_rt).expect("32 MiB rt");
        assert!(rt.bytes >= WAITING_SOFT);
        drop(rt);
        all.let_go(0xB002, 0);
        // Advance `frame` counter past `FRAMES` without calling `Textures::frame()` so `gone` is frame-expired.
        all.frame.fetch_add(FRAMES, Relaxed);
        assert!(all.waiting.load(Relaxed) >= WAITING_SOFT);
        all.make_room();
        assert_eq!(all.waiting.load(Relaxed), 0, "expired 32 MiB gone texture must be reclaimed non-blockingly");
        assert_eq!(room_calls.load(Relaxed), 0, "non-blocking soft reclaim must NOT invoke blocking Submission::still()");

        let heap_desc = D3D12_HEAP_DESC {
            SizeInBytes: 4 << 20,
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Alignment: D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT as u64,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES | D3D12_HEAP_FLAG_CREATE_NOT_ZEROED,
        };
        let mut test_heap: Option<ID3D12Heap> = None;
        unsafe { gpu.device.CreateHeap(&heap_desc, &mut test_heap) }.expect("low-priority test heap");
        card::low_priority(&gpu.device, test_heap.as_ref().expect("heap"));
        drop(test_heap);

        // 5. Wave D2.6.3: Cold RT/DS residency demotion (`HIGH -> MINIMUM -> HIGH`) + split TexPool UAV (0..3) vs SRV (3..6) buckets.
        let srv_shape = words(3, 64, 64, 1, 1, 28, 1, 0); // read-only SRV (flags=0) -> NORMAL bucket 3..6
        let srv = all.of(0xC001, &srv_shape).expect("srv");
        if pool_on() {
            let b = srv._placed.as_ref().expect("placed srv").bucket;
            assert!(b >= 3, "read-only SRV must use NORMAL TexPool bucket 3..6, got {b}");
        }
        // 2x MSAA standalone committed RTs (single-sample RTs pack into Wave D2.9 Phase 5A `RtdsPool`).
        let cold_rt_shape = words(3, 1024, 1024, 1, 1, 28, 2, TARGET); // 8 MiB MSAA RT -> committed, eligible for cold demotion
        let hot_rt_shape = words(3, 1024, 1024, 1, 1, 28, 2, TARGET);
        let cold_rt = all.of(0xC002, &cold_rt_shape).expect("cold rt");
        let hot_rt = all.of(0xC003, &hot_rt_shape).expect("hot rt");
        assert!(cold_rt.bytes >= COLD_RTDS_MIN_BYTES && !cold_rt.residency_low.load(Relaxed));
        let first_idle = cold_rtds_tier_idle(COLD_RTDS_FRAMES, cold_rt.bytes, false, false, 0, cold_rtds_backoff_on()).unwrap();
        all.frame.fetch_add(first_idle + 10, Relaxed);
        let now_after = all.current_frame();
        // Touch `hot_rt` via `get()` so only `cold_rt` is stale.
        assert!(all.get(0xC003).is_some());
        let demoted = all.demote_cold_rtds(now_after, COLD_RTDS_FRAMES);
        assert_eq!(demoted, 1, "only stale >= 1 MiB RT/DS must demote to MINIMUM");
        assert!(cold_rt.residency_low.load(Acquire), "cold_rt must be marked residency_low=true");
        assert!(!hot_rt.residency_low.load(Acquire), "freshly touched hot_rt must stay HIGH");
        let line_cold = all.line();
        assert!(line_cold.contains("1 cold ") && line_cold.contains("1 demoted / 0 promoted"), "unexpected cold line: {line_cold}");
        // Reusing `cold_rt` via `get()` promotes it atomically back to HIGH.
        assert!(all.get(0xC002).is_some());
        assert!(!cold_rt.residency_low.load(Acquire), "reused cold_rt must atomically promote back to HIGH");
        assert_eq!(all.counts.promoted_rtds.load(Relaxed), 1);
        assert_eq!(cold_rt.repromote_count.load(Relaxed), 1);
        // Wave D2.7.0 hysteresis + Wave D3.2/D3.4 Pillar 4 (`3×` exponential backoff on 1st repromote):
        // when `LARP_COLD_RTDS_BACKOFF` is enabled, a 2nd demote requires `3 * first_idle` (2,700f for medium under phys);
        // after 2 repromotes (`COLD_RTDS_MAX_REPROMOTES`), the periodically-touched RT becomes permanently exempt.
        let second_idle = cold_rtds_tier_idle(COLD_RTDS_FRAMES, cold_rt.bytes, false, false, 1, cold_rtds_backoff_on()).unwrap();
        if cold_rtds_backoff_on() {
            all.frame.fetch_add(first_idle + 10, Relaxed);
            let now_mid = all.current_frame();
            assert!(all.get(0xC003).is_some());
            assert_eq!(all.demote_cold_rtds(now_mid, COLD_RTDS_FRAMES), 0, "D3.4 3x backoff must prevent premature 2nd demote");
            all.frame.fetch_add(second_idle - first_idle, Relaxed);
        } else {
            all.frame.fetch_add(first_idle + 10, Relaxed);
        }
        let now2 = all.current_frame();
        assert!(all.get(0xC003).is_some());
        assert_eq!(all.demote_cold_rtds(now2, COLD_RTDS_FRAMES), 1);
        assert!(all.get(0xC002).is_some());
        assert_eq!(cold_rt.repromote_count.load(Relaxed), COLD_RTDS_MAX_REPROMOTES);
        all.frame.fetch_add(second_idle + 10, Relaxed);
        let now3 = all.current_frame();
        assert!(all.get(0xC003).is_some());
        assert_eq!(all.demote_cold_rtds(now3, COLD_RTDS_FRAMES), 0, "periodic RT must stay exempt after 2 re-promotions");
        assert!(!cold_rt.residency_low.load(Acquire));
        drop((srv, cold_rt, hot_rt));
        all.let_go(0xC001, 0);
        all.let_go(0xC002, 0);
        all.let_go(0xC003, 0);

        let said = gpu.complaints();
        assert!(said.is_empty(), "D3D12-Debug complaints: {}", said.join(" | "));
    }

    #[test]
    fn cached_casts_preserve_the_entire_list_and_uav_exceptions() {
        for format in 0..=130 {
            for unordered in [false, true] {
                assert_eq!(cast_formats(format, unordered, true), cast_formats(format, unordered, false));
            }
        }
        assert!(!cast_formats(42, false, true).0.contains(&67));
        assert!(cast_formats(42, true, true).0.contains(&67));
    }

    #[test]
    fn allocation_queries_reuse_exact_descriptions_and_preserve_full_mip_chains() {
        let Some(gpu) = Gpu::get() else { return };
        let all = Textures::new(&gpu.device).unwrap();
        let make = |mips, flags| all.make(Shape::of(&words(3, 64, 64, 1, mips, 28, 1, flags))).unwrap();
        let full = make(0, TARGET);
        assert_eq!(full.title.mips, 7);
        let single = make(1, TARGET);
        assert_eq!(single.title.mips, 1);
        let before = all.cards.sizes.hits.load(Relaxed);
        assert_eq!(make(0, TARGET).bytes, full.bytes);
        assert_eq!(make(1, TARGET).bytes, single.bytes);
        assert_eq!(all.cards.sizes.hits.load(Relaxed) - before, if super::super::files::stream_opt() { 2 } else { 0 });
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn retired_resources_and_twins_drop_on_the_configured_thread() {
        use std::sync::mpsc::{Sender, channel};
        use std::thread::{ThreadId, current};
        use windows::Win32::Graphics::Direct3D::ID3DDestructionNotifier;

        fn watch_release(resource: &ID3D12Resource, send: &Sender<ThreadId>) {
            unsafe extern "system" fn released(data: *mut std::ffi::c_void) {
                // SAFETY: the one-shot callback owns the registered sender.
                let send = unsafe { Box::from_raw(data.cast::<Sender<ThreadId>>()) };
                let _ = send.send(current().id());
            }
            let notifier = resource.cast::<ID3DDestructionNotifier>().unwrap();
            let data = Box::into_raw(Box::new(send.clone()));
            // SAFETY: the resource is live. Only a successful registration transfers the box.
            if let Err(why) = unsafe { notifier.RegisterDestructionCallback(Some(released), data.cast()) } {
                // SAFETY: registration failed, so no callback owns the box.
                drop(unsafe { Box::from_raw(data) });
                panic!("cannot watch texture destruction: {why}");
            }
        }

        let Some(gpu) = Gpu::get() else { return };
        for async_drop in [true, false] {
            let all = Textures::with_async_drop(&gpu.device, async_drop).unwrap();
            assert_eq!(all.drops.is_some(), async_drop);
            let (send, seen) = channel();
            let shape = words(3, 64, 64, 1, 1, 40, 1, DEPTH | UNORDERED);
            for object in 1..=8 {
                let tex = all.of(object, &shape).unwrap();
                let twin = tex.twin_resource(0).unwrap();
                watch_release(&tex.resource, &send);
                watch_release(&twin, &send);
                drop(twin);
                all.let_go(object, 0);
            }
            for _ in 1..FRAMES {
                all.frame();
            }
            assert!(seen.try_recv().is_err());
            assert!(all.given_up() > 0);
            all.frame();
            assert_eq!((all.given_up(), all.waiting.load(Relaxed)), (0, 0));
            let expected = if let Some(drops) = &all.drops {
                let worker = drops.worker.thread().id();
                assert_ne!(worker, current().id());
                drop(all);
                worker
            } else {
                current().id()
            };
            assert_eq!(seen.try_iter().collect::<Vec<_>>(), [expected; 16]);
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn opt2_matches_lookup_replacement_and_address_reuse_with_and_without_the_index() {
        let Some(gpu) = Gpu::get() else { return };
        let run = |opt2, indexed: bool| {
            let mut all = Textures::new(&gpu.device).unwrap();
            all.opt2 = opt2;
            all.live.get_mut().unwrap().index = indexed.then(Index::default);
            let address = 0x8000;
            let mut desc = words(3, 64, 32, 1, 0, 28, 1, TARGET);
            assert!(all.get(1).is_none() && all.fitting(1, &desc).is_none());
            let first = all.of(1, &desc).unwrap();
            desc[7] = 1 | first.title.mips << 16;
            assert!(Arc::ptr_eq(&first, &all.of(1, &desc).unwrap()));
            assert!(Arc::ptr_eq(&first, &all.fitting(1, &desc).unwrap()));
            all.made_at(address, 1);
            all.copied(address, 1);
            assert_eq!((all.target_at(address), all.copied_at(address)), (Some(1), Some(1)));
            assert_eq!((all.target_at(0), all.copied_at(0)), (None, None));
            desc[4] *= 2;
            let next = all.of(1, &desc).unwrap();
            all.released(1, first.id);
            assert_eq!(all.id_of(1), Some(next.id));
            assert!(all.numbered(first.id).is_none());
            assert!(Arc::ptr_eq(&next, &all.numbered(next.id).unwrap()));
            let other = all.of(2, &desc).unwrap();
            all.made_at(address, 2);
            all.copied(address, 2);
            all.let_go(1, address);
            assert_eq!((all.target_at(address), all.copied_at(address)), (Some(2), Some(2)));
            assert_eq!((all.bytes_there(), all.given_up()), (other.bytes, first.bytes + next.bytes));
            desc[6] *= 2;
            assert!(all.fitting(2, &desc).is_none());
            assert_eq!(all.copied_at(address), None);
            all.let_go(2, address);
            assert_eq!(all.target_at(address), None);
            assert_eq!(all.bytes_there(), 0);
            (0..FRAMES).for_each(|_| all.frame());
            assert_eq!((all.given_up(), all.waiting.load(Relaxed)), (0, 0));
            let c = &all.counts;
            [&c.made, &c.released, &c.again, &c.failed].map(|n| n.load(Relaxed))
        };
        for indexed in [false, true] {
            assert_eq!(run(false, indexed), [3, 2, 2, 0]);
            assert_eq!(run(true, indexed), [3, 2, 2, 0]);
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn writable_srgb_defaults_to_srgb_for_reading_and_rendering_and_plain_for_uavs() {
        let Some(gpu) = Gpu::get() else { return };
        let all = Textures::new(&gpu.device).unwrap();
        let enabled = selfie_srgb_on();
        for (srgb, plain) in [(29, 28), (91, 87)] {
            let mut t = all.make(Shape::of(&words(3, 32, 32, 1, 1, srgb, 1, TARGET | UNORDERED))).unwrap();
            let default = if enabled { srgb } else { plain };
            assert_eq!(t.view_format(0, false, 0), Some(default));
            assert_eq!(t.view_format(0, true, 0), Some(plain));
            assert_eq!(t.view(None, false).unwrap().0[0], default);
            assert_eq!(t.target_view(None, false).unwrap().0[0], default);
            assert_eq!(t.view_format(plain, false, 0), Some(plain));
            assert_eq!(t.view_format(srgb, true, 0), Some(plain));
            // Simulate the driver's allocation fallback for view-format resolution only.
            t.format = family(plain);
            t.casts = Cow::default();
            assert_eq!(t.view_format(0, false, 0), enabled.then_some(srgb));
            assert_eq!(t.view_format(0, true, 0), enabled.then_some(plain));
        }
        assert!(gpu.complaints().is_empty());
    }

    /// Wave D2.7.3: Verifies `Textures::trim_empties()` (`TexPool::trim_empties`) is non-blocking and honors
    /// both `min_age` and `keep_spare_per_bucket` with zero D3D12-Debug complaints.
    #[test]
    fn wave_d273_texpool_trim_empties_respects_age_and_spare() {
        let Some(gpu) = Gpu::get() else { return };
        let all = Textures::with_async_drop(&gpu.device, false).unwrap();
        // 256x256 RGBA8 = 256 KiB (<= POOL_SMALL_MAX) -> 4 MiB bucket heap; 17 textures guarantee >=2 heaps (8 MiB).
        let shape = Shape::of(&words(3, 256, 256, 1, 1, 28, 1, UNORDERED));
        let mut made = Vec::new();
        for _ in 0..24 {
            let t = all.make(shape).expect("placed uav tex");
            made.push(t);
            let (_, heaps, _, _) = all.pool.stats();
            if heaps >= 2 {
                break;
            }
        }
        let (_, heaps_before, bytes_before, _) = all.pool.stats();
        assert!(heaps_before >= 2 && bytes_before > 0, "expected >=2 placed heaps, got {heaps_before}");
        drop(made);
        let back = Instant::now() - Duration::from_millis(400);
        {
            let mut buckets = all.pool.buckets.lock().unwrap_or_else(|e| e.into_inner());
            for bucket in buckets.iter_mut() {
                for h in bucket.iter_mut().flatten() {
                    if h.used == 0 {
                        h.empty = Some(back);
                    }
                }
            }
        }
        // 1. min_age = 500 ms -> 0 freed.
        assert_eq!(all.trim_empties(Duration::from_millis(500), 0), (0, 0));
        // 2. min_age = 200 ms, keep_spare = 1 -> frees excess heap(s), preserves 1 warm spare.
        let (f1, b1) = all.trim_empties(Duration::from_millis(200), 1);
        assert!(f1 >= 1 && b1 > 0, "expected >=1 placed heap freed, got ({f1}, {b1})");
        assert_eq!(all.pool.stats().1, 1, "must preserve 1 warm spare heap");
        // 3. Severe emergency keep_spare = 0 drains the final spare cleanly.
        let (f2, b2) = all.trim_empties(Duration::from_millis(200), 0);
        assert!(f2 == 1 && b2 > 0, "expected final spare freed, got ({f2}, {b2})");
        assert_eq!(all.pool.stats().1, 0);
        assert!(gpu.complaints().is_empty());
    }

    /// Wave D2.7.4: Verifies over-physical cold RT/DS idle threshold (`300 f` over physical vs `600 f` steady),
    /// `2x` repromote immunity, async `TexPool` heap drop draining, and `retained_retired_epoch()` tracking.
    #[test]
    fn wave_d274_over_phys_cold_rtds_async_pool_drop_and_retained_watch() {
        assert_eq!(cold_rtds_idle_frames(0), COLD_RTDS_FRAMES);
        assert_eq!(cold_rtds_idle_frames(1 << 20), COLD_RTDS_FRAMES_OVER_PHYS);
        assert_eq!(COLD_RTDS_FRAMES_OVER_PHYS, 600);

        let Some(gpu) = Gpu::get() else { return };
        let all = Textures::with_async_drop(&gpu.device, true).unwrap();
        // 1. Standalone 2x MSAA committed RT target (`4 MiB`, medium tier) demotes after 600 idle frames when over physical,
        // promotes on touch, backs off 3x (1,800f), and becomes permanently immune after 2 repromotes.
        let rt_desc = words(3, 1024, 512, 1, 1, 28, 2, TARGET);
        let rt = all.of(0x9001, &rt_desc).expect("4 MiB RT");
        assert!(rt._placed.is_none() && rt.bytes >= COLD_RTDS_MED_MIN_BYTES);
        let over_idle = cold_rtds_idle_frames(16 << 20);
        let backoff = cold_rtds_backoff_on();
        let second_idle = cold_rtds_tier_idle(over_idle, rt.bytes, false, true, 1, backoff).unwrap();
        assert_eq!(all.demote_cold_rtds_with(310, over_idle, true, backoff), 0, "must not demote prematurely at 310 f");
        let now = 610u64;
        assert_eq!(all.demote_cold_rtds_with(now, over_idle, true, backoff), 1, "must demote at 610 f over physical");
        all.touch(&rt);
        assert_eq!(rt.repromote_count.load(Relaxed), 1);
        if backoff {
            assert_eq!(all.demote_cold_rtds_with(now + 700, over_idle, true, backoff), 0, "D3.4 3x backoff must prevent 2nd demote at 1310 f");
        }
        assert_eq!(all.demote_cold_rtds_with(second_idle + 100, over_idle, true, backoff), 1);
        all.touch(&rt);
        assert_eq!(rt.repromote_count.load(Relaxed), 2);
        assert_eq!(all.demote_cold_rtds_with(second_idle + 1400, over_idle, true, backoff), 0, "2x repromote immunity must hold");
        drop(rt);

        // 2. Clean retirement (no external holder) leaves `retained_retired_epoch() == 0`.
        let small = words(3, 64, 64, 1, 1, 28, 1, TARGET);
        let _clean = all.of(0x9002, &small).expect("clean tex");
        drop(_clean);
        all.let_go(0x9002, 0);
        for _ in 0..(FRAMES + 1) {
            all.frame();
        }
        assert_eq!(all.retained_retired_epoch(), 0, "cleanly released texture must not wake zombie reaper");

        // 3. Externally pinned retired texture increments `retained_retired_epoch()`.
        let pinned = all.of(0x9003, &small).expect("pinned tex");
        all.let_go(0x9003, 0);
        for _ in 0..(FRAMES + 1) {
            all.frame();
        }
        let epoch = all.retained_retired_epoch();
        assert!(epoch > 0, "pinned retired texture must bump retained_retired_epoch");
        all.clear_retained_retired_if(epoch);
        assert_eq!(all.retained_retired_epoch(), 0);
        drop(pinned);

        // 4. Async TexPool trim drains cleanly on `drops.drain()` with 0 D3D12-Debug complaints.
        let uav = Shape::of(&words(3, 256, 256, 1, 1, 28, 1, UNORDERED));
        let placed = all.make(uav).expect("placed uav");
        drop(placed);
        let back = Instant::now() - Duration::from_secs(2);
        for bucket in all.pool.buckets.lock().unwrap_or_else(|e| e.into_inner()).iter_mut() {
            for h in bucket.iter_mut().flatten() {
                h.empty = Some(back);
            }
        }
        let (freed, bytes) = all.trim_empties(Duration::from_millis(200), 0);
        assert!(freed >= 1 && bytes > 0);
        if let Some(drops) = &all.drops {
            drops.drain();
        }
        assert!(gpu.complaints().is_empty());
    }

    #[test]
    fn wave_d29_textures_rtds_pool_and_repack_parity() {
        let Some(gpu) = Gpu::get() else { return };
        let all = Textures::new(&gpu.device).expect("textures");
        // Wave D2.9.4: `< 1 MiB` RTs (256x256 RGBA8 = 256 KiB) pool in 8 MiB `RtdsPool` slabs; `>= 1 MiB` RTs stay standalone W8-demotable.
        let rt_shape = words(3, 256, 256, 1, 1, 28, 1, TARGET);
        let t1 = all.of(0xD291, &rt_shape).expect("rt1");
        let t2 = all.of(0xD292, &rt_shape).expect("rt2");
        let alias_on = super::super::alias_heap::alias_mode() != AliasMode::Off;
        assert_eq!(t1.is_rtds_placed(), alias_on, "256x256 (<1 MiB) RT placement must match LARP_PC_RTDS_ALIAS");
        assert_eq!(t2.is_rtds_placed(), alias_on);
        assert!(!t1.needs_init(), "Phase 5A pooled RTs are guaranteed COMMON before first GPU access");

        // Pooled RT/DS textures MUST be excluded from reactive W0 cold demotion.
        let demoted = all.demote_cold_rtds(all.current_frame() + 2_000, 1);
        if alias_on {
            assert_eq!(demoted, 0, "pooled/aliased RT/DS textures must skip reactive W0 cold demotion");
        }

        // Physical bytes_there() stays strictly accurate across live textures and drops cleanly.
        assert!(all.bytes_there() >= t1.bytes + t2.bytes);
        drop(t1);
        drop(t2);
        all.let_go(0xD291, 0);
        all.let_go(0xD292, 0);
        for _ in 0..(FRAMES + 1) {
            all.frame();
        }
        if let Some(drops) = &all.drops {
            drops.drain();
        }
        let complaints = gpu.complaints();
        assert!(complaints.is_empty(), "D3D12 debug complaints: {complaints:?}");
    }

    /// Wave D2.9.2 RTX 4050 `TEQUILA_D3D_DEBUG=1` test:
    /// Verifies (1) 4K (`3840x2160`) RTs bypass `RtdsPool` -> standalone committed & demote in 300 f,
    /// (2) post-boot (`frame > 1200`) `>= 4 MiB` RTs bypass `RtdsPool` -> standalone committed & demote cleanly,
    /// (3) pooled `RtdsSlab` demotes via `demote_cold_slabs()`, promotes back on `touch()` with 2x repromote immunity,
    /// and passes with 0 D3D12 Debug Layer complaints.
    #[test]
    fn wave_d292_modal_exclusion_and_rtds_slab_cold_demotion() {
        let Some(gpu) = Gpu::get() else { return };
        let all = Textures::with_async_drop(&gpu.device, false).expect("textures");
        let alias_on = super::super::alias_heap::alias_mode() != AliasMode::Off;

        // 1. 4K Pause-Map RT (3840x2160 RGBA8 = 32 MiB) MUST bypass RtdsPool even during boot frames and demote in 300 f!
        let map_4k = words(3, 3840, 2160, 1, 1, 28, 1, TARGET);
        let t_4k = all.of(0xD292_0001, &map_4k).expect("4k modal rt");
        assert!(!t_4k.is_rtds_placed(), "4K modal RT must stay standalone committed for W8 cold demotion");
        assert_eq!(all.demote_cold_rtds(all.current_frame() + 305, COLD_RTDS_FRAMES), 1, "4K modal must demote at 300 f");
        assert!(t_4k.residency_low.load(Acquire));
        all.touch(&t_4k);
        assert!(!t_4k.residency_low.load(Acquire));

        // 2. Boot-created 256x256 RT (256 KiB < 1 MiB) packs into an 8 MiB RtdsSlab and supports
        //    slab-level cold demotion + touch promotion!
        let boot_rt_shape = words(3, 256, 256, 1, 1, 28, 1, TARGET);
        let t_boot = all.of(0xD292_0002, &boot_rt_shape).expect("boot rt");
        assert_eq!(t_boot.is_rtds_placed(), alias_on);
        if alias_on {
            assert_eq!(all.alias.alias_stats().pool_committed_bytes, super::super::alias_heap::RTDS_SLAB_BYTES);
            assert_eq!(all.alias.demote_cold_slabs(all.current_frame() + 700, COLD_RTDS_FRAMES), 1, "cold RtdsSlab must demote");
            assert_eq!(all.alias.alias_stats().pool_cold_slabs, 1);
            // Touching pooled RT promotes its slab back to HIGH cleanly.
            all.touch(&t_boot);
            assert_eq!(all.alias.alias_stats().pool_cold_slabs, 0);
            // Second demote + promote exhausts RTDS_SLAB_MAX_REPROMOTES = 2 -> permanently immune thereafter!
            assert_eq!(all.alias.demote_cold_slabs(all.current_frame() + 1400, COLD_RTDS_FRAMES), 1);
            all.touch(&t_boot);
            assert_eq!(all.alias.demote_cold_slabs(all.current_frame() + 2100, COLD_RTDS_FRAMES), 0, "slab 2x repromote immunity must hold");
        }

        // 3. Wave D2.9.4: EVERY >= 1 MiB RT (512x512 = 1 MiB, 1024x1024 = 4 MiB, 1920x1080 = 8 MiB) bypasses RtdsPool
        //    even at boot so W8 individually cold-demotes 100% of >= 1 MiB cold RTs (matching D2.8's 178-215 MiB cold)!
        let boot_1m = words(3, 512, 512, 1, 1, 28, 1, TARGET);
        let t_1m = all.of(0xD292_0005, &boot_1m).expect("boot 1m rt");
        assert!(!t_1m.is_rtds_placed(), ">= 1 MiB RT must stay standalone committed for individual W8 demotion");
        let boot_8m = words(3, 1920, 1080, 1, 1, 28, 1, TARGET);
        let t_8m = all.of(0xD292_0004, &boot_8m).expect("boot 8m rt");
        assert!(!t_8m.is_rtds_placed(), "8 MiB RT must stay standalone committed even at boot");
        assert!(!t_8m.is_srv_exposed());
        t_8m.mark_srv_exposed();
        assert!(t_8m.is_srv_exposed());

        // 4. Post-boot (`frame > 1200`) 1920x1080 RGBA8 (8 MiB >= 4 MiB) RT also stays standalone committed!
        all.frame.store(POST_BOOT_MODAL_FRAME + 100, Relaxed);
        let post_boot_modal = words(3, 1920, 1080, 1, 1, 28, 1, TARGET);
        let t_post = all.of(0xD292_0003, &post_boot_modal).expect("post-boot modal rt");
        assert!(!t_post.is_rtds_placed(), "post-boot >= 4 MiB modal RT must stay standalone committed");

        drop((t_4k, t_boot, t_1m, t_8m, t_post));
        all.let_go(0xD292_0001, 0);
        all.let_go(0xD292_0002, 0);
        all.let_go(0xD292_0005, 0);
        all.let_go(0xD292_0004, 0);
        all.let_go(0xD292_0003, 0);
        for _ in 0..(FRAMES + 1) {
            all.frame();
        }
        let complaints = gpu.complaints();
        assert!(complaints.is_empty(), "D3D12 debug complaints: {complaints:?}");
    }

    /// Wave D3.2/D3.3 (`P3`): verifies `CommittedRecycleCache` lifecycle (`FRAMES=6` immediate AND delayed-`Views`
    /// final `Arc<Tex>` drop parking, early non-retired drop NEVER parks, exact key hit, `> 16 MiB` exclusion,
    /// `0 MiB` drain on `trim_empties`, clean `Textures::drop()` shutdown with async drop thread, and `0` debug errors).
    #[test]
    fn wave_d32_committed_recycle_cache_lifecycle_and_drain() {
        let Some(gpu) = Gpu::get() else { return };
        let all = Textures::with_async_drop(&gpu.device, true).expect("textures");
        let recycle_on = rtds_recycle_on();

        // 1. 1920x1088 RGBA8_SRGB (`8 MiB` — the exact repeated 12–45 ms film RT shape in D3.1/D3.2!) parks after FRAMES=6 and hits!
        let rt_8m = words(3, 1920, 1088, 1, 1, 29, 1, TARGET);
        let t1 = all.of(0xD320_0001, &rt_8m).expect("8m rt");
        let raw1 = t1.resource.as_raw() as usize;
        drop(t1);
        all.let_go(0xD320_0001, 0);
        for _ in 0..(FRAMES - 1) {
            all.frame();
        }
        assert_eq!(all.recycle_sink.recycle.stats().0, 0, "must not park before FRAMES=6 GPU retirement");
        all.frame();
        if recycle_on {
            let (n, bytes) = all.recycle_sink.recycle.stats();
            assert_eq!(n, 1, "retired 8 MiB RT must park after FRAMES=6");
            assert!(bytes >= RECYCLE_MIN_BYTES && bytes <= RECYCLE_MAX_BYTES_ONE);

            // Re-creating the exact shape MUST hit the recycle cache and return the exact same ID3D12Resource!
            let t2 = all.of(0xD320_0002, &rt_8m).expect("recycled 8m rt");
            assert_eq!(t2.resource.as_raw() as usize, raw1, "must recycle identical ID3D12Resource handle");
            assert_eq!(all.counts.recycled_rtds.load(Relaxed), 1);
            assert_eq!(all.recycle_sink.recycle.stats().0, 0);

            // 2. Wave D3.3 delayed-`Views`-drop case: keep an extra `Arc<Tex>` (simulating a `Views` descriptor slot
            //    holding `t2` past `FRAMES = 6`), retire `t2`, advance `FRAMES + 1` frames, THEN drop `t2_view`!
            let t2_view = t2.clone();
            drop(t2);
            all.let_go(0xD320_0002, 0);
            for _ in 0..(FRAMES + 1) {
                all.frame();
            }
            assert_eq!(all.recycle_sink.recycle.stats().0, 0, "cannot park while Views still holds an Arc<Tex>");
            assert!(all.retained_retired_epoch() > 0, "retained retired epoch must bump");
            // Now `Views` clears/overwrites its slot and drops the final `Arc<Tex>` -> MUST auto-park cleanly!
            drop(t2_view);
            assert_eq!(all.recycle_sink.recycle.stats().0, 1, "delayed final Arc<Tex> drop after FRAMES=6 MUST auto-park!");
            let t3 = all.of(0xD320_0004, &rt_8m).expect("delayed recycled 8m rt");
            assert_eq!(t3.resource.as_raw() as usize, raw1, "delayed-Views parked resource must hit recycle cache!");
            assert_eq!(all.counts.recycled_rtds.load(Relaxed), 2);
            drop(t3);
            all.let_go(0xD320_0004, 0);
            for _ in 0..FRAMES {
                all.frame();
            }
            assert_eq!(all.recycle_sink.recycle.stats().0, 1);

            // 3. Gentle pre-cliff `trim_empties(_, 1)` MUST preserve parked film RTs; emergency `trim_empties(_, 0)`
            //    drains cache cleanly to 0 MiB and reports reclaimed bytes!
            let (n_gentle, _) = all.trim_empties(Duration::ZERO, 1);
            assert_eq!(n_gentle, 0, "gentle keep_spare=1 pre-cliff trim must preserve parked recycle entries");
            assert_eq!(all.recycle_sink.recycle.stats().0, 1);
            let (n_emerg, b_emerg) = all.trim_empties(Duration::ZERO, 0);
            assert_eq!(n_emerg, 1, "emergency keep_spare=0 trim must drain parked recycle entry");
            assert!(b_emerg >= RECYCLE_MIN_BYTES);
            assert_eq!(all.recycle_sink.recycle.stats(), (0, 0));

            // 4. Non-retired `Tex` dropped directly without passing `FRAMES=6` retirement MUST NEVER park!
            let unretired = all.make(Shape::of(&rt_8m)).expect("unretired 8m rt");
            drop(unretired);
            assert_eq!(all.recycle_sink.recycle.stats().0, 0, "unretired Tex dropped before FRAMES=6 must NEVER park");

            // 5. 4K modal RT (`32 MiB > 16 MiB`) MUST NEVER park in recycle cache (keeps W8 cold demotion intact).
            let rt_32m = words(3, 3840, 2160, 1, 1, 28, 1, TARGET);
            let t_4k = all.of(0xD320_0003, &rt_32m).expect("4k rt");
            drop(t_4k);
            all.let_go(0xD320_0003, 0);
            for _ in 0..FRAMES {
                all.frame();
            }
            assert_eq!(all.recycle_sink.recycle.stats().0, 0, "> 16 MiB modal RT must never park in CommittedRecycleCache");

            // 6. Wave D3.4 3-tier recycle policy:
            //    - Under mild over-phys (`<= 128 MiB`, 20 MiB cap, 1,200f TTL): TWO 1920x1088 film RTs (~8.5 MiB each)
            //      BOTH stay resident without mutual eviction and survive 600f (20 s) between cutscenes!
            //    - Under severe over-phys (`> 128 MiB`): immediate async drain to `0 MiB`!
            let pair_a = all.of(0xD320_0010, &rt_8m).expect("film rt A");
            let pair_b = all.of(0xD320_0011, &rt_8m).expect("film rt B");
            let raw_a = pair_a.resource.as_raw() as usize;
            let raw_b = pair_b.resource.as_raw() as usize;
            drop((pair_a, pair_b));
            all.let_go(0xD320_0010, 0);
            all.let_go(0xD320_0011, 0);
            for _ in 0..FRAMES {
                all.frame();
            }
            assert_eq!(all.recycle_sink.recycle.stats().0, 2, "pair of 1920x1088 film RTs must BOTH park");
            let cur_f = all.current_frame();
            let ev_mild = all.recycle_sink.recycle.sweep(cur_f + 600, 64 << 20);
            assert!(ev_mild.is_empty(), "mild over-phys (64 MiB <= 128 MiB) must keep BOTH 1920x1088 RTs past 600f");
            assert_eq!(all.recycle_sink.recycle.stats().0, 2);
            // Re-creating both MUST hit both handles cleanly!
            let hit1 = all.of(0xD320_0012, &rt_8m).expect("film hit 1");
            let hit2 = all.of(0xD320_0013, &rt_8m).expect("film hit 2");
            let hit_set = [hit1.resource.as_raw() as usize, hit2.resource.as_raw() as usize];
            assert!(hit_set.contains(&raw_a) && hit_set.contains(&raw_b), "both recycled film RTs must hit");
            drop((hit1, hit2));
            all.let_go(0xD320_0012, 0);
            all.let_go(0xD320_0013, 0);
            for _ in 0..FRAMES {
                all.frame();
            }
            assert_eq!(all.recycle_sink.recycle.stats().0, 2);
            // Wave V4.2 severe over-phys (`> 128 MiB`) hysteresis: 1st & 2nd transient sweeps keep up to 2 film RTs,
            // 3rd consecutive severe sweep drains to `0 MiB` cleanly (and `> 256 MiB` drains immediately)!
            let sev = RECYCLE_DRAIN_OVER_PHYS + (1 << 20);
            assert!(all.recycle_sink.recycle.sweep(all.current_frame(), sev).is_empty(), "1st transient severe sweep must keep 2 parked film RTs");
            assert!(all.recycle_sink.recycle.sweep(all.current_frame(), sev).is_empty(), "2nd transient severe sweep must keep 2 parked film RTs");
            let ev_severe = all.recycle_sink.recycle.sweep(all.current_frame(), sev);
            assert_eq!(ev_severe.len(), 2, "3rd consecutive severe over-phys (> 128 MiB) sweep must drain all parked RTs");
            assert_eq!(all.recycle_sink.recycle.stats(), (0, 0));
            drop(ev_severe);

            // 7. Wave V4.1/V4.2 quad-buffered `1920x1088` film RT chain: under healthy VRAM (`<= physical`),
            //    ALL 4 buffers (`4 x ~8.5 MiB <= 36 MiB`) MUST park and hit without mutual eviction!
            let mut quad_raws = Vec::with_capacity(4);
            let mut quad = Vec::with_capacity(4);
            for i in 0..4usize {
                let t = all.of(0xD320_0020 + i, &rt_8m).expect("quad film rt");
                quad_raws.push(t.resource.as_raw() as usize);
                quad.push(t);
            }
            drop(quad);
            for i in 0..4usize {
                all.let_go(0xD320_0020 + i, 0);
            }
            for _ in 0..FRAMES {
                all.frame();
            }
            assert_eq!(all.recycle_sink.recycle.stats().0, 4, "V4.1 healthy cap (36 MiB / 4 per key) must park all 4 quad-buffered 1920x1088 film RTs");
            let mut quad_hits = Vec::with_capacity(4);
            for i in 0..4usize {
                let t = all.of(0xD320_0030 + i, &rt_8m).expect("quad film hit");
                assert!(quad_raws.contains(&(t.resource.as_raw() as usize)), "quad film RT #{i} must hit parked handle");
                quad_hits.push(t);
            }
            assert_eq!(all.recycle_sink.recycle.stats().0, 0);
            drop(quad_hits);
            for i in 0..4usize {
                all.let_go(0xD320_0030 + i, 0);
            }
            for _ in 0..FRAMES {
                all.frame();
            }
            let ev_trim = all.recycle_sink.recycle.sweep(all.current_frame(), 64 << 20);
            assert_eq!(ev_trim.len(), 2, "mild over-phys sweep must cap quad chain back down to 2 entries");
            assert_eq!(all.recycle_sink.recycle.stats().0, 2);
            drop(ev_trim);
            // Extreme over-phys (`> 256 MiB`) drains immediately on 1st sweep!
            let ev_instant = all.recycle_sink.recycle.sweep(all.current_frame(), RECYCLE_INSTANT_DRAIN_OVER_PHYS + (1 << 20));
            assert_eq!(ev_instant.len(), 2, "> 256 MiB extreme over-phys must drain immediately");
            assert_eq!(all.recycle_sink.recycle.stats(), (0, 0));
            drop(ev_instant);
        } else {
            assert_eq!(all.recycle_sink.recycle.stats().0, 0, "LARP_PC_RTDS_RECYCLE=0 must park nothing");
        }
        // Verify clean shutdown with async `pc-texture-drop` thread (zero join deadlock!).
        drop(all);
        let complaints = gpu.complaints();
        assert!(complaints.is_empty(), "D3D12 debug complaints: {complaints:?}");
    }

    /// Wave D3.2/D3.4 (`P4`): verifies W8 size-tiered idle windows (modal `300f/900f`, medium `900f(600f over phys)/3x`,
    /// small `1,800f` + permanent `HIGH` after `1` repromote), `128 MiB` over-budget trigger margin,
    /// largest-first `<= 8` per-sweep burst cap, and kill-switch (`LARP_COLD_RTDS_BACKOFF=0`).
    #[test]
    fn wave_d32_cold_rtds_backoff_and_sweep_cap() {
        // 1. Pure Wave D3.4 tier & pressure gate unit checks.
        assert!(!cold_rtds_pressure_due(64 << 20, 0, true), "< 128 MiB over-budget must not false-trigger W8");
        assert!(cold_rtds_pressure_due(128 << 20, 0, true), ">= 128 MiB over-budget triggers W8");
        assert!(cold_rtds_pressure_due(0, 1 << 20, true), "any physical overflow triggers W8");
        assert!(cold_rtds_pressure_due(1 << 20, 0, false), "kill-switch LARP_COLD_RTDS_BACKOFF=0 keeps > 0 trigger");

        // Modal (`>= 16 MiB` or `>= 2560x1440`): 300f -> 900f -> None
        assert_eq!(cold_rtds_tier_idle(600, 32 << 20, true, false, 0, true), Some(300));
        assert_eq!(cold_rtds_tier_idle(600, 32 << 20, true, false, 1, true), Some(900));
        assert_eq!(cold_rtds_tier_idle(600, 32 << 20, true, false, 2, true), None);
        // Medium (`4–16 MiB`): 900f under phys / 600f over phys -> 3x backoff -> None
        assert_eq!(cold_rtds_tier_idle(600, 8 << 20, false, false, 0, true), Some(900));
        assert_eq!(cold_rtds_tier_idle(600, 8 << 20, false, false, 1, true), Some(2700));
        assert_eq!(cold_rtds_tier_idle(600, 8 << 20, false, true, 0, true), Some(600));
        assert_eq!(cold_rtds_tier_idle(600, 8 << 20, false, true, 1, true), Some(1800));
        assert_eq!(cold_rtds_tier_idle(600, 8 << 20, false, true, 2, true), None);
        // Small (`1–4 MiB`): 1,800f idle, permanent HIGH after 1 repromote!
        assert_eq!(cold_rtds_tier_idle(600, 2 << 20, false, false, 0, true), Some(1800));
        assert_eq!(cold_rtds_tier_idle(600, 2 << 20, false, true, 0, true), Some(1800));
        assert_eq!(cold_rtds_tier_idle(600, 2 << 20, false, true, 1, true), None);
        // Kill-switch (`LARP_COLD_RTDS_BACKOFF=0`) keeps flat 600f & max 2 repromotes.
        assert_eq!(cold_rtds_tier_idle(600, 2 << 20, false, false, 1, false), Some(600));
        assert_eq!(cold_rtds_tier_idle(600, 2 << 20, false, false, 2, false), None);

        let Some(gpu) = Gpu::get() else { return };
        let all = Textures::with_async_drop(&gpu.device, false).expect("textures");
        // Create 10 standalone >= 1 MiB RTs: two 8 MiB (medium), eight 1 MiB (small).
        let mut kept = Vec::new();
        for i in 0..10usize {
            let s = if i < 2 { words(3, 1920, 1080, 1, 1, 28, 1, TARGET) } else { words(3, 512, 512, 1, 1, 28, 1, TARGET) };
            kept.push(all.of(0xD321_0000 + i, &s).expect("rt"));
        }
        // At +650f (under phys): neither 8 MiB (needs 900f) nor 1 MiB (needs 1,800f) demotes!
        let f0 = all.current_frame();
        assert_eq!(all.demote_cold_rtds_with(f0 + 650, COLD_RTDS_FRAMES, false, true), 0, "under-phys 8 MiB needs 900f, 1 MiB needs 1800f");
        // At +650f (over phys): the 2 medium 8 MiB RTs demote (600f), while all 8 tiny 1 MiB RTs stay HIGH (need 1,800f)!
        assert_eq!(all.demote_cold_rtds_with(f0 + 650, COLD_RTDS_FRAMES, true, true), 2, "over-phys 650f must demote only the 2 medium 8 MiB RTs");
        assert!(kept[0].residency_low.load(Acquire) && kept[1].residency_low.load(Acquire));
        assert!(kept[2..].iter().all(|t| !t.residency_low.load(Acquire)), "1 MiB small RTs must NOT demote at 650f");

        // Touch medium RT #0 -> repromotes it (`repromote_count == 1`). At +650f over phys it must NOT re-demote (needs 1,800f!).
        all.frame.store(f0 + 650, Relaxed);
        all.touch(&kept[0]);
        assert!(!kept[0].residency_low.load(Acquire));
        assert_eq!(kept[0].repromote_count.load(Relaxed), 1);
        let _ = all.demote_cold_rtds_with(f0 + 650 + 650, COLD_RTDS_FRAMES, true, true);
        assert!(!kept[0].residency_low.load(Acquire), "medium repromote==1 must hold HIGH until 1,800f backoff");

        // At +1,850f from creation: all 8 tiny 1 MiB RTs become eligible (capped at <= 8/sweep), and after 1 touch stay HIGH forever!
        let f_small = f0 + 1850;
        let dem_small = all.demote_cold_rtds_with(f_small, COLD_RTDS_FRAMES, false, true);
        assert_eq!(dem_small, COLD_RTDS_MAX_DEMOTE_PER_SWEEP, "sweep burst cap <= 8 must hold");
        assert!(kept[2].residency_low.load(Acquire), "1 MiB RT may demote after full 1,800f idle");
        all.frame.store(f_small, Relaxed);
        all.touch(&kept[2]);
        assert_eq!(kept[2].repromote_count.load(Relaxed), 1);
        let _ = all.demote_cold_rtds_with(f_small + 10_000, COLD_RTDS_FRAMES, true, true);
        assert!(!kept[2].residency_low.load(Acquire), "small 1–4 MiB RT must lock permanently HIGH after 1 repromote");

        // Medium RT #0 demotes after 1,800f over phys, then 2nd repromote locks it permanently HIGH.
        let f_med2 = f0 + 650 + 1850;
        let _ = all.demote_cold_rtds_with(f_med2, COLD_RTDS_FRAMES, true, true);
        assert!(kept[0].residency_low.load(Acquire), "medium repromote==1 demotes again after 1,800f over phys");
        all.frame.store(f_med2, Relaxed);
        all.touch(&kept[0]);
        assert_eq!(kept[0].repromote_count.load(Relaxed), 2);
        let _ = all.demote_cold_rtds_with(f_med2 + 10_000, COLD_RTDS_FRAMES, true, true);
        assert!(!kept[0].residency_low.load(Acquire), "medium repromote>=2 must stay permanently HIGH");

        drop(kept);
        for i in 0..10usize {
            all.let_go(0xD321_0000 + i, 0);
        }
        for _ in 0..(FRAMES + 1) {
            all.frame();
        }
        let complaints = gpu.complaints();
        assert!(complaints.is_empty(), "D3D12 debug complaints: {complaints:?}");
    }
}
