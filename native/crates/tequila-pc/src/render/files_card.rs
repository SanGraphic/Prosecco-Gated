//! The card's side of the files' textures (`docs/PC_RENDER.md`, "The files' textures"): memory for them, the textures ([`Tex`]), room in which the
//! processor lays their rows out ([`Card::lay`]), and the queue that copies those ([`Worker`]).
//!
//! Nobody writes to such a texture once it can be seen. So it lies in the layout COMMON for good: the copying queue writes it there and every
//! program reads it there, without a barrier. Its memory is a stretch of a heap, in steps of 4 KiB for small textures and of 64 KiB for all
//! others. A stretch is looked for from the first heap on, so that the last ones run empty and can go. When much of the heaps is free and none is
//! empty, the textures of the emptiest move into the others ([`Card::choose`]): a texture is the same one wherever it lies ([`Tex`], [`Made`]).

use std::borrow::Cow;
use std::collections::{BTreeMap, VecDeque};
use std::hash::BuildHasherDefault;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, TryLockError, Weak};
use std::time::{Duration, Instant};

use larp_formats::texture::Layout;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3, IDXGIFactory4};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects};
use windows::core::Interface;

use super::card;
use super::decode::{self, family, members, pc_format, typeless};
use super::fast::Sum;
use super::files_tiles::{self as tiles, Key, Read, Rows};
use super::limit;
use super::slow::{self, On};
use super::space::buffer_desc;
use super::textures::AllocationSizes;
use crate::d3d::err;

/// Sets of our own numbers and addresses, kept while the queue of jobs is locked.
type FastSet<T> = std::collections::HashSet<T, BuildHasherDefault<Sum>>;

/// Textures nobody sees yet get a list of their own when finer levels with at least so many bytes are ahead of them ([`Card::ahead`]).
const AHEAD: u64 = 4 << 20;
/// Places given back to the heaps under one lock.
const GIVEN: usize = 32;
/// Idle L0 staging chunks past `CHUNKS_KEPT` stay for so long after last use (`#155` leak fix under continuous streaming).
const CHUNK_RESTS: Duration = Duration::from_secs(30);

struct Options {
    opt2: bool,
    stream: bool,
    skip_empty: bool,
    batch: bool,
    queue: bool,
    heap_search: bool,
    casts: bool,
    allocation_size: bool,
}

impl Options {
    fn new() -> Self {
        let on = super::dlss_inputs::says;
        Self {
            opt2: super::files::files_opt2(),
            stream: super::files::stream_opt(),
            skip_empty: on("LARP_PC_FILES_CARD_SKIP_EMPTY"),
            batch: on("LARP_PC_FILES_CARD_BATCH"),
            queue: on("LARP_PC_FILES_CARD_QUEUE"),
            heap_search: on("LARP_PC_FILES_CARD_HEAP_SEARCH"),
            casts: on("LARP_PC_FILES_CARD_CASTS"),
            allocation_size: on("LARP_PC_FILES_CARD_ALLOCATION_SIZE"),
        }
    }
}

#[derive(Default)]
struct Heaps {
    all: [Vec<Option<Heap>>; 2],
    /// For requests of at least 1, 2, 4, ... 32 steps, every earlier heap has too short a longest stretch.
    first: [[usize; 6]; 2],
}

impl Heaps {
    fn start(&mut self, kind: usize, bytes: u64) -> usize {
        let class = (bytes / STEP[kind]).ilog2().min(5) as usize;
        let need = STEP[kind] << class;
        let first = &mut self.first[kind][class];
        while let Some(h) = self.all[kind].get(*first) {
            if h.as_ref().is_some_and(|h| h.stretches.longest >= need) {
                break;
            }
            *first += 1;
        }
        *first
    }

    fn available(&mut self, kind: usize, n: usize) {
        self.first[kind].iter_mut().for_each(|first| *first = (*first).min(n));
    }
}

/// Steps in which memory is dealt out: to textures whose finest level is small, and to all others.
const STEP: [u64; 2] = [4 << 10, 64 << 10];
/// Bytes of a heap for either. (A larger texture gets one of its own size.)
const HEAP: [u64; 2] = [4 << 20, 32 << 20];
/// Wave D2.7.4: over-budget large-texture heap granularity (`16 MiB` vs `32 MiB`) when `used > DXGI budget`,
/// halving synchronous WDDM contiguous `CreateHeap` latency and worst-case internal slack during heavy-city surges
/// (textures > `16 MiB` still receive exact `bytes` via `.max(bytes)`).
const HEAP_BIG_OVER: u64 = 16 << 20;

#[inline]
fn heap_cap_for(kind: usize, over_budget: bool, adaptive: bool) -> u64 {
    if kind == 1 && over_budget && adaptive { HEAP_BIG_OVER } else { HEAP[kind] }
}

/// Offloads empty `ID3D12Heap` and idle staging `Chunk` WDDM COM drops off the copy worker and present threads
/// (`LARP_PC_FILES_ASYNC_DROP=0` disables).
fn files_async_drop_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("LARP_PC_FILES_ASYNC_DROP"))
}

enum FilesDropBatch {
    HeapsAndChunks(Vec<ID3D12Heap>, Vec<Arc<Chunk>>),
    Drain(SyncSender<()>),
}

/// Bounded background worker that drops already-empty `ID3D12Heap`s (all placed resources previously destroyed)
/// and unreferenced staging `Chunk`s so WDDM `Deallocate2` never stalls `Worker::tidy()` or `card::look()`.
struct FilesDrops {
    send: SyncSender<FilesDropBatch>,
    worker: std::thread::JoinHandle<()>,
}

impl FilesDrops {
    fn new() -> Option<Self> {
        let (send, receive) = sync_channel(4);
        let work = move || {
            for batch in receive {
                match batch {
                    FilesDropBatch::HeapsAndChunks(heaps, chunks) => drop((heaps, chunks)),
                    FilesDropBatch::Drain(done) => {
                        let _ = done.send(());
                    }
                }
            }
        };
        match std::thread::Builder::new().name("pc-files-drop".into()).spawn(work) {
            Ok(worker) => Some(Self { send, worker }),
            Err(why) => {
                tracing::warn!("PC renderer: cannot release file heaps in the background: {why}");
                None
            }
        }
    }

    fn release(&self, heaps: Vec<ID3D12Heap>, chunks: Vec<Arc<Chunk>>) {
        if heaps.is_empty() && chunks.is_empty() {
            return;
        }
        match self.send.try_send(FilesDropBatch::HeapsAndChunks(heaps, chunks)) {
            Ok(()) => {}
            Err(TrySendError::Full(batch)) => drop(batch),
            Err(TrySendError::Disconnected(batch)) => {
                tracing::warn!("PC renderer: files drop worker stopped, freeing heaps here");
                drop(batch);
            }
        }
    }

    fn drain(&self) {
        let (done, wait) = sync_channel(0);
        if self.send.send(FilesDropBatch::Drain(done)).is_ok() {
            let _ = wait.recv();
        }
    }
}
/// A heap with nothing in it stays so long:
/// - Healthy (`!short`): 5 s
/// - Tight (`short && !over_budget`): 2 s
/// - Over DXGI budget but still within physical VRAM (`5.15–5.92 GiB` steady state): 3.0 s (`KEPT_OVER_STEADY`) so
///   the single warm spare per kind stops CreateHeap/DestroyHeap ping-pong while excess 2nd+ spares still drop at once.
/// - Physical VRAM overflow (`used > physical_vram`): 1.5 s (`KEPT_OVER`).
const KEPT: Duration = Duration::from_secs(5);
const KEPT_SHORT: Duration = Duration::from_secs(2);
const KEPT_OVER: Duration = Duration::from_millis(1500);
/// Wave D2.7.3: tightened from `3.0 s` to `2.0 s` in steady `room..physical` (`5.15–5.92 GiB`) to recover ~50–80 MiB
/// `files_card` packing density (`83% -> ~89%`) for Heavy `5.5–5.85 GiB` scenes while preserving 1 warm spare per kind.
const KEPT_OVER_STEADY: Duration = Duration::from_secs(2);
/// Wave D2.9.2: tighter 1.0 s empty-heap TTL when proactive pre-cliff clamping (`used > headroom_target`) is active,
/// reclaiming ~80–120 MiB of idle `files_card` slab slack BEFORE crossing 5.85 GiB with zero staging stalls.
const KEPT_PROACTIVE_CLAMP: Duration = Duration::from_secs(1);
/// Defrag move budgets per batch: gentle under healthy/tight VRAM, throttled over DXGI budget (`16 / 2 MiB`),
/// and further eased to `(8, 1 MiB)` when FPS is actively strained below target (while within physical emergency
/// margin) so background defrag never competes with live texture uploads or spikes driver threads.
const MOVES_NORMAL: (usize, u64) = (48, 8 << 20);
const MOVES_OVER: (usize, u64) = (16, 2 << 20);
const MOVES_STRAINED: (usize, u64) = (8, 1 << 20);

pub(super) fn adaptive_pace_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("LARP_PC_ADAPTIVE_PACE"))
}

/// `LARP_PC_DEFRAG_PACE_OPT=0` disables off-lock `packs()` preflight defragmentation rehearsal (`4d0edcad`).
fn defrag_preview_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("LARP_PC_DEFRAG_PACE_OPT"))
}

/// `LARP_PC_FILES_DEFRAG_V2=1` opts into aggressive over-budget defrag slack tightening and cross-kind empty drain.
/// Wave D3.3 defaults this OFF after live RTX 4050 A/B testing (`session-1798635174870`) proved D3.1's strict
/// `MOVES_STRAINED` + warm spare retention delivers `+1.96 FPS` (`-8.8 ms p99`) and `-43%` driver thread load.
fn defrag_v2_from(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
}

fn defrag_v2_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| defrag_v2_from(std::env::var("LARP_PC_FILES_DEFRAG_V2").ok().as_deref()))
}

/// Free-slack threshold (`128 MiB`) above which strained over-budget defragmentation uses `MOVES_OVER` (`16, 2 MiB`)
/// instead of `MOVES_STRAINED` (`8, 1 MiB`) while remaining 100% zero-`CreateHeap` (`make_existing()`).
const DEFRAG_SLACK_LIFT_BYTES: u64 = 128 << 20;
/// A heap that is not empty after so long is used again, and left alone for a while.
const STUBBORN: Duration = Duration::from_secs(3);
const REST: Duration = Duration::from_secs(20);
/// The card is short of memory when Windows lets us have less than so much more.
const SHORT: u64 = 768 << 20;
/// Textures beside the card come back when there is room for them and so much more.
const COMFORT: i64 = 512 << 20;
/// Rows are laid out in buffers of so many bytes (L0 system RAM, never capped behind local VRAM `short`).
const CHUNK: u64 = 16 << 20;
const CHUNKS: usize = 16;
/// Buffers for rows that nobody has used for a while go, but for these.
const CHUNKS_KEPT: usize = 2;
/// Bytes of rows the card gets in one go (raised automatically when finer budget exceeds 64 MiB).
const AT_ONCE: u64 = 64 << 20;
const AT_ONCE_FAST: u64 = 128 << 20;
const AT_ONCE_OVER: u64 = 24 << 20;
/// Pipelined copy-list limits (`LARP_COPY_PIPELINE=0` disables): up to 3 in-flight 16 MiB / 64-job batches
/// (`96` when `LARP_PC_STUTTER_GUARD=0`) so urgent texture waiters promote immediately instead of stalling behind one giant list.
const PIPELINE_BYTES: u64 = 16 << 20;
const PIPELINE_JOBS: usize = 96;
const PIPELINE_JOBS_GUARDED: usize = 64;
const PIPELINE_FLIGHTS: usize = 3;

fn pipeline_jobs() -> usize {
    static MAX: OnceLock<usize> = OnceLock::new();
    *MAX.get_or_init(|| if super::dlss_inputs::says("LARP_PC_STUTTER_GUARD") { PIPELINE_JOBS_GUARDED } else { PIPELINE_JOBS })
}

pub(super) fn copy_pipeline_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_COPY_PIPELINE")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}
/// Bytes of rows the card gets in one frame for textures that are shown already and become finer:
/// - Healthy (`!short`): 96 MiB/f for fast-speed crisp world streaming.
/// - Tight (`short && !over_budget`): 48 MiB/f standard rate.
/// - Over DXGI budget (`used > room`): 12 MiB/f for speculative mip upgrades while first-time textures & urgent waiters still upload immediately.
/// Overridable via `LARP_FILES_FINER_MB` (8..=256 MiB).
const FINER_A_FRAME: u64 = 48 << 20;
const FINER_A_FRAME_FAST: u64 = 96 << 20;
const FINER_A_FRAME_OVER: u64 = 12 << 20;
/// Non-starving finer mip-upgrade cap when local VRAM exceeds physical capacity (`8 MiB/f` = 240 MiB/s):
/// Wave D2.9.2 raised from `4 MiB/f` -> `8 MiB/f` and moved trigger from `headroom_target` (5,570 MiB) to
/// `physical` (5,920 MiB) so steady streaming never saturates all 16 staging `Chunk` buffers (`0` waits for room).
const FINER_A_FRAME_CLAMPED: u64 = 8 << 20;
const FINER_PAUSE_HYSTERESIS: u64 = 128 << 20;
const SMALL_VRAM_THRESHOLD: u64 = 12 << 30;

