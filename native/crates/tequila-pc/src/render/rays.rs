//! Structures rays are traced through (`docs/PC_RENDER.md`, "Structures").
//!
//! The engine describes geometry, asks how big a structure of it gets, takes memory for it, and has it built, updated and made smaller by the
//! console's builder. Here the card's own builder does that, and the engine deals in the card's own addresses: the memory it takes for
//! structures is a [`Field`] of ours. So what it writes into its lists of instances, binds, compares and gives back is right as it stands, and
//! nothing is looked up or exchanged on the way.
//!
//! Three things a PC's builder does not know are done for it here and in the recorder's part ([`super::recorder`], `structures.rs`):
//!
//! * Triangles whose corners are packed in blocks and positions in 8 bytes are unpacked just before a build ([`Geometry`]).
//! * A structure that comes finished in one of the game's files is the console's own. The geometry it was made of comes with it, and it is
//!   built from that.
//! * A program that hit something reads the triangle's corners out of the console's structure. They are kept in a pool beside ours.
use std::collections::{HashMap, VecDeque};
use std::hash::Hasher;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockWriteGuard, Weak};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory4};
use windows::core::{Interface, w};

use super::fast::Sum;
use super::field::{ALIGN, Field};
use super::mapper::Mapper;
use super::numbers::{self, Numbers};
use super::views::Mapped;
use crate::d3d::err;
use crate::title::get;

mod prebuild;
pub(super) use prebuild::{MAX_GEOMETRIES, Prebuild};

/// Addresses for structures; and for what is kept beside them, which programs reach by 32 bits.
const SPAN: u64 = 2 << 30;
const POOL: u64 = 4 << 30;
/// "Nowhere", where a program looks for the triangles it hit.
pub(super) const NOWHERE: u32 = u32::MAX;
/// What the list of places says of a structure whose triangles are not kept. (Of memory without one it says [`NOWHERE`].)
const UNKEPT: u32 = NOWHERE - 1;

/// Kinds of structures, as the API numbers them: one of instances, one of geometry.
pub(super) const TOP: u32 = 0;
const BOTTOM: u32 = 1;
pub(super) const ALLOW_UPDATE: u32 = 1;
pub(super) const ALLOW_COMPACTION: u32 = 2;
pub(super) const FAST_TRACE: u32 = 4;
pub(super) const FAST_BUILD: u32 = 8;
pub(super) const PERFORM_UPDATE: u32 = 0x20;
/// The flags a PC has. (The engine's others are the console's own.)
const KNOWN: u32 = 0x3f;

/// Formats the console has and a PC does not: numbers of corners packed in blocks (a PC's "16 bits of any kind"), positions in 8 bytes (a
/// PC's two floats).
const PACKED: u32 = 53;
const SMALL: u32 = 16;
const NUMBERS_16: u32 = 57;
const NUMBERS_32: u32 = 42;
const FLOATS_3: u32 = 6;
/// The bytes in front of positions in 8 bytes that say how to read them.
pub(super) const SMALL_HEAD: u64 = 32;
/// Words before a packed buffer's blocks, and the least it has behind them.
pub(super) const PACKED_HEAD: u64 = 12;

/// What a structure is made of: the API's description of it, as the engine has written it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Inputs {
    pub(super) kind: u32,
    pub(super) flags: u32,
    /// Geometries, or instances.
    pub(super) count: u32,
    /// Geometries: one behind the other (0), or an address for each.
    layout: u32,
    /// Where they are.
    pub(super) at: u64,
}

/// `LARP_PC_RENDER_TOP_BUILD=1` (a trial): structures of instances are built the way the engine asks for, fast to build.
fn as_asked() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("LARP_PC_RENDER_TOP_BUILD").is_ok_and(|v| v.trim() == "1");
        if on {
            tracing::info!("PC renderer: structures of instances are built as the engine asks");
        }
        on
    })
}

impl Inputs {
    /// A structure rays go through without hitting anything.
    pub(super) fn of_nothing() -> Inputs {
        Inputs { kind: BOTTOM, flags: FAST_TRACE, count: 0, layout: 0, at: 0 }
    }

    #[cfg(test)]
    pub(super) fn new(kind: u32, flags: u32, count: u32, at: u64) -> Inputs {
        Inputs { kind, flags, count, layout: 0, at }
    }

    /// The flags for the card's builder. Rays go through the structures of instances many times a frame, and they are small: they are built to
    /// be traced fast, not to be built fast.
    pub(super) fn wanted(&self) -> u32 {
        let flags = self.flags & KNOWN & !PERFORM_UPDATE;
        if self.kind == TOP && flags & FAST_BUILD != 0 && !as_asked() { flags & !FAST_BUILD | FAST_TRACE } else { flags }
    }

    /// The geometries of a structure (none of one of instances).
    ///
    /// # Safety
    /// The engine's own, alive for the call.
    pub(super) unsafe fn geometries(&self) -> Vec<Geometry> {
        let mut out = Vec::new();
        // SAFETY: the caller's.
        unsafe { self.geometries_into(&mut out) };
        out
    }

    /// Reuses `out` capacity when collecting geometry descriptions.
    ///
    /// # Safety
    /// The engine's own, alive for the call.
    pub(super) unsafe fn geometries_into(&self, out: &mut Vec<Geometry>) {
        out.clear();
        if self.kind == TOP || self.at == 0 {
            return;
        }
        out.reserve(self.count as usize);
        // SAFETY: the caller's: so many descriptions, or addresses of them, of seven words each.
        for i in 0..self.count as usize {
            let g = unsafe { Geometry(if self.layout == 0 { get(self.at as usize + 56 * i) } else { get(get::<usize>(self.at as usize + 8 * i)) }) };
            out.push(g);
        }
    }

    /// A number for all that must be the same for a structure to be brought up to date and not built anew.
    pub(super) fn sum(&self, geometries: &[Geometry]) -> u64 {
        let mut sum = Sum::default();
        sum.write_u32(self.kind);
        sum.write_u32(self.wanted());
        // (Instances come and go: a structure of them is always built.)
        sum.write_u32(if self.kind == TOP { 0 } else { self.count });
        for g in geometries {
            let [kind, transform, formats, counts, ..] = g.0;
            [kind, u64::from(transform != 0), formats, counts].iter().for_each(|&w| sum.write_u64(w));
        }
        sum.finish()
    }
}

/// One geometry of a structure: the API's description with the console's formats in it. In words of 8 bytes: what it is and its flags; where
/// it is moved to (an address of 3 rows of 4 floats, or 0); the formats of the corners' numbers and of the corners; how many of each; where the
/// numbers are; where the corners are; from one to the next. Boxes have how many, where, and from one to the next from the second word on.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Geometry(pub(super) [u64; 7]);

impl Geometry {
    /// (Everything else the API knows is boxes.)
    pub(super) fn of_triangles(&self) -> bool {
        self.0[0] as u32 == 0
    }
    pub(super) fn transform(&self) -> u64 {
        if self.of_triangles() { self.0[1] } else { 0 }
    }
    /// The formats of the corners' numbers and of the corners.
    pub(super) fn formats(&self) -> (u32, u32) {
        (self.0[2] as u32, (self.0[2] >> 32) as u32)
    }
    /// How many numbers of corners and how many corners there are.
    pub(super) fn counts(&self) -> (u32, u32) {
        let (numbers, corners) = (self.0[3] as u32, (self.0[3] >> 32) as u32);
        (if self.formats().0 == 0 { 0 } else { numbers }, corners)
    }
    pub(super) fn numbers_at(&self) -> u64 {
        self.0[4]
    }
    /// Where the corners (or the boxes) are.
    pub(super) fn corners_at(&self) -> u64 {
        if self.of_triangles() { self.0[5] } else { self.0[2] }
    }
    /// Bytes from one corner (or box) to the next. (The highest of the 16 bits the console has for it says something else.)
    pub(super) fn stride(&self) -> u64 {
        if self.of_triangles() { self.0[6] & 0x7fff } else { self.0[3] }
    }
    /// A packed triangle's first and last corner change places.
    pub(super) fn turned(&self) -> bool {
        self.of_triangles() && self.0[6] & 0x8000 != 0
    }
    pub(super) fn packed(&self) -> bool {
        self.of_triangles() && self.formats().0 == PACKED
    }
    pub(super) fn small(&self) -> bool {
        self.of_triangles() && self.formats().1 == SMALL
    }

    pub(super) fn triangles(&self) -> u32 {
        if !self.of_triangles() {
            return 0;
        }
        let (numbers, corners) = self.counts();
        (if self.formats().0 == 0 { corners } else { numbers }) / 3
    }

    /// The bytes its corners' numbers take when they are unpacked (two triangles at a time), and its corners.
    pub(super) fn unpacked(&self) -> [u64; 2] {
        let numbers = if self.packed() { 12 * u64::from(self.triangles().div_ceil(2)) } else { 0 };
        let corners = if self.small() { 12 * u64::from(self.counts().1) } else { 0 };
        [numbers, corners].map(|n| n.next_multiple_of(ALIGN))
    }

    /// Minimum contiguous input spans. Do not read stride padding after the final vertex.
    /// Packed numbers have an additional variable tail, bounded separately at dispatch.
    pub(super) fn checked_bytes(&self) -> Option<[u64; 2]> {
        let stride = self.stride();
        let (count, width) = if self.of_triangles() {
            let width = match self.formats().1 {
                SMALL | 10 | 11 | 13 => 8,
                FLOATS_3 => 12,
                24 | 28 | 31 | 34 | 35 | 37 => 4,
                49 | 51 => 2,
                _ => stride,
            };
            (u64::from(self.counts().1), width)
        } else {
            (self.0[1], 24)
        };
        if count != 0 && (width == 0 || stride < width) { return None; }
        let span = if count == 0 { 0 } else { (count - 1).checked_mul(stride)?.checked_add(width)? };
        if !self.of_triangles() { return Some([0, span]); }
        let (numbers, _) = self.counts();
        let of_numbers = match self.formats().0 {
            0 => 0,
            PACKED => PACKED_HEAD + 4 * u64::from(self.triangles()),
            NUMBERS_32 => 4 * u64::from(numbers),
            _ => 2 * u64::from(numbers),
        };
        Some([of_numbers, span])
    }

    pub(super) fn bytes(&self) -> [u64; 2] {
        // Validated before the first size query or command recording.
        self.checked_bytes().expect("validated geometry")
    }

