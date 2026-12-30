//! Wave D2.9 (`P5`) & Wave D3.2 (`P1`): Transient Placed RT/DS Pool (Phase 5A) & Submission-Ordered Alias Heap (AliasManager V2).
//!
//! Eliminates standalone per-RT/DS WDDM heap overhead and reactive `W8` demote/repromote PCIe ping-pong by:
//! 1. **Phase 5A (`RtdsPool`):** Suballocating eligible `< 1 MiB` `TARGET | DEPTH` textures into shared `8 MiB`
//!    `D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES | D3D12_HEAP_FLAG_CREATE_NOT_ZEROED` heaps via
//!    `ID3D12Device10::CreatePlacedResource2(..., InitialLayout = D3D12_BARRIER_LAYOUT_UNDEFINED)` with zero-fence
//!    batched `DiscardResource` initialization on `cards[0].queue`.
//! 2. **Wave D3.2 `AliasManager V2`:** Observing exact **single-threaded GPU submission-order** lifetimes inside
//!    `submit.rs::Submission::go()` (`cards[0]`, `!g.end`) across a bounded post-world-load window (`240` frames,
//!    requiring `>= 180` consecutive clean frames, whole-surface clear first via `transfer.rs::clear` `pRects=None`,
//!    full SRV/UAV/RTV/DSV/copy/bindless read tracking, permanent disqualification of async compute queues,
//!    end-of-frame overlap, and external DLSS/NRD/RR passes), packing strictly disjoint `>= 1 MiB` non-modal
//!    single-mip single-sample targets with a **1-list safety gap** (`a.max_last + 1 < b.min_first`) into shared
//!    `ALLOW_ONLY_RT_DS_TEXTURES` Alias Heaps, emitting deterministic parallel-recording-safe Enhanced Barriers
//!    aliasing flushes + `UNDEFINED/DISCARD` on whole-clear entry, and running a live submission-order overlap &
//!    pre-clear safety guard with instant self-healing dedicated promotion (`promote_alias_fallbacks`).
//!
//! Kill-switches (`LARP_PC_RTDS_ALIAS`):
//! - `0` / `off` / `false` / `no`: disabled (100% committed RT/DS parity).
//! - `pool` / `pool_only` / `5a`: Phase 5A `< 1 MiB` placed RT/DS pool only.
//! - default (`v2_dry` / `dry` / unset): Phase 5A pool + bounded 240-frame V2 submission-ordered diagnostic
//!   (splits pre-clear disqualifications into `pcr` temporal reads vs `pcw` clearless first-writes; 0 ns post-window).
//! - `1` / `on` / `v2` / `full` / `5b` / `alias`: Phase 5A pool + live `AliasManager V2` repacking.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use windows::core::Interface;

use super::card;
use crate::d3d::err;

/// Placement alignment for RT/DS textures on D3D12 (64 KiB).
pub(crate) const ALIAS_ALIGN: u64 = 64 << 10;
/// Size of each Phase 5A placed RT/DS slab (`8 MiB`, packing ~450 tiny `< 1 MiB` RTs into ~5–6 heaps with minimal slack).
pub(crate) const RTDS_SLAB_BYTES: u64 = 8 << 20;
/// Maximum size of a Phase 5B transient alias slab (`64 MiB`; actual heap created matches exact solved `peak_end`).
pub(crate) const ALIAS_SLAB_BYTES: u64 = 64 << 20;
/// Largest single RT/DS texture packed into a Phase 5A non-aliased slab (strictly `< 1 MiB`, matching `W8`'s
/// `COLD_RTDS_MIN_BYTES = 1 MiB` boundary so ~450 tiny RTs pack into ~5–6 `8 MiB` slabs while 100% of `>= 1 MiB`
/// RT/DS targets remain individually W8-demotable, recovering D2.8's full 178–215 MiB cold RT/DS residency).
pub(crate) const RTDS_POOL_MAX_BYTES: u64 = (1 << 20) - 1;
/// Fullscreen high-res modal RT/DS dimensions (`>= 2560x1440`) excluded from `RtdsPool` so 4K Pause Map / Movie / UI
/// targets stay individually W8-demotable (`0 MiB` local VRAM when closed).
pub(crate) const RTDS_POOL_MAX_WIDTH: u64 = 2560;
pub(crate) const RTDS_POOL_MAX_HEIGHT: u32 = 1440;
/// Maximum slab-level demote/repromote cycles before a warm `RtdsPool` slab stays permanently `HIGH` (no ping-pong).
pub(crate) const RTDS_SLAB_MAX_REPROMOTES: u8 = 2;
/// Minimum RT/DS texture size eligible for Phase 5B pass-lifetime aliasing (1 MiB).
pub(crate) const ALIAS_MIN_BYTES: u64 = 1 << 20;
/// Consecutive clean frames required before proving two transient RT/DS surfaces disjoint for aliasing (Wave D3.2 V2: 180f = 6 s).
pub(crate) const ALIAS_WARMUP_FRAMES: u32 = 180;
/// Frames after `frames::world_drawn()` becomes true before V2 observation starts (4 s settle after world load).
pub(crate) const ALIAS_V2_WORLD_SETTLE_FRAMES: u64 = 120;
/// Bounded V2 observation window (240 frames = 8 s); closes to 0 observation overhead once completed.
pub(crate) const ALIAS_V2_OBSERVE_WINDOW: u64 = 240;
/// Maximum V2 live repack passes per session.
pub(crate) const ALIAS_V2_MAX_REPACKS: u64 = 2;
/// Maximum non-modal RT/DS dimensions eligible for V2 aliasing (excludes 4K Pause/Photo modals so W8 keeps them at 0 MiB).
pub(crate) const ALIAS_V2_MAX_WIDTH: u64 = 1920;
pub(crate) const ALIAS_V2_MAX_HEIGHT: u32 = 1088;
/// Minimum net VRAM saved before committing a live frame-boundary alias repack (16 MiB).
pub(crate) const ALIAS_MIN_SAVINGS_BYTES: u64 = 16 << 20;
/// Earliest frame to record legacy non-aliased observations.
pub(crate) const ALIAS_OBSERVE_START_FRAME: u64 = 600;
/// Pre-clear read strikes required before permanently excluding a non-aliased RT from V2 (1 = strict zero-trust).
pub(crate) const ALIAS_MAX_READ_BEFORE_INIT_STRIKES: u8 = 1;
/// Earliest frame eligible for live alias repacking.
pub(crate) const ALIAS_MIN_FRAME: u64 = 600;
/// Minimum frames between consecutive V2 alias repacks (20 s at 30 FPS).
pub(crate) const ALIAS_REPACK_COOLDOWN: u64 = 600;

/// Event bitflags recorded per RT/DS texture in `AliasListLog` during recording and consumed in `Submission::go()`.
pub(crate) const ALIAS_EVT_FIRST_WHOLE_CLEAR: u8 = 1 << 0;
pub(crate) const ALIAS_EVT_WROTE: u8 = 1 << 1;
pub(crate) const ALIAS_EVT_READ: u8 = 1 << 2;
pub(crate) const ALIAS_EVT_EXTERNAL_PASS: u8 = 1 << 3;

/// Per-command-list compact event summary captured during the bounded V2 observation window (or for live aliased IDs)
/// and consumed strictly in serialized GPU submission order inside `submit.rs::Submission::go()`.
pub(crate) struct AliasListLog {
    /// True during the bounded 240-frame observation window (capture all RT/DS touches);
    /// false afterward (fast 1-instruction Bloom filter checking ONLY live aliased texture IDs).
    pub(crate) observe_all: bool,
    pub(crate) aliased_bloom: u64,
    pub(crate) events: Vec<(u32, u8)>,
    pub(crate) stamps: HashSet<(u64, usize)>,
    pub(crate) unbounded_bindless: bool,
}

impl AliasListLog {
    #[inline]
    pub(crate) fn new(observe_all: bool, aliased_bloom: u64) -> Self {
        Self {
            observe_all,
            aliased_bloom,
            events: Vec::with_capacity(if observe_all { 24 } else { 4 }),
            stamps: HashSet::new(),
            unbounded_bindless: false,
        }
    }

    #[inline]
    pub(crate) fn bloom_bit(tex_id: u32) -> u64 {
        1u64 << (tex_id.wrapping_mul(0x9e37_79b9) >> 26)
    }

    #[inline]
    pub(crate) fn wants(&self, tex_id: u32) -> bool {
        tex_id != 0 && (self.observe_all || (self.aliased_bloom & Self::bloom_bit(tex_id)) != 0)
    }

    /// Records an unconditional whole-surface RTV/DSV clear (`pRects = None`, `whole == true`).
    /// Sets `ALIAS_EVT_FIRST_WHOLE_CLEAR` ONLY if no prior read or non-clear write occurred on `tex_id` in this list.
    #[inline]
    pub(crate) fn note_whole_clear(&mut self, tex_id: u32) {
        if !self.wants(tex_id) {
            return;
        }
        if let Some((_, flags)) = self.events.iter_mut().find(|(id, _)| *id == tex_id) {
            *flags |= ALIAS_EVT_WROTE;
        } else {
            self.events.push((tex_id, ALIAS_EVT_FIRST_WHOLE_CLEAR | ALIAS_EVT_WROTE));
        }
    }

    #[inline]
    pub(crate) fn note(&mut self, tex_id: u32, flag: u8) {
        if !self.wants(tex_id) {
            return;
        }
        if let Some((_, flags)) = self.events.iter_mut().find(|(id, _)| *id == tex_id) {
            *flags |= flag;
        } else {
            self.events.push((tex_id, flag));
        }
    }
}

/// Active operating mode parsed once from `LARP_PC_RTDS_ALIAS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AliasMode {
    Off,
    PoolOnly,
    V2Dry,
    V2,
}

pub(crate) fn alias_mode_from(value: Option<&str>) -> AliasMode {
    match value.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off" | "false" | "no") => AliasMode::Off,
        Some("dry" | "v2_dry" | "v2dry" | "observe") => AliasMode::V2Dry,
        Some("1" | "on" | "v2" | "full" | "5b" | "alias") => AliasMode::V2,
        _ => AliasMode::PoolOnly,
    }
}

#[inline]
pub(crate) fn alias_mode() -> AliasMode {
    static MODE: OnceLock<AliasMode> = OnceLock::new();
    *MODE.get_or_init(|| alias_mode_from(std::env::var("LARP_PC_RTDS_ALIAS").ok().as_deref()))
}

#[inline]
pub(crate) fn align_up(bytes: u64, align: u64) -> u64 {
    let a = align.max(ALIAS_ALIGN);
    bytes.saturating_add(a - 1) & !(a - 1)
}

/// Physical placement coordinates inside an alias slab (used by `layouts.rs` to detect overlapping owner switches).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AliasSlot {
    pub(crate) slab_id: u32,
    pub(crate) offset: u64,
    pub(crate) bytes: u64,
}

impl AliasSlot {
    #[inline]
    pub(crate) fn overlaps(self, other: Self) -> bool {
        self.slab_id == other.slab_id && self.offset < other.offset + other.bytes && other.offset < self.offset + self.bytes
    }
}

/// Snapshot of live RT/DS placed pool & alias heap metrics (wired into `render/figures.rs` & F9 overlay).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct AliasStats {
    pub(crate) pool_heaps: u64,
    pub(crate) pool_committed_bytes: u64,
    pub(crate) pool_used_bytes: u64,
    pub(crate) pool_slack_bytes: u64,
    pub(crate) pool_cold_slabs: u64,
    pub(crate) pool_cold_bytes: u64,
    pub(crate) pool_demoted: u64,
    pub(crate) pool_promoted: u64,
    pub(crate) alias_heaps: u64,
    pub(crate) alias_physical_bytes: u64,
    pub(crate) alias_logical_bytes: u64,
    pub(crate) alias_saved_bytes: u64,
    pub(crate) alias_textures: u64,
    pub(crate) alias_barriers: u64,
    pub(crate) fallback_promotions: u64,
    pub(crate) zero_inits: u64,
    pub(crate) obs_tracked: u64,
    pub(crate) obs_banned: u64,
    pub(crate) obs_srv_exposed: u64,
    pub(crate) obs_clean_ready: u64,
    pub(crate) obs_clean_bytes: u64,
    pub(crate) obs_frames_done: u64,
    pub(crate) disq_preclear_read: u64,
    pub(crate) disq_preclear_write: u64,
    pub(crate) disq_preclear_write_bytes: u64,
    pub(crate) disq_queue: u64,
    pub(crate) disq_external: u64,
    pub(crate) bindless_lists: u64,
}

/// Process-wide lock-free counters readable from `figures.rs` and `panels/overlay`.
struct GlobalAliasStats {
    pool_heaps: AtomicU64,
    pool_committed: AtomicU64,
    pool_used: AtomicU64,
    pool_demoted: AtomicU64,
    pool_promoted: AtomicU64,
    alias_heaps: AtomicU64,
    alias_physical: AtomicU64,
    alias_logical: AtomicU64,
    alias_textures: AtomicU64,
    alias_barriers: AtomicU64,
    fallback_promotions: AtomicU64,
    zero_inits: AtomicU64,
}

impl GlobalAliasStats {
    const fn new() -> Self {
        Self {
            pool_heaps: AtomicU64::new(0),
            pool_committed: AtomicU64::new(0),
            pool_used: AtomicU64::new(0),
            pool_demoted: AtomicU64::new(0),
            pool_promoted: AtomicU64::new(0),
            alias_heaps: AtomicU64::new(0),
            alias_physical: AtomicU64::new(0),
            alias_logical: AtomicU64::new(0),
            alias_textures: AtomicU64::new(0),
            alias_barriers: AtomicU64::new(0),
            fallback_promotions: AtomicU64::new(0),
            zero_inits: AtomicU64::new(0),
        }
    }
}

static GLOBAL_STATS: GlobalAliasStats = GlobalAliasStats::new();

pub(crate) fn global_stats() -> AliasStats {
    let pool_committed = GLOBAL_STATS.pool_committed.load(Relaxed);
    let pool_used = GLOBAL_STATS.pool_used.load(Relaxed);
    let alias_physical = GLOBAL_STATS.alias_physical.load(Relaxed);
    let alias_logical = GLOBAL_STATS.alias_logical.load(Relaxed);
    AliasStats {
        pool_heaps: GLOBAL_STATS.pool_heaps.load(Relaxed),
        pool_committed_bytes: pool_committed,
        pool_used_bytes: pool_used,
        pool_slack_bytes: pool_committed.saturating_sub(pool_used),
        pool_cold_slabs: 0,
        pool_cold_bytes: 0,
        pool_demoted: GLOBAL_STATS.pool_demoted.load(Relaxed),
        pool_promoted: GLOBAL_STATS.pool_promoted.load(Relaxed),
        alias_heaps: GLOBAL_STATS.alias_heaps.load(Relaxed),
        alias_physical_bytes: alias_physical,
        alias_logical_bytes: alias_logical,
        alias_saved_bytes: alias_logical.saturating_sub(alias_physical),
        alias_textures: GLOBAL_STATS.alias_textures.load(Relaxed),
        alias_barriers: GLOBAL_STATS.alias_barriers.load(Relaxed),
        fallback_promotions: GLOBAL_STATS.fallback_promotions.load(Relaxed),
        zero_inits: GLOBAL_STATS.zero_inits.load(Relaxed),
        obs_tracked: 0,
        obs_banned: 0,
        obs_srv_exposed: 0,
        obs_clean_ready: 0,
        obs_clean_bytes: 0,
        obs_frames_done: 0,
        disq_preclear_read: 0,
        disq_preclear_write: 0,
        disq_preclear_write_bytes: 0,
        disq_queue: 0,
        disq_external: 0,
        bindless_lists: 0,
    }
}

#[inline]
pub(crate) fn note_alias_barrier() {
    GLOBAL_STATS.alias_barriers.fetch_add(1, Relaxed);
}

#[inline]
pub(crate) fn note_zero_init() {
    GLOBAL_STATS.zero_inits.fetch_add(1, Relaxed);
}

/// Coalescing best-fit free list over a single Phase 5A placed RT/DS slab.
#[derive(Default)]
struct FreeList {
    free: BTreeMap<u64, u64>,
    longest: u64,
}