fn finer_asked_mb() -> Option<u64> {
    static ASKED: OnceLock<Option<u64>> = OnceLock::new();
    *ASKED.get_or_init(|| {
        std::env::var("LARP_FILES_FINER_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(|mb| mb.clamp(8, 256))
    })
}

fn at_once_asked_mb() -> Option<u64> {
    static ASKED: OnceLock<Option<u64>> = OnceLock::new();
    *ASKED.get_or_init(|| {
        std::env::var("LARP_FILES_AT_ONCE_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(|mb| mb.clamp(32, 256))
    })
}

fn pace_budgets(short: bool, over_budget: bool, finer_mb: Option<u64>, at_once_mb: Option<u64>) -> (u64, u64) {
    let finer = match finer_mb {
        Some(mb) => mb << 20,
        None if over_budget => FINER_A_FRAME_OVER,
        None if short => FINER_A_FRAME,
        None => FINER_A_FRAME_FAST,
    };
    let at_once = match at_once_mb {
        Some(mb) => mb << 20,
        None if over_budget && finer <= FINER_A_FRAME_OVER => AT_ONCE_OVER,
        None if finer > AT_ONCE => AT_ONCE_FAST.max(finer),
        None => AT_ONCE,
    };
    (finer, at_once)
}

fn update_finer_pause(was_paused: bool, clamp_enabled: bool, local: card::LocalVram) -> bool {
    if !clamp_enabled || local.physical == 0 || local.physical >= SMALL_VRAM_THRESHOLD {
        return false;
    }
    // Wave D2.9.2: only throttle finer mip upgrades to `8 MiB/f` once local VRAM crosses physical capacity (`5,920 MiB`),
    // resuming full `12/48/96 MiB/f` once `128 MiB` below physical (`5,792 MiB`) so steady gameplay has 0 staging stalls.
    if local.used > local.physical {
        true
    } else if was_paused && local.used > local.physical.saturating_sub(FINER_PAUSE_HYSTERESIS) {
        true
    } else {
        false
    }
}

fn pace_budgets_with_pause(
    short: bool,
    over_budget: bool,
    finer_paused: bool,
    finer_mb: Option<u64>,
    at_once_mb: Option<u64>,
) -> (u64, u64) {
    let (finer, at_once) = pace_budgets(short, over_budget, finer_mb, at_once_mb);
    if finer_paused { (finer.min(FINER_A_FRAME_CLAMPED), at_once) } else { (finer, at_once) }
}
/// When none begins for so long, as while the game loads, the next frame is taken to have begun.
const FRAME_MOST: Duration = Duration::from_millis(250);
/// Where the card wants a level's rows to begin.
const PLACEMENT: u64 = D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT as u64;
const PITCH: u32 = D3D12_TEXTURE_DATA_PITCH_ALIGNMENT;
/// How long the worker sleeps when there is nothing to do, and how often it tidies up.
const NAP: Duration = Duration::from_millis(100);
const TIDY: Duration = Duration::from_millis(250);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What nobody has of a heap, in stretches that do not touch.
#[derive(Clone, Default)]
pub(super) struct Stretches {
    free: BTreeMap<u64, u64>,
    longest: u64,
}

impl Stretches {
    pub(super) fn of(bytes: u64) -> Stretches {
        Stretches { free: BTreeMap::from([(0, bytes)]), longest: bytes }
    }

    /// The shortest one that is long enough, or its beginning.
    pub(super) fn take(&mut self, bytes: u64) -> Option<u64> {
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

    pub(super) fn give(&mut self, at: u64, bytes: u64) {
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

/// Whether a heap of `heap` bytes is to become empty for want of room: one on the card (`Some(false)`), or one beside it, for there is room again
/// (`Some(true)`). `left`: see [`Card::left`].
fn turns(wanted: bool, left: i64, heap: u64) -> Option<bool> {
    if left == i64::MAX {
        None
    } else if left >= COMFORT + heap as i64 {
        Some(true)
    } else {
        (wanted && left < 0).then_some(false)
    }
}

struct Heap {
    heap: ID3D12Heap,
    bytes: u64,
    used: u64,
    stretches: Stretches,
    /// What lies in it, by where it begins.
    of: BTreeMap<u64, Weak<Tex>>,
    /// Nobody has anything of it since then.
    empty: Option<Instant>,
    /// It is to become empty, since then: nothing new goes into it.
    closing: Option<Instant>,
    /// That came to nothing, then.
    rests: Option<Instant>,
    /// It is ordinary memory, which the card reads over the bus ([`limit`]).
    beside: bool,
    /// Creation timestamp for ABA validation across off-lock compaction preview.
    born: Instant,
}

// Keep a pressure-time placement preview bounded. The real moves still check the current holes.
const PLAN_HEAPS: usize = 1024;
const PLAN_HOLES: usize = 1024;
const PLAN_PLACES: usize = 128;
const PLAN_SOURCES: usize = 4;

struct CompactSource {
    index: usize,
    born: Instant,
    used: u64,
    places: Option<Vec<(u64, u64)>>,
}

impl Heap {
    /// Occupied spans end where the next occupied or free span starts. Their sizes already include D3D12 alignment.
    fn places(&self) -> Vec<(u64, u64)> {
        self.of
            .keys()
            .copied()
            .map(|at| {
                let next = self.of.range((std::ops::Bound::Excluded(at), std::ops::Bound::Unbounded)).next().map(|(&n, _)| n);
                let free = self.stretches.free.range(at..).next().map(|(&n, _)| n);
                let end = next.into_iter().chain(free).min().unwrap_or(self.bytes);
                (at, end - at)
            })
            .collect()
    }
}

/// Rehearse the same first-heap, shortest-stretch placement as `Card::take_with` for an existing-heaps-only move.
fn packs(holes: &[Option<Stretches>], source: usize, places: &[(u64, u64)]) -> bool {
    let mut holes = holes.to_vec();
    holes[source] = None;
    places.iter().all(|&(_, bytes)| holes.iter_mut().flatten().any(|h| h.take(bytes).is_some()))
}

/// A stretch of a heap: of which kind and number, where, and how long.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    kind: usize,
    heap: usize,
    at: u64,
    bytes: u64,
}

/// Where a texture lies. Its memory goes back when the last who holds this lets go: whoever shows the resource, or has it in a list, does.
pub(super) struct Made {
    card: Arc<Card>,
    pub(super) resource: ID3D12Resource,
    place: Place,
}

impl Drop for Made {
    fn drop(&mut self) {
        // (Letting go of many takes a while: the worker does, the resource first.)
        lock(&self.card.graves).push((self.resource.clone(), self.place));
    }
}

enum Stand {
    New,
    There(Arc<Made>),
    /// The card would not.
    Failed,
}

/// A texture of the files' on the card, with the levels from one on.
pub(super) struct Tex {
    me: Weak<Tex>,
    card: Arc<Card>,
    desc: D3D12_RESOURCE_DESC1,
    casts: Cow<'static, [DXGI_FORMAT]>,
    /// Bytes of its finest level.
    finest: u64,
    /// The file's level that is its first one, the first of the file's that is filled, and how many it has.
    pub(super) base: u32,
    pub(super) held: u32,
    pub(super) levels: u32,
    made: Mutex<Stand>,
    /// Zero until creation finishes, then the allocation size plus one (one on failure).
    allocation: AtomicU64,
    /// The copy worker has recorded this texture's producer in queue order.
    copied: AtomicBool,
    /// Handles that have shown it. (Some do not any more.)
    pub(super) by: Mutex<Vec<u64>>,
}

fn cast_formats(format: u32, shared: bool) -> Cow<'static, [DXGI_FORMAT]> {
    static FORMATS: [OnceLock<Vec<DXGI_FORMAT>>; 100] = [const { OnceLock::new() }; 100];
    let build = || if typeless(format) { Vec::new() } else { members(format).filter(|&m| m != format).map(|m| DXGI_FORMAT(m as i32)).collect() };
    if shared && let Some(entry) = FORMATS.get(format as usize) {
        Cow::Borrowed(entry.get_or_init(build))
    } else {
        Cow::Owned(build())
    }
}

impl Tex {
    /// For the levels of `key` from `first` on. The card is asked for it when somebody needs it.
    pub(super) fn new(card: &Arc<Card>, key: &Key, layout: &Layout, first: u32) -> Arc<Tex> {
        let l = &layout.desc;
        let held = first.min(l.mips - 1);
        let top = |n: u32| (n >> held).max(1);
        // (Some cards want whole blocks in the first level.)
        let broken = l.block > 1 && (!top(l.width).is_multiple_of(l.block) || !top(l.height).is_multiple_of(l.block));
        let base = if broken && !card.broken_blocks { 0 } else { held };
        let format = pc_format(key[8]);
        let casts = cast_formats(format, card.options.casts);
        let depth = if tiles::volume(layout) { (l.depth >> base).max(1) } else { l.depth.max(1) };
        let desc = D3D12_RESOURCE_DESC1 {
            Dimension: D3D12_RESOURCE_DIMENSION(key[0] as i32),
            Width: u64::from((l.width >> base).max(1)),
            Height: (l.height >> base).max(1),
            DepthOrArraySize: depth as u16,
            MipLevels: (l.mips - base) as u16,
            Format: DXGI_FORMAT(format as i32),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            ..Default::default()
        };
        let finest = Rows::of(layout, base, 1).bytes();
        Arc::new_cyclic(|me| Tex {
            me: me.clone(),
            card: card.clone(),
            desc,
            casts,
            finest,
            base,
            held,
            levels: l.mips - base,
            made: Mutex::new(Stand::New),
            allocation: AtomicU64::new(0),
            copied: AtomicBool::new(false),
            by: Mutex::default(),
        })
    }

    /// Where it lies now; it is made if it was not. `None`: the card would not.
    pub(super) fn there(&self) -> Option<Arc<Made>> {
        let mut made = lock(&self.made);
        if let Stand::New = *made {
            *made = self.make().map_or(Stand::Failed, Stand::There);
            if self.card.options.allocation_size {
                let size = if let Stand::There(m) = &*made { m.place.bytes } else { 0 };
                self.allocation.store(size + 1, Relaxed);
            }
        }
        if let Stand::There(m) = &*made { Some(m.clone()) } else { None }
    }

    pub(super) fn failed(&self) -> bool {
        matches!(*lock(&self.made), Stand::Failed)
    }

    fn copied(&self) -> Option<Arc<Made>> {
        self.copied.load(Relaxed).then(|| self.there()).flatten()
    }

    /// The producer never reached the copy queue. Alias jobs must leave
    /// existing copies alone when their own recording fails.
    pub(super) fn invalidate(&self) {
        self.copied.store(false, Relaxed);
        if self.card.options.allocation_size {
            self.allocation.store(1, Relaxed);
        }
        let previous = std::mem::replace(&mut *lock(&self.made), Stand::Failed);
        drop(previous);
    }

    /// Bytes of its memory (0 while it has none).
    pub(super) fn bytes(&self) -> u64 {
        self.allocated().unwrap_or(0)
    }

    /// None while still waiting for the worker. A failed allocation is final and occupies no bytes.
    pub(super) fn allocated(&self) -> Option<u64> {
        if self.card.options.allocation_size {
            return self.allocation.load(Relaxed).checked_sub(1);
        }
        match &*lock(&self.made) {
            Stand::New => None,
            Stand::Failed => Some(0),
            Stand::There(m) => Some(m.place.bytes),
        }
    }

    fn make(&self) -> Option<Arc<Made>> {
        self.make_inner(true)
    }

    /// Places this texture ONLY into an existing non-closing heap (Wave D2.7.4 defrag path: never calls `CreateHeap`).
    fn make_existing(&self) -> Option<Arc<Made>> {
        self.make_inner(false)
    }

    fn make_inner(&self, allow_grow: bool) -> Option<Arc<Made>> {
        let began = Instant::now();
        let made = match self.placed_with(allow_grow) {
            Ok(Some(m)) => Some(m),
            Ok(None) => return None,
            Err(why) => {
                self.card.failed(&format!("a texture of a file's: {why}"));
                None
            }
        };
        let c = &self.card.counts;
        c.making.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        slow::spent(On::Making, began.elapsed());
        if let Some(m) = &made {
            c.made.fetch_add(1, Relaxed);
            c.alive.fetch_add(1, Relaxed);
            c.alive_bytes.fetch_add(m.place.bytes, Relaxed);
        }
        made.map(Arc::new)
    }

    fn placed_with(&self, allow_grow: bool) -> Result<Option<Made>, String> {
        let device = &self.card.device;
        let ask = |alignment: u64| {
            let desc = D3D12_RESOURCE_DESC1 { Alignment: alignment, ..self.desc };
            (self.card.sizes.of(device, &desc), desc)
        };
        let small = (self.finest <= STEP[1]).then(|| ask(STEP[0])).filter(|(i, _)| i.Alignment == STEP[0] && i.SizeInBytes < HEAP[0]);
        let kind = usize::from(small.is_none());
        let (info, desc) = small.unwrap_or_else(|| ask(0));
        if info.SizeInBytes == u64::MAX {
            return Err(format!("{:?}: no texture of a card's", self.desc));
        }
        let Some((heap, place)) = self.card.take_with(kind, info.SizeInBytes, &self.me, allow_grow)? else {
            return Ok(None);
        };
        let mut made: Option<ID3D12Resource> = None;
        let casts = (!self.casts.is_empty()).then_some(&self.casts[..]);
        // SAFETY: a stretch of a heap of ours that nobody else has; the description and the list live for the call.
        let created = unsafe { device.CreatePlacedResource2(&heap, place.at, &desc, D3D12_BARRIER_LAYOUT_COMMON, None, casts, &mut made) };
        match (created, made) {
            (Ok(()), Some(resource)) => Ok(Some(Made { card: self.card.clone(), resource, place })),
            (created, _) => {
                self.card.give(place);
                Err(format!("{:?}: {created:?}", self.desc))
            }
        }
    }

    /// The number the card has for a level (the file's) of a slice.
    fn part(&self, level: u32, slice: u32) -> Option<u32> {
        let own = level.checked_sub(self.base).filter(|&l| l < self.levels)?;
        let slices = if self.desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D { 1 } else { u32::from(self.desc.DepthOrArraySize) };
        (slice < slices).then_some(own + slice * self.levels)
    }

    /// A view's words (`None`: of all there is) with the levels as this texture has them. `None`: the card has no such view of it.
    pub(super) fn view(&self, words: Option<&[u32; 10]>) -> Option<[u32; 10]> {
        let (dimension, depth) = (self.desc.Dimension, u32::from(self.desc.DepthOrArraySize));
        let volume = dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D;
        let own = self.desc.Format.0 as u32;
        let mut w = words.copied().unwrap_or_else(|| {
            let mut w = [0u32; 10];
            (w[2], w[5]) = (D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING, u32::MAX);
            w[1] = match dimension {
                D3D12_RESOURCE_DIMENSION_TEXTURE1D => 2,
                D3D12_RESOURCE_DIMENSION_TEXTURE3D => 8,
                _ => 4,
            };
            if depth > 1 && !volume {
                (w[1], w[7]) = (w[1] + 1, depth);
            }
            w
        });
        // (A view with other dimensions than the texture's takes the card down.)
        let clamp = match (dimension, w[1]) {
            (D3D12_RESOURCE_DIMENSION_TEXTURE1D, 2) | (D3D12_RESOURCE_DIMENSION_TEXTURE3D, 8) => 6,
            (D3D12_RESOURCE_DIMENSION_TEXTURE1D, 3) => 8,
            (D3D12_RESOURCE_DIMENSION_TEXTURE2D, 4) => 7,
            (D3D12_RESOURCE_DIMENSION_TEXTURE2D, 5) => 9,
            (D3D12_RESOURCE_DIMENSION_TEXTURE2D, 9) if depth >= 6 => 6,
            (D3D12_RESOURCE_DIMENSION_TEXTURE2D, 10) if depth >= 6 => 8,
            _ => return None,
        };
        let asked = match pc_format(w[0]) {
            0 => own,
            f => f,
        };
        w[0] = (!typeless(asked) && family(asked) == family(own)).then_some(asked)?;
        let (first, count) = (w[4], w[5]);
        let begin = first.max(self.held).saturating_sub(self.base).min(self.levels - 1);
        if count != u32::MAX {
            w[5] = first.saturating_add(count).saturating_sub(self.base).saturating_sub(begin).clamp(1, self.levels - begin);
        }
        w[4] = begin;
        w[clamp] = (f32::from_bits(w[clamp]) - self.base as f32).max(0.0).to_bits();
        decode::part(&w, false, self.levels, depth, volume)?;
        Some(w)
    }
}

/// A buffer rows are laid out in: ordinary memory the card can read.
struct Chunk {
    resource: ID3D12Resource,
    cpu: usize,
    bytes: u64,
    /// When rows were begun in it last.
    taken: Mutex<Instant>,
}

#[derive(Default)]
struct Room {
    /// Each L0 staging chunk alongside its own last-use timestamp so idle chunks past `CHUNKS_KEPT` reclaim even during continuous driving.
    all: Vec<(Arc<Chunk>, Instant)>,
    /// The one rows are laid out in just now, and how much of it is taken.
    now: Option<(Arc<Chunk>, u64)>,
    used: Option<Instant>,
}

/// Rows for some levels and slices of a texture, kept until the card has copied them.
pub(super) struct Upload {
    chunk: Arc<Chunk>,
    parts: Vec<(u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)>,
    bytes: u64,
}

/// A texture to be filled, for a handle that shows it when it is.
pub(super) struct Job {
    pub(super) alias: bool,
    pub(super) whole: bool,
    pub(super) handle: u64,
    pub(super) into: Arc<Tex>,
    pub(super) uploads: Vec<Upload>,
    /// Levels it has in common with an older one: that, and the parts (its, ours).
    pub(super) kept: Option<(Arc<Tex>, Vec<(u32, u32)>)>,
    /// When its first bytes were there.
    pub(super) since: Instant,
}

impl Job {
    fn cache_hit(&self) -> bool {
        self.alias && self.uploads.is_empty() && self.kept.is_none()
    }

    fn bytes(&self) -> u64 {
        self.uploads.iter().map(|u| u.bytes).sum()
    }
}

struct Event(HANDLE);
// SAFETY: an event's handle, which any thread may use.
unsafe impl Send for Event {}
// SAFETY: as above.
unsafe impl Sync for Event {}

impl Event {
    fn new() -> Result<Event, String> {
        // SAFETY: a plain creation.
        unsafe { CreateEventW(None, false, false, None) }.map(Event).map_err(err("an event"))
    }
}

#[derive(Default)]
pub(super) struct Counts {
    made: AtomicU64,
    /// Microseconds.
    making: AtomicU64,
    failed: AtomicU32,
    alive: AtomicU64,
    alive_bytes: AtomicU64,
    lists: AtomicU64,
    skipped_lists: AtomicU64,
    batched: AtomicU64,
    ahead: AtomicU64,
    uploaded: AtomicU64,
    parts: AtomicU64,
    parts_kept: AtomicU64,
    /// Times somebody had to wait for room to lay rows out in.
    waits: AtomicU64,
    read_back: AtomicU64,
    /// Textures that moved, their bytes, and heaps that were to become empty: did, did not.
    moved: AtomicU64,
    moved_bytes: AtomicU64,
    emptied: AtomicU64,
    stubborn: AtomicU64,
}

/// See the module.
static THE_FILES: OnceLock<Weak<Card>> = OnceLock::new();

/// The files' heaps with nothing in them go back to the card at once: memory was refused to somebody.
pub(super) fn empties() {
    if let Some(card) = THE_FILES.get().and_then(Weak::upgrade) {
        card.empties();
    }
}

/// Non-blocking selective empty-heap trim for adaptive `card::SpillGuard`: drops only heaps empty for at least
/// `min_age` while preserving up to `keep_spare_per_kind` warm spare empty heaps per kind (eliminating `0 ms`
/// CreateHeap/DestroyHeap ping-pong) and returns `(heaps_freed, bytes_freed)` for closed-loop feedback.
pub(super) fn trim_empties(min_age: Duration, keep_spare_per_kind: usize) -> (u32, u64) {
    THE_FILES
        .get()
        .and_then(Weak::upgrade)
        .map_or((0, 0), |card| card.trim_empties(min_age, keep_spare_per_kind))
}

pub(super) struct Card {
    options: Options,
    device: ID3D12Device10,
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    /// The fence's last value. (Held while a list is sent: the values go up in the lists' order.)
    sent: Mutex<u64>,
    /// Textures in blocks may begin with a level that ends within one.
    broken_blocks: bool,
    sizes: AllocationSizes,
    heaps: Mutex<Heaps>,
    /// Serialize heap misses without keeping unrelated placements, frees or budget snapshots behind CreateHeap.
    grow: Mutex<()>,
    graves: Mutex<Vec<(ID3D12Resource, Place)>>,
    /// Textures that are to lie elsewhere.
    moves: Mutex<VecDeque<Weak<Tex>>>,
    /// Windows lets us have little more than we have.
    short: AtomicBool,
    /// Local VRAM usage currently exceeds the DXGI budget (`used > room`).
    over_budget: AtomicBool,
    /// Proactive pre-cliff gate pausing speculative `finer` mip-upgrade promotions while preserving `base` loads.
    finer_paused: AtomicBool,
    /// Cached excess bytes past the DXGI budget (`used.saturating_sub(room)`).
    over_budget_bytes: AtomicU64,
    /// What is left until textures go beside the card ([`limit::left`]), less what was made since that was looked at.
    left: AtomicI64,
    room: Mutex<Room>,
    /// Whoever makes another staging buffer for rows.
    widen: Mutex<()>,
    jobs: Mutex<Jobs>,
    pipeline: bool,
    waited: Mutex<u32>,
    /// How many frames began.
    frames: AtomicU64,
    /// Handles somebody waits for ([`Card::hurry`]).
    hurried: Mutex<Vec<u64>>,
    /// Set when there is something to do; set when the card has come so far.
    woken: [Event; 2],
    adapter: Option<IDXGIAdapter3>,
    failures: Mutex<Vec<String>>,
    drops: Option<FilesDrops>,
    pub(super) counts: Counts,
}

impl Drop for Card {
    fn drop(&mut self) {
        let sent = *lock(&self.sent);
        if sent > 0 {
            // SAFETY: our fence; without an event the call returns when it has come so far.
            let _ = unsafe { self.fence.SetEventOnCompletion(sent, HANDLE::default()) };
        }
        if let Some(drops) = self.drops.take() {
            // Close the sole producer and wait for queued empty heaps / staging chunks to finish dropping
            // strictly before `self.device` drops.
            drop(drops.send);
            if drops.worker.join().is_err() {
                tracing::warn!("PC renderer: files drop worker panicked");
            }
        }
    }
}

impl Card {
    pub(super) fn new(device: &ID3D12Device) -> Result<Arc<Card>, String> {
        Self::with_pipeline(device, copy_pipeline_on())
    }

    fn with_pipeline(device: &ID3D12Device, pipeline: bool) -> Result<Arc<Card>, String> {
        // SAFETY: plain creations and queries.
        unsafe {
            let desc = D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COPY, ..Default::default() };
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&desc).map_err(err("the files' queue"))?;
            let mut o = D3D12_FEATURE_DATA_D3D12_OPTIONS8::default();
            let asked = device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS8, (&raw mut o).cast(), size_of_val(&o) as u32);
            let adapter = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0)).and_then(|f| f.EnumAdapterByLuid(device.GetAdapterLuid())).ok();
            let card = Arc::new(Card {
                options: Options::new(),
                queue,
                fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE).map_err(err("the files' fence"))?,
                sent: Mutex::new(0),
                broken_blocks: asked.is_ok() && o.UnalignedBlockTexturesSupported.as_bool(),
                sizes: AllocationSizes::default(),
                heaps: Mutex::default(),
                grow: Mutex::default(),
                graves: Mutex::default(),
                moves: Mutex::default(),
                short: AtomicBool::new(false),
                over_budget: AtomicBool::new(false),
                finer_paused: AtomicBool::new(false),
                over_budget_bytes: AtomicU64::new(0),
                left: AtomicI64::new(i64::MAX),
                room: Mutex::default(),
                widen: Mutex::default(),
                jobs: Mutex::default(),
                pipeline,
                waited: Mutex::default(),
                frames: AtomicU64::new(0),
                hurried: Mutex::default(),
                woken: [Event::new()?, Event::new()?],
                adapter,
                failures: Mutex::default(),
                drops: if files_async_drop_on() { FilesDrops::new() } else { None },
                counts: Counts::default(),
                device: device.cast().map_err(err("the device is no ID3D12Device10"))?,
            });
            let (finer_ok, at_once_ok) = pace_budgets(false, false, finer_asked_mb(), at_once_asked_mb());
            let (finer_short, _) = pace_budgets(true, false, finer_asked_mb(), at_once_asked_mb());
            let (finer_over, _) = pace_budgets(true, true, finer_asked_mb(), at_once_asked_mb());
            let batch_mb = if pipeline { PIPELINE_BYTES >> 20 } else { at_once_ok >> 20 };
            tracing::info!(
                finer_mb = finer_ok >> 20,
                finer_short_mb = finer_short >> 20,
                finer_over_mb = finer_over >> 20,
                batch_mb,
                copy_pipeline = pipeline,
                "PC renderer: files streaming pace"
            );
            let _ = THE_FILES.set(Arc::downgrade(&card));
            Ok(card)
        }
    }

    /// Counts what the card would not do, and says the first few.
    fn failed(&self, why: &str) {
        self.counts.failed.fetch_add(1, Relaxed);
        let mut all = lock(&self.failures);
        if all.len() < 12 && !all.iter().any(|w| w == why) {
            tracing::warn!(why, "PC renderer: a file's texture");
            all.push(why.to_owned());
        }
    }

    fn release_async(&self, gone: Vec<Heap>, chunks: Vec<Arc<Chunk>>) {
        if gone.is_empty() && chunks.is_empty() {
            return;
        }
        // Extract only `ID3D12Heap` COM handles (dropping `Heap.of` immediately on caller so no `Weak<Tex>`
        // or `Card` references ever enter the drop worker).
        let heaps: Vec<ID3D12Heap> = gone.into_iter().map(|h| h.heap).collect();
        if let Some(drops) = &self.drops {
            drops.release(heaps, chunks);
        } else {
            drop((heaps, chunks));
        }
    }

    fn drain_drops(&self) {
        if let Some(drops) = &self.drops {
            drops.drain();
        }
    }

    /// A stretch of a heap of this kind for a texture, and the heap.
    /// When `allow_grow` is `false` (defrag), searches only existing non-closing heaps and never calls `CreateHeap`.
    fn take_with(&self, kind: usize, bytes: u64, of: &Weak<Tex>, allow_grow: bool) -> Result<Option<(ID3D12Heap, Place)>, String> {
        let bytes = bytes.max(1).next_multiple_of(STEP[kind]);
        let local = card::local_vram_snapshot();
        let proactive_clamp = crate::system::pool_size::stream_clamp_enabled()
            && local.headroom_target > 0
            && local.used > local.headroom_target;
        let over_budget = self.over_budget.load(Relaxed) || card::over_budget_bytes() > 0 || proactive_clamp;
        let size = heap_cap_for(kind, over_budget, adaptive_pace_on()).max(bytes);
        let mut growing = None;
        let (mut held, full) = loop {
            let mut heaps = lock(&self.heaps);
            let first = if self.options.heap_search { heaps.start(kind, bytes) } else { 0 };
            // (What is free on the card costs nothing more. What is beside it is for when no more is to be had there.)
            let full = limit::beside() && self.left.load(Relaxed) < size as i64;
            for beside in [false, true].into_iter().take(1 + usize::from(full)) {
                for (n, h) in heaps.all[kind].iter_mut().enumerate().skip(first) {
                    if let Some(h) = h
                        && h.beside == beside
                        && h.closing.is_none()
                        && let Some(at) = h.stretches.take(bytes)
                    {
                        h.empty = None;
                        h.used += bytes;
                        h.of.insert(at, of.clone());
                        return Ok(Some((h.heap.clone(), Place { kind, heap: n, at, bytes })));
                    }
                }
            }
            if !allow_grow {
                return Ok(None);
            }
            if !self.options.stream {
                break (Some(heaps), full);
            }
            if growing.is_some() {
                break (None, full);
            }
            // Never wait for the creator under heaps. Search again after it publishes its new holes.
            drop(heaps);
            growing = Some(lock(&self.grow));
        };
        // Wave D3.2 (`P5`): above physical VRAM (`> 5,920 MiB`), proactively release any empty heaps across ALL
        // heap kinds off-lock BEFORE calling `CreateHeap` so WDDM immediately regains physical pages instead of
        // hitting a 25-42 ms paging stall during `making textures`.
        if self.options.stream && defrag_v2_on() && card::physical_overflow_bytes() > 0 {
            let gone: Vec<_> = {
                let mut heaps = lock(&self.heaps);
                heaps
                    .all
                    .iter_mut()
                    .flatten()
                    .filter_map(|h| h.take_if(|h| h.empty.is_some()))
                    .collect()
            };
            if !gone.is_empty() {
                drop(gone);
                self.drain_drops();
            }
        }
        let make = |properties: D3D12_HEAP_PROPERTIES| {
            let desc = D3D12_HEAP_DESC {
                SizeInBytes: size,
                Properties: properties,
                Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES | D3D12_HEAP_FLAG_CREATE_NOT_ZEROED,
                ..Default::default()
            };
            let mut heap: Option<ID3D12Heap> = None;
            // SAFETY: a plain creation.
            unsafe { self.device.CreateHeap(&desc, &mut heap) }.map(|()| heap)
        };
        let ordinary = (full && limit::ordinary_has(size)).then(|| make(limit::ordinary()).ok().flatten()).flatten();
        let beside = ordinary.is_some();
        let heap = match ordinary {
            Some(heap) => Some(heap),
            None => {
                let of_the_card = || make(D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() });
                let heap = card::again(of_the_card, || {
                    let gone: Vec<_> = held
                        .get_or_insert_with(|| lock(&self.heaps))
                        .all
                        .iter_mut()
                        .flatten()
                        .filter_map(|h| h.take_if(|h| h.empty.is_some()))
                        .collect();
                    if self.options.stream {
                        drop(held.take());
                    }
                    drop(gone);
                    self.drain_drops();
                });
                let heap = heap.map_err(err("a heap for textures"))?;
                self.left.fetch_sub(size as i64, Relaxed);
                heap
            }
        };
        let heap = heap.ok_or("no heap for textures")?;
        if !beside
            && let Ok(base) = self.device.cast::<ID3D12Device>()
        {
            // Wave D2.5.3: streamed world texture heaps are explicitly LOW residency priority so WDDM evicts
            // only the coldest streamed textures during transient >5.15 GiB spikes — NEVER hot HIGH RT/DS
            // render targets or MAXIMUM frame-data/BVH heaps.
            card::low_priority(&base, &heap);
        }
        let mut stretches = Stretches::of(size);
        let at = stretches.take(bytes).ok_or("a heap too short")?;
        let of = BTreeMap::from([(at, of.clone())]);
        let new = Some(Heap {
            heap: heap.clone(),
            bytes: size,
            used: bytes,
            stretches,
            of,
            empty: None,
            closing: None,
            rests: None,
            beside,
            born: Instant::now(),
        });
        let mut heaps = held.unwrap_or_else(|| lock(&self.heaps));
        let n = match heaps.all[kind].iter().position(Option::is_none) {
            Some(n) => {
                heaps.all[kind][n] = new;
                n
            }
            None => {
                heaps.all[kind].push(new);
                heaps.all[kind].len() - 1
            }
        };
        if self.options.heap_search {
            heaps.available(kind, n);
        }
        Ok(Some((heap, Place { kind, heap: n, at, bytes })))
    }

    fn empties(&self) {
        // (Whoever has them now may be the one that waits for memory.)
        let Ok(mut heaps) = self.heaps.try_lock() else { return };
        let gone: Vec<_> = heaps.all.iter_mut().flatten().filter_map(|h| h.take_if(|h| h.empty.is_some())).collect();
        drop(heaps);
        drop(gone);
        self.drain_drops();
    }

    fn trim_empties(&self, min_age: Duration, keep_spare_per_kind: usize) -> (u32, u64) {
        let Ok(mut heaps) = self.heaps.try_lock() else { return (0, 0) };
        let mut gone = Vec::new();
        let mut freed_bytes = 0u64;
        for kind_heaps in heaps.all.iter_mut() {
            let mut kept = 0usize;
            for slot in kind_heaps.iter_mut() {
                if let Some(inner) = slot.as_ref()
                    && let Some(since) = inner.empty
                {
                    if inner.closing.is_none() && (since.elapsed() < min_age || kept < keep_spare_per_kind) {
                        kept += 1;
                        continue;
                    }
                    if let Some(h) = slot.take() {
                        freed_bytes += h.bytes;
                        gone.push(h);
                    }
                }
            }
        }
        let freed_count = gone.len() as u32;
        drop(heaps);
        self.release_async(gone, Vec::new());
        (freed_count, freed_bytes)
    }

    fn give(&self, p: Place) {
        self.give_into(&mut lock(&self.heaps), p);
    }

    fn give_into(&self, heaps: &mut Heaps, p: Place) {
        if let Some(Some(h)) = heaps.all[p.kind].get_mut(p.heap) {
            h.stretches.give(p.at, p.bytes);
            h.of.remove(&p.at);
            h.used -= p.bytes;
            if h.used == 0 {
                h.empty = Some(Instant::now());
            }
            if self.options.heap_search {
                heaps.available(p.kind, p.heap);
            }
        }
    }

    /// Chooses the emptiest heap of either kind to become empty, if much of the heaps is free and the others have room for what is in it. Then all of
    /// its textures are to move. Preflights placement off-lock via `packs()` (`4d0edcad`) so impossible moves never stall streaming for `STUBBORN` seconds.
    fn choose(&self) {
        let short = self.short.load(Relaxed);
        let preview = defrag_preview_on();
        let mut moves = Vec::new();
        let mut unclosed = Vec::new();
        for kind in 0..HEAP.len() {
            let mut held = lock(&self.heaps);
            let heaps = &mut held.all[kind];
            let (mut all, mut free, mut closing) = (0, 0, 0);
            for (heap_idx, slot) in heaps.iter_mut().enumerate() {
                let Some(h) = slot else { continue };
                if h.closing.is_some_and(|c| c.elapsed() >= STUBBORN) {
                    (h.closing, h.rests) = (None, Some(Instant::now()));
                    self.counts.stubborn.fetch_add(1, Relaxed);
                    unclosed.push((kind, heap_idx));
                }
                closing += usize::from(h.closing.is_some());
                if !h.beside {
                    all += h.bytes;
                    free += if h.closing.is_none() { h.bytes - h.used } else { 0 };
                }
            }
            let rested = |h: &Heap| h.closing.is_none() && h.used > 0 && h.rests.is_none_or(|r| r.elapsed() >= REST);
            if closing == 0
                && let Some(from) = turns(limit::beside(), self.left.load(Relaxed), HEAP[kind])
                && (from || limit::ordinary_has(HEAP[kind]))
                && let Some(h) = heaps.iter_mut().flatten().filter(|h| h.beside == from && rested(h) && h.bytes == HEAP[kind]).min_by_key(|h| h.used)
            {
                h.closing = Some(Instant::now());
                moves.extend(h.of.values().cloned());
                continue;
            }
            let over_bytes = self.over_budget_bytes.load(Relaxed).max(card::over_budget_bytes());
            let over_budget = self.over_budget.load(Relaxed) || over_bytes > 0;
            // Over DXGI budget, close at most 1 heap per kind at a time so background defrag never doubles concurrent
            // `CreatePlacedResource` stalls against live texture streaming.
            let max_closing = if over_budget { 1 } else if short { 2 } else { 1 };
            let min_free = choose_min_free_v2(heap_cap_for(kind, over_budget, adaptive_pace_on()), all, short, over_budget, defrag_v2_on());
            if closing >= max_closing || free < min_free {
                continue;
            }
            // (Some is lost where the others have it in short stretches.)
            let fits = |h: &Heap| h.used <= h.bytes / 4 * 3 && h.used + h.used / 4 <= free.saturating_sub(h.bytes - h.used);
            let available = |h: &Heap| !h.beside && h.closing.is_none();
            let hole_count: usize = heaps.iter().flatten().filter(|h| available(h)).map(|h| h.stretches.free.len()).sum();
            if !preview || heaps.len() > PLAN_HEAPS || hole_count > PLAN_HOLES {
                if let Some(h) = heaps.iter_mut().flatten().filter(|h| !h.beside && fits(h) && rested(h)).min_by_key(|h| h.used) {
                    h.closing = Some(Instant::now());
                    moves.extend(h.of.values().cloned());
                }
                continue;
            }
            let mut order: Vec<_> = heaps
                .iter()
                .enumerate()
                .filter_map(|(n, h)| h.as_ref().filter(|h| !h.beside && fits(h) && rested(h)).map(|h| (h.used, n)))
                .collect();
            order.sort_unstable();
            if order.is_empty() {
                continue;
            }
            let holes: Vec<_> = heaps.iter().map(|h| h.as_ref().filter(|h| available(h)).map(|h| h.stretches.clone())).collect();
            // The first untested source remains an option if the bounded previews cannot find a fit.
            let sources: Vec<_> = order
                .into_iter()
                .take(PLAN_SOURCES + 1)
                .enumerate()
                .map(|(i, (used, index))| {
                    let h = heaps[index].as_ref().expect("the candidate heap");
                    let places = (i < PLAN_SOURCES && h.of.len() <= PLAN_PLACES).then(|| h.places());
                    CompactSource { index, born: h.born, used, places }
                })
                .collect();
            // Neither creating textures nor returning their places has to wait for this preview.
            drop(held);
            let Some(source) = sources.into_iter().find(|s| s.places.as_ref().is_none_or(|p| packs(&holes, s.index, p))) else {
                continue;
            };
            let mut held = lock(&self.heaps);
            let heaps = &mut held.all[kind];
            let closing = heaps.iter().flatten().filter(|h| h.closing.is_some()).count();
            let (all, free) = heaps.iter().flatten().filter(|h| !h.beside).fold((0u64, 0u64), |(all, free), h| {
                (all + h.bytes, free + if h.closing.is_none() { h.bytes - h.used } else { 0 })
            });
            let min_free = choose_min_free_v2(heap_cap_for(kind, over_budget, adaptive_pace_on()), all, short, over_budget, defrag_v2_on());
            if closing >= max_closing || free < min_free {
                continue;
            }
            let Some(Some(h)) = heaps.get_mut(source.index) else { continue };
            if h.beside
                || !rested(h)
                || h.born != source.born
                || h.used != source.used
                || h.used > h.bytes / 4 * 3
                || h.used + h.used / 4 > free.saturating_sub(h.bytes - h.used)
                || source.places.is_some_and(|p| h.of.len() > PLAN_PLACES || h.places() != p)
            {
                continue;
            }
            // New allocations may have consumed a hole; `Worker::moves` reopens the heap immediately on a miss.
            h.closing = Some(Instant::now());
            moves.extend(h.of.values().cloned());
        }
        let mut pending = lock(&self.moves);
        if !unclosed.is_empty() {
            pending.retain(|w| {
                w.upgrade().is_some_and(|t| {
                    Arc::strong_count(&t) > 1
                        && t.there().is_some_and(|m| !unclosed.contains(&(m.place.kind, m.place.heap)))
                })
            });
        }
        pending.extend(moves);
    }

    /// Whether `place` belongs to a heap that was un-closed after `STUBBORN` and is now resting (must not be moved).
    fn is_resting_heap(&self, place: Place) -> bool {
        let heaps = lock(&self.heaps);
        heaps.all[place.kind]
            .get(place.heap)
            .and_then(|slot| slot.as_ref())
            .is_some_and(|h| h.closing.is_none() && h.rests.is_some())
    }

    /// Whether `place` lies in an ordinary system-RAM `beside` heap (being promoted back onto the card).
    fn is_beside_heap(&self, place: Place) -> bool {
        let heaps = lock(&self.heaps);
        heaps.all[place.kind]
            .get(place.heap)
            .and_then(|slot| slot.as_ref())
            .is_some_and(|h| h.beside)
    }

    /// Some of the textures that are to move.
    fn next_moves(&self) -> Vec<Arc<Tex>> {
        // Serialize admission with a new waiter. A batch already admitted
        // cannot be preempted once recording or GPU execution starts.
        let waited = self.pipeline.then(|| lock(&self.waited));
        if waited.as_ref().is_some_and(|waiting| **waiting > 0) {
            return Vec::new();
        }
        let short = self.short.load(Relaxed);
        let over_budget = self.over_budget.load(Relaxed) || card::over_budget_bytes() > 0;
        let strained = adaptive_pace_on()
            && over_budget
            && card::physical_overflow_bytes() < (256 << 20)
            && super::frames::is_strained();
        let defrag_v2 = defrag_v2_on();
        let free_bytes = if strained && defrag_v2 { self.memory().1 } else { 0 };
        let (most, mut bytes) = next_moves_limits_v2(short, over_budget, strained, free_bytes, defrag_v2);
        let mut moves = lock(&self.moves);
        let mut some = Vec::new();
        while some.len() < most
            && bytes > 0
            && let Some(t) = moves.pop_front()
        {
            if let Some(t) = t.upgrade() {
                // Skip textures nobody else owns anymore or whose heap was un-closed after `STUBBORN`.
                if Arc::strong_count(&t) <= 1 {
                    continue;
                }
                let Some(old) = t.there() else { continue };
                if self.is_resting_heap(old.place) {
                    continue;
                }
                let size = old.place.bytes;
                if self.pipeline && !some.is_empty() && size > bytes {
                    moves.push_front(Arc::downgrade(&t));
                    break;
                }
                bytes = bytes.saturating_sub(size);
                some.push(t);
            }
        }
        some
    }

    /// Bytes of the heaps on the card, and how many of them nobody has.
    pub(super) fn memory(&self) -> (u64, u64) {
        self.memory_of(false)
    }

    /// The same of those beside it.
    pub(super) fn memory_beside(&self) -> (u64, u64) {
        self.memory_of(true)
    }

    fn memory_of(&self, beside: bool) -> (u64, u64) {
        let heaps = lock(&self.heaps);
        heaps.all.iter().flatten().flatten().filter(|h| h.beside == beside).fold((0, 0), |(all, free), h| (all + h.bytes, free + h.bytes - h.used))
    }

    /// One consistent snapshot of local capacity, local holes and nonlocal capacity for the trim decision.
    pub(super) fn usage(&self) -> (u64, u64, u64) {
        if !self.options.stream {
            let (all, free) = self.memory();
            return (all, free, self.memory_beside().0);
        }
        lock(&self.heaps).all.iter().flatten().flatten().fold((0, 0, 0), |(all, free, beside), h| {
            if h.beside { (all, free, beside + h.bytes) } else { (all + h.bytes, free + h.bytes - h.used, beside) }
        })
    }

    /// What we may have of the card's memory, and what we have.
    pub(super) fn budget(&self) -> Option<(u64, u64)> {
        let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: a plain query into our own structure.
        unsafe { self.adapter.as_ref()?.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info) }.ok()?;
        let (room, used) = (limit::of(info.Budget), info.CurrentUsage);
        let over_bytes = used.saturating_sub(room);
        self.short.store(used + SHORT > room, Relaxed);
        self.over_budget.store(over_bytes > 0, Relaxed);
        self.over_budget_bytes.store(over_bytes, Relaxed);
        self.left.store(limit::left([used, room]), Relaxed);
        card::note_memory(used, room);
        Some((room, used))
    }

    fn chunk(&self, bytes: u64) -> Result<Arc<Chunk>, String> {
        // (Ordinary memory in the processor's caches: rows are laid out in no order the other kinds would like.)
        let props = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        };
        let mut made: Option<ID3D12Resource> = None;
        let mut cpu = std::ptr::null_mut();
        // SAFETY: a plain creation, mapped for as long as it lives.
        unsafe {
            let desc = buffer_desc(bytes, D3D12_RESOURCE_FLAG_NONE);
            self.device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_CREATE_NOT_ZEROED, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made).map_err(err("room for rows"))?;
            let resource = made.ok_or("no room for rows")?;
            resource.Map(0, None, Some(&mut cpu)).map_err(err("its mapping"))?;
            Ok(Arc::new(Chunk { resource, cpu: cpu as usize, bytes, taken: Mutex::new(Instant::now()) }))
        }
    }

    /// Room for rows: a buffer and where in it. `patient`: if there is none, it is waited for until the card has done some of its work. (Not by
    /// whoever has something the worker needs for that.)
    fn room(&self, bytes: u64, patient: bool) -> Result<(Arc<Chunk>, u64), String> {
        if bytes > CHUNK / 2 {
            return Ok((self.chunk(bytes)?, 0));
        }
        let mut waited = false;
        let mut widening = None;
        loop {
            {
                let mut room = lock(&self.room);
                let now = Instant::now();
                room.used = Some(now);
                if let Some((chunk, taken)) = &mut room.now {
                    let at = taken.next_multiple_of(PLACEMENT);
                    if at + bytes <= chunk.bytes {
                        *taken = at + bytes;
                        let out = chunk.clone();
                        if let Some((_, used_at)) = room.all.iter_mut().find(|(c, _)| Arc::ptr_eq(c, &out)) {
                            *used_at = now;
                        }
                        return Ok((out, at));
                    }
                }
                let last = room.now.take();
                let its = |c: &Arc<Chunk>| 1 + usize::from(last.as_ref().is_some_and(|(l, _)| Arc::ptr_eq(l, c)));
                let free = room.all.iter_mut().find(|(c, _)| Arc::strong_count(c) == its(c)).map(|(c, used_at)| {
                    *used_at = now;
                    c.clone()
                });
                // L0 system-RAM staging is never capped behind local VRAM `short`, preventing 300 us spin-waits
                // on `reads` workers while `FINER_A_FRAME_OVER` paces finer upgrades across frames.
                let next = match free {
                    Some(c) => Some(c),
                    None if room.all.len() < CHUNKS || !patient || !self.busy() => {
                        if self.options.opt2 {
                            // Making and mapping one takes long. What still fits into the last one goes on meanwhile.
                            room.now = last;
                            drop(room);
                            if widening.is_none() {
                                widening = Some(lock(&self.widen));
                                continue;
                            }
                            let c = self.chunk(CHUNK)?;
                            let mut room = lock(&self.room);
                            room.all.push((c.clone(), now));
                            room.now = Some((c.clone(), bytes));
                            return Ok((c, 0));
                        }
                        let c = self.chunk(CHUNK)?;
                        room.all.push((c.clone(), now));
                        Some(c)
                    }
                    None => None,
                };
                if let Some(c) = next {
                    *lock(&c.taken) = now;
                    room.now = Some((c.clone(), bytes));
                    return Ok((c, 0));
                }
            }
            widening = None;
            if !waited {
                self.counts.waits.fetch_add(1, Relaxed);
                waited = true;
            }
            std::thread::sleep(Duration::from_micros(300));
        }
    }

    /// Whether the card, or the worker, has something of ours to do.
    fn busy(&self) -> bool {
        if self.options.opt2 {
            if !lock(&self.jobs).is_empty() {
                return true;
            }
            let sent = match self.sent.try_lock() {
                Ok(sent) => *sent,
                Err(TryLockError::Poisoned(e)) => *e.into_inner(),
                Err(TryLockError::WouldBlock) => return true,
            };
            // SAFETY: a plain query.
            return unsafe { self.fence.GetCompletedValue() } < sent;
        }
        // SAFETY: a plain query.
        !lock(&self.jobs).is_empty() || unsafe { self.fence.GetCompletedValue() } < *lock(&self.sent)
    }

    /// Lays pieces (level, slice) of a read out for `to`. Also which of them could be.
    pub(super) fn lay(&self, to: &Tex, read: &Read<'_>, pieces: &[(u32, u32)]) -> Option<(Upload, Vec<(u32, u32)>)> {
        let mut bytes = 0u64;
        let rows: Vec<(u64, Rows)> = pieces
            .iter()
            .map(|&(level, _)| {
                let r = Rows::of(read.image, level - read.shift, PITCH);
                let at = bytes.next_multiple_of(PLACEMENT);
                bytes = at + r.bytes();
                (at, r)
            })
            .collect();
        let (chunk, at) = self.room(bytes, true).map_err(|why| self.failed(&why)).ok()?;
        // SAFETY: a stretch of a mapped buffer that is this call's alone.
        let memory = unsafe { std::slice::from_raw_parts_mut((chunk.cpu + at as usize) as *mut u8, bytes as usize) };
        let laid = read.lay(pieces, &rows, memory);
        let (mut parts, mut done) = (Vec::with_capacity(pieces.len()), Vec::with_capacity(pieces.len()));
        for ((&(level, slice), (from, r)), ok) in pieces.iter().zip(&rows).zip(laid) {
            if ok && let Some(part) = to.part(level, slice) {
                parts.push((part, r.footprint(to.desc.Format, at + from)));
                done.push((level, slice));
            }
        }
        Some((Upload { chunk, parts, bytes }, done))
    }

    /// Rows of nothing, for pieces whose bytes never came.
    pub(super) fn blank(&self, to: &Tex, layout: &Layout, pieces: &[(u32, u32)]) -> Option<Upload> {
        let most = pieces.iter().map(|&(level, _)| Rows::of(layout, level, PITCH).bytes()).max()?;
        let (chunk, at) = self.room(most, false).map_err(|why| self.failed(&why)).ok()?;
        // SAFETY: as in `lay`.
        unsafe { std::ptr::write_bytes((chunk.cpu + at as usize) as *mut u8, 0, most as usize) };
        let part = |&(level, slice): &(u32, u32)| Some((to.part(level, slice)?, Rows::of(layout, level, PITCH).footprint(to.desc.Format, at)));
        Some(Upload { chunk, parts: pieces.iter().filter_map(part).collect(), bytes: most })
    }

    /// The parts of two textures of one file that hold the same level of the same slice.
    pub(super) fn common(old: &Tex, new: &Tex, level: u32, slice: u32) -> Option<(u32, u32)> {
        (level >= old.held).then(|| Some((old.part(level, slice)?, new.part(level, slice)?))).flatten()
    }

    /// Asks for a texture to be filled. Those of one handle are done in the order they were asked for.
    pub(super) fn send(&self, job: Job) {
        let mut jobs = lock(&self.jobs);
        jobs.rest.push_back(job);
        if self.options.queue && std::mem::replace(&mut jobs.notified, true) {
            return;
        }
        drop(jobs);
        self.wake();
    }

    fn wake(&self) {
        // SAFETY: our event.
        let _ = unsafe { SetEvent(self.woken[0].0) };
    }

    /// Promote queued work with every earlier operation on the same handle
    /// and every pending producer of the mip levels it reads.
    pub(super) fn first(&self, mut wanted: impl FnMut(u64) -> bool) {
        let mut jobs = lock(&self.jobs);
        let mut selected = vec![false; jobs.rest.len()];
        let mut handles = std::collections::HashSet::new();
        let mut textures = std::collections::HashSet::new();
        for (job, selected) in jobs.rest.iter().zip(&mut selected).rev() {
            let texture = Arc::as_ptr(&job.into);
            if wanted(job.handle) || handles.contains(&job.handle) || textures.contains(&texture) {
                *selected = true;
                handles.insert(job.handle);
                textures.insert(texture);
                if let Some((old, _)) = &job.kept {
                    textures.insert(Arc::as_ptr(old));
                }
            }
        }
        if !handles.is_empty() {
            for (job, selected) in std::mem::take(&mut jobs.rest).into_iter().zip(selected) {
                if selected { &mut jobs.first } else { &mut jobs.rest }.push_back(job);
            }
            drop(jobs);
            self.wake();
        }
    }

    pub(super) fn waits(&self) -> impl Drop + '_ {
        struct Waits<'a>(&'a Card);
        impl Drop for Waits<'_> {
            fn drop(&mut self) {
                let mut waited = lock(&self.0.waited);
                *waited -= 1;
                if *waited == 0 {
                    self.0.wake();
                }
            }
        }
        *lock(&self.waited) += 1;
        Waits(self)
    }

    /// Jobs for a list that goes before the next one: textures nobody sees yet, and what somebody waits for. In one list with finer levels asked for
    /// earlier they would be shown only when the card has made room for all of those and copied them. None: nothing is gained by it.
    fn ahead(&self, pace: &mut Pace) -> Vec<Job> {
        if !(self.options.opt2 && self.options.queue && self.options.skip_empty) {
            return Vec::new();
        }
        let mut all_jobs = lock(&self.jobs);
        // Urgent waiter promotions in `first` already take precedence in `next()`.
        if !all_jobs.first.is_empty() {
            return Vec::new();
        }
        let jobs = &mut all_jobs.rest;
        if jobs.len() < 2 || jobs.iter().filter(|j| j.kept.is_some()).map(Job::bytes).sum::<u64>() < AHEAD {
            return Vec::new();
        }
        pace.turn(self.frames.load(Relaxed), Instant::now());
        pace.hurried.clone_from(&lock(&self.hurried));
        if !pace.hurried.is_empty() {
            let mut wanted = FastSet::default();
            for j in jobs.iter().rev() {
                if !j.cache_hit() && wanted.contains(&Arc::as_ptr(&j.into)) && !pace.hurried.contains(&j.handle) {
                    pace.hurried.push(j.handle);
                }
                if j.cache_hit() && pace.hurried.contains(&j.handle) {
                    wanted.insert(Arc::as_ptr(&j.into));
                }
            }
        }
        let over_budget = self.over_budget.load(Relaxed) || card::over_budget_bytes() > 0;
        let (_, at_once) = pace_budgets(self.short.load(Relaxed), over_budget, finer_asked_mb(), at_once_asked_mb());
        let cap = if self.pipeline { PIPELINE_BYTES.min(at_once) } else { at_once };
        let (mut waiting, mut unfilled) = (FastSet::default(), FastSet::default());
        let (mut bytes, mut count, mut before, mut gains) = (0, 0usize, 0, false);
        let mut goes = Vec::with_capacity(jobs.len());
        for j in &*jobs {
            if bytes >= cap || (self.pipeline && count >= pipeline_jobs()) {
                break;
            }
            let hit = j.cache_hit();
            let jbytes = j.bytes();
            let go = (j.kept.is_none() || pace.hurried.contains(&j.handle))
                && !waiting.contains(&j.handle)
                && !(hit && unfilled.contains(&Arc::as_ptr(&j.into)))
                && j.kept.as_ref().is_none_or(|(old, _)| !unfilled.contains(&Arc::as_ptr(old)));
            if go {
                if self.pipeline && count > 0 && bytes + jbytes > cap {
                    break;
                }
                bytes += jbytes;
                count += 1;
                gains |= !hit && before >= AHEAD;
            } else {
                before += jbytes;
                waiting.insert(j.handle);
                if !hit {
                    unfilled.insert(Arc::as_ptr(&j.into));
                }
            }
            goes.push(go);
        }
        if !gains {
            return Vec::new();
        }
        let mut list = Vec::new();
        let mut left = 0;
        for go in goes {
            let Some(j) = jobs.pop_front() else { break };
            if go {
                pace.spent += if j.kept.is_some() { j.bytes() } else { 0 };
                list.push(j);
            } else {
                left += 1;
                jobs.push_back(j);
            }
        }
        jobs.rotate_right(left);
        self.counts.ahead.fetch_add(1, Relaxed);
        list
    }

    #[cfg(test)]
    pub(super) fn invalidate_queued(&self, handle: u64) {
        let jobs = lock(&self.jobs);
        for job in jobs.first.iter().chain(&jobs.rest) {
            if job.handle == handle {
                job.into.invalidate();
            }
        }
    }

    /// Jobs for one list, those `pace` lets go.
    fn next(&self, pace: &mut Pace) -> Vec<Job> {
        let mut jobs = lock(&self.jobs);
        jobs.notified = false;
        if jobs.is_empty() {
            return Vec::new();
        }
        let urgent = !jobs.first.is_empty();
        let jobs = if urgent { &mut jobs.first } else { &mut jobs.rest };
        pace.turn(self.frames.load(Relaxed), Instant::now());
        pace.hurried.clone_from(&lock(&self.hurried));
        if self.options.skip_empty && !pace.hurried.is_empty() {
            let mut wanted = FastSet::default();
            for j in jobs.iter().rev() {
                if !j.cache_hit() && wanted.contains(&Arc::as_ptr(&j.into)) && !pace.hurried.contains(&j.handle) {
                    pace.hurried.push(j.handle);
                }
                if j.cache_hit() && pace.hurried.contains(&j.handle) {
                    wanted.insert(Arc::as_ptr(&j.into));
                }
            }
        }
        let over_budget = self.over_budget.load(Relaxed) || card::over_budget_bytes() > 0;
        let finer_paused = self.is_finer_paused();
        let (finer_budget, at_once) = pace_budgets_with_pause(self.short.load(Relaxed), over_budget, finer_paused, finer_asked_mb(), at_once_asked_mb());
        let goes = pace.picks_with_limits(
            jobs.iter().map(|job| PaceJob {
                handle: job.handle,
                into: Some(Arc::as_ptr(&job.into)),
                kept: job.kept.as_ref().map(|(old, _)| Arc::as_ptr(old)),
                bytes: job.bytes(),
                finer: job.kept.is_some(),
            }),
            finer_budget,
            at_once,
            self.pipeline,
            urgent,
        );
        let (go, wait): (Vec<_>, Vec<_>) = jobs.drain(..).zip(goes).partition(|(_, goes)| *goes);
        jobs.extend(wait.into_iter().map(|(j, _)| j));
        go.into_iter().map(|(j, _)| j).collect()
    }

    /// One nonblocking look for small jobs that arrived while recording upgrades.
    fn top_up(&self, pace: &mut Pace, jobs: &mut Vec<Job>) {
        if !self.options.batch || !pace.hurried.is_empty() || jobs.iter().any(|j| j.kept.is_none()) {
            return;
        }
        let Ok(mut all_jobs) = self.jobs.try_lock() else { return };
        if !all_jobs.first.is_empty() || all_jobs.rest.is_empty() || self.frames.load(Relaxed) != pace.frame {
            return;
        }
        let Ok(hurried) = self.hurried.try_lock() else { return };
        if !hurried.is_empty() {
            return;
        }
        let over_budget = self.over_budget.load(Relaxed) || card::over_budget_bytes() > 0;
        let finer_paused = self.finer_paused.load(Relaxed);
        let (finer_budget, at_once) = pace_budgets_with_pause(self.short.load(Relaxed), over_budget, finer_paused, finer_asked_mb(), at_once_asked_mb());
        let cap = if self.pipeline { PIPELINE_BYTES.min(at_once) } else { at_once };
        let current_bytes: u64 = jobs.iter().map(Job::bytes).sum();
        let mut room = cap.saturating_sub(current_bytes).min(1 << 20);
        let was = jobs.len();
        let max_extra = if self.pipeline { PIPELINE_JOBS.saturating_sub(was).min(8) } else { 8 };
        while room > 0 && jobs.len() - was < max_extra {
            let fits = |next: &mut Job| {
                let bytes = next.bytes();
                bytes <= room && (next.kept.is_none() || bytes == 0 || pace.spent + bytes <= finer_budget)
            };
            let Some(next) = all_jobs.rest.pop_front_if(fits) else { break };
            let bytes = next.bytes();
            let finer = next.kept.is_some();
            room -= bytes;
            pace.spent += if finer { bytes } else { 0 };
            jobs.push(next);
            if !finer {
                break;
            }
        }
        if jobs.len() != was {
            self.counts.batched.fetch_add((jobs.len() - was) as u64, Relaxed);
        }
    }

    /// Evaluates proactive pre-cliff `finer` pause with 70 MiB resume hysteresis on < 12 GiB GPUs.
    fn is_finer_paused(&self) -> bool {
        let was = self.finer_paused.load(Relaxed);
        let local = card::local_vram_snapshot();
        let now = update_finer_pause(was, crate::system::pool_size::stream_clamp_enabled(), local);
        if now != was {
            self.finer_paused.store(now, Relaxed);
            tracing::info!(
                paused = now,
                used_mib = local.used >> 20,
                headroom_mib = local.headroom_target >> 20,
                "PC renderer: proactive finer mip-upgrade gate changed"
            );
        }
        now
    }

    /// A frame begins: it has bytes for finer levels again, and whatever waits for them goes.
    pub(super) fn begins(&self) {
        self.frames.fetch_add(1, Relaxed);
        if !lock(&self.jobs).is_empty() {
            // SAFETY: our event.
            let _ = unsafe { SetEvent(self.woken[0].0) };
        }
    }

    /// Somebody waits for what a handle is to show: until what this gives back goes, nothing of the handle's is held for a later frame, which may begin
    /// only once the wait is over.
    pub(super) fn hurry(&self, handle: u64) -> Hurry<'_> {
        lock(&self.hurried).push(handle);
        // SAFETY: our event.
        let _ = unsafe { SetEvent(self.woken[0].0) };
        Hurry(self, handle)
    }

    /// Sends a closed list, and says which value the fence has when it is done.
    fn execute(&self, list: &ID3D12GraphicsCommandList7) -> Result<u64, String> {
        let list: ID3D12CommandList = list.cast().map_err(err("a list"))?;
        let mut sent = lock(&self.sent);
        // SAFETY: a closed list of our own; whoever sends it keeps what it names until the fence has come so far.
        unsafe {
            self.queue.ExecuteCommandLists(&[Some(list)]);
            // Execution is asynchronous. An unsignalled list may still reference
            // every resource on the worker's stack. Do not unwind into its pool.
            if let Err(e) = self.queue.Signal(&self.fence, *sent + 1) {
                let hr = e.code().0 as u32;
                super::crash::dependency(&self.device, &format!("file upload signal target={} HRESULT={hr:#010x}", *sent + 1), hr);
            }
        }
        *sent += 1;
        self.counts.lists.fetch_add(1, Relaxed);
        Ok(*sent)
    }

    fn wait_for_upload(&self, value: u64) {
        // SAFETY: a live fence. The null event makes this a blocking wait.
        unsafe {
            if let Err(e) = self.fence.SetEventOnCompletion(value, HANDLE::default()) {
                super::crash::dependency(&self.device, &format!("file copy wait target={value}"), e.code().0 as u32);
            }
            let completed = self.fence.GetCompletedValue();
            if !super::submit::reached(completed, value) {
                super::crash::dependency(&self.device, &format!("file copy wait target={value} observed={completed}"), 0x8000_4005);
            }
        }
    }

    fn list(&self) -> Result<(ID3D12CommandAllocator, ID3D12GraphicsCommandList7), String> {
        // SAFETY: plain creations.
        unsafe {
            let a: ID3D12CommandAllocator = self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY).map_err(err("the files' allocator"))?;
            let l: ID3D12GraphicsCommandList7 = self.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &a, None).map_err(err("the files' list"))?;
            Ok((a, l))
        }
    }

    /// The rows of a level (the file's) as the card has them, slice after slice without gaps. Waits for the card.
    pub(super) fn read(&self, from: &Tex, layout: &Layout, level: u32) -> Option<Vec<u8>> {
        let read = || -> Result<Vec<u8>, String> {
            let made = from.there().ok_or("no texture")?;
            let texture = &made.resource;
            let r = Rows::of(layout, level, PITCH);
            let step = r.bytes().next_multiple_of(PLACEMENT);
            let slices = tiles::slices(layout);
            let props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
            let desc = buffer_desc(step * u64::from(slices), D3D12_RESOURCE_FLAG_NONE);
            let mut to: Option<ID3D12Resource> = None;
            // SAFETY: a buffer with room for every slice's rows, read when the list that fills it has run.
            unsafe {
                self.device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut to).map_err(err("a buffer to read"))?;
                let to = to.ok_or("no buffer to read")?;
                let (_allocator, list) = self.list()?;
                for slice in 0..slices {
                    let part = from.part(level, slice).ok_or("a level it does not have")?;
                    let rows = r.footprint(from.desc.Format, step * u64::from(slice));
                    list.CopyTextureRegion(&of_rows(&to, rows), 0, 0, 0, &of_part(texture, part), None);
                }
                list.Close().map_err(err("a list that reads"))?;
                let value = self.execute(&list)?;
                self.wait_for_upload(value);
                let mut p = std::ptr::null_mut();
                to.Map(0, None, Some(&mut p)).map_err(err("the mapping of a read"))?;
                let mut all = Vec::with_capacity((u64::from(r.row) * u64::from(r.rows * r.depth * slices)) as usize);
                for slice in 0..slices as usize {
                    for row in 0..(r.rows * r.depth) as usize {
                        all.extend_from_slice(std::slice::from_raw_parts(p.cast::<u8>().add(slice * step as usize + row * r.pitch as usize), r.row as usize));
                    }
                }
                self.counts.read_back.fetch_add(1, Relaxed);
                Ok(all)
            }
        };
        read().map_err(|why| self.failed(&format!("read back: {why}"))).ok()
    }

    pub(super) fn line(&self) -> String {
        let c = &self.counts;
        let n = |v: &AtomicU64| v.load(Relaxed);
        let (all, free, beside) = self.usage();
        let (heaps, small) = {
            let h = lock(&self.heaps);
            (h.all[1].iter().flatten().count(), h.all[0].iter().flatten().count())
        };
        let room = lock(&self.room).all.len();
        format!(
            "{} textures there with {} MiB in {heaps} heaps and {small} small ones ({} MiB, {} free); {} made in {:.0} ms ({} failed); {} lists copied {} MiB in {} parts and {} \
             from older textures; {room} buffers for rows, {} waits for room; {} read back; {} moved with {} MiB, {} heaps emptied so, {} not; {} MiB of heaps beside the card; \
             {} empty lists avoided, {} extra jobs batched, {} allocation queries reused, {} lists ahead of finer levels",
            n(&c.alive),
            n(&c.alive_bytes) >> 20,
            all >> 20,
            free >> 20,
            n(&c.made),
            n(&c.making) as f64 / 1000.0,
            c.failed.load(Relaxed),
            n(&c.lists),
            n(&c.uploaded) >> 20,
            n(&c.parts),
            n(&c.parts_kept),
            n(&c.waits),
            n(&c.read_back),
            n(&c.moved),
            n(&c.moved_bytes) >> 20,
            n(&c.emptied),
            n(&c.stubborn),
            beside >> 20,
            n(&c.skipped_lists),
            n(&c.batched),
            n(&self.sizes.hits),
            n(&c.ahead),
        )
    }
}