    /// For the card: `places` are where it is moved to, its corners' numbers and its corners (or boxes), the way the card takes them.
    pub(super) fn for_card(&self, places: [u64; 3]) -> D3D12_RAYTRACING_GEOMETRY_DESC {
        let [transform, numbers_at, corners_at] = places;
        let flags = D3D12_RAYTRACING_GEOMETRY_FLAGS((self.0[0] >> 32) as i32 & 3);
        if !self.of_triangles() {
            let boxes = D3D12_RAYTRACING_GEOMETRY_AABBS_DESC {
                AABBCount: self.0[1],
                AABBs: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE { StartAddress: corners_at, StrideInBytes: self.stride() },
            };
            return D3D12_RAYTRACING_GEOMETRY_DESC {
                Type: D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS,
                Flags: flags,
                Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 { AABBs: boxes },
            };
        }
        let (numbers, corners) = self.counts();
        let (of_numbers, of_corners) = self.formats();
        let triangles = D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
            Transform3x4: transform,
            IndexFormat: DXGI_FORMAT(if self.packed() { NUMBERS_16 } else { of_numbers } as i32),
            VertexFormat: DXGI_FORMAT(self.corners_format() as i32),
            IndexCount: if self.packed() { 3 * self.triangles() } else { numbers },
            VertexCount: corners,
            IndexBuffer: numbers_at,
            VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE { StartAddress: corners_at, StrideInBytes: if of_corners == SMALL { 12 } else { self.stride() } },
        };
        D3D12_RAYTRACING_GEOMETRY_DESC { Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES, Flags: flags, Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 { Triangles: triangles } }
    }

    /// The format of its corners on the card.
    pub(super) fn corners_format(&self) -> u32 {
        if self.small() { FLOATS_3 } else { self.formats().1 }
    }
    /// The bytes of one of its corners' numbers on the card.
    pub(super) fn number_bytes(&self) -> u32 {
        match self.formats().0 {
            0 => 0,
            NUMBERS_32 => 4,
            _ => 2,
        }
    }
}

/// Structural topology digest for safe smart-refit matching and static BLAS deduplication.
pub(super) fn topology_hash(geometries: &[Geometry]) -> u64 {
    let mut sum = Sum::default();
    sum.write_usize(geometries.len());
    for g in geometries {
        let flags = ((g.0[0] >> 32) as u32) & 3;
        sum.write_u8(u8::from(g.of_triangles()));
        sum.write_u32(flags);
        if g.of_triangles() {
            let (idx_fmt, vtx_fmt) = g.formats();
            let (idx_cnt, vtx_cnt) = g.counts();
            sum.write_u32(vtx_cnt);
            sum.write_u32(vtx_fmt);
            sum.write_u64(g.stride());
            sum.write_u32(idx_cnt);
            sum.write_u32(idx_fmt);
        } else {
            sum.write_u64(g.0[1]);
            sum.write_u64(g.stride());
        }
    }
    sum.finish()
}

/// What a structure was built as.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Built {
    /// Guarded builds can change size before the engine consumes an older compact query.
    pub(super) compact_floor: u64,
    pub(super) flags: u32,
    /// See [`Inputs::sum`].
    pub(super) sum: u64,
    /// Made smaller since.
    pub(super) small: bool,
    /// Consecutive `PERFORM_UPDATE` refits since the last full rebuild (`0` on full build).
    pub(super) refit_streak: u16,
    /// Topology hash of the geometries used for the build.
    pub(super) topology_hash: u64,
    /// True when built under guarded smart-refit (`0x9`) without `ALLOW_COMPACTION`.
    pub(super) guarded_no_compact: bool,
    /// Monotonic per-BLAS build generation to guard deferred static compactions.
    pub(super) build_gen: u64,
}

impl Built {
    pub(super) fn same_descriptor(&self, other: &Built) -> bool {
        self.compact_floor == other.compact_floor
            && self.flags == other.flags
            && self.sum == other.sum
            && self.small == other.small
            && self.topology_hash == other.topology_hash
            && self.guarded_no_compact == other.guarded_no_compact
    }
}

/// Cached unpacked 16-bit index buffer for an updatable BLAS sub-geometry.
#[derive(Clone, Debug)]
struct CachedIb {
    key: (u64, u32, u32, bool),
    off: u64,
    bytes: u64,
    /// Recording list (`listing::number()`) that scheduled `Step::Triangles` into `off`.
    list: u64,
    /// Flipped to `true` once `list` is handed over to a GPU queue ([`ran`]).
    /// Entries whose list has not been handed over (or was discarded before submission) only
    /// hit on `list` itself, so another list re-unpacks instead of reading an unfilled buffer.
    ready: Arc<AtomicBool>,
}

/// Lists that recorded an unpacked index buffer into `ib_cache` and have not yet been handed over.
/// Weak references expire automatically if an entry is replaced, cleared, or its structure is freed.
static PENDING_IBS: Mutex<Vec<(u64, Weak<AtomicBool>)>> = Mutex::new(Vec::new());
static HAS_PENDING_IB: AtomicBool = AtomicBool::new(false);

fn pending_ib_ready(list: u64) -> Arc<AtomicBool> {
    let mut pending = PENDING_IBS.lock().unwrap_or_else(|e| e.into_inner());
    pending.retain(|(_, w)| w.strong_count() > 0);
    if let Some((_, w)) = pending.iter().find(|(n, _)| *n == list)
        && let Some(ready) = w.upgrade()
    {
        return ready;
    }
    let ready = Arc::new(AtomicBool::new(false));
    pending.push((list, Arc::downgrade(&ready)));
    HAS_PENDING_IB.store(true, Release);
    ready
}

/// List `list` has been handed over to a GPU queue: any unpacked index buffers recorded in it
/// now count as filled for subsequent `PERFORM_UPDATE` refits.
pub(super) fn ran(list: u64) {
    if !HAS_PENDING_IB.load(Acquire) {
        return;
    }
    let mut pending = PENDING_IBS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(i) = pending.iter().position(|(n, _)| *n == list) {
        let (_, w) = pending.swap_remove(i);
        if let Some(ready) = w.upgrade() {
            ready.store(true, Release);
        }
    }
    pending.retain(|(_, w)| w.strong_count() > 0);
    if pending.is_empty() {
        HAS_PENDING_IB.store(false, Release);
    }
}

/// Memory of one structure.
#[derive(Clone, Debug, Default)]
struct Taken {
    len: u64,
    /// It lies in the stretch the engine deals out by itself.
    dealt: bool,
    /// Whether the built structure is bottom-level geometry (false for TLAS).
    geometry: bool,
    built: Option<Built>,
    /// What is kept beside it, in the pool: where, and how much.
    beside: Option<(u64, u64)>,
    /// Cached `UpdateScratchDataSizeInBytes` from the build's prebuild query.
    update_scratch: u64,
    /// Per-geometry cached unpacked 16-bit index buffers in [`Rays::ib_cache`].
    unpacked_ibs: Vec<Option<CachedIb>>,
}

/// Programs of ours that run for builds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Program {
    Triangles,
    Corners,
    Positions,
    Instances,
}

const CODE: [&[u8]; 4] = [
    include_bytes!("../../shaders/rays_triangles.dxil"),
    include_bytes!("../../shaders/rays_corners.dxil"),
    include_bytes!("../../shaders/rays_positions.dxil"),
    include_bytes!("../../shaders/rays_instances.dxil"),
];

// Vectorized Ada-friendly BVH unpack kernels (adapted from tequila-v0.8.1).
// Index 1 (`rays_corners.dxil`) already runs the faster 4-corner kernel via `structures.rs`, so `LARP_PC_RT_CORNERS` is opt-in.
const VECTOR_CODE: [(&str, &[u8]); 4] = [
    ("LARP_PC_RT_TRIANGLES", include_bytes!("../../shaders/rays_triangles_vector.dxil")),
    ("LARP_PC_RT_CORNERS", include_bytes!("../../shaders/rays_corners_vector.dxil")),
    ("LARP_PC_RT_POSITIONS", include_bytes!("../../shaders/rays_positions_vector.dxil")),
    ("LARP_PC_RT_INSTANCES", include_bytes!("../../shaders/rays_instances_vector.dxil")),
];

pub(super) fn enabled(value: &str) -> bool {
    ["1", "on", "true", "yes"].iter().any(|on| value.trim().eq_ignore_ascii_case(on))
}

/// Roll back batch-local input sharing, binding and build command optimizations together.
pub(super) fn rt_opt() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("LARP_PC_RT_OPT"))
}

/// `LARP_PC_RT_V2=0` disables L2 shared prebuild cache, 2-way decode reuse, used-only bindings, and plain-geometry combined barrier.
pub(super) fn rt_v2() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("LARP_PC_RT_V2"))
}

pub(super) fn structures_opt() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_PC_STRUCTURES_OPT").map_or(true, |v| enabled(&v)))
}

/// `LARP_RT_CACHE_IB=0` disables persistent unpacked 16-bit IB caching on dynamic BLAS refits.
pub(super) fn cache_ib_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("LARP_RT_CACHE_IB"))
}

/// Caps `ib_cache` VA/backing span at `<= 32 MiB` on `<= 6.5 GiB` GPUs (vs `128 MiB` on larger GPUs) so 6 GB VRAM never bloats.
pub(super) fn ib_cache_span_for(dedicated_vram: u64) -> u64 {
    if let Ok(raw) = std::env::var("LARP_RT_CACHE_IB_MIB")
        && let Ok(mib) = raw.trim().parse::<u64>()
        && mib >= 4
    {
        return (mib.min(256)) << 20;
    }
    if dedicated_vram > 0 && dedicated_vram <= (6_500 << 20) {
        32 << 20
    } else {
        128 << 20
    }
}

/// Max static BLAS auto-compactions drained per frame (`LARP_RT_STATIC_COMPACT_PER_FRAME`, default `8`; `0` = legacy unbounded).
pub(super) fn static_compact_per_frame() -> usize {
    static LIMIT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        std::env::var("LARP_RT_STATIC_COMPACT_PER_FRAME")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(8)
    })
}

const STATIC_COMPACT_BUDGET_BYTES: u64 = 8 << 20;

/// Kill switch for Prosecco V7.2.1 HF29 NVIDIA fast-build BLAS guard (`PROSECCO_HF29_RT_GUARD=0` disables).
pub(super) fn hf29_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("PROSECCO_HF29_RT_GUARD"))
}

/// Kill switch for Wave D2.9 HF29 smart safe-refit (`PROSECCO_HF29_SMART_REFIT=0` reverts to D2.8 forced full rebuilds).
pub(super) fn smart_refit_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("PROSECCO_HF29_SMART_REFIT"))
}

const HF29_REFIT_PERIOD_HEALTHY: u16 = 64;
const HF29_REFIT_PERIOD_PRESSURE: u16 = 128;
const HF29_PRESSURE_USED_BYTES: u64 = 5760 << 20;
const HF29_PRESSURE_PHYS_MARGIN: u64 = 160 << 20;

/// Resolves the dynamic HF29 refit period before a clean full rebuild resets BVH AABB bloat:
/// - Explicit `PROSECCO_HF29_REFIT_PERIOD=<N>` override always wins verbatim.
/// - Wave V4.1 default: `64` frames under healthy VRAM (matching D3.1's `0.90%` rebuild ratio) and
///   `128` frames under cliff/over-physical pressure (`used >= 5,760 MiB` or `>= physical - 160 MiB`)
///   to halve dynamic BLAS rebuild bandwidth when the 192 GB/s bus is tight.
pub(super) fn hf29_refit_period_for(used: u64, physical: u64, env_override: Option<u16>) -> u16 {
    if let Some(period) = env_override {
        return period;
    }
    let cliff = used >= HF29_PRESSURE_USED_BYTES
        || (physical > 0 && used >= physical.saturating_sub(HF29_PRESSURE_PHYS_MARGIN));
    if cliff {
        HF29_REFIT_PERIOD_PRESSURE
    } else {
        HF29_REFIT_PERIOD_HEALTHY
    }
}