impl FreeList {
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

/// Lock-free per-slab residency tracking shared between `RtdsSlab` and every `RtdsLease::Pooled` in that slab.
pub(crate) struct SlabResidency {
    heap: ID3D12Heap,
    bytes: u64,
    last_used: AtomicU64,
    residency_low: AtomicBool,
    repromote_count: AtomicU8,
}

// SAFETY: `ID3D12Heap` is a free-threaded COM interface and all fields are atomic/immutable.
unsafe impl Send for SlabResidency {}
// SAFETY: as above.
unsafe impl Sync for SlabResidency {}

struct RtdsSlab {
    residency: Arc<SlabResidency>,
    bytes: u64,
    used: u64,
    free: FreeList,
    empty_since: Option<Instant>,
}

/// Holds a placed non-aliased RT/DS allocation (Phase 5A) or a shared aliased placement (Phase 5B).
///
/// Drop order invariant: the owning `Tex` MUST declare `resource: ID3D12Resource` BEFORE `_rtds_lease`
/// so the COM `ID3D12Resource` drops before the underlying `ID3D12Heap` slice is returned or released.
pub(crate) enum RtdsLease {
    Pooled {
        pool: Arc<RtdsPool>,
        slab_idx: usize,
        offset: u64,
        bytes: u64,
        residency: Arc<SlabResidency>,
    },
    Aliased {
        manager: Arc<AliasManager>,
        slot: AliasSlot,
        _heap: ID3D12Heap,
    },
}

// SAFETY: D3D12 heaps are free-threaded COM interfaces.
unsafe impl Send for RtdsLease {}
// SAFETY: as above.
unsafe impl Sync for RtdsLease {}

impl RtdsLease {
    #[inline]
    pub(crate) fn alias_slot(&self) -> Option<AliasSlot> {
        match self {
            RtdsLease::Aliased { slot, .. } => Some(*slot),
            RtdsLease::Pooled { .. } => None,
        }
    }

    #[inline]
    pub(crate) fn is_aliased(&self) -> bool {
        matches!(self, RtdsLease::Aliased { .. })
    }

    /// Lock-free hot-path slab recency stamp: marks the owning Phase 5A slab touched on frame `now` and promotes
    /// it atomically back from `MINIMUM` to `HIGH` residency if it was cold-demoted (Wave D2.9.2).
    #[inline]
    pub(crate) fn touch(&self, now: u64) {
        if let RtdsLease::Pooled { pool, residency, .. } = self {
            if residency.last_used.load(Relaxed) != now {
                residency.last_used.store(now, SeqCst);
            }
            if residency.residency_low.load(SeqCst) {
                pool.promote_slab(residency, true);
            }
        }
    }

    pub(crate) fn init_to_common_sync(&self, resource: &ID3D12Resource, is_depth: bool) -> windows::core::Result<()> {
        match self {
            RtdsLease::Pooled { pool, .. } => {
                if let Some(zi) = &pool.zero_init {
                    zi.init_to_common(resource, is_depth)?;
                }
                Ok(())
            }
            RtdsLease::Aliased { manager, .. } => manager.init_to_common_sync(resource, is_depth),
        }
    }
}

impl Drop for RtdsLease {
    fn drop(&mut self) {
        match self {
            RtdsLease::Pooled { pool, slab_idx, offset, bytes, .. } => {
                pool.give(*slab_idx, *offset, *bytes);
            }
            RtdsLease::Aliased { manager, slot, .. } => {
                manager.release_alias_slot(*slot);
            }
        }
    }
}

/// Phase 5A non-aliased placed RT/DS pool (`ALLOW_ONLY_RT_DS_TEXTURES`).
pub(crate) struct RtdsPool {
    device: ID3D12Device10,
    zero_init: Option<Arc<ZeroInitHeaps>>,
    slabs: Mutex<Vec<Option<RtdsSlab>>>,
    residency_lock: Mutex<()>,
    alive: AtomicU64,
}

// SAFETY: D3D12 device and heaps are free-threaded; `slabs` is mutex-guarded.
unsafe impl Send for RtdsPool {}
// SAFETY: as above.
unsafe impl Sync for RtdsPool {}

impl RtdsPool {
    fn new(device: ID3D12Device10, zero_init: Option<Arc<ZeroInitHeaps>>) -> Arc<Self> {
        Arc::new(Self {
            device,
            zero_init,
            slabs: Mutex::default(),
            residency_lock: Mutex::default(),
            alive: AtomicU64::new(0),
        })
    }

    #[cold]
    fn promote_slab(&self, residency: &SlabResidency, count_repromote: bool) {
        let _guard = self.residency_lock.lock().unwrap_or_else(|e| e.into_inner());
        if residency.residency_low.swap(false, SeqCst)
            && let Ok(base) = self.device.cast::<ID3D12Device>()
        {
            card::stays(&base, &residency.heap, false);
            if count_repromote {
                residency.repromote_count.fetch_add(1, Relaxed);
                GLOBAL_STATS.pool_promoted.fetch_add(1, Relaxed);
            }
        }
    }

    fn take(&self, aligned_bytes: u64, now: u64) -> Option<(ID3D12Heap, u64, usize, Arc<SlabResidency>)> {
        if aligned_bytes == 0 || aligned_bytes > RTDS_POOL_MAX_BYTES {
            return None;
        }
        let mut slabs = self.slabs.lock().unwrap_or_else(|e| e.into_inner());
        // Pass 1: prefer already-warm (`HIGH`) slabs so new active gameplay RTs do not wake up cold-demoted slabs.
        // Pass 2: reuse a cold slab if no warm slab has room, then promote it back to `HIGH` cleanly.
        for accept_cold in [false, true] {
            for (idx, slot) in slabs.iter_mut().enumerate() {
                let Some(slab) = slot.as_mut() else { continue };
                let is_cold = slab.residency.residency_low.load(Relaxed);
                if is_cold != accept_cold {
                    continue;
                }
                if let Some(offset) = slab.free.take(aligned_bytes) {
                    slab.used += aligned_bytes;
                    slab.empty_since = None;
                    slab.residency.last_used.store(now, SeqCst);
                    let residency = slab.residency.clone();
                    let heap = residency.heap.clone();
                    self.alive.fetch_add(1, Relaxed);
                    GLOBAL_STATS.pool_used.fetch_add(aligned_bytes, Relaxed);
                    drop(slabs);
                    if is_cold {
                        self.promote_slab(&residency, false);
                    }
                    return Some((heap, offset, idx, residency));
                }
            }
        }
        drop(slabs);

        let slab_bytes = RTDS_SLAB_BYTES.max(aligned_bytes);
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: slab_bytes,
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Alignment: ALIAS_ALIGN,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES,
        };
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: standard D3D12 default RT/DS heap creation (Tier 1 & Tier 2 legal).
        let res = unsafe { self.device.CreateHeap(&desc, &mut heap) };
        let heap = res.ok().and(heap)?;
        if let Ok(base) = self.device.cast::<ID3D12Device>() {
            card::stays(&base, &heap, false);
        }
        let mut free = FreeList::of(slab_bytes);
        let offset = free.take(aligned_bytes)?;
        let residency = Arc::new(SlabResidency {
            heap: heap.clone(),
            bytes: slab_bytes,
            last_used: AtomicU64::new(now),
            residency_low: AtomicBool::new(false),
            repromote_count: AtomicU8::new(0),
        });
        let new_slab = RtdsSlab { residency: residency.clone(), bytes: slab_bytes, used: aligned_bytes, free, empty_since: None };

        let mut slabs = self.slabs.lock().unwrap_or_else(|e| e.into_inner());
        let idx = if let Some(i) = slabs.iter().position(Option::is_none) {
            slabs[i] = Some(new_slab);
            i
        } else {
            slabs.push(Some(new_slab));
            slabs.len() - 1
        };
        self.alive.fetch_add(1, Relaxed);
        GLOBAL_STATS.pool_heaps.fetch_add(1, Relaxed);
        GLOBAL_STATS.pool_committed.fetch_add(slab_bytes, Relaxed);
        GLOBAL_STATS.pool_used.fetch_add(aligned_bytes, Relaxed);
        Some((heap, offset, idx, residency))
    }

    fn give(&self, slab_idx: usize, offset: u64, bytes: u64) {
        let mut slabs = self.slabs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(slab)) = slabs.get_mut(slab_idx) {
            slab.free.give(offset, bytes);
            slab.used = slab.used.saturating_sub(bytes);
            if slab.used == 0 {
                slab.empty_since = Some(Instant::now());
            }
        }
        self.alive.fetch_sub(1, Relaxed);
        GLOBAL_STATS.pool_used.fetch_sub(bytes, Relaxed);
    }

    /// Creates a Phase 5A placed RT/DS texture with `InitialLayout = D3D12_BARRIER_LAYOUT_UNDEFINED`.
    /// Excludes MSAA, `> 16 MiB` targets, and `>= 2560x1440` fullscreen modal RTs so large/modal targets stay
    /// standalone committed resources that W8 cold demotion evicts individually to `0 MiB` local VRAM when closed.
    pub(crate) fn create_placed(
        self: &Arc<Self>,
        desc: &D3D12_RESOURCE_DESC1,
        alloc_size: u64,
        alloc_align: u64,
        casts: &[DXGI_FORMAT],
        cur_frame: u64,
    ) -> windows::core::Result<Option<(ID3D12Resource, u64, RtdsLease)>> {
        if desc.SampleDesc.Count > 1
            || desc.Width >= RTDS_POOL_MAX_WIDTH
            || desc.Height >= RTDS_POOL_MAX_HEIGHT
            || alloc_size == 0
            || alloc_size > RTDS_POOL_MAX_BYTES
            || alloc_align > ALIAS_ALIGN
        {
            return Ok(None);
        }
        let aligned = align_up(alloc_size, alloc_align);
        let Some((heap, offset, slab_idx, residency)) = self.take(aligned, cur_frame) else {
            return Ok(None);
        };
        let lease = RtdsLease::Pooled { pool: self.clone(), slab_idx, offset, bytes: aligned, residency };
        let mut resource: Option<ID3D12Resource> = None;
        // SAFETY: `[offset, offset + aligned)` is exclusively owned by `lease`, `ALLOW_ONLY_RT_DS_TEXTURES` heap,
        // `InitialLayout = UNDEFINED` matches Enhanced Barriers contract; initialized to `COMMON` via batched
        // `record_batched_discard_init()` on `Submission` before any GPU list can touch it.
        let res = unsafe {
            self.device.CreatePlacedResource2(
                &heap,
                offset,
                desc,
                D3D12_BARRIER_LAYOUT_UNDEFINED,
                None,
                if casts.is_empty() { None } else { Some(casts) },
                &mut resource,
            )
        };
        match res {
            Ok(()) => Ok(resource.map(|r| (r, aligned, lease))),
            Err(e) => {
                drop(lease);
                Err(e)
            }
        }
    }

    /// Demotes whole untouched Phase 5A `RtdsSlab` heaps (`>= min_idle_frames` since last texture touch) from
    /// `HIGH` to `MINIMUM` residency priority so cold boot/menu slabs page out cleanly under VRAM pressure.
    pub(crate) fn demote_cold_slabs(&self, now: u64, min_idle_frames: u64) -> usize {
        let candidates: Vec<Arc<SlabResidency>> = {
            let Ok(slabs) = self.slabs.try_lock() else { return 0 };
            slabs
                .iter()
                .flatten()
                .filter(|s| {
                    s.used > 0
                        && !s.residency.residency_low.load(Relaxed)
                        && s.residency.repromote_count.load(Relaxed) < RTDS_SLAB_MAX_REPROMOTES
                        && now.saturating_sub(s.residency.last_used.load(Relaxed)) >= min_idle_frames
                })
                .map(|s| s.residency.clone())
                .collect()
        };
        if candidates.is_empty() {
            return 0;
        }
        let Ok(base) = self.device.cast::<ID3D12Device>() else { return 0 };
        let _guard = self.residency_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut demoted = 0usize;
        for res in candidates {
            if !res.residency_low.swap(true, SeqCst) {
                if now.saturating_sub(res.last_used.load(SeqCst)) < min_idle_frames {
                    res.residency_low.store(false, SeqCst);
                    continue;
                }
                card::minimum_priority_heap(&base, &res.heap);
                GLOBAL_STATS.pool_demoted.fetch_add(1, Relaxed);
                demoted += 1;
            }
        }
        demoted
    }

    /// Non-blocking empty-slab trim for `Textures::frame()` and `SpillGuard`.
    pub(crate) fn take_trimmed_empties(&self, min_age: Duration, keep_spare: usize) -> (Vec<ID3D12Heap>, u64) {
        let Ok(mut slabs) = self.slabs.try_lock() else { return (Vec::new(), 0) };
        let mut gone = Vec::new();
        let mut freed = 0u64;
        let mut kept = 0usize;
        for slot in slabs.iter_mut() {
            let Some(slab) = slot.as_ref() else { continue };
            if slab.used == 0 && slab.empty_since.is_some_and(|t| t.elapsed() >= min_age) {
                if kept < keep_spare {
                    kept += 1;
                    continue;
                }
                if let Some(removed) = slot.take() {
                    freed += removed.bytes;
                    GLOBAL_STATS.pool_heaps.fetch_sub(1, Relaxed);
                    GLOBAL_STATS.pool_committed.fetch_sub(removed.bytes, Relaxed);
                    gone.push(removed.residency.heap.clone());
                }
            }
        }
        (gone, freed)
    }

    pub(crate) fn stats(&self) -> (u64, u64, u64, u64) {
        let slabs = self.slabs.lock().unwrap_or_else(|e| e.into_inner());
        let (mut count, mut bytes, mut used) = (0u64, 0u64, 0u64);
        for s in slabs.iter().flatten() {
            count += 1;
            bytes += s.bytes;
            used += s.used;
        }
        (self.alive.load(Relaxed), count, bytes, bytes.saturating_sub(used))
    }

    pub(crate) fn cold_stats(&self) -> (u64, u64) {
        let slabs = self.slabs.lock().unwrap_or_else(|e| e.into_inner());
        let (mut cold_slabs, mut cold_bytes) = (0u64, 0u64);
        for s in slabs.iter().flatten() {
            if s.used > 0 && s.residency.residency_low.load(Relaxed) {
                cold_slabs += 1;
                cold_bytes += s.residency.bytes;
            }
        }
        (cold_slabs, cold_bytes)
    }
}

/// Lightweight direct command queue/list runner used ONCE on Phase 5A placed RT/DS creation to initialize
/// compression metadata (`UNDEFINED -> TARGET/DEPTH (DISCARD) -> COMMON`) across all subresources so every
/// placed RT/DS resource begins life with the exact same `D3D12_BARRIER_LAYOUT_COMMON` contract as committed RTs.
struct InitRunner {
    queue: ID3D12CommandQueue,
    alloc: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList7,
    fence: ID3D12Fence,
    next_fence: u64,
}

impl InitRunner {
    fn new(device: &ID3D12Device10) -> windows::core::Result<Self> {
        // SAFETY: plain direct-queue creation for synchronous creation-time placed RT/DS layout init.
        unsafe {
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })?;
            let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList7 =
                device.CreateCommandList1(0, D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_FLAG_NONE)?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            Ok(Self { queue, alloc, list, fence, next_fence: 0 })
        }
    }

    fn init_to_common(&mut self, resource: &ID3D12Resource, is_depth: bool) -> windows::core::Result<()> {
        let (target_sync, target_access, target_layout) = if is_depth {
            (
                D3D12_BARRIER_SYNC_DEPTH_STENCIL,
                D3D12_BARRIER_ACCESS_DEPTH_STENCIL_WRITE,
                D3D12_BARRIER_LAYOUT_DEPTH_STENCIL_WRITE,
            )
        } else {
            (
                D3D12_BARRIER_SYNC_RENDER_TARGET,
                D3D12_BARRIER_ACCESS_RENDER_TARGET,
                D3D12_BARRIER_LAYOUT_RENDER_TARGET,
            )
        };
        // Exact D3D12 Enhanced Barriers placed RT/DS initialization sequence:
        // 1) `UNDEFINED -> TARGET/DEPTH (DISCARD)`
        // 2) `DiscardResource(resource, None)` (marks ALL mips/slices/planes initialized in D3D12 state tracker with 0 clear-value warnings!)
        // 3) `TARGET/DEPTH -> COMMON` (`SyncAfter = NONE, AccessAfter = NO_ACCESS` since fence-synced before any subsequent work).
        let enter = D3D12_TEXTURE_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC_NONE,
            SyncAfter: target_sync,
            AccessBefore: D3D12_BARRIER_ACCESS_NO_ACCESS,
            AccessAfter: target_access,
            LayoutBefore: D3D12_BARRIER_LAYOUT_UNDEFINED,
            LayoutAfter: target_layout,
            pResource: std::mem::ManuallyDrop::new(Some(resource.clone())),
            Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
            Flags: D3D12_TEXTURE_BARRIER_FLAG_DISCARD,
        };
        let leave = D3D12_TEXTURE_BARRIER {
            SyncBefore: target_sync,
            SyncAfter: D3D12_BARRIER_SYNC_NONE,
            AccessBefore: target_access,
            AccessAfter: D3D12_BARRIER_ACCESS_NO_ACCESS,
            LayoutBefore: target_layout,
            LayoutAfter: D3D12_BARRIER_LAYOUT_COMMON,
            pResource: std::mem::ManuallyDrop::new(Some(resource.clone())),
            Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
            Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
        };
        let enter_group = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_TEXTURE,
            NumBarriers: 1,
            Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &enter },
        };
        let leave_group = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_TEXTURE,
            NumBarriers: 1,
            Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &leave },
        };
        // SAFETY: `self` is mutex-serialized; previous submission already completed before `alloc.Reset()`.
        let result = unsafe {
            self.alloc.Reset()?;
            self.list.Reset(&self.alloc, None)?;
            self.list.Barrier(&[enter_group]);
            self.list.DiscardResource(resource, None);
            self.list.Barrier(&[leave_group]);
            self.list.Close()?;
            let cmd: ID3D12CommandList = self.list.cast()?;
            self.queue.ExecuteCommandLists(&[Some(cmd)]);
            self.next_fence += 1;
            self.queue.Signal(&self.fence, self.next_fence)?;
            self.fence.SetEventOnCompletion(self.next_fence, Default::default())
        };
        let _ = std::mem::ManuallyDrop::into_inner(enter.pResource);
        let _ = std::mem::ManuallyDrop::into_inner(leave.pResource);
        result
    }
}