fn choose_min_free(heap_bytes: u64, all: u64, short: bool, over_budget: bool) -> u64 {
    if over_budget {
        (3 * heap_bytes).max(all / 10)
    } else if short {
        (2 * heap_bytes).max(all / 12)
    } else {
        (2 * heap_bytes).max(all / 8)
    }
}

fn choose_min_free_v2(heap_bytes: u64, all: u64, short: bool, over_budget: bool, defrag_v2: bool) -> u64 {
    if over_budget && defrag_v2 {
        (2 * heap_bytes).max(all / 12)
    } else {
        choose_min_free(heap_bytes, all, short, over_budget)
    }
}

fn next_moves_limits(_short: bool, over_budget: bool) -> (usize, u64) {
    if over_budget { MOVES_OVER } else { MOVES_NORMAL }
}

fn next_moves_limits_adaptive(short: bool, over_budget: bool, strained: bool) -> (usize, u64) {
    if over_budget && strained {
        MOVES_STRAINED
    } else {
        next_moves_limits(short, over_budget)
    }
}

fn next_moves_limits_v2(short: bool, over_budget: bool, strained: bool, free_bytes: u64, defrag_v2: bool) -> (usize, u64) {
    if defrag_v2 && over_budget && strained && free_bytes >= DEFRAG_SLACK_LIFT_BYTES {
        MOVES_OVER
    } else {
        next_moves_limits_adaptive(short, over_budget, strained)
    }
}