fn hf29_refit_period_env() -> Option<u16> {
    static ENV: std::sync::OnceLock<Option<u16>> = std::sync::OnceLock::new();
    *ENV.get_or_init(|| {
        std::env::var("PROSECCO_HF29_REFIT_PERIOD")
            .ok()
            .and_then(|v| v.trim().parse::<u16>().ok())
    })
}

/// Live VRAM-pressure-adaptive maximum consecutive `PERFORM_UPDATE` refits before a clean full rebuild.
pub(super) fn hf29_refit_period() -> u16 {
    let env_override = hf29_refit_period_env();
    if let Some(period) = env_override {
        return period;
    }
    let snap = super::card::local_vram_snapshot();
    hf29_refit_period_for(snap.used, snap.physical, None)
}

/// Opt-in switch for `PREFER_FAST_TRACE` dynamic BLAS builds under HF29 smart safe-refit
/// (`PROSECCO_HF29_FAST_TRACE=1` enables `0x5/0x25`; Wave V4.1 defaults OFF -> `0x9/0x29` `PREFER_FAST_BUILD`,
/// matching NVIDIA DXR guidance for dynamic BLASes and eliminating D3.5–V4's `-1.3..-2.5 FPS` `>5.85G` regression).
pub(super) fn hf29_fast_trace_from(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
}

pub(super) fn hf29_fast_trace_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| hf29_fast_trace_from(std::env::var("PROSECCO_HF29_FAST_TRACE").ok().as_deref()))
}

/// Kill switch for static `of_file` BLAS auto-compaction and geometry-key dedup (`PROSECCO_STATIC_BLAS_COMPACT=0` disables).
pub(super) fn static_blas_compact_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("PROSECCO_STATIC_BLAS_COMPACT"))
}

/// Opt-in switch for dynamic per-recorder RT `Bench` scratch shrinking (`LARP_RT_BENCH_SHRINK=1` enables).
/// Wave D3.4 defaults this OFF after live RTX 4050 logs proved frequent `CreateCommittedResource`/`Release`
/// shrink transitions (`109` in D3.3, `17` in D3.2-AB) caused `3.6x–13x` NVIDIA driver thread churn and `+4.5 ms`
/// CPU recording p99 spikes; zero-churn monotonic `16 MiB` initial sizing (`LARP_RT_BENCH_INIT_16`) replaces it.
pub(super) fn bench_shrink_from(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
}

pub(super) fn bench_shrink_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| bench_shrink_from(std::env::var("LARP_RT_BENCH_SHRINK").ok().as_deref()))
}

/// Kill switch for Wave D3.4 zero-churn monotonic `16 MiB` initial per-recorder RT `Bench` sizing
/// (`LARP_RT_BENCH_INIT_16=0` reverts initial allocation to `32 MiB`).
pub(super) fn bench_init_16_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("LARP_RT_BENCH_INIT_16"))
}

static RT_POOL_REFITS: AtomicU64 = AtomicU64::new(0);
static RT_POOL_FULL_REBUILDS: AtomicU64 = AtomicU64::new(0);
static RT_POOL_STATIC_COMPACTED: AtomicU64 = AtomicU64::new(0);
static RT_POOL_STATIC_SAVED_BYTES: AtomicU64 = AtomicU64::new(0);
static RT_POOL_BENCH_SHRUNK_BYTES: AtomicU64 = AtomicU64::new(0);
static RT_POOL_BENCH_LIVE_BYTES: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RtPoolStats {
    pub(crate) refits: u64,
    pub(crate) full_rebuilds: u64,
    pub(crate) static_compacted: u64,
    pub(crate) static_saved_bytes: u64,
    pub(crate) bench_shrunk_bytes: u64,
    pub(crate) bench_live_bytes: u64,
}

pub(crate) fn rt_pool_stats() -> RtPoolStats {
    RtPoolStats {
        refits: RT_POOL_REFITS.load(Relaxed),
        full_rebuilds: RT_POOL_FULL_REBUILDS.load(Relaxed),
        static_compacted: RT_POOL_STATIC_COMPACTED.load(Relaxed),
        static_saved_bytes: RT_POOL_STATIC_SAVED_BYTES.load(Relaxed),
        bench_shrunk_bytes: RT_POOL_BENCH_SHRUNK_BYTES.load(Relaxed),
        bench_live_bytes: RT_POOL_BENCH_LIVE_BYTES.load(Relaxed),
    }
}

pub(super) fn note_bench_alloc(bytes: u64) {
    if bytes != 0 {
        RT_POOL_BENCH_LIVE_BYTES.fetch_add(bytes, Relaxed);
    }
}

pub(super) fn note_bench_free(bytes: u64) {
    if bytes != 0 {
        let _ = RT_POOL_BENCH_LIVE_BYTES.fetch_update(Relaxed, Relaxed, |cur| Some(cur.saturating_sub(bytes)));
    }
}

pub(super) fn note_refit() {
    RT_POOL_REFITS.fetch_add(1, Relaxed);
}

pub(super) fn note_full_rebuild() {
    RT_POOL_FULL_REBUILDS.fetch_add(1, Relaxed);
}

pub(super) fn note_static_compact(saved_bytes: u64) {
    RT_POOL_STATIC_COMPACTED.fetch_add(1, Relaxed);
    if saved_bytes != 0 {
        RT_POOL_STATIC_SAVED_BYTES.fetch_add(saved_bytes, Relaxed);
    }
}

pub(super) fn note_bench_shrunk(bytes: u64) {
    if bytes != 0 {
        RT_POOL_BENCH_SHRUNK_BYTES.fetch_add(bytes, Relaxed);
    }
}

pub(super) fn cpu_opt() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("LARP_PC_RT_CPU_OPT"))
}

pub(super) fn cpu_opt2() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("LARP_PC_RT_CPU_OPT2"))
}

const DROPS_WAITING: usize = 4;

struct Drops<T> {
    send: SyncSender<Vec<T>>,
    worker: std::thread::JoinHandle<()>,
}

impl<T: Send + 'static> Drops<T> {
    fn new() -> Option<Self> {
        let (send, receive) = sync_channel::<Vec<T>>(DROPS_WAITING);
        match std::thread::Builder::new().name("pc-rays-drop".into()).spawn(move || receive.into_iter().for_each(drop)) {
            Ok(worker) => Some(Self { send, worker }),
            Err(why) => {
                tracing::warn!("PC renderer: cannot free buffers of builds in the background: {why}");
                None
            }
        }
    }

    fn release(&self, batch: Vec<T>) {
        match self.send.try_send(batch) {
            Ok(()) => {}
            Err(TrySendError::Full(batch)) => drop(batch),
            Err(TrySendError::Disconnected(batch)) => drop(batch),
        }
    }

    fn finish(self) {
        drop(self.send);
        let _ = self.worker.join();
    }
}

/// Since the start.
#[derive(Default)]
pub(crate) struct Counts {
    pub(super) hf29_rebuilds: AtomicU64,
    pub(super) hf29_compact_updates: AtomicU64,
    pub(super) built: AtomicU64,
    pub(super) updated: AtomicU64,
    /// Those the engine wanted brought up to date, but there was nothing the same to start from.
    pub(super) anew: AtomicU64,
    pub(super) of_files: AtomicU64,
    /// Matching metadata alone cannot prove that the source bytes stayed the same.
    pub(super) repeated_files: AtomicU64,
    pub(super) indices_reused: [AtomicU64; 2],
    /// File entries whose address fell in the DXR range without an exact tracked structure.
    pub(super) unmatched_files: AtomicU64,
    pub(super) of_instances: AtomicU64,
    pub(super) instances: AtomicU64,
    pub(super) made_small: AtomicU64,
    pub(super) unpacked: AtomicU64,
    pub(super) triangles: AtomicU64,
    /// Lists of builds that ran beside the graphics queue, times builds were recorded in the engine's order, and the bytes the first kind had
    /// copied to read them undisturbed.
    pub(super) apart: AtomicU64,
    pub(super) in_line: AtomicU64,
    pub(super) copied: AtomicU64,
    /// Sizes the engine asked for; memory it took and gave back; what there was none for.
    pub(super) asked: AtomicU64,
    taken: AtomicU64,
    given_back: AtomicU64,
    refused: AtomicU64,
    /// Programs that were given one that has memory, but was never built: they get the one with nothing in it.
    pub(super) early: AtomicU64,
}

const STATIC_READBACK_SLOTS: usize = 512;

struct StaticReadbackPool {
    resource: ID3D12Resource,
    cpu: usize,
    free_slots: Vec<u16>,
}

impl StaticReadbackPool {
    fn new(device: &ID3D12Device) -> Result<Self, String> {
        let desc = D3D12_RESOURCE_DESC1 {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: (STATIC_READBACK_SLOTS * 8) as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_NONE,
            ..Default::default()
        };
        let properties = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
        let device10: ID3D12Device10 = device.cast().map_err(err("the device is no ID3D12Device10"))?;
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: plain readback buffer creation.
        unsafe { device10.CreateCommittedResource3(&properties, D3D12_HEAP_FLAG_NONE, &desc, D3D12_BARRIER_LAYOUT_UNDEFINED, None, None, None, &mut made) }
            .map_err(err("static compact readback pool"))?;
        let resource = made.ok_or("no static compact readback pool")?;
        // SAFETY: debug name on owned COM resource.
        let _ = unsafe { resource.SetName(w!("static blas compact readbacks")) };
        let mut mapped = std::ptr::null_mut();
        // SAFETY: readback buffer permanently mapped for host reads after fence retirement.
        unsafe { resource.Map(0, None, Some(&mut mapped)) }.map_err(err("static compact readback map"))?;
        if mapped.is_null() {
            return Err("static compact readback map: null".into());
        }
        // SAFETY: newly created buffer, idle before any GPU copy.
        unsafe { std::ptr::write_bytes(mapped.cast::<u8>(), 0, STATIC_READBACK_SLOTS * 8) };
        Ok(Self {
            resource,
            cpu: mapped as usize,
            free_slots: (0..STATIC_READBACK_SLOTS as u16).rev().collect(),
        })
    }
}

pub(super) struct PendingStaticCompact {
    pub(super) source_va: u64,
    pub(super) original_size: u64,
    pub(super) build_gen: u64,
    pub(super) built_frame: u64,
    pub(super) slot: u16,
}