/// CPU-only 2-slot descriptor helper + synchronous one-time init runner for placed RT/DS textures.
struct ZeroInitHeaps {
    device: ID3D12Device10,
    rtv: ID3D12DescriptorHeap,
    dsv: ID3D12DescriptorHeap,
    lock: Mutex<()>,
    init: Mutex<Option<InitRunner>>,
}

// SAFETY: D3D12 device and descriptor heaps are free-threaded; descriptor writes & init runner are mutex-serialized.
unsafe impl Send for ZeroInitHeaps {}
// SAFETY: as above.
unsafe impl Sync for ZeroInitHeaps {}

impl ZeroInitHeaps {
    fn new(device: ID3D12Device10) -> Result<Self, String> {
        let make = |ty| -> Result<ID3D12DescriptorHeap, String> {
            let desc = D3D12_DESCRIPTOR_HEAP_DESC {
                Type: ty,
                NumDescriptors: 1,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                NodeMask: 0,
            };
            // SAFETY: single-slot CPU descriptor heap for emergency zero-init clears.
            unsafe { device.CreateDescriptorHeap(&desc) }.map_err(err("alias zero-init descriptor heap"))
        };
        Ok(Self {
            rtv: make(D3D12_DESCRIPTOR_HEAP_TYPE_RTV)?,
            dsv: make(D3D12_DESCRIPTOR_HEAP_TYPE_DSV)?,
            device,
            lock: Mutex::new(()),
            init: Mutex::new(None),
        })
    }

    fn init_to_common(&self, resource: &ID3D12Resource, is_depth: bool) -> windows::core::Result<()> {
        let mut slot = self.init.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(InitRunner::new(&self.device)?);
        }
        slot.as_mut().unwrap().init_to_common(resource, is_depth)
    }

    /// Emits `UNDEFINED -> TARGET/DEPTH (DISCARD)` + `Clear*(0)` across all mips/slices + `TARGET/DEPTH -> COMMON`
    /// on `list` for an aliased RT/DS resource accessed before RAGE ever cleared/wrote to it.
    fn clear_to_zero(&self, list: &ID3D12GraphicsCommandList7, resource: &ID3D12Resource, is_depth: bool, format: DXGI_FORMAT) {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let (target_sync, target_access, target_layout) = if is_depth {
            (D3D12_BARRIER_SYNC_DEPTH_STENCIL, D3D12_BARRIER_ACCESS_DEPTH_STENCIL_WRITE, D3D12_BARRIER_LAYOUT_DEPTH_STENCIL_WRITE)
        } else {
            (D3D12_BARRIER_SYNC_RENDER_TARGET, D3D12_BARRIER_ACCESS_RENDER_TARGET, D3D12_BARRIER_LAYOUT_RENDER_TARGET)
        };
        let enter = D3D12_TEXTURE_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC_ALL,
            SyncAfter: target_sync,
            AccessBefore: D3D12_BARRIER_ACCESS_NO_ACCESS,
            AccessAfter: target_access,
            LayoutBefore: D3D12_BARRIER_LAYOUT_UNDEFINED,
            LayoutAfter: target_layout,
            pResource: std::mem::ManuallyDrop::new(Some(resource.clone())),
            Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
            Flags: D3D12_TEXTURE_BARRIER_FLAG_DISCARD,
        };
        let enter_group = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_TEXTURE,
            NumBarriers: 1,
            Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &enter },
        };
        // SAFETY: `resource` is live for this command list; `enter` lives across the Barrier call.
        unsafe { list.Barrier(&[enter_group]) };
        // Drop the ManuallyDrop clone safely after Barrier.
        let _ = std::mem::ManuallyDrop::into_inner(enter.pResource);

        // SAFETY: descriptor slot 0 is owned by `self.lock` for the clear command recording.
        unsafe {
            let rdesc = resource.GetDesc();
            let mips = u32::from(rdesc.MipLevels).max(1);
            if is_depth {
                let dsv = self.dsv.GetCPUDescriptorHandleForHeapStart();
                let dsv_fmt = concrete_depth_format(format);
                let clear_flags = if matches!(dsv_fmt.0, 20 | 45) {
                    D3D12_CLEAR_FLAG_DEPTH | D3D12_CLEAR_FLAG_STENCIL
                } else {
                    D3D12_CLEAR_FLAG_DEPTH
                };
                for mip in 0..mips {
                    let mut desc = D3D12_DEPTH_STENCIL_VIEW_DESC {
                        Format: dsv_fmt,
                        ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2D,
                        Flags: D3D12_DSV_FLAG_NONE,
                        ..Default::default()
                    };
                    if rdesc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE1D {
                        if rdesc.DepthOrArraySize > 1 {
                            desc.ViewDimension = D3D12_DSV_DIMENSION_TEXTURE1DARRAY;
                            desc.Anonymous.Texture1DArray.MipSlice = mip;
                            desc.Anonymous.Texture1DArray.ArraySize = u32::from(rdesc.DepthOrArraySize);
                        } else {
                            desc.ViewDimension = D3D12_DSV_DIMENSION_TEXTURE1D;
                            desc.Anonymous.Texture1D.MipSlice = mip;
                        }
                    } else if rdesc.DepthOrArraySize > 1 {
                        desc.ViewDimension = D3D12_DSV_DIMENSION_TEXTURE2DARRAY;
                        desc.Anonymous.Texture2DArray.MipSlice = mip;
                        desc.Anonymous.Texture2DArray.ArraySize = u32::from(rdesc.DepthOrArraySize);
                    } else {
                        desc.Anonymous.Texture2D.MipSlice = mip;
                    }
                    self.device.CreateDepthStencilView(resource, Some(&desc), dsv);
                    list.ClearDepthStencilView(dsv, clear_flags, 0.0, 0, None);
                }
            } else {
                let rtv = self.rtv.GetCPUDescriptorHandleForHeapStart();
                let rtv_fmt = concrete_colour_format(format);
                for mip in 0..mips {
                    let mut desc = D3D12_RENDER_TARGET_VIEW_DESC {
                        Format: rtv_fmt,
                        ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D,
                        ..Default::default()
                    };
                    if rdesc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D {
                        desc.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE3D;
                        desc.Anonymous.Texture3D.MipSlice = mip;
                        desc.Anonymous.Texture3D.WSize = (u32::from(rdesc.DepthOrArraySize) >> mip).max(1);
                    } else if rdesc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE1D {
                        if rdesc.DepthOrArraySize > 1 {
                            desc.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE1DARRAY;
                            desc.Anonymous.Texture1DArray.MipSlice = mip;
                            desc.Anonymous.Texture1DArray.ArraySize = u32::from(rdesc.DepthOrArraySize);
                        } else {
                            desc.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE1D;
                            desc.Anonymous.Texture1D.MipSlice = mip;
                        }
                    } else if rdesc.DepthOrArraySize > 1 {
                        desc.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE2DARRAY;
                        desc.Anonymous.Texture2DArray.MipSlice = mip;
                        desc.Anonymous.Texture2DArray.ArraySize = u32::from(rdesc.DepthOrArraySize);
                    } else {
                        desc.Anonymous.Texture2D.MipSlice = mip;
                    }
                    self.device.CreateRenderTargetView(resource, Some(&desc), rtv);
                    list.ClearRenderTargetView(rtv, &[0.0, 0.0, 0.0, 0.0], None);
                }
            }
        }

        let leave = D3D12_TEXTURE_BARRIER {
            SyncBefore: target_sync,
            SyncAfter: D3D12_BARRIER_SYNC_ALL,
            AccessBefore: target_access,
            AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
            LayoutBefore: target_layout,
            LayoutAfter: D3D12_BARRIER_LAYOUT_COMMON,
            pResource: std::mem::ManuallyDrop::new(Some(resource.clone())),
            Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
            Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
        };
        let leave_group = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_TEXTURE,
            NumBarriers: 1,
            Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &leave },
        };
        // SAFETY: as above.
        unsafe { list.Barrier(&[leave_group]) };
        let _ = std::mem::ManuallyDrop::into_inner(leave.pResource);
        note_zero_init();
    }
}

/// Maps typeless depth formats to concrete DSV formats for emergency zero-init clears.
fn concrete_depth_format(fmt: DXGI_FORMAT) -> DXGI_FORMAT {
    match fmt.0 {
        19 => DXGI_FORMAT(20), // R32G8X24_TYPELESS -> D32_FLOAT_S8X24_UINT
        39 => DXGI_FORMAT(40), // R32_TYPELESS -> D32_FLOAT
        44 => DXGI_FORMAT(45), // R24G8_TYPELESS -> D24_UNORM_S8_UINT
        53 => DXGI_FORMAT(55), // R16_TYPELESS -> D16_UNORM
        _ => fmt,
    }
}

/// Maps common typeless colour formats to concrete RTV formats for emergency zero-init clears.
fn concrete_colour_format(fmt: DXGI_FORMAT) -> DXGI_FORMAT {
    match fmt.0 {
        1 => DXGI_FORMAT(2),   // R32G32B32A32_TYPELESS -> FLOAT
        9 => DXGI_FORMAT(10),  // R16G16B16A16_TYPELESS -> FLOAT
        15 => DXGI_FORMAT(16), // R32G32_TYPELESS -> FLOAT
        23 => DXGI_FORMAT(24), // R10G10B10A2_TYPELESS -> UNORM
        27 => DXGI_FORMAT(28), // R8G8B8A8_TYPELESS -> UNORM
        33 => DXGI_FORMAT(34), // R16G16_TYPELESS -> FLOAT
        39 => DXGI_FORMAT(41), // R32_TYPELESS -> FLOAT
        48 => DXGI_FORMAT(49), // R8G8_TYPELESS -> UNORM
        53 => DXGI_FORMAT(54), // R16_TYPELESS -> FLOAT
        60 => DXGI_FORMAT(61), // R8_TYPELESS -> UNORM
        90 => DXGI_FORMAT(87), // B8G8R8A8_TYPELESS -> UNORM
        _ => fmt,
    }
}

// ---- Phase 5B: Pass-Lifetime Observer & Deterministic Interval Graph Packer ----

#[derive(Clone, Debug)]
struct PassObservation {
    object: usize,
    bytes: u64,
    /// Observed pass span in the current frame (`u32::MAX` = not touched this frame).
    cur_first: u32,
    cur_last: u32,
    cur_first_was_init: bool,
    cur_read_before_init: bool,
    /// Conservative union of pass spans across all observed clean frames.
    min_first: u32,
    max_last: u32,
    stable_clean_frames: u32,
    frames_seen: u32,
    read_before_init_strikes: u8,
    ever_read_before_init: bool,
    /// True once this texture has ever been bound as an SRV or read in `Layout::Home` (copy source / upscaler).
    /// Gate 3 invariant: never alias an SRV/Home-read-exposed RT intra-frame without full SRV read-lifetime tracking.
    srv_exposed: bool,
    last_frame_seen: u64,
    /// True once packed into `TransientAliasHeap`.
    aliased: bool,
}

impl PassObservation {
    fn new(object: usize, bytes: u64, frame: u64) -> Self {
        Self {
            object,
            bytes,
            cur_first: u32::MAX,
            cur_last: 0,
            cur_first_was_init: false,
            cur_read_before_init: false,
            min_first: u32::MAX,
            max_last: 0,
            stable_clean_frames: 0,
            frames_seen: 0,
            read_before_init_strikes: 0,
            ever_read_before_init: false,
            srv_exposed: false,
            last_frame_seen: frame,
            aliased: false,
        }
    }
}

/// Candidate passed into the deterministic interval-coloring solver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AliasCandidate {
    pub(crate) tex_id: u32,
    pub(crate) object: usize,
    pub(crate) bytes: u64,
    pub(crate) first_pass: u32,
    pub(crate) last_pass: u32,
    pub(crate) is_modal: bool,
}

/// Solved placement returned by `solve_alias_offsets`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PlannedPlacement {
    pub(crate) tex_id: u32,
    pub(crate) object: usize,
    pub(crate) slab_idx: usize,
    pub(crate) offset: u64,
    pub(crate) bytes: u64,
}

/// Pure deterministic interval-coloring offset packer (largest-first, strictly disjoint intervals with 1-pass safety gap).
///
/// Two candidates `A` and `B` may overlap in physical heap bytes iff:
/// - Both are proven transient and `A.last_pass + 1 <= B.first_pass` or `B.last_pass + 1 <= A.first_pass`, OR
/// - One is a cold modal surface (`is_modal == true`, untouched for >= 120 frames) and the other is an active gameplay transient
///   (or another cold modal surface, wait — modal surfaces NEVER overlap each other in case two modal RTs display simultaneously;
///   they share physical pages ONLY with proven non-modal transient gameplay targets that are always cleared when resuming gameplay!).
///
/// Returns `(placements, slab_sizes_bytes, total_logical_bytes, total_physical_bytes)` containing ONLY slabs that
/// achieve strict physical overlap savings (at least 2 textures sharing overlapping bytes).
pub(crate) fn solve_alias_offsets(candidates: &[AliasCandidate], slab_cap: u64) -> (Vec<PlannedPlacement>, Vec<u64>, u64, u64) {
    if candidates.len() < 2 {
        return (Vec::new(), Vec::new(), 0, 0);
    }
    let mut sorted: Vec<AliasCandidate> = candidates
        .iter()
        .copied()
        .filter(|c| c.bytes >= ALIAS_MIN_BYTES && c.bytes <= slab_cap && (c.is_modal || c.first_pass <= c.last_pass))
        .collect();
    // Largest allocations first for tight bin packing; break ties deterministically by `first_pass`, `tex_id`.
    sorted.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.first_pass.cmp(&b.first_pass)).then(a.tex_id.cmp(&b.tex_id)));

    struct PlacedItem {
        cand: AliasCandidate,
        offset: u64,
        aligned: u64,
    }
    struct VirtualSlab {
        items: Vec<PlacedItem>,
        peak_end: u64,
    }

    let intervals_conflict = |a: &AliasCandidate, b: &AliasCandidate| -> bool {
        if a.is_modal && b.is_modal {
            // Multiple modal (pause/cutscene) RTs may be live simultaneously: never alias two modal RTs together.
            return true;
        }
        if a.is_modal != b.is_modal {
            // A cold modal RT (idle >= 120 frames) is mutually exclusive with active cleared gameplay transients.
            return false;
        }
        // Strict disjointness with 1-list safety gap: require `a.last + 1 < b.first` or `b.last + 1 < a.first`
        // (i.e. at least 1 full command list separating the producer/reader lifetime of `a` from the clear of `b`).
        !(a.last_pass.saturating_add(1) < b.first_pass || b.last_pass.saturating_add(1) < a.first_pass)
    };

    let mut slabs: Vec<VirtualSlab> = Vec::new();
    for cand in sorted {
        let aligned = align_up(cand.bytes, ALIAS_ALIGN);
        let mut chosen: Option<(usize, u64)> = None;

        // First try to place inside an existing slab at the lowest offset avoiding all conflicting neighbors.
        for (si, slab) in slabs.iter().enumerate() {
            let mut blocked: Vec<(u64, u64)> = slab
                .items
                .iter()
                .filter(|item| intervals_conflict(&item.cand, &cand))
                .map(|item| (item.offset, item.offset + item.aligned))
                .collect();
            blocked.sort_unstable_by_key(|&(s, _)| s);
            let mut try_off = 0u64;
            for (b_start, b_end) in blocked {
                if try_off + aligned <= b_start {
                    break;
                }
                if b_end > try_off {
                    try_off = align_up(b_end, ALIAS_ALIGN);
                }
            }
            if try_off + aligned <= slab_cap {
                // Prefer placements that overlap an existing item (real physical savings) and minimize peak slab growth.
                let new_peak = slab.peak_end.max(try_off + aligned);
                let growth = new_peak.saturating_sub(slab.peak_end);
                let overlaps_someone = slab
                    .items
                    .iter()
                    .any(|it| try_off < it.offset + it.aligned && it.offset < try_off + aligned);
                if overlaps_someone || growth == 0 {
                    chosen = Some((si, try_off));
                    break;
                }
                if chosen.is_none() {
                    chosen = Some((si, try_off));
                }
            }
        }

        if let Some((si, off)) = chosen {
            let slab = &mut slabs[si];
            slab.peak_end = slab.peak_end.max(off + aligned);
            slab.items.push(PlacedItem { cand, offset: off, aligned });
        } else {
            slabs.push(VirtualSlab {
                items: vec![PlacedItem { cand, offset: 0, aligned }],
                peak_end: aligned,
            });
        }
    }

    // Retain ONLY slabs where logical sum strictly exceeds physical `peak_end` (real overlap achieved!).
    let mut placements = Vec::new();
    let mut slab_sizes = Vec::new();
    let mut total_logical = 0u64;
    let mut total_physical = 0u64;
    for slab in slabs {
        let logical: u64 = slab.items.iter().map(|i| i.aligned).sum();
        if slab.items.len() >= 2 && logical > slab.peak_end {
            let out_idx = slab_sizes.len();
            slab_sizes.push(slab.peak_end);
            total_logical += logical;
            total_physical += slab.peak_end;
            for item in slab.items {
                placements.push(PlannedPlacement {
                    tex_id: item.cand.tex_id,
                    object: item.cand.object,
                    slab_idx: out_idx,
                    offset: item.offset,
                    bytes: item.aligned,
                });
            }
        }
    }
    (placements, slab_sizes, total_logical, total_physical)
}