fn adaptive_empty_ttl(short: bool, over_budget: bool, physical_overflow: bool, adaptive: bool) -> Duration {
    if over_budget {
        if adaptive && !physical_overflow { KEPT_OVER_STEADY } else { KEPT_OVER }
    } else if short {
        KEPT_SHORT
    } else {
        KEPT
    }
}

fn of_part(texture: &ID3D12Resource, part: u32) -> D3D12_TEXTURE_COPY_LOCATION {
    location(texture, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: part })
}
fn of_rows(buffer: &ID3D12Resource, rows: D3D12_PLACED_SUBRESOURCE_FOOTPRINT) -> D3D12_TEXTURE_COPY_LOCATION {
    location(buffer, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: rows })
}
fn location(resource: &ID3D12Resource, kind: D3D12_TEXTURE_COPY_TYPE, what: D3D12_TEXTURE_COPY_LOCATION_0) -> D3D12_TEXTURE_COPY_LOCATION {
    // SAFETY: the interface's own pointer, borrowed for a call during which the caller's lives.
    let borrowed = unsafe { std::mem::transmute::<usize, ManuallyDrop<Option<ID3D12Resource>>>(resource.as_raw() as usize) };
    D3D12_TEXTURE_COPY_LOCATION { pResource: borrowed, Type: kind, Anonymous: what }
}

