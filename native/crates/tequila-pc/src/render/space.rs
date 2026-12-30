//! The title's address space on the card (`docs/PC_RENDER.md`, "Memory").
//!
//! The engine keeps one kind of address for the processor and the graphics chip, does arithmetic on it and stores it in views, tables and
//! root arguments. So the card gets the same space: reserved buffers ("windows") over every address the title can have ([`SPAN`]). A window
//! begins every [`STEP`] and is twice as long, so whatever begins in one and is no longer than a step ends in it; the byte at title address
//! `a` is byte `a % STEP` of window `a / STEP`. Turning an address into the card's is one table entry and one addition.
//!
//! (One buffer over all of it would do without the table, and shaders and address writes take it, but the driver of the card this was
//! written on cuts the offsets of copy commands to 32 bits: a copy from 5 GiB read what lies at 1 GiB. No offset here passes 32 bits.)
//!
//! Card memory stands behind the parts that hold buffers, [`GRANULE`] by granule (the pages the engine's streaming allocator works in),
//! from the first time a buffer lies there ([`Space::hold`]) to a few frames after the last one there went ([`Space::let_go`]). It is
//! memory of the card that the processor writes in place (an upload heap on the card, "resizable BAR"), in heaps of [`HEAP`] bytes that go
//! back to the card some seconds after the last buffer in them went (a thread makes them ahead and lets them go, [`Space::work`]): what the
//! engine writes for the
//! card is copied there once, at the end of its write window, with no staging, no copy list and no order between queues to keep. That is
//! right for the reason it was right on the console: the engine never writes what a list in flight still reads. The engine's block for a
//! frame's small things is that memory itself as far as the engine only writes there ([`Space::arena`]): nothing of it is copied. What it
//! reads there too is ordinary memory, with a copy on the card ([`super::cached`]).
//!
//! What processor and card both use at any time (results the processor reads, memory it writes with no window around it) is the title's own
//! memory on the card too: a buffer of ours lies over it in place ([`Space::show`]), so both see each other's writes as on the console. The
//! card reaches it over the bus, which is for small things. (The driver takes such memory for buffers of their own and not for the windows'
//! tiles; so an address in it leads to the buffer over it.) The title's heaps are sections of Windows', which are opened whole and by their
//! handles: opening memory by its address loses what others write there meanwhile ([`crate::system::pieces`]). But only the granules somebody
//! asked for are the title's from then on, and who asked is kept ([`Wants`]): where nobody needs that memory (any more), a buffer that does not
//! either gets the card's instead ([`Space::hold`]). Else the engine's largest buffers would end up behind the bus, one after the other.
//!
//! The finished programs name constants by a short address, below 2 GiB ([`SHORT`]). Constants that lie higher get a second address there
//! that shows the same memory ([`Space::short`]): addresses nobody else is given, because we take them from the process first. What is
//! shown in place has none, however low it lies: constants there (the engine writes a draw's into heaps of the frame's in its own memory) are
//! copied into memory of ours that has ([`Space::near`]).
//!
//! The card counts a typed view's texels from its buffer's beginning. Texels of three floats begin on any four bytes of the game's buffers,
//! and a window's beginning is no multiple of 12. So the windows can begin one or two granules earlier as well ([`Space::on_twelve`]): a
//! granule is 4 bytes more than a multiple of 12, and one of the three fits.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU32, AtomicU64, AtomicUsize, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, RwLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Memory::*;
use windows::core::{HSTRING, Interface};

use super::cached::Cached;
use super::card;
use super::cvv;
use super::files;
use super::files_card::Stretches;
use super::mapper::{CopyOp, Mapper, Row};
use super::slow::{self, On};
use super::views::Mapped;
use crate::d3d::err;
use crate::system::pieces;

/// Title addresses lie below this, as all of a program's do. (The title's own heaps lie where Windows puts them: terabytes up.)
pub(crate) const SPAN: u64 = 1 << 47;
/// How far apart the windows begin, and the longest thing that surely lies in one.
pub(crate) const STEP: u64 = 2 << 30;
/// How much is given memory at a time: a tile of the card's.
pub(crate) const GRANULE: u64 = 64 << 10;
/// Granules between the beginnings of two windows.
const PER: u64 = STEP / GRANULE;
/// Default size of a heap whose granules are dealt out one by one (`4 MiB`).
/// Overridable via `LARP_SPACE_HEAP_MB=1` (isolated A/B experiment: `1 MiB` cuts internal slack 4× at 4× heap count;
/// all compaction, spare, and first-heap thresholds scale automatically with `dealt_heap_bytes()`).
const HEAP: u64 = 4 << 20;
const HEAP_SMALL: u64 = 1 << 20;

fn dealt_heap_bytes() -> u64 {
    static BYTES: OnceLock<u64> = OnceLock::new();
    *BYTES.get_or_init(|| match std::env::var("LARP_SPACE_HEAP_MB").ok().as_deref().map(str::trim) {
        Some("1") => HEAP_SMALL,
        _ => HEAP,
    })
}

#[inline]
fn tiles_per_heap_for(heap_bytes: u64) -> u32 {
    (heap_bytes / GRANULE) as u32
}

#[inline]
fn tiles_per_heap() -> u32 {
    tiles_per_heap_for(dealt_heap_bytes())
}

/// Opt-in experiment (`LARP_SPACE_DEALT_NORMAL=1`): demotes dealt `space` buffer heaps from WDDM `HIGH` to `NORMAL`.
/// Default is `false` (`HIGH`) — live playtest `session-1798451489207` proved demoting `space` dealt heaps to `NORMAL`
/// caused `-2.9 FPS` at `5.85–6.03 GiB` and permanent `4.5 FPS` (`385 ms` even / `52 ms` odd, `1,696 ms/s` driver threads)
/// WDDM eviction lock-in at `6,075 MiB`, whereas `HIGH` (`session-1798438875402`) stayed immune up to `6,922 MiB` with
/// `MAX+HIGH` around `3.8–4.0 GiB << 5.15 GiB` budget.
fn parse_opt_in_flag(val: Option<&str>) -> bool {
    val.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
}

fn dealt_normal_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| parse_opt_in_flag(std::env::var("LARP_SPACE_DEALT_NORMAL").ok().as_deref()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HeapResidency {
    /// Every-draw structural buffers (`views.tables`, `kept` material constants, lazy `Copies`) and frame-data arena.
    Maximum,
    /// Active dealt `space` GPU buffer heaps (vertex/index/instance/constant/indirect buffers).
    High,
    /// Opt-in `NORMAL` fallback (only when `LARP_SPACE_DEALT_NORMAL=1`).
    Normal,
}

/// Frames such a heap stays with nothing in it (60 frames = 2.0 s under short VRAM pressure so `space` stops rapid
/// destroy/recreate churn while still reclaiming idle heaps promptly).
const KEPT: u64 = 300;
const KEPT_SHORT: u64 = 60;
/// With fewer free granules than this, heaps are made ahead of need ...
/// Wave D2.7.4: aligned per VRAM tier with `SPARE`/`SpillGuard` (`16 MiB` steady short = `SPARE_SHORT`,
/// `8 MiB` over physical = `SpillGuard` normal spare, `4 MiB` severe = `SpillGuard` severe spare) so
/// `heaps_go()` / `SpillGuard::trim_empties()` never oscillate against `pc-memory` refills while curbing `at_once` stalls.
const LOW: usize = (32 << 20) / GRANULE as usize;
const LOW_SHORT: usize = (16 << 20) / GRANULE as usize;
const LOW_OVER_PHYS: usize = (8 << 20) / GRANULE as usize;
const LOW_SEVERE: usize = (4 << 20) / GRANULE as usize;
/// ... and so many heaps with nothing in them stay for good (48 MiB healthy / 16 MiB short, scaled by heap size).
const SPARE: usize = 12;
const SPARE_SHORT: usize = 4;
/// Granules per default 4 MiB dealt heap.
const TILES_PER_HEAP: u32 = (HEAP / GRANULE) as u32;
/// Minimum idle frames without CPU writes before a static granule is eligible for live compaction.
const COMPACT_AGE: u64 = 60;
const COMPACT_AGE_SHORT: u64 = 20;
/// Maximum tiles relocated in a single background compaction pass (2 MiB normal / 1 MiB gentle when over budget).
const COMPACT_BATCH: usize = 32;
const COMPACT_BATCH_OVER: usize = 16;
/// Slack-gated compaction thresholds (Wave D2.5.2): do not burn COPY bandwidth & WDDM heap create/destroy churn
/// when dealt heaps are already `>= 94%` dense — engage only when an already-closing heap is draining OR genuine
/// fragmentation accumulates (`>= 24 MiB` of `<50%` heaps or `>= 96 MiB` dead dealt slack).
const COMPACT_MIN_UNDER_HALF: usize = 6;
const COMPACT_MIN_SLACK_TILES: usize = (96 << 20) / GRANULE as usize;
const COMPACT_CADENCE_PRESSURE: u64 = 6;
const COMPACT_CADENCE_NORMAL: u64 = 15;
/// Burst-adaptive compaction thresholds (Wave D2.6.4 / D2.7.0 / D2.9.2): strictly gated on `over_budget_bytes() > 0`
/// (NEVER `card::short()` under budget!) so severe surges (`>= 80 MiB` of `<50%` heaps or `>= 128 MiB` dead slack)
/// drain fast (`3`-frame cadence, `48`-tile = `3 MiB` batch) without provoking WDDM driver spikes when `VRAM <= 5,152 MiB`.
const COMPACT_BURST_UNDER_HALF: usize = 20;
const COMPACT_BURST_SLACK_TILES: usize = (128 << 20) / GRANULE as usize;
const COMPACT_BURST_CADENCE: u64 = 3;
const COMPACT_BURST_BATCH: usize = 48;
/// Cooldown in frames for a sparse heap that contains permanently pinned granules.
const COMPACT_REST: u64 = 600;

#[inline]
fn spare_heaps_for(heap_bytes: u64, short: bool) -> usize {
    let bytes = if short { (SPARE_SHORT as u64) * HEAP } else { (SPARE as u64) * HEAP };
    (bytes / heap_bytes).max(1) as usize
}

#[inline]
fn compact_min_under_half_for(heap_bytes: u64) -> usize {
    (((COMPACT_MIN_UNDER_HALF as u64) * HEAP) / heap_bytes).max(1) as usize
}

#[inline]
fn compact_burst_under_half_for(heap_bytes: u64) -> usize {
    (((COMPACT_BURST_UNDER_HALF as u64) * HEAP) / heap_bytes).max(1) as usize
}

#[inline]
fn compact_min_free_for(tph: u32, over: bool, short: bool) -> usize {
    if over || short { (tph / 16).max(2) as usize } else { (tph / 4).max(4) as usize }
}

#[inline]
fn check_min_free_for(tph: u32, over: bool, short: bool) -> usize {
    if over {
        (tph / 8).max(2) as usize
    } else if short {
        (tph / 4).max(4) as usize
    } else {
        (tph / 2).max(8) as usize
    }
}

fn should_trigger_compaction_for(heap_bytes: u64, has_closing: bool, under_half: usize, dead_slack_tiles: usize) -> bool {
    has_closing || under_half >= compact_min_under_half_for(heap_bytes) || dead_slack_tiles >= COMPACT_MIN_SLACK_TILES
}

fn should_trigger_compaction(has_closing: bool, under_half: usize, dead_slack_tiles: usize) -> bool {
    should_trigger_compaction_for(HEAP, has_closing, under_half, dead_slack_tiles)
}

fn is_burst_fragmentation_for(heap_bytes: u64, under_half: usize, dead_slack_tiles: usize) -> bool {
    under_half >= compact_burst_under_half_for(heap_bytes) || dead_slack_tiles >= COMPACT_BURST_SLACK_TILES
}

fn is_burst_fragmentation(under_half: usize, dead_slack_tiles: usize) -> bool {
    is_burst_fragmentation_for(HEAP, under_half, dead_slack_tiles)
}

#[inline]
fn low_tiles_for(short: bool, phys_over_bytes: u64) -> usize {
    if phys_over_bytes >= (256 << 20) {
        LOW_SEVERE
    } else if phys_over_bytes > 0 {
        LOW_OVER_PHYS
    } else if short {
        LOW_SHORT
    } else {
        LOW
    }
}

fn low_tiles() -> usize {
    low_tiles_for(card::short(), card::physical_overflow_bytes())
}

fn compact_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_SPACE_COMPACT")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// Enables AVX2 non-temporal streaming writes (`_mm256_stream_si256` + `_mm_sfence`) for large `Space::write()` copies
/// into ReBAR write-combined VRAM (`LARP_WC_NT_COPY=0` disables).
fn wc_nt_copy_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_WC_NT_COPY")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// Minimum chunk size in bytes to use non-temporal AVX2 streaming stores into write-combined VRAM.
const NT_COPY_THRESHOLD: usize = 4096;

#[cfg(target_arch = "x86_64")]
#[inline]
fn has_avx2() -> bool {
    static AVX2: OnceLock<bool> = OnceLock::new();
    *AVX2.get_or_init(|| std::arch::is_x86_feature_detected!("avx2"))
}

/// Copies `len` bytes from `src` to write-combined `dst` using 32-byte aligned AVX2 non-temporal stores (`VMOVNTDQ`).
/// Caller must issue `_mm_sfence()` after completing a batch of streaming stores so weakly-ordered writes are visible.
///
/// # Safety
/// `src` is readable for `len` bytes, `dst` is writable for `len` bytes, and `[src, src + len)` does not overlap `[dst, dst + len)`.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn nt_copy_avx2(mut dst: *mut u8, mut src: *const u8, mut len: usize) {
    use std::arch::x86_64::{__m256i, _mm256_loadu_si256, _mm256_stream_si256};
    let head = (32 - (dst as usize & 31)) & 31;
    let head = head.min(len);
    if head != 0 {
        // SAFETY: caller guarantees valid non-overlapping ranges.
        unsafe { std::ptr::copy_nonoverlapping(src, dst, head) };
        src = unsafe { src.add(head) };
        dst = unsafe { dst.add(head) };
        len -= head;
    }
    while len >= 128 {
        // SAFETY: `dst` is 32-byte aligned and `len >= 128`.
        unsafe {
            let v0 = _mm256_loadu_si256(src as *const __m256i);
            let v1 = _mm256_loadu_si256(src.add(32) as *const __m256i);
            let v2 = _mm256_loadu_si256(src.add(64) as *const __m256i);
            let v3 = _mm256_loadu_si256(src.add(96) as *const __m256i);
            _mm256_stream_si256(dst as *mut __m256i, v0);
            _mm256_stream_si256(dst.add(32) as *mut __m256i, v1);
            _mm256_stream_si256(dst.add(64) as *mut __m256i, v2);
            _mm256_stream_si256(dst.add(96) as *mut __m256i, v3);
            src = src.add(128);
            dst = dst.add(128);
        }
        len -= 128;
    }
    while len >= 32 {
        // SAFETY: `dst` is 32-byte aligned and `len >= 32`.
        unsafe {
            let v = _mm256_loadu_si256(src as *const __m256i);
            _mm256_stream_si256(dst as *mut __m256i, v);
            src = src.add(32);
            dst = dst.add(32);
        }
        len -= 32;
    }
    if len != 0 {
        // SAFETY: remaining tail `< 32` bytes inside caller's valid non-overlapping ranges.
        unsafe { std::ptr::copy_nonoverlapping(src, dst, len) };
    }
}
/// The first buffers use about 892 MiB here, over 400 MiB in one frame. Count heaps already taken towards that, too.
const FIRST_HEAPS: u64 = (832 << 20) / HEAP;
/// Bounded initial pre-warm for 6 GB (`card::short()`) GPUs: 256 MiB asynchronously at boot eliminates the 47 boot `at_once` stalls
/// while preserving `>= 1,024 MiB` headroom below physical VRAM.
const FIRST_HEAPS_SHORT_BYTES: u64 = 256 << 20;
const FIRST_HEAPS_SHORT_RESERVE: u64 = 1024 << 20;

/// Kill-switch for Wave D2.9 `P1` bounded 6 GB boot heap pre-warm (`LARP_PC_BOOT_PREWARM=0` reverts to skipping `first_heaps` on `card::short()`).
pub(crate) fn boot_prewarm_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_PC_BOOT_PREWARM")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

fn first_heaps_target_for(h_bytes: u64, short: bool, boot_prewarm: bool) -> u64 {
    if !short {
        (832 << 20) / h_bytes
    } else if boot_prewarm {
        FIRST_HEAPS_SHORT_BYTES / h_bytes
    } else {
        0
    }
}

fn first_heaps_budget_ok(short: bool, local_used: u64, dxgi_room: u64, physical: u64) -> bool {
    if !short {
        dxgi_room.saturating_sub(local_used) >= 6 << 30
    } else {
        let ceiling = if physical > 0 { physical } else { dxgi_room };
        ceiling > FIRST_HEAPS_SHORT_RESERVE && local_used <= ceiling.saturating_sub(FIRST_HEAPS_SHORT_RESERVE)
    }
}

fn first_heaps(made: u64, frame: u64, world: bool, short: bool) -> bool {
    let target = first_heaps_target_for(HEAP, short, boot_prewarm_on());
    made < target && frame < 150 && !world
}
/// The most blocks of the title's memory that the card is shown.
const SHOWS: usize = 4096;
/// How much is taken at the most until two kinds of memory lie in a row.
const TRIED: u64 = 3 << 30;
/// Frames after which no list reads what was let go any more.
const FRAMES: u64 = 6;
/// In [`Part::shown_at`]: nobody needs the title's own memory there (any more).
const LOOSE: u16 = 1 << 15;
/// Likewise: nobody but those who had an address alone ([`Wants::Always`]). A buffer of the card's may take the place of either.
const NAMED: u16 = 1 << 14;
/// What is left of it is the block's number and one.
const BLOCK: u16 = NAMED - 1;
/// Addresses below this have the short form.
pub(crate) const SHORT: u64 = 0x7fff_0000;
/// `MEM_TOP_DOWN`: from the highest free addresses on (low ones are what the title gets for its own 32-bit requests).
const MEM_TOP_DOWN: u32 = 0x10_0000;
/// How much of them we ask for, the first that is to be had (VirtualAlloc2 MEM_RESERVE | PAGE_NOACCESS: 0 B RAM/VRAM).
/// Max contiguous span in `[128 MiB, SHORT=2047.9375 MiB)` is `1,919.9375 MiB`; Wave D2.7.3 tries `1,904` & `1,856 MiB`
/// first (+112 MiB / +1,792 low-VA granules over `1,792 MiB`) to eliminate constant-copy fallbacks during 7 GiB surges.
const SECOND: [u64; 11] = [
    1904 << 20,
    1856 << 20,
    1792 << 20,
    1664 << 20,
    1536 << 20,
    1280 << 20,
    1 << 30,
    768 << 20,
    512 << 20,
    256 << 20,
    128 << 20,
];
/// At most 64 MiB (and one eighth of the reservation) for late kept copies.
const KEPT_ASIDE: u32 = (64 << 20) / GRANULE as u32;

/// Coalesces freed low-VA stretches and reserves `KEPT_ASIDE` for `kept.rs` (`LARP_SHORT_RANGES=0` disables).
fn short_ranges_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_SHORT_RANGES")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// Memory of the card that the processor writes in place.
const UPLOAD: D3D12_HEAP_PROPERTIES = D3D12_HEAP_PROPERTIES {
    Type: D3D12_HEAP_TYPE_GPU_UPLOAD,
    CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
    MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
    CreationNodeMask: 0,
    VisibleNodeMask: 0,
};

struct Heap {
    heap: ID3D12Heap,
    /// Kept: its mapping is where the processor writes.
    _whole: ID3D12Resource,
    cpu: usize,
    bytes: u64,
    /// True when resident in local VRAM (GPU_UPLOAD or NVAPI CVV); false for L0 system-RAM ordinary/fallback heaps.
    on_card: bool,
    /// True for sparse dealt tile heaps (`dealt_heap()`), false for permanent whole/arena/structural heaps.
    dealt: bool,
}

/// A heap by its number.
struct Tiles {
    /// (Gone when nothing was in it for a while.)
    heap: Option<Heap>,
    /// How many of its tiles are dealt out (including tiles pending retirement after compaction).
    used: u32,
    /// For each tile the places in the windows it was mapped to; some show another one by now. None for a heap that is somebody's as a whole:
    /// that stays for good.
    shows: Vec<Vec<Place>>,
    /// Free tile indices in this dealt heap (empty for `whole` heaps).
    free_tiles: Vec<u32>,
    /// Current live granule number stored in each tile (None if free or retiring after compaction).
    granules: Vec<Option<u64>>,
    /// Marked for draining by compaction: new allocations skip this heap so it can empty and return to Windows.
    closing: bool,
    /// Frame number until which compaction rests from retrying this heap (contains pinned GPU-written granules).
    rests_until: u64,
}

impl Tiles {
    fn whole(heap: Heap) -> Tiles {
        Tiles { heap: Some(heap), used: 0, shows: Vec::new(), free_tiles: Vec::new(), granules: Vec::new(), closing: false, rests_until: 0 }
    }
    fn dealt(heap: Heap) -> Tiles {
        let tph = tiles_per_heap_for(heap.bytes);
        let count = tph as usize;
        Tiles {
            heap: Some(heap),
            used: 0,
            shows: vec![Vec::new(); count],
            free_tiles: (0..tph).rev().collect(),
            granules: vec![None; count],
            closing: false,
            rests_until: 0,
        }
    }
    fn there(&self) -> &Heap {
        self.heap.as_ref().expect("a heap something lies in is there")
    }
    fn is_dealt(&self) -> bool {
        self.heap.is_some() && !self.shows.is_empty()
    }
}

/// A granule of a window: its step, how many granules the window begins earlier, and the number in it.
type Place = (u32, u8, u32);

/// A reserved low-address (`< SHORT`) range whose backing heap can be allocated lazily (`Views` `Copies`).
pub(super) struct Near {
    short: u64,
    count: u32,
}

/// The block the engine writes its frames' data into, in one piece for the processor: the arena, and the frame heaps behind it.
struct Arena {
    /// Where the processor sees it.
    cpu: u64,
    /// Its title address, and its length.
    address: u64,
    len: u64,
    /// Bytes of the arena backed by local VRAM (`on_card`) rather than L0 ordinary memory.
    on_card: u64,
    /// How much from its beginning on holds constants, and the address of that below [`SHORT`] (0: none).
    named: u64,
    short: u64,
    /// The rest, which the processor reads too.
    cached: Option<Cached>,
}

/// Second addresses, below [`SHORT`].
struct Second {
    from: u64,
    granules: u32,
    /// Legacy bump allocation and exact-size recycling when `LARP_SHORT_RANGES=0`.
    used: u32,
    exact: HashMap<u32, Vec<u32>>,
    /// The first short offset for a range of title granules.
    of: HashMap<(u64, u32), u32>,
    /// The aliases showing each title granule, with their original range keys.
    at: HashMap<u64, Vec<(u32, (u64, u32))>>,
    /// Coalesced shared low-VA space; the tail is reserved for kept copies.
    shared: Option<Stretches>,
    kept: Stretches,
    kept_from: u32,
}

struct Backing {
    second: Option<Second>,
    heaps: Vec<Tiles>,
    /// Numbers of heaps that are gone.
    vacant: BTreeSet<u32>,
    /// Heaps whose last granule went, in which frame and when.
    empty: VecDeque<(u64, u32, Instant)>,
    /// Heaps nothing leads to any more once the queue has come so far.
    gone: VecDeque<(u64, Heap)>,
    /// What each place in the windows shows that was ever mapped: heap and tile.
    shown: HashMap<Place, (u32, u32)>,
    /// Where each granule's memory lies.
    places: HashMap<u64, (u32, u32)>,
    /// How many hold each granule that somebody holds.
    held: HashMap<u64, u32>,
    /// How many need the title's own memory in each granule that somebody needs it in ([`Wants`]).
    meant: HashMap<u64, Meant>,
    /// There can be several outstanding releases for the same address. Only
    /// the most recent one can start its six-frame retirement interval.
    released_at: HashMap<u64, u64>,
    /// Granules the last holder left, and in which frame.
    leaving: VecDeque<(u64, u64)>,
    /// Source tiles vacated by live compaction, held untouched for `FRAMES` frames + mapper fence completion before reuse/free.
    retiring_tiles: VecDeque<(u64, u64, u32, u32)>,
    /// Whether the background worker should run one compaction step, and whether burst speed is active.
    compact_due: bool,
    compact_burst: bool,
    /// Number of dealt `4 MiB` heaps currently being allocated off-lock across threads (prevents thundering-herd bursts).
    in_flight_heaps: usize,
}

impl Backing {
    /// Number of free tiles in active (non-closing) dealt heaps.
    fn free_avail(&self) -> usize {
        self.heaps.iter().filter(|t| t.is_dealt() && !t.closing).map(|t| t.free_tiles.len()).sum()
    }

    /// Picks a free tile from the fullest active (non-closing) dealt heap, breaking ties by lowest heap index.
    /// Packing new allocations into fuller heaps lets sparser heaps drain naturally to zero.
    fn take_fullest_tile(&mut self, exclude: Option<u32>) -> Option<(u32, u32)> {
        let mut best: Option<(u32, u32)> = None; // (used, heap_idx)
        for (i, t) in self.heaps.iter().enumerate() {
            let idx = i as u32;
            if Some(idx) == exclude || !t.is_dealt() || t.closing || t.free_tiles.is_empty() {
                continue;
            }
            if best.is_none_or(|(b_used, _)| t.used > b_used) {
                best = Some((t.used, idx));
            }
        }
        let (_, h) = best?;
        let tile = self.heaps[h as usize].free_tiles.pop()?;
        Some((h, tile))
    }
}

/// Who needs the title's own memory in a granule.
#[derive(Default)]
struct Meant {
    /// How many buffers that processor and card both use lie in it.
    buffers: u32,
    named: Option<Named>,
}

/// Bytes of a granule that were named by an address alone.
struct Named {
    who: &'static str,
    /// The first of them in the granule, and the one behind the last.
    from: u32,
    to: u32,
    /// The frame it began in.
    frame: u64,
}

/// Why somebody has the title's own memory shown in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wants {
    /// Somebody (by this name) has only an address, of which nobody said what lies there: processor and card both use it, until a buffer of the
    /// card's alone is announced over it.
    Always(&'static str),
    /// A buffer that both use lies there, until [`Space::no_longer`].
    Buffer,
    /// Nobody said what lies there. A buffer may, soon.
    Perhaps,
}

/// `LARP_PC_RENDER_SPACE=1`: the log has every address that is named without a buffer, and every buffer that lies with others.
fn says() -> bool {
    static SAYS: OnceLock<bool> = OnceLock::new();
    *SAYS.get_or_init(|| std::env::var_os("LARP_PC_RENDER_SPACE").is_some_and(|v| v == "1"))
}

/// Tiles in a row, in a window and in a heap.
#[derive(Clone, Copy)]
struct Run {
    window: u64,
    /// The window begins so many granules before its step (nearly always none).
    earlier: u32,
    to: u32,
    heap: u32,
    from: u32,
    tiles: u32,
}

/// Tiles to be mapped, those in a row as one.
#[derive(Default)]
struct Runs(Vec<Run>);

impl Runs {
    fn add(&mut self, window: u64, earlier: u32, to: u32, (heap, from): (u32, u32)) {
        match self.0.last_mut() {
            Some(r) if (r.window, r.earlier, r.heap) == (window, earlier, heap) && r.to + r.tiles == to && r.from + r.tiles == from => r.tiles += 1,
            _ => self.0.push(Run { window, earlier, to, heap, from, tiles: 1 }),
        }
    }
}

struct Window {
    resource: ID3D12Resource,
    va: u64,
}