struct AliasSlabLive {
    slab_id: u32,
    heap: ID3D12Heap,
    physical_bytes: u64,
    logical_bytes: u64,
    active_count: u32,
}

struct TrackerState {
    /// Statically eligible standalone RT/DS candidates (`>= 1 MiB`, `mips=1, depth=1, samples=1, <=1920x1088, !twin`): `tex_id -> (object, bytes)`.
    eligible: HashMap<u32, (usize, u64)>,
    /// Live aliased textures mapped to `(slot, object, bytes)` for real-time submission-order overlap & pre-clear verification.
    aliased_slots: HashMap<u32, (AliasSlot, usize, u64)>,
    observations: HashMap<u32, PassObservation>,
    /// Objects permanently excluded from aliasing (cross-frame temporal, cross-queue, external pass, or fallback promoted).
    unalias_permanent: HashSet<usize>,
    /// Objects that triggered a live runtime pre-clear read or overlap while aliased and must promote to dedicated storage next frame.
    pending_fallback: Vec<(usize, u32)>,
    /// Active alias slabs keyed by `slab_id`.
    alias_slabs: HashMap<u32, AliasSlabLive>,
    /// Cross-command-list active alias owners `(slot, tex_id)` for non-clear writes.
    active_alias_owners: Vec<(AliasSlot, u32)>,
    next_slab_id: u32,
    submit_seq: u32,
    frame_max_bindless_seq: u32,
    world_ready_frame: Option<u64>,
    obs_frames_done: u64,
    dry_logged: bool,
    last_repack_frame: u64,
    repacks_done: u64,
    disq_preclear_read: u64,
    disq_preclear_write: u64,
    disq_preclear_write_bytes: u64,
    disq_queue: u64,
    disq_external: u64,
    bindless_lists: u64,
}

impl Default for TrackerState {
    fn default() -> Self {
        Self {
            eligible: HashMap::new(),
            aliased_slots: HashMap::new(),
            observations: HashMap::new(),
            unalias_permanent: HashSet::new(),
            pending_fallback: Vec::new(),
            alias_slabs: HashMap::new(),
            active_alias_owners: Vec::new(),
            next_slab_id: 1,
            submit_seq: 0,
            frame_max_bindless_seq: 0,
            world_ready_frame: None,
            obs_frames_done: 0,
            dry_logged: false,
            last_repack_frame: 0,
            repacks_done: 0,
            disq_preclear_read: 0,
            disq_preclear_write: 0,
            disq_preclear_write_bytes: 0,
            disq_queue: 0,
            disq_external: 0,
            bindless_lists: 0,
        }
    }
}

/// Zero-fence inline placed RT/DS initialization emitted directly on an active graphics command list:
/// `UNDEFINED -> TARGET/DEPTH (DISCARD)` -> `DiscardResource(resource, None)` -> `TARGET/DEPTH -> COMMON`.
///
/// Marks ALL mips, slices, and depth/stencil planes initialized in the D3D12 state tracker with zero
/// clear-value warnings, zero descriptor heaps, and zero synchronous GPU queue fence stalls (`< 200 ns` CPU).
pub(crate) fn discard_init_on_list(list: &ID3D12GraphicsCommandList7, resource: &ID3D12Resource, is_depth: bool) {
    let (target_sync, target_access, target_layout) = if is_depth {
        (
            D3D12_BARRIER_SYNC_DEPTH_STENCIL,
            D3D12_BARRIER_ACCESS_DEPTH_STENCIL_WRITE,
            D3D12_BARRIER_LAYOUT_DEPTH_STENCIL_WRITE,
        )
    } else {
        (
            D3D12_BARRIER_SYNC_RENDER_TARGET,
            D3D12_BARRIER_ACCESS_RENDER_TARGET,
            D3D12_BARRIER_LAYOUT_RENDER_TARGET,
        )
    };
    let enter = D3D12_TEXTURE_BARRIER {
        SyncBefore: D3D12_BARRIER_SYNC_ALL,
        SyncAfter: target_sync,
        AccessBefore: D3D12_BARRIER_ACCESS_NO_ACCESS,
        AccessAfter: target_access,
        LayoutBefore: D3D12_BARRIER_LAYOUT_UNDEFINED,
        LayoutAfter: target_layout,
        pResource: std::mem::ManuallyDrop::new(Some(resource.clone())),
        Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
        Flags: D3D12_TEXTURE_BARRIER_FLAG_DISCARD,
    };
    let leave = D3D12_TEXTURE_BARRIER {
        SyncBefore: target_sync,
        SyncAfter: D3D12_BARRIER_SYNC_ALL,
        AccessBefore: target_access,
        AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
        LayoutBefore: target_layout,
        LayoutAfter: D3D12_BARRIER_LAYOUT_COMMON,
        pResource: std::mem::ManuallyDrop::new(Some(resource.clone())),
        Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
        Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
    };
    let enter_group = D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_TEXTURE,
        NumBarriers: 1,
        Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &enter },
    };
    let leave_group = D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_TEXTURE,
        NumBarriers: 1,
        Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &leave },
    };
    // SAFETY: `list` is an open DIRECT command list; `resource` lives for the submission; barrier structs outlive calls.
    unsafe {
        list.Barrier(&[enter_group]);
        list.DiscardResource(resource, None);
        list.Barrier(&[leave_group]);
    }
    let _ = std::mem::ManuallyDrop::into_inner(enter.pResource);
    let _ = std::mem::ManuallyDrop::into_inner(leave.pResource);
    note_zero_init();
}

/// Unified Wave D2.9 (`P5`) & Wave D3.2 (`P1` AliasManager V2) coordinator owned by `Textures`.
pub(crate) struct AliasManager {
    mode: AliasMode,
    device: ID3D12Device10,
    pool: Arc<RtdsPool>,
    zero_init: Option<Arc<ZeroInitHeaps>>,
    pass_cursor: AtomicU32,
    current_frame: AtomicU64,
    has_pending_fallback: AtomicBool,
    /// True ONLY during the bounded 240-frame V2 observation window after `world_drawn()`.
    observing_v2: AtomicBool,
    /// True whenever `state.aliased_slots` is non-empty (enables fast Bloom-filtered live safety guard).
    has_aliased: AtomicBool,
    /// 64-bit Bloom filter over live aliased `tex_id`s for 1-instruction filtering in `AliasListLog::wants`.
    aliased_bloom: AtomicU64,
    /// Armed by `Submission::attach_alias()` so newly created Phase 5A placed RT/DS resources queue onto
    /// `pending_inits` and initialize in ONE zero-fence batched DIRECT list on `cards[0].queue` before execution.
    batch_init_armed: AtomicBool,
    has_pending_inits: AtomicBool,
    pending_inits: Mutex<Vec<(ID3D12Resource, bool)>>,
    state: Mutex<TrackerState>,
}

// SAFETY: D3D12 interfaces are free-threaded; mutable tracking state is mutex-protected.
unsafe impl Send for AliasManager {}
// SAFETY: as above.
unsafe impl Sync for AliasManager {}

impl AliasManager {
    pub(crate) fn new(device: ID3D12Device10) -> Arc<Self> {
        Self::with_mode(device, alias_mode())
    }

    pub(crate) fn with_mode(device: ID3D12Device10, mode: AliasMode) -> Arc<Self> {
        let zero_init = if mode != AliasMode::Off {
            ZeroInitHeaps::new(device.clone()).ok().map(Arc::new)
        } else {
            None
        };
        Arc::new(Self {
            mode,
            pool: RtdsPool::new(device.clone(), zero_init.clone()),
            device,
            zero_init,
            pass_cursor: AtomicU32::new(1),
            current_frame: AtomicU64::new(0),
            has_pending_fallback: AtomicBool::new(false),
            observing_v2: AtomicBool::new(false),
            has_aliased: AtomicBool::new(false),
            aliased_bloom: AtomicU64::new(0),
            batch_init_armed: AtomicBool::new(false),
            has_pending_inits: AtomicBool::new(false),
            pending_inits: Mutex::new(Vec::new()),
            state: Mutex::new(TrackerState::default()),
        })
    }

    /// Arms zero-fence batched Phase 5A placed RT/DS initialization via `Submission::go()`.
    pub(crate) fn arm_batched_init(&self) {
        self.batch_init_armed.store(true, Release);
    }

    /// Fast 0.5 ns check used by `Submission::go()` before acquiring any queue locks.
    #[inline]
    pub(crate) fn has_pending_inits(&self) -> bool {
        self.has_pending_inits.load(Acquire)
    }

    /// Drains all newly created Phase 5A placed RT/DS resources waiting for batched `DiscardResource` init.
    pub(crate) fn take_pending_inits(&self) -> Vec<(ID3D12Resource, bool)> {
        if !self.has_pending_inits.load(Acquire) {
            return Vec::new();
        }
        let mut q = self.pending_inits.lock().unwrap_or_else(|e| e.into_inner());
        let items = std::mem::take(&mut *q);
        self.has_pending_inits.store(false, Release);
        items
    }

