//! The card this renderer draws with (`docs/PC_RENDER.md`, "The card"): which one, what it has to be able to do, its device.
//!
//! A console has one chip, and the game was built for it. A PC has any card or several, so what the game takes for granted is asked here, once and
//! before anything is made: a card that is not enough is named together with all it lacks.
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Interface, PCSTR};

use super::{crash, cvv, driver_profile, sampler_places};
use crate::d3d::err;

/// What this renderer cannot do without, as far as a device says it can.
#[derive(Clone, Copy, Debug, Default)]
struct Can {
    /// Shader models, 0x66 and so on; the tiers of the rest.
    model: i32,
    binding: i32,
    tiles: i32,
    mesh: i32,
    rays: i32,
    barriers: bool,
    in_place: bool,
}

/// What the device says about one group of what it can; noughts if it does not know the group.
///
/// # Safety
/// `T` is the structure for `group`.
unsafe fn asked<T: Default>(device: &ID3D12Device, group: D3D12_FEATURE) -> T {
    let mut said = T::default();
    // SAFETY: the caller's: a structure of the size the query writes.
    let known = unsafe { device.CheckFeatureSupport(group, (&raw mut said).cast(), size_of::<T>() as u32) }.is_ok();
    if known { said } else { T::default() }
}

impl Can {
    fn of(device: &ID3D12Device, vendor: u32) -> Can {
        // (This one says how much of what it is asked for there is.)
        let mut model = D3D12_FEATURE_DATA_SHADER_MODEL { HighestShaderModel: D3D_SHADER_MODEL_6_6 };
        // SAFETY: plain queries, each with the structure it is for.
        unsafe {
            let known = device.CheckFeatureSupport(D3D12_FEATURE_SHADER_MODEL, (&raw mut model).cast(), size_of_val(&model) as u32).is_ok();
            let plain: D3D12_FEATURE_DATA_D3D12_OPTIONS = asked(device, D3D12_FEATURE_D3D12_OPTIONS);
            Can {
                model: if known { model.HighestShaderModel.0 } else { 0 },
                binding: plain.ResourceBindingTier.0,
                tiles: plain.TiledResourcesTier.0,
                mesh: asked::<D3D12_FEATURE_DATA_D3D12_OPTIONS7>(device, D3D12_FEATURE_D3D12_OPTIONS7).MeshShaderTier.0,
                rays: asked::<D3D12_FEATURE_DATA_D3D12_OPTIONS5>(device, D3D12_FEATURE_D3D12_OPTIONS5).RaytracingTier.0,
                barriers: asked::<D3D12_FEATURE_DATA_D3D12_OPTIONS12>(device, D3D12_FEATURE_D3D12_OPTIONS12).EnhancedBarriersSupported.as_bool(),
                in_place: cvv::there(device, vendor),
            }
        }
    }

    fn lacks(&self) -> Vec<&'static str> {
        [
            (self.model >= D3D_SHADER_MODEL_6_6.0, "programs of shader model 6.6"),
            (self.binding >= D3D12_RESOURCE_BINDING_TIER_3.0, "room for a million views at once (resource binding tier 3)"),
            (self.tiles >= D3D12_TILED_RESOURCES_TIER_2.0, "memory filled in piece by piece (tiled resources tier 2)"),
            (self.mesh >= D3D12_MESH_SHADER_TIER_1.0, "mesh shaders"),
            (self.rays >= D3D12_RAYTRACING_TIER_1_1.0, "ray tracing out of ordinary programs (DXR 1.1)"),
            (self.barriers, "enhanced barriers"),
            (self.in_place, "memory the processor writes in place (is Resizable BAR on in the computer's firmware?)"),
        ]
        .into_iter()
        .filter(|(can, _)| !can)
        .map(|(_, what)| what)
        .collect()
    }
}

/// The card's device and the queue for graphics, once [`make`] has made them, and the bytes of memory it has.
pub(super) struct Card {
    pub(super) device: ID3D12Device,
    pub(super) graphics: ID3D12CommandQueue,
    pub(super) memory: u64,
    /// Who made it (PCI's number).
    pub(super) vendor: u32,
    /// (Kept, so that the samplers keep their places.)
    _samplers: Vec<ID3D12RootSignature>,
}

static CARD: OnceLock<Card> = OnceLock::new();

pub(super) fn get() -> Option<&'static Card> {
    CARD.get()
}

/// What this process has of the card's own memory, and how much it may have: what Windows gives it (beyond that, some of it is put
/// away elsewhere), or less if the player says so ([`super::limit`]).
pub(super) fn memory_used() -> Option<[u64; 2]> {
    memory_of(DXGI_MEMORY_SEGMENT_GROUP_LOCAL).map(|[used, room]| [used, super::limit::of(room)])
}

/// So much of what Windows gives us is left free, or the card's memory is short.
const SHORT: u64 = 768 << 20;
/// Safety headroom kept below physical VRAM on < 12 GiB cards before proactive stream clamping triggers.
pub(crate) const SAFETY_HEADROOM_BYTES: u64 = 350 << 20;
const SMALL_VRAM_THRESHOLD: u64 = 12 << 30;
const DXGI_SLACK_CAP_BYTES: u64 = 450 << 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LocalVram {
    pub(crate) used: u64,
    pub(crate) dxgi_budget: u64,
    pub(crate) physical: u64,
    pub(crate) headroom_target: u64,
}

static IS_SHORT: AtomicBool = AtomicBool::new(false);
/// Cached bytes by which local VRAM usage exceeds the DXGI budget (`used.saturating_sub(room)`).
static OVER_BUDGET: AtomicU64 = AtomicU64::new(0);
/// Cached latest local VRAM usage (bytes) from DXGI local-memory queries.
static LAST_USED: AtomicU64 = AtomicU64::new(0);
/// Cached latest local DXGI budget (bytes, after any player limit).
static LAST_BUDGET: AtomicU64 = AtomicU64::new(0);
/// Cached proactive headroom target (bytes) computed from physical VRAM and DXGI budget.
static LAST_HEADROOM: AtomicU64 = AtomicU64::new(0);
/// Optional user VRAM budget cap in bytes (`0` = Auto). Controlled live from F10 Advanced Options (`vram_budget_cap`).
static USER_VRAM_CAP_BYTES: AtomicU64 = AtomicU64::new(0);

/// Sets an explicit live local VRAM ceiling in MiB (`None` or `Some(0)` restores Auto).
pub(crate) fn set_vram_budget_cap_mb(mb: Option<u64>) {
    let bytes = mb.filter(|&m| m >= 2048).map_or(0, |m| m << 20);
    let prev = USER_VRAM_CAP_BYTES.swap(bytes, Relaxed);
    if prev != bytes {
        tracing::info!(cap_mib = bytes >> 20, "vram: live VRAM budget cap updated (0=auto)");
    }
}

/// Active user-selected VRAM ceiling in bytes (`0` when Auto).
pub(crate) fn user_vram_cap_bytes() -> u64 {
    USER_VRAM_CAP_BYTES.load(Relaxed)
}

/// Until when it counts as short whatever Windows says, for memory was refused ([`again`]).
static REFUSED: Mutex<Option<Instant>> = Mutex::new(None);

pub(crate) fn compute_headroom_target(dxgi_budget: u64, physical: u64) -> u64 {
    let base = if physical > 0 && physical < SMALL_VRAM_THRESHOLD {
        let phys_cap = physical.saturating_sub(SAFETY_HEADROOM_BYTES);
        if dxgi_budget > 0 {
            phys_cap.min(dxgi_budget.saturating_add(DXGI_SLACK_CAP_BYTES))
        } else {
            phys_cap
        }
    } else {
        dxgi_budget
    };
    let user_cap = USER_VRAM_CAP_BYTES.load(Relaxed);
    if user_cap > 0 {
        let user_target = user_cap.saturating_sub(SAFETY_HEADROOM_BYTES).max(2048 << 20);
        if base > 0 { base.min(user_target) } else { user_target }
    } else {
        base
    }
}