/// See the module.
pub(crate) struct Rays {
    device: ID3D12Device5,
    prebuild: prebuild::Shared,
    structures: Field,
    /// Prevents CPU allocations with addresses equal to this GPU range (`LARP_RAY_NUMBERS=0` disables).
    _numbers: Option<Numbers>,
    pub(super) exact_file_addresses: bool,
    /// Where the triangles of a structure's geometry are kept, and for one of instances where each instance's are.
    pool: Field,
    /// Persistent unpacked 16-bit index buffers for updatable bottom-level structures (capped <= 32 MiB on <= 6.5 GiB GPUs).
    ib_cache: Field,
    /// Effective VA span cap of `ib_cache`.
    ib_cache_limit: u64,
    /// For every [`ALIGN`] bytes of the structures' memory: where in the pool the triangles of the one that begins there are.
    places: Mapped,
    /// By their places. Each belongs to whoever took it, until it is given back.
    taken: RwLock<HashMap<u64, Taken>>,
    shared_reads: bool,
    /// Given back, but still a structure for the card: since which frame, where, and its bytes. (Locked after `taken`, never before it.)
    fading: Mutex<Vec<(u64, u64, u64)>>,
    /// The stretch the engine deals out by itself.
    dealt: Mutex<Vec<(u64, u64)>>,
    pub(super) signature: ID3D12RootSignature,
    programs: [ID3D12PipelineState; 4],
    /// A structure with no instances, for programs whose own is not there.
    pub(super) nothing: u64,
    /// The bytes a structure without geometry takes.
    pub(super) least: u64,
    /// Structures are built (else rays hit nothing: [`super::light::rays`]).
    on: bool,
    /// Private HF29 comparison. This is fixed for the lifetime of the device.
    nvidia: bool,
    frame: AtomicU64,
    old: Mutex<Vec<(u64, ID3D12Resource)>>,
    drops: Option<Drops<ID3D12Resource>>,
    static_readbacks: Mutex<Option<StaticReadbackPool>>,
    pending_static_compacts: Mutex<VecDeque<PendingStaticCompact>>,
    static_compacts_ready: AtomicBool,
    next_build_gen: AtomicU64,
    /// What became of each structure, if somebody looks at them ([`super::listing::follows_rays`]): when, what, its address, and a number.
    past: Mutex<Vec<(u64, &'static str, u64, u64)>>,
    pub(super) counts: Counts,
}

// SAFETY: D3D12 objects are free-threaded; the rest is atomics and mutexes.
unsafe impl Send for Rays {}
// SAFETY: as above.
unsafe impl Sync for Rays {}

impl Drop for Rays {
    fn drop(&mut self) {
        if let Some(drops) = self.drops.take() {
            drops.finish();
        }
        self.old.get_mut().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// What reads and writes structures, and what builds them, waits for what did before.
pub(super) fn barrier(list: &ID3D12GraphicsCommandList7) {
    let structures = D3D12_GLOBAL_BARRIER {
        SyncBefore: D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE | D3D12_BARRIER_SYNC_COPY_RAYTRACING_ACCELERATION_STRUCTURE,
        SyncAfter: D3D12_BARRIER_SYNC_ALL,
        AccessBefore: D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_READ,
        AccessAfter: D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_READ,
    };
    let memory = D3D12_GLOBAL_BARRIER {
        SyncBefore: D3D12_BARRIER_SYNC_ALL,
        SyncAfter: D3D12_BARRIER_SYNC_ALL,
        AccessBefore: D3D12_BARRIER_ACCESS_COMMON,
        AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
    };
    emit_global(list, &[memory, structures]);
}

#[inline]
fn list_is_compute(list: &ID3D12GraphicsCommandList7) -> bool {
    // SAFETY: plain query on an open command list.
    unsafe { list.GetType() == D3D12_COMMAND_LIST_TYPE_COMPUTE }
}

#[inline]
fn shading_sync(compute: bool) -> D3D12_BARRIER_SYNC {
    if compute { D3D12_BARRIER_SYNC_COMPUTE_SHADING } else { D3D12_BARRIER_SYNC_ALL_SHADING }
}

#[inline]
fn emit_global(list: &ID3D12GraphicsCommandList7, barriers: &[D3D12_GLOBAL_BARRIER]) {
    let group = D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_GLOBAL,
        NumBarriers: barriers.len() as u32,
        Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: barriers.as_ptr() },
    };
    // SAFETY: a list of the caller's; the barriers live for the call.
    unsafe { list.Barrier(&[group]) };
}

/// Narrow barrier before unpacking or copying geometry/instance inputs for BVH builds:
/// synchronizes prior shader/copy writes into the upcoming copy and compute unpack stages without stalling unrelated graphics work.
pub(super) fn before_unpack(list: &ID3D12GraphicsCommandList7) {
    if !super::layouts::narrow() {
        return barrier(list);
    }
    let compute = list_is_compute(list);
    let memory = D3D12_GLOBAL_BARRIER {
        SyncBefore: shading_sync(compute)
            | D3D12_BARRIER_SYNC_COPY
            | D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE,
        SyncAfter: D3D12_BARRIER_SYNC_COMPUTE_SHADING | D3D12_BARRIER_SYNC_COPY,
        AccessBefore: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS | D3D12_BARRIER_ACCESS_COPY_DEST,
        AccessAfter: D3D12_BARRIER_ACCESS_SHADER_RESOURCE
            | D3D12_BARRIER_ACCESS_UNORDERED_ACCESS
            | D3D12_BARRIER_ACCESS_COPY_SOURCE
            | D3D12_BARRIER_ACCESS_COPY_DEST,
    };
    emit_global(list, &[memory]);
}

/// Narrow barrier after unpacking compute passes (`Triangles`, `Corners`, `Instances`): makes UAV
/// writes visible to BuildRaytracingAccelerationStructure and Positions SRVs without draining
/// unrelated graphics or ray-tracing work via SYNC_ALL.
pub(super) fn barrier_after_unpack(list: &ID3D12GraphicsCommandList7) {
    if !super::layouts::narrow() {
        return barrier(list);
    }
    let unpacked = D3D12_GLOBAL_BARRIER {
        SyncBefore: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
        SyncAfter: D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE | D3D12_BARRIER_SYNC_COMPUTE_SHADING,
        AccessBefore: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
        AccessAfter: D3D12_BARRIER_ACCESS_SHADER_RESOURCE,
    };
    emit_global(list, &[unpacked]);
}

/// Narrow barrier before `BuildRaytracingAccelerationStructure` or `Step::Positions`:
/// drains prior unpack compute dispatches, bench copies, and prior AS build/compact passes without `SYNC_ALL/COMMON`.
pub(super) fn before_build(list: &ID3D12GraphicsCommandList7) {
    if !super::layouts::narrow() {
        return barrier(list);
    }
    let memory = D3D12_GLOBAL_BARRIER {
        SyncBefore: D3D12_BARRIER_SYNC_COMPUTE_SHADING
            | D3D12_BARRIER_SYNC_COPY
            | D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE,
        SyncAfter: D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE | D3D12_BARRIER_SYNC_COMPUTE_SHADING,
        AccessBefore: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS | D3D12_BARRIER_ACCESS_COPY_DEST,
        AccessAfter: D3D12_BARRIER_ACCESS_SHADER_RESOURCE | D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
    };
    let structures = D3D12_GLOBAL_BARRIER {
        SyncBefore: D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE | D3D12_BARRIER_SYNC_COPY_RAYTRACING_ACCELERATION_STRUCTURE,
        SyncAfter: D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE | D3D12_BARRIER_SYNC_COPY_RAYTRACING_ACCELERATION_STRUCTURE,
        AccessBefore: D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_READ,
        AccessAfter: D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_READ,
    };
    emit_global(list, &[memory, structures]);
}

/// Narrow barrier after `BuildRaytracingAccelerationStructure`:
/// makes built AS memory visible to subsequent AS builds/compactions and raytracing/inline RayQuery shaders,
/// and makes scratch/postbuild-info UAV writes (and optional merged `Step::Positions` pool writes) visible to subsequent passes.
pub(super) fn after_build(list: &ID3D12GraphicsCommandList7, postbuild_copy: bool, with_positions: bool) {
    if !super::layouts::narrow() {
        return barrier(list);
    }
    let compute = list_is_compute(list);
    let structures = D3D12_GLOBAL_BARRIER {
        SyncBefore: D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE,
        SyncAfter: D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE
            | D3D12_BARRIER_SYNC_COPY_RAYTRACING_ACCELERATION_STRUCTURE
            | D3D12_BARRIER_SYNC_RAYTRACING
            | shading_sync(compute),
        AccessBefore: D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE,
        AccessAfter: D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_READ
            | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE,
    };
    let mut sync_before = D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE;
    let mut access_before = D3D12_BARRIER_ACCESS_UNORDERED_ACCESS;
    let mut sync_after = if postbuild_copy {
        D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE | D3D12_BARRIER_SYNC_COPY
    } else {
        D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE
    };
    let mut access_after = if postbuild_copy {
        D3D12_BARRIER_ACCESS_UNORDERED_ACCESS | D3D12_BARRIER_ACCESS_COPY_SOURCE
    } else {
        D3D12_BARRIER_ACCESS_UNORDERED_ACCESS
    };
    if with_positions {
        // Positions ran alongside the BLAS build on the same unpack barrier, reading bench SRVs
        // and writing the triangle pool UAV. Wait for both before scratch reuse or shaders reading the pool.
        sync_before |= D3D12_BARRIER_SYNC_COMPUTE_SHADING;
        access_before |= D3D12_BARRIER_ACCESS_SHADER_RESOURCE;
        sync_after |= shading_sync(compute) | D3D12_BARRIER_SYNC_COPY;
        access_after |= D3D12_BARRIER_ACCESS_SHADER_RESOURCE | D3D12_BARRIER_ACCESS_COPY_DEST;
    }
    let memory = D3D12_GLOBAL_BARRIER {
        SyncBefore: sync_before,
        SyncAfter: sync_after,
        AccessBefore: access_before,
        AccessAfter: access_after,
    };
    emit_global(list, &[structures, memory]);
}

/// Narrow barrier after copying compacted-size postbuild info out of the bench into title memory.
pub(super) fn after_postbuild_copy(list: &ID3D12GraphicsCommandList7) {
    if !super::layouts::narrow() {
        return barrier(list);
    }
    let compute = list_is_compute(list);
    let memory = D3D12_GLOBAL_BARRIER {
        SyncBefore: D3D12_BARRIER_SYNC_COPY,
        SyncAfter: D3D12_BARRIER_SYNC_COPY | shading_sync(compute),
        AccessBefore: D3D12_BARRIER_ACCESS_COPY_DEST,
        AccessAfter: D3D12_BARRIER_ACCESS_SHADER_RESOURCE
            | D3D12_BARRIER_ACCESS_COPY_SOURCE
            | D3D12_BARRIER_ACCESS_COPY_DEST,
    };
    emit_global(list, &[memory]);
}

/// Narrow barrier before `CopyRaytracingAccelerationStructure(..., COMPACT)`.
pub(super) fn before_compact(list: &ID3D12GraphicsCommandList7) {
    if !super::layouts::narrow() {
        return barrier(list);
    }
    let structures = D3D12_GLOBAL_BARRIER {
        SyncBefore: D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE
            | D3D12_BARRIER_SYNC_COPY_RAYTRACING_ACCELERATION_STRUCTURE,
        SyncAfter: D3D12_BARRIER_SYNC_COPY_RAYTRACING_ACCELERATION_STRUCTURE,
        AccessBefore: D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE
            | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_READ,
        AccessAfter: D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_READ
            | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE,
    };
    emit_global(list, &[structures]);
}

/// Narrow barrier after `CopyRaytracingAccelerationStructure(..., COMPACT)`.
pub(super) fn after_compact(list: &ID3D12GraphicsCommandList7) {
    if !super::layouts::narrow() {
        return barrier(list);
    }
    let compute = list_is_compute(list);
    let structures = D3D12_GLOBAL_BARRIER {
        SyncBefore: D3D12_BARRIER_SYNC_COPY_RAYTRACING_ACCELERATION_STRUCTURE,
        SyncAfter: D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE
            | D3D12_BARRIER_SYNC_COPY_RAYTRACING_ACCELERATION_STRUCTURE
            | D3D12_BARRIER_SYNC_RAYTRACING
            | shading_sync(compute),
        AccessBefore: D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE,
        AccessAfter: D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_READ
            | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE,
    };
    emit_global(list, &[structures]);
}

/// The API's description of a build's inputs. (`descriptions` has to live as long as it is used.)
pub(super) fn inputs(kind: u32, flags: u32, count: u32, instances: u64, descriptions: &[D3D12_RAYTRACING_GEOMETRY_DESC]) -> D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
    D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
        Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE(kind as i32),
        Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS(flags as i32),
        NumDescs: count,
        DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
        Anonymous: if kind == TOP {
            D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { InstanceDescs: instances }
        } else {
            D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { pGeometryDescs: descriptions.as_ptr() }
        },
    }
}