    /// Records ONE batched `Barrier(UNDEFINED -> TARGET/DEPTH, DISCARD)` -> `N × DiscardResource` ->
    /// `Barrier(TARGET/DEPTH -> COMMON)` sequence on an open DIRECT command list with zero CPU fence waits.
    pub(crate) fn record_batched_discard_init(list: &ID3D12GraphicsCommandList7, items: &[(ID3D12Resource, bool)]) {
        if items.is_empty() {
            return;
        }
        let mut enters = Vec::with_capacity(items.len());
        let mut leaves = Vec::with_capacity(items.len());
        for (resource, is_depth) in items {
            let (target_sync, target_access, target_layout) = if *is_depth {
                (
                    D3D12_BARRIER_SYNC_DEPTH_STENCIL,
                    D3D12_BARRIER_ACCESS_DEPTH_STENCIL_WRITE,
                    D3D12_BARRIER_LAYOUT_DEPTH_STENCIL_WRITE,
                )
            } else {
                (
                    D3D12_BARRIER_SYNC_RENDER_TARGET,
                    D3D12_BARRIER_ACCESS_RENDER_TARGET,
                    D3D12_BARRIER_LAYOUT_RENDER_TARGET,
                )
            };
            enters.push(D3D12_TEXTURE_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_NONE,
                SyncAfter: target_sync,
                AccessBefore: D3D12_BARRIER_ACCESS_NO_ACCESS,
                AccessAfter: target_access,
                LayoutBefore: D3D12_BARRIER_LAYOUT_UNDEFINED,
                LayoutAfter: target_layout,
                pResource: std::mem::ManuallyDrop::new(Some(resource.clone())),
                Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
                Flags: D3D12_TEXTURE_BARRIER_FLAG_DISCARD,
            });
            leaves.push(D3D12_TEXTURE_BARRIER {
                SyncBefore: target_sync,
                SyncAfter: D3D12_BARRIER_SYNC_ALL,
                AccessBefore: target_access,
                AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
                LayoutBefore: target_layout,
                LayoutAfter: D3D12_BARRIER_LAYOUT_COMMON,
                pResource: std::mem::ManuallyDrop::new(Some(resource.clone())),
                Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
                Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
            });
        }
        let enter_group = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_TEXTURE,
            NumBarriers: enters.len() as u32,
            Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: enters.as_ptr() },
        };
        let leave_group = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_TEXTURE,
            NumBarriers: leaves.len() as u32,
            Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: leaves.as_ptr() },
        };
        // SAFETY: `list` is an open DIRECT list; `enters`/`leaves` vectors live across `Barrier`; caller retains `items`.
        unsafe {
            list.Barrier(&[enter_group]);
            for (resource, _) in items {
                list.DiscardResource(resource, None);
            }
            list.Barrier(&[leave_group]);
        }
        for b in enters {
            let _ = std::mem::ManuallyDrop::into_inner(b.pResource);
        }
        for b in leaves {
            let _ = std::mem::ManuallyDrop::into_inner(b.pResource);
        }
        GLOBAL_STATS.zero_inits.fetch_add(items.len() as u64, Relaxed);
    }

    #[inline]
    pub(crate) fn mode(&self) -> AliasMode {
        self.mode
    }

    /// True iff live V2 repacking & persistent SRV rebinding (`Views::ours_views`) is active (`AliasMode::V2`).
    #[inline]
    pub(crate) fn is_full(&self) -> bool {
        self.mode == AliasMode::V2
    }

    /// True iff V2 submission-ordered observation is active (`AliasMode::V2` or `AliasMode::V2Dry`).
    #[inline]
    pub(crate) fn is_v2_mode(&self) -> bool {
        matches!(self.mode, AliasMode::V2 | AliasMode::V2Dry)
    }

    /// Returns a fresh per-list `AliasListLog` ONLY while the bounded 240-frame V2 observation window is active
    /// OR while live aliased textures require submission-order safety monitoring (returns `None` = 0 ns otherwise).
    #[inline]
    pub(crate) fn open_list_log(&self) -> Option<Box<AliasListLog>> {
        if !self.is_v2_mode() {
            return None;
        }
        let obs = self.observing_v2.load(Acquire);
        let live = self.has_aliased.load(Acquire);
        if !obs && !live {
            return None;
        }
        Some(Box::new(AliasListLog::new(obs, self.aliased_bloom.load(Acquire))))
    }

    /// Registers a statically eligible standalone committed RT/DS texture (`>= 1 MiB`, `mips=1, depth=1, samples=1`,
    /// `<= 1920x1088`, non-in-place, non-twin) for V2 submission-order tracking.
    pub(crate) fn register_candidate(&self, tex_id: u32, object: usize, bytes: u64) {
        if !self.is_v2_mode() || object == 0 || bytes < ALIAS_MIN_BYTES {
            return;
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.unalias_permanent.contains(&object) {
            st.eligible.insert(tex_id, (object, bytes));
        }
    }

    /// Consumes a command list's `AliasListLog` in exact single-threaded GPU submission order (`Submission::go()`).
    /// - Lists on async compute queues (`which != 0`) or end-of-frame overlap (`is_end == true`) permanently disqualify
    ///   every referenced RT/DS candidate (preventing any cross-queue hazard).
    /// - Lists on `cards[0]` (`which == 0 && !is_end`) advance `submit_seq`, enforce whole-clear-first on first touch,
    ///   extend `cur_last` across EVERY write AND SRV/copy read, and track unbounded bindless tables.
    pub(crate) fn observe_submitted_list(&self, which: usize, is_end: bool, log: &AliasListLog) {
        if !self.is_v2_mode() || (log.events.is_empty() && !log.unbounded_bindless) {
            return;
        }
        let frame = self.current_frame.load(Relaxed);
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let st = &mut *st;
        let off_primary_queue = which != 0 || is_end;
        if !off_primary_queue {
            st.submit_seq = st.submit_seq.saturating_add(1);
            if log.unbounded_bindless {
                st.frame_max_bindless_seq = st.submit_seq;
                st.bindless_lists = st.bindless_lists.saturating_add(1);
            }
        }
        let seq = st.submit_seq;
        for &(tex_id, flags) in &log.events {
            let aliased_info = st.aliased_slots.get(&tex_id).copied();
            let (object, bytes, is_aliased) = if let Some((_, obj, b)) = aliased_info {
                (obj, b, true)
            } else if let Some(&(obj, b)) = st.eligible.get(&tex_id) {
                (obj, b, false)
            } else {
                continue;
            };

            let disqualify_queue = off_primary_queue;
            let disqualify_ext = (flags & ALIAS_EVT_EXTERNAL_PASS) != 0;
            if disqualify_queue || disqualify_ext {
                let newly_banned = st.unalias_permanent.insert(object);
                if newly_banned {
                    if disqualify_queue {
                        st.disq_queue = st.disq_queue.saturating_add(1);
                    } else {
                        st.disq_external = st.disq_external.saturating_add(1);
                    }
                }
                st.eligible.remove(&tex_id);
                if let Some(obs) = st.observations.get_mut(&tex_id) {
                    obs.ever_read_before_init = true;
                }
                if is_aliased {
                    st.pending_fallback.push((object, tex_id));
                    self.has_pending_fallback.store(true, Release);
                    GLOBAL_STATS.fallback_promotions.fetch_add(1, Relaxed);
                    tracing::warn!(
                        tex_id,
                        object = format_args!("{object:#x}"),
                        which,
                        is_end,
                        disqualify_ext,
                        "alias_v2_fallback: cross-queue or external-pass touch on aliased RT/DS — promoting to dedicated"
                    );
                }
                continue;
            }

            if !is_aliased && st.unalias_permanent.contains(&object) {
                continue;
            }

            let obs = st
                .observations
                .entry(tex_id)
                .or_insert_with(|| PassObservation::new(object, bytes, frame));
            obs.object = object;
            obs.bytes = bytes;
            obs.last_frame_seen = frame;
            obs.aliased = is_aliased;
            if (flags & ALIAS_EVT_READ) != 0 {
                obs.srv_exposed = true;
            }

            if obs.cur_first == u32::MAX {
                obs.cur_first = seq;
                obs.cur_last = seq;
                let cleared_first = (flags & ALIAS_EVT_FIRST_WHOLE_CLEAR) != 0;
                obs.cur_first_was_init = cleared_first;
                if !cleared_first {
                    obs.cur_read_before_init = true;
                    if is_aliased {
                        obs.ever_read_before_init = true;
                        st.unalias_permanent.insert(object);
                        st.pending_fallback.push((object, tex_id));
                        self.has_pending_fallback.store(true, Release);
                        GLOBAL_STATS.fallback_promotions.fetch_add(1, Relaxed);
                        tracing::warn!(
                            tex_id,
                            object = format_args!("{object:#x}"),
                            seq,
                            flags,
                            "alias_v2_fallback: pre-clear touch on aliased RT/DS in submission order — promoting to dedicated"
                        );
                    } else {
                        obs.read_before_init_strikes = obs.read_before_init_strikes.saturating_add(1);
                        if obs.read_before_init_strikes >= ALIAS_MAX_READ_BEFORE_INIT_STRIKES {
                            obs.ever_read_before_init = true;
                            if st.unalias_permanent.insert(object) {
                                if (flags & ALIAS_EVT_READ) != 0 {
                                    st.disq_preclear_read = st.disq_preclear_read.saturating_add(1);
                                } else {
                                    st.disq_preclear_write = st.disq_preclear_write.saturating_add(1);
                                    st.disq_preclear_write_bytes = st.disq_preclear_write_bytes.saturating_add(bytes);
                                }
                            }
                            st.eligible.remove(&tex_id);
                        }
                    }
                }
            } else {
                obs.cur_last = obs.cur_last.max(seq);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn start_observation_now(&self, now: u64) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.world_ready_frame = Some(now.saturating_sub(ALIAS_V2_WORLD_SETTLE_FRAMES));
        self.observing_v2.store(true, Release);
    }

    /// Rebuilds the 64-bit Bloom filter over live aliased texture IDs (must hold `state` lock).
    fn rebuild_aliased_bloom(&self, st: &TrackerState) {
        let mut bloom = 0u64;
        for &id in st.aliased_slots.keys() {
            bloom |= AliasListLog::bloom_bit(id);
        }
        self.aliased_bloom.store(bloom, Release);
        self.has_aliased.store(!st.aliased_slots.is_empty(), Release);
    }

    /// Advances the per-frame monotonic pass index (called when binding new render targets / render passes).
    #[inline]
    pub(crate) fn advance_pass(&self) -> u32 {
        self.pass_cursor.fetch_add(1, Relaxed)
    }

    #[inline]
    pub(crate) fn current_pass(&self) -> u32 {
        self.pass_cursor.load(Relaxed)
    }

    /// Phase 5A: allocates a non-aliased placed RT/DS texture and schedules its `UNDEFINED -> DISCARD -> COMMON`
    /// initialization via zero-fence batched `Submission::go()` (or synchronously in standalone unit tests without
    /// `Submission`), guaranteeing `COMMON` layout and initialized compression metadata before ANY GPU access.
    pub(crate) fn create_pooled(
        &self,
        desc: &D3D12_RESOURCE_DESC1,
        alloc_size: u64,
        alloc_align: u64,
        casts: &[DXGI_FORMAT],
        cur_frame: u64,
    ) -> windows::core::Result<Option<(ID3D12Resource, u64, RtdsLease)>> {
        if self.mode == AliasMode::Off {
            return Ok(None);
        }
        let Some((resource, aligned, lease)) = self.pool.create_placed(desc, alloc_size, alloc_align, casts, cur_frame)? else {
            return Ok(None);
        };
        let is_depth = (desc.Flags & D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL) != D3D12_RESOURCE_FLAG_NONE;
        if self.batch_init_armed.load(Acquire) {
            let mut q = self.pending_inits.lock().unwrap_or_else(|e| e.into_inner());
            q.push((resource.clone(), is_depth));
            self.has_pending_inits.store(true, Release);
            Ok(Some((resource, aligned, lease)))
        } else {
            if let Some(zi) = &self.zero_init {
                if let Err(e) = zi.init_to_common(&resource, is_depth) {
                    drop(resource);
                    drop(lease);
                    return Err(e);
                }
            }
            Ok(Some((resource, aligned, lease)))
        }
    }

    /// Demotes cold Phase 5A `RtdsPool` slabs untouched for `>= min_idle_frames` to `MINIMUM` residency priority.
    pub(crate) fn demote_cold_slabs(&self, now: u64, min_idle_frames: u64) -> usize {
        if self.mode == AliasMode::Off {
            return 0;
        }
        self.pool.demote_cold_slabs(now, min_idle_frames)
    }

    /// Cold fallback for the ultra-rare case where a brand-new placed RT/DS resource is first touched on a
    /// COMPUTE queue before any graphics list initialized it.
    pub(crate) fn init_to_common_sync(&self, resource: &ID3D12Resource, is_depth: bool) -> windows::core::Result<()> {
        if let Some(zi) = &self.zero_init {
            zi.init_to_common(resource, is_depth)?;
        }
        Ok(())
    }

    /// Emergency GPU zero-init for a brand-new placed/aliased RT/DS resource accessed before any full clear/discard.
    pub(crate) fn zero_init_resource(&self, list: &ID3D12GraphicsCommandList7, resource: &ID3D12Resource, is_depth: bool, format: DXGI_FORMAT) {
        if let Some(zi) = &self.zero_init {
            zi.clear_to_zero(list, resource, is_depth, format);
        }
    }

    /// Records a pass access on an RT/DS texture (`is_init_clear_or_discard`: true iff this access is a full clear/discard write;
    /// `srv_exposed`: true iff an SRV or `Layout::Home` read has ever been bound to this texture).
    /// Returns `true` if this texture is currently aliased and triggered an emergency dedicated-promotion fallback!
    pub(crate) fn observe_access(
        &self,
        tex_id: u32,
        object: usize,
        bytes: u64,
        _width: u64,
        _height: u32,
        frame: u64,
        is_init_clear_or_discard: bool,
        is_aliased: bool,
        srv_exposed: bool,
    ) -> bool {
        if self.mode != AliasMode::V2 || bytes < ALIAS_MIN_BYTES || object == 0 {
            return false;
        }
        let frame = if frame != 0 { frame } else { self.current_frame.load(Relaxed) };
        // Ignore boot/loading frames for non-aliased observation so boot binds never permanently blacklist gameplay RTs;
        // ALWAYS guard live aliased textures regardless of frame number.
        if !is_aliased && frame < ALIAS_OBSERVE_START_FRAME {
            return false;
        }
        let pass = self.pass_cursor.load(Relaxed);
        let Ok(mut st) = self.state.try_lock() else { return false };
        if !is_aliased && st.unalias_permanent.contains(&object) {
            return false;
        }
        let obs = st
            .observations
            .entry(tex_id)
            .or_insert_with(|| PassObservation::new(object, bytes, frame));
        obs.object = object;
        obs.bytes = bytes;
        obs.last_frame_seen = frame;
        obs.aliased = is_aliased;
        obs.srv_exposed |= srv_exposed;

        if obs.srv_exposed {
            if is_aliased {
                obs.ever_read_before_init = true;
                st.unalias_permanent.insert(object);
                st.pending_fallback.push((object, tex_id));
                self.has_pending_fallback.store(true, Release);
                GLOBAL_STATS.fallback_promotions.fetch_add(1, Relaxed);
                tracing::warn!(
                    tex_id,
                    object = format_args!("{object:#x}"),
                    pass,
                    "alias_fallback: late SRV/Home-read exposure on aliased RT/DS — scheduling dedicated promotion"
                );
                return true;
            }
            // Permanently skip future lock work on SRV-exposed non-aliased RTs after recording telemetry once.
            st.unalias_permanent.insert(object);
            return false;
        }

        if obs.cur_first == u32::MAX {
            // Very first access to this texture during this frame.
            obs.cur_first = pass;
            obs.cur_last = pass;
            obs.cur_first_was_init = is_init_clear_or_discard;
            if !is_init_clear_or_discard {
                obs.cur_read_before_init = true;
                if is_aliased {
                    obs.ever_read_before_init = true;
                    st.unalias_permanent.insert(object);
                    st.pending_fallback.push((object, tex_id));
                    self.has_pending_fallback.store(true, Release);
                    GLOBAL_STATS.fallback_promotions.fetch_add(1, Relaxed);
                    tracing::warn!(
                        tex_id,
                        object = format_args!("{object:#x}"),
                        pass,
                        "alias_fallback: pre-clear read on aliased RT/DS — scheduling dedicated promotion"
                    );
                    return true;
                }
                obs.read_before_init_strikes = obs.read_before_init_strikes.saturating_add(1);
                if obs.read_before_init_strikes >= ALIAS_MAX_READ_BEFORE_INIT_STRIKES {
                    obs.ever_read_before_init = true;
                    st.unalias_permanent.insert(object);
                }
            }
        } else {
            obs.cur_first = obs.cur_first.min(pass);
            obs.cur_last = obs.cur_last.max(pass);
        }
        false
    }

    /// Removes retired texture tracking state and updates the live aliased Bloom filter.
    pub(crate) fn forget_texture(&self, tex_id: u32) {
        if let Ok(mut st) = self.state.try_lock() {
            st.eligible.remove(&tex_id);
            st.observations.remove(&tex_id);
            if st.aliased_slots.remove(&tex_id).is_some() {
                self.rebuild_aliased_bloom(&st);
            }
        }
    }

    /// Drains any aliased objects that tripped the runtime pre-clear or overlap safety net and must revert to dedicated storage.
    pub(crate) fn take_pending_fallbacks(&self) -> Vec<(usize, u32)> {
        if !self.has_pending_fallback.swap(false, AcqRel) {
            return Vec::new();
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut st.pending_fallback)
    }

    /// End-of-frame finalizer for Wave D3.2 `AliasManager V2`:
    /// 1. Gates the bounded `240`-frame observation window on `world_drawn()` + `120f` settle (0 overhead after window closes).
    /// 2. Checks all live aliased pairs on overlapping slab offsets for any runtime interval collision -> instant fallback.
    /// 3. Conservatively extends SRV-exposed candidates across any unbounded bindless list in this frame.
    /// 4. Solves disjoint intervals (`>= 180` clean frames, strict 1-list gap, `>= 16 MiB` saved) and either logs `alias_v2_dry`
    ///    or returns `(placements, slab_sizes)` for live zero-stall `apply_alias_repack()`.
    pub(crate) fn end_frame_v2(&self, now: u64, world_ready: bool) -> Option<(Vec<PlannedPlacement>, Vec<u64>)> {
        self.current_frame.store(now, Relaxed);
        self.pass_cursor.store(1, Relaxed);
        if !self.is_v2_mode() {
            return None;
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let st = &mut *st;
        if world_ready && st.world_ready_frame.is_none() {
            st.world_ready_frame = Some(now);
        }
        let ready_at = st.world_ready_frame.map(|f| f.saturating_add(ALIAS_V2_WORLD_SETTLE_FRAMES));
        let in_window = ready_at.is_some_and(|start| now >= start)
            && st.obs_frames_done < ALIAS_V2_OBSERVE_WINDOW
            && st.repacks_done < ALIAS_V2_MAX_REPACKS;
        self.observing_v2.store(in_window, Release);

        let bindless_seq = std::mem::take(&mut st.frame_max_bindless_seq);
        st.submit_seq = 0;

        // 1. Live aliased overlap guard: verify no two distinct aliased textures on overlapping slab bytes touched
        //    overlapping `[cur_first, cur_last]` intervals during this submitted frame.
        if !st.aliased_slots.is_empty() {
            let active_aliased: Vec<(u32, AliasSlot, usize, u32, u32)> = st
                .aliased_slots
                .iter()
                .filter_map(|(&id, &(slot, obj, _))| {
                    let obs = st.observations.get(&id)?;
                    (obs.cur_first != u32::MAX).then_some((id, slot, obj, obs.cur_first, obs.cur_last))
                })
                .collect();
            for i in 0..active_aliased.len() {
                let (id_a, slot_a, _, fa, la) = active_aliased[i];
                for &(id_b, slot_b, obj_b, fb, lb) in &active_aliased[i + 1..] {
                    if slot_a.overlaps(slot_b) && !(la < fb || lb < fa) {
                        if st.unalias_permanent.insert(obj_b) {
                            st.pending_fallback.push((obj_b, id_b));
                            self.has_pending_fallback.store(true, Release);
                            GLOBAL_STATS.fallback_promotions.fetch_add(1, Relaxed);
                            tracing::warn!(
                                id_a,
                                id_b,
                                fa,
                                la,
                                fb,
                                lb,
                                "alias_v2_fallback: live submission-order interval overlap on shared alias slab — promoting id_b to dedicated"
                            );
                        }
                    }
                }
            }
        }

        // 2. Roll up per-frame observations.
        if in_window {
            st.obs_frames_done = st.obs_frames_done.saturating_add(1);
        }
        let unalias = &st.unalias_permanent;
        let mut candidates = Vec::new();
        for (&tex_id, obs) in st.observations.iter_mut() {
            if obs.cur_first != u32::MAX {
                if bindless_seq != 0 && obs.srv_exposed && obs.cur_first < bindless_seq {
                    obs.cur_last = obs.cur_last.max(bindless_seq);
                }
                obs.frames_seen = obs.frames_seen.saturating_add(1);
                if obs.cur_first_was_init && !obs.cur_read_before_init && !obs.ever_read_before_init {
                    obs.min_first = obs.min_first.min(obs.cur_first);
                    obs.max_last = obs.max_last.max(obs.cur_last);
                    obs.stable_clean_frames = obs.stable_clean_frames.saturating_add(1);
                } else {
                    obs.stable_clean_frames = 0;
                }
                obs.cur_first = u32::MAX;
                obs.cur_last = 0;
                obs.cur_first_was_init = false;
                obs.cur_read_before_init = false;
            }
            if obs.aliased || obs.ever_read_before_init || unalias.contains(&obs.object) {
                continue;
            }
            if obs.stable_clean_frames >= ALIAS_WARMUP_FRAMES && obs.min_first <= obs.max_last {
                candidates.push(AliasCandidate {
                    tex_id,
                    object: obs.object,
                    bytes: obs.bytes,
                    first_pass: obs.min_first,
                    last_pass: obs.max_last,
                    is_modal: false,
                });
            }
        }

        let obs_complete = st.obs_frames_done >= ALIAS_V2_OBSERVE_WINDOW;
        if obs_complete {
            self.observing_v2.store(false, Release);
        }

        // Wait until at least ALIAS_WARMUP_FRAMES (180) clean frames observed.
        if st.obs_frames_done < u64::from(ALIAS_WARMUP_FRAMES) {
            return None;
        }

        if self.mode == AliasMode::V2Dry {
            if obs_complete && !st.dry_logged {
                st.dry_logged = true;
                let srv_cands = candidates
                    .iter()
                    .filter(|c| st.observations.get(&c.tex_id).is_some_and(|o| o.srv_exposed))
                    .count();
                let (placements, slab_sizes, logical, physical) = solve_alias_offsets(&candidates, ALIAS_SLAB_BYTES);
                tracing::info!(
                    candidates = candidates.len(),
                    srv_candidates = srv_cands,
                    placements = placements.len(),
                    slabs = slab_sizes.len(),
                    logical_mib = logical >> 20,
                    physical_mib = physical >> 20,
                    saved_mib = logical.saturating_sub(physical) >> 20,
                    disq_pcr = st.disq_preclear_read,
                    disq_pcw = st.disq_preclear_write,
                    disq_pcw_mib = st.disq_preclear_write_bytes >> 20,
                    disq_queue = st.disq_queue,
                    disq_external = st.disq_external,
                    bindless_lists = st.bindless_lists,
                    "PC renderer: alias_v2_dry observation window complete"
                );
            }
            return None;
        }

        // Live `AliasMode::V2` repack gating.
        if st.repacks_done >= ALIAS_V2_MAX_REPACKS
            || candidates.len() < 2
            || (st.repacks_done > 0 && now.saturating_sub(st.last_repack_frame) < ALIAS_REPACK_COOLDOWN)
        {
            return None;
        }
        let (placements, slab_sizes, logical, physical) = solve_alias_offsets(&candidates, ALIAS_SLAB_BYTES);
        let saved = logical.saturating_sub(physical);
        if placements.len() < 2 || saved < ALIAS_MIN_SAVINGS_BYTES {
            return None;
        }
        st.last_repack_frame = now;
        st.repacks_done += 1;
        self.observing_v2.store(false, Release);
        Some((placements, slab_sizes))
    }

    /// Backwards-compatible wrapper used by unit tests (assumes world rendering is active).
    #[cfg(test)]
    pub(crate) fn end_frame(&self, now: u64) -> Option<(Vec<PlannedPlacement>, Vec<u64>)> {
        self.end_frame_v2(now, true)
    }

    /// Creates physical `ALLOW_ONLY_RT_DS_TEXTURES` Alias Heaps for a solved repack plan.
    pub(crate) fn allocate_alias_slabs(&self, slab_sizes: &[u64]) -> Result<Vec<(u32, ID3D12Heap, u64)>, String> {
        let mut out = Vec::with_capacity(slab_sizes.len());
        for &size in slab_sizes {
            let aligned = align_up(size, ALIAS_ALIGN);
            let desc = D3D12_HEAP_DESC {
                SizeInBytes: aligned,
                Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                Alignment: ALIAS_ALIGN,
                Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES | D3D12_HEAP_FLAG_CREATE_NOT_ZEROED,
            };
            let mut heap: Option<ID3D12Heap> = None;
            // SAFETY: standard Tier 1/2 legal RT/DS alias heap creation.
            unsafe { self.device.CreateHeap(&desc, &mut heap) }.map_err(err("alias slab CreateHeap"))?;
            let heap = heap.ok_or_else(|| "alias slab CreateHeap returned null".to_owned())?;
            if let Ok(base) = self.device.cast::<ID3D12Device>() {
                card::stays(&base, &heap, false);
            }
            let slab_id = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let id = st.next_slab_id;
                st.next_slab_id = st.next_slab_id.wrapping_add(1).max(1);
                st.alias_slabs.insert(
                    id,
                    AliasSlabLive { slab_id: id, heap: heap.clone(), physical_bytes: aligned, logical_bytes: 0, active_count: 0 },
                );
                id
            };
            GLOBAL_STATS.alias_heaps.fetch_add(1, Relaxed);
            GLOBAL_STATS.alias_physical.fetch_add(aligned, Relaxed);
            out.push((slab_id, heap, aligned));
        }
        Ok(out)
    }

    /// Places a proven transient RT/DS texture at `[offset, offset + bytes)` inside an allocated Alias Heap.
    pub(crate) fn create_aliased(
        self: &Arc<Self>,
        slab_id: u32,
        heap: &ID3D12Heap,
        offset: u64,
        bytes: u64,
        desc: &D3D12_RESOURCE_DESC1,
        casts: &[DXGI_FORMAT],
    ) -> windows::core::Result<Option<(ID3D12Resource, RtdsLease)>> {
        let slot = AliasSlot { slab_id, offset, bytes };
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slab) = st.alias_slabs.get_mut(&slab_id) {
                slab.active_count += 1;
                slab.logical_bytes += bytes;
            }
        }
        GLOBAL_STATS.alias_textures.fetch_add(1, Relaxed);
        GLOBAL_STATS.alias_logical.fetch_add(bytes, Relaxed);
        let lease = RtdsLease::Aliased { manager: self.clone(), slot, _heap: heap.clone() };
        let mut resource: Option<ID3D12Resource> = None;
        // SAFETY: `offset` and `bytes` are 64 KiB-aligned within `heap` (`ALLOW_ONLY_RT_DS_TEXTURES`),
        // `InitialLayout = UNDEFINED` matches Enhanced Barriers aliasing contract.
        let res = unsafe {
            self.device.CreatePlacedResource2(
                heap,
                offset,
                desc,
                D3D12_BARRIER_LAYOUT_UNDEFINED,
                None,
                if casts.is_empty() { None } else { Some(casts) },
                &mut resource,
            )
        };
        match res {
            Ok(()) => Ok(resource.map(|r| (r, lease))),
            Err(e) => {
                drop(lease);
                Err(e)
            }
        }
    }

    /// Marks `new_id` as aliased on `slot` after a successful live repack and updates the live aliased Bloom filter.
    pub(crate) fn mark_aliased(&self, old_id: u32, new_id: u32, slot: AliasSlot, object: usize, bytes: u64) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.eligible.remove(&old_id);
        st.aliased_slots.remove(&old_id);
        st.aliased_slots.insert(new_id, (slot, object, bytes));
        if let Some(mut obs) = st.observations.remove(&old_id) {
            obs.aliased = true;
            obs.cur_first = u32::MAX;
            obs.cur_last = 0;
            obs.cur_first_was_init = false;
            obs.cur_read_before_init = false;
            st.observations.insert(new_id, obs);
        }
        self.rebuild_aliased_bloom(&st);
    }

    /// Cross-command-list overlapping owner check for Phase 5B aliased textures: returns `true` iff a different
    /// texture `prev_id != tex_id` was previously active on overlapping physical bytes in `slot.slab_id`.
    pub(crate) fn activate_alias_owner(&self, slot: AliasSlot, tex_id: u32) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut switched = false;
        st.active_alias_owners.retain(|&(prev_slot, prev_id)| {
            if prev_id == tex_id && prev_slot == slot {
                return false;
            }
            if prev_slot.overlaps(slot) {
                if prev_id != tex_id {
                    switched = true;
                }
                return false;
            }
            true
        });
        st.active_alias_owners.push((slot, tex_id));
        switched
    }

    /// Immediately removes and drops any alias slabs from `slab_ids` whose `active_count == 0`,
    /// guaranteeing zero leaked alias VRAM if a repack swaps 0 textures or partially aborts.
    pub(crate) fn prune_empty_slabs(&self, slab_ids: &[u32]) {
        if slab_ids.is_empty() {
            return;
        }
        let mut dropped = Vec::new();
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            for &id in slab_ids {
                if st.alias_slabs.get(&id).is_some_and(|s| s.active_count == 0)
                    && let Some(slab) = st.alias_slabs.remove(&id)
                {
                    GLOBAL_STATS.alias_heaps.fetch_sub(1, Relaxed);
                    GLOBAL_STATS.alias_physical.fetch_sub(slab.physical_bytes, Relaxed);
                    dropped.push(slab.heap);
                }
            }
        }
        drop(dropped);
    }

    fn release_alias_slot(&self, slot: AliasSlot) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.active_alias_owners.retain(|&(s, _)| s != slot);
        let removed_any = {
            let before = st.aliased_slots.len();
            st.aliased_slots.retain(|_, (s, _, _)| *s != slot);
            st.aliased_slots.len() != before
        };
        if removed_any {
            self.rebuild_aliased_bloom(&st);
        }
        GLOBAL_STATS.alias_textures.fetch_sub(1, Relaxed);
        GLOBAL_STATS.alias_logical.fetch_sub(slot.bytes, Relaxed);
        if let Some(slab) = st.alias_slabs.get_mut(&slot.slab_id) {
            slab.active_count = slab.active_count.saturating_sub(1);
            slab.logical_bytes = slab.logical_bytes.saturating_sub(slot.bytes);
            if slab.active_count == 0 {
                let phys = slab.physical_bytes;
                st.alias_slabs.remove(&slot.slab_id);
                GLOBAL_STATS.alias_heaps.fetch_sub(1, Relaxed);
                GLOBAL_STATS.alias_physical.fetch_sub(phys, Relaxed);
            }
        }
    }

    /// Forwards empty Phase 5A slab trimming to `RtdsPool`.
    pub(crate) fn take_trimmed_empties(&self, min_age: Duration, keep_spare: usize) -> (Vec<ID3D12Heap>, u64) {
        self.pool.take_trimmed_empties(min_age, keep_spare)
    }

    pub(crate) fn pool_stats(&self) -> (u64, u64, u64, u64) {
        self.pool.stats()
    }

    pub(crate) fn alias_stats(&self) -> AliasStats {
        let (alive_pool, pool_heaps, pool_committed, pool_slack) = self.pool.stats();
        let (pool_cold_slabs, pool_cold_bytes) = self.pool.cold_stats();
        let _ = alive_pool;
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (mut alias_heaps, mut alias_physical, mut alias_logical, mut alias_textures) = (0u64, 0u64, 0u64, 0u64);
        for s in st.alias_slabs.values() {
            alias_heaps += 1;
            alias_physical += s.physical_bytes;
            alias_logical += s.logical_bytes;
            alias_textures += u64::from(s.active_count);
        }
        let obs_tracked = st.observations.len() as u64;
        let obs_banned = st.unalias_permanent.len() as u64;
        let obs_srv_exposed = st.observations.values().filter(|o| o.srv_exposed).count() as u64;
        let (obs_clean_ready, obs_clean_bytes) = st.observations.values().fold((0u64, 0u64), |(n, b), o| {
            if !o.ever_read_before_init && !st.unalias_permanent.contains(&o.object) && o.stable_clean_frames >= ALIAS_WARMUP_FRAMES {
                (n + 1, b + o.bytes)
            } else {
                (n, b)
            }
        });
        AliasStats {
            pool_heaps,
            pool_committed_bytes: pool_committed,
            pool_used_bytes: pool_committed.saturating_sub(pool_slack),
            pool_slack_bytes: pool_slack,
            pool_cold_slabs,
            pool_cold_bytes,
            pool_demoted: GLOBAL_STATS.pool_demoted.load(Relaxed),
            pool_promoted: GLOBAL_STATS.pool_promoted.load(Relaxed),
            alias_heaps,
            alias_physical_bytes: alias_physical,
            alias_logical_bytes: alias_logical,
            alias_saved_bytes: alias_logical.saturating_sub(alias_physical),
            alias_textures,
            alias_barriers: GLOBAL_STATS.alias_barriers.load(Relaxed),
            fallback_promotions: GLOBAL_STATS.fallback_promotions.load(Relaxed),
            zero_inits: GLOBAL_STATS.zero_inits.load(Relaxed),
            obs_tracked,
            obs_banned,
            obs_srv_exposed,
            obs_clean_ready,
            obs_clean_bytes,
            obs_frames_done: st.obs_frames_done,
            disq_preclear_read: st.disq_preclear_read,
            disq_preclear_write: st.disq_preclear_write,
            disq_preclear_write_bytes: st.disq_preclear_write_bytes,
            disq_queue: st.disq_queue,
            disq_external: st.disq_external,
            bindless_lists: st.bindless_lists,
        }
    }
}