/// Updates cached over-budget pressure and proactive headroom snapshot from a fresh DXGI local-memory query.
pub(super) fn note_memory(used: u64, room: u64) {
    let physical = physical_vram_bytes();
    let headroom = compute_headroom_target(room, physical);
    LAST_USED.store(used, Relaxed);
    LAST_BUDGET.store(room, Relaxed);
    LAST_HEADROOM.store(headroom, Relaxed);
    OVER_BUDGET.store(used.saturating_sub(room), Relaxed);
}

/// Lock-free snapshot of the card's latest local VRAM usage, DXGI budget, physical VRAM, and headroom target.
pub(crate) fn local_vram_snapshot() -> LocalVram {
    let used = LAST_USED.load(Relaxed);
    let dxgi_budget = LAST_BUDGET.load(Relaxed);
    let physical = physical_vram_bytes();
    let stored_headroom = LAST_HEADROOM.load(Relaxed);
    let headroom_target = if stored_headroom > 0 {
        stored_headroom
    } else {
        compute_headroom_target(dxgi_budget, physical)
    };
    LocalVram { used, dxgi_budget, physical, headroom_target }
}

/// Cached bytes over the local DXGI budget (`0` while within budget).
pub(super) fn over_budget_bytes() -> u64 {
    OVER_BUDGET.load(Relaxed)
}

/// Dedicated physical VRAM of the active GPU (`0` before card init).
pub(super) fn physical_vram_bytes() -> u64 {
    CARD.get().map_or(0, |c| c.memory)
}

/// Cached bytes by which local VRAM usage exceeds physical GPU memory (`0` while within physical VRAM).
pub(super) fn physical_overflow_bytes() -> u64 {
    let phys = physical_vram_bytes();
    if phys == 0 {
        return 0;
    }
    LAST_USED.load(Relaxed).saturating_sub(phys)
}

/// Only frame-end polling shares a sample. Allocations and diagnostics still ask DXGI directly.
#[derive(Default)]
struct LookCache {
    sample: Mutex<Option<(Instant, u64, u64)>>,
    invalid: AtomicBool,
}

static LOOK_CACHE: LookCache = LookCache { sample: Mutex::new(None), invalid: AtomicBool::new(false) };

impl LookCache {
    /// Returns `(sample, fresh)` where `fresh` is `true` only when DXGI was queried anew (not a cached repeat).
    fn poll_fresh(&self, now: Instant, enabled: bool, query: impl FnOnce() -> Option<[u64; 2]>) -> (Option<[u64; 2]>, bool) {
        if !enabled {
            return (query(), true);
        }
        let mut sample = self.sample.lock().unwrap_or_else(PoisonError::into_inner);
        // Clear before querying so a refusal racing DXGI still forces another poll next frame.
        if !self.invalid.swap(false, Relaxed)
            && let Some((at, used, budget)) = *sample
            && now.duration_since(at) < Duration::from_millis(50)
        {
            return (Some([used, budget]), false);
        }
        let memory = query();
        *sample = memory.map(|[used, budget]| (now, used, budget));
        (memory, memory.is_some())
    }

    #[cfg(test)]
    fn poll(&self, now: Instant, enabled: bool, query: impl FnOnce() -> Option<[u64; 2]>) -> Option<[u64; 2]> {
        self.poll_fresh(now, enabled, query).0
    }

    fn invalidate(&self) {
        // An allocator holding its own lock must never wait for a driver query.
        self.invalid.store(true, Relaxed);
    }
}

/// Wave D2.7.2 live self-adjusting closed-loop `SpillGuard`:
/// - Never fires in steady-state `room .. physical_vram` (`5.15–5.92 GiB` on 6 GB RTX 4050 — fixing D2.7.1's
///   `> 600` blind `1.15 s` empty-heap destructions that added `+130–400 ms/s` driver churn & `-1.3 FPS` at `5.5–5.85G`).
/// - Dynamically scales threshold to `physical_vram.max(room + 512 MiB) + backoff_bytes` (works on 6/8/12/16+ GB cards).
/// - Uses lock-free live frame-time EMA (`frames::is_strained_for`) to stay quiet when FPS is locked and act fast
///   (`~300 ms`) when FPS is actually strained above physical VRAM, keeping `1` warm spare per kind unless in severe
///   physical overcommit (`>= physical + 256 MiB`).
/// - Closed-loop feedback: if a trim freed `0 B` or VRAM bounced back without improving FPS, exponentially backs off
///   cooldown (`3 s → 6 s → 12 s → 24 s`) and raises threshold `+128 MiB` (up to `+512 MiB`); if a trim freed
///   `>= 8 MiB` and actually relieved VRAM or improved FPS, stays snappy (`3 s`) and relaxes threshold back down.
/// - Kill-switch: `LARP_PC_SPILL_TRIM=0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TrimPlan {
    trim_number: u64,
    min_age: Duration,
    keep_spare_per_kind: usize,
    /// When strained above physical VRAM (`> phys`, `0` extra margin in Wave D2.7.4), also non-blockingly sweep empty
    /// placed texture heaps and excess empty `space` dealt heaps (keeping `keep_spare_space` warm spares).
    multi_pool: bool,
    keep_spare_space: usize,
}

struct SpillGuard {
    over_streak: u32,
    calm_streak: u32,
    cooldown: u32,
    cooldown_polls: u32,
    backoff_bytes: u64,
    trims: u64,
    /// Snapshot of the last trim awaiting closed-loop effectiveness evaluation when cooldown finishes.
    last_trim: Option<(u64, u32, u64)>,
}

impl SpillGuard {
    const STREAK_STRAINED: u32 = 6;   // ~300 ms sustained when FPS is dropping
    const STREAK_HEALTHY: u32 = 16;   // ~800 ms sustained when FPS is locked
    const CALM_RELAX_POLLS: u32 = 30; // ~1.5 s sustained <= physical VRAM to step down backoff
    const COOLDOWN_BASE: u32 = 60;    // ~3.0 s at 50 ms fresh polls
    const COOLDOWN_MAX: u32 = 480;    // ~24.0 s max backoff when trims are ineffective
    const BACKOFF_STEP: u64 = 128 << 20;
    const BACKOFF_MAX: u64 = 512 << 20;
    const SEVERE_MARGIN: u64 = 256 << 20;
    /// Wave D2.7.4: lowered from `32 MiB` to `8 MiB` (`2+` `4 MiB` `space`/`TexPool` heaps) so genuine multi-pool
    /// relief (`16–24 MiB` reclaimed) is credited instead of falsely escalating backoff to `24 s / +384 MiB`.
    const MIN_EFFECTIVE_BYTES: u64 = 8 << 20;

    const fn new() -> Self {
        Self {
            over_streak: 0,
            calm_streak: 0,
            cooldown: 0,
            cooldown_polls: Self::COOLDOWN_BASE,
            backoff_bytes: 0,
            trims: 0,
            last_trim: None,
        }
    }

    fn base_threshold(room: u64, physical: u64) -> u64 {
        physical.max(room.saturating_add(512 << 20))
    }