/// How much a structure takes, a build's own notes, and an update's.
fn ask(device: &ID3D12Device5, inputs: &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS) -> [u64; 3] {
    let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
    // SAFETY: a description that lives for the call, and our own answer.
    unsafe { device.GetRaytracingAccelerationStructurePrebuildInfo(inputs, &mut info) };
    if info.ResultDataMaxSizeInBytes == 0 && inputs.Type == D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL && inputs.NumDescs != 0 {
        return [0; 3];
    }
    [info.ResultDataMaxSizeInBytes, info.ScratchDataSizeInBytes, info.UpdateScratchDataSizeInBytes].map(|n| n.max(1).next_multiple_of(ALIGN))
}

/// A buffer of the card's own memory that builds work in: programs of ours and the builder read some of it and write some at the same time.
/// (It is made without a state for the whole of it, which would be one or the other.)
pub(super) fn own_buffer(device: &ID3D12Device, bytes: u64) -> Result<ID3D12Resource, String> {
    let desc = D3D12_RESOURCE_DESC1 {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let properties = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let device: ID3D12Device10 = device.cast().map_err(err("the device is no ID3D12Device10"))?;
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: a plain creation.
    unsafe { device.CreateCommittedResource3(&properties, D3D12_HEAP_FLAG_NONE, &desc, D3D12_BARRIER_LAYOUT_UNDEFINED, None, None, None, &mut made) }
        .map_err(err("a buffer for builds"))?;
    let made = made.ok_or("no buffer for builds")?;
    // SAFETY: a name for whoever looks at a capture.
    let _ = unsafe { made.SetName(w!("the builds' bench")) };
    Ok(made)
}

impl Rays {
    /// `mapper`: who puts memory behind the structures' addresses.
    pub(crate) fn new(device: &ID3D12Device, mapper: &Arc<Mapper>) -> Result<Rays, String> {
        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
        // SAFETY: a plain query into our own structure.
        unsafe { device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS5, (&raw mut options).cast(), size_of_val(&options) as u32) }.map_err(err("options 5"))?;
        if options.RaytracingTier.0 < D3D12_RAYTRACING_TIER_1_1.0 {
            return Err("this card traces no rays out of ordinary programs (DXR 1.1), which the game's light needs".into());
        }
        let own: ID3D12Device5 = device.cast().map_err(err("the device's ray tracing"))?;
        // SAFETY: plain creations; programs of ours, whose root signature stands in each of them.
        let (queue, signature, programs) = unsafe {
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
                .map_err(err("the structures' queue"))?;
            let signature: ID3D12RootSignature = device.CreateRootSignature(0, CODE[0]).map_err(err("the builds' root signature"))?;
            let make = |i: usize| {
                let (name, vector) = VECTOR_CODE[i];
                let use_vector = if i == 1 {
                    std::env::var(name).is_ok_and(|v| enabled(&v))
                } else {
                    super::dlss_inputs::says(name)
                };
                let code = if use_vector { vector } else { CODE[i] };
                let mut desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::ManuallyDrop::new(Some(signature.clone())),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                };
                let made = device.CreateComputePipelineState::<ID3D12PipelineState>(&desc);
                std::mem::ManuallyDrop::drop(&mut desc.pRootSignature);
                made.map_err(err("a program for builds"))
            };
            (queue, signature.clone(), [make(0)?, make(1)?, make(2)?, make(3)?])
        };
        let make = || Field::new(device, mapper, SPAN, true);
        let exact_file_addresses = ray_numbers_on();
        let (structures, numbers) = if exact_file_addresses {
            let (structures, numbers) = numbers::apart(SPAN, make, |field| field.va)?;
            tracing::info!(cpu_reserved = numbers.is_some(), gpu_va = structures.va, "V7.2 ray addresses");
            (structures, numbers)
        } else {
            (make()?, None)
        };
        let pool = Field::new(device, mapper, POOL, false)?;
        let (nvidia, dedicated_vram) = adapter_info(device);
        let ib_cache_limit = ib_cache_span_for(dedicated_vram);
        let ib_cache = Field::new(device, mapper, ib_cache_limit, false)?;
        let places = Mapped::new(device, SPAN / ALIGN * 4)?;
        // SAFETY: the whole mapping, which is ours.
        unsafe { std::ptr::write_bytes(places.cpu as *mut u8, 0xff, places.bytes as usize) };
        let least = ask(&own, &inputs(BOTTOM, FAST_TRACE, 0, 0, &[]))[0];
        let nothing = empty(device, &own, &queue, &structures, mapper)?;
        // (The first of the pool is nobody's and stays noughts: where a program is led there, no triangle is found.)
        pool.take(ALIGN)?;
        tracing::info!(
            "V72_HF29 direct BLAS rebuild guard nvidia={nvidia}, enabled={}, smart_refit={}, fast_trace={}, refit_period={}, refit_period_pressure={}, requested_flags=0xb, ib_cache_cap={} MiB, ib_cache_on={}",
            hf29_on(),
            smart_refit_on(),
            hf29_fast_trace_on(),
            hf29_refit_period(),
            hf29_refit_period_env().unwrap_or(HF29_REFIT_PERIOD_PRESSURE),
            ib_cache_limit >> 20,
            cache_ib_on()
        );
        Ok(Rays {
            device: own,
            prebuild: prebuild::Shared::new(rt_v2() && structures_opt()),
            nothing,
            least,
            on: super::light::rays(),
            nvidia,
            structures,
            _numbers: numbers,
            exact_file_addresses,
            pool,
            ib_cache,
            ib_cache_limit,
            places,
            taken: RwLock::default(),
            shared_reads: super::dlss_inputs::says("LARP_PC_RT_SHARED_READS"),
            fading: Mutex::default(),
            dealt: Mutex::default(),
            signature,
            programs,
            frame: AtomicU64::new(0),
            old: Mutex::default(),
            drops: if super::dlss_inputs::says("LARP_PC_RAYS_ASYNC_DROP") { Drops::new() } else { None },
            static_readbacks: Mutex::default(),
            pending_static_compacts: Mutex::default(),
            static_compacts_ready: AtomicBool::new(false),
            next_build_gen: AtomicU64::new(1),
            past: Mutex::default(),
            counts: Counts::default(),
        })
    }

    /// Structures are built.
    pub(super) fn on(&self) -> bool {
        self.on
    }

    pub(super) fn guarded(&self, of: &Inputs) -> bool {
        hf29_on() && hf29_target(self.nvidia, of.kind, of.wanted())
    }

    /// Keep the prior NVIDIA driver workaround for any remaining refits, stripping `ALLOW_COMPACTION`
    /// at initial build time under smart safe-refit (`0xb -> 0x9` `FAST_BUILD` by default, or `0x5` when
    /// opt-in `PROSECCO_HF29_FAST_TRACE=1`).
    pub(super) fn submitted_flags(&self, of: &Inputs, again: bool) -> u32 {
        let wanted = of.wanted();
        if hf29_on() && smart_refit_on() {
            hf29_smart_flags_with(self.nvidia, of.kind, wanted, again, true, hf29_fast_trace_on())
        } else {
            hf29_flags(self.nvidia, of.kind, wanted, again)
        }
    }

    pub(super) fn frame_now(&self) -> u64 {
        self.frame.load(Relaxed)
    }

    pub(super) fn next_build_gen(&self) -> u64 {
        self.next_build_gen.fetch_add(1, Relaxed)
    }

    pub(super) fn has_ready_static_compacts(&self) -> bool {
        self.static_compacts_ready.load(Acquire)
    }

    pub(super) fn alloc_static_readback(&self) -> Option<(ID3D12Resource, u64, u16)> {
        let mut guard = self.static_readbacks.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            let dev: ID3D12Device = self.device.cast().ok()?;
            *guard = StaticReadbackPool::new(&dev).ok();
        }
        let pool = guard.as_mut()?;
        let slot = pool.free_slots.pop()?;
        Some((pool.resource.clone(), u64::from(slot) * 8, slot))
    }

    pub(super) fn read_static_readback(&self, slot: u16) -> u64 {
        let guard = self.static_readbacks.lock().unwrap_or_else(|e| e.into_inner());
        let Some(pool) = guard.as_ref() else { return 0 };
        if usize::from(slot) >= STATIC_READBACK_SLOTS {
            return 0;
        }
        // SAFETY: slot offset lies inside mapped readback buffer; GPU copy has retired.
        unsafe { ((pool.cpu + usize::from(slot) * 8) as *const u64).read_volatile() }
    }

    pub(super) fn release_static_readback(&self, slot: u16) {
        let mut guard = self.static_readbacks.lock().unwrap_or_else(|e| e.into_inner());
        let Some(pool) = guard.as_mut() else { return };
        if usize::from(slot) >= STATIC_READBACK_SLOTS {
            return;
        }
        // SAFETY: slot offset lies inside mapped readback buffer and fence has retired.
        unsafe { ((pool.cpu + usize::from(slot) * 8) as *mut u64).write(0) };
        pool.free_slots.push(slot);
    }

    pub(super) fn queue_static_compact(&self, source_va: u64, original_size: u64, build_gen: u64, slot: u16) {
        let built_frame = self.frame.load(Relaxed);
        self.pending_static_compacts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(PendingStaticCompact { source_va, original_size, build_gen, built_frame, slot });
    }

    pub(super) fn take_ready_static_compacts(&self) -> Vec<PendingStaticCompact> {
        self.take_ready_static_compacts_budgeted(static_compact_per_frame(), STATIC_COMPACT_BUDGET_BYTES)
    }

    /// Bounded static BLAS compaction drain: drains at most `max_count` BLASes and `max_bytes` original source
    /// bytes per frame (`max_count == 0` = legacy unbounded) so streaming bursts never spike recording CPU.
    /// Always drains at least 1 ready item when non-empty so an oversized single BLAS cannot starve the queue.
    pub(super) fn take_ready_static_compacts_budgeted(&self, max_count: usize, max_bytes: u64) -> Vec<PendingStaticCompact> {
        if !self.static_compacts_ready.load(Acquire) {
            return Vec::new();
        }
        let now = self.frame.load(Relaxed);
        let mut pending = self.pending_static_compacts.lock().unwrap_or_else(|e| e.into_inner());
        let mut ready = Vec::new();
        let mut bytes = 0u64;
        while let Some(front) = pending.front() {
            if front.built_frame + super::field::FRAMES > now {
                break;
            }
            if max_count != 0 && !ready.is_empty() && (ready.len() >= max_count || (max_bytes != 0 && bytes.saturating_add(front.original_size) > max_bytes)) {
                break;
            }
            if let Some(item) = pending.pop_front() {
                bytes = bytes.saturating_add(item.original_size);
                ready.push(item);
            }
        }
        self.static_compacts_ready.store(pending.front().is_some_and(|p| p.built_frame + super::field::FRAMES <= now), Release);
        ready
    }

    pub(super) fn set_static_compact_floor(&self, address: u64, floor: u64) -> bool {
        let at = address.wrapping_sub(self.structures.va);
        let mut taken = self.taken();
        let Some(t) = taken.get_mut(&at) else { return false };
        let Some(built) = t.built.as_mut() else { return false };
        built.compact_floor = floor;
        true
    }

    pub(super) fn program(&self, which: Program) -> &ID3D12PipelineState {
        &self.programs[which as usize]
    }

    fn taken(&self) -> RwLockWriteGuard<'_, HashMap<u64, Taken>> {
        self.taken.write().unwrap_or_else(|e| e.into_inner())
    }

    fn inspect<T>(&self, read: impl FnOnce(&HashMap<u64, Taken>) -> T) -> T {
        if self.shared_reads {
            read(&self.taken.read().unwrap_or_else(|e| e.into_inner()))
        } else {
            read(&self.taken())
        }
    }

    fn fading(&self) -> MutexGuard<'_, Vec<(u64, u64, u64)>> {
        self.fading.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The card's address of the pool, and what programs that look instances up in it want to know of the structures' memory.
    pub(super) fn pool(&self) -> u64 {
        self.pool.va
    }
    pub(super) fn places(&self) -> (u64, [u32; 3]) {
        (self.places.va, [self.structures.va as u32, (self.structures.va >> 32) as u32, (SPAN / ALIGN) as u32])
    }

    /// An address lies in the structures' memory.
    pub(crate) fn holds(&self, at: u64) -> bool {
        at.wrapping_sub(self.structures.va) < SPAN
    }

    // -----------------------------------------------------------------------
    // What the engine asks.
    // -----------------------------------------------------------------------

    /// How big a structure gets for an explicit flag set, through the shared L2 prebuild cache.
    pub(super) fn sizes_with_flags(&self, of: &Inputs, geometries: &[Geometry], flags: u32) -> [u64; 3] {
        self.prebuild.get(of, flags, geometries, || self.raw_sizes_with_flags(of, geometries, flags))
    }

    /// How big a structure gets for an explicit flag set, directly from this device.
    pub(super) fn raw_sizes_with_flags(&self, of: &Inputs, geometries: &[Geometry], flags: u32) -> [u64; 3] {
        self.counts.asked.fetch_add(1, Relaxed);
        // (The builder looks whether an address is there, not where it is.)
        let there = |address: u64| if address != 0 { ALIGN } else { 0 };
        let all: Vec<_> = geometries.iter().map(|g| g.for_card([there(g.transform()), if g.counts().0 != 0 { ALIGN } else { 0 }, ALIGN])).collect();
        ask(&self.device, &inputs(of.kind, flags, if of.kind == TOP { of.count } else { all.len() as u32 }, ALIGN, &all))
    }

    /// How big a structure gets. For static `BOTTOM` (`!ALLOW_UPDATE`) queries when `PROSECCO_STATIC_BLAS_COMPACT=1`,
    /// also accounts for `ALLOW_COMPACTION` prebuild sizing so `room` fits internal auto-compaction (`>= 64 KiB`).
    pub(super) fn sizes(&self, of: &Inputs, geometries: &[Geometry]) -> [u64; 3] {
        let base_flags = self.submitted_flags(of, false);
        let base = self.sizes_with_flags(of, geometries, base_flags);
        if static_blas_compact_on()
            && of.kind == BOTTOM
            && of.wanted() & ALLOW_UPDATE == 0
            && (base_flags & ALLOW_COMPACTION == 0)
            && base[0] >= (64 << 10)
        {
            let compact = self.sizes_with_flags(of, geometries, FAST_TRACE | ALLOW_COMPACTION);
            return [base[0].max(compact[0]), base[1].max(compact[1]), base[2].max(compact[2])];
        }
        base
    }

    /// The same for a description of the engine's. Where none are built those of geometry take nothing: that is the engine's own word for none, and it
    /// takes no memory and builds nothing then.
    ///
    /// # Safety
    /// It and its geometries are alive for the call.
    pub(crate) unsafe fn sizes_of(&self, description: usize) -> [u64; 3] {
        // SAFETY: the caller's.
        unsafe {
            let of = get::<Inputs>(description);
            if !self.on && of.kind != TOP {
                return [0; 3];
            }
            self.sizes(&of, &of.geometries())
        }
    }

    /// Memory for a structure: its address.
    pub(crate) fn take(&self, bytes: u64) -> Option<u64> {
        match self.structures.take(bytes) {
            Ok(at) => {
                self.counts.taken.fetch_add(1, Relaxed);
                self.notes("taken", at, bytes);
                self.taken().insert(at, Taken { len: bytes, ..Default::default() });
                Some(self.structures.va + at)
            }
            Err(_) => {
                self.counts.refused.fetch_add(1, Relaxed);
                None
            }
        }
    }

    /// A stretch the engine deals out by itself: memory comes behind the pieces.
    pub(crate) fn take_stretch(&self, bytes: u64) -> Option<u64> {
        let at = self.structures.take_bare(bytes)?;
        self.dealt.lock().unwrap_or_else(|e| e.into_inner()).push((at, bytes));
        Some(self.structures.va + at)
    }

    /// The engine dealt out a piece of its stretch. `false`: there is no memory for it.
    pub(crate) fn piece(&self, address: u64, bytes: u64) -> bool {
        if !self.holds(address) || bytes == 0 {
            return false;
        }
        let at = address - self.structures.va;
        if self.structures.back(at, bytes).is_err() {
            self.counts.refused.fetch_add(1, Relaxed);
            return false;
        }
        self.counts.taken.fetch_add(1, Relaxed);
        self.notes("dealt out", at, bytes);
        // (What lay there and began elsewhere is overwritten soon. One that begins at the same place gets a new entry when it is built.)
        // Take the same locks in the same order as frame(). A shorter replacement
        // at the old start can be live while the tail of the retired range is
        // handed out again. Only erase a place if it still belongs to the old
        // structure. Do this at reuse, avoiding a full scan on every build.
        let before = {
            let mut taken = self.taken();
            self.fading().retain(|&(_, from, len)| {
                let over = from != at && from < at + bytes && at < from + len;
                if over && taken.get(&from).is_none_or(|t| t.built.is_none()) {
                    self.places.put((from / ALIGN) as u32, NOWHERE);
                }
                !over
            });
            taken.insert(at, Taken { len: bytes, dealt: true, ..Default::default() })
        };
        // (One that began there and that nobody told us the end of.)
        if let Some(t) = before {
            self.leaves(at, &t, self.frame.load(Relaxed));
        }
        true
    }

    /// The engine gives an address back (`why`: for whoever looks at it later). `true`: it was ours to deal out, and nobody else has to hear
    /// of it.
    pub(crate) fn given_back(&self, address: u64, why: &'static str) -> bool {
        if !self.holds(address) {
            return false;
        }
        let at = address - self.structures.va;
        self.notes(why, at, 0);
        let now = self.frame.load(Relaxed);
        // (The first piece of a stretch begins where the stretch does. The engine gives the stretch back when nothing of it is used.)
        let gone = self.taken().remove(&at);
        if let Some(t) = gone {
            self.leaves(at, &t, now);
            return !t.dealt;
        }
        let mut stretches = self.dealt.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = stretches.iter().position(|s| s.0 == at) {
            let (at, bytes) = stretches.swap_remove(i);
            let left: Vec<_> = self.taken().extract_if(|a, _| (at..at + bytes).contains(a)).collect();
            left.iter().for_each(|(at, t)| self.leaves(*at, t, now));
            self.structures.leave_bare(at, bytes, now);
            return true;
        }
        // (A piece nobody told us of is the engine's own to give back.)
        !stretches.iter().any(|&(from, bytes)| (from..from + bytes).contains(&at))
    }

    fn notes(&self, what: &'static str, at: u64, number: u64) {
        if super::listing::follows_rays() {
            self.past.lock().unwrap_or_else(|e| e.into_inner()).push((self.frame.load(Relaxed), what, at, number));
        }
    }

    /// What became of each structure, a line each: the frame, what, its address, and a number (bytes, an entry, flags, or another address).
    pub(super) fn past(&self) -> String {
        let all = self.past.lock().unwrap_or_else(|e| e.into_inner());
        let mut text = format!("now {}\n", self.frame.load(Relaxed));
        all.iter().for_each(|(frame, what, at, number)| text.push_str(&format!("{frame} {what} {:#x} {number:#x}\n", self.structures.va + at)));
        text
    }

    fn leaves(&self, at: u64, t: &Taken, now: u64) {
        self.counts.given_back.fetch_add(1, Relaxed);
        // The list of places keeps it until its memory goes ([`Rays::frame`]): the card reads that list when it builds, and may be two frames behind.
        // The engine gives a structure back a frame or two after its last use. (Until 12-24 it was struck out at once, and what it belonged to was
        // missing from reflections for a frame.)
        let mut fading = self.fading();
        fading.retain(|f| f.1 != at);
        fading.push((now, at, t.len));
        drop(fading);
        if let Some((place, bytes)) = t.beside {
            self.pool.leave(place, bytes, now);
        }
        for entry in t.unpacked_ibs.iter().flatten() {
            self.ib_cache.leave(entry.off, entry.bytes, now);
        }
        if t.dealt {
            self.structures.leave_memory(at, t.len, now);
        } else {
            self.structures.leave(at, t.len, now);
        }
    }

    // -----------------------------------------------------------------------
    // What the recorder does.
    // -----------------------------------------------------------------------

    /// How much memory a structure's address has, and what was built there.
    pub(super) fn at(&self, address: u64) -> Option<(u64, Option<Built>)> {
        if !self.holds(address) {
            return None;
        }
        self.inspect(|taken| taken.get(&(address - self.structures.va)).map(|t| (t.len, t.built)))
    }

    /// A rebuild or refit with unchanged metadata needs neither a new allocation nor a
    /// write to the mapped offset table. Recheck the kind and size under the same guard.
    /// This only reuses storage. The GPU still builds and writes the new contents.
    pub(super) fn updated(&self, address: u64, built: Built, beside: u64, top: bool) -> u32 {
        let at = address.wrapping_sub(self.structures.va);
        let serves = |have: u64| have >= beside && have <= 2 * beside.next_multiple_of(4096);
        enum Outcome {
            Exact(u32),
            UpdateStreak(u32),
            Fallback,
        }
        let fast = self.inspect(|taken| {
            let Some(t) = taken.get(&at) else { return Outcome::Fallback };
            let Some(existing) = t.built else { return Outcome::Fallback };
            if t.geometry == top || !existing.same_descriptor(&built) {
                return Outcome::Fallback;
            }
            let place = match (beside, t.beside) {
                (0, None) => NOWHERE,
                (b, Some((place, have))) if b != 0 && serves(have) => place as u32,
                _ => return Outcome::Fallback,
            };
            if existing == built { Outcome::Exact(place) } else { Outcome::UpdateStreak(place) }
        });
        match fast {
            Outcome::Exact(place) => {
                self.notes("updated", at, built.flags.into());
                place
            }
            Outcome::UpdateStreak(place) => {
                if let Some(t) = self.taken().get_mut(&at) {
                    t.built = Some(built);
                }
                self.notes("updated", at, built.flags.into());
                place
            }
            Outcome::Fallback => self.built(address, built, beside, top),
        }
    }

    /// A structure is built at an address from here on. `beside`: the bytes that are kept beside it, `varies`: next time it may be some more, for it is one of
    /// instances.
    /// Where they go (the same place as before if it serves), or [`NOWHERE`].
    pub(super) fn built(&self, address: u64, built: Built, beside: u64, varies: bool) -> u32 {
        let at = address.wrapping_sub(self.structures.va);
        let now = self.frame.load(Relaxed);
        self.notes("built", at, built.flags.into());
        let mut taken = self.taken();
        let Some(t) = taken.get_mut(&at) else { return NOWHERE };
        let serves = |have: u64| have >= beside && have <= 2 * beside.next_multiple_of(4096);
        if let Some((place, bytes)) = t.beside.filter(|&(_, bytes)| beside == 0 || !serves(bytes)) {
            self.pool.leave(place, bytes, now);
            t.beside = None;
        }
        if t.beside.is_none() && beside != 0 {
            let bytes = if varies { beside + beside / 4 } else { beside };
            t.beside = self.pool.take(bytes).ok().map(|place| (place, bytes));
        }
        t.geometry = !varies;
        t.built = Some(built);
        let place = t.beside.map(|(place, _)| place as u32);
        // (One of instances may lie where one of geometry was that an old instance still names. To such a list it is no structure: a builder that was
        // given it, or the very one it builds, has every ray miss everything.)
        self.places.put((at / ALIGN) as u32, if varies { NOWHERE } else { place.unwrap_or(UNKEPT) });
        place.unwrap_or(NOWHERE)
    }

    /// A structure was made smaller: what is kept beside it goes along. (The first one's lists still find it where it was.)
    pub(super) fn made_small(&self, from: u64, to: u64) {
        let [from, to] = [from, to].map(|a| a.wrapping_sub(self.structures.va));
        self.notes("made smaller at", from, self.structures.va + to);
        let mut taken = self.taken();
        let Some(source) = taken.get(&from).cloned() else { return };
        if !taken.contains_key(&to) {
            return;
        }
        if let Some(t) = taken.get_mut(&from) {
            t.beside = None;
            t.unpacked_ibs.clear();
        }
        if let Some(t) = taken.get_mut(&to) {
            let now = self.frame.load(Relaxed);
            if let Some((place, bytes)) = t.beside.take() {
                self.pool.leave(place, bytes, now);
            }
            for entry in t.unpacked_ibs.drain(..).flatten() {
                self.ib_cache.leave(entry.off, entry.bytes, now);
            }
            (t.geometry, t.built, t.beside) = (source.geometry, source.built.map(|b| Built { small: true, ..b }), source.beside);
            (t.update_scratch, t.unpacked_ibs) = (source.update_scratch, source.unpacked_ibs);
        }
        self.places.put((to / ALIGN) as u32, source.beside.map_or(UNKEPT, |(place, _)| place as u32));
    }

    /// A structure was cloned without compaction (e.g., guarded `0x9` dynamic BLAS).
    pub(super) fn made_cloned(&self, from: u64, to: u64) {
        let [from, to] = [from, to].map(|a| a.wrapping_sub(self.structures.va));
        self.notes("cloned at", from, self.structures.va + to);
        let mut taken = self.taken();
        let Some(source) = taken.get(&from).cloned() else { return };
        if !taken.contains_key(&to) {
            return;
        }
        if let Some(t) = taken.get_mut(&from) {
            t.beside = None;
            t.unpacked_ibs.clear();
        }
        if let Some(t) = taken.get_mut(&to) {
            let now = self.frame.load(Relaxed);
            if let Some((place, bytes)) = t.beside.take() {
                self.pool.leave(place, bytes, now);
            }
            for entry in t.unpacked_ibs.drain(..).flatten() {
                self.ib_cache.leave(entry.off, entry.bytes, now);
            }
            (t.geometry, t.built, t.beside) = (source.geometry, source.built, source.beside);
            (t.update_scratch, t.unpacked_ibs) = (source.update_scratch, source.unpacked_ibs);
        }
        self.places.put((to / ALIGN) as u32, source.beside.map_or(UNKEPT, |(place, _)| place as u32));
    }

    /// Moves compacted BLAS state back from `staging_va` onto the engine-referenced `target_va` and shrinks the
    /// vacated tail of `target_va` inside `Field` so freed tiles return real physical VRAM!
    pub(super) fn clone_static_back(&self, staging_va: u64, target_va: u64, compact_aligned: u64) {
        let [staging, target] = [staging_va, target_va].map(|a| a.wrapping_sub(self.structures.va));
        self.notes("static compact cloned back", staging, target_va);
        let now = self.frame.load(Relaxed);
        let mut taken = self.taken();
        let Some(staged) = taken.get(&staging).cloned() else { return };
        if !taken.contains_key(&target) {
            return;
        }
        if let Some(t) = taken.get_mut(&staging) {
            t.beside = None;
            t.unpacked_ibs.clear();
        }
        let mut shrink: Option<(u64, u64, bool)> = None;
        if let Some(t) = taken.get_mut(&target) {
            if let Some((place, bytes)) = t.beside.take() {
                self.pool.leave(place, bytes, now);
            }
            for entry in t.unpacked_ibs.drain(..).flatten() {
                self.ib_cache.leave(entry.off, entry.bytes, now);
            }
            (t.geometry, t.built, t.beside) = (staged.geometry, staged.built, staged.beside);
            (t.update_scratch, t.unpacked_ibs) = (staged.update_scratch, staged.unpacked_ibs);
            if compact_aligned > 0 && compact_aligned < t.len {
                shrink = Some((t.len, compact_aligned, !t.dealt));
                t.len = compact_aligned;
            }
        }
        drop(taken);
        if let Some((old_len, new_len, release_addresses)) = shrink {
            self.structures.shrink_tail(target, old_len, new_len, now, release_addresses);
        }
        self.places.put((target / ALIGN) as u32, staged.beside.map_or(UNKEPT, |(place, _)| place as u32));
    }

    /// The scratch bytes an update of the structure at `address` takes, as last asked. 0: not known.
    pub(super) fn update_scratch(&self, address: u64) -> u64 {
        self.inspect(|taken| taken.get(&address.wrapping_sub(self.structures.va)).map_or(0, |t| t.update_scratch))
    }

    pub(super) fn set_update_scratch(&self, address: u64, bytes: u64) {
        let at = address.wrapping_sub(self.structures.va);
        if self.update_scratch(address) != bytes
            && let Some(t) = self.taken().get_mut(&at)
        {
            t.update_scratch = bytes;
        }
    }

    /// The index buffer [`Self::cached_ib`] has filled for these numbers, without taking a place when there is none.
    pub(super) fn cached_ib_hit(&self, address: u64, geom_idx: usize, key: (u64, u32, u32, bool), bytes: u64, list: u64) -> Option<u64> {
        if !cache_ib_on() || !self.holds(address) || bytes == 0 {
            return None;
        }
        self.inspect(|taken| {
            let entry = taken.get(&(address - self.structures.va))?.unpacked_ibs.get(geom_idx)?.as_ref()?;
            (entry.key == key && entry.bytes >= bytes && (entry.ready.load(Acquire) || entry.list == list)).then(|| self.ib_cache.va + entry.off)
        })
    }

    /// Gives back one sub-geometry's place: its build reads the output of another, so nothing fills its own.
    pub(super) fn forget_cached_ib(&self, address: u64, geom_idx: usize) {
        if !self.holds(address) {
            return;
        }
        let now = self.frame.load(Relaxed);
        if let Some(entry) = self.taken().get_mut(&(address - self.structures.va)).and_then(|t| t.unpacked_ibs.get_mut(geom_idx)?.take()) {
            self.ib_cache.leave(entry.off, entry.bytes, now);
        }
    }

    /// Returns `(gpu_va, hit)` for an unpacked 16-bit index buffer belonging to `address` sub-geometry `geom_idx`.
    pub(super) fn cached_ib(&self, address: u64, geom_idx: usize, key: (u64, u32, u32, bool), bytes: u64, allow_hit: bool, list: u64) -> Option<(u64, bool)> {
        if !cache_ib_on() || !self.holds(address) || bytes == 0 {
            return None;
        }
        if allow_hit
            && let Some(va) = self.cached_ib_hit(address, geom_idx, key, bytes, list)
        {
            return Some((va, true));
        }
        let at = address - self.structures.va;
        let now = self.frame.load(Relaxed);
        let mut taken = self.taken();
        let t = taken.get_mut(&at)?;
        if t.unpacked_ibs.len() <= geom_idx {
            t.unpacked_ibs.resize(geom_idx + 1, None);
        }
        if let Some(old) = t.unpacked_ibs[geom_idx].take() {
            self.ib_cache.leave(old.off, old.bytes, now);
        }
        let off = self.ib_cache.take(bytes).ok()?;
        let ready = pending_ib_ready(list);
        t.unpacked_ibs[geom_idx] = Some(CachedIb { key, off, bytes, list, ready });
        Some((self.ib_cache.va + off, false))
    }

    /// Releases any previously cached unpacked index buffers for `address`.
    pub(super) fn clear_cached_ibs(&self, address: u64) {
        if !self.holds(address) {
            return;
        }
        let at = address - self.structures.va;
        if !self.inspect(|taken| taken.get(&at).is_some_and(|t| !t.unpacked_ibs.is_empty())) {
            return;
        }
        let now = self.frame.load(Relaxed);
        if let Some(t) = self.taken().get_mut(&at) {
            for entry in t.unpacked_ibs.drain(..).flatten() {
                self.ib_cache.leave(entry.off, entry.bytes, now);
            }
        }
    }

    /// For a structure of instances: where in the pool it is said where each one's triangles are.
    pub(super) fn beside(&self, address: u64) -> Option<u64> {
        self.inspect(|taken| taken.get(&address.wrapping_sub(self.structures.va))?.beside.map(|(place, _)| place))
    }

    /// A buffer the lists recorded so far still use.
    pub(super) fn no_longer(&self, buffer: ID3D12Resource) {
        self.old.lock().unwrap_or_else(|e| e.into_inner()).push((self.frame.load(Relaxed), buffer));
    }

    pub(super) fn frame(&self) {
        let now = self.frame.fetch_add(1, Relaxed) + 1;
        // (Before the memory is anybody's again. Where something was built since, the entry is that one's.)
        {
            let taken = self.taken();
            self.fading().retain(|&(since, at, _)| {
                let stays = since + super::field::FRAMES > now;
                if !stays && taken.get(&at).is_none_or(|t| t.built.is_none()) {
                    self.places.put((at / ALIGN) as u32, NOWHERE);
                }
                stays
            });
        }
        self.structures.frame(now);
        self.pool.frame(now);
        self.ib_cache.frame(now);
        let gone: Vec<ID3D12Resource> = {
            let mut old = self.old.lock().unwrap_or_else(|e| e.into_inner());
            old.extract_if(.., |(since, _)| *since + super::field::FRAMES <= now).map(|(_, b)| b).collect()
        };
        if !gone.is_empty() {
            if let Some(drops) = &self.drops {
                drops.release(gone);
            } else {
                drop(gone);
            }
        }
        let has_ready = self
            .pending_static_compacts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .front()
            .is_some_and(|p| p.built_frame + super::field::FRAMES <= now);
        if has_ready {
            self.static_compacts_ready.store(true, Release);
        }
    }

    /// The buffers programs look a hit's triangle up in, for files: what their names end in, and the bytes that are used.
    pub(super) fn all(&self) -> [(&'static str, &ID3D12Resource, u64); 2] {
        [("-corners.bin", self.pool.resource(), self.pool.end()), ("-places.bin", &self.places.resource, self.places.bytes)]
    }

    /// Every structure in a line: its address, how much memory it has, what it was built as, and what is kept beside it.
    pub(super) fn text(&self) -> String {
        let mut lines: Vec<(u64, Taken)> = self.inspect(|taken| taken.iter().map(|(&at, t)| (at, t.clone())).collect());
        lines.sort_unstable_by_key(|(at, _)| *at);
        let mut text = format!("from {:#x}\n", self.structures.va);
        for (at, t) in lines {
            let built = t.built.map_or("not built".into(), |b| format!("flags {:#x}{}", b.flags, if b.small { " made smaller" } else { "" }));
            let beside = t.beside.map_or("nothing beside".into(), |(place, bytes)| format!("beside {place:#x}+{bytes:#x}"));
            text.push_str(&format!("{:#x} {:#x} {built} {beside}\n", self.structures.va + at, t.len));
        }
        text
    }

    /// Non-blocking empty 2 MiB block trim across BVH (`structures`), triangle (`pool`), and `ib_cache` fields for `SpillGuard`.
    pub(super) fn trim_empties(&self, min_age: std::time::Duration) -> (u32, u64) {
        let (sh, sb) = self.structures.trim_empties(min_age);
        let (ph, pb) = self.pool.trim_empties(min_age);
        let (ih, ib) = self.ib_cache.trim_empties(min_age);
        (sh.saturating_add(ph).saturating_add(ih), sb.saturating_add(pb).saturating_add(ib))
    }

    /// Bytes of memory the structures, triangle pool, and cached unpacked IBs hold.
    pub(super) fn bytes_there(&self) -> u64 {
        self.structures.bytes().1 + self.pool.bytes().1 + self.ib_cache.bytes().1
    }

    /// The counters in one line.
    pub(crate) fn line(&self) -> String {
        let c = &self.counts;
        let n = |v: &AtomicU64| v.load(Relaxed);
        let (mut alive, mut pieces, mut built) = (0u64, 0u64, 0u64);
        for t in self.taken().values() {
            alive += 1;
            pieces += if t.dealt { t.len } else { 0 };
            built += u64::from(t.built.is_some());
        }
        let stretch: u64 = self.dealt.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|s| s.1).sum();
        let ((taken, memory), (kept, pool)) = (self.structures.bytes(), self.pool.bytes());
        format!(
            "structures: {} built ({} of the game's files, {} in place of an update), {} brought up to date, {} of instances ({} instances), {} made smaller; {} buffers unpacked, \
             {} triangles kept; {} lists of builds beside the graphics queue with {} KiB copied for them, {} times in its order; {alive} there ({built} built), {} MiB in pieces of the engine's {} MiB, {} MiB in all with {} MiB of memory, triangles beside them {} of {} MiB; \
             {} sizes asked, {} taken, {} given back, {} without memory; {} times one was named before it was built; {} file addresses in the DXR range without an exact tracked entry; V72_HF29 rebuilt={} compact_updates={}; {} file builds with matching metadata, packed indices reused {} on builds and {} on refits",
            n(&c.built),
            n(&c.of_files),
            n(&c.anew),
            n(&c.updated),
            n(&c.of_instances),
            n(&c.instances),
            n(&c.made_small),
            n(&c.unpacked),
            n(&c.triangles),
            n(&c.apart),
            n(&c.copied) >> 10,
            n(&c.in_line),
            pieces >> 20,
            stretch >> 20,
            taken >> 20,
            memory >> 20,
            kept >> 20,
            pool >> 20,
            n(&c.asked),
            n(&c.taken),
            n(&c.given_back),
            n(&c.refused),
            n(&c.early),
            n(&c.unmatched_files),
            n(&c.hf29_rebuilds),
            n(&c.hf29_compact_updates),
            n(&c.repeated_files),
            n(&c.indices_reused[0]),
            n(&c.indices_reused[1]),
        )
    }
}