/// What the card is through with.
pub(super) enum Done {
    Filled(Job),
    /// No upload was submitted. Complete the request without exposing its destination.
    Rejected(Job),
    /// The texture lies elsewhere now: whoever shows it shows that.
    Moved(Arc<Tex>),
}

/// A list on its way: the fence's value when it is done, what it does, what it was recorded with, and all it names.
struct Flight {
    value: u64,
    jobs: Vec<(Job, bool)>,
    moves: Vec<(Arc<Tex>, Arc<Made>)>,
    recorded: Recorded,
    _held: Vec<Arc<Made>>,
}

type Recorded = (ID3D12CommandAllocator, ID3D12GraphicsCommandList7);

/// Records the copies of some jobs; `held`: what lists that name it need to live. Returns whether any GPU copy was recorded.
fn fill(card: &Card, list: &ID3D12GraphicsCommandList7, jobs: &[Job], held: &mut Vec<Arc<Made>>, outcomes: &mut Vec<bool>) -> bool {
    let c = &card.counts;
    let mut copied = false;
    held.reserve(jobs.len());
    for job in jobs {
        if job.alias {
            outcomes.push(job.into.copied().is_some());
            continue;
        }
        let old = match &job.kept {
            Some((old, parts)) if !parts.is_empty() => match old.copied() {
                Some(old) => Some((old, parts)),
                None => {
                    job.into.invalidate();
                    card.failed("retained texture levels have no submitted producer");
                    outcomes.push(false);
                    continue;
                }
            },
            _ => None,
        };
        let Some(into) = job.into.there() else {
            outcomes.push(false);
            continue;
        };
        // SAFETY: the list names textures and buffers the jobs and `held` hold, which are kept until it has run.
        unsafe {
            if let Some((old, parts)) = old {
                // (The older one may have been filled a moment ago, in this list.)
                let b = [D3D12_GLOBAL_BARRIER {
                    SyncBefore: D3D12_BARRIER_SYNC_COPY,
                    SyncAfter: D3D12_BARRIER_SYNC_COPY,
                    AccessBefore: D3D12_BARRIER_ACCESS_COPY_DEST,
                    AccessAfter: D3D12_BARRIER_ACCESS_COPY_SOURCE,
                }];
                list.Barrier(&[D3D12_BARRIER_GROUP {
                    Type: D3D12_BARRIER_TYPE_GLOBAL,
                    NumBarriers: 1,
                    Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: b.as_ptr() },
                }]);
                for &(from, to) in parts {
                    list.CopyTextureRegion(&of_part(&into.resource, to), 0, 0, 0, &of_part(&old.resource, from), None);
                }
                c.parts_kept.fetch_add(parts.len() as u64, Relaxed);
                copied |= !parts.is_empty();
                held.push(old);
            }
            for u in &job.uploads {
                for (part, rows) in &u.parts {
                    list.CopyTextureRegion(&of_part(&into.resource, *part), 0, 0, 0, &of_rows(&u.chunk.resource, *rows), None);
                }
                c.parts.fetch_add(u.parts.len() as u64, Relaxed);
                c.uploaded.fetch_add(u.bytes, Relaxed);
                copied |= !u.parts.is_empty();
            }
        }
        held.push(into);
        job.into.copied.store(true, Relaxed);
        outcomes.push(true);
    }
    copied
}

/// See [`Card::hurry`].
pub(super) struct Hurry<'a>(&'a Card, u64);

impl Drop for Hurry<'_> {
    fn drop(&mut self) {
        let mut all = lock(&self.0.hurried);
        if let Some(at) = all.iter().position(|&h| h == self.1) {
            all.swap_remove(at);
        }
    }
}

#[derive(Default)]
struct Jobs {
    first: VecDeque<Job>,
    rest: VecDeque<Job>,
    notified: bool,
}

impl Jobs {
    fn is_empty(&self) -> bool {
        self.first.is_empty() && self.rest.is_empty()
    }
}

/// How many of a frame's bytes for finer levels are spent ([`FINER_A_FRAME`]).
#[derive(Default)]
struct Pace {
    frame: u64,
    since: Option<Instant>,
    spent: u64,
    /// Handles nothing is held of ([`Card::hurry`]).
    hurried: Vec<u64>,
}

struct PaceJob {
    handle: u64,
    into: Option<*const Tex>,
    kept: Option<*const Tex>,
    bytes: u64,
    finer: bool,
}

impl Pace {
    /// Everything may be spent again once another frame began, or none did for a while.
    fn turn(&mut self, frame: u64, now: Instant) {
        if self.frame != frame || self.since.is_none_or(|t| now.duration_since(t) >= FRAME_MOST) {
            (self.frame, self.since, self.spent) = (frame, Some(now), 0);
        }
    }

    /// Which of the waiting jobs go in one list; of each its handle, whether it makes a texture finer that is shown already, and its bytes. One that
    /// shows a texture for the first time always goes. Of the finer ones as many go as the frame has bytes for, and one at least; the others wait, and
    /// with them what was asked for later for the same handles. What somebody waits for is not held ([`Card::hurry`]).
    #[cfg(test)]
    fn picks(&mut self, jobs: impl Iterator<Item = (u64, bool, u64)>) -> Vec<bool> {
        self.picks_with(jobs, FINER_A_FRAME, AT_ONCE)
    }

    #[cfg(test)]
    fn picks_with(&mut self, jobs: impl Iterator<Item = (u64, bool, u64)>, finer_budget: u64, at_once: u64) -> Vec<bool> {
        self.picks_with_limits(
            jobs.map(|(handle, finer, bytes)| PaceJob { handle, finer, bytes, into: None, kept: None }),
            finer_budget,
            at_once,
            false,
            false,
        )
    }

    #[cfg(test)]
    fn test_picks(&mut self, jobs: impl Iterator<Item = (u64, bool, u64)>, pipeline: bool, urgent: bool) -> Vec<bool> {
        self.picks_with_limits(
            jobs.map(|(handle, finer, bytes)| PaceJob { handle, finer, bytes, into: None, kept: None }),
            FINER_A_FRAME,
            AT_ONCE,
            pipeline,
            urgent,
        )
    }