    fn observe(&mut self, fresh: bool, used: u64, room: u64, physical: u64, ema_us: u32, target_us: u32) -> Option<TrimPlan> {
        if !fresh || room == 0 {
            return None;
        }
        // Clean relief below DXGI budget: immediately reset pressure state and backoff.
        if used <= room {
            self.over_streak = 0;
            self.calm_streak = 0;
            self.backoff_bytes = 0;
            self.cooldown_polls = Self::COOLDOWN_BASE;
            self.last_trim = None;
            if self.cooldown > 0 {
                self.cooldown -= 1;
            }
            return None;
        }
        let base = Self::base_threshold(room, physical);
        if self.cooldown > 0 {
            self.cooldown -= 1;
            if self.cooldown == 0
                && let Some((prev_used, prev_ema, freed_bytes)) = self.last_trim.take()
            {
                let vram_relieved = used <= base || used.saturating_add(Self::MIN_EFFECTIVE_BYTES) < prev_used;
                let fps_improved = prev_ema > 0 && ema_us > 0 && ema_us.saturating_add(1_000) < prev_ema;
                if freed_bytes >= Self::MIN_EFFECTIVE_BYTES && (vram_relieved || fps_improved) {
                    self.cooldown_polls = (self.cooldown_polls / 2).max(Self::COOLDOWN_BASE);
                    self.backoff_bytes = self.backoff_bytes.saturating_sub(Self::BACKOFF_STEP);
                } else {
                    self.cooldown_polls = (self.cooldown_polls.saturating_mul(2)).min(Self::COOLDOWN_MAX);
                    self.backoff_bytes = (self.backoff_bytes + Self::BACKOFF_STEP).min(Self::BACKOFF_MAX);
                }
            }
            if used <= base {
                self.over_streak = 0;
                self.calm_streak = self.calm_streak.saturating_add(1);
                if self.calm_streak >= Self::CALM_RELAX_POLLS
                    && (self.backoff_bytes > 0 || self.cooldown_polls > Self::COOLDOWN_BASE)
                {
                    self.backoff_bytes = self.backoff_bytes.saturating_sub(Self::BACKOFF_STEP);
                    self.cooldown_polls = (self.cooldown_polls / 2).max(Self::COOLDOWN_BASE);
                    self.calm_streak = 0;
                }
            } else {
                self.calm_streak = 0;
            }
            return None;
        }

        // Wave D2.7.3: steady-state 720p runs cleanly between DXGI `room` (5,152 MiB) and physical VRAM
        // (`base` = 5,920 MiB). Smoothly relax backoff whenever VRAM stays <= `base` for ~1.5 s so a transient
        // spike's +512 MiB / 24 s backoff never stays stuck for the rest of the session.
        if used <= base {
            self.over_streak = 0;
            if self.backoff_bytes > 0 || self.cooldown_polls > Self::COOLDOWN_BASE {
                self.calm_streak = self.calm_streak.saturating_add(1);
                if self.calm_streak >= Self::CALM_RELAX_POLLS {
                    self.backoff_bytes = self.backoff_bytes.saturating_sub(Self::BACKOFF_STEP);
                    self.cooldown_polls = (self.cooldown_polls / 2).max(Self::COOLDOWN_BASE);
                    self.calm_streak = 0;
                }
            } else {
                self.calm_streak = 0;
            }
            return None;
        }

        self.calm_streak = 0;
        let threshold = base.saturating_add(self.backoff_bytes);
        if used <= threshold {
            self.over_streak = 0;
            return None;
        }

        let strained = super::frames::is_strained_for(ema_us, target_us);
        let need_streak = if strained { Self::STREAK_STRAINED } else { Self::STREAK_HEALTHY };
        self.over_streak = self.over_streak.saturating_add(1);
        if self.over_streak < need_streak {
            return None;
        }

        self.over_streak = 0;
        self.trims = self.trims.saturating_add(1);
        // Wave D2.7.4: engage multi-pool immediately above physical VRAM whenever strained (`0` extra margin)
        // so trims at `5,924–6,048 MiB` reclaim idle `space`/`TexPool` heaps instead of hitting `files_mib=0` backoff.
        let multi_pool = strained;
        let severe = strained && used >= base.saturating_add(Self::SEVERE_MARGIN);
        // Wave V4.1: preserve >= 3 warm `space` heaps (12 MiB) normally and >= 2 (8 MiB) even in severe
        // overcommit so `space_slack` never drains to `0 MiB` ahead of a zone-transition buffer burst.
        let (min_age, keep_spare_per_kind, keep_spare_space) = if severe {
            (Duration::from_millis(200), 0, 2)
        } else {
            (Duration::from_millis(500), 1, 3)
        };
        Some(TrimPlan { trim_number: self.trims, min_age, keep_spare_per_kind, multi_pool, keep_spare_space })
    }

    fn record_result(&mut self, used: u64, ema_us: u32, freed_bytes: u64) {
        if freed_bytes == 0 {
            // Nothing idle to reclaim: back off immediately without wasting further lock/DXGI probes.
            self.cooldown_polls = (self.cooldown_polls.saturating_mul(2)).min(Self::COOLDOWN_MAX);
            self.backoff_bytes = (self.backoff_bytes + Self::BACKOFF_STEP).min(Self::BACKOFF_MAX);
            self.cooldown = self.cooldown_polls;
            self.last_trim = None;
        } else {
            self.cooldown = self.cooldown_polls;
            self.last_trim = Some((used, ema_us, freed_bytes));
        }
    }
}

static SPILL_GUARD: Mutex<SpillGuard> = Mutex::new(SpillGuard::new());
/// Wave D2.9.2 pre-cliff proactive multi-pool trim cadence (`40` fresh 50 ms polls ≈ `2.0 s`) while
/// `headroom_target < used <= physical` so idle `files` / `space` / `TexPool` / `RtdsPool` / `rays` heaps
/// return to Windows BEFORE crossing the 5.85 GiB PCIe cliff without touching warm spares.
static PRE_CLIFF_POLLS: AtomicU32 = AtomicU32::new(0);
static PRE_CLIFF_TRIMS: AtomicU64 = AtomicU64::new(0);
const PRE_CLIFF_CADENCE_POLLS: u32 = 40;
/// Wave V4.1: wait 2.5 s (up from 1.5 s) and preserve 3 warm `space` heaps (12 MiB) so pre-cliff trims
/// never strip buffer headroom right before a zone-transition `CreateHeap` burst (`buffers 52.5 ms`).
const PRE_CLIFF_MIN_AGE: Duration = Duration::from_millis(2500);
const PRE_CLIFF_KEEP_SPARE_SPACE: usize = 3;

pub(super) fn spill_trim_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("LARP_PC_SPILL_TRIM"))
}

pub(super) fn invalidate_look_cache() {
    LOOK_CACHE.invalidate();
}