fn hf29_target(nvidia: bool, kind: u32, flags: u32) -> bool {
    nvidia && kind == BOTTOM && flags == (ALLOW_UPDATE | ALLOW_COMPACTION | FAST_BUILD)
}

fn hf29_flags(nvidia: bool, _kind: u32, flags: u32, again: bool) -> u32 {
    if !again { return flags; }
    let mask = if nvidia { ALLOW_COMPACTION } else { 0 };
    (flags & !mask) | PERFORM_UPDATE
}

/// Wave D2.9 / V4.1 smart safe-refit flags: strips `ALLOW_COMPACTION` at initial build time and on refit
/// for the NVIDIA guarded `0xb` class. By default (`fast_trace=false`, NVIDIA DXR best practice for dynamic
/// BLASes), keeps `0x9` initial / `0x29` refit (`ALLOW_UPDATE | FAST_BUILD`); when opt-in `fast_trace=true`
/// (`PROSECCO_HF29_FAST_TRACE=1`), promotes `FAST_BUILD -> FAST_TRACE` (`0xb -> 0x5` initial / `0x25` refit).
pub(super) fn hf29_smart_flags_with(nvidia: bool, kind: u32, flags: u32, again: bool, smart: bool, fast_trace: bool) -> u32 {
    if smart && hf29_target(nvidia, kind, flags) {
        let mut stripped = flags & !ALLOW_COMPACTION;
        if fast_trace {
            stripped = (stripped & !FAST_BUILD) | FAST_TRACE;
        }
        if again { stripped | PERFORM_UPDATE } else { stripped }
    } else {
        hf29_flags(nvidia, kind, flags, again)
    }
}