/// What is known of the granules from one window's beginning to the next one's. Made when the first of them is used.
struct Part {
    window: OnceLock<Window>,
    /// The same that begin one and two granules earlier, for views of 12-byte texels.
    earlier: [OnceLock<Window>; 2],
    /// In which of those each granule is shown: its own step's (bits 0 and 1), the step's before (bits 2 and 3). It stays so when its memory
    /// goes: the next one's is shown there too.
    in_earlier: Box<[AtomicU8]>,
    /// The processor's address of the memory behind each granule (0: none yet, or not yet mapped in the granule's own window).
    granules: Box<[AtomicUsize]>,
    /// Whether the window before the granule's own has it too (in its second half: something that crosses the seam lies there).
    also_before: Box<[AtomicBool]>,
    /// For each granule the block of the title's own memory that stands for it (its number and one, and [`LOOSE`] or [`NAMED`]; 0: none).
    shown_at: Box<[AtomicU16]>,
    /// How often each granule was written, or got other memory.
    written: Box<[AtomicU32]>,
    /// The second address of each granule for itself, as [`Second::of`] has it (its number and one; 0: none).
    second: Box<[AtomicU32]>,
    /// Sticky bit: a GPU command (UAV, CopyBufferRegion dest, query/postbuild, pooled RT buffer) may write this granule.
    /// Compaction never relocates GPU-written granules.
    gpu_written: Box<[AtomicBool]>,
    /// Frame number (mod 2^32) of the most recent CPU write/backing of this granule.
    last_write: Box<[AtomicU32]>,
}

/// A buffer over a block of the title's own memory.
struct Shown {
    resource: ID3D12Resource,
    va: u64,
    from: u64,
    to: u64,
    /// The same without its first granule, and without the first two, for views of 12-byte texels.
    later: [OnceLock<ID3D12Resource>; 2],
    heap: ID3D12Heap,
    flags: D3D12_RESOURCE_FLAGS,
}

/// See the module.
pub(crate) struct Space {
    device: ID3D12Device,
    /// One for every [`STEP`] of the span.
    parts: Box<[OnceLock<Box<Part>>]>,
    shown: Box<[OnceLock<Shown>]>,
    backing: Mutex<Backing>,
    /// Shared by CPU `read`/`write`, exclusive only during compaction copy+remap pointer swap (strict lock order: `relocate_lock` -> `backing`).
    relocate_lock: RwLock<()>,
    /// Highest `Mapper` fence value of an in-flight compaction GPU copy; CPU reads/writes wait only if not yet completed.
    relocating_until: AtomicU64,
    mapper: Arc<Mapper>,
    /// Somebody is in [`Space::work`], and is to look at the books.
    worker: AtomicBool,
    called: Condvar,
    /// Signaled whenever an off-lock `CreateHeap` batch completes (or fails) so waiting threads don't burst-allocate.
    heap_ready: Condvar,
    /// Where the stretch of second addresses begins and ends (0: there is none).
    second_from: u64,
    second_end: u64,
    opt: bool,
    frame: AtomicU64,
    arena: OnceLock<Arena>,
    pub(crate) counts: Counts,
}

/// Since the start.
#[derive(Default)]
pub(crate) struct Counts {
    pub(crate) backed: AtomicU64,
    pub(crate) given_back: AtomicU64,
    /// Stale releases that would have recycled a currently unheld, still backed tile early.
    protected_releases: AtomicU64,
    /// Bytes in heaps now, L0 off-card heap bytes now, live card-resident dealt heap bytes, and peak total heap bytes.
    pub(crate) heaps: AtomicU64,
    pub(crate) heaps_off_card: AtomicU64,
    pub(crate) dealt_heaps: AtomicU64,
    pub(crate) heaps_most: AtomicU64,
    pub(crate) heaps_gone: AtomicU64,
    /// Heaps made ahead, recycled from fence-retired `gone`, and by whoever needed one at once.
    pub(crate) ahead: AtomicU64,
    pub(crate) recycled_heaps: AtomicU64,
    pub(crate) at_once: AtomicU64,
    pub(crate) mappings: AtomicU64,
    pub(crate) mapping_us: AtomicU64,
    /// Granules a second window has too.
    pub(crate) over_seams: AtomicU64,
    pub(crate) writes: AtomicU64,
    pub(crate) written: AtomicU64,
    /// Bytes written through the AVX2 non-temporal write-combined streaming path.
    pub(crate) nt_written: AtomicU64,
    /// Addresses that lie past the span (nothing was done for them).
    pub(crate) outside: AtomicU64,
    /// Blocks of the title's own memory shown to the card, their bytes, and requests that did not work.
    pub(crate) shows: AtomicU64,
    pub(crate) shown: AtomicU64,
    pub(crate) not_shown: AtomicU64,
    /// Granules shown in place that got memory of the card instead.
    pub(crate) instead: AtomicU64,
    /// Buffers of the card's alone that lie in the title's own memory, because something needs that in the same 64 KiB.
    pub(crate) with_others: AtomicU64,
    /// Blocks that came from somewhere else than the title's heaps.
    pub(crate) by_address: AtomicU64,
    /// Granules with a second address now, and constants that got none.
    pub(crate) second: AtomicU64,
    pub(crate) no_second: AtomicU64,
    /// Granules seen from a window that begins earlier.
    pub(crate) earlier: AtomicU64,
    /// Tiles relocated and sparse heaps emptied by live compaction.
    pub(crate) compacted_tiles: AtomicU64,
    pub(crate) compacted_heaps: AtomicU64,
}

// SAFETY: D3D12 objects are free-threaded; the rest is atomics and a mutex.
unsafe impl Send for Space {}
// SAFETY: as above.
unsafe impl Sync for Space {}

pub(super) fn buffer_desc(bytes: u64, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
    }
}

/// Takes a stretch of low addresses out of the process: nobody else is given them as long as it lives.
#[cfg(not(test))]
fn second() -> Option<Second> {
    low_addresses()
}