/// A frame ended: whether the card's memory is short is looked at anew.
pub(super) fn look() {
    static CACHE: OnceLock<bool> = OnceLock::new();
    let cache = *CACHE.get_or_init(|| super::dlss_inputs::says("LARP_PC_CARD_POLL_CACHE"));
    let (raw, fresh) = LOOK_CACHE.poll_fresh(Instant::now(), cache, || memory_of(DXGI_MEMORY_SEGMENT_GROUP_LOCAL));
    let memory = raw.map(|[used, room]| [used, super::limit::of(room)]);
    let refused = REFUSED.lock().unwrap_or_else(PoisonError::into_inner).is_some_and(|until| Instant::now() < until);
    let short = refused || memory.is_some_and(|[used, room]| room.saturating_sub(used) < SHORT);
    IS_SHORT.store(short, Relaxed);
    if let Some([used, room]) = memory {
        note_memory(used, room);
        if spill_trim_on() && fresh {
            let physical = physical_vram_bytes();
            let ema_us = super::frames::ema_frame_us();
            let target_us = super::frames::target_frame_us();
            let plan = SPILL_GUARD
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .observe(fresh, used, room, physical, ema_us, target_us);
            if let Some(plan) = plan {
                let (files_heaps, files_bytes) = super::files_card::trim_empties(plan.min_age, plan.keep_spare_per_kind);
                // Wave D2.7.4: if `files_card` has no empty heaps to yield during an over-physical trim, always
                // cascade into non-blocking `space`/`TexPool` empty-heap trimming before declaring 0 B backoff.
                let used_multi_pool = plan.multi_pool || files_bytes == 0;
                let (extra_heaps, extra_bytes) = if used_multi_pool {
                    super::hooks::trim_renderer_empties(plan.min_age, plan.keep_spare_per_kind, plan.keep_spare_space)
                } else {
                    (0, 0)
                };
                let freed_heaps = files_heaps.saturating_add(extra_heaps);
                let freed_bytes = files_bytes.saturating_add(extra_bytes);
                let (next_cooldown, next_backoff_mib) = {
                    let mut guard = SPILL_GUARD.lock().unwrap_or_else(PoisonError::into_inner);
                    guard.record_result(used, ema_us, freed_bytes);
                    (guard.cooldown_polls, guard.backoff_bytes >> 20)
                };
                if freed_bytes > 0 {
                    invalidate_look_cache();
                }
                if plan.trim_number <= 8 || plan.trim_number.is_power_of_two() {
                    tracing::info!(
                        trims = plan.trim_number,
                        used_mib = used >> 20,
                        room_mib = room >> 20,
                        phys_mib = physical >> 20,
                        ema_ms = ema_us as f32 / 1000.0,
                        freed_heaps,
                        freed_mib = freed_bytes >> 20,
                        files_mib = files_bytes >> 20,
                        extra_mib = extra_bytes >> 20,
                        multi_pool = used_multi_pool,
                        keep_spare = plan.keep_spare_per_kind,
                        cooldown_polls = next_cooldown,
                        backoff_mib = next_backoff_mib,
                        "PC renderer: adaptive spill guard evaluated over-physical VRAM"
                    );
                }
            } else if crate::system::pool_size::stream_clamp_enabled()
                && physical > 0
                && physical < SMALL_VRAM_THRESHOLD
            {
                let headroom = compute_headroom_target(room, physical);
                if used > headroom && used <= physical {
                    let polls = PRE_CLIFF_POLLS.fetch_add(1, Relaxed) + 1;
                    if polls >= PRE_CLIFF_CADENCE_POLLS {
                        PRE_CLIFF_POLLS.store(0, Relaxed);
                        let (files_heaps, files_bytes) = super::files_card::trim_empties(PRE_CLIFF_MIN_AGE, 1);
                        let (extra_heaps, extra_bytes) = super::hooks::trim_renderer_empties(PRE_CLIFF_MIN_AGE, 1, PRE_CLIFF_KEEP_SPARE_SPACE);
                        let freed_bytes = files_bytes.saturating_add(extra_bytes);
                        if freed_bytes > 0 {
                            invalidate_look_cache();
                            let n = PRE_CLIFF_TRIMS.fetch_add(1, Relaxed) + 1;
                            if n <= 8 || n.is_power_of_two() {
                                tracing::info!(
                                    trims = n,
                                    used_mib = used >> 20,
                                    headroom_mib = headroom >> 20,
                                    phys_mib = physical >> 20,
                                    freed_heaps = files_heaps.saturating_add(extra_heaps),
                                    freed_mib = freed_bytes >> 20,
                                    files_mib = files_bytes >> 20,
                                    extra_mib = extra_bytes >> 20,
                                    "PC renderer: proactive pre-cliff empty-heap trim reclaimed VRAM"
                                );
                            }
                        }
                    }
                } else {
                    PRE_CLIFF_POLLS.store(0, Relaxed);
                }
            }
        }
    }
}

/// Makes something that takes memory of the card's. If there is none to be had, `give` gives back what nobody uses, all others give back theirs in the
/// next frames, and it is tried once more. From Tequila's `crates/larp-gpu/src/cardmem/commit.rs` (GPL-3.0-or-later); `LARP_COMMIT_GIVE_BACK=0`: once is
/// enough.
pub(super) fn again<T>(mut make: impl FnMut() -> windows::core::Result<T>, give: impl FnOnce()) -> windows::core::Result<T> {
    static ON: OnceLock<bool> = OnceLock::new();
    static SAID: AtomicUsize = AtomicUsize::new(0);
    // (No memory; the same of Windows; no more that Windows could promise.)
    const NONE: [u32; 3] = [0x8007_000e, 0x8007_0008, 0x8007_05af];
    let first = make();
    let Err(why) = &first else { return first };
    let on = || *ON.get_or_init(|| !std::env::var("LARP_COMMIT_GIVE_BACK").is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")));
    if !NONE.contains(&(why.code().0 as u32)) {
        return first;
    }
    invalidate_look_cache();
    if !on() {
        return first;
    }
    *REFUSED.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now() + KEPT);
    IS_SHORT.store(true, Relaxed);
    give();
    let second = make().inspect_err(|_| invalidate_look_cache());
    if SAID.fetch_add(1, Relaxed) < 8 {
        let memory = memory().map_or(String::new(), |memory| format!("; {}", memory_line(memory)));
        tracing::warn!("PC renderer: memory was refused ({why}); tried once more: {}{memory}", if second.is_ok() { "there" } else { "refused again" });
    }
    second
}

/// Whether the card's memory is short: what is only kept for the next one who might want it goes back at once then.
pub(super) fn short() -> bool {
    IS_SHORT.load(Relaxed)
}

/// What is kept for so long with nothing in it is not wanted any more.
const KEPT: Duration = Duration::from_secs(5);
/// Under short VRAM pressure, keep empty heaps for 1.5 s (matching 45 frames at 30 FPS) rather than returning them
/// at 0 ms and triggering immediate `CreateHeap` churn on the next frame.
const KEPT_SHORT: Duration = Duration::from_millis(1500);

/// Whether memory nothing has been in since then goes back to the card. (By the clock and not by frames alone: those are longest when there is not
/// enough memory.)
pub(super) fn is_done_with(since: Instant) -> bool {
    let ttl = if short() { KEPT_SHORT } else { KEPT };
    since.elapsed() >= ttl
}

/// Enables explicit D3D12 residency priorities (`MAXIMUM` BVH/arena, `HIGH` RT/DS & active heaps, `LOW` streamed
/// `files_card` world texture heaps; `LARP_RESIDENCY_PRIORITY=0` disables all priority hints cleanly).
pub(super) fn residency_priority_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_RESIDENCY_PRIORITY")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// This memory of the card's is to stay there when there is not enough for everybody. Windows puts away what counts least, and what it put away lies
/// in ordinary memory then, which the card reads fifty times slower, long after there is room again. By itself it holds textures that are drawn to
/// above all the rest; what a frame cannot do without comes to them or above them (`above`), and the textures of the files are the first to go.
pub(super) fn stays(device: &ID3D12Device, heap: &ID3D12Heap, above: bool) {
    if !residency_priority_on() {
        return;
    }
    let how = if above { D3D12_RESIDENCY_PRIORITY_MAXIMUM } else { D3D12_RESIDENCY_PRIORITY_HIGH };
    // SAFETY: a live heap; both lists live for the call. (If it fails the heap counts as others do.)
    let _ = unsafe { device.cast::<ID3D12Device1>().and_then(|d| d.SetResidencyPriority(1, &heap.cast().ok(), &how)) };
}

/// Marks a standalone committed D3D12 resource (e.g. every-frame RT/DS render targets) `HIGH` (or `MAXIMUM`)
/// residency priority so WDDM never evicts active render targets before `LOW`-priority streamed world textures.
/// Only call on committed resources (D3D12 forbids `SetResidencyPriority` on placed/reserved resources).
pub(super) fn stays_resource(device: &ID3D12Device, resource: &ID3D12Resource, above: bool) {
    if !residency_priority_on() {
        return;
    }
    let how = if above { D3D12_RESIDENCY_PRIORITY_MAXIMUM } else { D3D12_RESIDENCY_PRIORITY_HIGH };
    // SAFETY: a live committed resource cast to `ID3D12Pageable`.
    let _ = unsafe { device.cast::<ID3D12Device1>().and_then(|d| d.SetResidencyPriority(1, &resource.cast().ok(), &how)) };
}