    fn picks_with_limits(
        &mut self,
        jobs: impl Iterator<Item = PaceJob>,
        finer_budget: u64,
        at_once: u64,
        pipeline: bool,
        urgent: bool,
    ) -> Vec<bool> {
        let (mut waiting, mut list, mut count, mut full) = (Vec::new(), 0, 0, false);
        let mut textures = std::collections::HashSet::new();
        jobs.map(|PaceJob { handle, into, kept, bytes, finer }| {
            // An oversized atomic upload travels alone. Stop at the first
            // job that would overflow so its dependants cannot pass it.
            full |= if pipeline {
                count == pipeline_jobs() || count > 0 && (list >= PIPELINE_BYTES || list + bytes > PIPELINE_BYTES)
            } else {
                list >= at_once
            };
            if full {
                return false;
            }
            let paced = finer
                && bytes > 0
                && self.spent > 0
                && self.spent + bytes > finer_budget
                && !urgent
                && !self.hurried.contains(&handle);
            if paced
                || waiting.contains(&handle)
                || into.is_some_and(|tex| textures.contains(&tex))
                || kept.is_some_and(|tex| textures.contains(&tex))
            {
                if !waiting.contains(&handle) {
                    waiting.push(handle);
                }
                textures.extend(into);
                return false;
            }
            self.spent += if finer { bytes } else { 0 };
            list += bytes;
            count += 1;
            true
        })
        .collect()
    }
}

/// The thread that sends textures to the card and says when they are there.
#[derive(Default)]
pub(super) struct Worker {
    pace: Pace,
    flights: VecDeque<Flight>,
    idle: Vec<Recorded>,
    tidied: Option<Instant>,
}

impl Worker {
    /// Sends what is to be sent, and gives `done` every job the card is through with, in their order. Whether it tidied up.
    pub(super) fn turn(&mut self, card: &Card, done: &mut dyn FnMut(Done)) -> bool {
        if card.pipeline {
            // A removed device reports u64::MAX without completing its work.
            let reached = unsafe { card.fence.GetCompletedValue() };
            if reached == u64::MAX {
                std::thread::sleep(Duration::from_millis(10));
                return false;
            }
            self.land(card, reached, done);
        }
        // Wave D2.7.4: recycle dead stretches from `card.graves` (including just-landed flights' `_held` refs)
        // BEFORE `fill()` allocates new placed textures, avoiding unnecessary synchronous `CreateHeap` calls in bursts.
        Self::collect(card);
        let mut ahead = true;
        while !card.pipeline || self.flights.len() < PIPELINE_FLIGHTS {
            let mut jobs = if ahead { card.ahead(&mut self.pace) } else { Vec::new() };
            ahead = jobs.is_empty();
            if ahead {
                jobs = card.next(&mut self.pace);
            }
            if jobs.is_empty() {
                break;
            }
            // Fast-path: a batch consisting purely of alias cache hits needs no command list of its own.
            // Preserve exact per-job `copied()` validation so rejected aliases still emit `Done::Rejected`.
            if card.options.skip_empty && jobs.iter().all(Job::cache_hit) {
                card.counts.skipped_lists.fetch_add(1, Relaxed);
                let paired: Vec<(Job, bool)> = jobs.into_iter().map(|j| {
                    let ok = j.into.copied().is_some();
                    (j, ok)
                }).collect();
                if let Some(previous) = self.flights.back_mut() {
                    previous.jobs.extend(paired);
                } else {
                    for (j, ok) in paired {
                        done(if ok { Done::Filled(j) } else { Done::Rejected(j) });
                    }
                }
                continue;
            }
            // (What cannot be sent is over as well: its handle must not wait for it.)
            let mut held = Vec::new();
            let mut outcomes = Vec::with_capacity(jobs.len());
            let mut copied = false;
            match self.record_opt(card, |list, pace| {
                copied = fill(card, list, &jobs, &mut held, &mut outcomes);
                let first = jobs.len();
                if copied {
                    card.top_up(pace, &mut jobs);
                    if jobs.len() > first {
                        outcomes.reserve(jobs.len() - first);
                        fill(card, list, &jobs[first..], &mut held, &mut outcomes);
                    }
                }
                copied
            }) {
                Ok(Some((value, recorded))) => {
                    let jobs = jobs.into_iter().zip(outcomes).collect();
                    self.flights.push_back(Flight { value, jobs, moves: Vec::new(), recorded, _held: held });
                }
                Ok(None) => {
                    card.counts.skipped_lists.fetch_add(1, Relaxed);
                    let paired: Vec<(Job, bool)> = jobs.into_iter().zip(outcomes).collect();
                    if let Some(previous) = self.flights.back_mut() {
                        previous.jobs.extend(paired);
                    } else {
                        for (j, ok) in paired {
                            done(if ok { Done::Filled(j) } else { Done::Rejected(j) });
                        }
                    }
                }
                Err(why) => {
                    card.failed(&why);
                    for job in jobs.iter().filter(|job| !job.alias) {
                        job.into.invalidate();
                    }
                    // A removed device must not publish the failed job or any
                    // earlier in-flight uploads as available to texture readers.
                    if unsafe { card.fence.GetCompletedValue() } == u64::MAX {
                        std::thread::sleep(Duration::from_millis(10));
                        return false;
                    }
                    // A recording error must not make a partially filled texture visible.
                    // Respect ordering with previous flights before waking these readers.
                    if let Some(last) = self.flights.back().map(|f| f.value) {
                        card.wait_for_upload(last);
                        self.land(card, last, done);
                    }
                    jobs.into_iter().for_each(|j| done(Done::Rejected(j)));
                }
            }
            if card.options.stream && !self.flights.is_empty() {
                // Non-blocking check to recycle completed upload chunks/allocators/graves and publish finished views immediately between flights.
                // SAFETY: plain fence query.
                let reached = unsafe { card.fence.GetCompletedValue() };
                if reached != u64::MAX {
                    self.land(card, reached, done);
                    Self::collect(card);
                }
            }
        }
        if self.flights.len() < 2 {
            self.moves(card);
        }
        // SAFETY: a plain query. A removed device cannot finish uploads.
        let reached = unsafe { card.fence.GetCompletedValue() };
        if reached == u64::MAX {
            std::thread::sleep(Duration::from_millis(10));
            return false;
        }
        self.land(card, reached, done);
        Self::collect(card);
        let tidy = self.tidied.is_none_or(|t| t.elapsed() >= TIDY);
        if tidy {
            self.tidied = Some(Instant::now());
            Self::tidy(card);
        }
        tidy
    }

    fn collect(card: &Card) {
        let graves = std::mem::take(&mut *lock(&card.graves));
        if graves.is_empty() {
            return;
        }
        if card.options.opt2 {
            let mut graves = graves.into_iter();
            let mut places = Vec::with_capacity(graves.len().min(GIVEN));
            while graves.len() > 0 {
                // Drop COM resources outside the heaps lock, then return up to GIVEN stretches under one lock.
                places.extend(graves.by_ref().take(GIVEN).map(|(resource, place)| {
                    drop(resource);
                    place
                }));
                card.counts.alive.fetch_sub(places.len() as u64, Relaxed);
                card.counts.alive_bytes.fetch_sub(places.iter().map(|p| p.bytes).sum(), Relaxed);
                let mut heaps = lock(&card.heaps);
                places.drain(..).for_each(|p| card.give_into(&mut heaps, p));
            }
            return;
        }
        for (resource, place) in graves {
            drop(resource);
            card.give(place);
            card.counts.alive.fetch_sub(1, Relaxed);
            card.counts.alive_bytes.fetch_sub(place.bytes, Relaxed);
        }
    }

    /// Whether the card has nothing to do for us.
    #[cfg(test)]
    pub(super) fn idle(&self, card: &Card) -> bool {
        self.flights.is_empty() && lock(&card.jobs).is_empty() && lock(&card.moves).is_empty()
    }

    /// Sends some textures to other places.
    fn moves(&mut self, card: &Card) {
        let some = card.next_moves();
        if some.is_empty() {
            return;
        }
        // (Copies of whole textures nobody writes. What was in their places before is of no interest.)
        let (mut moves, mut held) = (Vec::with_capacity(some.len()), Vec::with_capacity(some.len()));
        for t in some {
            let Some(old) = t.there() else { continue };
            if card.is_resting_heap(old.place) {
                continue;
            }
            // Wave D2.7.4: on-card compaction only packs into EXISTING non-closing heaps (never calls `CreateHeap`
            // under pressure); only cross-pool `beside` <-> on-card migrations may allocate a fresh destination heap.
            let cross_pool = card.is_beside_heap(old.place) || (limit::beside() && card.left.load(Relaxed) < 0);
            let next = if cross_pool { t.make() } else { t.make_existing() };
            if let Some(new) = next {
                held.push(old);
                moves.push((t, new));
            } else if !cross_pool
                && let Some(Some(h)) = lock(&card.heaps).all[old.place.kind].get_mut(old.place.heap)
                && h.closing.is_some()
            {
                // Do not deny incoming textures the source's holes for `STUBBORN` seconds when we know it cannot empty.
                h.closing = None;
                h.rests = Some(Instant::now());
                card.counts.stubborn.fetch_add(1, Relaxed);
            }
        }
        if moves.is_empty() {
            return;
        }
        // SAFETY: two textures of one description each; both are held until the list has run.
        let copies = |list: &ID3D12GraphicsCommandList7| held.iter().zip(&moves).for_each(|(old, (_, new))| unsafe { list.CopyResource(&new.resource, &old.resource) });
        match self.record(card, copies) {
            Ok((value, recorded)) => self.flights.push_back(Flight { value, jobs: Vec::new(), moves, recorded, _held: held }),
            Err(why) => card.failed(&why),
        }
    }

    /// Everything until the fence's value `reached` is done.
    fn land(&mut self, card: &Card, reached: u64, done: &mut dyn FnMut(Done)) {
        while let Some(f) = self.flights.front() {
            if !super::submit::reached(reached, f.value) || super::crash::stopping() {
                break;
            }
            let f = self.flights.pop_front().expect("just seen");
            // A move list can have skip_empty alias jobs appended after submission. Publish moves first!
            for (t, new) in f.moves {
                card.counts.moved.fetch_add(1, Relaxed);
                card.counts.moved_bytes.fetch_add(new.place.bytes, Relaxed);
                *lock(&t.made) = Stand::There(new);
                done(Done::Moved(t));
            }
            for (job, copied) in f.jobs {
                done(if copied { Done::Filled(job) } else { Done::Rejected(job) });
            }
            self.idle.push(f.recorded);
        }
    }

    fn record_opt(&mut self, card: &Card, what: impl FnOnce(&ID3D12GraphicsCommandList7, &mut Pace) -> bool) -> Result<Option<(u64, Recorded)>, String> {
        // SAFETY: a list of our own whose last run is over.
        unsafe {
            let (allocator, list) = match self.idle.pop() {
                Some((a, l)) => {
                    a.Reset().map_err(err("the files' allocator again"))?;
                    l.Reset(&a, None).map_err(err("the files' list again"))?;
                    (a, l)
                }
                None => card.list()?,
            };
            let copied = what(&list, &mut self.pace);
            list.Close().map_err(err("the files' list"))?;
            if card.options.skip_empty && !copied {
                self.idle.push((allocator, list));
                return Ok(None);
            }
            Ok(Some((card.execute(&list)?, (allocator, list))))
        }
    }

    fn record(&mut self, card: &Card, what: impl FnOnce(&ID3D12GraphicsCommandList7)) -> Result<(u64, Recorded), String> {
        // SAFETY: a list of our own whose last run is over.
        unsafe {
            let (allocator, list) = match self.idle.pop() {
                Some((a, l)) => {
                    a.Reset().map_err(err("the files' allocator again"))?;
                    l.Reset(&a, None).map_err(err("the files' list again"))?;
                    (a, l)
                }
                None => card.list()?,
            };
            what(&list);
            list.Close().map_err(err("the files' list"))?;
            Ok((card.execute(&list)?, (allocator, list)))
        }
    }

    /// Gives back what nobody has used for a while.
    fn tidy(card: &Card) {
        let mut gone = Vec::new();
        let short = card.short.load(Relaxed);
        let local = card::local_vram_snapshot();
        let proactive_clamp = crate::system::pool_size::stream_clamp_enabled()
            && local.headroom_target > 0
            && local.used > local.headroom_target;
        let over_budget = card.over_budget.load(Relaxed) || card::over_budget_bytes() > 0;
        let physical_overflow = card::physical_overflow_bytes() > 0;
        let base_ttl = adaptive_empty_ttl(short, over_budget, physical_overflow, adaptive_pace_on());
        let empty_ttl = if proactive_clamp { base_ttl.min(KEPT_PROACTIVE_CLAMP) } else { base_ttl };
        for (kind, kind_heaps) in lock(&card.heaps).all.iter_mut().enumerate() {
            let mut empty_spares = 0usize;
            for h in kind_heaps.iter_mut() {
                if let Some(inner) = h.as_ref()
                    && let Some(e) = inner.empty
                {
                    let excess_spare = (over_budget || short) && empty_spares >= 1;
                    // Under proactive pre-cliff clamping (`> headroom_target`), also yield the last aged empty
                    // large (`16/32 MiB`) heap after `1.0 s` while preserving 1 warm `4 MiB` small-texture spare.
                    let reclaim_big_spare = proactive_clamp && kind == 1 && e.elapsed() >= KEPT_PROACTIVE_CLAMP;
                    if inner.closing.is_some() || e.elapsed() >= empty_ttl || excess_spare || reclaim_big_spare {
                        card.counts.emptied.fetch_add(u64::from(inner.closing.is_some()), Relaxed);
                        gone.extend(h.take());
                    } else {
                        empty_spares += 1;
                    }
                }
            }
        }
        card.choose();
        let chunk_ttl = if short || over_budget { Duration::from_secs(1) } else { CHUNK_RESTS };
        let chunks = {
            let mut room = lock(&card.room);
            if room.used.is_some_and(|u| u.elapsed() >= KEPT) {
                room.now = None;
            }
            if room.all.len() > CHUNKS_KEPT {
                let active = room.now.as_ref().map(|(c, _)| c.clone());
                let mut drop_list = Vec::new();
                let mut kept = Vec::with_capacity(room.all.len());
                let mut kept_idle = 0usize;
                for (c, used_at) in room.all.drain(..) {
                    let is_active = active.as_ref().is_some_and(|a| Arc::ptr_eq(a, &c));
                    if !is_active && Arc::strong_count(&c) == 1 && (used_at.elapsed() >= chunk_ttl || lock(&c.taken).elapsed() >= chunk_ttl) {
                        if kept_idle < CHUNKS_KEPT {
                            kept_idle += 1;
                            kept.push((c, used_at));
                        } else {
                            drop_list.push(c);
                        }
                    } else {
                        kept.push((c, used_at));
                    }
                }
                room.all = kept;
                drop_list
            } else {
                Vec::new()
            }
        };
        // (Outside the locks, offloaded to `pc-files-drop` so WDDM `Deallocate2` never stalls the copy worker.)
        card.release_async(gone, chunks);
    }

    /// Sleeps until there is something to do.
    pub(super) fn wait(&self, card: &Card) {
        if let Some(f) = self.flights.front() {
            // SAFETY: our fence and event.
            let _ = unsafe { card.fence.SetEventOnCompletion(f.value, card.woken[1].0) };
        }
        // SAFETY: our events.
        unsafe { WaitForMultipleObjects(&[card.woken[0].0, card.woken[1].0], false, NAP.as_millis() as u32) };
    }
}

#[cfg(test)]
mod tests {
    use super::super::files_tiles::tests::{described, painted};
    use super::super::testgpu::Gpu;
    use super::*;

    #[test]
    fn stretches_are_dealt_out_the_shortest_first_and_join_again() {
        let mut s = Stretches::of(100);
        assert_eq!((s.take(30), s.take(10), s.take(40), s.take(30)), (Some(0), Some(30), Some(40), None));
        s.give(0, 30);
        s.give(40, 40);
        // 0..30, 40..100: the shortest that is long enough.
        assert_eq!((s.longest, s.take(25), s.take(5)), (60, Some(0), Some(25)));
        s.give(30, 10);
        assert_eq!((s.longest, s.free.clone()), (70, BTreeMap::from([(30, 70)])));
        s.give(25, 5);
        s.give(0, 25);
        assert_eq!((s.longest, s.free.clone()), (100, BTreeMap::from([(0, 100)])));
        assert_eq!(s.take(100), Some(0));
        assert_eq!((s.longest, s.take(1)), (0, None));
    }

    /// The first levels of twenty 4096² textures in BC7: what the engine may ask for in one frame with its cap at 20.
    #[test]
    fn twenty_first_levels_leave_within_each_frames_bytes() {
        let (now, mut pace, mut sent) = (Instant::now(), Pace::default(), Vec::new());
        let mut waiting: Vec<(u64, bool, u64)> = (0..20).map(|n| (n, true, 16 << 20)).collect();
        while !waiting.is_empty() {
            pace.turn(sent.len() as u64 + 1, now);
            let goes = pace.picks(waiting.iter().copied());
            sent.push(goes.iter().filter(|&&g| g).count() * 16);
            let mut goes = goes.into_iter();
            waiting.retain(|_| goes.next() == Some(false));
            // (A second list in the same frame brings none of them.)
            assert!(!pace.picks(waiting.iter().copied()).contains(&true));
        }
        assert_eq!(sent, [48, 48, 48, 48, 48, 48, 32]);
    }