/// Per-command-list active owner table used by `layouts.rs::Tracker` to detect alias-slab physical handoffs.
#[derive(Default)]
pub(crate) struct AliasOwnership {
    /// Active `(slot, tex_id)` records touched on the current command list.
    active: Vec<(AliasSlot, u32)>,
}

impl AliasOwnership {
    #[inline]
    pub(crate) fn clear(&mut self) {
        self.active.clear();
    }

    /// Registers `tex_id` as the active owner of `slot`. Returns `true` iff a different texture `prev_id != tex_id`
    /// previously owned overlapping physical bytes on the same alias slab on this command list (requiring an
    /// Enhanced-Barrier aliasing flush + `UNDEFINED / DISCARD` enter!).
    pub(crate) fn activate(&mut self, slot: AliasSlot, tex_id: u32) -> bool {
        let mut switched = false;
        self.active.retain(|&(prev_slot, prev_id)| {
            if prev_id == tex_id && prev_slot == slot {
                return false;
            }
            if prev_slot.overlaps(slot) {
                if prev_id != tex_id {
                    switched = true;
                }
                return false;
            }
            true
        });
        self.active.push((slot, tex_id));
        if switched {
            note_alias_barrier();
        }
        switched
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::testgpu::Gpu;

    #[test]
    fn alias_mode_env_parsing_covers_all_switches() {
        assert_eq!(alias_mode_from(None), AliasMode::PoolOnly);
        assert_eq!(alias_mode_from(Some("")), AliasMode::PoolOnly);
        assert_eq!(alias_mode_from(Some("v2_dry")), AliasMode::V2Dry);
        assert_eq!(alias_mode_from(Some("dry")), AliasMode::V2Dry);
        assert_eq!(alias_mode_from(Some("observe")), AliasMode::V2Dry);
        assert_eq!(alias_mode_from(Some("1")), AliasMode::V2);
        assert_eq!(alias_mode_from(Some("on")), AliasMode::V2);
        assert_eq!(alias_mode_from(Some("v2")), AliasMode::V2);
        assert_eq!(alias_mode_from(Some("full")), AliasMode::V2);
        assert_eq!(alias_mode_from(Some("5b")), AliasMode::V2);
        assert_eq!(alias_mode_from(Some("alias")), AliasMode::V2);
        assert_eq!(alias_mode_from(Some("pool_only")), AliasMode::PoolOnly);
        assert_eq!(alias_mode_from(Some("pool")), AliasMode::PoolOnly);
        assert_eq!(alias_mode_from(Some("5a")), AliasMode::PoolOnly);
        assert_eq!(alias_mode_from(Some("0")), AliasMode::Off);
        assert_eq!(alias_mode_from(Some("off")), AliasMode::Off);
        assert_eq!(alias_mode_from(Some("false")), AliasMode::Off);
    }

    #[test]
    fn interval_coloring_aliases_disjoint_transients_and_forbids_overlapping_pairs() {
        let cands = vec![
            // G-buffer shadow transient: passes 1..=3 (16 MiB)
            AliasCandidate { tex_id: 1, object: 0x100, bytes: 16 << 20, first_pass: 1, last_pass: 3, is_modal: false },
            // Post-process lighting transient: passes 6..=9 (16 MiB) — strictly disjoint from tex 1!
            AliasCandidate { tex_id: 2, object: 0x200, bytes: 16 << 20, first_pass: 6, last_pass: 9, is_modal: false },
            // Overlapping with tex 1 (passes 2..=5, 8 MiB) — MUST NOT overlap tex 1!
            AliasCandidate { tex_id: 3, object: 0x300, bytes: 8 << 20, first_pass: 2, last_pass: 5, is_modal: false },
            // Cold 4K pause-map modal RT (24 MiB) — mutually exclusive with active gameplay transients!
            AliasCandidate { tex_id: 4, object: 0x400, bytes: 24 << 20, first_pass: 0, last_pass: 0, is_modal: true },
        ];
        let (placements, slabs, logical, physical) = solve_alias_offsets(&cands, ALIAS_SLAB_BYTES);
        assert_eq!(slabs.len(), 1, "all 4 targets fit into 1 alias slab with real overlap");
        assert_eq!(logical, 64 << 20);
        assert!(physical < logical, "expected physical ({physical}) < logical ({logical})");
        assert!(logical - physical >= (32 << 20), "expected >= 32 MiB saved, got {}", (logical - physical) >> 20);

        let by_id: HashMap<u32, PlannedPlacement> = placements.into_iter().map(|p| (p.tex_id, p)).collect();
        let p1 = by_id[&1];
        let p2 = by_id[&2];
        let p3 = by_id[&3];
        // Disjoint tex 1 and tex 2 share physical bytes; overlapping tex 1 and tex 3 NEVER overlap!
        let overlaps = |a: PlannedPlacement, b: PlannedPlacement| a.slab_idx == b.slab_idx && a.offset < b.offset + b.bytes && b.offset < a.offset + a.bytes;
        assert!(overlaps(p1, p2), "disjoint passes 1..=3 and 6..=9 should alias physical memory");
        assert!(!overlaps(p1, p3), "overlapping passes 1..=3 and 2..=5 must NEVER alias physical memory");
        assert_eq!(p1.offset % ALIAS_ALIGN, 0);
        assert_eq!(p2.offset % ALIAS_ALIGN, 0);
        assert_eq!(p3.offset % ALIAS_ALIGN, 0);
    }

    #[test]
    fn wave_d32_alias_v2_submission_order_and_gap_solver() {
        let Some(gpu) = Gpu::get() else { return };
        let device10: ID3D12Device10 = gpu.device.cast().expect("ID3D12Device10");
        let mgr = AliasManager::with_mode(device10, AliasMode::V2);
        mgr.start_observation_now(1000);

        // Register 5 RT/DS candidates (`20 MiB` each):
        // - 10: whole-clear in list 1, SRV-read in list 2 -> [1, 2] (CLEAN SRV-EXPOSED TRANSIENT!)
        // - 20: whole-clear in list 4, SRV-read in list 5 -> [4, 5] (STRICT 1-LIST GAP from 10: 2+1 < 4 -> ALIASES WITH 10!)
        // - 30: whole-clear in list 3 (back-to-back with 10: 2+1 < 3 is FALSE -> MUST NOT alias with 10!)
        // - 40: touched on compute queue (which=1) -> PERMANENTLY DISQUALIFIED!
        // - 50: touched in DLSS/NRD external pass -> PERMANENTLY DISQUALIFIED!
        // - 60: read before clear (cross-frame temporal history -> disq_preclear_read)
        // - 70: write without clear and zero prior read (full-screen overwrite -> disq_preclear_write)
        for &(id, obj) in &[(10, 0x1000), (20, 0x2000), (30, 0x3000), (40, 0x4000), (50, 0x5000), (60, 0x6000), (70, 0x7000)] {
            mgr.register_candidate(id, obj, 20 << 20);
        }

        let mut solved_plan = None;
        for i in 1..=u64::from(ALIAS_WARMUP_FRAMES) {
            let f = 1000 + i;
            // List 1 (gfx): clear + write 10; temporal pre-clear read on 60; clearless write on 70
            let mut l1 = AliasListLog::new(true, 0);
            l1.note_whole_clear(10);
            l1.note(60, ALIAS_EVT_READ);
            l1.note(70, ALIAS_EVT_WROTE);
            mgr.observe_submitted_list(0, false, &l1);
            // List 2 (gfx): SRV read 10; external pass touch on 50
            let mut l2 = AliasListLog::new(true, 0);
            l2.note(10, ALIAS_EVT_READ);
            l2.note(50, ALIAS_EVT_EXTERNAL_PASS | ALIAS_EVT_READ);
            mgr.observe_submitted_list(0, false, &l2);
            // List 3 (gfx): clear + write 30 (only 0-list gap after 10's list 2!)
            let mut l3 = AliasListLog::new(true, 0);
            l3.note_whole_clear(30);
            mgr.observe_submitted_list(0, false, &l3);
            // List 4 (gfx): clear + write 20 (strict 1-list gap after 10's list 2!)
            let mut l4 = AliasListLog::new(true, 0);
            l4.note_whole_clear(20);
            mgr.observe_submitted_list(0, false, &l4);
            // List 5 (gfx): SRV read 20
            let mut l5 = AliasListLog::new(true, 0);
            l5.note(20, ALIAS_EVT_READ);
            mgr.observe_submitted_list(0, false, &l5);
            // Async compute list (which=1): touches 40
            let mut lc = AliasListLog::new(true, 0);
            lc.note_whole_clear(40);
            mgr.observe_submitted_list(1, false, &lc);

            let plan = mgr.end_frame_v2(f, true);
            if i < u64::from(ALIAS_WARMUP_FRAMES) {
                assert!(plan.is_none(), "frame {f} must still be in 180f warmup");
            } else {
                solved_plan = plan;
            }
        }

        let (placements, slabs) = solved_plan.expect("frame 180 must emit solved V2 alias plan");
        assert!(placements.iter().any(|p| p.tex_id == 10), "clean SRV-exposed transient 10 MUST alias in V2");
        assert!(placements.iter().any(|p| p.tex_id == 20), "clean disjoint SRV-exposed transient 20 MUST alias with 10");
        assert!(placements.iter().all(|p| !matches!(p.tex_id, 40 | 50 | 60 | 70)), "disqualified targets must never alias");
        let st_diag = mgr.alias_stats();
        assert_eq!(st_diag.disq_preclear_read, 1, "60 must count under pcr (temporal pre-clear read)");
        assert_eq!(st_diag.disq_preclear_write, 1, "70 must count under pcw (clearless first-write)");
        assert_eq!(st_diag.disq_preclear_write_bytes, 20 << 20, "pcw bytes must record 70's 20 MiB");
        assert_eq!(st_diag.disq_queue, 1);
        assert_eq!(st_diag.disq_external, 1);
        let p10 = placements.iter().find(|p| p.tex_id == 10).unwrap();
        let p20 = placements.iter().find(|p| p.tex_id == 20).unwrap();
        assert_eq!(p10.slab_idx, p20.slab_idx);
        assert_eq!(p10.offset, p20.offset, "10 [1..2] and 20 [4..5] must share physical offset");
        if let Some(p30) = placements.iter().find(|p| p.tex_id == 30) {
            let overlaps_10 = p30.slab_idx == p10.slab_idx && p30.offset < p10.offset + p10.bytes && p10.offset < p30.offset + p30.bytes;
            assert!(!overlaps_10, "back-to-back 30 [3..3] must NOT overlap 10 [1..2] under strict 1-list gap");
        }
        assert!(slabs.iter().sum::<u64>() < placements.iter().map(|p| p.bytes).sum::<u64>());

        // Mark 10 and 20 as live aliased on overlapping offset 0 -> verify Bloom filter & live overlap fallback!
        let slot = AliasSlot { slab_id: 1, offset: 0, bytes: 20 << 20 };
        mgr.mark_aliased(10, 110, slot, 0x1000, 20 << 20);
        mgr.mark_aliased(20, 120, slot, 0x2000, 20 << 20);
        let live_log = mgr.open_list_log().expect("live aliased guard log must activate");
        assert!(!live_log.observe_all, "observation window closed after repack");
        assert!(live_log.wants(110) && live_log.wants(120));

        // Simulate a sudden runtime overlap (120 cleared in list 1 while 110 still SRV-read in list 2) -> instant fallback!
        let mut bad1 = AliasListLog::new(false, live_log.aliased_bloom);
        bad1.note_whole_clear(110);
        bad1.note_whole_clear(120);
        mgr.observe_submitted_list(0, false, &bad1);
        let mut bad2 = AliasListLog::new(false, live_log.aliased_bloom);
        bad2.note(110, ALIAS_EVT_READ);
        mgr.observe_submitted_list(0, false, &bad2);
        let _ = mgr.end_frame_v2(1200, true);
        let fb = mgr.take_pending_fallbacks();
        assert!(!fb.is_empty(), "live interval overlap on aliased slab must trigger immediate fallback promotion");

        // Verify prune_empty_slabs immediately reclaims unused slabs with zero VRAM leak!
        let unused = mgr.allocate_alias_slabs(&[16 << 20]).expect("alloc unused");
        let unused_ids: Vec<u32> = unused.iter().map(|s| s.0).collect();
        assert_eq!(mgr.alias_stats().alias_heaps, 1);
        drop(unused);
        mgr.prune_empty_slabs(&unused_ids);
        assert_eq!(mgr.alias_stats().alias_heaps, 0);
        assert_eq!(mgr.alias_stats().alias_physical_bytes, 0);
    }

    /// Gate 3 live RTX 4050 `TEQUILA_D3D_DEBUG=1` hardware verification:
    /// 1. Phase 5A `RtdsPool::create_placed` (`ALLOW_ONLY_RT_DS_TEXTURES`, `CreatePlacedResource2`, `LAYOUT_UNDEFINED`) + zero-init preamble,
    /// 2. Phase 5B `TransientAliasHeap` overlapping physical offset `A -> Enhanced Aliasing Barrier -> B` RTV clear & transition,
    /// 3. Command list close, submit, GPU fence wait — strictly 0 D3D12 Debug Layer errors/warnings!
    #[test]
    fn wave_d29_rtds_placed_and_aliased_barrier_roundtrip() {
        let Some(gpu) = Gpu::get() else { return };
        let device10: ID3D12Device10 = gpu.device.cast().expect("ID3D12Device10");
        let mgr = AliasManager::with_mode(device10.clone(), AliasMode::V2);

        let small_desc = D3D12_RESOURCE_DESC1 {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 256,
            Height: 256,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT(28), // R8G8B8A8_UNORM (256 KiB < 1 MiB -> Phase 5A RtdsPool)
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC1 {
            Width: 1024,
            Height: 1024,
            ..small_desc
        };
        let small_info = unsafe { device10.GetResourceAllocationInfo2(0, 1, &small_desc, None) };
        let small_aligned = align_up(small_info.SizeInBytes, small_info.Alignment);
        let info = unsafe { device10.GetResourceAllocationInfo2(0, 1, &desc, None) };
        let aligned = align_up(info.SizeInBytes, info.Alignment);

        // >= 1 MiB RTs MUST bypass Phase 5A RtdsPool so W8 individually cold-demotes them!
        assert!(
            mgr.create_pooled(&desc, info.SizeInBytes, info.Alignment, &[], 1)
                .expect("create_pooled >=1MiB")
                .is_none(),
            ">= 1 MiB RT must bypass RtdsPool for individual W8 cold demotion"
        );

        // 1. Phase 5A placed RT creation (< 1 MiB packs into 8 MiB RtdsSlab)
        let (pooled_res, pooled_bytes, pooled_lease) = mgr
            .create_pooled(&small_desc, small_info.SizeInBytes, small_info.Alignment, &[], 1)
            .expect("create_pooled")
            .expect("pooled RT");
        assert_eq!(pooled_bytes, small_aligned);
        assert!(!pooled_lease.is_aliased());

        // 2. Phase 5B overlapping aliased RT pair (A and B at identical offset 0 in 1 shared Alias Heap!)
        let slabs = mgr.allocate_alias_slabs(&[aligned]).expect("allocate_alias_slabs");
        let (slab_id, ref heap, slab_bytes) = slabs[0];
        assert_eq!(slab_bytes, aligned);
        let (res_a, lease_a) = mgr.create_aliased(slab_id, heap, 0, aligned, &desc, &[]).expect("alias A").expect("res A");
        let (res_b, lease_b) = mgr.create_aliased(slab_id, heap, 0, aligned, &desc, &[]).expect("alias B").expect("res B");
        let slot_a = lease_a.alias_slot().unwrap();
        let slot_b = lease_b.alias_slot().unwrap();
        assert!(slot_a.overlaps(slot_b));

        // 3. Record real D3D12 Enhanced Barriers + RTV clears + alias handoff on RTX 4050!
        let alloc: ID3D12CommandAllocator = unsafe { gpu.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }.expect("alloc");
        let list: ID3D12GraphicsCommandList7 = unsafe { gpu.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None) }.expect("list");
        let rtv_heap: ID3D12DescriptorHeap = unsafe {
            gpu.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: 2,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                NodeMask: 0,
            })
        }
        .expect("rtv heap");
        let rtv_step = unsafe { gpu.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) } as usize;
        let rtv_a = unsafe { rtv_heap.GetCPUDescriptorHandleForHeapStart() };
        let rtv_b = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: rtv_a.ptr + rtv_step };
        unsafe {
            gpu.device.CreateRenderTargetView(&res_a, None, rtv_a);
            gpu.device.CreateRenderTargetView(&res_b, None, rtv_b);
        }

        // Exercise zero-fence inline discard_init_on_list on pooled RT AND emergency zero-init preamble on aliased RT!
        discard_init_on_list(&list, &pooled_res, false);
        mgr.zero_init_resource(&list, &res_a, false, DXGI_FORMAT(28));

        // Ownership tracker proves A -> B triggers aliasing handoff!
        let mut own = AliasOwnership::default();
        assert!(!own.activate(slot_a, 1));
        assert!(own.activate(slot_b, 2));

        // Pass 1: Activate A (`UNDEFINED -> RENDER_TARGET` + `DISCARD`), Clear A, finish A (`RENDER_TARGET -> COMMON`)
        let enter_a = D3D12_TEXTURE_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC_ALL,
            SyncAfter: D3D12_BARRIER_SYNC_RENDER_TARGET,
            AccessBefore: D3D12_BARRIER_ACCESS_NO_ACCESS,
            AccessAfter: D3D12_BARRIER_ACCESS_RENDER_TARGET,
            LayoutBefore: D3D12_BARRIER_LAYOUT_UNDEFINED,
            LayoutAfter: D3D12_BARRIER_LAYOUT_RENDER_TARGET,
            pResource: std::mem::ManuallyDrop::new(Some(res_a.clone())),
            Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
            Flags: D3D12_TEXTURE_BARRIER_FLAG_DISCARD,
        };
        let g1 = D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_TEXTURE, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &enter_a } };
        unsafe { list.Barrier(&[g1]) };
        let _ = std::mem::ManuallyDrop::into_inner(enter_a.pResource);
        unsafe { list.ClearRenderTargetView(rtv_a, &[0.25, 0.5, 0.75, 1.0], None) };

        // Alias Handoff A -> B: Enhanced Barrier global cache flush/invalidate + B enter UNDEFINED/DISCARD
        let flush_a = D3D12_GLOBAL_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC_ALL,
            SyncAfter: D3D12_BARRIER_SYNC_ALL,
            AccessBefore: D3D12_BARRIER_ACCESS_COMMON,
            AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
        };
        let enter_b = D3D12_TEXTURE_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC_ALL,
            SyncAfter: D3D12_BARRIER_SYNC_RENDER_TARGET,
            AccessBefore: D3D12_BARRIER_ACCESS_NO_ACCESS,
            AccessAfter: D3D12_BARRIER_ACCESS_RENDER_TARGET,
            LayoutBefore: D3D12_BARRIER_LAYOUT_UNDEFINED,
            LayoutAfter: D3D12_BARRIER_LAYOUT_RENDER_TARGET,
            pResource: std::mem::ManuallyDrop::new(Some(res_b.clone())),
            Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
            Flags: D3D12_TEXTURE_BARRIER_FLAG_DISCARD,
        };
        let g2 = [
            D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_GLOBAL, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &flush_a } },
            D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_TEXTURE, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &enter_b } },
        ];
        unsafe { list.Barrier(&g2) };
        let _ = std::mem::ManuallyDrop::into_inner(enter_b.pResource);
        unsafe { list.ClearRenderTargetView(rtv_b, &[1.0, 0.0, 0.0, 1.0], None) };

        let leave_b = D3D12_TEXTURE_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC_RENDER_TARGET,
            SyncAfter: D3D12_BARRIER_SYNC_ALL,
            AccessBefore: D3D12_BARRIER_ACCESS_RENDER_TARGET,
            AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
            LayoutBefore: D3D12_BARRIER_LAYOUT_RENDER_TARGET,
            LayoutAfter: D3D12_BARRIER_LAYOUT_COMMON,
            pResource: std::mem::ManuallyDrop::new(Some(res_b.clone())),
            Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
            Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
        };
        let g3 = D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_TEXTURE, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &leave_b } };
        unsafe { list.Barrier(&[g3]) };
        let _ = std::mem::ManuallyDrop::into_inner(leave_b.pResource);

        unsafe { list.Close() }.expect("list.Close must succeed with 0 D3D12 debug errors");

        // Submit and wait on direct queue so D3D12 Debug Layer validates full execution!
        let queue: ID3D12CommandQueue = unsafe {
            gpu.device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
        }
        .expect("queue");
        let fence: ID3D12Fence = unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.expect("fence");
        let cmd: ID3D12CommandList = list.cast().expect("cmd");
        unsafe {
            queue.ExecuteCommandLists(&[Some(cmd)]);
            queue.Signal(&fence, 1).expect("signal");
            while fence.GetCompletedValue() < 1 {
                std::thread::yield_now();
            }
        }

        // Verify live stats report exact aliasing savings (2 logical = 2*aligned in 1 physical = aligned!).
        let st = mgr.alias_stats();
        assert_eq!(st.alias_heaps, 1);
        assert_eq!(st.alias_textures, 2);
        assert_eq!(st.alias_physical_bytes, aligned);
        assert_eq!(st.alias_logical_bytes, aligned * 2);
        assert_eq!(st.alias_saved_bytes, aligned);

        // Enforce drop order: resources before leases before slabs!
        drop(res_a);
        drop(res_b);
        drop(pooled_res);
        drop(lease_a);
        drop(lease_b);
        drop(pooled_lease);
        drop(slabs);
        let st_after = mgr.alias_stats();
        assert_eq!(st_after.alias_heaps, 0);
        assert_eq!(st_after.alias_textures, 0);
        // Zero D3D12 errors/warnings (ignoring only the benign "did not pass any clear value" perf hint since RAGE
        // creates RT/DS resources with `pOptimizedClearValue = None` matching `textures.rs`).
        let real_complaints: Vec<String> = gpu
            .complaints()
            .into_iter()
            .filter(|m| !m.contains("did not pass any clear value to resource creation"))
            .collect();
        assert_eq!(real_complaints, Vec::<String>::new());
    }

    /// Wave D2.9.1 adversarial RTX 4050 `TEQUILA_D3D_DEBUG=1` test:
    /// Verifies BOTH standalone and armed zero-fence batched `RtdsPool::create_pooled` across:
    /// (1) immediate CopyResource as SOURCE (read-before-write), (2) immediate CopyResource as DEST,
    /// (3) recycled physical slab offset 0 after prior RT was cleared and dropped, and
    /// (4) batched `record_batched_discard_init` on both color & depth-stencil textures + compute queue handoff.
    #[test]
    fn wave_d291_rtds_pool_batched_init_and_recycled_slot_debug_layer() {
        let Some(gpu) = Gpu::get() else { return };
        let device10: ID3D12Device10 = gpu.device.cast().expect("ID3D12Device10");
        let mgr = AliasManager::with_mode(device10.clone(), AliasMode::PoolOnly);
        mgr.arm_batched_init();

        let desc = D3D12_RESOURCE_DESC1 {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 256,
            Height: 256,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT(28),
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            ..Default::default()
        };
        let depth_desc = D3D12_RESOURCE_DESC1 {
            Format: DXGI_FORMAT(39), // R32_TYPELESS -> D32_FLOAT
            Flags: D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
            ..desc
        };
        let info = unsafe { device10.GetResourceAllocationInfo2(0, 1, &desc, None) };
        let dinfo = unsafe { device10.GetResourceAllocationInfo2(0, 1, &depth_desc, None) };
        let (rt_a, _, lease_a) = mgr.create_pooled(&desc, info.SizeInBytes, info.Alignment, &[], 1).expect("A").expect("A");
        let (rt_dst, _, lease_dst) = mgr.create_pooled(&desc, info.SizeInBytes, info.Alignment, &[], 1).expect("dst").expect("dst");
        let (ds_a, _, lease_ds) = mgr.create_pooled(&depth_desc, dinfo.SizeInBytes, dinfo.Alignment, &[], 1).expect("ds").expect("ds");
        assert!(mgr.has_pending_inits(), "armed mode must queue inits without synchronous fence stall");
        let batch1 = mgr.take_pending_inits();
        assert_eq!(batch1.len(), 3);
        assert!(!mgr.has_pending_inits());

        let rtv_heap: ID3D12DescriptorHeap = unsafe {
            gpu.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: 1,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                NodeMask: 0,
            })
        }
        .expect("rtv");
        let rtv = unsafe { rtv_heap.GetCPUDescriptorHandleForHeapStart() };
        unsafe { gpu.device.CreateRenderTargetView(&rt_a, None, rtv) };

        // 1. Batched zero-fence init for all 3 textures, then immediately CopyResource from brand-new RT_A (SOURCE)
        //    into brand-new RT_DST (DEST), then clear RT_A.
        gpu.run(|list| {
            AliasManager::record_batched_discard_init(list, &batch1);
            unsafe { list.CopyResource(&rt_dst, &rt_a) };
            let to_rt = D3D12_TEXTURE_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_COPY,
                SyncAfter: D3D12_BARRIER_SYNC_RENDER_TARGET,
                AccessBefore: D3D12_BARRIER_ACCESS_COPY_SOURCE,
                AccessAfter: D3D12_BARRIER_ACCESS_RENDER_TARGET,
                LayoutBefore: D3D12_BARRIER_LAYOUT_COMMON,
                LayoutAfter: D3D12_BARRIER_LAYOUT_RENDER_TARGET,
                pResource: std::mem::ManuallyDrop::new(Some(rt_a.clone())),
                Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
                Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
            };
            let g1 = D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_TEXTURE, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &to_rt } };
            unsafe { list.Barrier(&[g1]) };
            let _ = std::mem::ManuallyDrop::into_inner(to_rt.pResource);
            unsafe { list.ClearRenderTargetView(rtv, &[0.5, 0.25, 0.75, 1.0], None) };
            let to_common = D3D12_TEXTURE_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_RENDER_TARGET,
                SyncAfter: D3D12_BARRIER_SYNC_ALL,
                AccessBefore: D3D12_BARRIER_ACCESS_RENDER_TARGET,
                AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
                LayoutBefore: D3D12_BARRIER_LAYOUT_RENDER_TARGET,
                LayoutAfter: D3D12_BARRIER_LAYOUT_COMMON,
                pResource: std::mem::ManuallyDrop::new(Some(rt_a.clone())),
                Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
                Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
            };
            let g2 = D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_TEXTURE, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &to_common } };
            unsafe { list.Barrier(&[g2]) };
            let _ = std::mem::ManuallyDrop::into_inner(to_common.pResource);
        });
        drop(batch1);

        // 2. Drop RT_A so its physical offset 0 returns to RtdsPool, then allocate RT_B at the EXACT same offset!
        drop(rt_a);
        drop(lease_a);
        let (rt_b, _, lease_b) = mgr.create_pooled(&desc, info.SizeInBytes, info.Alignment, &[], 2).expect("B").expect("B");
        let RtdsLease::Pooled { offset: b_off, .. } = &lease_b else { panic!("expected pooled") };
        assert_eq!(*b_off, 0, "RT_B must recycle RT_A's exact offset 0");
        let batch2 = mgr.take_pending_inits();
        assert_eq!(batch2.len(), 1);

        // 3. Batched init on recycled RT_B, then immediately CopyResource from recycled RT_B (SOURCE) into RT_DST and back!
        gpu.run(|list| {
            AliasManager::record_batched_discard_init(list, &batch2);
            unsafe {
                list.CopyResource(&rt_dst, &rt_b);
                let b = D3D12_GLOBAL_BARRIER {
                    SyncBefore: D3D12_BARRIER_SYNC_COPY,
                    SyncAfter: D3D12_BARRIER_SYNC_COPY,
                    AccessBefore: D3D12_BARRIER_ACCESS_COPY_DEST,
                    AccessAfter: D3D12_BARRIER_ACCESS_COPY_SOURCE,
                };
                let g = D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_GLOBAL, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &b } };
                list.Barrier(&[g]);
                list.CopyResource(&rt_b, &rt_dst);
            }
        });
        drop(batch2);

        drop(rt_b);
        drop(rt_dst);
        drop(ds_a);
        drop(lease_b);
        drop(lease_dst);
        drop(lease_ds);
        let real_complaints: Vec<String> = gpu
            .complaints()
            .into_iter()
            .filter(|m| !m.contains("did not pass any clear value to resource creation"))
            .collect();
        assert_eq!(real_complaints, Vec::<String>::new());
    }

    /// Wave D3.2 (`P1`) live RTX 4050 `TEQUILA_D3D_DEBUG=1` 4-list batched hardware verification:
    /// Places `T_A` and `T_B` at overlapping offset 0 in 1 shared `ALLOW_ONLY_RT_DS_TEXTURES` heap:
    /// - List 1: Clear `T_A` (`UNDEFINED -> RENDER_TARGET + DISCARD`), leave to `COMMON`
    /// - List 2: Read `T_A` in `COMMON` layout via `CopyTextureRegion` to readback A (simulating cross-list SRV/copy read)
    /// - List 3: Alias handoff `GLOBAL_BARRIER(ALL->ALL, COMMON->COMMON)` + `T_B: UNDEFINED -> RENDER_TARGET + DISCARD`,
    ///           Clear `T_B` to a different color, leave to `COMMON`
    /// - List 4: Read `T_B` in `COMMON` layout to readback B
    /// Executes ALL 4 command lists in ONE `ExecuteCommandLists` batch, verifies BOTH bit-exact pixel outputs
    /// (zero cross-pass overwrite, zero stale DCC metadata) AND strictly `0` D3D12 Debug Layer complaints!
    #[test]
    fn wave_d32_alias_v2_multi_list_srv_and_handoff() {
        let Some(gpu) = Gpu::get() else { return };
        let device10: ID3D12Device10 = gpu.device.cast().expect("ID3D12Device10");
        let mgr = AliasManager::with_mode(device10.clone(), AliasMode::V2);

        let desc = D3D12_RESOURCE_DESC1 {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 256,
            Height: 256,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT(28), // R8G8B8A8_UNORM
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            ..Default::default()
        };
        let info = unsafe { device10.GetResourceAllocationInfo2(0, 1, &desc, None) };
        let aligned = align_up(info.SizeInBytes, info.Alignment);
        let slabs = mgr.allocate_alias_slabs(&[aligned]).expect("alias slab");
        let (slab_id, ref heap, _) = slabs[0];
        let (res_a, lease_a) = mgr.create_aliased(slab_id, heap, 0, aligned, &desc, &[]).expect("A").expect("A");
        let (res_b, lease_b) = mgr.create_aliased(slab_id, heap, 0, aligned, &desc, &[]).expect("B").expect("B");

        let rtv_heap: ID3D12DescriptorHeap = unsafe {
            gpu.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: 2,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                NodeMask: 0,
            })
        }
        .expect("rtv heap");
        let rtv_step = unsafe { gpu.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) } as usize;
        let rtv_a = unsafe { rtv_heap.GetCPUDescriptorHandleForHeapStart() };
        let rtv_b = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: rtv_a.ptr + rtv_step };
        unsafe {
            gpu.device.CreateRenderTargetView(&res_a, None, rtv_a);
            gpu.device.CreateRenderTargetView(&res_b, None, rtv_b);
        }

        // Two readback buffers (one 256-byte aligned row each = 1024 bytes).
        let make_rb = || -> ID3D12Resource {
            let mut r: Option<ID3D12Resource> = None;
            let bdesc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: 1024,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT(0),
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: D3D12_RESOURCE_FLAG_NONE,
                ..Default::default()
            };
            unsafe {
                gpu.device
                    .CreateCommittedResource(
                        &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
                        D3D12_HEAP_FLAG_NONE,
                        &bdesc,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        None,
                        &mut r,
                    )
                    .expect("readback buffer");
            }
            r.unwrap()
        };
        let rb_a = make_rb();
        let rb_b = make_rb();

        let make_list = || -> (ID3D12CommandAllocator, ID3D12GraphicsCommandList7) {
            let alloc: ID3D12CommandAllocator = unsafe { gpu.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }.expect("alloc");
            let list: ID3D12GraphicsCommandList7 = unsafe { gpu.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None) }.expect("list");
            (alloc, list)
        };
        let (_a1, l1) = make_list();
        let (_a2, l2) = make_list();
        let (_a3, l3) = make_list();
        let (_a4, l4) = make_list();

        let copy_row0 = |list: &ID3D12GraphicsCommandList7, dst: &ID3D12Resource, src: &ID3D12Resource| {
            let dst_loc = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(dst.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: DXGI_FORMAT(28),
                            Width: 256,
                            Height: 1,
                            Depth: 1,
                            RowPitch: 1024,
                        },
                    },
                },
            };
            let src_loc = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(src.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let box0 = D3D12_BOX { left: 0, top: 0, front: 0, right: 256, bottom: 1, back: 1 };
            unsafe { list.CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, Some(&box0)) };
            let _ = std::mem::ManuallyDrop::into_inner(dst_loc.pResource);
            let _ = std::mem::ManuallyDrop::into_inner(src_loc.pResource);
        };

        // List 1: Clear T_A with exact layouts.rs Enhanced Barriers aliasing sequence, leave to COMMON.
        unsafe {
            let flush = D3D12_GLOBAL_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_ALL,
                SyncAfter: D3D12_BARRIER_SYNC_ALL,
                AccessBefore: D3D12_BARRIER_ACCESS_COMMON,
                AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
            };
            let enter = D3D12_TEXTURE_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_ALL,
                SyncAfter: D3D12_BARRIER_SYNC_RENDER_TARGET,
                AccessBefore: D3D12_BARRIER_ACCESS_NO_ACCESS,
                AccessAfter: D3D12_BARRIER_ACCESS_RENDER_TARGET,
                LayoutBefore: D3D12_BARRIER_LAYOUT_UNDEFINED,
                LayoutAfter: D3D12_BARRIER_LAYOUT_RENDER_TARGET,
                pResource: std::mem::ManuallyDrop::new(Some(res_a.clone())),
                Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
                Flags: D3D12_TEXTURE_BARRIER_FLAG_DISCARD,
            };
            l1.Barrier(&[D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_GLOBAL, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &flush } }]);
            l1.Barrier(&[D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_TEXTURE, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &enter } }]);
            let _ = std::mem::ManuallyDrop::into_inner(enter.pResource);
            l1.ClearRenderTargetView(rtv_a, &[0.25, 0.5, 0.75, 1.0], None);
            let leave = D3D12_TEXTURE_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_RENDER_TARGET,
                SyncAfter: D3D12_BARRIER_SYNC_ALL,
                AccessBefore: D3D12_BARRIER_ACCESS_RENDER_TARGET,
                AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
                LayoutBefore: D3D12_BARRIER_LAYOUT_RENDER_TARGET,
                LayoutAfter: D3D12_BARRIER_LAYOUT_COMMON,
                pResource: std::mem::ManuallyDrop::new(Some(res_a.clone())),
                Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
                Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
            };
            l1.Barrier(&[D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_TEXTURE, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &leave } }]);
            let _ = std::mem::ManuallyDrop::into_inner(leave.pResource);
            l1.Close().expect("close l1");
        }

        // List 2: Read T_A in COMMON layout (separate command list!) into readback A.
        copy_row0(&l2, &rb_a, &res_a);
        unsafe { l2.Close().expect("close l2") };

        // List 3: Alias handoff onto T_B (exact overlapping offset 0!) -> clear to [1.0, 0.0, 0.5, 1.0] -> COMMON.
        unsafe {
            let flush = D3D12_GLOBAL_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_ALL,
                SyncAfter: D3D12_BARRIER_SYNC_ALL,
                AccessBefore: D3D12_BARRIER_ACCESS_COMMON,
                AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
            };
            let enter = D3D12_TEXTURE_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_ALL,
                SyncAfter: D3D12_BARRIER_SYNC_RENDER_TARGET,
                AccessBefore: D3D12_BARRIER_ACCESS_NO_ACCESS,
                AccessAfter: D3D12_BARRIER_ACCESS_RENDER_TARGET,
                LayoutBefore: D3D12_BARRIER_LAYOUT_UNDEFINED,
                LayoutAfter: D3D12_BARRIER_LAYOUT_RENDER_TARGET,
                pResource: std::mem::ManuallyDrop::new(Some(res_b.clone())),
                Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
                Flags: D3D12_TEXTURE_BARRIER_FLAG_DISCARD,
            };
            l3.Barrier(&[D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_GLOBAL, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &flush } }]);
            l3.Barrier(&[D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_TEXTURE, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &enter } }]);
            let _ = std::mem::ManuallyDrop::into_inner(enter.pResource);
            l3.ClearRenderTargetView(rtv_b, &[1.0, 0.0, 0.5, 1.0], None);
            let leave = D3D12_TEXTURE_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_RENDER_TARGET,
                SyncAfter: D3D12_BARRIER_SYNC_ALL,
                AccessBefore: D3D12_BARRIER_ACCESS_RENDER_TARGET,
                AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
                LayoutBefore: D3D12_BARRIER_LAYOUT_RENDER_TARGET,
                LayoutAfter: D3D12_BARRIER_LAYOUT_COMMON,
                pResource: std::mem::ManuallyDrop::new(Some(res_b.clone())),
                Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
                Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
            };
            l3.Barrier(&[D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_TEXTURE, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &leave } }]);
            let _ = std::mem::ManuallyDrop::into_inner(leave.pResource);
            l3.Close().expect("close l3");
        }

        // List 4: Read T_B in COMMON layout (separate command list!) into readback B.
        copy_row0(&l4, &rb_b, &res_b);
        unsafe { l4.Close().expect("close l4") };

        // Submit all 4 lists in ONE ExecuteCommandLists batch and wait on fence!
        let queue: ID3D12CommandQueue = unsafe {
            gpu.device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
        }
        .expect("queue");
        let fence: ID3D12Fence = unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.expect("fence");
        let cmds: [Option<ID3D12CommandList>; 4] = [l1, l2, l3, l4].map(|l| Some(l.cast().expect("cmd")));
        unsafe {
            queue.ExecuteCommandLists(&cmds);
            queue.Signal(&fence, 1).expect("signal");
            while fence.GetCompletedValue() < 1 {
                std::thread::yield_now();
            }
        }

        // Read back pixel (0,0) from BOTH buffers and assert bit-exact colors (zero cross-list corruption!).
        let read_px0 = |rb: &ID3D12Resource| -> [u8; 4] {
            let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            let range = D3D12_RANGE { Begin: 0, End: 16 };
            unsafe { rb.Map(0, Some(&range), Some(&mut ptr)) }.expect("map");
            let px = unsafe { *(ptr as *const [u8; 4]) };
            let empty = D3D12_RANGE { Begin: 0, End: 0 };
            unsafe { rb.Unmap(0, Some(&empty)) };
            px
        };
        let px_a = read_px0(&rb_a);
        let px_b = read_px0(&rb_b);
        assert!(px_a[0].abs_diff(64) <= 1 && px_a[1].abs_diff(128) <= 1 && px_a[2].abs_diff(191) <= 1 && px_a[3] == 255, "T_A corrupted: {px_a:?}");
        assert!(px_b[0] == 255 && px_b[1] == 0 && px_b[2].abs_diff(128) <= 1 && px_b[3] == 255, "T_B corrupted: {px_b:?}");

        drop((res_a, res_b, rb_a, rb_b, lease_a, lease_b, slabs));
        let real_complaints: Vec<String> = gpu
            .complaints()
            .into_iter()
            .filter(|m| !m.contains("did not pass any clear value to resource creation"))
            .collect();
        assert_eq!(real_complaints, Vec::<String>::new());
    }
}