/// Demotes an idle standalone committed D3D12 resource (e.g. cold RT/DS targets untouched for >= 6 s, such as
/// closed pause-map / cutscene / photo targets) to `D3D12_RESIDENCY_PRIORITY_MINIMUM` so WDDM pages idle targets
/// out to shared RAM first — even ahead of `LOW`-priority streamed `files_card` world textures.
/// Only call on committed resources (D3D12 forbids `SetResidencyPriority` on placed/reserved resources).
pub(super) fn minimum_priority_resource(device: &ID3D12Device, resource: &ID3D12Resource) {
    if !residency_priority_on() {
        return;
    }
    let how = D3D12_RESIDENCY_PRIORITY_MINIMUM;
    // SAFETY: a live committed resource cast to `ID3D12Pageable`.
    let _ = unsafe { device.cast::<ID3D12Device1>().and_then(|d| d.SetResidencyPriority(1, &resource.cast().ok(), &how)) };
}

/// Demotes a cold `ID3D12Heap` (e.g. an untouched Phase 5A `RtdsPool` slab) to `D3D12_RESIDENCY_PRIORITY_MINIMUM`
/// so WDDM evicts idle placed RT/DS slabs ahead of active `HIGH` render targets and `LOW` streamed textures.
pub(super) fn minimum_priority_heap(device: &ID3D12Device, heap: &ID3D12Heap) {
    if !residency_priority_on() {
        return;
    }
    let how = D3D12_RESIDENCY_PRIORITY_MINIMUM;
    // SAFETY: a live heap cast to `ID3D12Pageable`.
    let _ = unsafe { device.cast::<ID3D12Device1>().and_then(|d| d.SetResidencyPriority(1, &heap.cast().ok(), &how)) };
}

/// Marks a streamed world-texture heap `LOW` residency priority so transient `> 5,152 MiB` spikes deterministically
/// spill cold world textures before touching `HIGH` RT/DS targets, `HIGH` shader/buffer heaps, or `NORMAL` DLSS/PSOs.
pub(super) fn low_priority(device: &ID3D12Device, heap: &ID3D12Heap) {
    if !residency_priority_on() {
        return;
    }
    let how = D3D12_RESIDENCY_PRIORITY_LOW;
    // SAFETY: a live heap cast to `ID3D12Pageable`.
    let _ = unsafe { device.cast::<ID3D12Device1>().and_then(|d| d.SetResidencyPriority(1, &heap.cast().ok(), &how)) };
}

/// The bytes in the card's memory, how many there is room for, and how many lie beside it: ordinary memory the card reads, slowly. Some are there on
/// purpose, and what was put away for want of room comes on top.
pub(super) fn memory() -> Option<[u64; 3]> {
    let ([used, room], [beside, _]) = (memory_used()?, memory_of(DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL)?);
    Some([used, room, beside])
}

/// What Windows gives this process and what it has, of the card's own memory and of the PC's beside it. (Its own word: what the player says of
/// it, [`super::limit`], is a wish of ours, and no lack of memory.)
pub(super) fn groups() -> Option<[[u64; 2]; 2]> {
    let of = |kind| memory_of(kind).map(|[used, room]| [room, used]);
    Some([of(DXGI_MEMORY_SEGMENT_GROUP_LOCAL)?, of(DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL)?])
}

/// The same in a few words, for the log.
pub(super) fn memory_line([used, room, beside]: [u64; 3]) -> String {
    format!("{} of {} MiB on the card, {} beside it", used >> 20, room >> 20, beside >> 20)
}

/// How the card is while the game stands still: its device's end with the exact code, if it is gone, else its memory. This asks the driver, and one that
/// hangs may not answer: whatever else there is to say of such a game is said before. (VK #42, #3966, v0.9.2, GPL-3.0-or-later.)
pub(super) fn standing() -> String {
    // SAFETY: a plain query.
    let gone = get().and_then(|card| unsafe { card.device.GetDeviceRemovedReason() }.err());
    state(gone, memory_used)
}

fn state(gone: Option<windows::core::Error>, memory: impl FnOnce() -> Option<[u64; 2]>) -> String {
    if let Some(why) = gone {
        // (Last, in the form the launcher reads: [`crash::ended`].)
        return format!("the card's device is gone: {}; dxgi_removal_reason={:#010x}", why.message(), why.code().0);
    }
    memory().map_or("the card does not say what memory it has".into(), |[used, room]| format!("the card's device is there and has {} of {} MiB", used >> 20, room >> 20))
}

/// What this process has of one kind of memory, and what Windows gives it.
fn memory_of(kind: DXGI_MEMORY_SEGMENT_GROUP) -> Option<[u64; 2]> {
    static ADAPTER: OnceLock<Option<IDXGIAdapter3>> = OnceLock::new();
    let device = &get()?.device;
    // SAFETY: plain creations and questions.
    let adapter = ADAPTER.get_or_init(|| unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
        factory.EnumAdapterByLuid(device.GetAdapterLuid()).ok()
    });
    let mut said = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    // SAFETY: as above.
    unsafe { adapter.as_ref()?.QueryVideoMemoryInfo(0, kind, &mut said) }.ok()?;
    Some([said.CurrentUsage, said.Budget])
}

/// The cards of this PC, the one Windows (or the player, in its settings) wants for a game first.
fn cards() -> Result<Vec<(IDXGIAdapter1, DXGI_ADAPTER_DESC1)>, String> {
    // SAFETY: plain creations and queries.
    unsafe {
        let factory: IDXGIFactory6 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).map_err(err("the list of graphics cards"))?;
        let all = (0..).map_while(|i| factory.EnumAdapterByGpuPreference::<IDXGIAdapter1>(i, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE).ok());
        Ok(all
            .filter_map(|card| card.GetDesc1().ok().map(|said| (card, said)))
            // (Windows lists a program that draws on the processor among them.)
            .filter(|(_, said)| said.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0)
            .collect())
    }
}

/// The card the player chose, by its number among [`listed`]; nought: none.
static CHOSEN: AtomicUsize = AtomicUsize::new(0);
/// The same for another process that is to use the same one.
pub(super) const CHOSEN_BY: &str = "LARP_ADAPTER";

pub(super) fn choose(which: Option<usize>) {
    CHOSEN.store(which.unwrap_or(0), Relaxed);
}

/// What another process is told of it.
pub(super) fn chosen() -> Option<String> {
    Some(CHOSEN.load(Relaxed)).filter(|&n| n > 0).map(|n| format!("#{n}"))
}

/// Of cards with these names and this much memory, the places of those a player can choose: each name once, and none that has next to nothing of its
/// own while another has. (From Darner's `adapter.rs`, GPL-3.0-or-later.)
fn listed(cards: &[(String, u64)]) -> Vec<usize> {
    const ENOUGH: u64 = 2 << 30;
    let first = |i: usize| cards[..i].iter().all(|(name, _)| *name != cards[i].0);
    let large: Vec<_> = (0..cards.len()).filter(|&i| cards[i].1 >= ENOUGH && first(i)).collect();
    if large.is_empty() { (0..cards.len()).filter(|&i| first(i)).collect() } else { large }
}

fn named(cards: &[(IDXGIAdapter1, DXGI_ADAPTER_DESC1)]) -> Vec<(String, u64)> {
    cards.iter().map(|(_, said)| (name_of(said), said.DedicatedVideoMemory as u64)).collect()
}