/// The same for tests, of which many have a space at the same time, more than there are low addresses for: it waits until one of them is through.
#[cfg(test)]
fn second() -> Option<Second> {
    let until = Instant::now() + std::time::Duration::from_secs(300);
    loop {
        let found = low_addresses();
        if found.is_some() || Instant::now() > until {
            return found;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn low_addresses() -> Option<Second> {
    for bytes in SECOND {
        let mut within =
            MEM_ADDRESS_REQUIREMENTS { LowestStartingAddress: (128 << 20) as *mut _, HighestEndingAddress: (SHORT - 1) as *mut _, Alignment: 0 };
        let mut parameter = MEM_EXTENDED_PARAMETER::default();
        parameter.Anonymous1._bitfield = MemExtendedParameterAddressRequirements.0 as u64;
        parameter.Anonymous2.Pointer = (&raw mut within).cast();
        // SAFETY: a plain reservation; the parameters live for the call.
        let at = unsafe { VirtualAlloc2(None, None, bytes as usize, MEM_RESERVE | VIRTUAL_ALLOCATION_TYPE(MEM_TOP_DOWN), PAGE_NOACCESS.0, Some(&mut [parameter])) } as u64;
        if at != 0 {
            // (Reservations begin on granules.)
            let granules = (bytes / GRANULE) as u32;
            return Some(Second::new(at, granules, short_ranges_on()));
        }
    }
    None
}

impl Drop for Space {
    fn drop(&mut self) {
        self.mapper.settle();
    }
}

impl Drop for Second {
    fn drop(&mut self) {
        if self.from != 0 {
            // SAFETY: our own reservation, with nothing committed in it.
            let _ = unsafe { VirtualFree(self.from as *mut _, 0, MEM_RELEASE) };
        }
    }
}

impl Second {
    fn new(from: u64, granules: u32, reuse: bool) -> Self {
        let aside = if reuse { KEPT_ASIDE.min(granules / 8) } else { 0 };
        let kept_from = granules - aside;
        Self {
            from,
            granules,
            used: 0,
            exact: HashMap::new(),
            of: HashMap::new(),
            at: HashMap::new(),
            shared: reuse.then(|| Stretches::of(u64::from(kept_from))),
            kept: Stretches::of(u64::from(aside)),
            kept_from,
        }
    }

    fn take(&mut self, count: u32, alias: bool) -> Option<u32> {
        if count == 0 {
            return None;
        }
        if let Some(shared) = &mut self.shared {
            return shared.take(u64::from(count)).map(|at| at as u32);
        }
        if alias && let Some(at) = self.exact.get_mut(&count).and_then(Vec::pop) {
            return Some(at);
        }
        let at = self.used;
        self.used = at.checked_add(count).filter(|&end| end <= self.granules)?;
        Some(at)
    }

    fn permanent(&mut self, count: u64, kept: bool) -> Option<u32> {
        let count: u32 = count.try_into().ok()?;
        if count != 0
            && kept
            && self.shared.is_some()
            && let Some(at) = self.kept.take(u64::from(count))
        {
            return Some(self.kept_from + at as u32);
        }
        self.take(count, false)
    }

    fn give(&mut self, at: u32, count: u32) {
        if let Some(shared) = &mut self.shared {
            if at >= self.kept_from {
                self.kept.give(u64::from(at - self.kept_from), u64::from(count));
            } else {
                shared.give(u64::from(at), u64::from(count));
            }
        } else {
            self.exact.entry(count).or_default().push(at);
        }
    }

    fn name(&mut self, first: u64, count: u32) -> Option<u32> {
        let n = self.take(count, true)?;
        let row = (first, count);
        self.of.insert(row, n);
        for k in 0..count {
            self.at.entry(first + u64::from(k)).or_default().push((n + k, row));
        }
        Some(n)
    }

    /// Remove every alias whose source includes the retired granule.
    fn forget(&mut self, granule: u64) -> u64 {
        let mut gone = 0;
        while let Some(&(_, row)) = self.at.get(&granule).and_then(|all| all.last()) {
            let from = self.of.remove(&row).expect("registered short alias");
            let (first, count) = row;
            self.give(from, count);
            for g in first..first + u64::from(count) {
                if let Some(all) = self.at.get_mut(&g) {
                    all.retain(|&(_, other)| other != row);
                    if all.is_empty() {
                        self.at.remove(&g);
                    }
                }
            }
            gone += u64::from(count);
        }
        gone
    }
}

impl Space {
    pub(crate) fn new(device: &ID3D12Device) -> Result<Space, String> {
        if !cvv::has(device) {
            return Err("the processor cannot write this card's memory in place (resizable BAR is off)".into());
        }
        let second = second();
        Ok(Space {
            second_from: second.as_ref().map_or(0, |s| s.from),
            second_end: second.as_ref().map_or(0, |s| s.from + u64::from(s.granules) * GRANULE),
            opt: super::dlss_inputs::says("LARP_PC_SPACE_OPT"),
            device: device.clone(),
            parts: (0..SPAN / STEP).map(|_| OnceLock::new()).collect(),
            shown: (0..SHOWS).map(|_| OnceLock::new()).collect(),
            backing: Mutex::new(Backing {
                second,
                heaps: Vec::new(),
                vacant: BTreeSet::new(),
                empty: VecDeque::new(),
                gone: VecDeque::new(),
                shown: HashMap::new(),
                places: HashMap::new(),
                held: HashMap::new(),
                meant: HashMap::new(),
                released_at: HashMap::new(),
                leaving: VecDeque::new(),
                retiring_tiles: VecDeque::new(),
                compact_due: false,
                compact_burst: false,
                in_flight_heaps: 0,
            }),
            relocate_lock: RwLock::new(()),
            relocating_until: AtomicU64::new(0),
            mapper: Mapper::new(device)?,
            worker: AtomicBool::new(false),
            called: Condvar::new(),
            heap_ready: Condvar::new(),
            frame: AtomicU64::new(0),
            arena: OnceLock::new(),
            counts: Counts::default(),
        })
    }

    /// Who puts the memory there: queues that run lists wait for it ([`Mapper::wanted`]).
    pub(crate) fn mapper(&self) -> &Arc<Mapper> {
        &self.mapper
    }

    #[inline]
    fn part(&self, step: u64) -> Option<&Part> {
        self.parts.get(step as usize)?.get().map(|p| &**p)
    }

    /// The same, made if nothing of it was used yet. (`step` lies in the span.)
    fn part_of(&self, step: u64) -> &Part {
        self.parts[step as usize].get_or_init(|| {
            Box::new(Part {
                window: OnceLock::new(),
                earlier: Default::default(),
                in_earlier: (0..PER).map(|_| AtomicU8::new(0)).collect(),
                granules: (0..PER).map(|_| AtomicUsize::new(0)).collect(),
                also_before: (0..PER).map(|_| AtomicBool::new(false)).collect(),
                shown_at: (0..PER).map(|_| AtomicU16::new(0)).collect(),
                written: (0..PER).map(|_| AtomicU32::new(0)).collect(),
                second: (0..PER).map(|_| AtomicU32::new(0)).collect(),
                gpu_written: (0..PER).map(|_| AtomicBool::new(false)).collect(),
                last_write: (0..PER).map(|_| AtomicU32::new(0)).collect(),
            })
        })
    }

    /// Marks granules in `[address, address + len)` as GPU-writable so live compaction will never relocate them.
    #[inline]
    pub(crate) fn mark_gpu_written(&self, address: u64, len: u64) {
        if len == 0 || !Self::holds(address, len) {
            return;
        }
        for (g, _) in Self::touched(address, len) {
            self.part_of(g / PER).gpu_written[(g % PER) as usize].store(true, Release);
        }
    }

    #[inline]
    fn is_gpu_written(&self, g: u64) -> bool {
        self.part(g / PER).is_some_and(|p| p.gpu_written[(g % PER) as usize].load(Acquire))
    }

    #[inline]
    fn note_write_frame(&self, g: u64) {
        let now = self.frame.load(Relaxed) as u32;
        self.part_of(g / PER).last_write[(g % PER) as usize].store(now, Release);
    }

    #[inline]
    fn write_age(&self, g: u64, now: u64) -> u64 {
        let last = self.part(g / PER).map_or(0, |p| p.last_write[(g % PER) as usize].load(Acquire));
        u64::from((now as u32).wrapping_sub(last))
    }

    /// Where the processor finds a granule's memory (0: it has none).
    #[inline]
    fn granule(&self, g: u64) -> usize {
        self.part(g / PER).map_or(0, |p| p.granules[(g % PER) as usize].load(Acquire))
    }

    fn set_granule(&self, g: u64, cpu: usize) {
        let p = self.part_of(g / PER);
        p.granules[(g % PER) as usize].store(cpu, Release);
        p.written[(g % PER) as usize].fetch_add(1, Release);
        if cpu != 0 {
            p.last_write[(g % PER) as usize].store(self.frame.load(Relaxed) as u32, Release);
        }
    }

    /// A number that changes when somebody has written one of the 64 KiB these bytes lie in ([`Self::write`]). `None`: nobody would see it (the
    /// title's own memory shown in place, the block of the frames' data), or there is no memory.
    pub(crate) fn stamp(&self, address: u64, len: u64) -> Option<u64> {
        if len == 0 || !Self::holds(address, len) || self.shown(address).is_some() || self.in_arena(address) {
            return None;
        }
        let mut all = 0;
        for g in address / GRANULE..=(address + len - 1) / GRANULE {
            let (p, i) = (self.part(g / PER)?, (g % PER) as usize);
            if p.granules[i].load(Acquire) == 0 {
                return None;
            }
            all += u64::from(p.written[i].load(Acquire));
        }
        Some(all)
    }

    fn also_before(&self, g: u64) -> bool {
        self.part(g / PER).is_some_and(|p| p.also_before[(g % PER) as usize].load(Acquire))
    }

    fn set_also_before(&self, g: u64, it: bool) {
        self.part_of(g / PER).also_before[(g % PER) as usize].store(it, Release);
    }

    /// The block of the title's own memory that stands for an address.
    #[inline]
    fn shown(&self, address: u64) -> Option<&Shown> {
        match self.shown_at(address / GRANULE) & BLOCK {
            0 => None,
            n => self.shown[usize::from(n) - 1].get(),
        }
    }

    /// See [`Part::shown_at`].
    #[inline]
    fn shown_at(&self, g: u64) -> u16 {
        self.part(g / PER).map_or(0, |p| p.shown_at[(g % PER) as usize].load(Acquire))
    }

    /// The title's own memory is shown at an address, and no buffer that both use lies there: a buffer of the card's may, soon, and then it is other
    /// memory at another address of the card's.
    #[inline]
    pub(crate) fn may_go(&self, address: u64) -> bool {
        address < SPAN && self.shown_at(address / GRANULE) & (LOOSE | NAMED) != 0
    }

    /// The window an address lies in, if there is one yet.
    #[inline]
    fn window_at(&self, address: u64) -> Option<&Window> {
        self.part(address / STEP)?.window.get()
    }

    /// The buffer an address lies in and the place in it (below [`STEP`]). `None` where nothing was ever put.
    #[inline]
    pub(crate) fn place(&self, address: u64) -> Option<(&ID3D12Resource, u64)> {
        if let Some(s) = self.shown(address) {
            return Some((&s.resource, address - s.from));
        }
        Some((&self.window_at(address)?.resource, address % STEP))
    }

    /// Resolve the resource, offset, extent and ordinary VA for a descriptor
    /// from one lookup. Twelve-byte texels may still select a different window.
    #[inline]
    pub(super) fn buffer_place(&self, address: u64) -> Option<(&ID3D12Resource, u64, u64, u64)> {
        if let Some(s) = self.shown(address) {
            let at = address - s.from;
            return Some((&s.resource, at, s.to - address, s.va + at));
        }
        let w = self.window_at(address)?;
        let at = address % STEP;
        Some((&w.resource, at, 2 * STEP - at, w.va + at))
    }

    /// How many bytes from an address on lie in the buffer [`Self::place`] says.
    pub(crate) fn room(&self, address: u64) -> u64 {
        self.shown(address).map_or(2 * STEP - address % STEP, |s| s.to - address)
    }

    /// How many of `len` bytes from an address on have the same kind of memory, and lie in that buffer.
    pub(crate) fn run(&self, address: u64, len: u64) -> u64 {
        let of = |g| self.shown_at(g) & BLOCK;
        let (first, last) = (address / GRANULE, (address + len.max(1) - 1) / GRANULE);
        let end = (first + 1..=last).find(|&g| of(g) != of(first)).map_or(address + len, |g| g * GRANULE);
        (end - address).min(self.room(address))
    }

    /// The card's address of a title address (0 where nothing was ever put).
    #[inline]
    pub(crate) fn va(&self, address: u64) -> u64 {
        if let Some(s) = self.shown(address) {
            return s.va + (address - s.from);
        }
        self.window_at(address).map_or(0, |w| w.va + address % STEP)
    }

    /// What lies at one of the card's addresses, for the report of a card that stopped.
    pub(crate) fn what_is(&self, va: u64) -> Option<String> {
        if let Some(s) = self.shown.iter().filter_map(OnceLock::get).find(|s| va.wrapping_sub(s.va) < s.to - s.from) {
            return Some(format!("the title's own memory at {:#x}, shown in place ({:#x} to {:#x})", s.from + (va - s.va), s.from, s.to));
        }
        for (step, p) in self.parts.iter().enumerate().filter_map(|(step, p)| Some((step as u64, p.get()?))) {
            for (earlier, w) in [&p.window, &p.earlier[0], &p.earlier[1]].into_iter().enumerate().filter_map(|(i, w)| Some((i as u64, w.get()?))) {
                if va.wrapping_sub(w.va) >= 2 * STEP {
                    continue;
                }
                let address = (step * STEP + (va - w.va)).wrapping_sub(earlier * GRANULE);
                let g = address / GRANULE;
                // (Nobody waits for a lock when everything has stopped.)
                let books = self.backing.try_lock().ok();
                let held = books.as_ref().map_or("?".into(), |b| b.held.get(&g).copied().unwrap_or(0).to_string());
                let shows = books.as_ref().is_some_and(|b| b.shown.contains_key(&(step as u32, earlier as u8, ((va - w.va) / GRANULE) as u32)));
                return Some(format!(
                    "the title's {address:#x} in the window of {:#x} that begins {earlier} granules early: {}, held by {held}, {} there{}",
                    step * STEP,
                    if self.granule(g) == 0 { "no memory of its own" } else { "memory behind it" },
                    if shows { "a tile is shown" } else { "nothing is shown" },
                    if self.in_arena(address) { ", the frames' data" } else { "" },
                ));
            }
        }
        None
    }

    /// The same for an address nothing was put at yet: a view may name it (what has no memory reads as nothing).
    pub(crate) fn place_of_any(&self, address: u64) -> Option<(&ID3D12Resource, u64)> {
        if address >= SPAN {
            return None;
        }
        if self.opt && let Some(place) = self.place(address) {
            return Some(place);
        }
        if self.opt || self.shown(address).is_none() && self.window_at(address).is_none() {
            let _one = self.lock();
            self.window(address / STEP).ok()?;
        }
        self.place(address)
    }

    /// The title address of one the processor used: the engine writes its arena where the card's memory is mapped, and hands such a
    /// pointer on as the address in places.
    #[inline]
    pub(crate) fn title_address(&self, a: u64) -> u64 {
        match self.arena.get() {
            Some(b) if a.wrapping_sub(b.cpu) < b.len => b.address + (a - b.cpu),
            _ => a,
        }
    }

    /// The engine is done with a stretch of memory the processor reads too: the card is to see it ([`Cached::written_back`]). `false`: it is
    /// memory of another kind, where the card sees everything as soon as it is written.
    ///
    /// # Safety
    /// See there.
    pub(crate) unsafe fn written_back(&self, at: usize, bytes: usize) -> bool {
        // SAFETY: the caller's.
        self.arena.get().and_then(|b| b.cached.as_ref()).is_some_and(|c| unsafe { c.written_back(at, bytes) })
    }

    /// The same for a large stretch in which others may be at work ([`Cached::written_back_whole`]).
    ///
    /// # Safety
    /// See there.
    pub(crate) unsafe fn written_back_whole(&self, at: usize, bytes: usize) {
        if let Some(c) = self.cached() {
            // SAFETY: the caller's.
            unsafe { c.written_back_whole(at, bytes) };
        }
    }

    /// Bytes at a title address in the block of [`Self::arena`] were written in place, and are done with.
    pub(crate) fn in_place(&self, address: u64, len: u64) {
        if self.in_arena(address)
            && let Some(at) = self.pointer(address)
        {
            // SAFETY: in the block, which is one piece for the processor.
            unsafe { self.written_back(at as usize, len as usize) };
        }
    }

    /// The part of the frames' data the processor reads too.
    pub(crate) fn cached(&self) -> Option<&Cached> {
        self.arena.get()?.cached.as_ref()
    }

    /// The bytes at a title address are in the block of [`Self::arena`].
    #[inline]
    pub(crate) fn in_arena(&self, address: u64) -> bool {
        self.arena.get().is_some_and(|b| address.wrapping_sub(b.address) < b.len)
    }

    fn lock(&self) -> MutexGuard<'_, Backing> {
        self.backing.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The window of a step, made at its first use (under the backing's lock).
    fn window(&self, at: u64) -> Result<&Window, String> {
        self.window_from(at, 0)
    }

    /// The same, or the one that begins one or two granules before the step does.
    fn window_from(&self, at: u64, earlier: u32) -> Result<&Window, String> {
        if at >= SPAN / STEP {
            return Err("past the span".into());
        }
        let part = self.part_of(at);
        let cell = if earlier == 0 { &part.window } else { &part.earlier[earlier as usize - 1] };
        if let Some(w) = cell.get() {
            return Ok(w);
        }
        let desc = buffer_desc(2 * STEP, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        let mut resource: Option<ID3D12Resource> = None;
        // SAFETY: a plain creation.
        unsafe { self.device.CreateReservedResource(&desc, D3D12_RESOURCE_STATE_COMMON, None, &mut resource) }.map_err(err("a window"))?;
        let resource = resource.ok_or("no window")?;
        // SAFETY: a name for reports; the text is copied.
        let _ = unsafe { resource.SetName(&HSTRING::from(format!("window {:#x} -{earlier}", at * STEP))) };
        // SAFETY: a plain query.
        let va = unsafe { resource.GetGPUVirtualAddress() };
        Ok(cell.get_or_init(|| Window { resource, va }))
    }

    /// Where else a granule is shown: the windows that begin earlier (the step, how many granules), and its place in them.
    fn seen_earlier(&self, g: u64) -> impl Iterator<Item = (u64, u32, u32)> + use<> {
        let bits = self.part(g / PER).map_or(0, |p| p.in_earlier[(g % PER) as usize].load(Acquire));
        (0..4u32).filter(move |b| bits >> b & 1 != 0).map(move |b| {
            let (step, earlier) = (g / PER - u64::from(b / 2), b % 2 + 1);
            (step, earlier, (g - step * PER) as u32 + earlier)
        })
    }

    /// A place for a view of 12-byte texels that begins at an address: a buffer, the place in it, a multiple of 12, and how many bytes lie
    /// there from it on. The `len` bytes are shown there from now on, with whatever memory they have or get. `None`: the address is no
    /// multiple of 4, it lies outside, or in the first granules of a block of the title's own memory, which has nothing in front.
    pub(crate) fn on_twelve(&self, address: u64, len: u64) -> Option<(&ID3D12Resource, u64, u64)> {
        let (buffer, at) = self.place_of_any(address)?;
        let (off, room) = ((at % 12) as u32, self.room(address));
        if off == 0 {
            return Some((buffer, at, room));
        }
        if off % 4 != 0 {
            return None;
        }
        if let Some(s) = self.shown(address) {
            let later = off / 4;
            let from = u64::from(later) * GRANULE;
            if at < from {
                return None;
            }
            let cell = &s.later[later as usize - 1];
            if cell.get().is_none() {
                let made = self.over(&s.heap, from, s.to - s.from - from, s.flags).ok()?;
                let _ = cell.set(made);
            }
            return Some((cell.get()?, at - from, room));
        }
        let earlier = 3 - off / 4;
        let (step, more) = (address / STEP, u64::from(earlier) * GRANULE);
        // (The last granules of the window's second half have moved out of it.)
        let last = ((address + len.max(1) - 1) / GRANULE).min((step + 2) * PER - 1 - u64::from(earlier));
        let bit = |g: u64| 1u8 << (earlier - 1 + 2 * (g / PER - step) as u32);
        let fresh = |g: &u64| self.part(g / PER).is_none_or(|p| p.in_earlier[(g % PER) as usize].load(Acquire) & bit(*g) == 0);
        if (address / GRANULE..=last).any(|g| fresh(&g)) {
            let mut b = self.lock();
            let all: Vec<u64> = (address / GRANULE..=last).filter(fresh).collect();
            let mut runs = Runs::default();
            for g in &all {
                if let Some(&tile) = b.places.get(g) {
                    runs.add(step, earlier, (g - step * PER) as u32 + earlier, tile);
                }
            }
            self.window_from(step, earlier).ok()?;
            self.map(&mut b, runs.0).ok()?;
            for &g in &all {
                self.part_of(g / PER).in_earlier[(g % PER) as usize].fetch_or(bit(g), Release);
            }
            self.counts.earlier.fetch_add(all.len() as u64, Relaxed);
        }
        Some((&self.part(step)?.earlier[earlier as usize - 1].get()?.resource, at + more, room - more))
    }

    /// Whether the bytes lie in the span, all of them.
    #[inline]
    pub(crate) fn holds(address: u64, len: u64) -> bool {
        address != 0 && address < SPAN && len <= SPAN - address
    }

    /// The granules some bytes touch, each with whether the window the bytes begin in holds it in its second half.
    fn touched(address: u64, len: u64) -> impl Iterator<Item = (u64, bool)> {
        let own = address / STEP;
        (address / GRANULE..=(address + len.max(1) - 1) / GRANULE).map(move |g| (g, g * GRANULE / STEP != own))
    }

    /// The card address and short address of a view already backed in one granule.
    /// A permanent arena view can also span granules. Callers need a usable short address:
    /// shown memory and missing aliases still take the normal path (including constant copies).
    #[inline]
    pub(super) fn backed_view(&self, address: u64, len: u64) -> Option<(u64, u64)> {
        if address == 0 {
            return None;
        }
        if len > GRANULE - address % GRANULE {
            return self.known_bytes(address, len).filter(|&(_, short)| short != 0);
        }
        let p = self.part(address / STEP)?;
        let i = (address % STEP / GRANULE) as usize;
        if p.shown_at[i].load(Acquire) & BLOCK != 0 || p.granules[i].load(Acquire) == 0 {
            return None;
        }
        let short = if address + len <= SHORT {
            address
        } else if let Some(b) = self.arena.get().filter(|b| address.wrapping_sub(b.address) < b.named) {
            (b.short != 0).then(|| b.short + (address - b.address))?
        } else {
            let index = p.second[i].load(Acquire).checked_sub(1)?;
            self.second_from + u64::from(index) * GRANULE + address % GRANULE
        };
        Some((p.window.get()?.va + address % STEP, short))
    }

    /// Bound a raw GPU read by contiguous backing in the *same* resource.
    /// A reserved window can have holes even when its first address translates.
    pub(crate) fn backed_prefix(&self, address: u64, len: u64) -> u64 {
        if !Self::holds(address, 1) || len == 0 { return 0; }
        let limit = len.min(SPAN - address).min(self.room(address));
        // For a committed CPU-visible resource every byte up to its end exists.
        // A direct read cannot cross a change of mapping.
        let block = self.shown_at(address / GRANULE) & BLOCK;
        for (g, over) in Self::touched(address, limit) {
            if self.shown_at(g) & BLOCK != block || (block == 0 && (self.granule(g) == 0 || (over && !self.also_before(g)))) {
                return (g * GRANULE).saturating_sub(address);
            }
        }
        limit
    }

    /// Whether memory stands behind all of the bytes, in the window they begin in too.
    pub(crate) fn backed(&self, address: u64, len: u64) -> bool {
        if !Self::holds(address, len) {
            return false;
        }
        if let Some(s) = self.shown(address) {
            return address + len <= s.to;
        }
        // Resolve a step once. Keep the per-tile alias checks across seams.
        if self.opt && len <= STEP - address % STEP {
            let Some(p) = self.part(address / STEP) else { return false };
            let first = address % STEP / GRANULE;
            let past = (address % STEP + len.max(1)).div_ceil(GRANULE);
            return p.granules[first as usize..past as usize].iter().all(|a| a.load(Acquire) != 0);
        }
        Self::touched(address, len)
            .all(|(g, over)| self.granule(g) != 0 && (!over || self.also_before(g)))
    }

    /// Shows the title's own memory at these bytes to the card in place: from now on both see what the other writes there. Where memory of
    /// the card stands behind them already it stays (`Ok(false)`).
    pub(crate) fn show(&self, address: u64, len: u64, wants: Wants) -> Result<bool, String> {
        if !Self::holds(address, len) || len > STEP {
            self.counts.outside.fetch_add(1, Relaxed);
            return Err(format!("{address:#x} and {len} bytes behind it have no window"));
        }
        // (All of it is, and whoever needs it for good has said so.)
        let there = |(g, _)| self.shown_at(g) != 0 && (wants == Wants::Perhaps || self.shown_at(g) & LOOSE == 0);
        let end = address + len.max(1);
        let in_one = || self.shown(address).is_some_and(|s| address + len <= s.to);
        if wants != Wants::Buffer && in_one() && Self::touched(address, len).all(there) {
            return Ok(true);
        }
        let mut b = self.lock();
        if Self::touched(address, len).any(|(g, _)| b.places.contains_key(&g)) {
            return Ok(false);
        }
        if let Err(why) = self.show_locked(address, len, &wants) {
            self.counts.not_shown.fetch_add(1, Relaxed);
            return Err(why);
        }
        if wants != Wants::Perhaps {
            for (g, _) in Self::touched(address, len) {
                let meant = b.meant.entry(g).or_default();
                if let Wants::Always(who) = wants {
                    let begin = g * GRANULE;
                    let (from, to) = ((address.max(begin) - begin) as u32, (end.min(begin + GRANULE) - begin) as u32);
                    let named = meant.named.get_or_insert_with(|| Named { who, from, to, frame: self.frame.load(Relaxed) });
                    (named.from, named.to) = (named.from.min(from), named.to.max(to));
                } else {
                    meant.buffers += 1;
                }
                let bits = if meant.buffers == 0 { NAMED } else { 0 };
                self.needed(g, bits);
            }
        }
        if says()
            && let Wants::Always(who) = wants
        {
            tracing::info!("space: {who} names {len} bytes at {address:#x}, frame {}", self.frame.load(Relaxed));
        }
        Ok(true)
    }

    /// The buffer is gone that both used ([`Wants::Buffer`]).
    pub(crate) fn no_longer(&self, address: u64, len: u64) {
        let mut b = self.lock();
        for (g, _) in Self::touched(address, len) {
            let Some(meant) = b.meant.get_mut(&g) else { continue };
            meant.buffers = meant.buffers.saturating_sub(1);
            if meant.buffers == 0 {
                let named = meant.named.is_some();
                if !named {
                    b.meant.remove(&g);
                }
                self.needed(g, if named { NAMED } else { LOOSE });
            }
        }
    }

    /// Writes down who needs a granule of the title's memory that is shown: [`LOOSE`], [`NAMED`], or nought for buffers that both use.
    fn needed(&self, g: u64, bits: u16) {
        // (Under the lock, as all that changes it.)
        let at = &self.part_of(g / PER).shown_at[(g % PER) as usize];
        at.store(at.load(Relaxed) & BLOCK | bits, Release);
    }

    #[cfg(test)]
    pub(crate) fn opened_by_address(&self) -> u64 {
        self.counts.by_address.load(Relaxed)
    }

    /// The card sees the title's own memory at an address.
    #[cfg(test)]
    pub(crate) fn is_shown(&self, address: u64) -> bool {
        address < SPAN && self.shown(address).is_some()
    }

    /// `asks`: who, for the log.
    fn show_locked(&self, address: u64, len: u64, asks: &dyn std::fmt::Debug) -> Result<(), String> {
        let end = address + len.max(1);
        let blocks = self.counts.shows.load(Relaxed) as usize;
        // (Opened already, while the card had memory of its own for these bytes.)
        if let Some(n) = self.shown.iter().take(blocks).position(|s| s.get().is_some_and(|s| s.from <= address && end <= s.to)) {
            self.lies_in(n, address, end);
            return Ok(());
        }
        let cell = self.shown.get(blocks).ok_or("too many blocks of the title's memory")?;
        let made = self.open(address, end, asks)?;
        let (from, to) = (made.from, made.to);
        let _ = cell.set(made);
        self.counts.shows.fetch_add(1, Relaxed);
        self.counts.shown.fetch_add(to - from, Relaxed);
        self.lies_in(blocks, address, end);
        Ok(())
    }

    /// These bytes are those of block `n` of the title's memory from now on, but for the granules the card has memory of its own for. As far as
    /// this knows nobody needs those to be that were not yet.
    fn lies_in(&self, n: usize, from: u64, to: u64) {
        for g in from / GRANULE..to.div_ceil(GRANULE) {
            if self.granule(g) == 0 {
                let loose = match self.shown_at(g) {
                    0 => LOOSE,
                    before => before & !BLOCK,
                };
                self.part_of(g / PER).shown_at[(g % PER) as usize].store((n as u16 + 1) | loose, Release);
            }
        }
    }

    /// Opens the title's memory with these bytes in it for the card.
    fn open(&self, address: u64, end: u64, asks: &dyn std::fmt::Debug) -> Result<Shown, String> {
        let device: ID3D12Device13 = self.device.cast().map_err(err("a device that opens memory in place"))?;
        let (from, to, by_address, heap) = match pieces::around(address as usize) {
            Some(piece) if end > piece.to as u64 => return Err(format!("bytes in two pieces of the title's memory at {address:#x}, {} bytes", end - address)),
            Some(pieces::Piece { from, to, heap: Some(heap) }) => {
                // (It was opened when it was new, and let go until somebody wants to see it.)
                let its = heap.cast::<ID3D12Pageable>().map_err(err("a heap that comes and goes"))?;
                // SAFETY: a heap over memory that stays.
                unsafe { device.MakeResident(&[Some(its)]) }.map_err(err("memory of the title's in reach of the card"))?;
                (from as u64, to as u64, false, Ok(heap))
            }
            // Memory that came from somewhere else: no more of it than somebody asks for, because of what that does to it (see [`pieces`]).
            _ => {
                /// How many are told of; with `LARP_PC_RENDER_SPACE=1` all.
                const TOLD: u64 = 16;
                let (from, to) = Self::committed(address, end)?;
                if self.counts.by_address.fetch_add(1, Relaxed) < TOLD || says() {
                    tracing::warn!("space: {} bytes at {address:#x} are opened by their address, and stay with this program: {asks:?}", end - address);
                }
                // SAFETY: committed memory of the title's, whole granules of one allocation.
                (from, to, true, unsafe { device.OpenExistingHeapFromAddress1(from as *const _, (to - from) as usize) })
            }
        };
        let heap: ID3D12Heap = heap.map_err(err("opening memory in place"))?;
        if by_address {
            crate::system::streamed::pin_range(from as usize, to as usize);
        }
        // Memory the processor writes combined is for the card to read only.
        let both = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS | D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER;
        let made = |flags| self.over(&heap, 0, to - from, flags).map(|r| (r, flags));
        let (resource, flags) = made(both).or_else(|_| made(D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER))?;
        // SAFETY: a plain query.
        let va = unsafe { resource.GetGPUVirtualAddress() };
        Ok(Shown { resource, va, from, to, later: Default::default(), heap, flags })
    }

    /// The whole granules some bytes lie in, if there is memory behind them that was asked for at one time.
    fn committed(address: u64, end: u64) -> Result<(u64, u64), String> {
        let (from, to) = (address / GRANULE * GRANULE, end.next_multiple_of(GRANULE));
        let (mut at, mut allocation) = (from, None);
        while at < to {
            let mut m = MEMORY_BASIC_INFORMATION::default();
            // SAFETY: a plain query into our own structure.
            let known = unsafe { VirtualQuery(Some(at as *const _), &mut m, size_of_val(&m)) } != 0;
            let good = known && m.State == MEM_COMMIT && m.Protect & (PAGE_NOACCESS | PAGE_GUARD) == PAGE_PROTECTION_FLAGS(0);
            if !good || *allocation.get_or_insert(m.AllocationBase) != m.AllocationBase {
                return Err(format!("no committed memory of the title's in one piece at {address:#x}, {} bytes ({from:#x} to {to:#x})", end - address));
            }
            at = m.BaseAddress as u64 + m.RegionSize as u64;
        }
        Ok((from, to))
    }

    /// A buffer over some of a heap that is the title's own memory. (`from` is a whole number of granules.)
    fn over(&self, heap: &ID3D12Heap, from: u64, bytes: u64, flags: D3D12_RESOURCE_FLAGS) -> Result<ID3D12Resource, String> {
        let mut resource: Option<ID3D12Resource> = None;
        // SAFETY: a plain buffer inside the heap.
        unsafe { self.device.CreatePlacedResource(heap, from, &buffer_desc(bytes, flags), D3D12_RESOURCE_STATE_COMMON, None, &mut resource) }
            .map_err(err("a buffer over memory in place"))?;
        resource.ok_or("no buffer over memory in place".into())
    }

    /// Puts memory behind the bytes where none is yet. It returns when lists on any queue may use them.
    pub(crate) fn back(&self, address: u64, len: u64) -> Result<(), String> {
        if self.backed(address, len) {
            return Ok(());
        }
        let b = self.lock();
        self.back_locked(b, address, len, false).map(|_| ())
    }

    /// A buffer lies in the bytes from now on that only the card uses, and the processor where the engine says so: memory stands behind them until it
    /// is let go. `Ok(true)`: some of them were the title's own memory shown in place, and are the card's now, elsewhere: whatever names them by the
    /// card's address has to be told.
    pub(crate) fn hold(&self, address: u64, len: u64) -> Result<bool, String> {
        let mut b = self.lock();
        let end = address + len.max(1);
        let others = |b: &Backing, g: u64| {
            let mine = |n: &Named| address <= g * GRANULE + u64::from(n.from) && g * GRANULE + u64::from(n.to) <= end;
            self.shown_at(g) != 0
                && (b.held.contains_key(&g) || b.meant.get(&g).is_some_and(|m| m.buffers != 0 || m.named.as_ref().is_some_and(|n| !mine(n))))
        };
        let (b, shown, needed) = loop {
            let shown = Self::holds(address, len) && len <= STEP && Self::touched(address, len).any(|(g, _)| self.shown_at(g) != 0);
            let with = Self::touched(address, len).map(|(g, _)| g).find(|&g| shown && others(&b, g));
            let needed = with.is_some();
            if Self::holds(address, len) && len <= STEP {
                let (next_b, released) = self.ensure_tiles_for(b, address, len, shown && !needed)?;
                b = next_b;
                if released {
                    // Lock was temporarily dropped around off-lock `CreateHeap`; re-evaluate `shown`/`others` atomically.
                    continue;
                }
            }
            if let Some(g) = with {
                /// How many are told of; with `LARP_PC_RENDER_SPACE=1` all.
                const TOLD: u64 = 32;
                if says() || self.counts.with_others.load(Relaxed) < TOLD {
                    let held = b.held.get(&g).copied().unwrap_or(0);
                    let (buffers, named) = b.meant.get(&g).map_or((0, None), |m| (m.buffers, m.named.as_ref()));
                    let named = named.map(|n| format!(", {} named its bytes {}..{} in frame {}", n.who, n.from, n.to, n.frame)).unwrap_or_default();
                    tracing::info!(
                        "space: {len} bytes of the card's at {address:#x} lie with others in the title's memory, frame {}: in the 64 KiB at {:#x} are {held} \
                         others of the card's and {buffers} buffers both use{named}",
                        self.frame.load(Relaxed),
                        g * GRANULE
                    );
                }
                // Then all of it is that, as far as it goes: a buffer has one address on the card. (Where that cannot be, what is left gets the card's.)
                self.counts.with_others.fetch_add(1, Relaxed);
                if self.show_locked(address, len, &"what lies there with others").is_err() {
                    self.counts.not_shown.fetch_add(1, Relaxed);
                }
            }
            if shown && !needed {
                for (g, _) in Self::touched(address, len) {
                    b.meant.remove(&g);
                }
            }
            break (b, shown, needed);
        };
        let mut b = self.back_locked(b, address, len, shown && !needed)?;
        for (g, _) in Self::touched(address, len) {
            *b.held.entry(g).or_default() += 1;
        }
        Ok(shown && !needed)
    }

    /// The buffer that lay there is gone.
    pub(crate) fn let_go(&self, address: u64, len: u64) {
        if !Self::holds(address, len) {
            return;
        }
        let mut b = self.lock();
        // Serialize the timestamp with frame advancement and the final hold.
        let frame = self.frame.load(Relaxed);
        for (g, _) in Self::touched(address, len) {
            if let Some(held) = b.held.get_mut(&g) {
                *held -= 1;
                if *held != 0 {
                    continue;
                }
                b.held.remove(&g);
            } else if b.places.contains_key(&g)
                || b.released_at.contains_key(&g)
                || !b.second.as_ref().is_some_and(|second| second.at.contains_key(&g))
            {
                // A release may cover a predeclared alias that never acquired a tile.
                continue;
            }
            if b.released_at.insert(g, frame) != Some(frame) {
                b.leaving.push_back((frame, g));
            }
        }
    }

    /// How many frames there were.
    pub(crate) fn frames(&self) -> u64 {
        self.frame.load(Relaxed)
    }

    /// A frame ended: memory nobody has held for [`FRAMES`] of them is free for others.
    pub(crate) fn frame(&self) {
        let mut b = self.lock();
        let now = self.frame.fetch_add(1, Relaxed) + 1;
        while let Some(&(since, g)) = b.leaving.front()
            && since + FRAMES <= now
        {
            b.leaving.pop_front();
            // A second hold can both begin and end before the old entry
            // expires. Looking at the live holder count alone misses that case.
            if let Some(&latest) = b.released_at.get(&g) {
                if since != latest {
                    if latest + FRAMES > now
                        && !b.held.contains_key(&g)
                        && (b.places.contains_key(&g) || b.second.as_ref().is_some_and(|second| second.at.contains_key(&g)))
                        && self.counts.protected_releases.fetch_add(1, Relaxed) == 0
                    {
                        tracing::info!(since, latest, now, "space: prevented early reuse after a second release");
                    }
                    continue;
                }
                b.released_at.remove(&g);
            } else {
                continue;
            }
            // (Held again since: it leaves another time.)
            if b.held.contains_key(&g) {
                continue;
            }
            if let Some(tile) = b.places.remove(&g) {
                let heap = &mut b.heaps[tile.0 as usize];
                if let Some(slot) = heap.granules.get_mut(tile.1 as usize) {
                    *slot = None;
                }
                heap.used -= 1;
                if heap.is_dealt() {
                    heap.free_tiles.push(tile.1);
                }
                if heap.used == 0 {
                    if heap.closing {
                        heap.closing = false;
                        self.counts.compacted_heaps.fetch_add(1, Relaxed);
                    }
                    b.empty.push_back((now, tile.0, Instant::now()));
                }
                // Its old place in the window still shows the tile until the address is used again: nothing reads there.
                self.set_granule(g, 0);
                self.set_also_before(g, false);
                if let Some(p) = self.part(g / PER) {
                    p.gpu_written[(g % PER) as usize].store(false, Release);
                }
                self.counts.given_back.fetch_add(GRANULE, Relaxed);
            }
            if let Some(second) = &mut b.second {
                if let Some(p) = self.part(g / PER) {
                    p.second[(g % PER) as usize].store(0, Release);
                }
                let gone = second.forget(g);
                self.counts.second.fetch_sub(gone, Relaxed);
            }
        }
        // Retire source tiles vacated by compaction once older in-flight GPU lists and the copy fence have both completed.
        let map_done = self.mapper.done();
        while let Some(&(since, fence_val, old_h, old_t)) = b.retiring_tiles.front()
            && since + FRAMES <= now
            && fence_val <= map_done
        {
            b.retiring_tiles.pop_front();
            let heap = &mut b.heaps[old_h as usize];
            if heap.is_dealt() {
                heap.used -= 1;
                heap.free_tiles.push(old_t);
                if heap.used == 0 {
                    if heap.closing {
                        heap.closing = false;
                        self.counts.compacted_heaps.fetch_add(1, Relaxed);
                    }
                    b.empty.push_back((now, old_h, Instant::now()));
                }
            }
        }
        self.heaps_go(&mut b, now);
        let over = card::over_budget_bytes() > 0;
        let short = card::short();
        let h_bytes = dealt_heap_bytes();
        let tph = tiles_per_heap_for(h_bytes);
        // Wave D2.7.0: burst cadence & burst compaction fire ONLY when genuinely over DXGI budget (`over`),
        // NEVER under `card::short()` at `VRAM <= 5,152 MiB` (eliminates 1,000+ ms/s driver spikes & Heavy <=5.15G dip).
        let check_cadence = if over {
            COMPACT_BURST_CADENCE
        } else if short {
            COMPACT_CADENCE_PRESSURE
        } else {
            COMPACT_CADENCE_NORMAL
        };
        if compact_on() && now.is_multiple_of(check_cadence) {
            let max_used = if over || short { (tph * 3) / 4 } else { tph / 2 };
            let min_free = check_min_free_for(tph, over, short);
            let free_avail = b.free_avail();
            if free_avail >= min_free {
                let mut has_closing = false;
                let mut has_eligible = false;
                let mut under_half = 0usize;
                let mut dead_slack_tiles = 0usize;
                for t in &b.heaps {
                    if !t.is_dealt() || t.used == 0 {
                        continue;
                    }
                    let heap_tph = t.granules.len() as u32;
                    let live = t.granules.iter().any(Option::is_some);
                    if t.closing && live {
                        has_closing = true;
                        has_eligible = true;
                    }
                    if t.used < heap_tph / 2 {
                        under_half += 1;
                    }
                    dead_slack_tiles += (heap_tph.saturating_sub(t.used)) as usize;
                    if !t.closing && t.used <= max_used && t.rests_until <= now && live {
                        has_eligible = true;
                    }
                }
                let burst = over && is_burst_fragmentation_for(h_bytes, under_half, dead_slack_tiles);
                let gentle_due = (!over || now.is_multiple_of(COMPACT_CADENCE_PRESSURE))
                    && should_trigger_compaction_for(h_bytes, has_closing, under_half, dead_slack_tiles);
                if has_eligible && (burst || gentle_due) {
                    b.compact_due = true;
                    b.compact_burst |= burst;
                }
            }
        }
        if self.worker.load(Acquire) {
            let to_do = b.free_avail() + b.in_flight_heaps * (tph as usize) < low_tiles()
                || b.compact_due
                || b.gone.front().is_some_and(|(sent, _)| *sent <= self.mapper.done());
            drop(b);
            if to_do {
                self.called.notify_one();
            }
        } else {
            let gone = self.past(&mut b);
            drop(b);
            self.let_heaps_go(gone);
        }
    }

    /// Makes heaps ahead of need and gives those nothing leads to any more back to the card, until the process ends: a heap takes a millisecond
    /// or two either way, which nobody who loads or draws should wait. (Where nobody is in here it happens where it comes up.)
    pub(crate) fn work(&self) {
        self.worker.store(true, Release);
        self.first_heaps();
        loop {
            if let Err(why) = self.round(true) {
                // (Whoever needs one at once will say the same, and what went wrong for it.)
                tracing::warn!(why, "PC renderer: no memory of the card's ahead of need");
                std::thread::sleep(std::time::Duration::from_secs(5));
            }
        }
    }

    /// Only at startup, on pc-memory. Make the first buffers' heaps while the engine starts, outside the lock that a large mapping holds.
    /// Wave D2.9 (`P1`): on `card::short()` (6 GB) cards, pre-warms a bounded 256 MiB (`64 x 4 MiB`) pool while keeping `>= 1,024 MiB`
    /// headroom below physical VRAM so boot eliminates `at_once` stalls without ever risking VRAM pressure.
    fn first_heaps(&self) {
        let began = Instant::now();
        let mut ahead = 0;
        let c = &self.counts;
        let h_bytes = dealt_heap_bytes();
        let short = card::short();
        let target = first_heaps_target_for(h_bytes, short, boot_prewarm_on());
        let check_every = ((64 << 20) / h_bytes).max(1);
        while c.ahead.load(Relaxed) + c.at_once.load(Relaxed) < target
            && self.frames() < 150
            && !super::frames::world_drawn()
        {
            // Check the player's limit / physical headroom every 64 MiB.
            if ahead % check_every == 0 {
                let phys = card::physical_vram_bytes();
                let ok = card::memory_used().is_some_and(|[used, room]| first_heaps_budget_ok(short, used, room, phys));
                if !ok {
                    break;
                }
            }
            let Ok(heap) = self.dealt_heap() else { break };
            let mut b = self.lock();
            Self::deal(&mut b, self.frames(), heap);
            c.ahead.fetch_add(1, Relaxed);
            ahead += 1;
        }
        tracing::info!(
            ahead,
            on_demand = c.at_once.load(Relaxed),
            short,
            target_mib = (target * h_bytes) >> 20,
            ms = began.elapsed().as_millis() as u64,
            "pc-memory: first heaps"
        );
    }

    /// One round of that; `wait`: until there is something to do. Whether there was.
    fn round(&self, wait: bool) -> Result<bool, String> {
        let tph = tiles_per_heap() as usize;
        let (mut gone, more, compact, burst) = {
            let mut b = self.lock();
            loop {
                let gone = self.past(&mut b);
                let more = b.free_avail() + b.in_flight_heaps * tph < low_tiles();
                let compact = std::mem::take(&mut b.compact_due);
                let burst = std::mem::take(&mut b.compact_burst);
                if more || !gone.is_empty() || compact {
                    if more {
                        b.in_flight_heaps += 1;
                    }
                    break (gone, more, compact, burst);
                }
                if !wait {
                    return Ok(false);
                }
                b = self.called.wait(b).unwrap_or_else(|e| e.into_inner());
            }
        };
        struct InFlight<'a>(&'a Space, usize);
        impl Drop for InFlight<'_> {
            fn drop(&mut self) {
                if self.1 != 0 {
                    let mut b = self.0.lock();
                    b.in_flight_heaps = b.in_flight_heaps.saturating_sub(self.1);
                    drop(b);
                    self.0.heap_ready.notify_all();
                }
            }
        }
        let mut flight = InFlight(self, usize::from(more));
        // Wave D2.7.4: when `more` is true and a fence-retired local-VRAM dealt heap of matching size is already in
        // `gone`, recycle it in-place (~100 ns, 0 WDDM calls) instead of calling Release + CreateHeap back-to-back!
        let want = dealt_heap_bytes();
        let recycled = if more {
            gone.iter()
                .position(|h| h.bytes == want && h.on_card)
                .map(|i| gone.swap_remove(i))
        } else {
            None
        };
        self.let_heaps_go(gone);
        if more {
            let heap = match recycled {
                Some(h) => {
                    self.counts.recycled_heaps.fetch_add(1, Relaxed);
                    h
                }
                None => {
                    let h = self.dealt_heap()?;
                    self.counts.ahead.fetch_add(1, Relaxed);
                    h
                }
            };
            let mut b = self.lock();
            b.in_flight_heaps = b.in_flight_heaps.saturating_sub(1);
            flight.1 = 0;
            Self::deal(&mut b, self.frames(), heap);
            drop(b);
            self.heap_ready.notify_all();
        }
        if compact {
            let age = if card::short() || card::over_budget_bytes() > 0 { COMPACT_AGE_SHORT } else { COMPACT_AGE };
            let _ = self.compact_step_with(age, burst);
        }
        Ok(true)
    }

    /// Whether granule `g` currently living at `(src_h, src_t)` is permanently pinned and cannot be relocated.
    fn is_perm_pinned(&self, b: &Backing, src_h: u32, src_t: u32, g: u64) -> bool {
        b.places.get(&g) != Some(&(src_h, src_t))
            || !b.held.contains_key(&g)
            || self.shown_at(g) != 0
            || self.in_arena(g * GRANULE)
            || self.is_gpu_written(g)
    }

    /// Relocates up to [`COMPACT_BATCH`] ([`COMPACT_BATCH_OVER`] when over budget, or [`COMPACT_BURST_BATCH`] during
    /// severe fragmentation bursts) immutable static granules out of the sparsest eligible dealt heap into the fullest
    /// active heaps using GPU-side COPY queue transfers (`192 GB/s` GDDR6) + in-order `UpdateTileMappings`.
    pub(crate) fn compact_step(&self, min_age: u64) -> Result<bool, String> {
        self.compact_step_with(min_age, false)
    }

    fn compact_step_with(&self, min_age: u64, burst: bool) -> Result<bool, String> {
        if !compact_on() {
            return Ok(false);
        }
        let now = self.frame.load(Relaxed);
        let over = card::over_budget_bytes() > 0;
        let short = card::short();
        let batch_cap = if over && !burst {
            COMPACT_BATCH_OVER
        } else if burst {
            COMPACT_BURST_BATCH
        } else {
            COMPACT_BATCH
        };
        let tph = tiles_per_heap();
        let max_used = if over || short { (tph * 3) / 4 } else { tph / 2 };
        let min_free = compact_min_free_for(tph, over, short);

        // Lock order: always `relocate_lock` BEFORE `backing` (identical to CPU readers/writers which never hold `backing` across `relocate_lock`).
        let _reloc = self.relocate_lock.write().unwrap_or_else(|e| e.into_inner());
        let mut b = self.lock();
        let total_free = b.free_avail();
        // Prefer continuing an already-closing heap with live granules, else pick the sparsest eligible dealt heap
        // that has NO permanently pinned granules (so we never waste GPU copies draining a heap that can never empty).
        let src_h = b
            .heaps
            .iter()
            .enumerate()
            .find(|(_, t)| t.is_dealt() && t.closing && t.granules.iter().any(Option::is_some))
            .map(|(i, _)| i as u32)
            .or_else(|| {
                b.heaps
                    .iter()
                    .enumerate()
                    .filter(|&(i, t)| {
                        let hi = i as u32;
                        t.is_dealt()
                            && !t.closing
                            && t.used > 0
                            && t.used <= max_used
                            && t.rests_until <= now
                            && t.granules.iter().any(Option::is_some)
                            && total_free.saturating_sub(t.free_tiles.len()) >= t.used as usize + min_free
                            && !t.granules.iter().enumerate().any(|(slot, &g)| {
                                g.is_some_and(|g| self.is_perm_pinned(&b, hi, slot as u32, g))
                            })
                    })
                    .min_by_key(|(_, t)| t.used)
                    .map(|(i, _)| i as u32)
            });
        let Some(src_h) = src_h else { return Ok(false) };
        let was_closing = b.heaps[src_h as usize].closing;
        b.heaps[src_h as usize].closing = true;

        let mut candidates: Vec<(u32, u64)> = Vec::with_capacity(batch_cap);
        let mut perm_pinned = false;
        let mut too_young = false;
        let live_in_src: Vec<(u32, u64)> = b.heaps[src_h as usize]
            .granules
            .iter()
            .enumerate()
            .filter_map(|(t, &g)| Some((t as u32, g?)))
            .collect();
        for (src_t, g) in live_in_src {
            if self.is_perm_pinned(&b, src_h, src_t, g) {
                perm_pinned = true;
                continue;
            }
            if self.write_age(g, now) < min_age {
                too_young = true;
                continue;
            }
            candidates.push((src_t, g));
            if candidates.len() >= batch_cap {
                break;
            }
        }
        if candidates.is_empty() {
            if perm_pinned {
                // Permanently pinned granule prevents this heap from ever emptying: unclose & rest for COMPACT_REST.
                b.heaps[src_h as usize].closing = false;
                b.heaps[src_h as usize].rests_until = now + COMPACT_REST;
            } else if too_young {
                // Temporarily young static writes: unclose & rest briefly (min_age) instead of 20 s lockout.
                b.heaps[src_h as usize].closing = false;
                b.heaps[src_h as usize].rests_until = now + min_age.max(1);
            } else {
                // Remaining tiles are retiring; unclose & rest FRAMES so other sparse heaps can compact immediately.
                b.heaps[src_h as usize].closing = false;
                b.heaps[src_h as usize].rests_until = now + FRAMES;
            }
            return Ok(false);
        }

        let mut ops = Vec::with_capacity(candidates.len());
        let mut maps: Vec<(ID3D12Resource, Option<ID3D12Heap>, Row)> = Vec::with_capacity(candidates.len() * 2);
        let mut moves: Vec<(u32, u64, u32, u32, Vec<Place>)> = Vec::with_capacity(candidates.len());

        for (src_t, g) in candidates {
            let Some((dst_h, dst_t)) = b.take_fullest_tile(Some(src_h)) else { break };
            let mut places = Vec::with_capacity(2);
            places.push(((g / PER) as u32, 0u8, (g % PER) as u32));
            if self.also_before(g) && g >= PER {
                let before = (g / PER) - 1;
                places.push((before as u32, 0u8, (g - before * PER) as u32));
            }
            if let Some(second) = &b.second {
                let s_win = (second.from / STEP) as u32;
                let s_base = (second.from % STEP / GRANULE) as u32;
                for &(n, _) in second.at.get(&g).into_iter().flatten() {
                    places.push((s_win, 0u8, s_base + n));
                }
            }
            for (step, earlier, to) in self.seen_earlier(g) {
                places.push((step as u32, earlier as u8, to));
            }
            let mut ok = true;
            let mut g_maps = Vec::with_capacity(places.len());
            let dst_heap_ref = b.heaps[dst_h as usize].there().heap.clone();
            for &(step, earlier, to) in &places {
                match self.window_from(u64::from(step), u32::from(earlier)) {
                    Ok(w) => g_maps.push((w.resource.clone(), Some(dst_heap_ref.clone()), Row { to, from: dst_t, tiles: 1 })),
                    Err(_) => {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok {
                b.heaps[dst_h as usize].free_tiles.push(dst_t);
                continue;
            }
            let src_buf = b.heaps[src_h as usize].there()._whole.clone();
            let dst_buf = b.heaps[dst_h as usize].there()._whole.clone();
            ops.push(CopyOp {
                dst: dst_buf,
                dst_offset: u64::from(dst_t) * GRANULE,
                src: src_buf,
                src_offset: u64::from(src_t) * GRANULE,
                bytes: GRANULE,
            });
            maps.extend(g_maps);
            b.heaps[dst_h as usize].used += 1;
            b.heaps[dst_h as usize].granules[dst_t as usize] = Some(g);
            moves.push((src_t, g, dst_h, dst_t, places));
        }
        if moves.is_empty() {
            b.heaps[src_h as usize].closing = was_closing;
            return Ok(false);
        }

        let fence_val = match self.mapper.try_copy_and_map(&ops, &maps) {
            Ok(Some(v)) => v,
            Ok(None) => {
                // `pc-mapper` currently holds `telling`; roll back reserved destination tiles and yield immediately
                // instead of holding `relocate_lock.write()` + `backing` across a WDDM stall.
                for (_, _, dst_h, dst_t, _) in moves {
                    let h = &mut b.heaps[dst_h as usize];
                    h.used -= 1;
                    h.granules[dst_t as usize] = None;
                    h.free_tiles.push(dst_t);
                }
                b.heaps[src_h as usize].closing = was_closing;
                return Ok(false);
            }
            Err(why) => {
                // Roll back reserved destination tiles if COPY submission failed.
                for (_, _, dst_h, dst_t, _) in moves {
                    let h = &mut b.heaps[dst_h as usize];
                    h.used -= 1;
                    h.granules[dst_t as usize] = None;
                    h.free_tiles.push(dst_t);
                }
                b.heaps[src_h as usize].closing = was_closing;
                return Err(why);
            }
        };
        self.relocating_until.fetch_max(fence_val, Release);

        let moved_count = moves.len() as u64;
        let b_mut: &mut Backing = &mut b;
        for (src_t, g, dst_h, dst_t, places) in moves {
            b_mut.heaps[src_h as usize].granules[src_t as usize] = None;
            b_mut.places.insert(g, (dst_h, dst_t));
            for place in places {
                b_mut.shown.insert(place, (dst_h, dst_t));
                if let Some(shows) = b_mut.heaps[dst_h as usize].shows.get_mut(dst_t as usize) {
                    if shows.len() > 4 {
                        let shown = &b_mut.shown;
                        shows.retain(|p| *p != place && shown.get(p) == Some(&(dst_h, dst_t)));
                    }
                    shows.push(place);
                }
            }
            let dst_cpu = b_mut.heaps[dst_h as usize].there().cpu + dst_t as usize * GRANULE as usize;
            // Update CPU mapping in-place; bytes are identical so `written` stamp need not change.
            self.part_of(g / PER).granules[(g % PER) as usize].store(dst_cpu, Release);
            b_mut.retiring_tiles.push_back((now, fence_val, src_h, src_t));
        }
        self.counts.compacted_tiles.fetch_add(moved_count, Relaxed);
        Ok(true)
    }

    /// Heaps nothing leads to any more, out of the books.
    fn past(&self, b: &mut Backing) -> Vec<Heap> {
        if b.gone.is_empty() {
            return Vec::new();
        }
        let done = self.mapper.done();
        let count = b.gone.iter().take_while(|(sent, _)| *sent <= done).count();
        b.gone.drain(..count).map(|(_, h)| h).collect()
    }

    /// Reclaims up to `max` fence-retired matching local-VRAM dealt heaps directly from `b.gone` without
    /// touching `counts.heaps` or issuing any WDDM CreateHeap/Release call (Wave D2.7.4).
    fn take_recyclable_gone(&self, b: &mut Backing, max: usize) -> Vec<Heap> {
        if max == 0 || b.gone.is_empty() {
            return Vec::new();
        }
        let done = self.mapper.done();
        let want = dealt_heap_bytes();
        let mut recycled = Vec::new();
        let mut idx = 0usize;
        while idx < b.gone.len() && recycled.len() < max {
            if b.gone[idx].0 > done {
                break;
            }
            if b.gone[idx].1.bytes == want && b.gone[idx].1.on_card {
                if let Some((_, h)) = b.gone.remove(idx) {
                    recycled.push(h);
                }
            } else {
                idx += 1;
            }
        }
        recycled
    }

    fn let_heaps_go(&self, gone: Vec<Heap>) {
        if gone.is_empty() {
            return;
        }
        let total: u64 = gone.iter().map(|h| h.bytes).sum();
        let off_card: u64 = gone.iter().filter(|h| !h.on_card).map(|h| h.bytes).sum();
        let dealt_on_card: u64 = gone.iter().filter(|h| h.dealt && h.on_card).map(|h| h.bytes).sum();
        self.counts.heaps.fetch_sub(total, Relaxed);
        if off_card != 0 {
            self.counts.heaps_off_card.fetch_sub(off_card, Relaxed);
        }
        if dealt_on_card != 0 {
            self.counts.dealt_heaps.fetch_sub(dealt_on_card, Relaxed);
        }
        self.counts.heaps_gone.fetch_add(gone.len() as u64, Relaxed);
    }

    /// The granules of a heap are there for whoever needs some.
    fn deal(b: &mut Backing, now: u64, heap: Heap) -> u32 {
        let n = b.vacant.pop_first().unwrap_or(b.heaps.len() as u32);
        match b.heaps.get_mut(n as usize) {
            Some(t) => *t = Tiles::dealt(heap),
            None => b.heaps.push(Tiles::dealt(heap)),
        }
        // Register newly dealt `used == 0` heaps in `b.empty` so extra unused heaps skipped by `take_fullest_tile()`
        // are always reclaimed by `heaps_go()` instead of leaking permanently.
        b.empty.push_back((now, n, Instant::now()));
        n
    }

    /// Heaps nothing was in for [`KEPT`] frames ([`KEPT_SHORT`] when short of VRAM), or for too long by the clock ([`card::is_done_with`]), go back to the card, but for [`SPARE`].
    fn heaps_go(&self, b: &mut Backing, now: u64) {
        let short = card::short();
        let spare = spare_heaps_for(dealt_heap_bytes(), short);
        let kept = if short { KEPT_SHORT } else { KEPT };
        let idle = |t: &Tiles| t.used == 0 && t.heap.is_some() && !t.shows.is_empty();
        let (mut going, mut spared, mut empty) = (Vec::new(), Vec::new(), None);
        while let Some(&(since, n, at)) = b.empty.front()
            && (since + kept <= now || card::is_done_with(at))
        {
            b.empty.pop_front();
            // (Used again since: if it ran empty again, that is written down behind this one.)
            if !idle(&b.heaps[n as usize]) || b.empty.iter().any(|e| e.1 == n) {
                continue;
            }
            let count = empty.get_or_insert_with(|| b.heaps.iter().filter(|t| idle(t)).count());
            if *count <= spare {
                spared.push((now, n, Instant::now()));
                continue;
            }
            if let Some(heap) = self.nothing_leads_to(b, n) {
                *count -= 1;
                going.push(heap);
            }
        }
        b.empty.extend(spared);
        if !going.is_empty() {
            let after = self.mapper.sent();
            b.gone.extend(going.into_iter().map(|h| (after, h)));
        }
    }

    /// Non-blocking selective empty dealt-heap trim for Wave D2.7.3 multi-pool `SpillGuard` during over-physical
    /// VRAM surges (`>= phys + 128 MiB` & strained): unmaps and retires excess idle empty heaps aged at least
    /// `min_age` while preserving `keep_spare` (scaled to 4 MiB-equivalent warm spares), never blocking on `backing`.
    pub(super) fn trim_empties(&self, min_age: Duration, keep_spare_4m: usize) -> (u32, u64) {
        let Ok(mut b) = self.backing.try_lock() else { return (0, 0) };
        let h_bytes = dealt_heap_bytes();
        let keep_spare = (((keep_spare_4m as u64) * HEAP) / h_bytes).max(1) as usize;
        let idle = |t: &Tiles| t.used == 0 && t.heap.is_some() && !t.shows.is_empty();
        let mut idle_count = b.heaps.iter().filter(|t| idle(t)).count();
        if idle_count <= keep_spare {
            let past = self.past(&mut b);
            drop(b);
            self.let_heaps_go(past);
            return (0, 0);
        }
        let mut going = Vec::new();
        let mut retained = VecDeque::with_capacity(b.empty.len());
        let mut freed_bytes = 0u64;
        while let Some((since, n, at)) = b.empty.pop_front() {
            if !idle(&b.heaps[n as usize]) || b.empty.iter().any(|e| e.1 == n) {
                continue;
            }
            if idle_count <= keep_spare || at.elapsed() < min_age {
                retained.push_back((since, n, at));
                continue;
            }
            if let Some(h) = self.nothing_leads_to(&mut b, n) {
                idle_count -= 1;
                freed_bytes += h.bytes;
                going.push(h);
            }
        }
        b.empty = retained;
        let freed_count = going.len() as u32;
        if !going.is_empty() {
            let after = self.mapper.sent();
            b.gone.extend(going.into_iter().map(|h| (after, h)));
        }
        let past = self.past(&mut b);
        let has_worker = self.worker.load(Acquire);
        let notify = has_worker && (freed_count > 0 || !b.gone.is_empty());
        drop(b);
        self.let_heaps_go(past);
        if notify {
            self.called.notify_one();
        }
        (freed_count, freed_bytes)
    }

    /// Takes a heap with nothing in it out of the books. Every place that still shows some of it shows nothing from now on: it reads as noughts.
    fn nothing_leads_to(&self, b: &mut Backing, n: u32) -> Option<Heap> {
        let tiles = &mut b.heaps[n as usize];
        let heap = tiles.heap.take()?;
        tiles.free_tiles.clear();
        tiles.granules.clear();
        tiles.closing = false;
        tiles.rests_until = 0;
        let mut places: Vec<Place> = Vec::new();
        for (t, shows) in std::mem::take(&mut tiles.shows).into_iter().enumerate() {
            places.extend(shows.into_iter().filter(|p| b.shown.get(p) == Some(&(n, t as u32)) && b.shown.remove(p).is_some()));
        }
        b.vacant.insert(n);
        places.sort_unstable();
        for of_window in places.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1)) {
            let (step, earlier, _) = of_window[0];
            let Ok(window) = self.window_from(step.into(), earlier.into()) else { continue };
            let rows: Vec<Row> = of_window.chunk_by(|a, b| a.2 + 1 == b.2).map(|r| Row { to: r[0].2, from: 0, tiles: r.len() as u32 }).collect();
            self.mapper.unmap_deferred(&window.resource, &rows);
        }
        Some(heap)
    }

    /// Ensures enough free tiles exist for `[address, address + len)` WITHOUT holding `self.backing` mutex across
    /// `CreateHeap` (`heap_of`), eliminating 500+ ms WDDM lock-hold freezes on `buffers`/`mapping`/`lists`.
    /// Coordinates concurrent threads via `in_flight_heaps` + `heap_ready` so `N` threads don't burst-allocate redundant heaps.
    /// Returns `Ok((guard, released))` where `released` is true if the lock was temporarily dropped and re-acquired.
    fn ensure_tiles_for<'a>(
        &'a self,
        mut b: MutexGuard<'a, Backing>,
        address: u64,
        len: u64,
        instead: bool,
    ) -> Result<(MutexGuard<'a, Backing>, bool), String> {
        struct InFlight<'a>(&'a Space, usize);
        impl Drop for InFlight<'_> {
            fn drop(&mut self) {
                if self.1 != 0 {
                    let mut b = self.0.lock();
                    b.in_flight_heaps = b.in_flight_heaps.saturating_sub(self.1);
                    drop(b);
                    self.0.heap_ready.notify_all();
                }
            }
        }
        let mut released = false;
        loop {
            let mut need = 0usize;
            for (g, _) in Self::touched(address, len) {
                if !instead && self.shown_at(g) != 0 {
                    continue;
                }
                if self.granule(g) == 0 && !b.places.contains_key(&g) {
                    need += 1;
                }
            }
            if need <= b.free_avail() {
                return Ok((b, released));
            }
            let tph = tiles_per_heap() as usize;
            let projected_free = b.free_avail() + b.in_flight_heaps * tph;
            if need <= projected_free {
                released = true;
                b = self.heap_ready.wait(b).unwrap_or_else(|e| e.into_inner());
                continue;
            }
            let heaps_needed = (need - projected_free).div_ceil(tph);
            // Wave D2.7.4: recycle already-unmapped local-VRAM heaps from `b.gone` right under the lock before
            // dropping it for synchronous `at_once` `CreateHeap`, avoiding 25–35 ms `buffers` stalls during bursts.
            let recycled = self.take_recyclable_gone(&mut b, heaps_needed);
            if !recycled.is_empty() {
                let now = self.frames();
                let count = recycled.len() as u64;
                for heap in recycled {
                    Self::deal(&mut b, now, heap);
                }
                self.counts.recycled_heaps.fetch_add(count, Relaxed);
                continue;
            }
            b.in_flight_heaps += heaps_needed;
            released = true;
            // Release `self.backing` mutex BEFORE calling `CreateHeap` (which can stall 500+ ms in WDDM)!
            drop(b);
            let mut flight = InFlight(self, heaps_needed);
            let hurry = std::time::Instant::now();
            let mut made = Vec::with_capacity(heaps_needed);
            let mut fail = None;
            for _ in 0..heaps_needed {
                match self.dealt_heap() {
                    Ok(h) => made.push(h),
                    Err(why) => {
                        fail = Some(why);
                        break;
                    }
                }
            }
            let elapsed = hurry.elapsed();
            b = self.lock();
            b.in_flight_heaps = b.in_flight_heaps.saturating_sub(heaps_needed);
            flight.1 = 0;
            let now = self.frames();
            for heap in made {
                Self::deal(&mut b, now, heap);
                self.counts.at_once.fetch_add(1, Relaxed);
            }
            slow::spent(On::Heaps, elapsed);
            self.heap_ready.notify_all();
            if let Some(why) = fail {
                return Err(why);
            }
        }
    }

    /// (Under the backing's lock; temporarily releases `self.backing` if `CreateHeap` is needed.
    /// `instead`: also behind what is shown in place, which it is no longer then.)
    fn back_locked<'a>(&'a self, b: MutexGuard<'a, Backing>, address: u64, len: u64, instead: bool) -> Result<MutexGuard<'a, Backing>, String> {
        if !Self::holds(address, len) || len > STEP {
            self.counts.outside.fetch_add(1, Relaxed);
            return Err(format!("{address:#x} and {len} bytes behind it have no window"));
        }
        if !instead && self.backed(address, len) {
            return Ok(b);
        }
        let began = std::time::Instant::now();
        let (mut b, _) = self.ensure_tiles_for(b, address, len, instead)?;
        if !instead && self.backed(address, len) {
            return Ok(b);
        }
        let b_ref: &mut Backing = &mut b;
        let (mut fresh, mut over_seam): (Vec<u64>, Vec<u64>) = (Vec::new(), Vec::new());
        let mut runs = Runs::default();
        for (g, over) in Self::touched(address, len) {
            // (Shown in place: that is its memory.)
            if !instead && self.shown_at(g) != 0 {
                continue;
            }
            if self.granule(g) == 0 {
                // (A mapping that failed half way left a place without a window: it is used now.)
                if !b_ref.places.contains_key(&g) {
                    let tile = match b_ref.take_fullest_tile(None) {
                        Some(tile) => tile,
                        None => {
                            let hurry = std::time::Instant::now();
                            Self::deal(b_ref, self.frames(), self.dealt_heap()?);
                            self.counts.at_once.fetch_add(1, Relaxed);
                            slow::spent(On::Heaps, hurry.elapsed());
                            b_ref.take_fullest_tile(None).ok_or("no tile")?
                        }
                    };
                    let heap = &mut b_ref.heaps[tile.0 as usize];
                    heap.used += 1;
                    heap.granules[tile.1 as usize] = Some(g);
                    b_ref.places.insert(g, tile);
                }
                runs.add(g / PER, 0, (g % PER) as u32, b_ref.places[&g]);
                if let Some(second) = &b_ref.second {
                    for &(n, _) in second.at.get(&g).into_iter().flatten() {
                        runs.add(second.from / STEP, 0, (second.from % STEP / GRANULE) as u32 + n, b_ref.places[&g]);
                    }
                }
                for (step, earlier, to) in self.seen_earlier(g) {
                    runs.add(step, earlier, to, b_ref.places[&g]);
                }
                fresh.push(g);
            }
            if over && !self.also_before(g) {
                let before = address / STEP;
                runs.add(before, 0, (g - before * PER) as u32, b_ref.places[&g]);
                over_seam.push(g);
            }
        }
        self.map(b_ref, runs.0)?;
        if b_ref.free_avail() < low_tiles() && self.worker.load(Acquire) {
            self.called.notify_one();
        }
        self.counts.backed.fetch_add(fresh.len() as u64 * GRANULE, Relaxed);
        self.counts.over_seams.fetch_add(over_seam.len() as u64, Relaxed);
        for g in fresh {
            let (heap, tile) = b_ref.places[&g];
            let cpu = b_ref.heaps[heap as usize].there().cpu + tile as usize * GRANULE as usize;
            if instead && self.shown_at(g) != 0 {
                // (What else lies there and was never announced is there still. If some of it cannot be read, nobody ever wrote it.)
                // SAFETY: memory of ours that nobody else has yet.
                files::copied(g * GRANULE, unsafe { std::slice::from_raw_parts_mut(cpu as *mut u8, GRANULE as usize) });
                self.counts.instead.fetch_add(1, Relaxed);
            }
            self.set_granule(g, cpu);
            self.part_of(g / PER).shown_at[(g % PER) as usize].store(0, Release);
        }
        for g in over_seam {
            self.set_also_before(g, true);
        }
        self.counts.mapping_us.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        slow::spent(On::Mapping, began.elapsed());
        Ok(b)
    }

    /// Shows the runs' tiles in their windows. Queues that run lists wait for it ([`Mapper::before`]); nobody does here.
    fn map(&self, b: &mut Backing, mut runs: Vec<Run>) -> Result<(), String> {
        if runs.is_empty() {
            return Ok(());
        }
        if runs.len() == 1 {
            let r = runs[0];
            let w = self.window_from(r.window, r.earlier)?;
            let row = Row { to: r.to, from: r.from, tiles: r.tiles };
            self.mapper.map(&w.resource, Some(&b.heaps[r.heap as usize].there().heap), std::slice::from_ref(&row));
            for i in 0..r.tiles {
                let (place, tile) = ((r.window as u32, r.earlier as u8, r.to + i), (r.heap, r.from + i));
                b.shown.insert(place, tile);
                if let Some(shows) = b.heaps[r.heap as usize].shows.get_mut(tile.1 as usize) {
                    if shows.len() > 4 {
                        shows.retain(|p| *p != place && b.shown.get(p) == Some(&tile));
                    }
                    shows.push(place);
                }
            }
            self.counts.mappings.fetch_add(1, Relaxed);
            return Ok(());
        }
        // (A call takes as many as there are of one window and one heap, and costs as much as for one.)
        let of = |r: &Run| (r.window, r.earlier, r.heap);
        runs.sort_by_key(of);
        let row = |r: &Run| Row { to: r.to, from: r.from, tiles: r.tiles };
        let groups = || runs.chunk_by(|a, b| of(a) == of(b));
        let several = of(&runs[0]) != of(&runs[runs.len() - 1]);
        if self.opt && several {
            // Resolve every window before enqueueing the first mapping so a failure never leaves a prefix queued.
            self.mapper.map_groups(runs.len(), groups().map(|some| {
                let w = self.window_from(some[0].window, some[0].earlier)?;
                Ok((&w.resource, &b.heaps[some[0].heap as usize].there().heap, some.iter().map(row)))
            }))?;
        } else {
            if several {
                for some in groups() {
                    self.window_from(some[0].window, some[0].earlier)?;
                }
            }
            for some in groups() {
                let w = self.window_from(some[0].window, some[0].earlier)?;
                if some.len() <= 8 {
                    let mut stack = [Row { to: 0, from: 0, tiles: 0 }; 8];
                    for (dst, r) in stack.iter_mut().zip(some.iter()) {
                        *dst = row(r);
                    }
                    self.mapper.map(&w.resource, Some(&b.heaps[some[0].heap as usize].there().heap), &stack[..some.len()]);
                } else {
                    let rows: Vec<Row> = some.iter().map(row).collect();
                    self.mapper.map(&w.resource, Some(&b.heaps[some[0].heap as usize].there().heap), &rows);
                }
            }
        }
        for r in &runs {
            for i in 0..r.tiles {
                let (place, tile) = ((r.window as u32, r.earlier as u8, r.to + i), (r.heap, r.from + i));
                b.shown.insert(place, tile);
                if let Some(shows) = b.heaps[r.heap as usize].shows.get_mut(tile.1 as usize) {
                    if shows.len() > 4 {
                        shows.retain(|p| *p != place && b.shown.get(p) == Some(&tile));
                    }
                    shows.push(place);
                }
            }
        }
        self.counts.mappings.fetch_add(runs.len() as u64, Relaxed);
        Ok(())
    }

    /// Memory of its own behind the block of the engine's frames, for good; it returns where the processor finds it, in one piece. (Once.) The
    /// first `named` bytes are the arena's pages, with constants in them. What lies before `read` the processor only writes: that is memory
    /// of the card. The rest it reads too (lists of things placed in the world, for one, some thousands a frame): that is ordinary memory for
    /// the processor and other memory for the card, which gets there what the engine is done with ([`Self::written_back`]).
    pub(crate) fn arena(&self, address: u64, len: u64, named: u64, read: u64) -> Result<usize, String> {
        if address % GRANULE != 0 || !Self::holds(address, len) {
            return Err(format!("an arena of {len} bytes at {address:#x} does not begin on a granule"));
        }
        let tiles = len.div_ceil(GRANULE);
        let mut b = self.lock();
        let (from, to) = (address / GRANULE, address / GRANULE + tiles);
        if (from..to).any(|g| b.places.contains_key(&g)) || self.arena.get().is_some() {
            return Err("something lies in the arena already".into());
        }
        // (The tile both kinds share is of the second.)
        let card = (read / GRANULE).min(tiles);
        let own = tiles - card;
        let heaps = self.in_a_row(card * GRANULE, own * GRANULE)?;
        let on_card: u64 = heaps.iter().filter(|(_, h)| h.on_card).map(|(b, _)| *b).sum();
        let cpu = heaps[0].1.cpu;
        let copy = (own != 0).then(|| self.heap(own * GRANULE)).transpose()?;
        // Wave D2.5.3: elevate every-frame `frames' data` card heaps (`242 MiB`) to MAXIMUM residency priority so WDDM
        // never evicts active frame command/draw buffers during transient spikes.
        for (_, h) in &heaps {
            if h.on_card {
                card::stays(&self.device, &h.heap, true);
            }
        }
        if let Some(c) = &copy
            && c.on_card
        {
            card::stays(&self.device, &c.heap, true);
        }
        // SAFETY: two mappings that stay (below), on 64 KiB each; memory of a new heap is nought.
        let cached = copy.as_ref().map(|c| unsafe { Cached::new(cpu + (card * GRANULE) as usize, c.cpu, (own * GRANULE) as usize) });
        let first = b.heaps.len() as u32;
        b.heaps.extend(heaps.into_iter().map(|(_, h)| Tiles::whole(h)));
        let second = b.heaps.len() as u32;
        b.heaps.extend(copy.map(Tiles::whole));
        let mut runs = Vec::new();
        for (heap, tile, count) in [(first, 0, card), (second, card, own)].into_iter().filter(|(.., count)| *count != 0) {
            runs.extend(split_window_runs(address, tile, count, heap));
            for t in 0..count {
                b.places.insert(from + tile + t, (heap, t as u32));
                runs.extend(self.seen_earlier(from + tile + t).map(|(window, earlier, to)| Run { window, earlier, to, heap, from: t as u32, tiles: 1 }));
            }
        }
        self.map(&mut b, runs)?;
        for (tile, g) in (from..to).enumerate() {
            *b.held.entry(g).or_default() += 1;
            self.set_granule(g, cpu + tile * GRANULE as usize);
        }
        drop(b);
        let short = self.short(address, named).unwrap_or(0);
        let _ = self.arena.set(Arena { cpu: cpu as u64, address, len, on_card, named, short, cached });
        let first_len = (STEP - address % STEP).min(len);
        if first_len < len {
            super::overlap::frames_data_span(self.va(address), first_len, self.va(address + first_len), len - first_len, named, read);
        } else {
            super::overlap::frames_data(self.va(address), len, named, read);
        }
        Ok(cpu)
    }

    /// Reserves a low-address (`< SHORT`) range without allocating its GPU heap yet (`back_near` backs it lazily).
    pub(super) fn reserve_near(&self, bytes: u64) -> Result<Near, String> {
        let count = u32::try_from(bytes.div_ceil(GRANULE)).map_err(|_| "too many low-address granules")?;
        let mut b = self.lock();
        let second = b.second.as_mut().ok_or_else(|| "no low addresses are to be had".to_owned())?;
        self.window(second.from / STEP)?;
        let Some(at) = second.permanent(u64::from(count), false) else {
            let mib = u64::from(second.granules) * GRANULE >> 20;
            return Err(format!("{mib} MiB of low addresses are too few"));
        };
        Ok(Near { short: second.from + u64::from(at) * GRANULE, count })
    }

    /// Backs a previously reserved [`Near`] range on demand (used by lazy `Views` `Copies` — saves 32 MiB VRAM when unused).
    pub(super) fn back_near(&self, range: &Near) -> Result<Mapped, String> {
        let bytes = u64::from(range.count) * GRANULE;
        let h = self.heap_maximum(bytes)?;
        let (resource, cpu) = (h._whole.clone(), h.cpu);
        let mut b = self.lock();
        let n = b.heaps.len() as u32;
        b.heaps.push(Tiles::whole(h));
        self.map(
            &mut b,
            vec![Run { window: range.short / STEP, earlier: 0, to: (range.short % STEP / GRANULE) as u32, heap: n, from: 0, tiles: range.count }],
        )?;
        // SAFETY: a plain question.
        Ok(Mapped { va: unsafe { resource.GetGPUVirtualAddress() }, cpu, resource, bytes, short: range.short })
    }

    /// Fast-path card & short address (0: none) for bytes permanently backed in memory shown in place or the arena.
    pub(crate) fn known_bytes(&self, address: u64, len: u64) -> Option<(u64, u64)> {
        if len == 0 {
            return None;
        }
        let end = address.checked_add(len)?;
        if let Some(s) = self.shown(address) {
            return (end <= s.to).then(|| (s.va + (address - s.from), 0));
        }
        let b = self.arena.get()?;
        let offset = address.wrapping_sub(b.address);
        if offset >= b.len || end.wrapping_sub(b.address) > b.len || address / STEP != (end - 1) / STEP {
            return None;
        }
        let va = self.window_at(address)?.va + address % STEP;
        if address % 16 != 0 {
            return Some((va, 0));
        }
        if end <= SHORT {
            return Some((va, address));
        }
        if end - b.address <= b.named && b.short != 0 {
            return Some((va, b.short + offset));
        }
        None
    }

    /// Memory of ours the processor writes in place, with an address below [`SHORT`] too: what is written there the programs can name.
    pub(crate) fn near(&self, bytes: u64) -> Result<Mapped, String> {
        self.near_kind(bytes, false)
    }

    pub(super) fn near_kept(&self, bytes: u64) -> Result<Mapped, String> {
        self.near_kind(bytes, true)
    }

    fn near_kind(&self, bytes: u64, kept: bool) -> Result<Mapped, String> {
        let count = u32::try_from(bytes.div_ceil(GRANULE)).map_err(|_| "too many low-address granules")?;
        let bytes = u64::from(count) * GRANULE;
        let reserve = |b: &mut Backing| {
            let second = b.second.as_mut().ok_or_else(|| "no low addresses are to be had".to_owned())?;
            self.window(second.from / STEP)?;
            let Some(at) = second.permanent(u64::from(count), kept) else {
                let mib = u64::from(second.granules) * GRANULE >> 20;
                return Err(format!("{mib} MiB of low addresses are too few"));
            };
            Ok((at, second.from + u64::from(at) * GRANULE))
        };
        let reuse = self.lock().second.as_ref().is_some_and(|second| second.shared.is_some());
        let (h, short) = if reuse {
            // Reject exhausted low VA before creating GPU backing for repeated misses.
            let (at, short) = reserve(&mut self.lock())?;
            let h = self.heap_maximum(bytes).inspect_err(|_| {
                if let Some(second) = &mut self.lock().second {
                    second.give(at, count);
                }
            })?;
            (h, short)
        } else {
            let h = self.heap_maximum(bytes)?;
            let (_, short) = reserve(&mut self.lock())?;
            (h, short)
        };
        let (resource, cpu) = (h._whole.clone(), h.cpu);
        let mut b = self.lock();
        let n = b.heaps.len() as u32;
        b.heaps.push(Tiles::whole(h));
        self.map(&mut b, vec![Run { window: short / STEP, earlier: 0, to: (short % STEP / GRANULE) as u32, heap: n, from: 0, tiles: count }])?;
        // SAFETY: a plain question.
        Ok(Mapped { va: unsafe { resource.GetGPUVirtualAddress() }, cpu, resource, bytes, short })
    }

    /// An address below [`SHORT`] that means the same bytes: the address itself where it is one. `None`: they have none (the title's own
    /// memory shown in place has one address only, and the window over that shows nothing).
    pub(crate) fn short(&self, address: u64, len: u64) -> Option<u64> {
        if self.shown(address).is_some() {
            return None;
        }
        if address + len <= SHORT {
            return Some(address);
        }
        if let Some(b) = self.arena.get()
            && address.wrapping_sub(b.address) < b.named
        {
            return (b.short != 0).then(|| b.short + (address - b.address));
        }
        let found = self.second(address, len);
        if found.is_none() {
            self.counts.no_second.fetch_add(1, Relaxed);
        }
        found
    }

    /// The low-VA granule containing the start of a short address.
    pub(super) fn second_at(&self, short: u64) -> Option<usize> {
        (self.second_from..self.second_end).contains(&short).then(|| ((short - self.second_from) / GRANULE) as usize)
    }

    /// Snapshot the title GPU window at each live alias's first byte, for periodic logging.
    pub(super) fn alias_starts(&self) -> Vec<Option<u64>> {
        let b = self.lock();
        let Some(second) = &b.second else { return Vec::new() };
        let mut starts = vec![None; second.granules as usize];
        for (&(first, count), &offset) in &second.of {
            for k in 0..count {
                let address = (first + u64::from(k)) * GRANULE;
                starts[(offset + k) as usize] = self.window_at(address).map(|window| window.va + address % STEP);
            }
        }
        starts
    }

    /// Saturate the alias pool before any have been installed.
    #[cfg(test)]
    pub(super) fn test_no_more_aliases(&mut self) {
        let b = self.backing.get_mut().unwrap_or_else(|e| e.into_inner());
        let second = b.second.as_mut().expect("low addresses");
        assert!(second.of.is_empty());
        let mut trial = Second::new(second.from, second.granules, true);
        second.from = 0;
        assert_eq!(trial.take(trial.kept_from, true), Some(0));
        *second = trial;
    }

    fn second(&self, address: u64, len: u64) -> Option<u64> {
        if !Self::holds(address, len) || self.shown(address).is_some() {
            return None;
        }
        let first = address / GRANULE;
        let count = ((address + len.max(1) - 1) / GRANULE - first + 1) as u32;
        // Constants of a draw, nearly always: inside one granule that has its second address already.
        let alone = if count == 1 { self.part(first / PER).map(|p| &p.second[(first % PER) as usize]) } else { None };
        if let Some(n) = alone.map(|a| a.load(Acquire)).filter(|&n| n != 0) {
            return Some(self.second_from + u64::from(n - 1) * GRANULE + address % GRANULE);
        }
        let mut b = self.lock();
        let b = &mut *b;
        let second = b.second.as_mut()?;
        let (from, window) = (second.from, second.from / STEP);
        let place = |n: u32| Some(from + u64::from(n) * GRANULE + address % GRANULE);
        let known = |n: u32| {
            if let Some(a) = alone {
                a.store(n + 1, Release);
            }
        };
        if let Some(&n) = second.of.get(&(first, count)) {
            known(n);
            return place(n);
        }
        let low = self.window(window).ok()?;
        let n = second.name(first, count)?;
        let (mut runs, mut clear) = (Vec::new(), Vec::new());
        for k in 0..count {
            let g = first + u64::from(k);
            let to = (from % STEP / GRANULE) as u32 + n + k;
            if let Some(&(heap, tile)) = b.places.get(&g) {
                runs.push(Run { window, earlier: 0, to, heap, from: tile, tiles: 1 });
            } else if b.shown.remove(&(window as u32, 0, to)).is_some() {
                // The new owner has no backing yet. Never let it read the preceding owner's tile.
                clear.push(Row { to, from: 0, tiles: 1 });
            }
        }
        if !clear.is_empty() {
            self.mapper.map(&low.resource, None, &clear);
        }
        if !runs.is_empty() {
            self.map(b, runs).ok()?;
        }
        self.counts.second.fetch_add(u64::from(count), Relaxed);
        known(n);
        place(n)
    }

    /// Memory of the card and ordinary memory behind it, in one piece for the processor. Where the first lies the driver says. The card never sees the
    /// other (it has a copy), so that needs no heap, and is asked for at the first one's end (`ordinary_at`, rollback `LARP_SPACE_ORDINARY_AT=0`).
    /// If something lies there, both are heaps: made one after the other they are mapped in a row unless something else is mapped in between. Else
    /// ordinary memory for all of it: slower for the card, and right. After Darner's 3a2ebe5c / ee2db096 (GPL-3.0-or-later).
    fn in_a_row(&self, card: u64, own: u64) -> Result<Vec<(u64, Heap)>, String> {
        struct Others<'a> {
            of: &'a AtomicU64,
            off_card: &'a AtomicU64,
            each: u64,
            heaps: Vec<(Heap, Heap)>,
        }
        impl Drop for Others<'_> {
            fn drop(&mut self) {
                if self.heaps.is_empty() {
                    return;
                }
                let off: u64 = self
                    .heaps
                    .iter()
                    .map(|(a, b)| (if a.on_card { 0 } else { a.bytes }) + (if b.on_card { 0 } else { b.bytes }))
                    .sum();
                self.of.fetch_sub(self.each * self.heaps.len() as u64, Relaxed);
                if off != 0 {
                    self.off_card.fetch_sub(off, Relaxed);
                }
            }
        }
        let ordinary = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        };
        if own == 0 {
            return Ok(vec![(card, self.heap(card)?)]);
        }
        if card != 0 {
            let try_ordinary = super::dlss_inputs::says("LARP_SPACE_ORDINARY_AT");
            // (What does not fit is kept until the end: it fills the holes between others' addresses that the next would go to.)
            let mut others = Others { of: &self.counts.heaps, off_card: &self.counts.heaps_off_card, each: card + own, heaps: Vec::new() };
            let mut found = None;
            while others.heaps.len() < 64 && (others.heaps.len() as u64 + 1) * (card + own) <= TRIED {
                let a = self.heap(card)?;
                if try_ordinary && a.on_card && ordinary_at(a.cpu + card as usize, own as usize) {
                    // (It counts with the heaps and off-card RAM, as an ordinary L0 heap in its place does.)
                    let now = self.counts.heaps.fetch_add(own, Relaxed) + own;
                    self.counts.heaps_most.fetch_max(now, Relaxed);
                    self.counts.heaps_off_card.fetch_add(own, Relaxed);
                    found = Some(vec![(card, a)]);
                    break;
                }
                let a_off_card = if a.on_card { 0 } else { a.bytes };
                let b = self.heap_of(own, ordinary, D3D12_HEAP_FLAG_NONE).inspect_err(|_| {
                    self.counts.heaps.fetch_sub(card, Relaxed);
                    if a_off_card != 0 {
                        self.counts.heaps_off_card.fetch_sub(a_off_card, Relaxed);
                    }
                })?;
                if b.cpu == a.cpu + card as usize {
                    found = Some(vec![(card, a), (own, b)]);
                    break;
                }
                others.heaps.push((a, b));
            }
            drop(others);
            if let Some(found) = found {
                return Ok(found);
            }
        }
        Ok(vec![(card + own, self.heap_of(card + own, ordinary, D3D12_HEAP_FLAG_NONE)?)])
    }

    fn dealt_heap(&self) -> Result<Heap, String> {
        let residency = if dealt_normal_on() { HeapResidency::Normal } else { HeapResidency::High };
        let mut h = self.heap_of_with_priority(dealt_heap_bytes(), UPLOAD, D3D12_HEAP_FLAG_CREATE_NOT_ZEROED, residency)?;
        h.dealt = true;
        if h.on_card {
            self.counts.dealt_heaps.fetch_add(h.bytes, Relaxed);
        }
        Ok(h)
    }

    /// Pins every-draw structural buffers (`views.tables`, `kept` material constants, `back_near` copies) to WDDM
    /// `MAXIMUM` residency priority unconditionally (independent of `LARP_SPACE_DEALT_NORMAL`, gated only by
    /// `LARP_RESIDENCY_PRIORITY=0`), preventing permanent WDDM eviction of buffers read by every single draw.
    fn heap_maximum(&self, bytes: u64) -> Result<Heap, String> {
        self.heap_of_with_priority(bytes, UPLOAD, D3D12_HEAP_FLAG_NONE, HeapResidency::Maximum)
    }

    fn heap(&self, bytes: u64) -> Result<Heap, String> {
        self.heap_of(bytes, UPLOAD, D3D12_HEAP_FLAG_NONE)
    }

    fn heap_of(&self, bytes: u64, properties: D3D12_HEAP_PROPERTIES, flags: D3D12_HEAP_FLAGS) -> Result<Heap, String> {
        self.heap_of_with_priority(bytes, properties, flags, HeapResidency::High)
    }

    fn heap_of_with_priority(
        &self,
        bytes: u64,
        properties: D3D12_HEAP_PROPERTIES,
        flags: D3D12_HEAP_FLAGS,
        residency: HeapResidency,
    ) -> Result<Heap, String> {
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: bytes,
            Properties: properties,
            Alignment: D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT as u64,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | flags,
        };
        let mut whole: Option<ID3D12Resource> = None;
        // SAFETY: plain creations; the whole heap as one buffer gives the processor's address of it, mapped for good.
        unsafe {
            let (heap, on_card) = if properties.Type == D3D12_HEAP_TYPE_GPU_UPLOAD {
                cvv::heap_with_locality(&self.device, &desc)?
            } else {
                let mut heap: Option<ID3D12Heap> = None;
                self.device.CreateHeap(&desc, &mut heap).map_err(err("a heap"))?;
                (heap.ok_or("no heap")?, properties.MemoryPoolPreference != D3D12_MEMORY_POOL_L0)
            };
            if on_card {
                match residency {
                    HeapResidency::Maximum => card::stays(&self.device, &heap, true),
                    HeapResidency::High => card::stays(&self.device, &heap, false),
                    HeapResidency::Normal => {}
                }
            }
            self.device
                .CreatePlacedResource(&heap, 0, &buffer_desc(bytes, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS), D3D12_RESOURCE_STATE_COMMON, None, &mut whole)
                .map_err(err("a heap's buffer"))?;
            let whole = whole.ok_or("no buffer over the heap")?;
            let mut cpu = std::ptr::null_mut();
            whole.Map(0, None, Some(&mut cpu)).map_err(err("a heap's mapping"))?;
            let now = self.counts.heaps.fetch_add(bytes, Relaxed) + bytes;
            self.counts.heaps_most.fetch_max(now, Relaxed);
            if !on_card {
                self.counts.heaps_off_card.fetch_add(bytes, Relaxed);
            }
            Ok(Heap { heap, _whole: whole, cpu: cpu as usize, bytes, on_card, dealt: false })
        }
    }

    /// Synchronized zero-write of a 64-bit value at `address`, holding `relocate_lock.read()` + `wait_relocation()`
    /// so live `compact_step()` cannot overwrite the cleared bytes with stale pre-compaction tile contents.
    pub(crate) fn write_zero_u64(&self, address: u64) -> bool {
        let _reloc = self.relocate_lock.read().unwrap_or_else(|e| e.into_inner());
        self.wait_relocation();
        let mut done = 0u64;
        while done < 8 {
            let at = address + done;
            let n = (GRANULE - at % GRANULE).min(8 - done);
            let Some(ptr) = self.pointer(at) else { return false };
            // SAFETY: inside one backed granule while `relocate_lock.read()` + `wait_relocation()` hold it stable.
            unsafe {
                if n == 8 {
                    ptr.cast::<u64>().write_unaligned(0);
                } else {
                    std::ptr::write_bytes(ptr, 0, n as usize);
                }
            }
            self.note_write_frame(at / GRANULE);
            done += n;
        }
        true
    }

    /// Where the processor finds the byte at a title address (as far as its granule goes).
    #[inline]
    pub(crate) fn pointer(&self, address: u64) -> Option<*mut u8> {
        if address >= SPAN {
            return None;
        }
        if self.shown(address).is_some() {
            return Some(address as *mut u8);
        }
        let base = self.granule(address / GRANULE);
        (base != 0).then(|| (base + (address % GRANULE) as usize) as *mut u8)
    }

    /// Waits for any in-flight live-compaction COPY fence, then clears `relocating_until` back to 0 so
    /// subsequent CPU reads/writes avoid millions of redundant `ID3D12Fence::GetCompletedValue()` COM calls.
    #[inline]
    fn wait_relocation(&self) {
        let until = self.relocating_until.load(Acquire);
        if until != 0 {
            if self.mapper.done() < until {
                self.mapper.wait_value(until);
            }
            let _ = self.relocating_until.compare_exchange(until, 0, Release, Relaxed);
        }
    }

    /// Copies the bytes at a title address to `to`. `false`: there is no memory behind some of them.
    ///
    /// # Safety
    /// `to` has room for `len` bytes, and nobody writes the bytes meanwhile.
    pub(crate) unsafe fn read(&self, address: u64, to: *mut u8, len: u64) -> bool {
        let _reloc = self.relocate_lock.read().unwrap_or_else(|e| e.into_inner());
        self.wait_relocation();
        let mut done = 0;
        while done < len {
            let at = address + done;
            let n = (GRANULE - at % GRANULE).min(len - done);
            let Some(from) = self.pointer(at) else { return false };
            // SAFETY: inside one granule, which has memory; the caller's for the other side.
            unsafe { std::ptr::copy_nonoverlapping(from, to.add(done as usize), n as usize) };
            done += n;
        }
        true
    }

    /// Copies the processor's bytes at `from` to a title address on the card.
    ///
    /// # Safety
    /// `from` is readable for `len` bytes.
    pub(crate) unsafe fn write(&self, address: u64, from: *const u8, len: u64) -> Result<(), String> {
        self.back(address, len)?;
        if len == 0 {
            self.counts.writes.fetch_add(1, Relaxed);
            return Ok(());
        }
        let mut done = 0u64;
        let frame_now = self.frame.load(Relaxed) as u32;
        #[cfg(target_arch = "x86_64")]
        let allow_nt = wc_nt_copy_on() && has_avx2() && !self.in_arena(address) && !self.in_arena(address + len - 1);
        #[cfg(not(target_arch = "x86_64"))]
        let allow_nt = false;
        let mut used_nt = false;
        let mut nt_bytes = 0u64;
        let mut reloc = self.relocate_lock.read().unwrap_or_else(|e| e.into_inner());
        self.wait_relocation();
        let mut cached_step = u64::MAX;
        let mut cached_part: Option<&Part> = None;
        while done < len {
            let at = address + done;
            let n = (GRANULE - at % GRANULE).min(len - done);
            let step = at / STEP;
            if step != cached_step {
                cached_step = step;
                cached_part = self.part(step);
            }
            let idx = (at % STEP / GRANULE) as usize;
            let (to, is_wc) = match cached_part {
                Some(p) => {
                    let shown_block = p.shown_at[idx].load(Acquire) & BLOCK;
                    if shown_block != 0 && self.shown[usize::from(shown_block) - 1].get().is_some() {
                        (at as *mut u8, false)
                    } else {
                        let base = p.granules[idx].load(Acquire);
                        if base != 0 {
                            ((base + (at % GRANULE) as usize) as *mut u8, true)
                        } else {
                            drop(reloc);
                            self.back(at, n)?;
                            reloc = self.relocate_lock.read().unwrap_or_else(|e| e.into_inner());
                            self.wait_relocation();
                            cached_part = self.part(step);
                            let ptr = self.pointer(at).ok_or("a granule without memory")?;
                            (ptr, self.shown(at).is_none())
                        }
                    }
                }
                None => {
                    drop(reloc);
                    self.back(at, n)?;
                    reloc = self.relocate_lock.read().unwrap_or_else(|e| e.into_inner());
                    self.wait_relocation();
                    cached_part = self.part(step);
                    let ptr = self.pointer(at).ok_or("a granule without memory")?;
                    (ptr, self.shown(at).is_none())
                }
            };
            // SAFETY: `n` bytes stay in the granule; the source is the caller's.
            let src = unsafe { from.add(done as usize) };
            // (Memory shown in place is its own source.)
            if src != to {
                #[cfg(target_arch = "x86_64")]
                if allow_nt && is_wc && n as usize >= NT_COPY_THRESHOLD {
                    // SAFETY: `src != to`, both valid for `n` bytes inside distinct memory spaces (CPU RAM vs ReBAR WC VRAM).
                    unsafe { nt_copy_avx2(to, src, n as usize) };
                    used_nt = true;
                    nt_bytes += n;
                } else {
                    // SAFETY: as above; what is not the same place does not overlap.
                    unsafe { std::ptr::copy_nonoverlapping(src, to, n as usize) };
                }
                #[cfg(not(target_arch = "x86_64"))]
                {
                    let _ = (allow_nt, is_wc);
                    // SAFETY: as above; what is not the same place does not overlap.
                    unsafe { std::ptr::copy_nonoverlapping(src, to, n as usize) };
                }
                if let Some(p) = cached_part {
                    p.written[idx].fetch_add(1, Release);
                    p.last_write[idx].store(frame_now, Release);
                } else {
                    self.note_write_frame(at / GRANULE);
                }
            }
            done += n;
        }
        #[cfg(target_arch = "x86_64")]
        if used_nt {
            // SAFETY: ensures all non-temporal WC streaming writes are globally visible before any subsequent GPU submission.
            unsafe { std::arch::x86_64::_mm_sfence() };
        }
        let _ = used_nt;
        drop(reloc);
        self.in_place(address, len);
        self.counts.writes.fetch_add(1, Relaxed);
        self.counts.written.fetch_add(len, Relaxed);
        if nt_bytes != 0 {
            self.counts.nt_written.fetch_add(nt_bytes, Relaxed);
        }
        Ok(())
    }

    /// Bytes of the heaps resident on the card, excluding both arena L0 ordinary memory and any L0 `cvv` fallback heaps.
    pub(super) fn bytes_on_card(&self) -> u64 {
        self.counts.heaps.load(Relaxed).saturating_sub(self.counts.heaps_off_card.load(Relaxed))
    }

    /// Lock-free free slack bytes inside card-resident dealt `space` heaps (`dealt_heaps - backed`),
    /// excluding permanent fixed arena & `heap_maximum()` structural buffers so `vram_pools` reports true fragmentation.
    pub(crate) fn space_slack_bytes(&self) -> u64 {
        let dealt = self.counts.dealt_heaps.load(Relaxed);
        let backed = self.counts.backed.load(Relaxed).saturating_sub(self.counts.given_back.load(Relaxed));
        dealt.saturating_sub(backed)
    }

    /// The counters in one line.
    pub(crate) fn line(&self) -> String {
        let c = &self.counts;
        let mib = |v: &AtomicU64| v.load(Relaxed) >> 20;
        let (for_good, (dealt, empty, half)) = {
            let b = self.lock();
            let of = b.heaps.iter().filter(|t| t.heap.is_some() && !t.shows.is_empty());
            let heaps = of.fold((0, 0, 0), |(n, empty, half), t| {
                let h_bytes = t.there().bytes;
                let used = u64::from(t.used) * GRANULE;
                (n + (h_bytes >> 20), empty + u64::from(used == 0), half + u64::from(used != 0 && used < h_bytes / 2))
            });
            (b.meant.values().filter(|m| m.named.is_some()).count(), heaps)
        };
        format!(
            "space: {} MiB behind addresses, {} MiB in heaps ({dealt} of them dealt out in pieces: {empty} heaps empty, {half} not half full; {} made ahead, {} \
             when needed at once; at most {}; {} went back; {} compacted tiles ({} MiB, {} heaps emptied); {} mappings, {} ms, {} granules over a seam), {} writes with {} MiB ({} MiB NT-WC), {} outside; title memory shown in place: {} blocks, {} MiB, {} opened by their address, {} refused; {} granules of it got the card's instead, {} are named by addresses alone, {} buffers of the card's lay there with others",
            (c.backed.load(Relaxed) - c.given_back.load(Relaxed)) >> 20,
            mib(&c.heaps),
            c.ahead.load(Relaxed),
            c.at_once.load(Relaxed),
            mib(&c.heaps_most),
            c.heaps_gone.load(Relaxed),
            c.compacted_tiles.load(Relaxed),
            (c.compacted_tiles.load(Relaxed) * GRANULE) >> 20,
            c.compacted_heaps.load(Relaxed),
            c.mappings.load(Relaxed),
            c.mapping_us.load(Relaxed) / 1000,
            c.over_seams.load(Relaxed),
            c.writes.load(Relaxed),
            mib(&c.written),
            mib(&c.nt_written),
            c.outside.load(Relaxed),
            c.shows.load(Relaxed),
            mib(&c.shown),
            c.by_address.load(Relaxed),
            c.not_shown.load(Relaxed),
            c.instead.load(Relaxed),
            for_good,
            c.with_others.load(Relaxed)
        ) + &format!(
            "; {} granules with a second address, {} constants without one, {} granules in windows for texels of 12 bytes; early_reuse_prevented={}, second_reserved_mib={}, recycled_heaps={}",
            c.second.load(Relaxed),
            c.no_second.load(Relaxed),
            c.earlier.load(Relaxed),
            c.protected_releases.load(Relaxed),
            self.second_end.saturating_sub(self.second_from) >> 20,
            c.recycled_heaps.load(Relaxed)
        )
            + &self.arena.get().map_or(String::new(), |b| {
                let cached = b.cached.as_ref().map_or(String::new(), |c| format!(", the last {} MiB with a copy on the card: {}", c.len() >> 20, c.line()));
                format!("; the frames' data: {} MiB of the card's and {} MiB of ordinary memory{cached}", b.on_card >> 20, (b.len - b.on_card) >> 20)
            })
            + "; "
            + &self.mapper.line()
    }
}