    #[test]
    fn what_shows_a_texture_first_does_not_wait_and_each_handle_keeps_its_order() {
        let mut pace = Pace::default();
        pace.turn(1, Instant::now());
        let jobs = [(1, true, 48 << 20), (3, true, 1 << 20), (4, false, 8 << 20), (3, false, 1 << 20), (5, true, 0)];
        assert_eq!(pace.picks(jobs.into_iter()), [true, false, true, false, true]);
    }

    #[test]
    fn a_frame_or_a_while_without_one_brings_new_bytes() {
        let (now, mut pace) = (Instant::now(), Pace::default());
        let mut goes = |frame, at| {
            pace.turn(frame, at);
            pace.picks([(1, true, FINER_A_FRAME)].into_iter()) == [true]
        };
        assert!(goes(1, now) && !goes(1, now + FRAME_MOST / 2));
        assert!(goes(2, now + FRAME_MOST / 2) && !goes(2, now + FRAME_MOST));
        assert!(goes(2, now + FRAME_MOST / 2 + FRAME_MOST));
    }

    #[test]
    fn what_somebody_waits_for_is_not_held() {
        let mut pace = Pace { spent: FINER_A_FRAME, hurried: vec![2], ..Pace::default() };
        let jobs = [(1, true, 16 << 20), (2, true, 16 << 20), (2, true, 1 << 20), (3, true, 1 << 20)];
        assert_eq!(pace.picks(jobs.into_iter()), [false, true, true, false]);
    }

    #[test]
    fn a_level_larger_than_a_frames_bytes_goes_first_or_waits() {
        let (now, mut pace) = (Instant::now(), Pace::default());
        pace.turn(1, now);
        assert_eq!(pace.picks([(1, true, 1 << 20), (2, true, 85 << 20)].into_iter()), [true, false]);
        pace.turn(2, now);
        assert_eq!(pace.picks([(2, true, 85 << 20), (3, true, 1 << 20)].into_iter()), [true, false]);
    }

    #[test]
    fn pacing_keeps_shared_consumers_behind_a_deferred_producer() {
        let mut pace = Pace { spent: FINER_A_FRAME, ..Pace::default() };
        let keys = [0u8; 3];
        let [producer, derivative, unrelated] = std::array::from_fn(|index| std::ptr::from_ref(&keys[index]).cast::<Tex>());
        let jobs = [
            PaceJob { handle: 1, into: Some(producer), kept: None, bytes: 1, finer: true },
            PaceJob { handle: 2, into: Some(producer), kept: None, bytes: 0, finer: false },
            PaceJob { handle: 3, into: Some(derivative), kept: Some(producer), bytes: 0, finer: false },
            PaceJob { handle: 4, into: Some(derivative), kept: None, bytes: 0, finer: false },
            PaceJob { handle: 5, into: Some(unrelated), kept: None, bytes: 1, finer: false },
        ];
        assert_eq!(pace.picks_with_limits(jobs.into_iter(), FINER_A_FRAME, AT_ONCE, true, false), [false, false, false, false, true]);
    }

    #[test]
    fn copy_pipeline_caps_batches_and_keeps_oversize_uploads_atomic() {
        let mut pace = Pace::default();
        let jobs = (0..100).map(|handle| (handle, false, 0));
        let picks = pace.test_picks(jobs, true, false);
        assert_eq!(picks.iter().filter(|&&go| go).count(), pipeline_jobs());

        let jobs = [(1, false, 12 << 20), (2, false, 8 << 20), (3, false, 0)];
        assert_eq!(pace.test_picks(jobs.into_iter(), true, false), [true, false, false]);
        let jobs = [(1, false, 20 << 20), (2, false, 0)];
        assert_eq!(pace.test_picks(jobs.into_iter(), true, false), [true, false]);

        pace.spent = FINER_A_FRAME;
        assert_eq!(pace.test_picks([(1, true, 8 << 20)].into_iter(), true, true), [true]);
    }

    #[test]
    fn copy_pipeline_retires_three_flights_then_sends_waiter_with_mip_producer() {
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::with_pipeline(&gpu.device, true).expect("a card");
        let mut worker = Worker::default();
        struct Gate(ID3D12Fence);
        impl Drop for Gate {
            fn drop(&mut self) {
                // SAFETY: this test fence gates only our copy queue.
                let _ = unsafe { self.0.Signal(1) };
            }
        }
        // SAFETY: a plain creation followed by a wait on our test fence.
        let gate = Gate(unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.expect("a fence"));
        unsafe { card.queue.Wait(&gate.0, 1) }.expect("a wait");

        let key = described(3, 256, 256, 1, 9, 71);
        let layout = tiles::layout(&key).expect("a layout");
        let (tiled, pixels) = painted(&layout, 21);
        let read = Read { bytes: &tiled, offset: 0, image: &layout, shift: 0 };
        let send = |handle, first, old: Option<&Arc<Tex>>| {
            let into = Tex::new(&card, &key, &layout, first);
            let end = old.map_or(layout.desc.mips, |tex| tex.held);
            let upload = card.lay(&into, &read, &read.pieces((first, end)).0).expect("upload").0;
            let kept = old.map(|tex| (tex.clone(), (end..layout.desc.mips).filter_map(|m| Card::common(tex, &into, m, 0)).collect()));
            card.send(Job { alias: false, whole: true, handle, into: into.clone(), uploads: vec![upload], kept, since: Instant::now() });
            into
        };
        for handle in 0..PIPELINE_FLIGHTS as u64 {
            send(handle, 0, None);
            worker.turn(&card, &mut |_| panic!("gate is still closed"));
        }
        send(4, 0, None);
        let coarse = send(5, 3, None);
        send(6, 0, None);
        let fine = send(7, 0, Some(&coarse));
        let waited = card.waits();
        card.first(|handle| handle == 7);
        worker.turn(&card, &mut |_| panic!("gate is still closed"));
        let before = worker.flights.len();
        let first: Vec<_> = lock(&card.jobs).first.iter().map(|job| job.handle).collect();

        // Unblock before any assertion to ensure test cleanup can retire the fence.
        unsafe { gate.0.Signal(1) }.expect("a signal");
        assert_eq!(before, PIPELINE_FLIGHTS);
        assert_eq!(first, [5, 7]);
        assert_eq!(settle(&card, &mut worker), [0, 1, 2, 5, 7, 4, 6]);
        assert_eq!(card.read(&fine, &layout, 4).as_ref(), Some(&pixels[&(4, 0)]));
        lock(&card.moves).push_back(Arc::downgrade(&fine));
        assert!(card.next_moves().is_empty());
        drop(waited);
        assert_eq!(card.next_moves().len(), 1);
        assert_eq!((gpu.complaints(), card.counts.failed.load(Relaxed)), (Vec::new(), 0));
    }

    fn settle(card: &Card, worker: &mut Worker) -> Vec<u64> {
        let mut done = Vec::new();
        loop {
            worker.turn(card, &mut |d| {
                if let Done::Filled(j) = d {
                    done.push(j.handle);
                }
            });
            if worker.idle(card) {
                return done;
            }
            worker.wait(card);
        }
    }

    /// Textures of the kinds there are in the files: filled by the copying queue in the layout they stay in, with levels of an older one, read back
    /// byte for byte, and their memory dealt out again; and the debug layer has nothing to say.
    #[test]
    fn textures_are_filled_and_read_back_as_they_were_painted() {
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        let mut worker = Worker::default();
        for (n, k) in [
            described(3, 512, 256, 1, 10, 98),
            described(3, 256, 256, 3, 9, 71),
            described(3, 60, 36, 1, 1, 28),
            described(3, 128, 128, 6, 8, 95),
            described(4, 64, 64, 32, 7, 28),
            described(3, 2048, 2048, 1, 12, 98),
        ]
        .into_iter()
        .enumerate()
        {
            let l = tiles::layout(&k).expect("a layout");
            let (tiled, painted) = painted(&l, 77 + n as u32);
            let read = Read { bytes: &tiled, offset: 0, image: &l, shift: 0 };
            // The levels from 2 on by themselves (of what has as many), then all, for which those are taken over.
            let first = if l.desc.mips > 4 && !tiles::volume(&l) { 2 } else { 0 };
            let old = Tex::new(&card, &k, &l, first);
            let (upload, done) = card.lay(&old, &read, &read.pieces((first, l.desc.mips)).0).expect("room");
            assert_eq!(done.len() as u32, (l.desc.mips - first) * tiles::slices(&l));
            let now = Instant::now();
            card.send(Job { alias: false, whole: true, handle: 1, into: old.clone(), uploads: vec![upload], kept: None, since: now });
            let new = Tex::new(&card, &k, &l, 0);
            let kept: Vec<(u32, u32)> = (first..l.desc.mips).flat_map(|m| (0..tiles::slices(&l)).map(move |s| (m, s))).filter_map(|(m, s)| Card::common(&old, &new, m, s)).collect();
            let uploads = if first > 0 { vec![card.lay(&new, &read, &read.pieces((0, first)).0).expect("room").0] } else { Vec::new() };
            card.send(Job { alias: false, whole: true, handle: 2, into: new.clone(), uploads, kept: Some((old.clone(), kept)), since: now });
            assert_eq!(settle(&card, &mut worker), [1, 2]);
            for level in 0..l.desc.mips {
                let want: Vec<u8> = (0..tiles::slices(&l)).flat_map(|s| painted[&(level, s)].clone()).collect();
                assert_eq!(card.read(&new, &l, level).expect("read"), want, "level {level} of {k:?}");
                assert_eq!(card.read(&old, &l, level), (level >= first).then_some(want), "level {level} of the older one");
            }
            // Views, with the file's levels.
            let mut view = [0u32; 10];
            (view[1], view[2], view[4], view[5]) = (if tiles::volume(&l) { 8 } else { 4 }, 0x1688, 1, l.desc.mips - 1);
            if l.desc.mips > 1 {
                let w = old.view(Some(&view)).expect("a view");
                assert_eq!((w[0], w[4], w[5]), (k[8], 1u32.max(first) - first, l.desc.mips - first.max(1)));
            }
            assert!(new.view(None).is_some());
            view[1] = if tiles::volume(&l) { 4 } else { 8 };
            assert!(new.view(Some(&view)).is_none(), "other dimensions");
            view[1] = 9;
            assert_eq!(new.view(Some(&view)).is_some(), l.slices == 6 && !tiles::volume(&l), "a cube");
        }
        println!("{}", card.line());
        let (all, _) = card.memory();
        settle(&card, &mut worker);
        assert_eq!(card.memory(), (all, all), "all of it is free again");
        // (Four of the older ones were asked for the two levels they do not have.)
        assert_eq!((gpu.complaints(), card.counts.failed.load(Relaxed)), (Vec::new(), 4 * 2), "{:?}", lock(&card.failures));
        println!("{:?}", card.budget());
    }