fn name_of(said: &DXGI_ADAPTER_DESC1) -> String {
    String::from_utf16_lossy(&said.Description).trim_end_matches('\0').to_owned()
}

pub(super) fn names() -> Vec<String> {
    let all = cards().map(|cards| named(&cards)).unwrap_or_default();
    listed(&all).into_iter().map(|i| all[i].0.clone()).collect()
}

/// The cards in the order they are tried: the chosen one first.
fn in_turn() -> Result<Vec<(IDXGIAdapter1, DXGI_ADAPTER_DESC1)>, String> {
    let mut all = cards()?;
    // (The process that compiles has no settings: it is told.)
    let told = || std::env::var(CHOSEN_BY).ok()?.trim().trim_start_matches('#').parse().ok();
    let which = Some(CHOSEN.load(Relaxed)).filter(|&n| n > 0).or_else(told);
    if let Some(which) = which {
        let place = which.checked_sub(1).and_then(|n| listed(&named(&all)).get(n).copied());
        match place {
            Some(i) => all[..=i].rotate_right(1),
            None => tracing::warn!("PC renderer: there is no card #{which} on this PC: Windows' choice draws"),
        }
    }
    Ok(all)
}

/// What is to watch over the device has to be there before it: the debug layer (`LARP_D3D12_DEBUG`) and the record of what the card was at when
/// it stopped (`LARP_D3D12_DRED`, [`crash`]). Both cost speed.
fn watched() {
    // SAFETY: plain calls, before there is a device.
    unsafe {
        if std::env::var_os("LARP_D3D12_DEBUG").is_some() {
            let mut layer: Option<ID3D12Debug> = None;
            match D3D12GetDebugInterface(&mut layer) {
                Ok(()) => layer.iter().for_each(|l| l.EnableDebugLayer()),
                Err(e) => tracing::warn!(error = %e, "PC renderer: there is no debug layer of Direct3D on this PC (LARP_D3D12_DEBUG)"),
            }
        }
        if crash::watched() {
            let mut record: Option<ID3D12DeviceRemovedExtendedDataSettings> = None;
            match D3D12GetDebugInterface(&mut record) {
                Ok(()) => record.iter().for_each(|r| {
                    if crash::crumbs() {
                        r.SetAutoBreadcrumbsEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
                    }
                    r.SetPageFaultEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
                    tracing::info!("V711_GPU DRED page faults armed, breadcrumbs={}, named commands={}", crash::crumbs(), crash::on());
                }),
                Err(e) => tracing::warn!(error = %e, "PC renderer: there is no record of what the card does (LARP_D3D12_DRED)"),
            }
        }
        tracing::info!("V711_GPU RR stays selected under memory pressure and frame generation, indirect range checks and BEER descriptor retirement enabled, DRED requested={}", crash::watched());
    }
}

/// A message of the debug layer's without its numbers: one says the same of many objects.
fn kind(text: &str) -> String {
    let number = |word: &str| word.starts_with("0x") || word.bytes().all(|c| c.is_ascii_digit());
    text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !number(word)).collect::<Vec<_>>().join(" ")
}

/// What the debug layer says goes into the log: what it says of many objects for the first two of them, and so many different things at the most.
fn hear(device: &ID3D12Device) {
    const TIMES: usize = 2;
    const KINDS: usize = 500;
    unsafe extern "system" fn said(_: D3D12_MESSAGE_CATEGORY, severity: D3D12_MESSAGE_SEVERITY, id: D3D12_MESSAGE_ID, text: PCSTR, _: *mut c_void) {
        static HEARD: Mutex<BTreeMap<(i32, String), usize>> = Mutex::new(BTreeMap::new());
        if severity.0 > D3D12_MESSAGE_SEVERITY_WARNING.0 {
            return;
        }
        // SAFETY: the layer's text, there until this returns.
        let text = unsafe { text.to_string() }.unwrap_or_default();
        let mut heard = HEARD.lock().unwrap_or_else(PoisonError::into_inner);
        let kinds = heard.len();
        let times = heard.entry((id.0, kind(&text))).or_default();
        *times += 1;
        if *times <= TIMES && kinds < KINDS {
            drop(heard);
            // (It also has something to say while a thread goes, which can write no log any more.)
            let _ = std::panic::catch_unwind(|| tracing::warn!("PC renderer: Direct3D's debug layer ({}): {text}", id.0));
        }
    }
    if std::env::var_os("LARP_D3D12_DEBUG").is_some()
        && let Ok(messages) = device.cast::<ID3D12InfoQueue1>()
    {
        let mut kept = 0;
        // SAFETY: a function that is always there.
        let heard = unsafe { messages.RegisterMessageCallback(Some(said), D3D12_MESSAGE_CALLBACK_FLAG_NONE, std::ptr::null_mut(), &mut kept) };
        tracing::info!("PC renderer: Direct3D's debug layer watches{}", if heard.is_ok() { "; what it says stands here" } else { "" });
    }
}

/// `D3D12_ERROR_INVALID_REDIST`: the runtime that the program names is not where it says.
const NO_RUNTIME: i32 = 0x887E_0003_u32 as i32;

fn device_of(card: &IDXGIAdapter1) -> Result<ID3D12Device, String> {
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: a plain creation.
    unsafe { D3D12CreateDevice(card, D3D_FEATURE_LEVEL_12_0, &mut device) }.map_err(|e| {
        let why = err("no Direct3D 12 device")(e.clone());
        // (The program names the runtime it wants: `system::program`.)
        if e.code().0 == NO_RUNTIME { format!("{why} (the folder D3D12 with Microsoft's D3D12Core.dll belongs beside the program)") } else { why }
    })?;
    device.ok_or_else(|| "no Direct3D 12 device".into())
}