/// Splits a contiguous tile range starting at `address + tile * GRANULE` across `STEP` (2 GiB) window boundaries.
fn split_window_runs(address: u64, tile: u64, mut count: u64, heap: u32) -> Vec<Run> {
    let mut runs = Vec::new();
    let mut cur = address + tile * GRANULE;
    let mut from = 0u64;
    while count != 0 {
        let to = cur % STEP / GRANULE;
        let room = PER - to;
        let take = count.min(room);
        runs.push(Run { window: cur / STEP, earlier: 0, to: to as u32, heap, from: from as u32, tiles: take as u32 });
        cur += take * GRANULE;
        from += take;
        count -= take;
    }
    runs
}

/// Ordinary memory of nought at this very address, for good. `false`: something lies there.
fn ordinary_at(at: usize, bytes: usize) -> bool {
    // SAFETY: new memory where there is none, or nothing happens. What came elsewhere (the address was rounded) goes back at once.
    unsafe {
        let got = VirtualAlloc(Some(at as *const _), bytes, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        if !got.is_null() && got as usize != at {
            let _ = VirtualFree(got, 0, MEM_RELEASE);
        }
        got as usize == at
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::ProcessStatus::{K32GetPerformanceInfo, PERFORMANCE_INFORMATION};

    use super::*;
    use crate::render::testgpu::Gpu;

    /// Different bytes for every place: a command that takes a wrong one must not find the same.
    fn bytes_of(n: usize, len: u32) -> Vec<u8> {
        (0..len).map(|i| (i.wrapping_mul(31).wrapping_add(n as u32 * 0x9e37) >> 3) as u8 ^ n as u8).collect()
    }

    #[test]
    fn what_lies_high_has_a_short_address_with_the_same_bytes() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");
        let gib = 1u64 << 30;
        assert_eq!(space.short(0x2ff3_0100, 256), Some(0x2ff3_0100), "what is low is its own");
        // Written first, then named; named first, then written; over a granule's end.
        let places = [(5 * gib + 0x100, 256u64), (9 * gib + 0x2_0400, 1024), (7 * gib + GRANULE - 512, 1024)];
        let all: Vec<Vec<u8>> = places.iter().enumerate().map(|(n, p)| bytes_of(n, p.1 as u32)).collect();
        // SAFETY: our own vectors, here and below.
        unsafe { space.write(places[0].0, all[0].as_ptr(), places[0].1) }.expect("written");
        let short: Vec<u64> = places.iter().map(|&(a, n)| space.short(a, n).expect("a short address")).collect();
        for (n, &(address, len)) in places.iter().enumerate().skip(1) {
            unsafe { space.write(address, all[n].as_ptr(), len) }.expect("written");
        }
        for (n, &(address, len)) in places.iter().enumerate() {
            assert!(short[n] + len <= SHORT && short[n] % GRANULE == address % GRANULE);
            let (window, at) = space.place(short[n]).expect("a window");
            assert!(gpu.read_buffer(window, at, len) == all[n], "place {n}: other bytes at its short address");
            assert_eq!(space.short(address, len), Some(short[n]), "it stays the same");
        }
        // Another in the same granule shares it, found without the lock.
        {
            let _held = space.lock();
            assert_eq!(space.short(places[0].0 + 256, 256), Some(short[0] + 256));
        }
        assert_eq!(space.counts.second.load(Relaxed), 4);
        // Memory that goes takes its second address along, and what comes there next is seen there again.
        space.hold(places[0].0, 256).expect("held");
        space.let_go(places[0].0, 256);
        (0..FRAMES + 1).for_each(|_| space.frame());
        assert_eq!(space.counts.second.load(Relaxed), 3);
        let again = bytes_of(9, 256);
        assert_eq!(space.part(places[0].0 / STEP).unwrap().second[(places[0].0 % STEP / GRANULE) as usize].load(Relaxed), 0);
        let named = space.short(places[0].0, 256).expect("a short address");
        unsafe { space.write(places[0].0, again.as_ptr(), 256) }.expect("written");
        let (window, at) = space.place(named).expect("a window");
        assert!(gpu.read_buffer(window, at, 256) == again);
        let said = gpu.complaints();
        assert!(said.is_empty(), "{}", said.join(" | "));
        println!("{}", space.line());
    }

    #[test]
    fn what_the_processor_writes_the_card_reads_at_the_same_address_and_back() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");
        let gib = 1u64 << 30;
        // Over a granule's end, the same places 4 GiB apart, over the seam of two windows, right behind it, and at the top.
        let places =
            [gib + 4, 5 * gib + 4, 9 * gib + 4, 5 * GRANULE - 8, 4 * gib + 12, 6 * gib - 32_768, 6 * gib + 16_384, 31 * gib, 2925 * gib + 8, SPAN - 70_000];
        let all: Vec<Vec<u8>> = (0..places.len()).map(|n| bytes_of(n, 70_000)).collect();
        for (&address, bytes) in places.iter().zip(&all) {
            // SAFETY: our own vector.
            unsafe { space.write(address, bytes.as_ptr(), bytes.len() as u64) }.expect("written");
        }
        // The place behind the seam was written last, through the other window, and lies inside the one over it.
        let mut over = all[5].clone();
        over[49_152..].copy_from_slice(&all[6][..70_000 - 49_152]);
        for (n, &address) in places.iter().enumerate() {
            let want = if n == 5 { &over } else { &all[n] };
            let (window, at) = space.place(address).expect("a window");
            assert!(gpu.read_buffer(window, at, 70_000) == *want, "place {n} at {address:#x}: the card read something else");
        }
        // The card writes, the processor reads its bytes in place.
        for (n, &address) in places.iter().enumerate().filter(|(n, _)| *n != 6) {
            let turned: Vec<u8> = all[n].iter().map(|b| !b).collect();
            let (window, at) = space.place(address).expect("a window");
            gpu.write_buffer(window, at, &turned);
            let p = space.pointer(address).expect("memory");
            // SAFETY: the first bytes, inside the granule.
            let first = unsafe { std::slice::from_raw_parts(p, 8) }.to_vec();
            assert_eq!(first, turned[..8], "at {address:#x}, read in place");
        }
        assert!(space.counts.over_seams.load(Relaxed) == 1 && space.back(SPAN - 4, 8).is_err() && !Space::holds(0, 4));
        assert!(space.place(60 * gib).is_none() && space.va(60 * gib) == 0);
        assert!(space.place_of_any(60 * gib + 8).is_some_and(|p| p.1 == 8) && !space.backed(60 * gib, 4) && space.place_of_any(SPAN).is_none());
        println!("{}", space.line());
    }

    #[test]
    fn short_ranges_join_and_split_without_moving_live_addresses() {
        let mut s = Second::new(0, 7, true);
        assert_eq!(s.name(9, 1), Some(0));
        assert_eq!(s.name(20, 1), Some(1));
        assert_eq!(s.name(30, 1), Some(2));
        assert_eq!(s.name(40, 4), Some(3));
        assert_eq!(s.take(1, true), None);
        assert_eq!(s.forget(30), 1);
        assert_eq!(s.forget(20), 1);
        assert_eq!(s.take(3, true), None);
        assert_eq!(s.take(2, true), Some(1));
        assert_eq!(s.forget(41), 4);
        assert_eq!(s.take(1, true), Some(3));
        assert_eq!(s.take(3, true), Some(4));
        assert_eq!(s.take(1, true), None);
        assert_eq!(s.of[&(9, 1)], 0);
    }

    #[test]
    fn short_ranges_keep_room_for_copies_and_reuse_retired_aliases() {
        let mut s = Second::new(0, 64, true);
        for g in 0..56 {
            assert_eq!(s.name(g, 1), Some(g as u32));
        }
        assert_eq!(s.name(64, 1), None);
        assert_eq!(s.permanent(8, true), Some(56));
        assert_eq!(s.permanent(1, true), None);
        for g in 0..56 {
            assert_eq!(s.forget(g), 1);
        }
        assert_eq!(s.permanent(56, true), Some(0));
        assert_eq!(s.permanent(1, true), None);
    }

    #[test]
    fn short_ranges_recover_after_repeated_overlapping_aliases() {
        let mut s = Second::new(0, 16, true);
        for _ in 0..256 {
            assert_eq!(s.name(10, 4), Some(0));
            assert_eq!(s.name(12, 1), Some(4));
            assert_eq!(s.name(20, 8), Some(5));
            assert_eq!(s.forget(12), 5);
            assert_eq!(s.forget(12), 0);
            assert!(!s.at.contains_key(&10));
            assert_eq!(s.take(6, true), None);
            assert_eq!(s.forget(22), 8);
            assert!(s.at.is_empty() && s.of.is_empty());
            assert_eq!(s.name(50, 14), Some(0));
            assert_eq!(s.take(1, true), None);
            assert_eq!(s.forget(50), 14);
        }
        assert_eq!(s.take(u32::MAX, true), None);
        assert_eq!(s.permanent(u64::MAX, true), None);
        assert_eq!(s.take(0, true), None);
        assert_eq!(s.permanent(1, false), Some(0));
    }

    #[test]
    fn short_ranges_restore_a_failed_permanent_reservation() {
        let mut s = Second::new(0, 64, true);
        assert_eq!(s.permanent(8, true), Some(56));
        s.give(56, 8);
        assert_eq!(s.permanent(8, true), Some(56));
        assert_eq!(s.permanent(56, true), Some(0));
        s.give(0, 56);
        assert_eq!(s.permanent(56, true), Some(0));
    }

    #[test]
    fn short_ranges_disabled_preserves_exact_recycling() {
        let mut s = Second::new(0, 4, false);
        assert_eq!(s.name(10, 1), Some(0));
        assert_eq!(s.name(11, 1), Some(1));
        assert_eq!(s.name(12, 2), Some(2));
        assert_eq!(s.forget(10), 1);
        assert_eq!(s.forget(11), 1);
        assert_eq!(s.name(20, 2), None);
        assert_eq!(s.permanent(1, true), None);
        assert_eq!(s.name(20, 1), Some(1));
    }

    #[test]
    fn an_unbacked_alias_retires_only_after_its_release() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");
        let address = (7u64 << 30) + 256;
        let previous = address - GRANULE;
        space.hold(previous, 256).expect("previous owner");
        let bytes = [0xab; 256];
        // SAFETY: the bytes are ours and the previous owner has exclusive use.
        unsafe { space.write(previous, bytes.as_ptr(), 256) }.expect("written");
        let previous_short = space.short(previous, 256).expect("previous alias");
        let (low, offset) = space.place(previous_short).expect("low window");
        assert_eq!(gpu.read_buffer(low, offset, 256), bytes);
        space.let_go(previous, 256);
        (0..FRAMES).for_each(|_| space.frame());
        let returned = space.counts.given_back.load(Relaxed);
        space.place_of_any(address).expect("title window");
        let short = space.short(address, 256).expect("a short address");
        assert_eq!(short, previous_short);
        assert_eq!(gpu.read_buffer(low, offset, 256), [0; 256]);
        (0..2 * FRAMES).for_each(|_| space.frame());
        assert_eq!(space.short(address, 256), Some(short), "a declaration may precede backing");
        space.let_go(address, 256);
        (0..FRAMES - 1).for_each(|_| space.frame());
        assert_eq!(space.counts.second.load(Relaxed), 1);
        space.frame();
        assert_eq!(space.counts.second.load(Relaxed), 0);
        assert_eq!(space.counts.given_back.load(Relaxed), returned, "there was no backing tile to return");
        assert!(space.lock().released_at.is_empty());
        assert_eq!(space.short(address + GRANULE, 256), Some(short));
    }

    #[test]
    fn v721_only_the_latest_release_can_recycle_a_tile() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");
        let a = 3u64 << 30;
        let tick = |count| (0..count).for_each(|_| space.frame());
        tick(10);
        space.hold(a, GRANULE).unwrap();
        let original = space.lock().places[&(a / GRANULE)];
        space.let_go(a, GRANULE);
        tick(4);
        // Two fresh owners in frame 14. The first owner's old deadline is frame 16.
        space.hold(a, 8).unwrap();
        space.hold(a + 8, 8).unwrap();
        space.let_go(a, 8);
        space.let_go(a + 8, 8);
        tick(2);
        assert_eq!(space.frames(), 16);
        assert_eq!(space.lock().places.get(&(a / GRANULE)), Some(&original));
        assert_eq!(space.counts.protected_releases.load(Relaxed), 1);
        assert_eq!(space.counts.given_back.load(Relaxed), 0);
        tick(FRAMES - 3);
        assert!(space.backed(a, 8));
        tick(1);
        assert_eq!(space.frames(), 20);
        assert!(!space.backed(a, 8));
        assert_eq!(space.counts.given_back.load(Relaxed), GRANULE);
        // Repeated same-frame releases need only one ticket. Never leak a
        // ticket if the deadline passed while a newer owner was still live.
        for _ in 0..128 {
            space.hold(a, 8).unwrap();
            space.let_go(a, 8);
        }
        assert_eq!(space.lock().leaving.len(), 1);
        space.hold(a, 8).unwrap();
        tick(FRAMES);
        assert!(space.backed(a, 8));
        assert!(space.lock().released_at.is_empty());
        space.let_go(a, 8);
        tick(FRAMES);
        assert!(!space.backed(a, 8));
        assert!(space.lock().released_at.is_empty());
        assert_eq!(space.counts.given_back.load(Relaxed), 2 * GRANULE);
    }

    #[test]
    fn memory_goes_with_the_last_buffer_and_serves_the_next() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");
        let (a, b) = (3u64 << 30, 40u64 << 30);
        // Two buffers share a granule; the first one's end leaves it to the other.
        space.hold(a, 3 * GRANULE + 100).expect("held");
        space.hold(a + 3 * GRANULE + 256, 1000).expect("held");
        space.let_go(a, 3 * GRANULE + 100);
        for _ in 0..FRAMES {
            assert!(space.backed(a, 4), "lists in flight still read it");
            space.frame();
        }
        assert!(!space.backed(a, 4) && !space.backed(a + 2 * GRANULE, 4) && space.backed(a + 3 * GRANULE, 1256));
        // Held again before it left: it stays.
        space.let_go(a + 3 * GRANULE + 256, 1000);
        space.hold(a + 3 * GRANULE, 8).expect("held");
        (0..2 * FRAMES).for_each(|_| space.frame());
        assert!(space.backed(a + 3 * GRANULE, 8));
        // What was given back serves another address, and the first one gets other memory when it is used again.
        let all: Vec<Vec<u8>> = (0..2).map(|n| bytes_of(n + 40, 3 * GRANULE as u32)).collect();
        for (&address, bytes) in [b, a].iter().zip(&all) {
            // SAFETY: our own vector.
            unsafe { space.write(address, bytes.as_ptr(), bytes.len() as u64) }.expect("written");
        }
        for (&address, bytes) in [b, a].iter().zip(&all) {
            let (window, at) = space.place(address).expect("a window");
            assert!(gpu.read_buffer(window, at, bytes.len() as u64) == *bytes, "at {address:#x}");
        }
        assert_eq!((space.counts.heaps.load(Relaxed), space.counts.given_back.load(Relaxed)), (dealt_heap_bytes(), 3 * GRANULE));
        println!("{}", space.line());
    }

    /// Times for people: what heaps of several sizes cost.
    #[test]
    #[ignore = "a measurement"]
    fn what_a_heap_costs() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");
        let window = space.window(9).expect("a window").resource.clone();
        for mib in [1u64, 2, 4, 8, 16, 64] {
            let (bytes, count) = (mib << 20, (512 / mib).min(128));
            let began = std::time::Instant::now();
            let heaps: Vec<Heap> = (0..count).map(|_| space.heap_of(bytes, UPLOAD, D3D12_HEAP_FLAG_CREATE_NOT_ZEROED).expect("a heap")).collect();
            let made = began.elapsed();
            let mut b = space.lock();
            let first = b.heaps.len() as u32;
            b.heaps.extend(heaps.into_iter().map(Tiles::whole));
            let tiles = (bytes / GRANULE) as u32;
            let began = std::time::Instant::now();
            for n in 0..count as u32 {
                space.map(&mut b, vec![Run { window: 9, earlier: 0, to: 0, heap: first + n, from: 0, tiles: tiles.min(16) }]).expect("mapped");
                space.mapper.tell().expect("told");
            }
            let mapped = began.elapsed();
            crate::render::mapper::tests::before(&gpu.device, &gpu.queue);
            gpu.run(|_| {});
            let gone: Vec<Tiles> = b.heaps.split_off(first as usize);
            drop(b);
            let began = std::time::Instant::now();
            drop(gone);
            let each = |d: std::time::Duration| d.as_secs_f64() * 1e6 / count as f64;
            println!("{mib:3} MiB, {count:3} of them: made in {:6.0} us, mapped in {:5.0} us, gone in {:5.0} us each", each(made), each(mapped), each(began.elapsed()));
        }
        // Scattered tiles one by one, and all at once.
        {
            let heap = space.heap_of(HEAP, UPLOAD, D3D12_HEAP_FLAG_CREATE_NOT_ZEROED).expect("a heap");
            let rows: Vec<Row> = (0..32).map(|n| Row { to: 2 * n, from: 2 * n, tiles: 1 }).collect();
            let took = |rows: &[Row]| {
                let began = std::time::Instant::now();
                for _ in 0..100 {
                    space.mapper.map(&window, Some(&heap.heap), rows);
                    space.mapper.tell().expect("told");
                }
                began.elapsed().as_secs_f64() * 1e4
            };
            println!("a mapping's call with its signal {:.1} us, with 32 rows {:.1} us", took(&rows[..1]), took(&rows));
            space.mapper.settle();
        }
        drop(window);
        // Memory only the card sees, alone and with textures.
        for mib in [1u64, 2, 8, 64] {
            let count = (512 / mib).min(64);
            let desc = D3D12_HEAP_DESC {
                SizeInBytes: mib << 20,
                Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | D3D12_HEAP_FLAG_CREATE_NOT_ZEROED,
                ..Default::default()
            };
            let began = std::time::Instant::now();
            let all: Vec<ID3D12Heap> = (0..count)
                .map(|_| {
                    let mut h = None;
                    // SAFETY: a plain creation.
                    unsafe { gpu.device.CreateHeap(&desc, &mut h) }.unwrap();
                    h.unwrap()
                })
                .collect();
            let made = began.elapsed();
            let began = std::time::Instant::now();
            drop(all);
            let each = |d: std::time::Duration| d.as_secs_f64() * 1e6 / count as f64;
            println!("{mib:3} MiB of the card's alone: made in {:6.0} us, gone in {:5.0} us each", each(made), each(began.elapsed()));
        }
        for (name, side, format, flags) in [("1024 depth", 1024u32, 53u32, 2u32), ("2048 colour", 2048, 10, 1), ("2048 for shaders", 2048, 10, 4), ("256 for shaders", 256, 28, 4)] {
            let textures = super::super::textures::Textures::new(&gpu.device).unwrap();
            let shape = [3, 0, 0, 0, side, 0, side, 1 | 1 << 16, format, 1, 0, 0, flags, 0u32];
            let began = std::time::Instant::now();
            (0..32).for_each(|n| drop(textures.of(0x1000 * (n + 1), &shape).expect("a texture")));
            println!("{name}: {:.0} us each; {}", began.elapsed().as_secs_f64() * 1e6 / 32.0, textures.line().chars().take(40).collect::<String>());
        }
    }

    #[test]
    fn heaps_with_nothing_in_them_go_back_and_nothing_leads_to_them() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");
        // So many stay in any case: they are used by something, and let go at the end only.
        let h_bytes = dealt_heap_bytes();
        let spare_n = spare_heaps_for(h_bytes, false);
        let spare = 60u64 << 30;
        space.hold(spare, spare_n as u64 * h_bytes).expect("held");
        let there = || (space.counts.heaps.load(Relaxed) / h_bytes - spare_n as u64, space.counts.heaps_gone.load(Relaxed));
        let frames = |n: u64| (0..n).for_each(|_| space.frame());
        let put = |address: u64, seed: usize, len: u32| {
            space.hold(address, len.into()).expect("held");
            let bytes = bytes_of(seed, len);
            // SAFETY: our own vector.
            unsafe { space.write(address, bytes.as_ptr(), len.into()) }.expect("written");
            bytes
        };
        let seen = |address: u64, len: u64| {
            let (window, at) = space.place(address).expect("a window");
            gpu.read_buffer(window, at, len)
        };
        // The first fills a heap. The second lies in two others, over a seam between two windows, and has a second address and one for texels
        // of twelve bytes.
        let (a, b, c) = (3u64 << 30, (40u64 << 30) - (1 << 20), 50u64 << 30);
        put(a, 1, h_bytes as u32);
        let of_b = put(b, 2, (h_bytes + 4 * GRANULE) as u32);
        let before = b / STEP * STEP + STEP;
        assert_eq!(before, 40 << 30);
        let short = space.short(b, 64).expect("a second address");
        assert!(seen(short, 64) == of_b[..64]);
        let (twelve, at, _) = (0..3).filter_map(|n| space.on_twelve(b + 4 * n, 24)).find(|(w, ..)| w.as_raw() != space.place(b).unwrap().0.as_raw()).expect("another window");
        assert_eq!(at % 12, 0);
        assert_eq!(there(), (3, 0));
        // Both go. The third lies in the first heap then, and takes the second address the second one had. (The spare ones are empty as well: of
        // all with nothing in them so many stay.)
        space.let_go(a, h_bytes);
        space.let_go(b, h_bytes + 4 * GRANULE);
        frames(FRAMES);
        let of_c = put(c, 3, 100);
        assert_eq!(space.short(c, 64), Some(short), "a second address is used again");
        assert!(seen(short, 64) == of_c[..64]);
        assert!(seen(b + GRANULE, 64) == of_b[GRANULE as usize..][..64], "nobody reads there, but it is still to be seen");
        space.let_go(spare, spare_n as u64 * h_bytes);
        frames(FRAMES + KEPT - 1);
        assert_eq!(there(), (3, 0));
        frames(FRAMES + 1);
        // (When the queue has come by: it is told of what was mapped when lists are submitted.)
        assert_eq!(there(), (3, 0));
        gpu.run(|_| {});
        frames(1);
        assert_eq!(there(), (1, 2), "two of the empty ones went");
        for from in [b + GRANULE, before + GRANULE] {
            assert_eq!(seen(from, 64), vec![0; 64], "nothing is behind {from:#x}");
        }
        assert_eq!(gpu.read_buffer(twelve, at, 24), vec![0; 24]);
        assert!(seen(short, 64) == of_c[..64] && seen(c, 100) == of_c, "what leads elsewhere by now stays");
        // Used again, they have memory again, and a new heap has the number of one that went.
        let more = 2 + spare_n as u64;
        let of_b = put(b, 4, (more * h_bytes) as u32);
        assert!(seen(b, 3 * h_bytes / 2) == of_b[..(3 * h_bytes / 2) as usize]);
        assert!(seen(before, 1 << 20) == of_b[1 << 20..2 << 20]);
        assert!(seen(b + (more - 1) * h_bytes, 64) == of_b[((more - 1) * h_bytes) as usize..][..64]);
        assert!(seen(short, 64) == of_c[..64]);
        assert_eq!((there(), space.lock().heaps.len()), ((3, 2), spare_n + 3));
        println!("{}", space.line());
        let said = gpu.complaints();
        assert!(said.is_empty(), "{said:?}");
    }

    #[test]
    fn the_first_heaps_have_a_budget_and_stop_before_play() {
        assert!(first_heaps(FIRST_HEAPS - 1, 90, false, false));
        assert!(!first_heaps(FIRST_HEAPS, 90, false, false));
        assert!(!first_heaps(1, 150, false, false));
        assert!(!first_heaps(1, 50, true, false));
        let short_target = first_heaps_target_for(HEAP, true, boot_prewarm_on());
        assert_eq!(first_heaps(1, 50, false, true), short_target > 1);
        assert!(!first_heaps(short_target, 50, false, true));
    }

    #[test]
    fn heaps_are_made_ahead_and_let_go_by_another_thread() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");
        space.worker.store(true, Release);
        let c = &space.counts;
        let now = || [&c.ahead, &c.at_once, &c.heaps_gone].map(|n| n.load(Relaxed));
        // (The rounds of that thread, one by one.)
        let h_bytes = dealt_heap_bytes();
        let spare_n = spare_heaps_for(h_bytes, false);
        let work = || while space.round(false).expect("a round") {};
        work();
        let low = (LOW as u64 * GRANULE).div_ceil(h_bytes);
        assert_eq!(now(), [low, 0, 0]);
        // Whoever takes no more than is there makes nothing; what was taken is made up for. Who takes more makes the rest themselves.
        let a = 3u64 << 30;
        space.hold(a, low * h_bytes).expect("held");
        assert_eq!(now(), [low, 0, 0]);
        work();
        assert_eq!(now(), [2 * low, 0, 0]);
        space.hold(a + (1 << 30), (low + 1) * h_bytes).expect("held");
        assert_eq!(now(), [2 * low, 1, 0]);
        // Everything goes, in time; the frames only say so, and the thread does it.
        space.let_go(a, low * h_bytes);
        space.let_go(a + (1 << 30), (low + 1) * h_bytes);
        (0..FRAMES + KEPT).for_each(|_| space.frame());
        gpu.run(|_| {});
        std::thread::sleep(std::time::Duration::from_millis(50));
        space.frame();
        assert_eq!(now(), [2 * low, 1, 0]);
        work();
        assert_eq!(now(), [2 * low, 1, 2 * low + 1 - spare_n as u64]);
        assert_eq!(c.heaps.load(Relaxed), spare_n as u64 * h_bytes);
        println!("{}", space.line());
        let said = gpu.complaints();
        assert!(said.is_empty(), "{said:?}");
    }

    #[test]
    fn the_arena_is_the_cards_memory_in_one_piece() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");
        // The engine's own: 216 pages of 128 KiB.
        let (address, len) = (0x2ff3_0000u64, 216u64 << 17);
        // (What is read back begins inside a tile.)
        let cpu = space.arena(address, len, 40 << 17, (100 << 17) + 5000).expect("the arena");
        println!("{}", space.line());
        let bytes = bytes_of(77, 5_000_000);
        // SAFETY: inside the arena's mapping.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), (cpu + 8_000_000) as *mut u8, bytes.len()) };
        let (window, at) = space.place(address + 8_000_000).expect("a window");
        assert!(gpu.read_buffer(window, at, bytes.len() as u64) == bytes, "the card read something else");
        assert!(space.in_arena(address) && space.in_arena(address + len - 1) && !space.in_arena(address + len) && !space.in_arena(address - 1));
        assert_eq!((space.title_address(cpu as u64 + 8_000_000), space.title_address(cpu as u64 + len)), (address + 8_000_000, cpu as u64 + len));
        assert_eq!((space.title_address(address), space.pointer(address + 70_000)), (address, Some((cpu + 70_000) as *mut u8)));
        assert!(space.arena(address, len, len, len).is_err() && space.arena(address + 4, 100, 100, 100).is_err());
        // Over the seam to what the processor reads too: the card sees that part when the engine says so.
        const BEFORE: usize = 3000;
        let seam = address + (100 << 17) - BEFORE as u64;
        let own = cpu + (seam - address) as usize;
        // SAFETY: inside the arena's mapping.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), own as *mut u8, 200_000) };
        let (window, at) = space.place(seam).expect("a window");
        let seen = gpu.read_buffer(window, at, 200_000);
        assert!(seen[..BEFORE] == bytes[..BEFORE] && seen[BEFORE..].iter().all(|b| *b == 0), "the card read something else before");
        // SAFETY: as above, and nobody writes there.
        assert!(unsafe { space.written_back(own, 200_000) } && !unsafe { space.written_back(cpu, 200_000) });
        assert!(gpu.read_buffer(window, at, 200_000) == bytes[..200_000], "the card read something else over the seam");
        // What is written for the engine there is seen at once.
        // SAFETY: memory of the test's.
        unsafe { space.write(seam + 50_000, bytes[7..].as_ptr(), 70_000) }.expect("written");
        assert!(gpu.read_buffer(window, at + 50_000, 70_000) == bytes[7..70_007], "the card read something else afterwards");
        // SAFETY: as above.
        assert!(unsafe { std::slice::from_raw_parts((own + 50_000) as *const u8, 70_000) } == &bytes[7..70_007], "the processor read something else");
        assert_eq!(space.arena.get().map(|b| b.on_card), Some(100 << 17), "the two heaps do not lie in a row");
        // Drop the first `Space` so its low-VA (`SECOND`) reservation is freed before creating another `Space` on this thread.
        drop(space);
        // All of it to be read, or nothing: one kind of memory.
        for read in [0, len] {
            let space = Space::new(&gpu.device).expect("the space");
            let cpu = space.arena(address, len, 1 << 17, read).expect("the arena");
            let last = cpu + len as usize - 4;
            // SAFETY: as above.
            assert_eq!(unsafe { (last as *mut u32).write(77); space.written_back(last, 4) }, read == 0);
            let (window, at) = space.place(address + len - 4).expect("a window");
            assert_eq!((gpu.read_buffer(window, at, 4), space.arena.get().map(|b| b.on_card)), (vec![77, 0, 0, 0], Some(read)));
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn an_address_and_a_view_reach_the_same_bytes() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");
        let gib = 1u64 << 30;
        // SAFETY: a descriptor heap of our own, one shader-visible and one the clear reads; the buffers live to the end.
        unsafe {
            let heap = |flags| -> ID3D12DescriptorHeap {
                gpu.device
                    .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, NumDescriptors: 8, Flags: flags, NodeMask: 0 })
                    .expect("a heap")
            };
            let (seen, plain) = (heap(D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE), heap(D3D12_DESCRIPTOR_HEAP_FLAG_NONE));
            let size = gpu.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            for (n, address) in [3 * gib + 256, 7 * gib + 256, 8 * gib - 4096, 127 * gib].into_iter().enumerate() {
                space.back(address, 8192).expect("backed");
                let (window, at) = space.place(address).expect("a window");
                let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                    Format: DXGI_FORMAT_R32_TYPELESS,
                    ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                    Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                        Buffer: D3D12_BUFFER_UAV {
                            FirstElement: at / 4,
                            NumElements: 2048,
                            Flags: D3D12_BUFFER_UAV_FLAG_RAW,
                            ..Default::default()
                        },
                    },
                };
                let mut handle = plain.GetCPUDescriptorHandleForHeapStart();
                handle.ptr += n * size as usize;
                let mut shown = seen.GetCPUDescriptorHandleForHeapStart();
                shown.ptr += n * size as usize;
                gpu.device.CreateUnorderedAccessView(window, None, Some(&desc), handle);
                gpu.device.CreateUnorderedAccessView(window, None, Some(&desc), shown);
                let mut card = seen.GetGPUDescriptorHandleForHeapStart();
                card.ptr += n as u64 * u64::from(size);
                let value = 0xabcd_0000 + n as u32;
                gpu.run(|l| {
                    l.SetDescriptorHeaps(&[Some(seen.clone())]);
                    l.ClearUnorderedAccessViewUint(card, handle, window, &[value; 4], &[]);
                });
                let p = space.pointer(address).expect("memory").cast::<u32>();
                assert_eq!((p.read_volatile(), p.add(512).read_volatile()), (value, value), "a view at {address:#x}");
                gpu.run(|l| l.WriteBufferImmediate(1, &D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: space.va(address), Value: !value }, None));
                assert_eq!(p.read_volatile(), !value, "a write by address at {address:#x}");
            }
        }
    }

    /// Whatever comes first: the view, the memory, or other memory.
    #[test]
    fn texels_of_twelve_bytes_begin_on_any_four() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");
        let gib = 1u64 << 30;
        // In the middle of a step, in its first granule, over a seam, high up: their windows begin on different remainders of 12.
        let all = [5 * gib + 0x1_2340, 6 * gib + 0x100, 8 * gib - GRANULE - 0x200, 3000 * gib + 0x77_7000];
        let len = 3 * GRANULE;
        let same = |n: usize, address: u64, bytes: &[u8]| {
            for more in [0, 4, 8] {
                let (buffer, at, room) = space.on_twelve(address + more, len - more).expect("a place");
                assert!(at % 12 == 0 && room >= len - more);
                let read = gpu.read_buffer(buffer, at, len - more);
                assert!(read == bytes[more as usize..], "buffer {n}, {more} bytes further on");
            }
        };
        for (n, &address) in all.iter().enumerate() {
            if n % 2 == 0 {
                // Looked at before it has memory: nothing, as a view of nothing shows.
                same(n, address, &vec![0; len as usize]);
            }
            space.hold(address, len).expect("held");
            let bytes = bytes_of(n + 70, len as u32);
            // SAFETY: our own vector.
            unsafe { space.write(address, bytes.as_ptr(), len) }.expect("written");
            same(n, address, &bytes);
        }
        // All of it goes, others take the tiles in another order, and the first come again.
        all.iter().for_each(|&a| space.let_go(a, len));
        (0..=FRAMES).for_each(|_| space.frame());
        space.hold(50 * gib, 5 * GRANULE).expect("held");
        for (n, &address) in all.iter().enumerate().rev() {
            assert!(!space.backed(address, 4));
            space.hold(address, len).expect("held");
            let bytes = bytes_of(n + 90, len as u32);
            // SAFETY: as above.
            unsafe { space.write(address, bytes.as_ptr(), len) }.expect("written");
            same(n, address, &bytes);
        }
        assert!(space.on_twelve(5 * gib + 2, 100).is_none() && space.on_twelve(SPAN, 12).is_none());
        assert_eq!(gpu.complaints(), Vec::<String>::new());
        println!("{}", space.line());
    }

    #[test]
    fn mapping_costs_little_and_writing_is_fast() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");
        let t = std::time::Instant::now();
        space.back(1 << 30, 256 << 20).expect("backed");
        let backed = t.elapsed();
        let from = vec![7u8; 64 << 20];
        let t = std::time::Instant::now();
        // SAFETY: our own vector.
        unsafe { space.write((1 << 30) + 4096, from.as_ptr(), from.len() as u64) }.expect("written");
        let s = t.elapsed();
        println!("256 MiB backed in {backed:?}; 64 MiB written in {s:?} ({:.1} GB/s)", from.len() as f64 / s.as_secs_f64() / 1e9);
    }

    /// Ordinary memory behind a window, between two pieces of the card's: both sides see each other's bytes, and the processor reads it at its
    /// own speed.
    #[test]
    fn ordinary_memory_lies_behind_a_window_too() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");
        let size = 32u64 << 20;
        let own = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        };
        let heaps = [space.heap(size).expect("card"), space.heap_of(size, own, D3D12_HEAP_FLAG_NONE).expect("ordinary"), space.heap(size).expect("card")];
        let cpus = heaps.each_ref().map(|h| h.cpu);
        println!("the processor's addresses: {:x?}", cpus);
        let at = 5 * STEP;
        let mut b = space.lock();
        let tiles = (size / GRANULE) as u32;
        let first = b.heaps.len() as u32;
        b.heaps.extend(heaps.into_iter().map(Tiles::whole));
        let runs: Vec<Run> = (0..3).map(|n| Run { window: at / STEP, earlier: 0, to: n * tiles, heap: first + n, from: 0, tiles }).collect();
        space.map(&mut b, runs).expect("mapped");
        drop(b);
        let window = space.window(at / STEP).expect("a window").resource.clone();
        // What the processor writes at the seams the card reads through the window, and back.
        for n in 0..3u64 {
            let bytes = bytes_of(n as usize + 3, 4096);
            let to = (cpus[n as usize] + size as usize - 4096) as *mut u8;
            // SAFETY: the end of a mapped heap.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), to, 4096) };
            assert!(gpu.read_buffer(&window, (n + 1) * size - 4096, 4096) == bytes, "piece {n}");
            let turned: Vec<u8> = bytes.iter().map(|b| !b).collect();
            gpu.write_buffer(&window, (n + 1) * size - 4096, &turned);
            // SAFETY: as above.
            assert!(unsafe { std::slice::from_raw_parts(to, 4096) } == turned, "piece {n} back");
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
        for (n, name) in ["the card's memory", "ordinary memory"].into_iter().enumerate() {
            let began = std::time::Instant::now();
            let mut sum = 0u64;
            for i in 0..4096usize {
                // SAFETY: inside the heap.
                sum += u64::from(unsafe { ((cpus[n] + i * 64) as *const u32).read_volatile() });
            }
            let read = began.elapsed().as_nanos() / 4096;
            let mut to = vec![0u8; 1 << 18];
            let began = std::time::Instant::now();
            // SAFETY: as above.
            unsafe { std::ptr::copy_nonoverlapping(cpus[n] as *const u8, to.as_mut_ptr(), to.len()) };
            println!("{name}: {read} ns a read, 256 KiB copied out of it in {} us ({})", began.elapsed().as_micros(), sum & 1);
        }
    }

    #[test]
    fn the_titles_own_memory_is_seen_from_both_sides() {
        let Some(gpu) = Gpu::get() else { return };
        // A piece as the title's heaps are made of, and memory from somewhere else: a reservation with two committed runs in it.
        pieces::open_with(&gpu.device).expect("a device that opens memory");
        let piece = pieces::new(20 << 20, 0).expect("a piece") as u64;
        let runs = 0x11_0000_0000u64;
        // SAFETY: memory of our own at a low address, as the title's is.
        unsafe {
            assert!(!VirtualAlloc(Some(runs as *const _), 64 << 20, MEM_RESERVE, PAGE_READWRITE).is_null(), "the test's addresses are taken");
            for (from, len) in [(0u64, 20usize << 20), (24 << 20, 1 << 20)] {
                assert!(!VirtualAlloc(Some((runs + from) as *const _), len, MEM_COMMIT, PAGE_READWRITE | PAGE_WRITECOMBINE).is_null());
            }
        }
        for (n, at) in [piece, runs].into_iter().enumerate() {
            let space = Space::new(&gpu.device).expect("the space");
            let a = at + (3 << 20) + 100;
            let show = |address, len| space.show(address, len, Wants::Always("a test"));
            assert!(!space.is_shown(a) && show(a, 200_000).expect("shown") && space.backed(a, 200_000) && show(a + 8, 100).expect("shown"));
            // (A piece is opened as a whole, and of the other no more than the granules the bytes lie in. Shown are those, and no others.)
            let (more, end) = (space.is_shown(at + (4 << 20)), if n == 0 { 20 << 20 } else { (3 << 20) + 4 * GRANULE });
            assert_eq!((more, space.room(a), space.counts.by_address.load(Relaxed)), (false, at + end - a, n as u64));
            let bytes = bytes_of(n + 9, 200_000);
            // SAFETY: inside the committed run.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), a as *mut u8, bytes.len()) };
            let (buffer, place) = space.place(a).expect("a buffer");
            assert!(gpu.read_buffer(buffer, place, 200_000) == bytes, "the card read something else");
            let turned: Vec<u8> = bytes.iter().map(|b| !b).collect();
            gpu.write_buffer(buffer, place, &turned);
            // SAFETY: as above.
            assert!(unsafe { std::slice::from_raw_parts(a as *const u8, 200_000) } == turned, "the processor read something else");
            assert_eq!((space.pointer(a), space.va(a + 4) - space.va(a)), (Some(a as *mut u8), 4));
            for more in [0, 4, 8] {
                let far = a + 2 * GRANULE + more;
                let (buffer, place, room) = space.on_twelve(far, 4000).expect("a place for three floats");
                assert_eq!((place % 12, room), (0, space.room(far)));
                let from = (far - a) as usize;
                assert!(gpu.read_buffer(buffer, place, 4000) == turned[from..][..4000], "{more} bytes further on it is something else");
            }
            // Bytes over the end of what is shown: more is opened, if there is more. Behind the memory: nothing.
            let over = at + (3 << 20) + 4 * GRANULE - 1000;
            assert!(show(over, 5000).expect("shown") && space.backed(over, 5000) && space.backed(a, 200_000));
            assert!(show(at + (20 << 20) - 8, 100).is_err());
            assert_eq!(space.counts.shows.load(Relaxed), 1 + n as u64);
            // What has memory of the card keeps it.
            let card = 70u64 << 30;
            space.hold(card, 100).expect("held");
            assert_eq!(show(card, 100), Ok(false));
            assert_eq!(gpu.complaints(), Vec::<String>::new());
            println!("{}", space.line());
        }
        let space = Space::new(&gpu.device).expect("the space");
        let show = |address, len| space.show(address, len, Wants::Always("a test"));
        assert!(show(runs + (20 << 20) - 8, 100).is_err() && show(runs + (30 << 20), 4).is_err());
        assert!(show(runs + (24 << 20) + 64, 4096).expect("shown"));
        // A buffer with memory of the card in a piece, before the piece is opened: that comes to its place when the buffer has gone.
        let held = piece + 5 * GRANULE;
        space.hold(held, 100).expect("held");
        assert!(show(piece, 100).expect("shown") && !space.is_shown(held) && show(held, 8) == Ok(false));
        space.let_go(held, 100);
        (0..FRAMES + 1).for_each(|_| space.frame());
        assert!(!space.is_shown(held) && show(held, 8) == Ok(true) && space.is_shown(held));
        assert_eq!(space.counts.shows.load(Relaxed), 2, "a piece is opened once");
        drop(space);
        // SAFETY: our own allocation, no longer used.
        unsafe { VirtualFree(runs as *mut _, 0, MEM_RELEASE) }.expect("freed");
    }

    /// The engine writes a buffer's views before it says that it made it, so the title's memory can be shown where a buffer of the card's alone is
    /// about to lie. (It was shown for good, and 16 MiB around it: then the engine's largest buffers lay behind the bus, one after the other.)
    #[test]
    fn a_buffer_gets_the_cards_memory_where_nobody_needs_the_titles() {
        let Some(gpu) = Gpu::get() else { return };
        pieces::open_with(&gpu.device).expect("a device that opens memory");
        let piece = pieces::new(16 << 20, 0).expect("a piece") as u64;
        let space = Space::new(&gpu.device).expect("the space");
        let at = |granule: u64| piece + granule * GRANULE;
        // The title's processor writes a granule.
        let fill = |granule: u64, seed: usize| {
            let bytes = bytes_of(seed, GRANULE as u32);
            // SAFETY: inside the piece.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), at(granule) as *mut u8, bytes.len()) };
            bytes
        };
        let card_reads = |address: u64, len: u64| {
            let (buffer, place) = space.place(address).expect("a place");
            gpu.read_buffer(buffer, place, len)
        };
        // A view of bytes nobody has said anything about: their granules are the title's memory, no others, and nobody insists.
        let (first, second) = (fill(2, 5), fill(3, 6));
        assert_eq!(space.show(at(2) + 100, GRANULE, Wants::Perhaps), Ok(true));
        assert_eq!([1, 2, 3, 4].map(|g| (space.is_shown(at(g)), space.may_go(at(g)))), [(false, false), (true, true), (true, true), (false, false)]);
        let (before, va) = (space.place(at(2)).map(|(buffer, place)| (buffer.clone(), place)).expect("a place"), space.va(at(2) + 100));
        // The buffer is announced. It has the card's memory now, somewhere else, with all that lay in those granules.
        assert_eq!(space.hold(at(2) + 100, 2 * GRANULE), Ok(true));
        assert!((2..=4).all(|g| !space.is_shown(at(g)) && !space.may_go(at(g))) && space.backed(at(2) + 100, 2 * GRANULE));
        assert_ne!(space.va(at(2) + 100), va);
        assert!(card_reads(at(2), GRANULE) == first && card_reads(at(3), GRANULE) == second);
        // (A list on its way reads on where it was told to.)
        assert!(gpu.read_buffer(&before.0, before.1, GRANULE) == first);
        assert_eq!((space.hold(at(3) + 8, 16), space.show(at(3), 8, Wants::Always("a test"))), (Ok(false), Ok(false)), "from now on it stays there");

        // Where a buffer lies that both use, one of the card's that reaches into the same 64 KiB is the title's memory too, and all of it.
        assert_eq!(space.show(at(9) + 40, 64, Wants::Buffer), Ok(true));
        assert_eq!((space.may_go(at(9)), space.hold(at(8) + 8, 2 * GRANULE)), (false, Ok(false)));
        assert!((8..=10).all(|g| space.is_shown(at(g))) && space.backed(at(8) + 8, 2 * GRANULE));
        let bytes = fill(10, 7);
        assert!(card_reads(at(8) + 8, 2 * GRANULE)[2 * GRANULE as usize - 8..] == bytes[..8], "both see it at once");
        // The one both use goes. The other has no other memory for that, nor has one that comes beside it; the next that comes alone has the card's.
        space.no_longer(at(9) + 40, 64);
        assert_eq!((space.may_go(at(9)), space.hold(at(9) + 4096, 64), space.is_shown(at(9))), (true, Ok(false), true));
        space.let_go(at(8) + 8, 2 * GRANULE);
        space.let_go(at(9) + 4096, 64);
        assert_eq!(space.hold(at(9) + 4096, 64), Ok(true));
        assert_eq!([8, 9, 10].map(|g| space.is_shown(at(g))), [true, false, true]);
        // A copy goes as far as one kind of memory does.
        assert_eq!([(7, 10), (8, 0), (9, 0), (10, 5)].map(|(g, off)| space.run(at(g) + off, 3 * GRANULE)), [GRANULE - 10, GRANULE, GRANULE, GRANULE - 5]);
        assert_eq!(space.run(at(8) + 5, 8), 8);

        // Two that both use in one granule: until the second has gone too. And what is for good is for good.
        (0..2).for_each(|n| assert_eq!(space.show(at(20) + n * 256, 64, Wants::Buffer), Ok(true)));
        space.no_longer(at(20), 64);
        assert!(!space.may_go(at(20)));
        space.no_longer(at(20) + 256, 64);
        assert!(space.may_go(at(20)));
        // (What an address alone names stays beside others ...)
        assert_eq!(space.show(at(20), 8, Wants::Always("a test")), Ok(true));
        space.no_longer(at(20), 8);
        assert_eq!((space.may_go(at(20)), space.hold(at(20) + 64, 8), space.is_shown(at(20))), (true, Ok(false), true));
        // (... but not under a buffer of the card's that lies over all of it, in every granule.)
        let named = fill(31, 9);
        assert_eq!(space.show(at(30) + 512, 3 * GRANULE, Wants::Always("a test")), Ok(true));
        assert_eq!(space.show(at(30) + 256, 64, Wants::Always("a test")), Ok(true));
        assert_eq!(space.hold(at(30) + 256, 3 * GRANULE + 256), Ok(true));
        assert!((30..=33).all(|g| !space.is_shown(at(g))) && card_reads(at(31), GRANULE) == named);
        assert_eq!(space.show(at(30) + 512, 8, Wants::Always("a test")), Ok(false));
        assert_eq!((space.show(at(40), 2 * GRANULE, Wants::Always("a test")), space.hold(at(40), GRANULE + 8)), (Ok(true), Ok(false)), "more was named");
        let c = &space.counts;
        assert_eq!([&c.instead, &c.with_others, &c.shows].map(|n| n.load(Relaxed)), [3 + 4, 3 + 1, 1], "{}", space.line());
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// Others are at work in the title's memory while it is opened for the card. (By its address it would lose some of what they write to the
    /// first bytes of its pages just then: a hundred and more of these counts for each block.)
    #[test]
    fn nothing_written_meanwhile_is_lost() {
        use std::sync::atomic::Ordering::AcqRel;
        let Some(gpu) = Gpu::get() else { return };
        const BYTES: usize = 16 << 20;
        const PAGES: usize = BYTES / 4096;
        let space = Space::new(&gpu.device).expect("the space");
        pieces::open_with(&gpu.device).expect("a device that opens memory");
        for block in 0..6 {
            let at = pieces::new(BYTES, 0).expect("a piece");
            // SAFETY: the first word of each page of the piece, which only counts here.
            let counter = |n: usize| unsafe { &*((at + n % PAGES * 4096) as *const AtomicU64) };
            let stop = AtomicBool::new(false);
            let counted: u64 = std::thread::scope(|s| {
                let threads: Vec<_> = (0..12)
                    .map(|n| {
                        let (stop, counter) = (&stop, &counter);
                        s.spawn(move || {
                            let mut mine = 0;
                            while !stop.load(Relaxed) {
                                (mine..mine + 64).for_each(|m| _ = counter(n * 337 + m).fetch_add(1, AcqRel));
                                mine += 64;
                            }
                            mine as u64
                        })
                    })
                    .collect();
                std::thread::sleep(std::time::Duration::from_millis(3));
                assert_eq!(space.show(at as u64 + 100, 8, Wants::Always("a test")), Ok(true));
                std::thread::sleep(std::time::Duration::from_millis(3));
                stop.store(true, Relaxed);
                threads.into_iter().map(|t| t.join().unwrap()).sum()
            });
            let arrived: u64 = (0..PAGES).map(|n| counter(n).load(Relaxed)).sum();
            assert_eq!(counted, arrived, "block {block}: {} of {counted} counts are lost", counted - arrived);
        }
        assert_eq!(space.counts.by_address.load(Relaxed), 0);
    }

    /// What the card was shown goes with the program. (Windows keeps a section for good when a heap was opened by its handle, whatever is closed: the
    /// PC then had less memory after each start of the game, until its own next one.)
    #[test]
    fn nothing_stays_behind_when_the_program_ends() {
        const ENDS: &str = "TEQUILA_TEST_ENDS";
        const BYTES: usize = 128 << 20;
        let Some(gpu) = Gpu::get() else { return };
        if std::env::var_os(ENDS).is_some() {
            pieces::open_with(&gpu.device).expect("a device that opens memory");
            let space = Space::new(&gpu.device).expect("the space");
            let at = pieces::new(BYTES, 0).expect("a piece") as u64;
            assert_eq!((space.show(at, 100, Wants::Always("a test")), space.room(at)), (Ok(true), BYTES as u64));
            // As the game does, with everything open.
            std::process::exit(7);
        }
        // How much memory Windows has promised to everybody.
        let promised = || {
            let mut all = PERFORMANCE_INFORMATION { cb: size_of::<PERFORMANCE_INFORMATION>() as u32, ..Default::default() };
            // SAFETY: a plain query into our own structure.
            unsafe { K32GetPerformanceInfo(&mut all, all.cb) }.expect("Windows' figures");
            all.CommitTotal * all.PageSize
        };
        let before = promised();
        let of_this = ["--exact", "render::space::tests::nothing_stays_behind_when_the_program_ends", "--test-threads=1"];
        let ended = std::process::Command::new(std::env::current_exe().unwrap()).args(of_this).env(ENDS, "1").output().unwrap();
        assert_eq!(ended.status.code(), Some(7), "{}", String::from_utf8_lossy(&ended.stdout));
        // (Others come and go meanwhile, but nobody with so much; and Windows takes a moment.)
        let left = || promised().saturating_sub(before) >> 20;
        let gone = (0..30).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(100));
            left() < BYTES >> 21
        });
        assert!(gone, "{} MiB of {} stayed behind", left(), BYTES >> 20);
    }

    /// A3 live compaction: packs sparse static granules via GPU COPY queue + in-order UpdateTileMappings,
    /// preserves bytes across main/seam/short/12-byte windows, never relocates GPU-written granules, and returns emptied heaps.
    #[test]
    fn live_compaction_packs_sparse_heaps_preserves_bytes_and_skips_gpu_written() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");
        let base = 8u64 << 30;
        // Allocate 3 full dealt heaps of static buffers.
        let tph = u64::from(tiles_per_heap());
        let total = 3 * tph;
        let mut expected = Vec::new();
        for i in 0..total {
            let addr = base + i * GRANULE;
            space.hold(addr, GRANULE).expect("held");
            let data = bytes_of(i as usize + 100, 4096);
            // SAFETY: our own buffer.
            unsafe { space.write(addr, data.as_ptr(), data.len() as u64) }.expect("written");
            expected.push((addr, data));
        }
        // Attach a short address AND a 12-byte shifted window to one surviving static granule in heap 0 (index 2).
        let survivor_addr = base + 2 * GRANULE;
        let short_addr = space.short(survivor_addr, 256).expect("short");
        let twelve = space.on_twelve(survivor_addr + 4, 4096).expect("on_twelve");
        assert!(twelve.2 >= 4096);
        // Mark first granule of heap 1 as GPU-written so compaction MUST skip it.
        let pinned_addr = base + tph * GRANULE;
        space.mark_gpu_written(pinned_addr, GRANULE);
        let pinned_before = space.lock().places[&(pinned_addr / GRANULE)];

        // Free all but 4 granules in heap 0 and half of heap 2 so there is ample free space for compaction.
        for i in 4..tph {
            space.let_go(base + i * GRANULE, GRANULE);
        }
        for i in (2 * tph + tph / 2)..total {
            space.let_go(base + i * GRANULE, GRANULE);
        }
        for _ in 0..FRAMES + 1 {
            space.frame();
        }
        // Compact sparse heap 0 (4 static tiles) onto fuller heap 1/2 when enabled (no-op under LARP_SPACE_COMPACT=0).
        let mut compacted_any = false;
        for _ in 0..8 {
            if space.compact_step(0).expect("compact") {
                compacted_any = true;
            }
        }
        if compact_on() {
            assert!(compacted_any, "expected sparse heap 0 to compact: {}", space.line());
            assert!(space.counts.compacted_tiles.load(Relaxed) >= 4);
        } else {
            assert!(!compacted_any, "LARP_SPACE_COMPACT=0 must disable live compaction: {}", space.line());
            assert_eq!(space.counts.compacted_tiles.load(Relaxed), 0);
        }
        // Wait for the GPU COPY queue + UpdateTileMappings fence to complete before retiring source tiles.
        space.mapper.settle();

        // Advance FRAMES + 1 frames so retiring source tiles drain and heap 0 empties!
        for _ in 0..FRAMES + 2 {
            space.frame();
        }
        if compact_on() {
            assert!(space.counts.compacted_heaps.load(Relaxed) >= 1, "expected compacted heap to reach 0 used: {}", space.line());
        } else {
            assert_eq!(space.counts.compacted_heaps.load(Relaxed), 0);
        }

        // Verify GPU-written granule stayed at its exact original tile!
        assert_eq!(space.lock().places[&(pinned_addr / GRANULE)], pinned_before, "GPU-written granule must never move");

        // Verify every surviving compacted granule reads back identically from GPU across main, short, and 12-byte windows!
        for i in 0..4usize {
            let (addr, ref want) = expected[i];
            let (window, at) = space.place(addr).expect("main window");
            assert_eq!(gpu.read_buffer(window, at, want.len() as u64), *want, "main window mismatch at granule {i}");
        }
        let (sw, sat) = space.place(short_addr).expect("short window");
        assert_eq!(gpu.read_buffer(sw, sat, 256), expected[2].1[..256], "short window mismatch after compaction");
        let (tw, tat, _) = space.on_twelve(survivor_addr + 4, 256).expect("twelve window");
        assert_eq!(gpu.read_buffer(tw, tat, 256), expected[2].1[4..260], "12-byte window mismatch after compaction");

        let said = gpu.complaints();
        assert!(said.is_empty(), "D3D12-Debug complaints: {}", said.join(" | "));
        println!("A3 live compaction PASS: {}", space.line());
    }

    #[test]
    fn wc_nt_copy_matches_exact_bytes_across_unaligned_sizes() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");
        let base = 12u64 << 30;
        // Exercise unaligned heads (0..31), tails (<32, 32..127), below threshold, at threshold, and multi-granule copies.
        for (idx, &(off, len)) in [
            (0u64, 17u64),
            (3, 4095),
            (1, 4096),
            (7, 4111),
            (31, 8223),
            (13, GRANULE + 37),
            (5, 3 * GRANULE + 123),
        ]
        .iter()
        .enumerate()
        {
            let addr = base + (idx as u64) * (5 * GRANULE) + off;
            let want = bytes_of(idx + 300, len as u32);
            // SAFETY: valid test buffer.
            unsafe { space.write(addr, want.as_ptr(), len) }.expect("written");
            let (window, at) = space.place(addr).expect("a window");
            let got = gpu.read_buffer(window, at, len);
            assert_eq!(got, want, "NT-WC copy mismatch for off={off} len={len}");
        }
        #[cfg(target_arch = "x86_64")]
        if wc_nt_copy_on() && has_avx2() {
            assert!(space.counts.nt_written.load(Relaxed) >= 4 * GRANULE, "expected NT-WC path to run: {}", space.line());
        } else {
            assert_eq!(space.counts.nt_written.load(Relaxed), 0, "LARP_WC_NT_COPY=0 must bypass NT-WC path");
        }
        let said = gpu.complaints();
        assert!(said.is_empty(), "D3D12-Debug complaints: {}", said.join(" | "));
    }

    #[test]
    fn off_lock_back_and_hold_allocate_heaps_concurrently_without_races() {
        let Some(gpu) = Gpu::get() else { return };
        let space = std::sync::Arc::new(Space::new(&gpu.device).expect("the space"));
        let base = 16u64 << 30;
        let threads: Vec<_> = (0..4usize)
            .map(|tid| {
                let s = space.clone();
                std::thread::spawn(move || {
                    for j in 0..20usize {
                        // Span >1 dealt heap (4 MiB = 64 granules) across 4 threads to force concurrent off-lock `CreateHeap`.
                        let addr = base + ((tid * 24 + j) as u64) * GRANULE;
                        let payload = bytes_of(tid * 100 + j, 512);
                        s.hold(addr, GRANULE).expect("hold");
                        // SAFETY: valid test payload.
                        unsafe { s.write(addr, payload.as_ptr(), payload.len() as u64) }.expect("write");
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().expect("thread finished");
        }
        assert!(space.counts.at_once.load(Relaxed) >= 2, "expected multiple off-lock heaps: {}", space.line());
        for tid in 0..4usize {
            for j in 0..20usize {
                let addr = base + ((tid * 24 + j) as u64) * GRANULE;
                let want = bytes_of(tid * 100 + j, 512);
                let (window, at) = space.place(addr).expect("window");
                assert_eq!(gpu.read_buffer(window, at, want.len() as u64), want, "mismatch tid={tid} j={j}");
            }
        }
        assert_eq!(KEPT_SHORT, 60);
        assert_eq!(LOW_SHORT, (16 << 20) / GRANULE as usize);
        assert_eq!(SPARE_SHORT, 4);
        assert_eq!(SECOND[0], 1904 << 20);
        assert_eq!(SECOND[1], 1856 << 20);
        assert_eq!(SECOND[2], 1792 << 20);
        // Wave D2.5.2 + D2.6.4: quiet when dense, gentle at >=6/<96M, burst at >=20/<160M.
        assert!(!should_trigger_compaction(false, 0, 0));
        assert!(!should_trigger_compaction(false, 5, COMPACT_MIN_SLACK_TILES - 1));
        assert!(should_trigger_compaction(true, 0, 0));
        assert!(should_trigger_compaction(false, COMPACT_MIN_UNDER_HALF, 0));
        assert!(should_trigger_compaction(false, 0, COMPACT_MIN_SLACK_TILES));
        assert!(!is_burst_fragmentation(0, 0));
        assert!(!is_burst_fragmentation(COMPACT_BURST_UNDER_HALF - 1, COMPACT_BURST_SLACK_TILES - 1));
        assert!(is_burst_fragmentation(COMPACT_BURST_UNDER_HALF, 0));
        assert!(is_burst_fragmentation(0, COMPACT_BURST_SLACK_TILES));
        // Wave D2.7.5: 1 MiB heap A/B thresholds scale in exact lockstep with 4 MiB defaults (no compaction deadlock!).
        assert_eq!(tiles_per_heap_for(HEAP), 64);
        assert_eq!(tiles_per_heap_for(HEAP_SMALL), 16);
        assert_eq!(spare_heaps_for(HEAP, false), 12);
        assert_eq!(spare_heaps_for(HEAP_SMALL, false), 48);
        assert_eq!(spare_heaps_for(HEAP, true), 4);
        assert_eq!(spare_heaps_for(HEAP_SMALL, true), 16);
        assert_eq!(compact_min_under_half_for(HEAP), 6);
        assert_eq!(compact_min_under_half_for(HEAP_SMALL), 24);
        assert_eq!(compact_burst_under_half_for(HEAP), 20);
        assert_eq!(compact_burst_under_half_for(HEAP_SMALL), 80);
        assert_eq!(compact_min_free_for(64, true, true), 4);
        assert_eq!(compact_min_free_for(64, false, false), 16);
        assert_eq!(compact_min_free_for(16, true, true), 2);
        assert_eq!(compact_min_free_for(16, false, false), 4);
        assert!(compact_min_free_for(16, false, false) < 16, "1 MiB min_free must stay strictly < TILES_PER_HEAP");
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// Wave D2.4 (`P0-1`, `P0-2`, `P0-5`, `P1-1`):
    /// 1. Newly dealt unused heaps are registered in `b.empty` and reclaimed by `heaps_go()`.
    /// 2. Live compaction continues gently over budget (`848 MiB` over) instead of deadlocking, AND pre-filters out
    ///    heaps containing permanently pinned (`gpu_written`) tiles before selecting `src_h`.
    /// 3. `Space::write_zero_u64()` safely zeros both intra-granule and cross-granule (`GRANULE - 4`) addresses under `relocate_lock`.
    #[test]
    fn wave_d24_compaction_runs_over_budget_reclaims_unused_heaps_and_skips_pinned() {
        struct ResetBudget;
        impl Drop for ResetBudget {
            fn drop(&mut self) {
                card::note_memory(0, 5152 << 20);
            }
        }
        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");

        // 1. P0-2: Deal `spare + 2` unused heaps directly via `Self::deal()` and verify `heaps_go()` reclaims the excess.
        let h_bytes = dealt_heap_bytes();
        let tph = u64::from(tiles_per_heap());
        let spare_n = spare_heaps_for(h_bytes, false);
        let now = space.frames();
        for _ in 0..(spare_n + 2) {
            let h = space.heap_of(h_bytes, UPLOAD, D3D12_HEAP_FLAG_CREATE_NOT_ZEROED).expect("heap");
            let mut b = space.lock();
            Space::deal(&mut b, now, h);
        }
        for _ in 0..(KEPT + 2) {
            space.frame();
        }
        space.mapper.settle();
        space.frame();
        assert!(space.counts.heaps_gone.load(Relaxed) >= 2, "expected unused dealt heaps to be reclaimed: {}", space.line());

        // 2. P0-1 + P1-1: Over-budget compaction skips sparser pinned heap (used=1, gpu_written) and compacts clean heap (used=2) on call #1!
        let _reset = ResetBudget;
        let base = 20u64 << 30;
        let total = 3 * tph;
        for i in 0..total {
            let addr = base + i * GRANULE;
            space.hold(addr, GRANULE).expect("hold");
            let data = bytes_of(i as usize + 500, 256);
            unsafe { space.write(addr, data.as_ptr(), data.len() as u64) }.expect("write");
        }
        // Keep tile 0 (pinned gpu_written) in heap 0; 2 clean static tiles in heap 1; 10 tiles in heap 2.
        let pinned_addr = base;
        space.mark_gpu_written(pinned_addr, GRANULE);
        let pinned_before = space.lock().places[&(pinned_addr / GRANULE)];
        for i in 1..tph {
            space.let_go(base + i * GRANULE, GRANULE);
        }
        for i in (tph + 2)..(2 * tph) {
            space.let_go(base + i * GRANULE, GRANULE);
        }
        for i in (2 * tph + 10.min(tph / 2))..total {
            space.let_go(base + i * GRANULE, GRANULE);
        }
        for _ in 0..(FRAMES + 1) {
            space.frame();
        }
        card::note_memory(6000 << 20, 5152 << 20);
        let compacted = space.compact_step(0).expect("compact over budget");
        if compact_on() {
            assert!(compacted, "compaction must run over budget and skip pinned heap 0 to compact clean heap 1 on first call");
            assert!(space.counts.compacted_tiles.load(Relaxed) >= 2);
            assert_eq!(space.lock().places[&(pinned_addr / GRANULE)], pinned_before, "pinned tile must not move");
            space.mapper.settle();
            for i in [tph, tph + 1] {
                let addr = base + i * GRANULE;
                let want = bytes_of(i as usize + 500, 256);
                let (w, at) = space.place(addr).expect("window");
                assert_eq!(gpu.read_buffer(w, at, 256), want, "compacted granule {i} corrupted");
            }
        } else {
            assert!(!compacted);
        }

        // 3. P0-5: Synchronized `write_zero_u64` across both intra-granule and cross-granule (`GRANULE - 4`) boundaries.
        let zbase = 24u64 << 30;
        space.hold(zbase, 2 * GRANULE).expect("hold zero region");
        let ff = vec![0xFFu8; 2 * GRANULE as usize];
        unsafe { space.write(zbase, ff.as_ptr(), ff.len() as u64) }.expect("fill 0xFF");
        assert!(space.write_zero_u64(zbase + 64));
        assert!(space.write_zero_u64(zbase + GRANULE - 4));
        let (w1, at1) = space.place(zbase + 60).expect("intra");
        assert_eq!(gpu.read_buffer(w1, at1, 16), [0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF]);
        let (w2, at2) = space.place(zbase + GRANULE - 8).expect("cross");
        assert_eq!(gpu.read_buffer(w2, at2, 16), [0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF]);

        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// Wave D2.6 (`D2.6.4`): Over-budget burst mode (`compact_step_with(0, true)`) lifts the `COMPACT_BATCH_OVER` (`16`)
    /// batch cap up to `COMPACT_BURST_BATCH` (`32`) so transient fragmentation bursts drain twice as fast while staying
    /// bit-exact on the GPU.
    #[test]
    fn wave_d26_burst_compaction_lifts_over_budget_batch_cap() {
        struct ResetBudget;
        impl Drop for ResetBudget {
            fn drop(&mut self) {
                card::note_memory(0, 5152 << 20);
            }
        }
        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");
        let _reset = ResetBudget;
        let base = 28u64 << 30;
        let tph = u64::from(tiles_per_heap());
        let (keep_src, keep_dst) = if tph >= 64 { (24, 32) } else { (7, 8) };
        let total = 2 * tph;
        for i in 0..total {
            let addr = base + i * GRANULE;
            space.hold(addr, GRANULE).expect("hold");
            let data = bytes_of(i as usize + 900, 128);
            unsafe { space.write(addr, data.as_ptr(), data.len() as u64) }.expect("write");
        }
        // Leave `keep_src` live granules in heap 0 (24 > COMPACT_BATCH_OVER=16 on 4 MiB heaps; 8 on 1 MiB heaps)
        // and `keep_dst` live granules in heap 1 so all `keep_src` drain in one burst pass.
        for i in keep_src..tph {
            space.let_go(base + i * GRANULE, GRANULE);
        }
        for i in (tph + keep_dst)..total {
            space.let_go(base + i * GRANULE, GRANULE);
        }
        for _ in 0..(FRAMES + 1) {
            space.frame();
        }
        card::note_memory(6000 << 20, 5152 << 20);
        let before = space.counts.compacted_tiles.load(Relaxed);
        let moved = space.compact_step_with(0, true).expect("burst compact");
        if compact_on() {
            assert!(moved);
            let delta = space.counts.compacted_tiles.load(Relaxed) - before;
            assert_eq!(delta, keep_src, "burst mode must relocate all {keep_src} tiles in one pass");
            space.mapper.settle();
            for i in [0u64, keep_src / 2, keep_src - 1] {
                let addr = base + i * GRANULE;
                let want = bytes_of(i as usize + 900, 128);
                let (w, at) = space.place(addr).expect("window");
                assert_eq!(gpu.read_buffer(w, at, 128), want, "burst-compacted granule {i} mismatch");
            }
        } else {
            assert!(!moved);
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// Wave D2.7.1: Verifies `LARP_SPACE_DEALT_NORMAL` is strictly opt-in (default `false` -> `HIGH` dealt heaps)
    /// and that `near()`, `near_kept()`, `back_near()` (`MAXIMUM`) and `dealt_heap()` (`HIGH`) all create, pin,
    /// and round-trip cleanly on the live GPU with zero D3D12-Debug complaints.
    #[test]
    fn wave_d271_dealt_defaults_high_and_near_pins_maximum() {
        assert!(!parse_opt_in_flag(None));
        assert!(!parse_opt_in_flag(Some("0")));
        assert!(!parse_opt_in_flag(Some("off")));
        assert!(!parse_opt_in_flag(Some("false")));
        assert!(parse_opt_in_flag(Some("1")));
        assert!(parse_opt_in_flag(Some("on")));
        assert!(parse_opt_in_flag(Some("TRUE")));
        assert!(parse_opt_in_flag(Some("yes")));

        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");
        let near = space.near(GRANULE).expect("near");
        let kept = space.near_kept(GRANULE).expect("near_kept");
        let reserved = space.reserve_near(GRANULE).expect("reserve_near");
        let backed = space.back_near(&reserved).expect("back_near");
        let dealt = space.dealt_heap().expect("dealt_heap");
        assert_eq!(dealt.bytes, dealt_heap_bytes());

        let pat = [0xD2u8, 0x71, 0xA5, 0x5A];
        for m in [&near, &kept, &backed] {
            assert!(m.short > 0 && m.short < SHORT);
            // SAFETY: mapped CPU-visible buffer valid for `m.bytes >= GRANULE`.
            unsafe { std::ptr::copy_nonoverlapping(pat.as_ptr(), m.cpu as *mut u8, pat.len()) };
            assert_eq!(gpu.read_buffer(&m.resource, 0, 4), pat);
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// Wave D2.7.3: Verifies `SECOND` top tiers fit cleanly within `[128 MiB, SHORT)` and that
    /// `Space::trim_empties()` is non-blocking, honors `min_age` & `keep_spare`, and unmaps excess idle heaps
    /// with zero D3D12-Debug complaints.
    #[test]
    fn wave_d273_trim_empties_respects_age_and_spare_and_second_fits_under_short() {
        assert!(SECOND[0] <= SHORT.saturating_sub(128 << 20), "SECOND[0] must fit within [128 MiB, SHORT)");
        assert!(SECOND.windows(2).all(|w| w[0] > w[1]), "SECOND tiers must be strictly descending");

        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");
        let h_bytes = dealt_heap_bytes();
        let tph = u64::from(tiles_per_heap_for(h_bytes));
        // Bounded allocation of 3 dealt heaps (3 * 4 MiB = 12 MiB) so we can release all 3 and test trimming.
        let base = 32u64 << 30;
        let total_tiles = 3 * tph;
        for i in 0..total_tiles {
            space.hold(base + i * GRANULE, GRANULE).expect("hold");
        }
        for i in 0..total_tiles {
            space.let_go(base + i * GRANULE, GRANULE);
        }
        for _ in 0..(FRAMES + 1) {
            space.frame();
        }
        // Backdate empty entries to 400 ms ago so min_age gating is deterministic.
        let back = Instant::now() - Duration::from_millis(400);
        let empty_before = {
            let mut b = space.lock();
            for entry in &mut b.empty {
                entry.2 = back;
            }
            b.heaps.iter().filter(|t| t.used == 0 && t.heap.is_some() && !t.shows.is_empty()).count()
        };
        assert!(empty_before >= 3, "expected >=3 empty dealt heaps, got {empty_before}");
        // 1. min_age = 500 ms -> 0 freed.
        assert_eq!(space.trim_empties(Duration::from_millis(500), 1), (0, 0));
        // 2. min_age = 200 ms, keep_spare = 2 (on 4 MiB heaps) -> trims excess while preserving 2 spares.
        let (f1, b1) = space.trim_empties(Duration::from_millis(200), 2);
        assert!(f1 >= 1 && b1 >= h_bytes, "expected >=1 heap trimmed, got ({f1}, {b1})");
        // 3. Severe emergency keep_spare = 1 -> trims 1 more spare cleanly.
        let (f2, b2) = space.trim_empties(Duration::from_millis(200), 1);
        assert!(f2 >= 1 && b2 >= h_bytes, "expected >=1 heap trimmed at spare=1, got ({f2}, {b2})");
        // 4. Subsequent call at keep_spare = 1 preserves final warm spare.
        assert_eq!(space.trim_empties(Duration::from_millis(200), 1), (0, 0));
        space.mapper.settle();
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// Wave D2.7.4: Verifies tiered `low_tiles_for()` alignment (`LOW_SHORT == SPARE_SHORT == 16 MiB`,
    /// `LOW_OVER_PHYS == 8 MiB`, `LOW_SEVERE == 4 MiB`) and proves that BOTH `Space::round()` and
    /// `ensure_tiles_for()` recycle fence-retired local-VRAM `gone` heaps with `0` `CreateHeap` (`ahead`/`at_once`)
    /// and exact `counts.heaps` accounting + `0` D3D12-Debug complaints.
    #[test]
    fn wave_d274_recycles_gone_heaps_and_aligns_low_watermarks() {
        assert_eq!(low_tiles_for(false, 0), LOW);
        assert_eq!(low_tiles_for(true, 0), LOW_SHORT);
        assert_eq!(LOW_SHORT, SPARE_SHORT * (HEAP / GRANULE) as usize);
        assert_eq!(low_tiles_for(true, 1 << 20), LOW_OVER_PHYS);
        assert_eq!(low_tiles_for(true, 256 << 20), LOW_SEVERE);

        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");
        let h_bytes = dealt_heap_bytes();
        // Create 1 dealt local-VRAM heap, push it into `b.gone` with fence already completed (`0`), and verify
        // `round(false)` recycles it cleanly instead of destroying & calling `CreateHeap`.
        let h1 = space.dealt_heap().expect("dealt_heap");
        let on_card = h1.on_card;
        let heaps_bytes_before = space.counts.heaps.load(Relaxed);
        {
            let mut b = space.lock();
            b.gone.push_back((0, h1));
        }
        let ahead_before = space.counts.ahead.load(Relaxed);
        let gone_before = space.counts.heaps_gone.load(Relaxed);
        assert!(space.round(false).expect("round"));
        if on_card {
            assert_eq!(space.counts.recycled_heaps.load(Relaxed), 1, "round() must recycle matching gone heap");
            assert_eq!(space.counts.ahead.load(Relaxed), ahead_before, "round() must not call CreateHeap when recycling");
            assert_eq!(space.counts.heaps_gone.load(Relaxed), gone_before, "recycled heap must not count as destroyed");
            assert_eq!(space.counts.heaps.load(Relaxed), heaps_bytes_before, "counts.heaps must stay exact across recycle");
        }

        // Now verify `ensure_tiles_for` recycles a fence-retired `gone` heap without calling `at_once` `CreateHeap`.
        let tph = u64::from(tiles_per_heap_for(h_bytes));
        let base = 36u64 << 30;
        // Fill every free tile in the single dealt heap so the next tile forces `ensure_tiles_for` to need a heap.
        for i in 0..tph {
            space.hold(base + i * GRANULE, GRANULE).expect("fill heap");
        }
        let h2 = space.dealt_heap().expect("dealt_heap 2");
        let on_card2 = h2.on_card;
        {
            let mut b = space.lock();
            b.gone.push_back((0, h2));
        }
        let at_once_before = space.counts.at_once.load(Relaxed);
        let rec_before = space.counts.recycled_heaps.load(Relaxed);
        let pat = [0xD2u8, 0x74, 0xC0, 0xDE];
        let next_addr = base + tph * GRANULE;
        // SAFETY: valid 4-byte stack slice.
        unsafe { space.write(next_addr, pat.as_ptr(), 4) }.expect("write via recycled heap");
        let (w, at) = space.place(next_addr).expect("window");
        assert_eq!(gpu.read_buffer(w, at, 4), pat);
        if on_card2 {
            assert_eq!(space.counts.recycled_heaps.load(Relaxed), rec_before + 1, "ensure_tiles_for must recycle gone heap");
            assert_eq!(space.counts.at_once.load(Relaxed), at_once_before, "ensure_tiles_for must avoid at_once CreateHeap");
        }
        space.mapper.settle();
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn split_window_runs_splits_at_step_boundary() {
        let base = 0x20f0_0000_00u64; // inside window 0x41, near 0x2100_0000_00 (window 0x42)
        let boundary = (base / STEP + 1) * STEP;
        let start = boundary - 2 * GRANULE;

        let single = split_window_runs(start, 0, 2, 7);
        assert_eq!(single.len(), 1);
        assert_eq!((single[0].window, single[0].to, single[0].from, single[0].tiles, single[0].heap), (start / STEP, (PER - 2) as u32, 0, 2, 7));

        let split = split_window_runs(start, 0, 5, 9);
        assert_eq!(split.len(), 2);
        assert_eq!((split[0].window, split[0].to, split[0].from, split[0].tiles, split[0].heap), (start / STEP, (PER - 2) as u32, 0, 2, 9));
        assert_eq!((split[1].window, split[1].to, split[1].from, split[1].tiles, split[1].heap), (boundary / STEP, 0, 2, 3, 9));

        let shifted = split_window_runs(start, 2, 3, 11);
        assert_eq!(shifted.len(), 1);
        assert_eq!((shifted[0].window, shifted[0].to, shifted[0].from, shifted[0].tiles, shifted[0].heap), (boundary / STEP, 0, 0, 3, 11));
    }

    #[test]
    fn ordinary_memory_comes_at_the_address_asked_or_not_at_all() {
        const BYTES: usize = 1 << 20;
        // SAFETY: a plain reservation, which goes again at once.
        let at = unsafe { VirtualAlloc(None, BYTES, MEM_RESERVE, PAGE_NOACCESS) } as usize;
        assert_ne!(at, 0);
        assert!(!ordinary_at(at, BYTES), "somebody has it");
        // SAFETY: the reservation above, with nothing in it.
        unsafe { VirtualFree(at as *mut _, 0, MEM_RELEASE) }.expect("freed");
        assert!(!ordinary_at(at + 4096, BYTES - 4096), "not on 64 KiB: Windows would round it");
        if ordinary_at(at, BYTES) {
            // SAFETY: memory that is this test's now.
            unsafe {
                assert_eq!(((at + BYTES - 8) as *const u64).read_volatile(), 0);
                VirtualFree(at as *mut _, 0, MEM_RELEASE).expect("freed");
            }
        }
    }

    #[test]
    fn space_opt_backed_place_of_any_and_map_groups_match_rollback_path() {
        let Some(gpu) = Gpu::get() else { return };
        let mut space = Space::new(&gpu.device).expect("the space");
        let seam = 8 * STEP;
        // Back tiles right across the step seam so both single-step and cross-seam ranges are tested,
        // plus leave a hole two tiles before the seam.
        space.hold(seam - 4 * GRANULE, GRANULE).unwrap();
        space.hold(seam - 2 * GRANULE, 4 * GRANULE).unwrap();
        let probes = [
            (seam - 4 * GRANULE, 0),
            (seam - 4 * GRANULE, 1),
            (seam - 4 * GRANULE, GRANULE),
            (seam - 4 * GRANULE, 2 * GRANULE),
            (seam - 3 * GRANULE, GRANULE),
            (seam - 2 * GRANULE, 2 * GRANULE),
            (seam - 2 * GRANULE, 4 * GRANULE),
            (seam - 1, 2),
            (seam, 2 * GRANULE),
            (seam + 2 * GRANULE, GRANULE),
            (0, 1),
            (SPAN - 1, 2),
        ];
        for (at, len) in probes {
            space.opt = false;
            let expected = space.backed(at, len);
            space.opt = true;
            assert_eq!(space.backed(at, len), expected, "backed({at:#x}, {len})");
        }
        // `place_of_any` matches on both existing and fresh windows.
        for at in [seam - GRANULE + 16, seam + 32, 11 * STEP + 64] {
            space.opt = true;
            let (r1, o1) = space.place_of_any(at).unwrap();
            let raw1 = (r1.as_raw(), o1);
            space.opt = false;
            let (r2, o2) = space.place_of_any(at).unwrap();
            assert_eq!(raw1, (r2.as_raw(), o2));
        }
        // Multi-group mapping across two distinct windows via `map_groups` writes & reads cleanly.
        let pat_a = [0x11u8, 0x22, 0x33, 0x44];
        let pat_b = [0x55u8, 0x66, 0x77, 0x88];
        space.opt = true;
        // SAFETY: valid 4-byte slices.
        unsafe {
            space.write(seam - GRANULE, pat_a.as_ptr(), 4).unwrap();
            space.write(seam, pat_b.as_ptr(), 4).unwrap();
        }
        let (w1, o1) = space.place(seam - GRANULE).unwrap();
        let (w2, o2) = space.place(seam).unwrap();
        assert_eq!(gpu.read_buffer(w1, o1, 4), pat_a);
        assert_eq!(gpu.read_buffer(w2, o2, 4), pat_b);
        space.mapper.settle();
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn wave_d29_boot_prewarm_and_slack_accounting() {
        // 1. Short-card (6 GB) bounded 256 MiB boot pre-warm target & headroom gate (kill-switch parity).
        assert_eq!(first_heaps_target_for(HEAP, false, true), FIRST_HEAPS);
        assert_eq!(first_heaps_target_for(HEAP, true, true), FIRST_HEAPS_SHORT_BYTES / HEAP);
        assert_eq!(first_heaps_target_for(HEAP, true, false), 0);
        assert!(first_heaps_budget_ok(true, 3_500 << 20, 5_152 << 20, 5_920 << 20));
        assert!(first_heaps_budget_ok(true, 4_896 << 20, 5_152 << 20, 5_920 << 20));
        assert!(!first_heaps_budget_ok(true, 4_897 << 20, 5_152 << 20, 5_920 << 20));
        assert!(!first_heaps_budget_ok(false, 2 << 30, 6 << 30, 8 << 30));
        assert!(first_heaps_budget_ok(false, 2 << 30, 8 << 30, 12 << 30));

        // 2. Live RTX 4050 `space_slack_bytes()` accounting invariant: strictly `<= bytes_on_card()` and drops when tiles back memory.
        let Some(gpu) = Gpu::get() else { return };
        let space = Space::new(&gpu.device).expect("the space");
        assert_eq!(space.space_slack_bytes(), 0);
        let h = space.dealt_heap().expect("dealt heap");
        let h_bytes = h.bytes;
        let on_card = h.on_card;
        {
            let mut b = space.lock();
            Space::deal(&mut b, 0, h);
        }
        if on_card {
            assert_eq!(space.space_slack_bytes(), h_bytes);
        }
        // Permanent structural `heap_maximum()` buffers must NOT inflate dealt `space_slack_bytes()`.
        let _structural = space.heap_maximum(GRANULE).expect("structural heap");
        if on_card {
            assert_eq!(space.space_slack_bytes(), h_bytes);
        }
        space.hold(40u64 << 30, 2 * GRANULE).expect("hold 2 granules");
        if on_card {
            assert_eq!(space.space_slack_bytes(), h_bytes.saturating_sub(2 * GRANULE));
            assert!(space.space_slack_bytes() <= space.bytes_on_card());
        }
        space.mapper.settle();
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }
}