    /// With no room left on the card textures go beside it, and come back when there is room; they are the same everywhere.
    #[test]
    fn what_the_card_has_no_room_for_lies_beside_it() {
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        let mut worker = Worker::default();
        let k = described(3, 1024, 1024, 1, 11, 98);
        let l = tiles::layout(&k).expect("a layout");
        let (tiled, painted) = painted(&l, 5);
        let read = Read { bytes: &tiled, offset: 0, image: &l, shift: 0 };
        let mut textures = Vec::new();
        let mut fill = |worker: &mut Worker, n: u64| {
            let t = Tex::new(&card, &k, &l, 0);
            let upload = card.lay(&t, &read, &read.pieces((0, l.desc.mips)).0).expect("room").0;
            card.send(Job { alias: false, whole: true, handle: n, into: t.clone(), uploads: vec![upload], kept: None, since: Instant::now() });
            settle(&card, worker);
            textures.push(t);
        };
        limit::set_beside(true);
        card.left.store(i64::MAX, Relaxed);
        fill(&mut worker, 0);
        assert_eq!((card.memory().0, card.memory_beside().0), (HEAP[1], 0));
        // (What is free of a heap on the card is taken first.)
        card.left.store(0, Relaxed);
        (1..40).for_each(|n| fill(&mut worker, n));
        assert_eq!(card.memory().0, HEAP[1]);
        assert!(card.memory_beside().0 >= HEAP[1], "{}", card.line());
        // More than the card is to have: what is left there goes as well.
        card.left.store(-1, Relaxed);
        let mut until = |so: &dyn Fn() -> bool| {
            let began = Instant::now();
            while !so() && began.elapsed() < Duration::from_secs(5) {
                worker.turn(&card, &mut |_| ());
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(so(), "{}", card.line());
        };
        until(&|| card.memory().0 == 0);
        for t in &textures {
            assert_eq!(card.read(t, &l, 0).expect("read"), painted[&(0, 0)]);
        }
        // Room again.
        card.left.store(1 << 40, Relaxed);
        until(&|| card.memory_beside().0 == 0);
        limit::set_beside(false);
        for t in &textures {
            assert_eq!(card.read(t, &l, 0).expect("read"), painted[&(0, 0)]);
        }
        assert_eq!((gpu.complaints(), card.counts.failed.load(Relaxed)), (Vec::new(), 0), "{:?}", lock(&card.failures));
    }

    /// Many textures, most of which go again: those that are left move together, are the same as before, and the memory goes back.
    #[test]
    fn what_is_left_in_many_heaps_moves_into_few() {
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        let mut worker = Worker::default();
        let kinds = [described(3, 1024, 1024, 1, 11, 98), described(3, 128, 128, 1, 8, 28)];
        let mut all = Vec::new();
        for n in 0..960u32 {
            let k = kinds[usize::from(n >= 160)];
            let l = tiles::layout(&k).expect("a layout");
            let t = Tex::new(&card, &k, &l, 0);
            // (A few are looked into later.)
            let shown = n % 40 == 7;
            let mut painted_ = BTreeMap::new();
            let mut uploads = Vec::new();
            if shown {
                let (tiled, pieces) = painted(&l, n);
                let read = Read { bytes: &tiled, offset: 0, image: &l, shift: 0 };
                uploads.push(card.lay(&t, &read, &read.pieces((0, l.desc.mips)).0).expect("room").0);
                painted_ = pieces;
            }
            card.send(Job { alias: false, whole: true, handle: u64::from(n), into: t.clone(), uploads, kept: None, since: Instant::now() });
            all.push((t, l, painted_));
        }
        settle(&card, &mut worker);
        let (before, _) = card.memory();
        let was: Vec<Arc<Made>> = all.iter().filter(|(.., p)| !p.is_empty()).filter_map(|(t, ..)| t.there()).collect();
        // One of eight stays, among them those that are looked into.
        let mut n = 0;
        all.retain(|(.., p)| {
            n += 1;
            n % 8 == 0 || !p.is_empty()
        });
        let began = Instant::now();
        let mut moved = 0;
        while began.elapsed() < Duration::from_secs(8) {
            worker.turn(&card, &mut |d| moved += usize::from(matches!(d, Done::Moved(_))));
            worker.wait(&card);
            // (What was shown is held for some frames in the game.)
            let (all, free) = card.memory();
            if was.is_empty() && all < before / 3 && free < all / 2 {
                break;
            }
            if began.elapsed() > Duration::from_secs(1) && !was.is_empty() {
                break;
            }
        }
        drop(was);
        while began.elapsed() < Duration::from_secs(8) && card.memory().0 >= before / 3 {
            worker.turn(&card, &mut |d| moved += usize::from(matches!(d, Done::Moved(_))));
            worker.wait(&card);
        }
        println!("{} -> {} MiB, {moved} moved: {}", before >> 20, card.memory().0 >> 20, card.line());
        assert!(moved > 20 && card.memory().0 < before / 3, "{}", card.line());
        settle(&card, &mut worker);
        for (t, l, pieces) in all.iter().filter(|(.., p)| !p.is_empty()) {
            for level in 0..l.desc.mips {
                assert!(card.read(t, l, level).expect("read") == pieces[&(level, 0)], "level {level}");
            }
        }
        assert_eq!((gpu.complaints(), card.counts.failed.load(Relaxed)), (Vec::new(), 0));
    }

    /// Of an sRGB texture and one without a kind of numbers, views of every kind its bits are read as.
    #[test]
    fn a_texture_shows_as_any_of_its_family() {
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        for (format, views, not) in [(99, vec![98, 99, 0], 71), (70, vec![71, 72], 0), (29, vec![28, 29, 30], 24)] {
            let k = described(3, 64, 64, 1, 7, format);
            let t = Tex::new(&card, &k, &tiles::layout(&k).expect("a layout"), 1);
            let made = t.there().expect("a texture");
            let heap: ID3D12DescriptorHeap = {
                let desc = D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, NumDescriptors: 1, ..Default::default() };
                // SAFETY: a plain creation.
                unsafe { gpu.device.CreateDescriptorHeap(&desc) }.expect("a heap")
            };
            let view = |f: u32| t.view(Some(&[f, 4, 0x1688, 0, 0, 7, 0, 0, 0, 0]));
            for f in views {
                let w = view(f).unwrap_or_else(|| panic!("{format} as {f}"));
                assert_eq!((w[4], w[5]), (0, 6));
                let desc = super::super::textures::as_desc::<D3D12_SHADER_RESOURCE_VIEW_DESC, 10>(&w);
                // SAFETY: a view of a live texture in a heap of ours.
                unsafe { gpu.device.CreateShaderResourceView(&made.resource, Some(&desc), heap.GetCPUDescriptorHandleForHeapStart()) };
            }
            assert!(view(not).is_none(), "{format} as {not}");
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn pace_budgets_uncap_healthy_vram_and_throttle_when_short() {
        assert_eq!(pace_budgets(false, false, None, None), (96 << 20, 128 << 20));
        assert_eq!(pace_budgets(true, false, None, None), (48 << 20, 64 << 20));
        assert_eq!(pace_budgets(true, true, None, None), (12 << 20, 24 << 20));
        assert_eq!(pace_budgets(true, true, Some(128), None), (128 << 20, 128 << 20));
        let mut pace = Pace::default();
        pace.turn(1, Instant::now());
        // Healthy 96 MiB budget accepts three 32 MiB finer upgrades in one frame, deferring the fourth (and its follow-up).
        let (finer, at_once) = pace_budgets(false, false, None, None);
        let jobs = [(1, true, 32 << 20), (2, true, 32 << 20), (3, true, 32 << 20), (4, true, 32 << 20), (4, false, 1 << 20)];
        assert_eq!(pace.picks_with(jobs.into_iter(), finer, at_once), vec![true, true, true, false, false]);
        // D2.5.2: slack-aware defrag thresholds (zero deadlock AND zero heap-ping-pong churn):
        // over-budget `(3 * HEAP).max(all / 10)` + `(16, 2 MiB)` + `KEPT_OVER = 1500 ms`;
        // short `(2 * HEAP).max(all / 12)` + `(48, 8 MiB)`.
        assert_eq!(choose_min_free(HEAP[1], 736 << 20, true, false), 64 << 20);
        assert_eq!(choose_min_free(HEAP[1], 736 << 20, true, true), 96 << 20);
        assert_eq!(choose_min_free(HEAP[1], 736 << 20, false, false), 92 << 20);
        assert_eq!(choose_min_free(HEAP[0], 360 << 20, true, false), (360 << 20) / 12);
        assert_eq!(choose_min_free(HEAP[0], 360 << 20, true, true), (360 << 20) / 10);
        assert_eq!(next_moves_limits(false, false), (48, 8 << 20));
        assert_eq!(next_moves_limits(true, false), (48, 8 << 20));
        assert_eq!(next_moves_limits(true, true), (16, 2 << 20));
        assert_eq!(next_moves_limits_adaptive(true, true, false), (16, 2 << 20));
        assert_eq!(next_moves_limits_adaptive(true, true, true), (8, 1 << 20));
        assert_eq!(adaptive_empty_ttl(true, true, false, true), KEPT_OVER_STEADY);
        assert_eq!(adaptive_empty_ttl(true, true, true, true), KEPT_OVER);
        assert_eq!(adaptive_empty_ttl(true, true, false, false), KEPT_OVER);
        assert_eq!(KEPT_OVER_STEADY, Duration::from_secs(2));
        assert_eq!(KEPT_OVER, Duration::from_millis(1500));
        assert_eq!(heap_cap_for(1, false, true), 32 << 20);
        assert_eq!(heap_cap_for(1, true, true), 16 << 20);
        assert_eq!(heap_cap_for(1, true, false), 32 << 20);
        assert_eq!(heap_cap_for(0, true, true), 4 << 20);
    }

    #[test]
    fn wave_d274_over_budget_16mib_heaps_defrag_no_grow_and_async_drops() {
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        // 1. Over-budget kind=1 heap allocation uses `HEAP_BIG_OVER` (16 MiB) when adaptive pacing is enabled.
        card.over_budget.store(true, Relaxed);
        let k = described(3, 1024, 1024, 1, 11, 98);
        let l = tiles::layout(&k).expect("a layout");
        let t1 = Tex::new(&card, &k, &l, 0);
        assert!(t1.there().is_some(), "placed texture allocation failed");
        let expected_cap = heap_cap_for(1, true, adaptive_pace_on());
        assert_eq!(card.memory().0, expected_cap, "over-budget big heap must match heap_cap_for");

        // 2. Defrag `make_existing()` MUST NOT allocate a new heap when the only existing heap is closing!
        for h in lock(&card.heaps).all[1].iter_mut().flatten() {
            h.closing = Some(Instant::now());
        }
        let t2 = Tex::new(&card, &k, &l, 0);
        assert!(t2.make_existing().is_none(), "make_existing() must never call CreateHeap when no open heap fits");
        assert_eq!(card.memory().0, expected_cap, "heap count/bytes must stay unchanged after make_existing() miss");
        assert_eq!(card.counts.failed.load(Relaxed), 0, "make_existing() miss must not increment failure count");

        // 3. Re-open heap, drop `t1`, verify `Worker::collect` recycles stretch BEFORE next `t2.there()` so no 2nd heap grows.
        for h in lock(&card.heaps).all[1].iter_mut().flatten() {
            h.closing = None;
        }
        drop(t1);
        Worker::collect(&card);
        assert!(t2.there().is_some());
        assert_eq!(card.memory().0, expected_cap, "recycled grave stretch must reuse existing heap");
        drop(t2);
        Worker::collect(&card);
        // 4. Async heap drop via `trim_empties()` + `drain_drops()` releases cleanly with 0 D3D12-Debug complaints.
        let back = Instant::now() - Duration::from_secs(2);
        for h in lock(&card.heaps).all[1].iter_mut().flatten() {
            h.empty = Some(back);
        }
        let (freed, bytes) = card.trim_empties(Duration::from_millis(200), 0);
        assert_eq!((freed, bytes), (1, expected_cap));
        card.drain_drops();
        assert_eq!(card.memory().0, 0);
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn wave_d272_trim_empties_respects_age_and_warm_spare() {
        let Some(gpu) = Gpu::get() else { return };
        let card = Card::new(&gpu.device).expect("a card");
        let k = described(3, 1024, 1024, 1, 11, 98);
        let l = tiles::layout(&k).expect("a layout");
        // Allocate 1024x1024 BC7 textures (~1.33 MiB each) via `t.there()` (bounded at 64 max) until 2 big 32 MiB heaps exist.
        let mut texs = Vec::new();
        for _ in 0..64 {
            let t = Tex::new(&card, &k, &l, 0);
            assert!(t.there().is_some(), "placed texture allocation failed");
            texs.push(t);
            if card.memory().0 >= 2 * HEAP[1] {
                break;
            }
        }
        let (all_before, _) = card.memory();
        assert!(all_before >= 2 * HEAP[1], "expected at least 2 big heaps, got {}", all_before >> 20);
        drop(texs);
        Worker::collect(&card);
        // Backdate all empty heaps to 400 ms ago so we can deterministically test min_age + keep_spare_per_kind.
        let back = Instant::now() - Duration::from_millis(400);
        let mut empty_count = 0usize;
        for h in lock(&card.heaps).all[1].iter_mut().flatten() {
            if h.used == 0 {
                h.empty = Some(back);
                empty_count += 1;
            }
        }
        assert!(empty_count >= 2, "expected >=2 empty big heaps after collect, got {empty_count}");
        // 1. min_age = 500 ms -> neither heap is old enough (0 freed).
        assert_eq!(card.trim_empties(Duration::from_millis(500), 0), (0, 0));
        // 2. min_age = 200 ms, keep_spare = 1 -> frees excess empty heap(s), preserves 1 warm spare!
        let (freed1, bytes1) = card.trim_empties(Duration::from_millis(200), 1);
        assert!(freed1 >= 1 && bytes1 >= HEAP[1], "expected >=1 excess heap freed, got ({freed1}, {bytes1})");
        assert_eq!(card.memory().0, HEAP[1], "must preserve 1 warm spare empty heap");
        // 3. Second call with keep_spare = 1 frees 0 (warm spare stays intact).
        assert_eq!(card.trim_empties(Duration::from_millis(200), 1), (0, 0));
        // 4. Severe emergency (keep_spare = 0) drains the final spare cleanly.
        let (freed2, bytes2) = card.trim_empties(Duration::from_millis(200), 0);
        assert_eq!((freed2, bytes2), (1, HEAP[1]));
        assert_eq!(card.memory().0, 0);
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn wave_d29_proactive_finer_pause_preserves_base_loads() {
        let physical = 5920 << 20;
        let dxgi_budget = 5152 << 20;
        let headroom_target = 5570 << 20;
        let snap = |used: u64| card::LocalVram { used, dxgi_budget, physical, headroom_target };

        // 1. Disabled on >= 12 GiB or when PROSECCO_STREAM_CLAMP=0.
        assert!(!update_finer_pause(false, false, snap(6000 << 20)));
        assert!(!update_finer_pause(
            false,
            true,
            card::LocalVram { used: 15 << 30, dxgi_budget: 14 << 30, physical: 16 << 30, headroom_target: 14 << 30 }
        ));

        // 2. Wave D2.9.2: stays UNTHROTTLED in steady `headroom..physical` (5,570..5,920 MiB) to keep 0 staging stalls;
        //    only throttles above physical VRAM (`> 5,920 MiB`), with 128 MiB resume hysteresis (`<= 5,792 MiB`).
        let mut paused = update_finer_pause(false, true, snap(5700 << 20));
        assert!(!paused);
        paused = update_finer_pause(paused, true, snap(physical));
        assert!(!paused);
        paused = update_finer_pause(paused, true, snap(physical + (1 << 20)));
        assert!(paused);
        // Dropping 64 MiB below physical stays throttled (still > physical - 128 MiB).
        paused = update_finer_pause(paused, true, snap(physical - (64 << 20)));
        assert!(paused);
        // Dropping >= 128 MiB below physical resumes full `12/48/96 MiB/f` streaming cleanly.
        paused = update_finer_pause(paused, true, snap(physical - FINER_PAUSE_HYSTERESIS));
        assert!(!paused);

        // 3. While throttled (`FINER_A_FRAME_CLAMPED = 8 MiB/f`, 240 MiB/s), finer upgrades still drain cleanly
        //    without starving the 16 staging chunks, and mandatory base loads ALWAYS run immediately!
        let (finer_budget, at_once) = pace_budgets_with_pause(true, true, true, None, None);
        assert_eq!((finer_budget, at_once), (FINER_A_FRAME_CLAMPED, AT_ONCE_OVER));
        let mut pace = Pace::default();
        pace.turn(1, Instant::now());
        // Job 1: first finer upgrade (8 MiB -> drains forward)
        // Job 2: mandatory base load (must run!)
        // Job 3: second finer upgrade (exceeds 8 MiB/f -> paced to next frame!)
        // Job 4: mandatory base load (must run!)
        let jobs = [(1, true, 8 << 20), (2, false, 4 << 20), (3, true, 8 << 20), (4, false, 4 << 20)];
        assert_eq!(pace.picks_with(jobs.into_iter(), finer_budget, at_once), vec![true, true, false, true]);
    }

    #[test]
    fn wave_d3_compaction_preview_packs_and_reopens_source_on_lost_holes() {
        // 1. Unit test `packs()` against exact Stretches spans (excludes source's own free space).
        let hole = |bytes| Some(Stretches::of(bytes));
        let holes = [hole(32), hole(8), hole(4)];
        assert!(!packs(&holes, 0, &[(0, 6), (6, 6)]));
        assert!(packs(&[hole(32), hole(6), hole(6)], 0, &[(0, 6), (6, 6)]));
        assert!(!packs(&[hole(32), None, hole(4)], 0, &[(0, 8)]));
        let mut first = Stretches::of(12);
        let _ = first.take(4);
        let _ = first.take(2);
        first.give(0, 4);
        assert!(packs(&[hole(32), Some(first)], 0, &[(0, 4), (4, 6)]));

        let Some(gpu) = Gpu::get() else { return };
        if !defrag_preview_on() {
            return;
        }
        // 2. Impossible compaction (disjoint 4 MiB holes cannot hold an 8 MiB source texture) is NOT queued!
        {
            let card = Card::new(&gpu.device).unwrap();
            card.short.store(true, Relaxed);
            // 11 full 32 MiB heaps (88 x 4 MiB, heaps 0..=10) + 1 source heap (heap 11) holding 8 MiB (24 MiB free).
            // Free 1 disjoint 4 MiB hole in each of heaps 0..=10 (each stays at 28 MiB > 3/4 cap so none is a candidate):
            // 44 MiB + 24 MiB in source = 68 MiB >= choose_min_free(32 MiB, 384 MiB, true, false) = 64 MiB,
            // yet no single 4 MiB hole can hold the 8 MiB source texture!
            let reserve = || card.take_with(1, HEAP[1] / 8, &Weak::new(), true).unwrap().unwrap().1;
            let places: Vec<_> = (0..88).map(|_| reserve()).collect();
            let (_, source) = card.take_with(1, HEAP[1] / 4, &Weak::new(), true).unwrap().unwrap();
            assert_eq!(source.heap, 11);
            for heap_idx in 0..11 {
                card.give(places[heap_idx * 8]);
            }
            card.choose();
            assert!(lock(&card.moves).is_empty(), "impossible 8 MiB move into 4 MiB holes must not be queued");
            assert!(lock(&card.heaps).all[1][source.heap].as_ref().unwrap().closing.is_none());
        }
        // 3. When the emptiest heap cannot fit its 8 MiB texture, `choose()` picks another source whose 4 MiB textures DO fit!
        {
            let card = Card::new(&gpu.device).unwrap();
            card.short.store(true, Relaxed);
            let reserve = || card.take_with(1, HEAP[1] / 8, &Weak::new(), true).unwrap().unwrap().1;
            // Fill heaps 0, 1, 2 first (24 x 4 MiB) BEFORE opening heap 3 (8 MiB, 24 MiB free)
            // so the 4 MiB allocations never land inside heap 3's 24 MiB hole!
            let places: Vec<_> = (0..24).map(|_| reserve()).collect();
            let (_, source) = card.take_with(1, HEAP[1] / 4, &Weak::new(), true).unwrap().unwrap();
            assert_eq!(source.heap, 3);
            // Punch 4 disjoint 4 MiB holes in each of heaps 0, 1, 2 (3 x 16 = 48 MiB) + 24 MiB in heap 3 = 72 MiB free >= 64 MiB.
            // Heap 3 (8 MiB, emptiest) cannot fit in disjoint 4 MiB holes, so `choose()` skips it and picks heap 0's four 4 MiB pieces!
            for i in (0..24).step_by(2) {
                card.give(places[i]);
            }
            card.choose();
            assert_eq!(lock(&card.moves).len(), 4, "must pick heap 0's four 4 MiB pieces when 8 MiB heap 3 cannot fit");
            let h = lock(&card.heaps);
            assert!(h.all[1][source.heap].as_ref().unwrap().closing.is_none());
            assert!(h.all[1][places[0].heap].as_ref().unwrap().closing.is_some());
        }
        // 4. When streaming steals planned holes before `Worker::moves`, source heap reopens immediately (`stubborn += 1`).
        {
            let card = Card::new(&gpu.device).unwrap();
            card.short.store(true, Relaxed);
            let reserve = || card.take_with(1, HEAP[1] / 8, &Weak::new(), true).unwrap().unwrap().1;
            let places: Vec<_> = (0..24).map(|_| reserve()).collect(); // heaps 0, 1, 2
            let key = described(3, 2048, 1024, 1, 1, 28); // 8 MiB texture
            let tex = Tex::new(&card, &key, &tiles::layout(&key).unwrap(), 0);
            let old = tex.there().unwrap(); // heap 3: 8 MiB used, 24 MiB free
            // Free two contiguous 8 MiB holes in heap 0 (16 MiB) + 16 MiB in heap 1 + 16 MiB in heap 2 = 48 + 24 = 72 MiB >= 64 MiB.
            for i in [0, 1, 4, 5, 8, 9, 12, 13, 16, 17, 20, 21] {
                card.give(places[i]);
            }
            card.choose();
            assert_eq!(lock(&card.moves).len(), 1);
            assert!(lock(&card.heaps).all[1][old.place.heap].as_ref().unwrap().closing.is_some());
            // Concurrent streaming steals all six 8 MiB holes before `Worker::moves` runs.
            for _ in 0..6 {
                let (_, p) = card.take_with(1, old.place.bytes, &Weak::new(), false).unwrap().unwrap();
                assert_ne!(p.heap, old.place.heap);
            }
            Worker::default().moves(&card);
            assert!(Arc::ptr_eq(&old, &tex.there().unwrap()));
            assert_eq!(card.counts.failed.load(Relaxed), 0);
            assert!(lock(&card.heaps).all[1][old.place.heap].as_ref().unwrap().closing.is_none());
            assert_eq!(card.counts.stubborn.load(Relaxed), 1);
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn wave_d32_over_budget_tight_slack_and_cross_kind_drain() {
        // 0. Wave D3.3: opt-in OFF by default so D3.1 MOVES_STRAINED + warm spares remain active unless explicitly opted in.
        assert!(!defrag_v2_from(None));
        assert!(!defrag_v2_from(Some("0")));
        assert!(!defrag_v2_from(Some("off")));
        assert!(defrag_v2_from(Some("1")));
        assert!(defrag_v2_from(Some("true")));

        // 1. Over-budget free-slack threshold tightens from max(3*16=48M, all/10=110M) -> max(2*16=32M, all/12=92M).
        let all_1108 = 1108 << 20;
        let h16 = 16 << 20;
        assert_eq!(choose_min_free_v2(h16, all_1108, true, true, false), all_1108 / 10);
        assert_eq!(choose_min_free_v2(h16, all_1108, true, true, true), all_1108 / 12);
        // On small total (200 MiB), floor drops from 3*16=48 MiB -> 2*16=32 MiB.
        assert_eq!(choose_min_free_v2(h16, 200 << 20, true, true, false), 48 << 20);
        assert_eq!(choose_min_free_v2(h16, 200 << 20, true, true, true), 32 << 20);

        // 2. Strained over-budget defrag lifts from MOVES_STRAINED (8, 1M) -> MOVES_OVER (16, 2M) ONLY when free >= 128 MiB.
        assert_eq!(next_moves_limits_v2(true, true, true, 127 << 20, true), MOVES_STRAINED);
        assert_eq!(next_moves_limits_v2(true, true, true, 128 << 20, true), MOVES_OVER);
        assert_eq!(next_moves_limits_v2(true, true, true, 166 << 20, true), MOVES_OVER);
        assert_eq!(next_moves_limits_v2(true, true, true, 166 << 20, false), MOVES_STRAINED, "kill-switch LARP_PC_FILES_DEFRAG_V2=0 keeps MOVES_STRAINED");
    }
}