/// Makes the device of the first card that can do all it takes. An error says what each card lacks. Call once.
pub(super) fn make() -> Result<(), String> {
    watched();
    let mut refused = Vec::new();
    for (card, said) in in_turn()? {
        let name = name_of(&said);
        if said.VendorId == driver_profile::NVIDIA {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(super::unlock::before_the_device);
            driver_profile::ask_for_room();
        }
        let device = match device_of(&card) {
            Ok(device) => device,
            Err(why) => {
                refused.push(format!("{name}: {why}"));
                continue;
            }
        };
        super::guard::for_card(said.VendorId, said.DeviceId);
        super::driver::leaves_programs(&device, said.VendorId);
        let can = Can::of(&device, said.VendorId);
        let lacks = can.lacks();
        if !lacks.is_empty() {
            let advice = if can.in_place { "" } else { cvv::advice(said.VendorId) };
            refused.push(format!("{name} does not have {}{advice}", lacks.join(", ")));
            continue;
        }
        hear(&device);
        super::ledger::start(&device);
        // (What the game's heaps are made of is opened from here on, before the game has it.)
        crate::system::pieces::open_with(&device)?;
        // (Before anything else is made with the device.)
        let samplers = sampler_places::take(&device)?;
        // SAFETY: plain creations and queries.
        let (graphics, driver) = unsafe {
            let graphics: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
                .map_err(err("the queue for graphics"))?;
            (graphics, card.CheckInterfaceSupport(&IDXGIDevice::IID).unwrap_or(0) as u64)
        };
        super::theirs::for_card(said.VendorId, &name, driver);
        let version: Vec<_> = (0..4).rev().map(|i| (driver >> (16 * i) & 0xffff).to_string()).collect();
        tracing::info!("PC renderer: the card: {name}, {} MiB, driver {}; {can:x?}", said.DedicatedVideoMemory >> 20, version.join("."));
        let _ = CARD.set(Card { device, graphics, memory: said.DedicatedVideoMemory as u64, vendor: said.VendorId, _samplers: samplers });
        return Ok(());
    }
    Err(if refused.is_empty() { "this PC has no graphics card".into() } else { refused.join("; ") })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_that_is_gone_is_told_of_with_its_exact_code() {
        for (code, says) in [(DXGI_ERROR_DEVICE_HUNG, "0x887a0006"), (DXGI_ERROR_DEVICE_RESET, "0x887a0007"), (DXGI_ERROR_DRIVER_INTERNAL_ERROR, "0x887a0020")] {
            let line = state(Some(code.into()), || panic!("a device that is gone is not asked for its memory"));
            assert!(line.starts_with("the card's device is gone: ") && line.ends_with(&format!("; dxgi_removal_reason={says}")), "{line}");
        }
        let there = state(None, || Some([5886 << 20, 6971 << 20]));
        assert!(there.contains("5886 of 6971 MiB") && !there.contains("dxgi_removal_reason"), "{there}");
        assert!(!state(None, || None).contains("dxgi_removal_reason"));
    }

    #[test]
    fn frame_polls_reuse_a_sample_for_fifty_ms_without_extending_its_lifetime() {
        let cache = LookCache::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        assert_eq!(cache.poll(at(0), true, || Some([1, 8])), Some([1, 8]));
        assert_eq!(cache.poll(at(49), true, || panic!("queried early")), Some([1, 8]));
        assert_eq!(cache.poll(at(50), true, || Some([2, 9])), Some([2, 9]));
        assert_eq!(cache.poll(at(101), true, || None), None);
        assert_eq!(cache.poll(at(102), true, || Some([3, 7])), Some([3, 7]));
    }

    #[test]
    fn a_refusal_invalidates_even_an_in_flight_frame_poll() {
        let cache = LookCache::default();
        let now = Instant::now();
        assert_eq!(cache.poll(now, true, || Some([1, 8])), Some([1, 8]));
        cache.invalidate();
        let second = cache.poll(now, true, || {
            cache.invalidate();
            Some([2, 8])
        });
        assert_eq!(second, Some([2, 8]));
        assert_eq!(cache.poll(now, true, || Some([3, 8])), Some([3, 8]));
        assert_eq!(cache.poll(now, true, || panic!("already refreshed")), Some([3, 8]));
    }

    #[test]
    fn wave_d271_spill_guard_triggers_only_on_sustained_fresh_over_budget() {
        const MIB: u64 = 1 << 20;
        let room = 5152 * MIB;
        let phys = 5920 * MIB;
        let target = 33_333u32;
        let locked_ema = 33_400u32;
        let strained_ema = 39_000u32;

        let mut g = SpillGuard::new();
        let cache = LookCache::default();
        let now = Instant::now();
        // Verify LookCache reports `fresh=true` only on real queries, never on cached repeats.
        let (m0, f0) = cache.poll_fresh(now, true, || Some([6000 * MIB, room]));
        assert_eq!((m0, f0), (Some([6000 * MIB, room]), true));
        let (m1, f1) = cache.poll_fresh(now + Duration::from_millis(16), true, || Some([9999 * MIB, room]));
        assert_eq!((m1, f1), (Some([6000 * MIB, room]), false));
        cache.invalidate();
        let (m2, f2) = cache.poll_fresh(now + Duration::from_millis(16), true, || Some([6100 * MIB, room]));
        assert_eq!((m2, f2), (Some([6100 * MIB, room]), true));

        // 1. Steady-state 5.15–5.92 GiB (over DXGI room, within physical VRAM): NEVER fires even if strained!
        for _ in 0..40 {
            assert_eq!(g.observe(true, 5850 * MIB, room, phys, strained_ema, target), None);
        }
        assert_eq!(g.trims, 0);

        // 2. Cached repeats (`fresh=false`) above physical VRAM NEVER advance streak.
        for _ in 0..20 {
            assert_eq!(g.observe(false, 6100 * MIB, room, phys, strained_ema, target), None);
        }
        assert_eq!(g.over_streak, 0);

        // 3. Wave D2.7.4: Strained just above physical VRAM (5950 MiB, `phys + 30 MiB`) immediately sets `multi_pool=true`
        // (`0` extra margin) while keeping 1 spare (`< severe 6176 MiB`):
        for _ in 0..(SpillGuard::STREAK_STRAINED - 1) {
            assert_eq!(g.observe(true, 5950 * MIB, room, phys, strained_ema, target), None);
        }
        let p1 = g.observe(true, 5950 * MIB, room, phys, strained_ema, target).expect("trim 1");
        assert_eq!((p1.trim_number, p1.keep_spare_per_kind, p1.multi_pool, p1.keep_spare_space), (1, 1, true, 3));
        assert_eq!(PRE_CLIFF_MIN_AGE, Duration::from_millis(2500));
        assert_eq!(PRE_CLIFF_KEEP_SPARE_SPACE, 3);
        // If trim freed 0 bytes, SpillGuard backs off immediately (doubled cooldown + +128 MiB threshold).
        g.record_result(5950 * MIB, strained_ema, 0);
        assert_eq!(g.cooldown_polls, SpillGuard::COOLDOWN_BASE * 2);
        assert_eq!(g.backoff_bytes, SpillGuard::BACKOFF_STEP);

        // Drain cooldown; now 6040 MiB is BELOW raised threshold (5920 + 128 = 6048 MiB) so it stays quiet!
        for _ in 0..g.cooldown_polls {
            assert_eq!(g.observe(true, 6040 * MIB, room, phys, strained_ema, target), None);
        }
        for _ in 0..20 {
            assert_eq!(g.observe(true, 6040 * MIB, room, phys, strained_ema, target), None);
        }
        assert_eq!(g.trims, 1);

        // 4. Severe physical overcommit (6250 MiB >= 5920 + 256) while strained -> multi_pool=true, keep_spare=0, space_spare=2 (V4.1 floor)!
        for _ in 0..(SpillGuard::STREAK_STRAINED - 1) {
            assert_eq!(g.observe(true, 6250 * MIB, room, phys, strained_ema, target), None);
        }
        let p2 = g.observe(true, 6250 * MIB, room, phys, strained_ema, target).expect("trim 2");
        assert_eq!((p2.trim_number, p2.keep_spare_per_kind, p2.multi_pool, p2.keep_spare_space), (2, 0, true, 2));
        // Wave D2.7.4: freeing `16 MiB` (`>= MIN_EFFECTIVE_BYTES = 8 MiB`, e.g. 4 `space` heaps) with VRAM dropping
        // `>= 8 MiB` (`6250 -> 6234 MiB`) is credited as effective relief and relaxes backoff (no false `24 s` penalty)!
        g.record_result(6250 * MIB, strained_ema, 16 * MIB);
        for _ in 0..g.cooldown_polls {
            assert_eq!(g.observe(true, 6234 * MIB, room, phys, 35_000, target), None);
        }
        assert_eq!(g.cooldown_polls, SpillGuard::COOLDOWN_BASE);
        assert_eq!(g.backoff_bytes, 0);

        // 5. Healthy locked 30 FPS above physical VRAM requires longer streak (16), keeps 1 spare, and does NOT trigger multi_pool.
        for _ in 0..(SpillGuard::STREAK_HEALTHY - 1) {
            assert_eq!(g.observe(true, 6250 * MIB, room, phys, locked_ema, target), None);
        }
        let p3 = g.observe(true, 6250 * MIB, room, phys, locked_ema, target).expect("trim 3");
        assert_eq!((p3.trim_number, p3.keep_spare_per_kind, p3.multi_pool), (3, 1, false));

        // 6. Wave D2.7.3: sustained calm steady-state VRAM below physical (5650 MiB, still > room 5152 MiB) smoothly relaxes backoff!
        g.record_result(6250 * MIB, locked_ema, 0); // backoff = 128 MiB, cooldown = 120
        assert_eq!((g.backoff_bytes, g.cooldown_polls), (SpillGuard::BACKOFF_STEP, SpillGuard::COOLDOWN_BASE * 2));
        for _ in 0..SpillGuard::CALM_RELAX_POLLS {
            assert_eq!(g.observe(true, 5650 * MIB, room, phys, locked_ema, target), None);
        }
        assert_eq!((g.backoff_bytes, g.cooldown_polls), (0, SpillGuard::COOLDOWN_BASE));

        // 7. Dropping below DXGI budget immediately resets even max backoff in 1 poll.
        g.backoff_bytes = SpillGuard::BACKOFF_MAX;
        g.cooldown_polls = SpillGuard::COOLDOWN_MAX;
        assert_eq!(g.observe(true, 5000 * MIB, room, phys, locked_ema, target), None);
        assert_eq!((g.backoff_bytes, g.cooldown_polls), (0, SpillGuard::COOLDOWN_BASE));

        assert!(!super::super::dlss_inputs::unless_off(Some("0")));
        assert!(super::super::dlss_inputs::unless_off(None));
        assert!(!super::super::frames::is_strained_for(33_400, 33_333));
        assert!(super::super::frames::is_strained_for(36_000, 33_333));
        assert!(!super::super::frames::is_strained_for(17_500, 16_667));
        assert!(super::super::frames::is_strained_for(19_500, 16_667));
    }

    #[test]
    fn frame_poll_rollback_queries_every_frame() {
        let cache = LookCache::default();
        let now = Instant::now();
        let enabled = super::super::dlss_inputs::unless_off(Some("0"));
        for used in 1..=3 {
            assert_eq!(cache.poll(now, enabled, || Some([used, 8])), Some([used, 8]));
        }
    }

    #[test]
    fn memory_that_is_refused_is_asked_for_once_more() {
        use windows::Win32::Foundation::{E_INVALIDARG, E_OUTOFMEMORY};
        let tries = |errors: &[windows::core::HRESULT]| {
            let (mut n, mut gave) = (0, 0);
            let made = again(|| { n += 1; errors.get(n - 1).map_or(Ok(n), |e| Err((*e).into())) }, || gave += 1);
            (made.ok(), n, gave)
        };
        assert_eq!(tries(&[]), (Some(1), 1, 0));
        assert_eq!(tries(&[E_INVALIDARG]), (None, 1, 0));
        assert_eq!(tries(&[E_OUTOFMEMORY]), (Some(2), 2, 1));
        assert!(short());
        assert_eq!(tries(&[E_OUTOFMEMORY, E_OUTOFMEMORY]), (None, 2, 1));
        *REFUSED.lock().unwrap() = None;
        look();
    }

    #[test]
    fn a_card_that_is_not_enough_is_told_all_it_lacks() {
        assert_eq!(Can::default().lacks().len(), 7);
        let enough = Can { model: 0x66, binding: 3, tiles: 2, mesh: 10, rays: 11, barriers: true, in_place: true };
        assert_eq!(enough.lacks(), Vec::<&str>::new());
        assert_eq!(Can { rays: 10, in_place: false, ..enough }.lacks().iter().map(|l| &l[..6]).collect::<Vec<_>>(), ["ray tr", "memory"]);
    }

    #[test]
    fn a_player_chooses_among_real_cards() {
        let of = |all: &[(&str, u64)]| listed(&all.iter().map(|&(name, gib)| (name.to_owned(), gib << 30)).collect::<Vec<_>>());
        assert_eq!(of(&[("large", 16), ("in the processor", 0), ("small", 8), ("large", 16)]), [0, 2]);
        assert_eq!(of(&[("in the processor", 0)]), [0]);
        assert!(of(&[]).is_empty());
    }

    #[test]
    fn what_is_said_of_many_objects_is_one_kind() {
        let said = |object, slot| kind(&format!("ID3D12Device::CreateView: Resource (0x{object:016X}:'window {object:#x}') in slot {slot} is no 2D texture"));
        assert_eq!(said(0x255_B8B8_5D10_u64, 7), said(0x9, 341_573));
        assert_ne!(said(9, 7), kind("ID3D12Device::CreateView: Resource (0x9:'window 0x9') in slot 7 is no 3D texture"));
    }

    #[test]
    #[ignore = "Requires a physical D3D12 adapter in an isolated test process"]
    fn v720_mapped_views_and_reserved_buffers_round_trip() {
        use crate::render::{space::Space, testgpu::Gpu, views::Mapped};
        let (device, desc) = in_turn()
            .unwrap()
            .into_iter()
            .find_map(|(adapter, desc)| {
                let d = device_of(&adapter).ok()?;
                Can::of(&d, desc.VendorId).lacks().is_empty().then_some((d, desc))
            })
            .expect("No compatible physical graphics card");
        let direct = cvv::by_windows(&device);
        if std::env::var("LARP_PC_RENDER_GPU_UPLOAD").as_deref() == Ok("0") {
            assert!(!direct);
        }
        println!("V720_UPLOAD tested adapter={} direct={direct}", name_of(&desc));
        // SAFETY: the selected live device owns this queue.
        let queue = unsafe { device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()) }.unwrap();
        let gpu = Gpu { device, queue };
        let mapped = Mapped::new(&gpu.device, 65536).unwrap();
        let bytes = [0x31u8, 0x27, 0x59, 0xa0];
        // SAFETY: the mapping outlives both this write and the GPU copy.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), mapped.cpu as *mut u8, bytes.len()) };
        assert_eq!(gpu.read_buffer(&mapped.resource, 0, 4), bytes);
        let space = Space::new(&gpu.device).unwrap();
        let address = (5u64 << 30) + 65536 - 2;
        // SAFETY: four bytes of a live array across two reserved tiles.
        unsafe { space.write(address, bytes.as_ptr(), 4) }.unwrap();
        let (window, at) = space.place(address).unwrap();
        assert_eq!(gpu.read_buffer(window, at, 4), bytes);
        let changed = [3u8, 1, 4, 2];
        gpu.write_buffer(window, at, &changed);
        for (i, expected) in changed.into_iter().enumerate() {
            let p = space.pointer(address + i as u64).unwrap();
            // SAFETY: write_buffer waited for GPU completion, mapping still live.
            assert_eq!(unsafe { p.read_volatile() }, expected);
        }
        assert_eq!(space.bytes_on_card() > 0, direct);
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn wave_d29_local_vram_headroom_target_calculation() {
        // RTX 4050 6 GB: 5,920 MiB physical, 5,152 MiB DXGI budget -> min(5920-350, 5152+450) = 5,570 MiB.
        assert_eq!(compute_headroom_target(5152 << 20, 5920 << 20), 5570 << 20);
        // If Windows lowers DXGI budget under background pressure, dxgi_budget + 450 MiB governs.
        assert_eq!(compute_headroom_target(4800 << 20, 5920 << 20), 5250 << 20);
        // Zero DXGI budget falls back to physical - 350 MiB.
        assert_eq!(compute_headroom_target(0, 5920 << 20), 5570 << 20);
        // >= 12 GiB cards pass through DXGI budget directly (proactive clamping inactive).
        assert_eq!(compute_headroom_target(14_000 << 20, 16 << 30), 14_000 << 20);
    }

    #[test]
    fn the_card_the_tests_draw_with_is_enough() {
        if crate::render::testgpu::Gpu::get().is_none() {
            return;
        }
        let all = cards().unwrap();
        let enough = all.iter().any(|(card, said)| device_of(card).is_ok_and(|device| Can::of(&device, said.VendorId).lacks().is_empty()));
        assert!(enough, "{:?}", all.iter().map(|(card, said)| device_of(card).map(|d| Can::of(&d, said.VendorId))).collect::<Vec<_>>());
    }
}