#[test]
fn hf29_only_changes_the_observed_nvidia_geometry_class() {
    assert!(hf29_target(true, BOTTOM, 0xb));
    assert_eq!(hf29_flags(true, BOTTOM, 0xb, false), 0xb);
    assert_eq!(hf29_flags(true, BOTTOM, 0xb, true), 0x29);
    assert!(!hf29_target(false, BOTTOM, 0xb));
    assert!(!hf29_target(true, TOP, 0xb));
    assert!(!hf29_target(true, BOTTOM, 7));
    assert_eq!(hf29_flags(false, BOTTOM, 0xb, true), 0x2b);
    assert_eq!(hf29_flags(true, BOTTOM, 7, true), 0x25);
    assert_eq!(hf29_flags(true, TOP, 0xb, true), 0x29);
}

fn ray_numbers_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_RAY_NUMBERS")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// Whether the card is NVIDIA and its dedicated VRAM size in bytes.
fn adapter_info(device: &ID3D12Device) -> (bool, u64) {
    // SAFETY: plain queries.
    unsafe {
        let of = |f: IDXGIFactory4| f.EnumAdapterByLuid::<IDXGIAdapter1>(device.GetAdapterLuid())?.GetDesc1();
        CreateDXGIFactory1().and_then(of).map_or((false, 0), |d| (d.VendorId == 0x10DE, d.DedicatedVideoMemory as u64))
    }
}

/// Builds a structure without instances, and waits for it: its address.
fn empty(device: &ID3D12Device, own: &ID3D12Device5, queue: &ID3D12CommandQueue, structures: &Field, mapper: &Mapper) -> Result<u64, String> {
    let of = inputs(TOP, FAST_TRACE, 0, 0, &[]);
    let [bytes, notes, _] = ask(own, &of);
    let at = structures.va + structures.take(bytes)?;
    let scratch = own_buffer(device, notes)?;
    // SAFETY: a list of our own with one build into memory of ours, run to its end before anything of it goes.
    unsafe {
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).map_err(err("an allocator"))?;
        let list: ID3D12GraphicsCommandList7 = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).map_err(err("a list"))?;
        let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
            DestAccelerationStructureData: at,
            Inputs: of,
            SourceAccelerationStructureData: 0,
            ScratchAccelerationStructureData: scratch.GetGPUVirtualAddress(),
        };
        list.BuildRaytracingAccelerationStructure(&desc, None);
        list.Close().map_err(err("the empty structure's list"))?;
        mapper.before(queue)?;
        queue.ExecuteCommandLists(&[Some(list.cast().map_err(err("a list"))?)]);
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).map_err(err("a fence"))?;
        queue.Signal(&fence, 1).map_err(err("a signal"))?;
        fence.SetEventOnCompletion(1, Default::default()).map_err(err("a wait"))?;
        device.GetDeviceRemovedReason().map_err(err("the card, after an empty structure"))?;
    }
    Ok(at)
}

#[cfg(test)]
#[path = "rays_tests.rs"]
mod tests;
