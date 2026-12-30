//! Every view the game's programs can ask for, by the number they ask with (`docs/PC_RENDER.md`, "Views").
//!
//! The engine keeps its persistent views in one heap and names a view by its place there; the finished programs index the card's heap
//! with the same number. So slot `n` here is record `n` there, written when the engine writes the record ([`Views::record`], from the one
//! function every creator ends in). Behind the title's slots lie ours: the arena as one raw view, the four views every signature has
//! (tables, shifts, a null, strides), and a ring for the views of one draw ([`Blocks`]).
//!
//! Two heaps hold the same slots: the one programs see and a plain one that runs of views are copied from (reading the seen one is slow).
//!
//! A program gets its views by a table of **words**, one for each entry: the slot's number, for a raw view with its shift, or the short
//! address of constants. The engine's ready tables are runs of its persistent records, so the words of all of those, in their order, are
//! those tables' words already ([`Views::table`]): nothing is copied for them, and a record written anew is right in every table.
//!
//! What the engine puts into a ready table is as a rule a copy of another persistent record, once a frame each. The place in the table has
//! no view of its own then: its words name the other's ([`Views::entry`], [`Places`]). A persistent view itself is always in the slot with its
//! place's number, for programs that find that number in the game's data.
//!
//! A texture of the game's files can take milliseconds to be there: its slot holds nothing until it is. All of them are ours ([`Files`], which
//! tells the slots when something has come, [`Shows`]): those the engine streams, those it loads with a resource, and those it writes itself into
//! memory of its own. A texture the game draws or computes is made when it first does ([`Textures::of`]): its slots hold nothing until then
//! ([`Views::born`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use super::cvv;
use super::decode::{self, BufferView, Form, Why};
use super::fast::Map;
use super::files::{self, FileTexture, Files, For, Seen, Shows};
use super::places::Places;
use super::records::{self, SHAPES, Says, Shapes, Words};
use super::resources::{self, Hears, Name, What};
use super::samplers::{self, Samplers};
use super::slow::{self, On};
use super::space::{Space, Wants};
use super::textures::{Shape, Tex, Textures, as_desc};
use crate::d3d::err;
use crate::system::pieces;
use crate::title::get;

/// Slots of the title's records (`view_heap_layout.hlsli`: the numbers are built into the programs).
pub(crate) const TITLE: u32 = 606_782;
/// Beside the length of a buffer view: it is one for writing.
const UNORDERED: u32 = 1 << 31;
/// A view of nothing.
pub(crate) const NULL: u32 = 606_782;
/// The first 2 GiB of the title's space as one raw view: the arena, whose pieces are named by their address in the table's word.
pub(crate) const ARENA: u32 = 606_783;
/// t252..t255 of every root signature.
pub(crate) const SYSTEM: u32 = 606_784;
const RING: u32 = SYSTEM + 4;
pub(crate) const SLOTS: u32 = 1_000_000;
/// Views a recorder takes at a time.
pub(crate) const BLOCK: u32 = 256;
/// Bytes the arena's view shows.
pub(crate) const ARENA_BYTES: u64 = 0x7fff_0000;
/// Entries of the shift and stride lists.
const LISTED: u32 = 1 << 21;
/// No card's address has more bits.
const ADDRESS: u32 = 48;
/// Samplers of the title's heap.
pub(crate) const SAMPLERS: u32 = 128;
/// Samplers of ours: programs name them by number too, some with a number of up to eleven bits.
const SAMPLER_SLOTS: u32 = 2048;

/// What a sampler slot has before the engine writes one there: linear, and past the engine's own slots, which nobody ever writes, clamped. A program
/// that works out such a number (VK names decals) would otherwise mix in the texture's opposite edge. Adapted from VK v0.9.2 #1272 (GPL-3.0-or-later).
/// `clamp`: rollback `LARP_PC_SAMPLER_CLAMP=0`, all of them wrap.
fn fallback_sampler(slot: u32, clamp: bool) -> D3D12_SAMPLER_DESC {
    let past = if clamp && slot >= SAMPLERS { D3D12_TEXTURE_ADDRESS_MODE_CLAMP } else { D3D12_TEXTURE_ADDRESS_MODE_WRAP };
    D3D12_SAMPLER_DESC {
        Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
        AddressU: past,
        AddressV: past,
        AddressW: past,
        MaxAnisotropy: 1,
        MaxLOD: f32::MAX,
        ..Default::default()
    }
}
/// Frames after which no list reads a view that was written over, or a place that was given back.
pub(super) const FRAMES: u64 = 6;
/// Frames a retired `Tex` remains untouched in `Views::keeps` before the non-blocking zombie reaper nulls its descriptor
/// (`18` frames + `FRAMES` (`6`) in `Views::old` = `24` frames / `~800 ms` total after `Textures::let_go()`).
const ZOMBIE_REAP_FRAMES: u64 = 18;
/// Sweep cadence in frames for `Views::reap_retired_ours()`.
const ZOMBIE_REAP_PERIOD: u64 = 30;

/// Reaps retired `Keep::Ours` zombie `Arc<Tex>` references pinned in persistent descriptor slots (`LARP_REAP_ZOMBIE_VIEWS=0` disables).
fn reap_zombie_views_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_REAP_ZOMBIE_VIEWS")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}
/// The same for a block of the ring. (The engine lets the card fall two frames behind at most: it has its ready tables twice.)
const RING_FRAMES: usize = 4;
/// Frames in which every persistent slot is looked at once ([`Views::look_through`]).
const ROUND: u32 = 32;

fn sweep_opt_word(value: Option<&str>) -> bool {
    super::dlss_inputs::unless_off(value)
}

/// `LARP_PC_VIEWS_SWEEP_OPT=0`: [`Views::look_through`] locks a shard for every occupied slot again instead of grouping by shard.
fn sweep_opt() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| sweep_opt_word(std::env::var("LARP_PC_VIEWS_SWEEP_OPT").ok().as_deref()))
}
/// How long after a buffer's views the engine has said that it made the buffer.
const ANNOUNCED: Duration = Duration::from_micros(200);
/// The bytes of the persistent records' words at the beginning of the tables' buffer: once plain, once with the shifts of raw views.
pub(crate) const WORDS: u64 = (2 * 4 * TITLE as u64).next_multiple_of(65536);
/// A word with this bit names bytes: the rest is a short address divided by 16.
pub(crate) const BYTES: u32 = 1 << 31;

/// Lazy 32 MiB `Copies` allocation (`LARP_LAZY_COPIES=0` eagerly backs it at startup). Saves 32 MiB `GPU_UPLOAD` VRAM until first needed.
fn lazy_copies_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("LARP_LAZY_COPIES"))
}

/// The word that names constants or raw bytes at a short address.
#[inline]
pub(crate) fn short_word(short: u64) -> u32 {
    BYTES | (short / 16) as u32
}

/// Adjacent source slots can share a range. Repeated slots (including nulls) must be copied again.
#[inline]
pub(super) fn copy_spans(slots: &[u32]) -> impl Iterator<Item = (u32, u32)> + '_ {
    slots.chunk_by(|a, b| *a + 1 == *b).map(|span| (span[0], span.len() as u32))
}

/// The unsigned format with the layout of a 16-bit float or signed one.
fn unsigned_twin(format: u32) -> Option<u32> {
    match format {
        10 | 14 => Some(12),
        34 | 38 => Some(36),
        54 | 59 => Some(57),
        _ => None,
    }
}

/// A buffer of ours the processor writes in place.
pub(crate) struct Mapped {
    pub(crate) resource: ID3D12Resource,
    pub(crate) va: u64,
    pub(crate) cpu: usize,
    pub(crate) bytes: u64,
    /// Its address in the title's space, below [`super::space::SHORT`] (0: it has none).
    pub(crate) short: u64,
}

impl Mapped {
    pub(crate) fn new(device: &ID3D12Device, bytes: u64) -> Result<Mapped, String> {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut r: Option<ID3D12Resource> = None;
        let heap = D3D12_HEAP_DESC {
            SizeInBytes: bytes.next_multiple_of(D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT.into()),
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_GPU_UPLOAD, ..Default::default() },
            Alignment: D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT.into(),
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
        };
        // SAFETY: a plain creation, mapped for good.
        unsafe {
            let mut placed_heap = None;
            if cvv::by_windows(device) {
                device.CreateCommittedResource(&heap.Properties, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut r)
            } else {
                // (The buffer keeps its heap.)
                let h = cvv::heap(device, &heap)?;
                let res = device.CreatePlacedResource(&h, 0, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut r);
                placed_heap = Some(h);
                res
            }
            .map_err(err("a mapped buffer"))?;
            let resource = r.ok_or("no buffer")?;
            // Wave D2.7.1: pin every-draw GPU-visible control buffers (`views.shifts`, `views.strides`, `rays.places`,
            // `recorder.nothing`, ~20 MiB total) to WDDM `MAXIMUM` residency priority (gated by `LARP_RESIDENCY_PRIORITY=0`)
            // so transient >5.15 GiB spikes can never strand an every-draw lookup table in system RAM over PCIe.
            if let Some(h) = &placed_heap {
                super::card::stays(device, h, true);
            } else {
                super::card::stays_resource(device, &resource, true);
            }
            let mut cpu = std::ptr::null_mut();
            resource.Map(0, None, Some(&mut cpu)).map_err(err("its mapping"))?;
            Ok(Mapped { va: resource.GetGPUVirtualAddress(), cpu: cpu as usize, resource, bytes, short: 0 })
        }
    }

    #[inline]
    pub(crate) fn put(&self, entry: u32, word: u32) {
        debug_assert!(u64::from(entry) * 4 < self.bytes);
        // SAFETY: inside the mapping, which lives as long as we do.
        unsafe { (self.cpu as *mut u32).add(entry as usize).write_volatile(word) }
    }
}

// SAFETY: the resource is free-threaded, the rest numbers.
unsafe impl Send for Mapped {}
// SAFETY: as above.
unsafe impl Sync for Mapped {}

/// A heap by its numbers.
struct Heap {
    heap: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: usize,
}

impl Heap {
    fn new(device: &ID3D12Device, kind: D3D12_DESCRIPTOR_HEAP_TYPE, count: u32, seen: bool) -> Result<Heap, String> {
        let flags = if seen { D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE } else { D3D12_DESCRIPTOR_HEAP_FLAG_NONE };
        // SAFETY: plain creations and queries.
        unsafe {
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: kind, NumDescriptors: count, Flags: flags, NodeMask: 0 })
                .map_err(err("a descriptor heap"))?;
            let gpu = if seen { heap.GetGPUDescriptorHandleForHeapStart().ptr } else { 0 };
            Ok(Heap { cpu: heap.GetCPUDescriptorHandleForHeapStart().ptr, gpu, step: device.GetDescriptorHandleIncrementSize(kind) as usize, heap })
        }
    }
    #[inline]
    fn at(&self, slot: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.cpu + slot as usize * self.step }
    }
    #[inline]
    fn card(&self, slot: u32) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        D3D12_GPU_DESCRIPTOR_HANDLE { ptr: self.gpu + u64::from(slot) * self.step as u64 }
    }
}

// SAFETY: descriptor heaps are free-threaded; writes to one slot at a time are the caller's to order.
unsafe impl Send for Heap {}
// SAFETY: as above.
unsafe impl Sync for Heap {}

/// Blocks of something used round and round, each for some frames.
pub(crate) struct Blocks {
    count: u64,
    next: AtomicU64,
    /// Blocks before this one are free again.
    done: AtomicU64,
    /// Where each of the last frames ended.
    ends: Mutex<VecDeque<u64>>,
    /// Blocks handed out though a list may still read them.
    pub(crate) over: AtomicU64,
    pub(crate) most: AtomicU64,
}

impl Blocks {
    pub(crate) fn new(count: u64) -> Blocks {
        Blocks {
            count,
            next: AtomicU64::new(0),
            done: AtomicU64::new(0),
            ends: Mutex::new(VecDeque::new()),
            over: AtomicU64::new(0),
            most: AtomicU64::new(0),
        }
    }
    pub(crate) fn take(&self) -> u64 {
        let n = self.next.fetch_add(1, Relaxed);
        if n - self.done.load(Relaxed) >= self.count {
            self.over.fetch_add(1, Relaxed);
        }
        n % self.count
    }
    pub(crate) fn frame(&self) {
        let mut ends = self.ends.lock().unwrap_or_else(|e| e.into_inner());
        let next = self.next.load(Relaxed);
        self.most.fetch_max(next - ends.back().copied().unwrap_or(0), Relaxed);
        ends.push_back(next);
        if ends.len() > RING_FRAMES {
            self.done.store(ends.pop_front().unwrap_or(0), Relaxed);
        }
    }
}

/// Copies of constants that lie where the programs cannot name them, each as long as a slot shows it.
struct Copies {
    memory: Mapped,
    /// Places that are free, by size (256 bytes and its doubles), and where nothing was ever put.
    free: [Vec<u64>; 9],
    next: u64,
    /// The copy a slot shows: its size and its place.
    of: HashMap<u32, (usize, u64)>,
    /// Copies no slot shows any more, and since when.
    old: VecDeque<(u64, usize, u64)>,
    /// Some of the frame's: where they are from and a sum of what was there, to see whether the engine still writes there.
    look: Vec<(u64, u32, u64)>,
}

/// Bytes for all of them.
const COPIES: u64 = 32 << 20;
/// Copies of a frame that are looked at again.
const LOOKS: usize = 64;

impl Copies {
    fn new(memory: Mapped) -> Self {
        Self { memory, free: Default::default(), next: 0, of: HashMap::new(), old: VecDeque::new(), look: Vec::new() }
    }

    /// A place for `size` bytes that `slot` shows from now on.
    fn place(&mut self, slot: u32, size: u32, frame: u64) -> Option<u64> {
        let class = (size.next_power_of_two().max(256) / 256).trailing_zeros() as usize;
        let at = match self.free.get_mut(class)?.pop() {
            Some(at) => at,
            None if self.next + (256 << class) <= self.memory.bytes => {
                self.next += 256 << class;
                self.next - (256 << class)
            }
            None => return None,
        };
        if let Some((class, at)) = self.of.insert(slot, (class, at)) {
            self.old.push_back((frame, class, at));
        }
        Some(at)
    }

    fn frame(&mut self, now: u64) {
        while self.old.front().is_some_and(|(since, ..)| since + FRAMES <= now) {
            let (_, class, at) = self.old.pop_front().expect("just seen");
            self.free[class].push(at);
        }
    }
}

/// A sum over the title's bytes.
///
/// # Safety
/// They are readable.
unsafe fn sum(address: u64, size: u32) -> u64 {
    // SAFETY: the caller's.
    let bytes = unsafe { std::slice::from_raw_parts(address as *const u8, size as usize) };
    bytes.chunks(8).fold(0xcbf2_9ce4_8422_2325, |sum, c| {
        let mut w = [0; 8];
        w[..c.len()].copy_from_slice(c);
        (sum ^ u64::from_le_bytes(w)).wrapping_mul(0x100_0000_01b3).rotate_left(23)
    })
}

/// What a slot's view shows, alive as long as the slot says so.
#[derive(Clone)]
enum Keep {
    Ours(Arc<Tex>),
    File(FileTexture),
}

/// How long work that is done only once waits for a texture whose bytes are on their way ([`Views::bring`]).
const BRING: Duration = Duration::from_millis(50);
/// And how long for one the title writes again and again (a film's picture, its own small map of depths): the slot shows the one before, which
/// is a frame old, and the next frame has it.
const BRING_AGAIN: Duration = Duration::from_millis(8);

/// What a slot waits for ([`Views::waits`]): a texture of the files is on its way to it, that is worth waiting for (nobody has in vain), and it is one
/// the title writes itself, or has written [`COUNTED`] times since the slot shows it. Above these the slot counts what came to it.
const COMING: u8 = 1;
const WORTH: u8 = 2;
const WRITTEN: u8 = 4;
const OFTEN: u8 = 8;
const CAME: u8 = 16;
const COUNTED: u8 = u8::MAX / CAME + 1;

/// A slot that shows a texture of the files' kind.
/// A view of a texture of ours nothing was done with yet: the slot shows nothing, in its turn `turn`.
struct Unborn {
    slot: u32,
    turn: u32,
    /// What the view was asked for with ([`Views::own`]).
    shape: [u32; 14],
    words: Option<[u32; 10]>,
    unordered: bool,
}

struct Shown {
    /// Its object, or its address where the view has no object.
    what: u64,
    says: Says,
    turn: u32,
}

/// Table callbacks also arrive individually on the engine's recording threads.
/// Count each outcome once and keep different writers off the same cache line.
#[repr(align(64))]
#[derive(Default)]
struct ReadyWrites {
    own: AtomicU64,
    borrowed: AtomicU64,
}

const WRITERS: usize = 32;

#[derive(Default)]
pub(crate) struct Counts {
    /// Slots with a texture that were emptied because their place borrows another's, and those found showing one they did not keep.
    vacated: AtomicU64,
    stale: AtomicU64,
    pub(crate) records: AtomicU64,
    buffers: AtomicU64,
    constants: AtomicU64,
    ours: AtomicU64,
    files: AtomicU64,
    files_shown: AtomicU64,
    /// Views of textures of the files that have no memory yet. (The engine writes them anew when they do.)
    empty: AtomicU64,
    /// Waited for, for work that may be done only once ([`Views::bring`]): came, did not, microseconds in all, the longest.
    brought: AtomicU64,
    without: AtomicU64,
    bringing: AtomicU64,
    bringing_most: AtomicU64,
    samplers: AtomicU64,
    /// Records past the title's slots, and the highest number seen.
    beyond: AtomicU64,
    highest: AtomicU64,
    /// Typed views that begin between two texels of the buffer they lie in.
    between: AtomicU64,
    /// Views of one draw, and those of memory nobody had said a buffer lies in.
    transient: AtomicU64,
    reused: AtomicU64,
    loose: AtomicU64,
    /// Views written again because their buffer got other memory ([`Views::moved`]).
    moved: AtomicU64,
    /// Constants without a short address: programs that take them for raw bytes read nothing.
    long: AtomicU64,
    /// Constants that begin between two multiples of 256 bytes.
    off: AtomicU64,
    ready: [ReadyWrites; WRITERS],
    /// Places that borrowed a view and got their own because the other place was written anew.
    given: AtomicU64,
    /// Textures of ours nobody held any more but a place that was given back, and their bytes.
    ended: AtomicU64,
    ended_bytes: AtomicU64,
    /// Retired `Keep::Ours` zombie persistent slots/textures reaped by `Views::reap_retired_ours()`, and their unique bytes.
    reaped_slots: AtomicU64,
    reaped_textures: AtomicU64,
    reaped_bytes: AtomicU64,
    /// Records the emulation wrote because ours have no room for what the title said.
    no_room: AtomicU64,
    /// Constants copied to where programs can name them, their bytes, and of those looked at again the ones that had changed.
    copied: AtomicU64,
    copied_bytes: AtomicU64,
    changed: AtomicU64,
}

impl Counts {
    #[inline]
    fn ready_writes(&self, optimize: bool) -> &ReadyWrites {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        thread_local!(static WRITER: usize = NEXT.fetch_add(1, Relaxed) % WRITERS);
        &self.ready[if optimize { WRITER.with(|&i| i) } else { 0 }]
    }

    fn entries(&self) -> (u64, u64) {
        let own: u64 = self.ready.iter().map(|w| w.own.load(Relaxed)).sum();
        let borrowed: u64 = self.ready.iter().map(|w| w.borrowed.load(Relaxed)).sum();
        (own + borrowed, borrowed)
    }
}

struct Options {
    lighting: bool,
    optimize: bool,
    opt2: bool,
    opt3: bool,
    tables: bool,
    borrow: bool,
    ring: bool,
    retire: bool,
    metadata: bool,
    /// See [`fallback_sampler`].
    clamp: bool,
}

impl Options {
    fn new() -> Self {
        let on = super::dlss_inputs::says;
        Self {
            lighting: on("LARP_PC_LIGHTING_OPT"),
            optimize: on("LARP_PC_VIEWS_OPT"),
            opt2: on("LARP_PC_VIEWS_OPT2"),
            opt3: on("LARP_PC_VIEWS_OPT3"),
            tables: on("LARP_PC_VIEWS_TABLES"),
            borrow: on("LARP_PC_VIEWS_BORROW"),
            ring: on("LARP_PC_VIEWS_RING"),
            retire: on("LARP_PC_VIEWS_RETIRE"),
            metadata: on("LARP_PC_VIEWS_METADATA"),
            clamp: on("LARP_PC_SAMPLER_CLAMP"),
        }
    }
}

/// See the module.
pub(crate) struct Views {
    options: Options,
    device: ID3D12Device,
    seen: Heap,
    plain: Heap,
    samplers: Heap,
    /// Formats the card reads buffers in, and those shaders write them in: a bit for each. (A view in another takes the card down.)
    texels: [u128; 2],
    shifts: Mapped,
    strides: Mapped,
    /// The draws' tables (t252), the persistent records' words first.
    pub(crate) tables: Arc<Mapped>,
    /// The shift of each slot in dwords, for the processor.
    shift_of: Box<[AtomicU8]>,
    /// CPU shadow only. Never read back the write-combined GPU mappings to compare their old values.
    stride_of: Option<Box<[AtomicU32]>>,
    /// The word that stands for the slot's constants by a short address (0: there is none).
    short_of: Box<[AtomicU32]>,
    /// The card's address of the first byte of a slot's buffer view or constants (0: it shows none).
    /// (In the bits above the address, for constants, their bytes less one.)
    va_of: Box<[AtomicU64]>,
    /// How many bytes a slot's buffer view shows (0: it shows none; constants do not count), and the number of the texture of ours it shows (0: none).
    /// For [`super::overlap`].
    len_of: Box<[AtomicU32]>,
    texture_of: Box<[AtomicU32]>,
    /// The texture whose view stands in a persistent slot, by its interface's address (0: none), whether the slot keeps it or not.
    stands_in: Box<[AtomicUsize]>,
    /// Places that borrow another's slot, whose own shows a texture yet, and since which frame.
    vacant: Mutex<VecDeque<(u64, u32)>>,
    /// The words tables have for a persistent place, as they were written last: plain, and packed above.
    told: Box<[AtomicU64]>,
    places: Places,
    shapes: Shapes,
    described: Samplers,
    /// The record of each sampler the card was told of, and what was added to them.
    sampled: Mutex<((u32, u32), HashMap<u32, samplers::Record>)>,
    /// The slots that show textures of the files' kind. Such a texture is ours as soon as something is copied into it.
    shows: Box<[Mutex<HashMap<u32, Shown>>]>,
    /// Views of textures of ours nothing was done with so far, by the object: their slots show nothing.
    unborn: Mutex<Map<usize, Vec<Unborn>>>,
    /// Persistent UAV views of depth textures whose lazy UAV twins have not been materialized yet.
    unborn_twins: Mutex<Map<usize, Vec<Unborn>>>,
    /// Persistent SRV/UAV slots pointing to live RT/DS textures (`tex.id`), so Phase 5B live alias repacking
    /// and fallback promotion can atomically rebind descriptors without stalling on `Submission::still()`.
    ours_views: Mutex<Map<u32, Vec<Unborn>>>,
    /// Counts each slot's writes: what a thread brings for an older one is let go.
    turns: Box<[AtomicU32]>,
    /// The handle each slot shows, or showed last, a texture of the files of.
    whose: Box<[AtomicU64]>,
    /// Which slots wait for a texture of the files ([`COMING`]). Whoever writes one has [`Places::making`] of the slot.
    waits: Box<[AtomicU8]>,
    /// Exact membership of the persistent slots in keeps. Writers hold making(slot)
    /// and publish changes under the shard lock. Buffer-to-buffer writes only read it.
    kept: Option<Box<[AtomicBool]>>,
    keeps: Box<[Mutex<HashMap<u32, Keep>>]>,
    /// What was written over, until no list reads it.
    old: Mutex<VecDeque<(u64, Keep)>>,
    frame: AtomicU64,
    /// [`Views::let_go_of`].
    went: AtomicU64,
    pub(crate) blocks: Blocks,
    copies: Mutex<Option<Copies>>,
    copies_at: super::space::Near,
    pub(crate) space: Arc<Space>,
    pub(crate) textures: Arc<Textures>,
    /// Who has the textures of the game's files.
    pub(crate) files: Arc<Files>,
    /// Buffer views of memory nothing stood behind when they were written: the slot, its turn, and what the record says.
    bare: Mutex<Vec<(Instant, u32, u32, Says)>>,
    any_bare: AtomicBool,
    /// Views of the title's own memory where that may be another soon ([`Space::may_go`]): the bytes, the slot, its turn, and what the record says.
    loose: Mutex<Vec<([u64; 2], u32, u32, Says)>>,
    /// Monotonic epoch bumped whenever any buffer moves from title memory to card memory (`Views::moved`),
    /// invalidating per-list `transient_slots`/`cbv_slots` caches in `recorder.rs`.
    move_epoch: AtomicU64,
    pub(crate) counts: Counts,
    nulls: Mutex<HashMap<String, u64>>,
}

const SHARDS: usize = 64;

/// The complete identity of a decoded buffer SRV. Format zero denotes raw.
/// For a typed SRV decode::buffer derives the texel size from the format.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct ReadKey {
    address: u64,
    count: u32,
    stride: u32,
    shift: u32,
    format: u32,
}

impl ReadKey {
    #[inline]
    fn of(v: &BufferView) -> Self {
        let format = match v.form {
            Form::Raw => 0,
            Form::Typed { format, .. } => format,
        };
        Self { address: v.address, count: v.count, stride: v.stride, shift: v.shift, format }
    }

    // Adapted from VK v0.9.2 FedTableSrvCache (GPL-3.0-or-later). Different
    // lengths at one base would otherwise compete for the same two slots.
    #[inline]
    fn index(&self, spread: bool) -> usize {
        // Mix after hashing so equal-length reads retain exactly the old
        // collision pattern, even for regularly spaced aligned addresses.
        let base = (self.address.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58) as usize;
        if spread { base ^ (self.count.wrapping_mul(0x9e37_79b9) >> 26) as usize } else { base }
    }
}

/// Both ways fit in a single cache line. A decoded view always has a
/// nonzero count, so a default key cannot match, even after begin().
#[repr(align(64))]
#[derive(Clone, Copy, Default)]
struct ReadSet([(ReadKey, u32); 2]);
const _: () = assert!(size_of::<ReadSet>() == 64);

/// A recorder owns its blocks. Within a list an ordinary buffer SRV in one of them
/// is immutable in both heaps. A slot used for a patch or a copy is never inserted.
pub(super) struct DrawViews {
    block: u64,
    used: u32,
    valid: u64,
    recent: Box<[ReadSet]>,
    written: u64,
    reused: u64,
}

impl DrawViews {
    pub(super) fn new() -> Self {
        Self { block: 0, used: BLOCK, valid: 0, recent: vec![ReadSet::default(); 64].into_boxed_slice(), written: 0, reused: 0 }
    }

    pub(super) fn begin(&mut self, new_frame: bool) {
        self.valid = 0;
        if new_frame {
            self.used = BLOCK;
        }
    }

    #[inline]
    pub(super) fn take(&mut self, views: &Views, count: u32) -> u32 {
        debug_assert!(count <= BLOCK);
        if self.used + count > BLOCK {
            (self.block, self.used) = (views.blocks.take(), 0);
        }
        let slot = Views::ring_slot(self.block, self.used);
        self.used += count;
        slot
    }

    pub(super) fn report(&mut self, views: &Views) {
        if self.written != 0 {
            let count = std::mem::take(&mut self.written);
            views.counts.transient.fetch_add(count, Relaxed);
            views.counts.buffers.fetch_add(count, Relaxed);
        }
        if self.reused != 0 {
            views.counts.reused.fetch_add(std::mem::take(&mut self.reused), Relaxed);
        }
    }
}

impl Views {
    #[inline]
    pub(super) fn optimize(&self) -> bool {
        self.options.optimize
    }

    #[inline]
    pub(super) fn optimize2(&self) -> bool {
        self.options.opt2
    }

    /// `tables`: the buffer the draws' tables are written to (t252), longer than [`WORDS`].
    pub(crate) fn new(
        device: &ID3D12Device,
        space: Arc<Space>,
        textures: Arc<Textures>,
        tables: Arc<Mapped>,
        files: Arc<Files>,
    ) -> Result<Arc<Views>, String> {
        Self::with(device, space, textures, tables, files, Options::new())
    }

    fn with(
        device: &ID3D12Device,
        space: Arc<Space>,
        textures: Arc<Textures>,
        tables: Arc<Mapped>,
        files: Arc<Files>,
        options: Options,
    ) -> Result<Arc<Views>, String> {
        let copies_at = space.reserve_near(COPIES)?;
        let copies = if lazy_copies_on() { None } else { Some(Copies::new(space.back_near(&copies_at)?)) };
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        let v = Arc::new(Views {
            device: device.clone(),
            seen: Heap::new(device, kind, SLOTS, true)?,
            plain: Heap::new(device, kind, SLOTS, false)?,
            samplers: Heap::new(device, D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER, SAMPLER_SLOTS, true)?,
            texels: texels(device),
            shifts: Mapped::new(device, u64::from(LISTED) * 4)?,
            strides: Mapped::new(device, u64::from(LISTED) * 4)?,
            tables,
            // The initial null pass must write both mappings even when the first values are zero.
            shift_of: (0..SLOTS).map(|_| AtomicU8::new(u8::MAX)).collect(),
            stride_of: options.metadata.then(|| (0..SLOTS).map(|_| AtomicU32::new(u32::MAX)).collect()),
            kept: options.opt3.then(|| (0..TITLE).map(|_| AtomicBool::new(false)).collect()),
            options,
            short_of: (0..SLOTS).map(|_| AtomicU32::new(0)).collect(),
            va_of: (0..SLOTS).map(|_| AtomicU64::new(0)).collect(),
            len_of: (0..SLOTS).map(|_| AtomicU32::new(0)).collect(),
            texture_of: (0..SLOTS).map(|_| AtomicU32::new(0)).collect(),
            stands_in: (0..TITLE).map(|_| AtomicUsize::new(0)).collect(),
            vacant: Mutex::default(),
            told: (0..TITLE).map(|_| AtomicU64::new(0)).collect(),
            places: Places::new(TITLE),
            shapes: Shapes::new(SHAPES),
            described: Samplers::new(),
            sampled: Mutex::new((samplers::goes_by(), HashMap::new())),
            shows: (0..SHARDS).map(|_| Mutex::new(HashMap::new())).collect(),
            unborn: Mutex::default(),
            unborn_twins: Mutex::default(),
            ours_views: Mutex::default(),
            turns: (0..TITLE).map(|_| AtomicU32::new(0)).collect(),
            whose: (0..TITLE).map(|_| AtomicU64::new(0)).collect(),
            waits: (0..TITLE).map(|_| AtomicU8::new(0)).collect(),
            keeps: (0..SHARDS).map(|_| Mutex::new(HashMap::new())).collect(),
            old: Mutex::new(VecDeque::new()),
            frame: AtomicU64::new(0),
            went: AtomicU64::new(0),
            blocks: Blocks::new(u64::from((SLOTS - 1 - RING) / BLOCK)),
            copies_at,
            copies: Mutex::new(copies),
            space,
            textures,
            files,
            bare: Mutex::new(Vec::new()),
            any_bare: AtomicBool::new(false),
            loose: Mutex::new(Vec::new()),
            move_epoch: AtomicU64::new(0),
            counts: Counts::default(),
            nulls: Mutex::new(HashMap::new()),
        });
        let me: Weak<Self> = Arc::downgrade(&v);
        v.files.shown_by(me);
        v.empty();
        for s in 0..SAMPLER_SLOTS {
            v.sampler(s, &fallback_sampler(s, v.options.clamp));
        }
        let (window, at) = v.space.place_of_any(0).ok_or("the space has no first window")?;
        debug_assert_eq!(at, 0);
        v.raw(ARENA, window, 0, (ARENA_BYTES / 4) as u32);
        for (n, m) in [(0, &*v.tables), (1, &v.shifts), (3, &v.strides)] {
            v.raw(SYSTEM + n, &m.resource, 0, (m.bytes / 4) as u32);
        }
        v.says(ARENA, 0, 0, 0, 1);
        Ok(v)
    }

    /// The whole texture of the files that the title has a handle of, for a list that is recorded now.
    pub(crate) fn whole_file(&self, handle: u64) -> Option<FileTexture> {
        let t = self.files.now(handle, None, BRING)?;
        self.past(Keep::File(t.clone()));
        Some(t)
    }

    /// The same of a texture the title fills itself, by its memory. `known`: only one that was asked for before.
    pub(crate) fn whole_in_memory(&self, address: u64, shape: &[u32; 14], known: bool) -> Option<FileTexture> {
        self.whole_file(if known { self.files.known(address, shape) } else { self.files.plain(address, shape) }?)
    }

    /// Keeps something until no list reads it.
    fn past(&self, k: Keep) {
        self.old.lock().unwrap_or_else(|e| e.into_inner()).push_back((self.frame.load(Relaxed), k));
    }

    /// The heaps every list of ours sets.
    pub(crate) fn heaps(&self) -> [Option<ID3D12DescriptorHeap>; 2] {
        [Some(self.seen.heap.clone()), Some(self.samplers.heap.clone())]
    }
    #[inline]
    pub(crate) fn card(&self, slot: u32) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        self.seen.card(slot)
    }
    #[inline]
    pub(crate) fn sampler_card(&self, slot: u32) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        self.samplers.card(slot)
    }
    /// A slot of the ring's block.
    #[inline]
    pub(crate) fn ring_slot(block: u64, n: u32) -> u32 {
        RING + block as u32 * BLOCK + n
    }

    /// Writes a view into both heaps. The plain one is the processor's to read, so the visible one gets a copy of what the driver
    /// made there: it need not make it twice. (The caller owns the slot, as for any write.)
    #[inline]
    fn write(&self, slot: u32, make: impl Fn(D3D12_CPU_DESCRIPTOR_HANDLE)) {
        make(self.plain.at(slot));
        if self.options.opt2 {
            // SAFETY: one slot of our own heaps, written just now in the plain one.
            unsafe { self.device.CopyDescriptorsSimple(1, self.seen.at(slot), self.plain.at(slot), D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) };
        } else {
            make(self.seen.at(slot));
        }
    }

    /// Every slot shows nothing, before anybody has the views.
    fn empty(&self) {
        if !self.options.opt2 {
            return (0..SLOTS).for_each(|slot| self.null(slot, 4));
        }
        self.null(0, 4);
        (1..SLOTS).for_each(|slot| self.says(slot, 0, 0, 0, 0));
        let mut done = 1;
        while done < SLOTS {
            let count = done.min(SLOTS - done);
            // SAFETY: the first `done` slots of the plain heap are written, and those after them are not among them.
            unsafe { self.device.CopyDescriptorsSimple(count, self.plain.at(done), self.plain.at(0), D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) };
            done += count;
        }
        // SAFETY: all of one heap into the other, which is as long.
        unsafe { self.device.CopyDescriptorsSimple(SLOTS, self.seen.at(0), self.plain.at(0), D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) };
    }

    /// A slot that shows nothing, for programs that read it as a view of this kind, or write to it.
    fn nothing(&self, slot: u32, unordered: bool, dimension: u32) {
        if !unordered {
            return self.null(slot, dimension.clamp(1, 10));
        }
        self.says(slot, 0, 0, 0, 0);
        let mut w = [0u32; 10];
        (w[0], w[1]) = (28, dimension);
        match dimension {
            decode::BUFFER => (w[0], w[4], w[8]) = (39, 1, 1),
            3 | 5 | 8 => w[4] = 1,
            2 | 4 => {}
            _ => w[1] = 4,
        }
        let desc = as_desc::<D3D12_UNORDERED_ACCESS_VIEW_DESC, 10>(&w);
        // SAFETY: a view of nothing in our own heap.
        self.write(slot, |at| unsafe { self.device.CreateUnorderedAccessView(None, None, Some(&desc), at) });
    }

    /// A slot of ours that shows nothing.
    pub(crate) fn null(&self, slot: u32, dimension: u32) {
        self.says(slot, 0, 0, 0, 0);
        let mut w = [0u32; 10];
        (w[0], w[1], w[2]) = (28, dimension, D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING);
        match dimension {
            decode::BUFFER => (w[0], w[8]) = (39, 1),
            3 | 5 => (w[5], w[7]) = (1, 1),
            7 => w[5] = 1,
            10 => (w[5], w[7]) = (1, 1),
            _ => w[5] = 1,
        }
        let desc = as_desc::<D3D12_SHADER_RESOURCE_VIEW_DESC, 10>(&w);
        // SAFETY: a view of nothing in our own heap.
        self.write(slot, |at| unsafe { self.device.CreateShaderResourceView(None, Some(&desc), at) });
    }

    fn raw(&self, slot: u32, buffer: &ID3D12Resource, first: u64, dwords: u32) {
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV { FirstElement: first, NumElements: dwords, StructureByteStride: 0, Flags: D3D12_BUFFER_SRV_FLAG_RAW },
            },
        };
        for h in [&self.plain, &self.seen] {
            // SAFETY: a view of a live buffer in our own heap.
            unsafe { self.device.CreateShaderResourceView(buffer, Some(&desc), h.at(slot)) };
        }
    }

    /// What programs and the recorder are told of the slot beside its view: the card's address of its bytes, the word with their short
    /// address, and its entries in the shift and stride lists.
    fn says(&self, slot: u32, va: u64, short: u32, shift: u32, stride: u32) {
        self.says_all(slot, va, 0, short, shift, stride);
    }

    /// The same of constants, so many bytes of them.
    fn says_all(&self, slot: u32, va: u64, size: u32, short: u32, shift: u32, stride: u32) {
        let at = slot as usize;
        // The writer owns its ring block or holds making(slot). The shadow survives descriptor copies, just like
        // the mappings: only says_all writes either list. A raw view's shift is 0, 4, 8 or 12 bytes.
        if let Some(strides) = &self.stride_of {
            if u32::from(self.shift_of[at].load(Relaxed)) * 4 != shift {
                self.shifts.put(slot, shift);
            }
            if strides[at].load(Relaxed) != stride {
                self.strides.put(slot, stride);
                strides[at].store(stride, Relaxed);
            }
        } else {
            self.shifts.put(slot, shift);
            self.strides.put(slot, stride);
        }
        debug_assert!(va >> ADDRESS == 0);
        if let Some(stands) = self.stands_in.get(at) {
            stands.store(0, Release);
        }
        self.va_of[at].store(va | u64::from(size.clamp(1, 0x1_0000) - 1) << ADDRESS, Relaxed);
        self.len_of[at].store(0, Relaxed);
        self.short_of[at].store(short, Relaxed);
        self.shift_of[at].store((shift / 4) as u8, Release);
        if slot < TITLE {
            self.tell(slot);
        }
    }

    /// Writes the words with which tables name the view of persistent place `place`. (Whoever does so has [`Places::making`] of it.)
    fn tell(&self, place: u32) {
        let of = self.of(place);
        let plain = self.word(of, false);
        let packed = if self.options.tables {
            if plain == of { self.slot_word(of, true) } else { plain }
        } else {
            self.word(of, true)
        };
        let both = u64::from(plain) | u64::from(packed) << 32;
        let told = &self.told[place as usize];
        if self.options.tables {
            if told.load(Relaxed) == both {
                return;
            }
            told.store(both, Relaxed);
        } else if told.swap(both, Relaxed) == both {
            return;
        }
        self.tables.put(place, plain);
        self.tables.put(place + TITLE, packed);
    }

    /// The slot with the view of persistent place `place`: its own, or that of the record it holds a copy of.
    #[inline]
    pub(crate) fn of(&self, place: u32) -> u32 {
        self.places.of(place)
    }

    /// Resolve a ready table slot once and honour the same upload wait as slot_of.
    #[inline]
    pub(super) fn ready_view(&self, place: u32, want_shift: bool) -> (u64, u32) {
        let slot = self.of(place);
        if self.is_coming(slot) {
            self.bring(slot);
        }
        (self.card(slot).ptr, if want_shift { self.shift(slot) } else { 0 })
    }

    /// Slot `slot` has been written: whoever borrows it has the same words for it.
    fn tell_borrowers(&self, slot: u32) {
        for place in self.places.borrowers(slot) {
            let _making = self.places.making(place);
            self.tell(place);
        }
    }

    /// How many dwords behind a multiple of 16 bytes the bytes of a slot's raw view begin.
    #[inline]
    pub(crate) fn shift(&self, slot: u32) -> u32 {
        u32::from(self.shift_of[slot as usize].load(Acquire))
    }

    /// The word that names the slot itself; `packed`: the program takes a raw view's shift from it.
    #[inline]
    pub(crate) fn slot_word(&self, slot: u32, packed: bool) -> u32 {
        if packed { slot | u32::from(self.shift_of[slot as usize].load(Acquire)) << 28 } else { slot }
    }
    /// The word a table has for the slot: a short address where its constants have one.
    #[inline]
    pub(crate) fn word(&self, slot: u32, packed: bool) -> u32 {
        match self.short_of[slot as usize].load(Relaxed) {
            0 => self.slot_word(slot, packed),
            short => short,
        }
    }
    /// Whether the slot's constants are named by a short address in tables.
    #[inline]
    pub(crate) fn is_short(&self, slot: u32) -> bool {
        self.short_of[slot as usize].load(Relaxed) != 0
    }
    /// The card's address of the first byte the title's view shows (0: it is no view of bytes).
    #[inline]
    pub(crate) fn va(&self, slot: u32) -> u64 {
        self.bytes(slot).0
    }
    /// The same, and how many bytes there are, if they are constants (else 0).
    #[inline]
    pub(crate) fn bytes(&self, slot: u32) -> (u64, u32) {
        let word = self.va_of[slot as usize].load(Relaxed);
        let size = (word >> ADDRESS) as u32;
        (word & ((1 << ADDRESS) - 1), if size == 0 { 0 } else { size + 1 })
    }
    /// The number of the texture of ours the slot shows (0: none).
    #[inline]
    pub(super) fn texture_in(&self, slot: u32) -> u32 {
        self.texture_of[slot as usize].load(Relaxed)
    }
    /// The bytes of the slot's buffer view: the card's address and how many (0: it is none, or shows constants); and whether it is one for writing.
    #[inline]
    pub(super) fn bytes_in(&self, slot: u32) -> (u64, u64, bool) {
        let len = self.len_of[slot as usize].load(Relaxed);
        (self.va(slot), u64::from(len & !UNORDERED), len & UNORDERED != 0)
    }
    /// Shows a copy of the texture `tex` in a slot of the ring the way the engine's record shows the texture: the view's words. `None`: that is not to
    /// be had.
    ///
    /// # Safety
    /// As [`Self::record`].
    pub(super) unsafe fn copy_shown(&self, slot: u32, record: u64, tex: &Tex, copy: &ID3D12Resource) -> Option<[u32; 10]> {
        // SAFETY: the caller's.
        let words = match unsafe { self.read(record) }? {
            Says::Shader { desc, .. } => desc,
            Says::Placed { unordered: false, desc, .. } => Some(desc[..10].try_into().expect("ten")),
            _ => return None,
        };
        let (words, _) = tex.view(words.as_ref(), false)?;
        self.turn(slot, None);
        self.texture(slot, copy, Some(&words), false);
        Some(words)
    }
    /// Where the card finds a slot's view, to be written until the lists that use it are sent.
    pub(super) fn place(&self, slot: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        self.seen.at(slot)
    }
    /// Where the words of a ready table of the engine's that begins at a persistent record lie in the tables' buffer, in bytes.
    #[inline]
    pub(crate) fn table(first: u32, packed: bool) -> u64 {
        4 * (u64::from(first) + if packed { u64::from(TITLE) } else { 0 })
    }

    /// Writes a buffer view into a slot of either region. `false`: the card has no such view, the slot holds none.
    pub(crate) fn buffer(&self, slot: u32, v: &BufferView) -> bool {
        self.buffer_range(slot, v, v.own_bytes())
    }

    fn buffer_range(&self, slot: u32, v: &BufferView, own_bytes: u64) -> bool {
        let resolved = if self.options.opt2 { self.space.buffer_place(v.address) } else { None };
        let Some((mut window, mut at, mut room, va)) = resolved.or_else(|| {
            let existing = if self.options.optimize { self.space.place(v.address) } else { None };
            let (window, at) = existing.or_else(|| self.space.place_of_any(v.address))?;
            Some((window, at, self.space.room(v.address), self.space.va(v.address)))
        }) else {
            self.why_of("a buffer outside the title's space", || format!("slot {slot}: {v:?}"));
            self.nothing(slot, v.unordered, decode::BUFFER);
            return false;
        };
        let (format, element, raw) = match v.form {
            Form::Raw => (DXGI_FORMAT_R32_TYPELESS, 4, true),
            Form::Typed { format, texel } => (DXGI_FORMAT(format as i32), u64::from(texel), false),
        };
        if element == 12
            && at % 12 != 0
            && let Some(other) = self.space.on_twelve(v.address, 12 * u64::from(v.count))
        {
            (window, at, room) = other;
        }
        let (first, available) = if self.options.opt3 && element.is_power_of_two() && at & (element - 1) == 0 {
            let shift = element.trailing_zeros();
            (at >> shift, room >> shift)
        } else {
            if at % element != 0 {
                self.counts.between.fetch_add(1, Relaxed);
                self.why_with(|| format!("a view of format {} that begins {} bytes behind a texel of its window", format.0, at % element));
                self.nothing(slot, v.unordered, decode::BUFFER);
                return false;
            }
            (at / element, room / element)
        };
        if !raw && self.texels[usize::from(v.unordered)] >> format.0 & 1 == 0 {
            self.why_of("a buffer in a format the card does not have for them", || format!("slot {slot}: {v:?}"));
            self.nothing(slot, v.unordered, decode::BUFFER);
            return false;
        }
        let count = u64::from(v.count).min(available) as u32;
        if v.unordered {
            let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_UAV {
                        FirstElement: first,
                        NumElements: count,
                        Flags: if raw { D3D12_BUFFER_UAV_FLAG_RAW } else { D3D12_BUFFER_UAV_FLAG_NONE },
                        ..Default::default()
                    },
                },
            };
            // SAFETY: a view inside a live window, in our own heap.
            self.write(slot, |h| unsafe { self.device.CreateUnorderedAccessView(window, None, Some(&desc), h) });
        } else {
            let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_SRV {
                        FirstElement: first,
                        NumElements: count,
                        StructureByteStride: 0,
                        Flags: if raw { D3D12_BUFFER_SRV_FLAG_RAW } else { D3D12_BUFFER_SRV_FLAG_NONE },
                    },
                },
            };
            // SAFETY: as above.
            self.write(slot, |h| unsafe { self.device.CreateShaderResourceView(window, Some(&desc), h) });
        }
        self.says(slot, va + u64::from(v.shift), 0, v.shift, v.stride);
        // (Not what the view shows past its end: that is nobody's, or its neighbour's.)
        let len = own_bytes.min(u64::from(count) * element).min(u64::from(!UNORDERED)) as u32;
        self.len_of[slot as usize].store(len | if v.unordered { UNORDERED } else { 0 }, Relaxed);
        true
    }

    fn constants(&self, slot: u32, address: u64, size: u32, says: &Says, last: bool) {
        let (mut va, mut short) = (0, 0);
        let mut desc = D3D12_CONSTANT_BUFFER_VIEW_DESC::default();
        // (The engine empties records of its pools with constants of nothing.)
        if address == 0 || size == 0 {
        } else if address % 16 == 0 && self.space.place_of_any(address).is_some() {
            self.stands(slot, address, u64::from(size), says, last);
            va = self.space.va(address);
            short = self.space.short(address, u64::from(size)).map_or(0, short_word);
            if short == 0 && self.space.backed(address, u64::from(size)) {
                match self.copy_constants(slot, address, size) {
                    Some(addresses) => (va, short) = addresses,
                    None => {
                        self.counts.long.fetch_add(1, Relaxed);
                        self.why("constants the programs cannot name");
                    }
                }
            }
            // A card of a PC takes constants from multiples of 256 bytes only. For those between them (in the game's files they begin on 16) the
            // recorder makes copies, where a program wants more than their short address.
            if va % 256 == 0 {
                desc = D3D12_CONSTANT_BUFFER_VIEW_DESC { BufferLocation: va, SizeInBytes: size.min(65536).next_multiple_of(256) };
            } else {
                self.counts.off.fetch_add(1, Relaxed);
            }
        } else {
            self.why_of("constants where none can be", || format!("slot {slot}: {size} bytes at {address:#x}"));
        }
        // SAFETY: a view inside a live window (or of nothing), in our own heap.
        self.write(slot, |at| unsafe { self.device.CreateConstantBufferView(Some(&desc), at) });
        self.says_all(slot, va, size, short, 0, 0);
    }

    /// Copies constants out of the title's own memory, for as long as `slot` shows them: where the copy lies.
    fn copy_constants(&self, slot: u32, address: u64, size: u32) -> Option<(u64, u32)> {
        let size = size.min(65536);
        let mut copies = self.copies.lock().unwrap_or_else(|e| e.into_inner());
        let c = match &mut *copies {
            Some(c) => c,
            None => {
                let memory = self
                    .space
                    .back_near(&self.copies_at)
                    .inspect_err(|why| tracing::warn!(why, "PC renderer: could not allocate the constants copy buffer"))
                    .ok()?;
                copies.insert(Copies::new(memory))
            }
        };
        let at = c.place(slot, size, self.frame.load(Relaxed))?;
        // SAFETY: a place of its own for this many bytes; the title's bytes are there, as their record says.
        unsafe {
            if !self.space.read(address, (c.memory.cpu + at as usize) as *mut u8, u64::from(size)) {
                return None;
            }
            if c.look.len() < LOOKS && self.space.pointer(address) == Some(address as *mut u8) {
                c.look.push((address, size, sum(address, size)));
            }
        }
        self.counts.copied.fetch_add(1, Relaxed);
        self.counts.copied_bytes.fetch_add(u64::from(size), Relaxed);
        Some((c.memory.va + at, short_word(c.memory.short + at)))
    }

    /// Shows constants of ours in a slot of the ring.
    pub(crate) fn copied(&self, slot: u32, va: u64, size: u32) {
        let desc = D3D12_CONSTANT_BUFFER_VIEW_DESC { BufferLocation: va, SizeInBytes: size.min(65536).next_multiple_of(256) };
        self.len_of[slot as usize].store(0, Relaxed);
        self.texture_of[slot as usize].store(0, Relaxed);
        // SAFETY: a view of a buffer of ours that stays, in our own heap.
        unsafe { self.device.CreateConstantBufferView(Some(&desc), self.seen.at(slot)) };
        // Clear/refresh `va_of`/`short_of`/`shift_of`/`shifts`/`strides` so ring wraparound never leaks prior occupant metadata.
        self.says_all(slot, va, size, 0, 0, 0);
    }

    /// A ring slot never enters loose or bare. It needs no saved copy of the record.
    fn stand_draw(&self, address: u64, len: u64) {
        if !self.space.backed(address, len)
            && let Err(why) = self.space.show(address, len, Wants::Always("a draw's view"))
        {
            self.why_with(|| format!("memory that cannot be shown: {}", why.split(" at ").next().unwrap_or(&why)));
        }
    }

    /// Sees to it that memory stands behind bytes a slot shows: the title's own where nobody says that a buffer lies there.
    fn stands(&self, slot: u32, address: u64, len: u64, says: &Says, last: bool) {
        let ring = Self::of_ring(slot);
        if ring && self.options.ring {
            return self.stand_draw(address, len);
        }
        if last && !ring && !self.space.backed(address, len) && pieces::around(address as usize).is_none() {
            // Not streamed memory: whoever puts a buffer there says so, if late, and the view shows its place already. (To be shown now, the page would
            // have to be opened by its address, while others write into it. See [`pieces`].)
            self.why_of("a view of streamed memory nobody has said anything about yet", || format!("slot {slot}: {len} bytes at {address:#x}"));
            return;
        }
        if (ring || last) && !self.space.backed(address, len) {
            // (What a draw names has no buffer, or nobody will say so any more.)
            let wants = if ring { Wants::Always("a draw's view") } else { Wants::Perhaps };
            if let Err(why) = self.space.show(address, len, wants) {
                self.why_with(|| format!("memory that cannot be shown: {}", why.split(" at ").next().unwrap_or(&why)));
                return;
            }
        }
        if self.space.backed(address, len) {
            if !ring && self.space.may_go(address) {
                /// When there are so many, those that were written over since go.
                const MANY: usize = 1024;
                let mut loose = self.loose.lock().unwrap_or_else(|e| e.into_inner());
                if loose.len() >= MANY && loose.len().is_power_of_two() {
                    loose.retain(|(_, slot, turn, _)| self.turns[*slot as usize].load(Relaxed) == *turn);
                }
                loose.push(([address, len], slot, self.turns[slot as usize].load(Relaxed), says.clone()));
            }
        } else if !ring && !last {
            // (The engine writes a buffer's views before it says that it made it.)
            let turn = self.turns[slot as usize].load(Relaxed);
            self.bare.lock().unwrap_or_else(|e| e.into_inner()).push((Instant::now(), slot, turn, says.clone()));
            self.any_bare.store(true, Relaxed);
        }
    }

    fn texture(&self, slot: u32, resource: &ID3D12Resource, words: Option<&[u32; 10]>, unordered: bool) {
        if unordered {
            let d = words.map(as_desc::<D3D12_UNORDERED_ACCESS_VIEW_DESC, 10>);
            // SAFETY: a view of a live texture (the slot keeps it), in our own heap.
            self.write(slot, |at| unsafe { self.device.CreateUnorderedAccessView(resource, None, d.as_ref().map(std::ptr::from_ref), at) });
        } else {
            let d = words.map(as_desc::<D3D12_SHADER_RESOURCE_VIEW_DESC, 10>);
            // SAFETY: as above.
            self.write(slot, |at| unsafe { self.device.CreateShaderResourceView(resource, d.as_ref().map(std::ptr::from_ref), at) });
        }
        self.says(slot, 0, 0, 0, 0);
        if let Some(stands) = self.stands_in.get(slot as usize) {
            stands.store(resource.as_raw() as usize, Release);
        }
    }

    /// Writes the title's sampler into its slot.
    fn sampler(&self, slot: u32, desc: &D3D12_SAMPLER_DESC) {
        if slot < SAMPLER_SLOTS {
            // SAFETY: a sampler in our own heap.
            unsafe { self.device.CreateSampler(desc, self.samplers.at(slot)) };
        }
    }

    /// Tells the card of all of them again where what is added to their level has changed: another upscaler, another part of the output that is drawn.
    /// (A frame on its way may see either. From Tequila's `sampler.rs`, GPL-3.0-or-later.)
    fn samplers_anew(&self) {
        let now = samplers::goes_by();
        let mut sampled = self.sampled.lock().unwrap_or_else(|e| e.into_inner());
        if std::mem::replace(&mut sampled.0, now) == now {
            return;
        }
        for (&slot, record) in &sampled.1 {
            if let Some(desc) = self.described.read(record) {
                self.sampler(slot, &desc);
            }
        }
        tracing::info!("PC renderer: {} samplers go by what is drawn now", sampled.1.len());
    }

    /// The slot shows something else from now on: what it showed goes when no list reads it. Its turn.
    fn turn(&self, slot: u32, keep: Option<Keep>) -> u32 {
        let of = if let Some(Keep::Ours(t)) = &keep { t.id } else { 0 };
        if let Some(texture) = self.texture_of.get(slot as usize) {
            texture.store(of, Relaxed);
        }
        // (A draw's view is gone before any texture it can show.)
        if Self::of_ring(slot) {
            return 0;
        }
        // making(slot) excludes both a new owner and a delayed file arrival.
        // Even an empty slot must invalidate callbacks from the previous turn.
        if keep.is_none() && self.unkept(slot) {
            return self.advance_turn(slot);
        }
        let mut shard = self.keeps[slot as usize % SHARDS].lock().unwrap_or_else(|e| e.into_inner());
        let turn = self.advance_turn(slot);
        let before = self.replace_keep(&mut shard, slot, keep);
        drop(shard);
        if let Some(k) = before {
            self.past(k);
        }
        turn
    }

    #[inline]
    fn unkept(&self, slot: u32) -> bool {
        self.kept.as_ref().is_some_and(|kept| !kept[slot as usize].load(Acquire))
    }

    fn replace_keep(&self, shard: &mut HashMap<u32, Keep>, slot: u32, keep: Option<Keep>) -> Option<Keep> {
        let present = keep.is_some();
        let before = match keep {
            Some(k) => shard.insert(slot, k),
            None => shard.remove(&slot),
        };
        if present != before.is_some()
            && let Some(kept) = &self.kept
        {
            kept[slot as usize].store(present, Release);
        }
        before
    }

    fn advance_turn(&self, slot: u32) -> u32 {
        let turn = self.turns[slot as usize].fetch_add(1, Relaxed) + 1;
        self.waits[slot as usize].store(0, Release);
        turn
    }

    /// What the record at `record` says; `None`: nothing (one that was never written).
    ///
    /// # Safety
    /// `record` is a view record of the engine's, readable for 32 bytes, that nobody writes meanwhile.
    pub(crate) unsafe fn read(&self, record: u64) -> Option<Says> {
        // SAFETY: the caller's.
        records::read(&self.shapes, &unsafe { get::<Words>(record as usize) })
    }

    /// The address and size of the constants the record at `record` is of, if it is of constants.
    ///
    /// # Safety
    /// As [`Self::read`].
    #[inline]
    pub(crate) unsafe fn constants_at(record: u64) -> Option<(u64, u32)> {
        // SAFETY: the caller's.
        records::constants_of(&unsafe { get::<Words>(record as usize) })
    }

    /// The engine put a record into one of its ready tables: at `record`, which is its persistent place `place`.
    ///
    /// # Safety
    /// As [`Self::read`].
    pub(crate) unsafe fn entry(&self, place: u32, record: u64) {
        // SAFETY: the caller's.
        let borrowed = unsafe { self.write_entry(place, record) };
        let counts = self.counts.ready_writes(self.options.optimize);
        if borrowed { &counts.borrowed } else { &counts.own }.fetch_add(1, Relaxed);
    }

    /// As [`Self::entry`], returning whether this place could borrow its view.
    unsafe fn write_entry(&self, place: u32, record: u64) -> bool {
        // SAFETY: the caller's.
        let w = unsafe { get::<Words>(record as usize) };
        let sum = (place < TITLE && self.options.tables).then(|| records::sum(&w));
        if place < TITLE
            && let Some(lender) = records::origin(&w)
            && (!self.options.opt3 || lender != place)
        {
            let sum = sum.unwrap_or_else(|| records::sum(&w));
            // Pure read-only fast path: skip making(place) when place already borrows lender for identical words.
            if self.options.opt2 && self.places.still_borrows(place, lender, sum) {
                return true;
            }
            let mut making = self.places.making(place);
            if let Some(anew) = self.places.borrow(place, lender, sum) {
                if anew {
                    self.tell(place);
                    let borrowers = if self.options.borrow { Some(self.places.written(place, 0)) } else { None };
                    if borrowers.as_ref().is_none_or(|b| !b.is_empty()) {
                        drop(making);
                        let borrowers = borrowers.unwrap_or_else(|| self.places.written(place, 0));
                        // SAFETY: the caller's.
                        unsafe { self.give_views(place, borrowers, record) };
                        making = self.places.making(place);
                    }
                    // (Its lender may have been written meanwhile, and the place have a view of its own again: that stays, and what it shows.)
                    if self.of(place) != place {
                        let has_keep = self.kept.as_ref().map_or_else(
                            || self.keeps[place as usize % SHARDS].lock().unwrap_or_else(|e| e.into_inner()).contains_key(&place),
                            |kept| kept[place as usize].load(Acquire),
                        );
                        if has_keep {
                            let mut vacant = self.vacant.lock().unwrap_or_else(|e| e.into_inner());
                            vacant.retain(|&(_, other)| other != place);
                            vacant.push_back((self.frame.load(Relaxed), place));
                        } else if self.options.borrow {
                            self.texture_of[place as usize].store(0, Relaxed);
                            self.advance_turn(place);
                        } else {
                            self.turn(place, None);
                        }
                    }
                    drop(making);
                }
                return true;
            }
        }
        // SAFETY: the caller's.
        unsafe { self.record_with(place, record, sum.map(|s| (&w, s))) };
        false
    }

    /// The own slots of places that have borrowed another's for [`FRAMES`] show nothing from now on, and their textures go.
    fn vacate(&self, now: u64) {
        let mut done = Vec::new();
        {
            let mut vacant = self.vacant.lock().unwrap_or_else(|e| e.into_inner());
            while vacant.front().is_some_and(|(since, _)| since + FRAMES <= now) {
                done.extend(vacant.pop_front().map(|(_, place)| place));
            }
        }
        for place in done {
            let _making = self.places.making(place);
            if self.of(place) != place {
                self.turn(place, None);
                self.null(place, 4);
                self.counts.vacated.fetch_add(1, Relaxed);
            }
        }
    }

    #[inline]
    fn keep_matches(keep: Option<&Keep>, stood: usize) -> bool {
        match keep {
            Some(Keep::Ours(t)) => t.has_resource_raw(stood),
            Some(Keep::File(t)) => t.resource().as_raw() as usize == stood,
            None => false,
        }
    }

    /// Whether the slot shows a texture that it does not keep alive.
    fn is_stale(&self, slot: u32) -> bool {
        let stands = self.stands_in[slot as usize].load(Acquire);
        if stands == 0 {
            return false;
        }
        let shard = self.keeps[slot as usize % SHARDS].lock().unwrap_or_else(|e| e.into_inner());
        let stood = self.stands_in[slot as usize].load(Acquire);
        stood != 0 && !Self::keep_matches(shard.get(&slot), stood)
    }

    fn evict_if_stale(&self, slot: u32) {
        let _making = self.places.making(slot);
        if self.is_stale(slot) {
            if self.counts.stale.fetch_add(1, Relaxed) < 32 {
                tracing::warn!("PC renderer: slot {slot} (of {}) showed a texture that it did not keep: {:?}", self.of(slot), self.shown(slot));
            }
            self.turn(slot, None);
            self.null(slot, 4);
        }
    }

    /// Looks through some of the slots in each frame, through all in [`ROUND`]: one that shows a texture it does not keep would have the card read
    /// memory that is gone, and lose the device. It shows nothing instead, and the log hears of it.
    fn look_through(&self, now: u64) {
        self.look_through_with(now, sweep_opt());
    }

    fn look_through_with(&self, now: u64, batched: bool) {
        let each = TITLE.div_ceil(ROUND);
        let first = (now % u64::from(ROUND)) as u32 * each;
        let end = (first + each).min(TITLE);
        if first >= end {
            return;
        }
        if !batched {
            for slot in first..end {
                if self.is_stale(slot) {
                    self.evict_if_stale(slot);
                }
            }
            return;
        }
        thread_local! {
            static SWEEP: std::cell::RefCell<(Vec<u32>, Vec<u32>, Vec<u32>)> = const {
                std::cell::RefCell::new((Vec::new(), Vec::new(), Vec::new()))
            };
        }
        let candidates = SWEEP.with_borrow_mut(|(nonzero, grouped, stale)| {
            nonzero.clear();
            let mut counts = [0usize; SHARDS];
            for (i, atom) in self.stands_in[first as usize..end as usize].iter().enumerate() {
                if atom.load(Acquire) != 0 {
                    let slot = first + i as u32;
                    nonzero.push(slot);
                    counts[slot as usize % SHARDS] += 1;
                }
            }
            if nonzero.is_empty() {
                return None;
            }
            let mut offsets = [0usize; SHARDS + 1];
            for s in 0..SHARDS {
                offsets[s + 1] = offsets[s] + counts[s];
            }
            let mut write = offsets;
            grouped.resize(nonzero.len(), 0);
            for &slot in nonzero.iter() {
                let s = slot as usize % SHARDS;
                grouped[write[s]] = slot;
                write[s] += 1;
            }
            stale.clear();
            for s in 0..SHARDS {
                let (from, to) = (offsets[s], offsets[s + 1]);
                if from == to {
                    continue;
                }
                let shard = self.keeps[s].lock().unwrap_or_else(|e| e.into_inner());
                for &slot in &grouped[from..to] {
                    let stood = self.stands_in[slot as usize].load(Acquire);
                    if stood != 0 && !Self::keep_matches(shard.get(&slot), stood) {
                        stale.push(slot);
                    }
                }
            }
            if stale.is_empty() {
                None
            } else {
                stale.sort_unstable();
                Some(stale.clone())
            }
        });
        if let Some(found) = candidates {
            for slot in found {
                self.evict_if_stale(slot);
            }
        }
    }

    /// The engine wrote its persistent record `place`, at `record`.
    ///
    /// # Safety
    /// As [`Self::read`].
    pub(crate) unsafe fn record(&self, place: u32, record: u64) {
        // SAFETY: the caller's.
        unsafe { self.record_with(place, record, None) };
    }

    unsafe fn record_with(&self, place: u32, record: u64, cached: Option<(&Words, u64)>) {
        self.counts.records.fetch_add(1, Relaxed);
        if !self.options.tables || self.counts.highest.load(Relaxed) < u64::from(place) {
            self.counts.highest.fetch_max(u64::from(place), Relaxed);
        }
        if place >= TITLE {
            self.counts.beyond.fetch_add(1, Relaxed);
            return;
        }
        let words;
        // SAFETY: the caller's.
        unsafe {
            let (w, sum) = if let Some(pair) = cached {
                pair
            } else {
                words = get::<Words>(record as usize);
                (&words, records::sum(&words))
            };
            self.give_views(place, self.places.written(place, sum), record);
            self.own_view(place, record, self.options.tables.then_some(w));
        }
    }

    /// Rebuild the borrowers detached by Places::written, outside the lender's locks.
    ///
    /// # Safety
    /// As [`Self::read`], for every record of the heap.
    unsafe fn give_views(&self, place: u32, borrowers: Vec<u32>, record: u64) {
        for borrower in borrowers {
            self.counts.given.fetch_add(1, Relaxed);
            // SAFETY: the caller's. (If the engine writes it just now, it says so afterwards, and the view is made again.)
            unsafe { self.own_view(borrower, record - 32 * u64::from(place) + 32 * u64::from(borrower), None) };
        }
    }

    /// The engine gave back `place`, with its record at `record`, and no list reads it any more: what it showed is kept alive for it no longer.
    ///
    /// # Safety
    /// As [`Self::read`], for every record of the heap.
    pub(crate) unsafe fn given_back(&self, place: u32, record: u64) {
        // (Most show buffers, or a file's texture that is gone already.)
        if self.unkept(place) {
            return;
        }
        match self.keeps[place as usize % SHARDS].lock().unwrap_or_else(|e| e.into_inner()).get(&place) {
            None => return,
            Some(Keep::Ours(t)) if Arc::strong_count(t) == 1 => {
                self.counts.ended.fetch_add(1, Relaxed);
                self.counts.ended_bytes.fetch_add(t.bytes, Relaxed);
            }
            Some(_) => {}
        }
        // (A ready table with a copy of the record goes on showing what that says.)
        // SAFETY: the caller's.
        unsafe { self.give_views(place, self.places.written(place, 0), record) };
        let _making = self.places.making(place);
        self.turn(place, None);
        self.null(place, 4);
    }

    /// These textures of ours (by their numbers) go now: what still shows one, a place whose record speaks of an object that is gone, shows nothing.
    /// (No list is begun that the card is not through with, and none begins until this returns.)
    pub(crate) fn let_go_of(&self, these: &HashSet<u32>) {
        // Copies of views that were made for a draw may show them too.
        self.went.fetch_add(1, Relaxed);
        let is = |k: &Keep| matches!(k, Keep::Ours(t) if these.contains(&t.id));
        let shard = |slot: u32| self.keeps[slot as usize % SHARDS].lock().unwrap_or_else(|e| e.into_inner());
        let slots: Vec<u32> = if self.options.retire {
            let mut slots = Vec::new();
            for n in 0..SHARDS as u32 {
                slots.extend(shard(n).iter().filter(|(_, k)| is(k)).map(|(&slot, _)| slot));
            }
            slots
        } else {
            (0..SHARDS as u32).flat_map(|n| shard(n).iter().filter(|(_, k)| is(k)).map(|(&slot, _)| slot).collect::<Vec<_>>()).collect()
        };
        for slot in slots {
            let _making = self.places.making(slot);
            // (Somebody may have written another view there meanwhile.)
            if shard(slot).get(&slot).is_some_and(is) {
                self.turn(slot, None);
                self.null(slot, 4);
            }
        }
        let gone: VecDeque<_> = {
            let mut old = self.old.lock().unwrap_or_else(|e| e.into_inner());
            if self.options.retire {
                let mut gone = VecDeque::new();
                for _ in 0..old.len() {
                    let Some(entry) = old.pop_front() else { break };
                    if is(&entry.1) { gone.push_back(entry) } else { old.push_back(entry) }
                }
                gone
            } else {
                let (gone, others) = old.drain(..).partition(|(_, k)| is(k));
                *old = others;
                gone
            }
        };
        // (Released outside the lock.)
        drop(gone);
    }

    /// Non-blocking zombie reaper for persistent slots in `keeps` still holding `Keep::Ours(Arc<Tex>)` long after
    /// `Textures::retire()` released the texture (`>= min_frames` old, `3x` the `FRAMES = 6` GPU flight window).
    /// Reaped entries move into `self.old` for `FRAMES` additional frames before their final `Arc<Tex>` drops,
    /// freeing dead RT/DS/texture VRAM with zero GPU stall and zero UAF risk.
    pub(crate) fn reap_retired_ours(&self, min_frames: u64) -> (u64, u64) {
        self.reap_retired_ours_inner(min_frames, None)
    }

    fn reap_retired_ours_inner(&self, min_frames: u64, clear_epoch: Option<u64>) -> (u64, u64) {
        if !reap_zombie_views_on() {
            return (0, 0);
        }
        let tex_frame = self.textures.current_frame();
        let mut candidates: Vec<(u32, u32, u64)> = Vec::new();
        let mut has_unready_retired = false;
        for shard in &self.keeps {
            let guard = shard.lock().unwrap_or_else(|e| e.into_inner());
            for (&slot, keep) in guard.iter() {
                if let Keep::Ours(t) = keep {
                    if t.is_retired_for(tex_frame, min_frames) {
                        candidates.push((slot, t.id, t.total_bytes()));
                    } else if t.is_retired_for(tex_frame, 0) {
                        has_unready_retired = true;
                    }
                }
            }
        }
        if candidates.is_empty() {
            if !has_unready_retired && let Some(epoch) = clear_epoch {
                self.textures.clear_retained_retired_if(epoch);
            }
            return (0, 0);
        }
        let mut reaped_slots = 0u64;
        let mut seen_ids = HashSet::new();
        let mut reaped_bytes = 0u64;
        for (slot, id, bytes) in candidates {
            let reaped = {
                let _making = self.places.making(slot);
                let still_retired = {
                    let shard = self.keeps[slot as usize % SHARDS].lock().unwrap_or_else(|e| e.into_inner());
                    matches!(shard.get(&slot), Some(Keep::Ours(t)) if t.id == id && t.is_retired_for(tex_frame, min_frames))
                };
                if still_retired {
                    self.turn(slot, None);
                    self.null(slot, 4);
                    true
                } else {
                    false
                }
            };
            if reaped {
                self.tell_borrowers(slot);
                reaped_slots += 1;
                if seen_ids.insert(id) {
                    reaped_bytes += bytes;
                }
            }
        }
        if reaped_slots > 0 {
            self.went.fetch_add(1, Relaxed);
            self.counts.reaped_slots.fetch_add(reaped_slots, Relaxed);
            self.counts.reaped_textures.fetch_add(seen_ids.len() as u64, Relaxed);
            self.counts.reaped_bytes.fetch_add(reaped_bytes, Relaxed);
        }
        if !has_unready_retired && let Some(epoch) = clear_epoch {
            self.textures.clear_retained_retired_if(epoch);
        }
        (reaped_slots, reaped_bytes)
    }

    /// Writes the view the record of `place` speaks of, at `record`, into the place's own slot.
    ///
    /// # Safety
    /// As [`Self::read`].
    unsafe fn own_view(&self, place: u32, record: u64, cached: Option<&Words>) {
        {
            let _making = self.places.making(place);
            self.places.own(place);
            // SAFETY: the caller's.
            let says = match cached {
                Some(words) => records::read(&self.shapes, words),
                None => unsafe { self.read(record) },
            };
            match says {
                Some(r) => self.describe(place, &r),
                None => {
                    self.turn(place, None);
                    self.null(place, 4);
                }
            }
        }
        self.tell_borrowers(place);
    }

    /// Writes what `r` describes into the slot (a file texture later).
    pub(crate) fn describe(&self, slot: u32, r: &Says) {
        self.describe_with(slot, r, false);
    }

    fn describe_with(&self, slot: u32, r: &Says, last: bool) {
        match r {
            Says::Constant { address, size } => {
                self.counts.constants.fetch_add(1, Relaxed);
                self.turn(slot, None);
                self.constants(slot, self.space.title_address(*address), *size, r, last);
            }
            Says::Shader { resource, desc } | Says::Unordered { resource, desc } => {
                let unordered = matches!(r, Says::Unordered { .. });
                match resource.what() {
                    Some(What::Buffer { address, bytes }) => {
                        self.turn(slot, None);
                        // (No description: the whole buffer, raw.)
                        let words = desc.unwrap_or_else(|| whole_buffer(bytes, unordered));
                        self.described_buffer(slot, &words, unordered, address, r, last);
                    }
                    Some(What::Texture { desc: shape, .. }) if Shape::of(&shape).drawn() || unordered => {
                        self.own(slot, resource.object, &shape, desc.as_ref(), unordered);
                    }
                    Some(What::Texture { desc: shape, address }) => {
                        // (Said first: whoever makes the texture ours looks for it after that.)
                        self.note(slot, resource.object as u64, r);
                        if let Some(t) = self.textures.get(resource.object) {
                            if self.options.opt3 {
                                let tex = self.textures.check_fit(resource.object, &shape, t);
                                self.own_with(slot, resource.object, &shape, desc.as_ref(), false, tex);
                            } else {
                                drop(t);
                                self.own(slot, resource.object, &shape, desc.as_ref(), false);
                            }
                        } else if files::is_handle(address) {
                            self.streamed(slot, address, desc.as_ref());
                        } else {
                            self.in_memory(slot, address, &shape, desc.as_ref());
                        }
                    }
                    None => {
                        self.turn(slot, None);
                        // (Without an object it is one of the engine's views of nothing.)
                        if resource.object != 0 {
                            self.why_of("a view of an object that is gone", || format!("slot {slot}: {:#x} as {desc:?}", resource.object));
                        }
                        self.nothing(slot, unordered, desc.map_or(4, |d| d[1]));
                    }
                }
            }
            Says::Placed { unordered, resource, desc } => {
                let (words, memory) = placed_view(desc);
                let address = self.space.title_address(memory);
                if resource[0] == D3D12_RESOURCE_DIMENSION_BUFFER.0 as u32 {
                    self.turn(slot, None);
                    self.described_buffer(slot, words, *unordered, address, r, last);
                } else if let Some(object) = self.textures.target_at(address)
                    && let Some(What::Texture { desc: shape, .. }) = resources::what(object)
                {
                    self.own(slot, object, &shape, Some(words), *unordered);
                } else if *unordered {
                    self.turn(slot, None);
                    self.why("a texture shaders write in memory without an object");
                    self.nothing(slot, true, words[1]);
                } else if address == 0 {
                    self.turn(slot, None);
                    self.counts.empty.fetch_add(1, Relaxed);
                    self.null(slot, words[1].clamp(2, 10));
                } else {
                    self.note(slot, address, r);
                    match self.textures.copied_at(address).map(|o| (o, resources::what(o))) {
                        Some((object, Some(What::Texture { desc: shape, .. }))) => self.own(slot, object, &shape, Some(words), false),
                        _ if files::is_handle(address) => self.streamed(slot, address, Some(words)),
                        _ => self.in_memory(slot, address, resource, Some(words)),
                    }
                }
            }
        }
    }

    /// The slot's next turn shows `what`, a texture of the files' kind.
    fn note(&self, slot: u32, what: u64, says: &Says) {
        if !Self::of_ring(slot) {
            let turn = self.turns[slot as usize].load(Relaxed) + 1;
            let shown = Shown { what, says: says.clone(), turn };
            self.shows[slot as usize % SHARDS].lock().unwrap_or_else(|e| e.into_inner()).insert(slot, shown);
        }
    }

    /// A texture of the files' kind is ours from now on: the slots that show it are written anew. How many there were.
    pub(crate) fn became_ours(&self, object: usize, address: u64) -> usize {
        let mut n = 0;
        for shard in &self.shows {
            let slots: Vec<(u32, u32, Says)> = {
                let mut shard = shard.lock().unwrap_or_else(|e| e.into_inner());
                // (Slots that show something else by now are forgotten on the way.)
                shard.retain(|&slot, s| s.turn.wrapping_sub(self.turns[slot as usize].load(Relaxed)) < 1 << 31);
                shard
                    .iter()
                    .filter(|(_, s)| s.what != 0 && (s.what == object as u64 || s.what == address))
                    .map(|(&slot, s)| (slot, s.turn, s.says.clone()))
                    .collect()
            };
            for (slot, turn, r) in &slots {
                {
                    let _making = self.places.making(*slot);
                    // (The engine may have written another view into it since: that one stays.)
                    if !self.there(*slot, *turn) {
                        continue;
                    }
                    self.describe(*slot, r);
                    n += 1;
                }
                self.tell_borrowers(*slot);
            }
        }
        n
    }

    /// Refreshes any persistent SRV/UAV slots currently showing `old_id` onto the new texture published for `object`
    /// (used by Wave D2.9 Phase 5B live alias repacking & fallback promotion without stalling on `Submission::still()`).
    pub(crate) fn rebind_texture(&self, old_id: u32, object: usize) {
        let Some(all) = self.ours_views.lock().unwrap_or_else(|e| e.into_inner()).remove(&old_id) else { return };
        for v in all {
            {
                let _making = self.places.making(v.slot);
                if self.turns[v.slot as usize].load(Relaxed) != v.turn {
                    continue;
                }
                self.own(v.slot, object, &v.shape, v.words.as_ref(), v.unordered);
            }
            self.tell_borrowers(v.slot);
        }
    }

    /// Drops stale tracked descriptor records when an RT/DS texture retires cleanly.
    pub(crate) fn forget_texture_views(&self, id: u32) {
        if !self.textures.alias().is_full() {
            return;
        }
        if let Ok(mut tracked) = self.ours_views.try_lock() {
            tracked.remove(&id);
        }
    }

    /// Something is done with the texture of an object for the first time: the slots that were to show it do from now on.
    pub(crate) fn born(&self, object: usize) {
        let Some(all) = self.unborn().remove(&object) else { return };
        for v in all {
            {
                let _making = self.places.making(v.slot);
                if self.turns[v.slot as usize].load(Relaxed) != v.turn {
                    continue;
                }
                self.own(v.slot, object, &v.shape, v.words.as_ref(), v.unordered);
            }
            self.tell_borrowers(v.slot);
        }
    }

    /// A depth texture's lazy UAV twin was just materialized: populate any deferred persistent UAV slots.
    pub(crate) fn twins_born(&self, object: usize) {
        let Some(all) = self.unborn_twins().remove(&object) else { return };
        for v in all {
            {
                let _making = self.places.making(v.slot);
                if self.turns[v.slot as usize].load(Relaxed) != v.turn {
                    continue;
                }
                self.own(v.slot, object, &v.shape, v.words.as_ref(), v.unordered);
            }
            self.tell_borrowers(v.slot);
        }
    }

    fn unborn(&self) -> MutexGuard<'_, Map<usize, Vec<Unborn>>> {
        self.unborn.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn unborn_twins(&self) -> MutexGuard<'_, Map<usize, Vec<Unborn>>> {
        self.unborn_twins.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The engine wrote a view for one draw at `record`: into `slot` of the ring. `false`: the slot shows nothing.
    ///
    /// # Safety
    /// As [`Self::record`].
    pub(crate) unsafe fn transient(&self, slot: u32, record: u64) -> bool {
        // SAFETY: the caller's.
        unsafe { self.transient_cached(slot, record).0 }
    }

    /// Like [`Self::transient`], also returning whether the descriptor depends strictly on already-backed buffer
    /// addresses (never unaligned `off_256` constants, unbacked addresses, or mutable textures) so the command list
    /// may safely reuse `slot` for identical raw 32-byte records within the same `move_epoch`.
    ///
    /// # Safety
    /// As [`Self::record`].
    pub(crate) unsafe fn transient_cached(&self, slot: u32, record: u64) -> (bool, bool) {
        self.counts.transient.fetch_add(1, Relaxed);
        // SAFETY: the caller's.
        match unsafe { self.read(record) } {
            Some(r) => {
                let cacheable = match &r {
                    // Aligned CBVs bind the live GPU VA directly (safe within `move_epoch`); unaligned constants go
                    // through `off_256` copy-on-demand (`Kept`) whose staging VA can change on CPU writes.
                    Says::Constant { address, .. } => {
                        let addr = self.space.title_address(*address);
                        addr.is_multiple_of(256) && self.space.backed(addr, 1)
                    }
                    // Backed buffer SRVs/UAVs are safe within `move_epoch` (any `Space::hold` move bumps `move_epoch`
                    // via `Views::moved()`, invalidating `transient_slots` before the next lookup).
                    Says::Shader { resource, .. } | Says::Unordered { resource, .. } => matches!(
                        resource.what(),
                        Some(What::Buffer { address, .. })
                            if self.space.backed(self.space.title_address(address), 1)
                    ),
                    // Placed buffer views often carry arena CPU pointers; translate via `title_address()` first!
                    Says::Placed { resource, desc, .. } if resource[0] == D3D12_RESOURCE_DIMENSION_BUFFER.0 as u32 => {
                        let raw = u64::from(desc[10]) | u64::from(desc[11]) << 32;
                        let addr = self.space.title_address(raw);
                        self.space.backed(addr, 1)
                    }
                    Says::Placed { .. } => false,
                };
                self.describe(slot, &r);
                (true, cacheable)
            }
            None => {
                self.null(slot, 4);
                (false, false)
            }
        }
    }

    /// Materialize a cell of a draw's table. The engine reuses record addresses,
    /// so resolve the current object (including its turn) and decode its range
    /// before looking in the recorder's cache. Patchable views use transient().
    ///
    /// # Safety
    /// As [`Self::read`]. `ring` belongs to this list.
    pub(super) unsafe fn draw_slot(&self, ring: &mut DrawViews, record: u64) -> u32 {
        // SAFETY: the caller's.
        let words = unsafe { get::<Words>(record as usize) };
        let direct = self.options.lighting && self.options.ring && placed_srv(&words);
        let view = if direct { self.placed_buffer(&words) } else { None };
        // Keep the full decoder for objects (including their turns), UAVs and all diagnostics.
        let says = if view.is_none() { records::read(&self.shapes, &words) } else { None };
        if let Some(v) = view.or_else(|| self.draw_buffer(says.as_ref()?)) {
            // Twelve-byte texels may require a second window and additional tile
            // mappings. UAVs must register their write range even on a repeat.
            let cache = !v.unordered && !matches!(v.form, Form::Typed { texel: 12, .. });
            let bytes = v.own_bytes();
            let key = ReadKey::of(&v);
            let index = key.index(self.options.optimize && self.options.opt2);
            let bit = 1 << index;
            // Aligned raw views with different shifts, lengths or strides
            // often alternate at the same address. Probe the displaced SRV
            // only on a miss. Both ways belong exclusively to this list.
            if cache
                && ring.valid & bit != 0
                && let Some(&(_, slot)) = ring.recent[index].0.iter().find(|p| p.0 == key)
                && self.same_buffer(slot, &v, bytes)
            {
                ring.reused += 1;
                return slot;
            }
            if v.unordered {
                self.space.mark_gpu_written(v.address, bytes.max(1));
            }
            let slot = ring.take(self, 1);
            ring.written += 1;
            self.turn(slot, None);
            if let Some(r) = &says {
                self.stands(slot, v.address, bytes, r, false);
            } else {
                self.stand_draw(v.address, bytes);
            }
            if self.buffer_range(slot, &v, bytes) && cache {
                let bucket = &mut ring.recent[index].0;
                bucket[1] = if self.options.opt2 && ring.valid & bit != 0 { bucket[0] } else { Default::default() };
                bucket[0] = (key, slot);
                ring.valid |= bit;
            }
            return slot;
        }
        let slot = ring.take(self, 1);
        self.counts.transient.fetch_add(1, Relaxed);
        match says {
            Some(r) => self.describe(slot, &r),
            None => self.null(slot, 4),
        }
        slot
    }

    #[inline]
    fn same_buffer(&self, slot: u32, v: &BufferView, bytes: u64) -> bool {
        let va = if self.options.opt3
            && v.address < super::space::SHORT
            && let Some((va, _)) = self.space.backed_view(v.address, bytes)
        {
            va
        } else if self.space.backed(v.address, bytes) {
            self.space.va(v.address)
        } else {
            return false;
        };
        va + u64::from(v.shift) == self.va(slot)
    }

    fn draw_buffer(&self, says: &Says) -> Option<BufferView> {
        match says {
            Says::Shader { resource, desc } | Says::Unordered { resource, desc } => {
                let What::Buffer { address, bytes } = resource.what()? else { return None };
                let unordered = matches!(says, Says::Unordered { .. });
                let words = desc.unwrap_or_else(|| whole_buffer(bytes, unordered));
                decode::buffer(&words, unordered, address).ok()
            }
            Says::Placed { unordered, resource, desc } if resource[0] == D3D12_RESOURCE_DIMENSION_BUFFER.0 as u32 => {
                let (words, memory) = placed_view(desc);
                decode::buffer(words, *unordered, self.space.title_address(memory)).ok()
            }
            _ => None,
        }
    }

    /// The buffer case of records::described. There is no numbered shape or object
    /// to resolve. Keep alignment, bounds, format conversion and slack in decode::buffer.
    #[inline]
    fn placed_buffer(&self, w: &Words) -> Option<BufferView> {
        let memory = u64::from(w[2]) | u64::from(w[3]) << 32;
        let desc = [w[4] & 255, decode::BUFFER, w[7], 0, w[5], w[4] >> 8 & 255, w[6], w[4] >> 16, w[1] >> 8 & 1, 0];
        decode::buffer(&desc, false, self.space.title_address(memory)).ok()
    }

    /// The bytes a view made for one draw shows, if it is one of raw bytes for shaders to read: their address and number.
    ///
    /// # Safety
    /// As [`Self::record`].
    pub(crate) unsafe fn raw_bytes(&self, record: u64) -> Option<(u64, u64)> {
        // SAFETY: the caller's.
        self.raw_bytes_of(&unsafe { get::<Words>(record as usize) })
    }

    #[inline]
    pub(super) fn raw_bytes_of(&self, record: &Words) -> Option<(u64, u64)> {
        if !records::may_be_raw_shader(record) {
            return None;
        }
        if self.options.lighting && placed_srv(record) {
            let v = self.placed_buffer(record)?;
            return raw_range(v);
        }
        let (words, memory) = match records::read(&self.shapes, record)? {
            Says::Shader { resource, desc } => match resource.what()? {
                What::Buffer { address, bytes } => (desc.unwrap_or_else(|| whole_buffer(bytes, false)), address),
                What::Texture { .. } => return None,
            },
            Says::Placed { unordered: false, resource, desc } if resource[0] == D3D12_RESOURCE_DIMENSION_BUFFER.0 as u32 => {
                let (words, memory) = placed_view(&desc);
                (*words, memory)
            }
            _ => return None,
        };
        let v = decode::buffer(&words, false, self.space.title_address(memory)).ok()?;
        raw_range(v)
    }

    /// The bytes a view shows, whatever its kind and format: their address and number. None of a texture.
    ///
    /// # Safety
    /// As [`Self::record`].
    pub(crate) unsafe fn bytes_shown(&self, record: u64) -> Option<(u64, u64)> {
        // SAFETY: the caller's.
        unsafe { self.bytes_and_shift(record) }.map(|(address, bytes, _)| (address, bytes))
    }

    /// The same from the first byte of the title's own view on: the card's may begin up to twelve bytes before it.
    ///
    /// # Safety
    /// As [`Self::record`].
    pub(crate) unsafe fn own_bytes_shown(&self, record: u64) -> Option<(u64, u64)> {
        // SAFETY: the caller's.
        unsafe { self.bytes_and_shift(record) }.map(|(address, bytes, shift)| (address + shift, bytes - shift))
    }

    unsafe fn bytes_and_shift(&self, record: u64) -> Option<(u64, u64, u64)> {
        // SAFETY: the caller's.
        let (words, memory, unordered) = match unsafe { self.read(record) }? {
            Says::Constant { address, size } => return Some((self.space.title_address(address), size.into(), 0)),
            Says::Shader { resource, desc } => (desc, resource, false),
            Says::Unordered { resource, desc } => (desc, resource, true),
            Says::Placed { unordered, resource, desc } if resource[0] == D3D12_RESOURCE_DIMENSION_BUFFER.0 as u32 => {
                let memory = self.space.title_address(u64::from(desc[10]) | u64::from(desc[11]) << 32);
                let v = decode::buffer(&desc[..10].try_into().expect("ten"), unordered, memory).ok()?;
                return Some((v.address, v.own_bytes(), v.shift.into()));
            }
            _ => return None,
        };
        let What::Buffer { address, bytes } = memory.what()? else { return None };
        let v = decode::buffer(&words.unwrap_or_else(|| whole_buffer(bytes, unordered)), unordered, self.space.title_address(address)).ok()?;
        Some((v.address, v.own_bytes(), v.shift.into()))
    }

    /// The texture a slot's view really shows, for people. (A slot of the ring does not say.)
    pub(crate) fn shown(&self, slot: u32) -> Option<String> {
        if Self::of_ring(slot) || self.unkept(slot) {
            return None;
        }
        let shard = self.keeps[slot as usize % SHARDS].lock().unwrap_or_else(|e| e.into_inner());
        shard.get(&slot).map(|k| match k {
            Keep::Ours(t) => format!("tex{}", t.id),
            Keep::File(t) => super::listing::file(t),
        })
    }

    /// The texture itself, the words of its view, and which one of ours it is. (Nothing of a slot of the ring.)
    pub(super) fn texture_shown(&self, slot: u32) -> Option<(ID3D12Resource, [u32; 10], Option<Arc<Tex>>)> {
        if Self::of_ring(slot) || self.unkept(slot) {
            return None;
        }
        let shard = self.keeps[slot as usize % SHARDS].lock().unwrap_or_else(|e| e.into_inner());
        match shard.get(&slot)? {
            Keep::Ours(t) if self.options.opt3 => {
                let t = t.clone();
                drop(shard);
                Some((t.resource.clone(), t.view(None, false)?.0, Some(t)))
            }
            Keep::Ours(t) => Some((t.resource.clone(), t.view(None, false)?.0, Some(t.clone()))),
            Keep::File(t) => Some((t.resource().clone(), t.words, None)),
        }
    }

    /// The view at `record` as a program that moves 16-bit halves of it is shown it: a buffer view in a 16-bit float or signed format in
    /// the unsigned one of the same layout, in `slot` of the ring. `false`: it is no such view, its own slot serves.
    ///
    /// # Safety
    /// As [`Self::record`].
    pub(crate) unsafe fn twin(&self, slot: u32, record: u64) -> bool {
        // SAFETY: the caller's.
        let Some(mut r) = (unsafe { self.read(record) }) else { return false };
        let words = match &mut r {
            Says::Shader { desc: Some(d), .. } | Says::Unordered { desc: Some(d), .. } => &mut d[..],
            Says::Placed { desc, .. } => &mut desc[..],
            _ => return false,
        };
        let Some(unsigned) = unsigned_twin(words[0]).filter(|_| words[1] == decode::BUFFER) else { return false };
        words[0] = unsigned;
        self.describe(slot, &r);
        true
    }

    /// Whether the slot is one of the ring's.
    #[inline]
    fn of_ring(slot: u32) -> bool {
        slot >= TITLE
    }

    /// Changes whenever textures went from under the views.
    pub(crate) fn went(&self) -> u64 {
        self.went.load(Relaxed)
    }

    /// Changes whenever any buffer moves from title memory to card memory (`Views::moved`),
    /// so per-list descriptor caches invalidate immediately.
    #[inline]
    pub(crate) fn move_epoch(&self) -> u64 {
        self.move_epoch.load(std::sync::atomic::Ordering::Acquire)
    }

    /// The number of the frame.
    pub(crate) fn now(&self) -> u64 {
        self.frame.load(Relaxed)
    }

    /// Buffer views whose memory nobody has said anything about since they were written show the title's own memory from now on.
    pub(crate) fn settle(&self) {
        if !self.any_bare.swap(false, Relaxed) {
            return;
        }
        let bare = {
            let mut bare = self.bare.lock().unwrap_or_else(|e| e.into_inner());
            // (The buffer of the newest ones may be about to be announced.)
            let old = if self.options.retire {
                bare.extract_if(.., |b| b.0.elapsed() >= ANNOUNCED).collect()
            } else {
                let (old, new): (Vec<_>, Vec<_>) = bare.drain(..).partition(|b| b.0.elapsed() >= ANNOUNCED);
                *bare = new;
                old
            };
            if !bare.is_empty() {
                self.any_bare.store(true, Relaxed);
            }
            old
        };
        for (_, slot, turn, says) in bare {
            {
                let _making = self.places.making(slot);
                if self.turns[slot as usize].load(Relaxed) != turn {
                    continue;
                }
                self.counts.loose.fetch_add(1, Relaxed);
                self.describe_with(slot, &says, true);
            }
            self.tell_borrowers(slot);
        }
    }

    /// A buffer has got memory of the card's where the title's own was shown ([`Space::hold`]): its views, which were written before the engine said
    /// that it made it, are written again.
    pub(crate) fn moved(&self, address: u64, len: u64) {
        self.move_epoch.fetch_add(1, std::sync::atomic::Ordering::Release);
        let of: Vec<_> = {
            let mut loose = self.loose.lock().unwrap_or_else(|e| e.into_inner());
            loose.extract_if(.., |([at, bytes], ..)| *at < address + len && address < *at + (*bytes).max(1)).collect()
        };
        for (_, slot, turn, says) in of {
            {
                let _making = self.places.making(slot);
                if self.turns[slot as usize].load(Relaxed) != turn {
                    continue;
                }
                self.counts.moved.fetch_add(1, Relaxed);
                self.describe_with(slot, &says, false);
            }
            self.tell_borrowers(slot);
        }
    }

    fn described_buffer(&self, slot: u32, words: &[u32; 10], unordered: bool, memory: u64, says: &Says, last: bool) {
        self.counts.buffers.fetch_add(1, Relaxed);
        match decode::buffer(words, unordered, memory) {
            Ok(v) => {
                let bytes = v.own_bytes();
                if unordered {
                    self.space.mark_gpu_written(v.address, bytes.max(1));
                }
                self.stands(slot, v.address, bytes, says, last);
                self.buffer_range(slot, &v, bytes);
            }
            Err(why) => {
                if why != Why::Empty {
                    self.why_with(|| format!("a buffer view: {why:?}, format {}", words[0]));
                }
                self.nothing(slot, unordered, decode::BUFFER);
            }
        }
    }

    /// A view of a texture the game draws into.
    pub(super) fn own(&self, slot: u32, object: usize, shape: &[u32; 14], words: Option<&[u32; 10]>, unordered: bool) {
        self.own_with(slot, object, shape, words, unordered, self.textures.fitting(object, shape));
    }

    fn own_with(&self, slot: u32, object: usize, shape: &[u32; 14], words: Option<&[u32; 10]>, unordered: bool, mut tex: Option<Arc<Tex>>) {
        self.counts.ours.fetch_add(1, Relaxed);
        if tex.is_none() {
            let nothing = || self.nothing(slot, unordered, words.map_or(4, |w| w[1].clamp(2, 10)));
            if !Self::of_ring(slot) {
                let turn = self.turn(slot, None);
                nothing();
                let mut unborn = self.unborn();
                // (Whoever makes it now puts it into the books first and looks here after that.)
                tex = self.textures.fitting(object, shape);
                if tex.is_none() {
                    let its = unborn.entry(object).or_default();
                    if its.len() > 64 {
                        its.retain(|v| self.turns[v.slot as usize].load(Relaxed) == v.turn);
                    }
                    its.push(Unborn { slot, turn, shape: *shape, words: words.copied(), unordered });
                    return;
                }
            } else if unordered {
                // (The draw this view is for writes it.)
                tex = self.textures.of(object, shape);
            } else {
                return nothing();
            }
        }
        if let Some(t) = tex.as_ref()
            && unordered
            && t.can_twin
            && !t.has_twins()
            && !Self::of_ring(slot)
        {
            let turn = self.turn(slot, None);
            self.nothing(slot, true, words.map_or(4, |w| w[1].clamp(2, 10)));
            let mut unborn = self.unborn_twins();
            // Double-check under lock: if ensure_twins() materialized meanwhile, fall through and bind immediately.
            if !t.has_twins() {
                let its = unborn.entry(object).or_default();
                if its.len() > 64 {
                    its.retain(|v| self.turns[v.slot as usize].load(Relaxed) == v.turn);
                }
                its.push(Unborn { slot, turn, shape: *shape, words: words.copied(), unordered });
                return;
            }
        }
        let orig_words = words;
        if let Some(tex) = &tex
            && let Some((words, part)) = tex.view(words, unordered)
        {
            let alias_full = self.textures.alias().is_full();
            if alias_full && !unordered {
                tex.mark_srv_exposed();
            }
            if self.options.ring && Self::of_ring(slot) {
                self.texture_of[slot as usize].store(tex.id, Relaxed);
            } else {
                let turn = self.turn(slot, Some(Keep::Ours(tex.clone())));
                if alias_full && tex.flags & (super::textures::TARGET | super::textures::DEPTH) != 0 {
                    let mut tracked = self.ours_views.lock().unwrap_or_else(|e| e.into_inner());
                    let list = tracked.entry(tex.id).or_default();
                    if list.len() > 64 {
                        list.retain(|v| self.turns[v.slot as usize].load(Relaxed) == v.turn);
                    }
                    list.push(Unborn { slot, turn, shape: *shape, words: orig_words.copied(), unordered });
                }
            }
            self.texture(slot, tex.viewed(unordered, part.plane), Some(&words), unordered);
        } else {
            self.turn(slot, None);
            self.why_with(|| {
                format!(
                    "a view the texture does not have: unordered {unordered}, words {:?} of {:?}",
                    words.map(|w| &w[..6]),
                    tex.map(|t| (t.title, t.format))
                )
            });
            self.nothing(slot, unordered, words.map_or(4, |w| w[1].clamp(2, 10)));
        }
    }

    /// A view of a texture the title streams or loads, by its handle: what there is of it now, and what comes. (Whoever writes a persistent slot has
    /// [`Places::making`] of it, and whoever brings a texture waits for that.)
    fn streamed(&self, slot: u32, handle: u64, words: Option<&[u32; 10]>) {
        self.counts.files.fetch_add(1, Relaxed);
        let no_view = || self.why_of("a view the file's texture does not have", || format!("slot {slot}: {words:?} of {handle:#x}"));
        if Self::of_ring(slot) {
            match self.files.now(handle, words, BRING) {
                Some(t) => {
                    self.texture(slot, t.resource(), Some(&t.words), false);
                    self.past(Keep::File(t));
                }
                None => {
                    no_view();
                    self.null(slot, words.map_or(4, |w| w[1].clamp(2, 10)));
                }
            }
            return;
        }
        let turn = self.turns[slot as usize].fetch_add(1, Relaxed) + 1;
        // (What came is counted anew: another texture, as a rule.)
        self.waits[slot as usize].fetch_and(COMING | WORTH, Release);
        self.whose[slot as usize].store(handle, Release);
        let now = self.files.view(handle, slot, turn, words);
        if matches!(now, Seen::Here { what: None, .. }) {
            no_view();
        }
        self.see(slot, now);
    }

    /// The slot shows what there is of its texture just now, or waits for it.
    fn see(&self, slot: u32, now: Seen) {
        match now {
            Seen::Here { what, coming } => self.show(slot, what, coming),
            // (Until then it shows what it did: as a rule the same texture with fewer levels.)
            Seen::Coming => self.waits_for(slot, true),
            Seen::Nothing => self.show(slot, None, false),
        }
    }

    /// Something came to the slot: whether it waits for more.
    fn waits_for(&self, slot: u32, coming: bool) {
        let waits = &self.waits[slot as usize];
        let w = waits.load(Relaxed);
        let came = (w / CAME + 1) % COUNTED * CAME;
        let often = if came == 0 && w & WRITTEN != 0 { OFTEN } else { w & OFTEN };
        waits.store(came | often | if coming { COMING | WORTH | w & WRITTEN } else { 0 }, Release);
    }

    /// A view of a texture the title fills itself, in memory of its own.
    fn in_memory(&self, slot: u32, address: u64, shape: &[u32; 14], words: Option<&[u32; 10]>) {
        match self.files.plain(address, shape) {
            Some(handle) => self.streamed(slot, handle, words),
            None => {
                self.turn(slot, None);
                self.why_of("a texture in the title's memory that nobody can lay out", || format!("slot {slot}: {address:#x}, {shape:x?}"));
                self.null(slot, words.map_or(4, |w| w[1].clamp(2, 10)));
            }
        }
    }

    /// A slot shows this texture of the files from now on (`None`: nothing). `coming`: one it waits for is on its way.
    fn show(&self, slot: u32, what: Option<FileTexture>, coming: bool) {
        match &what {
            Some(t) => self.texture(slot, t.resource(), Some(&t.words), false),
            None => self.null(slot, 4),
        }
        let before = if what.is_none() && self.unkept(slot) {
            None
        } else {
            let mut shard = self.keeps[slot as usize % SHARDS].lock().unwrap_or_else(|e| e.into_inner());
            self.replace_keep(&mut shard, slot, what.map(Keep::File))
        };
        self.waits_for(slot, coming);
        if let Some(k) = before {
            self.past(k);
        }
    }

    /// Whether the slot waits for a texture of the files that is worth waiting for ([`Self::bring`]).
    #[inline]
    pub(crate) fn is_coming(&self, slot: u32) -> bool {
        self.waits.get(slot as usize).is_some_and(|w| w.load(Acquire) & WORTH != 0)
    }

    /// The view in `slot` is about to be read by work the engine may do only once: it copies a tile of a map out of a texture it has just loaded, and
    /// lets go of that one. (On the console the bytes are there by then; here they go to the card first.) So a texture whose bytes are on their way
    /// is waited for, up to [`BRING`] and by one alone; one that is not there at all is not. One the title keeps writing is waited for at most [`BRING_AGAIN`].
    pub(crate) fn bring(&self, slot: u32) {
        let began = Instant::now();
        let waits = &self.waits[slot as usize];
        let now = waits.load(Acquire);
        let (first, limit) = (now / CAME, if now & OFTEN != 0 { BRING_AGAIN } else { BRING });
        // (One the title writes itself may be written faster than it is brought. The next to come may have been read before the last write, the one
        // behind it was not: nobody waits for a third.)
        let there = |w: u8| w & COMING == 0 || w & WRITTEN != 0 && (w / CAME + COUNTED - first) % COUNTED >= 2;
        // (What makes it finer may be held for a later frame, and that frame may begin only after this.)
        let hurried = self.files.hurry(self.whose[slot as usize].load(Acquire));
        let came = self.files.wait(limit, &For::Slot(slot), || there(waits.load(Acquire)));
        drop(hurried);
        let took = began.elapsed().as_micros() as u64;
        let c = &self.counts;
        let n = if came { &c.brought } else { &c.without }.fetch_add(1, Relaxed);
        c.bringing.fetch_add(took, Relaxed);
        c.bringing_most.fetch_max(took, Relaxed);
        slow::spent(On::Textures, began.elapsed());
        if !came {
            let w = waits.fetch_and(!WORTH, Release);
            if n < 12 {
                tracing::info!("PC renderer: slot {slot} ({w:#x}) was waited for in vain: {}", self.files.said_of(slot));
            }
        }
    }

    /// The engine wrote sampler `slot`.
    ///
    /// # Safety
    /// `record` is a sampler record of the engine's heap, readable for 16 bytes.
    pub(crate) unsafe fn sampler_record(&self, slot: u32, record: u64) {
        self.counts.samplers.fetch_add(1, Relaxed);
        // SAFETY: the caller's.
        let record = unsafe { get::<samplers::Record>(record as usize) };
        let mut sampled = self.sampled.lock().unwrap_or_else(|e| e.into_inner());
        match self.described.read(&record) {
            Some(desc) if slot < SAMPLERS => {
                self.sampler(slot, &desc);
                sampled.1.insert(slot, record);
            }
            _ => self.why("a sampler record that is none"),
        }
    }

    /// Copies views into a row of the ring that programs see.
    #[inline]
    pub(crate) fn copy(&self, to: u32, from: u32, count: u32) {
        // SAFETY: slots of our own heaps, the source the plain one.
        unsafe { self.device.CopyDescriptorsSimple(count, self.seen.at(to), self.plain.at(from), D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) };
    }

    /// copy_spans already merged consecutive slots. Gather even a fully
    /// fragmented register range into one destination and one device call.
    pub(super) fn copy_many(&self, mut to: u32, from: &[u32]) {
        let mut spans = copy_spans(from);
        let batch = if self.options.optimize { BLOCK as usize } else { 64 };
        let mut starts = [std::mem::MaybeUninit::uninit(); BLOCK as usize];
        let mut sizes = [std::mem::MaybeUninit::uninit(); BLOCK as usize];
        while let Some((first, count)) = spans.next() {
            starts[0].write(self.plain.at(first));
            sizes[0].write(count);
            let (mut n, mut total) = (1, count);
            for (slot, size) in spans.by_ref().take(batch - 1) {
                starts[n].write(self.plain.at(slot));
                sizes[n].write(size);
                total += size;
                n += 1;
            }
            if n == 1 {
                self.copy(to, first, count);
            } else {
                let source_sizes = (!self.options.opt3 || total != n as u32).then_some(sizes.as_ptr().cast());
                // SAFETY: both prefixes of length n are initialized and cover exactly total descriptors in the plain heap.
                unsafe {
                    self.device.CopyDescriptors(
                        1,
                        &self.seen.at(to),
                        Some(&total),
                        n as u32,
                        starts.as_ptr().cast(),
                        source_sizes,
                        D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    );
                }
            }
            to += total;
        }
    }

    pub(crate) fn frame(&self) {
        let now = self.frame.fetch_add(1, Relaxed) + 1;
        self.samplers_anew();
        self.places.frame();
        self.vacate(now);
        self.look_through(now);
        self.blocks.frame();
        if let Some(c) = self.copies.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            c.frame(now);
            // SAFETY: bytes that were there when they were copied in this frame; the title keeps its frames' heaps for good.
            let changed = c.look.drain(..).filter(|&(address, size, was)| unsafe { sum(address, size) } != was).count();
            self.counts.changed.fetch_add(changed as u64, Relaxed);
        }
        let mut done = Vec::new();
        {
            let mut old = self.old.lock().unwrap_or_else(|e| e.into_inner());
            if self.options.retire {
                if old.front().is_some_and(|(since, _)| since + FRAMES <= now) {
                    let n = old.partition_point(|(since, _)| since + FRAMES <= now);
                    done.extend(old.drain(..n));
                }
            } else {
                while old.front().is_some_and(|(since, _)| since + FRAMES <= now) {
                    done.extend(old.pop_front());
                }
            }
        }
        // (Released outside the lock: the last holder of a texture frees it.)
        drop(done);
        if reap_zombie_views_on() && now.is_multiple_of(ZOMBIE_REAP_PERIOD) {
            // Wave D2.7.4: single atomic load (~1 ns, 0 shard locks) when no retired texture survived `FRAMES`
            // externally pinned; sweeps and CAS-clears only once all young retired refs have matured and reaped.
            let epoch = self.textures.retained_retired_epoch();
            if epoch != 0 {
                self.reap_retired_ours_inner(ZOMBIE_REAP_FRAMES, Some(epoch));
            }
        }
        self.files.frame();
    }

    /// Counts why something shows nothing, and says the first few whole.
    #[cold]
    fn why_of(&self, why: &'static str, what: impl FnOnce() -> String) {
        let first = if self.options.opt3 {
            self.count_null(why) <= 4
        } else {
            self.nulls.lock().unwrap_or_else(|e| e.into_inner()).get(why).is_none_or(|n| *n < 4)
        };
        if first {
            tracing::info!(what = what(), why, "PC renderer: a view that shows nothing (counted from here on)");
        }
        if !self.options.opt3 {
            self.why(why);
        }
    }

    #[cold]
    fn why_with(&self, reason: impl FnOnce() -> String) {
        self.why(&reason());
    }

    /// Counts why something shows nothing.
    #[cold]
    pub(crate) fn why(&self, why: &str) {
        self.count_null(why);
    }

    fn count_null(&self, why: &str) -> u64 {
        let mut n = self.nulls.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = n.get_mut(why) {
            *c += 1;
            *c
        } else {
            if n.len() < 200 {
                n.insert(why.to_owned(), 1);
            }
            1
        }
    }

    /// Periodic samples may race descriptor writes and exclude already-submitted tables.
    fn named(&self) -> (usize, usize, usize) {
        let live = self.space.alias_starts();
        let copy_range = self.copies.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|c| (c.memory.va, c.memory.short));
        let (mut slots, mut unmatched, mut granules) = (0, 0, vec![false; live.len()]);
        for (slot, cell) in self.short_of.iter().enumerate() {
            let word = cell.load(Relaxed);
            if word & BYTES == 0 {
                continue;
            }
            slots += 1;
            let short = u64::from(word & !BYTES) * 16;
            let Some(n) = self.space.second_at(short).filter(|&n| n < live.len()) else { continue };
            granules[n] = true;
            let va = self.va(slot as u32);
            if let Some((copy_va, copy_short)) = copy_range {
                let copy = short.wrapping_sub(copy_short);
                if copy < COPIES && va == copy_va + copy {
                    continue;
                }
            }
            let title = live[n].map(|base| base + short % super::space::GRANULE);
            if title != Some(va) && cell.load(Relaxed) == word {
                unmatched += 1;
            }
        }
        (slots, granules.iter().filter(|&&there| there).count(), unmatched)
    }

    pub(crate) fn line(&self) -> String {
        let (naming, named, unmatched) = self.named();
        let c = &self.counts;
        let mut n: Vec<(String, u64)> = self.nulls.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(k, v)| (k.clone(), *v)).collect();
        n.sort_by_key(|(_, c)| std::cmp::Reverse(*c));
        n.truncate(12);
        let (unborn, its, written) = self.unborn().values().fold((0, 0, 0), |(n, all, uav), v| (n + 1, all + v.len(), uav + usize::from(v.iter().any(|v| v.unordered))));
        let unborn_twins: usize = self.unborn_twins().values().map(Vec::len).sum();
        let (entries, same) = c.entries();
        let copies_backed = self.copies.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        format!(
            "views: {} own slots of borrowers emptied, {} slots found with a texture they did not keep; {} textures ({} MiB) ended with a place that was given back ({} zombie slots / {} textures / {} MiB reaped); {unborn} textures nothing was done with yet have {its} ({written} have some for shaders to write; {unborn_twins} deferred depth-twin UAV views); {} records written (highest number {}, {} past the title's slots; {} by the emulation, for want of room; {} kinds of placed textures), {entries} places of ready tables ({same} of them another record's, {} given views of their own when that one changed): {} of buffers, {} of constants ({} off 256 bytes; {} copied, {} KiB, {} of some looked at again had changed, copies_backed={copies_backed}), {} of our textures, {} of file textures without memory, {} of others ({} shown; {} waited for by the work that reads them, {} of them in vain, {:.1} ms in all, the longest {:.1}), {} samplers, {} for one draw ({} buffer SRVs reused), {} of memory without a buffer, {} constants without a short address; ring: at most {} of {} blocks in a frame, {} too many; showing nothing: {n:?}; {naming} slots name short addresses starting in {named} reserved low-VA granules, {unmatched} without a matching alias or view copy",
            c.vacated.load(Relaxed),
            c.stale.load(Relaxed),
            c.ended.load(Relaxed),
            c.ended_bytes.load(Relaxed) >> 20,
            c.reaped_slots.load(Relaxed),
            c.reaped_textures.load(Relaxed),
            c.reaped_bytes.load(Relaxed) >> 20,
            c.records.load(Relaxed),
            c.highest.load(Relaxed),
            c.beyond.load(Relaxed),
            c.no_room.load(Relaxed),
            self.shapes.len(),
            c.given.load(Relaxed),
            c.buffers.load(Relaxed),
            c.constants.load(Relaxed),
            c.off.load(Relaxed),
            c.copied.load(Relaxed),
            c.copied_bytes.load(Relaxed) >> 10,
            c.changed.load(Relaxed),
            c.ours.load(Relaxed),
            c.empty.load(Relaxed),
            c.files.load(Relaxed),
            c.files_shown.load(Relaxed),
            c.brought.load(Relaxed) + c.without.load(Relaxed),
            c.without.load(Relaxed),
            c.bringing.load(Relaxed) as f64 / 1000.0,
            c.bringing_most.load(Relaxed) as f64 / 1000.0,
            c.samplers.load(Relaxed),
            c.transient.load(Relaxed),
            c.reused.load(Relaxed),
            c.loose.load(Relaxed),
            c.long.load(Relaxed),
            self.blocks.most.load(Relaxed),
            self.blocks.count,
            self.blocks.over.load(Relaxed),
        )
    }
}

impl Shows for Views {
    fn there(&self, slot: u32, turn: u32) -> bool {
        self.turns[slot as usize].load(Relaxed) == turn
    }

    fn arrived(&self, slot: u32, turn: u32, now: &dyn Fn() -> Seen) {
        {
            let _making = self.places.making(slot);
            if !self.there(slot, turn) {
                return;
            }
            let now = now();
            if matches!(now, Seen::Here { what: None, .. }) {
                self.why("a view the file's texture does not have, now that it is there");
            }
            self.see(slot, now);
        }
        self.counts.files_shown.fetch_add(1, Relaxed);
        self.tell_borrowers(slot);
    }

    fn left(&self, slot: u32, turn: u32) {
        {
            let _making = self.places.making(slot);
            if !self.there(slot, turn) {
                return;
            }
            self.turn(slot, None);
            self.null(slot, 4);
        }
        self.tell_borrowers(slot);
    }

    fn awaited(&self, slot: u32, turn: u32, now: &dyn Fn() -> bool) {
        let _making = self.places.making(slot);
        if self.there(slot, turn) && now() {
            self.waits[slot as usize].fetch_or(COMING | WORTH | WRITTEN, Release);
        }
    }
}

/// What the engine does with its textures is told to the books of ours.
impl Hears for Views {
    fn made(&self, object: usize, address: u64, drawn: bool) {
        if drawn {
            self.textures.make_room();
            self.textures.made_at(address, object);
        }
        if !files::is_handle(address) {
            self.files.memory_written(address);
        }
    }

    fn written(&self, object: usize, address: u64) {
        if self.textures.id_of(object).is_some() {
            self.why_of("a texture of ours that the title writes itself", || format!("{object:#x}: {:?}", resources::what(object)));
        }
        self.files.memory_written(address);
    }

    fn asked(&self, object: usize) {
        self.textures.asked(object);
    }

    fn gone(&self, object: usize, address: u64, _: bool) {
        self.unborn().remove(&object);
        self.unborn_twins().remove(&object);
        self.textures.let_go(object, address);
        if files::is_handle(address) {
            self.files.object_gone(address);
        } else {
            self.files.memory_left(address);
        }
    }
}

/// Writes the engine's records of views and samplers for its device ([`super::device`]).
pub(crate) struct Writer {
    views: Arc<Views>,
    /// Where the engine keeps the address of its first persistent record.
    first: usize,
}

impl Writer {
    pub(crate) fn new(views: Arc<Views>, first: usize) -> Writer {
        Writer { views, first }
    }

    /// `record`: the 32 bytes the engine has for the view (0: none).
    fn write(&self, record: u64, words: impl FnOnce(u32) -> Option<Words>) {
        if record == 0 {
            return;
        }
        // SAFETY: a variable of the engine's.
        let first = unsafe { get::<u64>(self.first) };
        let place = record.wrapping_sub(first) / 32;
        let origin = if first != 0 && place < u64::from(TITLE) { place as u32 } else { records::NOWHERE };
        // (There is no room for what it says: then it says nothing, and not what stood there before.)
        let words = words(origin).unwrap_or_else(|| {
            self.views.counts.no_room.fetch_add(1, Relaxed);
            [0; 8]
        });
        // SAFETY: as said above.
        unsafe { (record as *mut Words).write_unaligned(words) };
    }

    pub(super) fn constants(&self, record: u64, address: u64, size: u32) {
        self.write(record, |origin| Some(records::constants(address, size, origin)));
    }

    /// A view of the object at `resource` (0: of nothing).
    pub(super) fn of_object(&self, record: u64, unordered: bool, resource: usize, desc: Option<&[u32; 10]>) {
        self.write(record, |origin| records::of_object(unordered, Name::of(resource), desc, origin));
    }

    /// A view of memory without an object: `resource` describes what lies there, its address stands behind the ten words of `desc`.
    pub(super) fn placed(&self, record: u64, unordered: bool, resource: &[u32; 14], desc: &[u32; 16]) {
        self.write(record, |origin| records::placed(&self.views.shapes, unordered, resource, desc, origin));
    }

    /// A sampler, for which the engine has 16 bytes.
    pub(super) fn sampler(&self, record: u64, desc: &[u32; 27]) {
        if record == 0 {
            return;
        }
        let words = self.views.described.record(desc).unwrap_or_else(|| {
            self.views.why("a sampler for which there is no room");
            [0; 4]
        });
        // SAFETY: the engine's place for it.
        unsafe { (record as *mut samplers::Record).write_unaligned(words) };
    }

    pub(super) fn copied(&self, to: u64, from: u64, count: u32) {
        // SAFETY: records of the engine's, as many as it says; what lies in its persistent heap is told as if it had been written there.
        unsafe {
            std::ptr::copy(from as *const Words, to as *mut Words, count as usize);
            let first = get::<u64>(self.first);
            if first == 0 {
                return;
            }
            let (mut own, mut borrowed) = (0, 0);
            for record in (0..u64::from(count)).map(|i| to + 32 * i) {
                let place = record.wrapping_sub(first) / 32;
                if place >= u64::from(TITLE) {
                    continue;
                }
                if !self.views.optimize() {
                    self.views.entry(place as u32, record);
                } else if self.views.write_entry(place as u32, record) {
                    borrowed += 1;
                } else {
                    own += 1;
                }
            }
            if own != 0 || borrowed != 0 {
                let counts = self.views.counts.ready_writes(true);
                if own != 0 {
                    counts.own.fetch_add(own, Relaxed);
                }
                if borrowed != 0 {
                    counts.borrowed.fetch_add(borrowed, Relaxed);
                }
            }
        }
    }
}

/// See [`Views::texels`].
fn texels(device: &ID3D12Device) -> [u128; 2] {
    let read = D3D12_FORMAT_SUPPORT1_BUFFER;
    let mut can = [0; 2];
    for format in 1..128 {
        let mut s = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: DXGI_FORMAT(format), ..Default::default() };
        let size = size_of_val(&s) as u32;
        // SAFETY: a plain question, with room for the answer. (It is refused for numbers that are no formats.)
        if unsafe { device.CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT, (&raw mut s).cast(), size) }.is_ok() {
            for (can, needs) in can.iter_mut().zip([read, read | D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW]) {
                *can |= u128::from(s.Support1.0 & needs.0 == needs.0) << format;
            }
        }
    }
    can
}

/// Both compact and padded placed records start with ten view words and a 64-bit address.
#[inline]
fn placed_view<const N: usize>(desc: &[u32; N]) -> (&[u32; 10], u64) {
    const { assert!(N >= 12) }
    (&desc.as_chunks::<10>().0[0], u64::from(desc[10]) | u64::from(desc[11]) << 32)
}

// Header bits of the engine's 32-byte records (records::head and records::describe).
const PLACED_SHADER: u32 = 4;
const DESCRIBED: u32 = 1 << 3;

#[inline]
fn placed_srv(w: &Words) -> bool {
    // Only ordinary 47-bit addresses. Folded file handles need records::unfold.
    w[0] == records::TAG && w[1] & 255 == (PLACED_SHADER | DESCRIBED | decode::BUFFER << 4) && w[3] < 0x8000
}

#[inline]
fn raw_range(v: BufferView) -> Option<(u64, u64)> {
    (v.form == Form::Raw).then(|| (v.address + u64::from(v.shift), v.bytes() - u64::from(v.shift)))
}

/// A whole buffer as raw bytes, in a view's words.
fn whole_buffer(bytes: u64, unordered: bool) -> [u32; 10] {
    let mut w = [0u32; 10];
    (w[0], w[1], w[8]) = (39, decode::BUFFER, 1);
    w[if unordered { 4 } else { 6 }] = (bytes / 4).min(u64::from(u32::MAX)) as u32;
    w
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::testgpu::Gpu;

    const NOTHING: Says = Says::Constant { address: 0, size: 0 };

    #[test]
    fn blocks_go_round_and_say_when_they_are_too_few() {
        let b = Blocks::new(4);
        assert_eq!((b.take(), b.take(), b.take(), b.take()), (0, 1, 2, 3));
        assert_eq!(b.over.load(Relaxed), 0);
        assert_eq!((b.take(), b.over.load(Relaxed)), (0, 1));
        // A frame's blocks are free again when the frames after it have passed.
        (0..RING_FRAMES).for_each(|_| b.frame());
        assert_eq!((b.take(), b.over.load(Relaxed), b.most.load(Relaxed)), (1, 2, 5));
        b.frame();
        assert_eq!((b.take(), b.over.load(Relaxed)), (2, 2));
    }

    /// The heaps, the views every signature has, and buffer views of every kind, with the debug layer's agreement.
    #[test]
    fn the_heap_holds_views_the_card_accepts() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let began = Instant::now();
        let v = Views::new(&gpu.device, space.clone(), textures, tables.clone(), Files::new(&gpu.device).expect("the books")).expect("views");
        println!("the heaps stand after {:?}", began.elapsed());
        let address = (9u64 << 30) + 0x1_2340;
        space.hold(address, 65536).expect("held");
        for (slot, words, unordered) in [
            (3, [0, 1, 0x1688, 0, 3, 0, 10, 20, 0, 0], false),
            (4, [39, 1, 1, 0, 100, 0, 0, 0, 1, 0], true),
            (5, [10, 1, 0x1688, 0, 2, 0, 100, 0, 0, 0], false),
            (6, [42, 1, 2, 0, 100, 0, 0, 0, 0, 0], true),
            (7, whole_buffer(65536, false), false),
        ] {
            v.described_buffer(slot, &words, unordered, address, &NOTHING, false);
        }
        v.constants(8, address & !255, 300, &NOTHING, false);
        v.constants(9, address + 4, 300, &NOTHING, false);
        v.described_buffer(10, &[71, 1, 0, 0, 0, 0, 5, 0, 0, 0], false, address, &NOTHING, false);
        assert_eq!((v.word(3, true), v.word(3, false), v.word(5, true)), (3 | 3 << 28, 3, 5));
        assert_eq!((v.va(3), v.va(9), v.va(10)), (space.va(address) + 3 * 20, 0, 0));
        // Constants up high are named by an address the short form has room for, and can still be named by their slot.
        let short = space.short(address & !255, 300).expect("a short address");
        assert!(v.is_short(8) && !v.is_short(9) && !v.is_short(3));
        assert_eq!(v.named(), (1, 1, 0));
        assert_eq!((v.word(8, false), v.word(8, true), v.slot_word(8, true), v.va(8)), (short_word(short), short_word(short), 8, space.va(address & !255)));
        // The words of a ready table that begins at record 3, as programs read them.
        for packed in [false, true] {
            let read = gpu.read_buffer(&tables.resource, Views::table(3, packed), 6 * 4);
            let words: Vec<u32> = read.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)).collect();
            assert_eq!(words, (3..9).map(|n| v.word(n, packed)).collect::<Vec<_>>());
        }
        v.copy(Views::ring_slot(2, 7), 3, 5);
        v.sampler(127, &as_desc::<D3D12_SAMPLER_DESC, 13>(&[0x55, 1, 2, 3, 0, 16, 1, 0, 0, 0, 0, 0, 0x4480_0000]));
        gpu.run(|l| {
            // SAFETY: heaps of ours on a list of ours.
            unsafe { l.SetDescriptorHeaps(&v.heaps()) };
        });
        let said = gpu.complaints();
        assert!(said.is_empty(), "{}", said.join(" | "));
        // The allocator retired the alias, but this persistent slot has not been overwritten.
        space.let_go(address, 65536);
        (0..6).for_each(|_| space.frame());
        assert_eq!(v.named(), (1, 1, 1));
        println!("{}", v.line());
    }

    /// The engine keeps copies of a view's record for longer than what it is a view of, and the object's place has another one by then: a buffer in
    /// place of a depth texture's stencil took the card down, a buffer in place of a buffer would be shown as it.
    #[test]
    fn a_record_shows_nothing_of_what_came_after_its_object() {
        use crate::render::resources::tests::{another_at, buffer, plain};
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let v = Views::new(&gpu.device, space.clone(), textures.clone(), tables, Files::new(&gpu.device).expect("the books")).expect("views");
        let memory = 9u64 << 30;
        space.hold(memory, 65536).expect("held");
        let depth = [3, 0, 0, 0, 64, 0, 64, 1 | 1 << 16, 20, 1, 0, 0, 2, 0];
        let (stencil, texels) = ([22, 4, 0x1688, 0, 0, 1, 0, 0, 0, 0], [41, 1, 0x1688, 0, 0, 0, 16, 0, 0, 0]);
        for (object, words) in [(plain(depth, 0x5000_0000), stencil), (buffer(memory, 4096), texels)] {
            let record = records::of_object(false, Name::of(object), Some(&words), 60).expect("room");
            let at = record.as_ptr() as u64;
            textures.of(object, &depth).expect("a texture").depth();
            // SAFETY: a record of the test's.
            unsafe { v.record(60, at) };
            let shown = (v.shown(60).is_some(), v.va(60));
            assert_eq!(shown, if words == stencil { (true, 0) } else { (false, space.va(memory)) });
            textures.let_go(object, 0x5000_0000);
            assert_eq!(crate::render::objects::tests::call!(object, 0x10), 0);
            // Gone, and then with a buffer in its place.
            for next in [false, true] {
                if next {
                    another_at(object, memory, 4096);
                    assert!(resources::what(object).is_some());
                }
                // SAFETY: as above.
                unsafe {
                    v.record(60, at);
                    assert_eq!((v.shown(60), v.va(60), v.raw_bytes(at), v.bytes_shown(at)), (None, 0, None, None));
                }
            }
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
        // SAFETY: a plain question.
        unsafe { gpu.device.GetDeviceRemovedReason() }.expect("the card is there");
    }

    /// The engine gives up all its pictures and makes others in one frame: the old ones go first, though places still show them and frames would
    /// have to pass, if the card is through with the lists that may use them.
    #[test]
    fn what_was_given_up_makes_room_for_what_is_made() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let v = Views::new(&gpu.device, space, textures.clone(), tables, Files::new(&gpu.device).expect("the books")).expect("views");
        // Whether the lists are through, and how many were to go each time that was asked.
        let asked = Arc::new(Mutex::new((false, Vec::new())));
        let (of, who) = (Arc::downgrade(&v), asked.clone());
        textures.on_want_of_room(Box::new(move |these| {
            let mut asked = who.lock().unwrap();
            asked.1.push(these.len());
            if !asked.0 {
                return Err([0, 1]);
            }
            of.upgrade().expect("the views").let_go_of(these);
            Ok(())
        }));
        let times = || asked.lock().unwrap().1.clone();
        // The engine makes an object for another one.
        let another = || v.made(0xf000, 0x5000_0000, true);
        let shape = [3, 0, 0, 0, 64, 0, 64, 1 | 1 << 16, 28, 1, 0, 0, 1, 0];
        let make = |object: usize| Arc::downgrade(&textures.of(object, &shape).expect("a texture"));
        let there = |all: &[&std::sync::Weak<Tex>]| all.iter().map(|t| t.strong_count() > 0).collect::<Vec<_>>();
        let (first, second, had, stays) = (make(0x7000), make(0x8000), make(0xa000), make(0x9000));
        // One is shown in two places, one in a place that showed the other before, and one goes on being used.
        for (slot, object) in [(101, 0x7000), (102, 0x7000), (103, 0x7000), (103, 0x8000), (104, 0x9000)] {
            v.own(slot, object, &shape, None, false);
        }
        textures.let_go(0x7000, 0);
        textures.let_go(0x8000, 0);
        // It is not much, so frames may pass.
        another();
        assert_eq!((times(), there(&[&first, &second])), (vec![], vec![true; 2]));
        // It is, but the card is not through: they stay, and in this frame nobody waits again.
        textures.enough.store(1, Relaxed);
        another();
        another();
        assert_eq!((times(), there(&[&first, &second])), (vec![2], vec![true; 2]));
        assert!(v.shown(101).is_some());
        // In the next one it is, and one more was given up, which somebody else has: the others are gone before anything is made, what showed them
        // shows nothing, and copies of views from before are none any more.
        textures.frame();
        let has = had.upgrade();
        textures.let_go(0xa000, 0);
        asked.lock().unwrap().0 = true;
        let went = v.went();
        another();
        assert_eq!((times(), there(&[&first, &second, &had, &stays])), (vec![2, 3], vec![false, false, true, true]));
        assert_eq!([101, 102, 103, 104].map(|slot| v.shown(slot).is_some()), [false, false, false, true]);
        assert_ne!(v.went(), went);
        // That one waits for its frames, whether it is had until then or not.
        assert_eq!(textures.waiting.load(Relaxed), 0);
        drop(has);
        another();
        assert_eq!((times().len(), there(&[&had]), textures.given_up() > 0), (2, vec![true], true));
        (0..=FRAMES).for_each(|_| textures.frame());
        assert_eq!((times().len(), textures.waiting.load(Relaxed), there(&[&had]), textures.given_up()), (2, 0, vec![false], 0));
        // By frames alone it goes as before.
        textures.enough.store(u64::MAX, Relaxed);
        textures.let_go(0x9000, 0);
        (0..=FRAMES).for_each(|_| textures.frame());
        assert_eq!((there(&[&stays]), textures.waiting.load(Relaxed)), (vec![true], 0));
        v.turn(104, None);
        (0..=FRAMES).for_each(|_| v.frame());
        assert_eq!(there(&[&stays]), [false]);
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// What is said to be a format for buffers is one, and what is none is refused before the card hears of it.
    #[test]
    fn a_buffer_is_shown_in_the_formats_there_are_for_it() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let v = Views::new(&gpu.device, space.clone(), textures, tables, Files::new(&gpu.device).expect("the books")).expect("views");
        let address = (9u64 << 30) + 0x1_0000;
        space.hold(address, 65536).expect("held");
        let shown = |format: u32, unordered: bool| {
            let mut words = [0; 10];
            (words[0], words[1], words[if unordered { 4 } else { 6 }]) = (format, 1, 16);
            v.described_buffer(70, &words, unordered, address, &NOTHING, false);
            v.va(70) != 0
        };
        // Plain numbers and decimals, as the game's programs read and write them; a depth, a stencil, a compressed one.
        for format in [2, 6, 10, 16, 24, 26, 28, 34, 36, 41, 42, 54, 56, 57, 61, 62] {
            assert!(shown(format, false) && (format == 6 || shown(format, true)), "{format}");
        }
        for format in [19, 20, 21, 22, 40, 44, 45, 46, 47, 55, 71] {
            assert!(!shown(format, false) && !shown(format, true), "{format}");
        }
        (0..128).for_each(|format| _ = (shown(format, false), shown(format, true)));
        assert_eq!(gpu.complaints(), Vec::<String>::new());
        // SAFETY: a plain question.
        unsafe { gpu.device.GetDeviceRemovedReason() }.expect("the card is there");
    }

    #[test]
    fn a_clear_of_a_written_typed_view_leaves_what_lies_behind_it() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let v = Views::new(&gpu.device, space.clone(), textures, tables, Files::new(&gpu.device).expect("the books")).expect("views");
        let address = (9u64 << 30) + 0x1_0000;
        space.hold(address, 65536).expect("held");
        let (window, at) = space.place_of_any(address).expect("a window");
        gpu.write_buffer(window, at, &[0xaa; 8192]);
        // 256 numbers of format 42, to be written.
        v.described_buffer(70, &[42, 1, 0, 0, 256, 0, 0, 0, 0, 0], true, address, &NOTHING, false);
        gpu.run(|l| {
            // SAFETY: our own heaps and the view just written, over a buffer that is there.
            unsafe {
                l.SetDescriptorHeaps(&v.heaps());
                l.ClearUnorderedAccessViewUint(v.card(70), v.plain.at(70), window, &[0; 4], &[]);
            }
        });
        let read = gpu.read_buffer(window, at, 8192);
        assert_eq!(read.iter().position(|&byte| byte != 0), Some(1024));
        assert!(read[1024..].iter().all(|&byte| byte == 0xaa));
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// A slot whose texture the engine streams shows what there is of it, then what comes, and nothing when the engine has given it up. The card
    /// reads the texels through the slot.
    #[test]
    fn a_slot_shows_what_its_handle_has() {
        use crate::render::files_tiles::{self as tiles, tests as painted};
        use crate::render::files::Landing;
        use crate::render::handles::{Kind, Range};
        const READS: &str = "Texture2D<float4> of : register(t0); RWByteAddressBuffer o : register(u0);
            [RootSignature(\"DescriptorTable(SRV(t0)), UAV(u0)\")] [numthreads(4, 1, 1)] void main(uint i : SV_DispatchThreadID) {
                uint4 c = uint4(of.Load(int3(i, 3, 0)) * 255.0 + 0.5); o.Store(4 * i, c.x | c.y << 8 | c.z << 16 | c.w << 24); }";
        let (Some(gpu), Some(code)) = (Gpu::get(), crate::render::pipelines::tests::compiled("cs_6_6", READS)) else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let files = Files::new(&gpu.device).expect("the books");
        let v = Views::new(&gpu.device, space.clone(), textures, tables, files.clone()).expect("views");
        let port = files.clone();
        let key = painted::described(3, 256, 256, 1, 9, 28);
        let layout = tiles::layout(&key).expect("a layout");
        let (tiled, pieces) = painted::painted(&layout, 3);
        let brought = |first: u32| {
            let size = layout.bytes_from(first);
            let of = Range { kind: Kind::Whole, desc: key, first, cpu_read: false, shifted: false, content: None };
            let handle = port.hand_out(&of);
            let at = port.read_into(handle, 0, size) as usize;
            // SAFETY: memory of the read.
            unsafe { std::ptr::copy_nonoverlapping(tiled.as_ptr(), at as *mut u8, size as usize) };
            let Landing::Texture(memory, 0) = port.landing(at, size as usize) else { panic!("no place") };
            port.bytes_landed(&memory, 0, size as usize, true);
            port.issued(handle);
            handle
        };
        let record = |handle: u64, first: u32| {
            let mut desc = [0; 16];
            (desc[0], desc[1], desc[2], desc[4], desc[5]) = (28, 4, 0x1688, first, u32::MAX);
            (desc[10], desc[11]) = (handle as u32, (handle >> 32) as u32);
            Says::Placed { unordered: false, resource: key, desc }
        };
        let out = 20u64 << 30;
        space.hold(out, 4096).expect("held");
        let signature: ID3D12RootSignature = unsafe { gpu.device.CreateRootSignature(0, &code) }.expect("a signature");
        let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::ManuallyDrop::new(Some(signature.clone())),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        };
        // SAFETY: a program of ours with its own signature.
        let state: ID3D12PipelineState = unsafe { gpu.device.CreateComputePipelineState(&desc) }.expect("a pipeline");
        // The fourth row of the first level a slot shows.
        let reads = |slot: u32| -> Vec<u8> {
            // SAFETY: heaps, views and memory that live until the list has run.
            gpu.run(|l| unsafe {
                l.SetDescriptorHeaps(&v.heaps());
                l.SetComputeRootSignature(&signature);
                l.SetPipelineState(&state);
                l.SetComputeRootDescriptorTable(0, v.card(slot));
                l.SetComputeRootUnorderedAccessView(1, space.va(out));
                l.Dispatch(1, 1, 1);
            });
            let (buffer, at) = space.place(out).expect("memory");
            gpu.read_buffer(buffer, at, 16)
        };
        let row = |level: u32| pieces[&(level, 0)][3 * 4 * (256 >> level) as usize..][..16].to_vec();
        let counts = || [&v.counts.brought, &v.counts.without].map(|c| c.load(Relaxed));

        // On its way: whoever needs it waits.
        let coarse = brought(3);
        v.describe(50, &record(coarse, 3));
        assert!(v.is_coming(50));
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(5));
                files.settle();
            });
            v.bring(50);
        });
        assert_eq!((v.is_coming(50), counts(), reads(50)), (false, [1, 0], row(3)));
        // A finer one is on its way: until it is there the slot shows what it did.
        let fine = brought(0);
        v.describe(50, &record(fine, 0));
        assert_eq!((v.is_coming(50), reads(50)), (true, row(3)));
        files.settle();
        assert_eq!((v.is_coming(50), reads(50)), (false, row(0)));
        // It is there: seen at once, by a draw's own view as well, from the level each asks for.
        v.describe(51, &record(fine, 2));
        v.describe(Views::ring_slot(0, 0), &record(fine, 1));
        assert_eq!((v.is_coming(51), reads(51), reads(Views::ring_slot(0, 0))), (false, row(2), row(1)));
        // One that is not there, nor on its way, and one without memory.
        port.release(coarse);
        v.describe(52, &record(coarse, 3));
        v.describe(53, &record(0, 0));
        assert_eq!((v.is_coming(52), v.is_coming(53), reads(52), reads(53)), (false, false, vec![0; 16], vec![0; 16]));
        // Given up: the frames that may still read it have it.
        port.release(fine);
        (0..FRAMES - 1).for_each(|_| v.frame());
        assert_eq!(reads(50), row(0));
        v.frame();
        assert_eq!((v.shown(50), reads(50), counts()), (None, vec![0; 16], [1, 0]));
        // One the title writes itself, and faster than it is brought: whoever needs it waits for what was written before he came, and no longer.
        let at = tiled.as_ptr() as u64;
        v.describe(54, &record(at, 0));
        assert!(v.is_coming(54));
        files.settle();
        assert_eq!((v.is_coming(54), reads(54)), (false, row(0)));
        files.memory_written(at);
        assert!(v.is_coming(54));
        std::thread::scope(|s| {
            let waits = s.spawn(|| v.bring(54));
            std::thread::sleep(Duration::from_millis(2));
            for _ in 0..2 {
                // A write announced before the read starts is included in that read.
                files.memory_written(at);
                files.once();
                assert!(!v.is_coming(54));
                // Only a later write leaves another upload pending.
                files.memory_written(at);
            }
            waits.join().expect("he goes on");
        });
        assert_eq!((v.is_coming(54), counts()), (true, [2, 0]));
        files.settle();
        assert_eq!((v.is_coming(54), reads(54)), (false, row(0)));
        // One written again and again is waited for a short time only, and the slot shows the one before.
        let often = || v.waits[54].load(Acquire) & OFTEN != 0;
        assert!(!often());
        for _ in 0..COUNTED {
            files.memory_written(at);
            files.settle();
        }
        assert!(often());
        files.memory_written(at);
        let began = Instant::now();
        v.bring(54);
        assert!((BRING_AGAIN..BRING).contains(&began.elapsed()), "{:?}", began.elapsed());
        assert_eq!((v.is_coming(54), counts(), reads(54)), (false, [2, 1], row(0)));
        files.settle();
        // Another texture in its place: from the beginning.
        v.describe(54, &record(at, 1));
        files.settle();
        assert_eq!((often(), reads(54)), (false, row(1)));
        // It becomes ours while the engine writes another view into a slot that shows it: the engine's stays.
        let other = brought(2);
        files.settle();
        v.describe(55, &record(at, 0));
        let ours = std::thread::scope(|s| {
            let making = v.places.making(55);
            let ours = s.spawn(|| v.became_ours(0, at));
            std::thread::sleep(Duration::from_millis(50));
            v.describe(55, &record(other, 2));
            drop(making);
            ours.join().expect("he goes on")
        });
        assert_eq!((ours, reads(55)), (1, row(2)), "the other slot that showed it, and not this one");
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// Corners' positions begin on any four bytes of the game's buffers. A program reads two of them through each view.
    #[test]
    fn three_floats_are_read_wherever_they_begin() {
        const READS: &str = "Buffer<float3> of : register(t0); RWByteAddressBuffer o : register(u0);
            [RootSignature(\"DescriptorTable(SRV(t0)), UAV(u0)\")] [numthreads(1, 1, 1)] void main() { o.Store3(0, asuint(of[0])); o.Store3(12, asuint(of[1])); }";
        let (Some(gpu), Some(code)) = (Gpu::get(), crate::render::pipelines::tests::compiled("cs_6_6", READS)) else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let v = Views::new(&gpu.device, space.clone(), textures, tables, Files::new(&gpu.device).expect("the books")).expect("views");
        let out = (20u64 << 30) + 0x4000;
        space.hold(out, 4096).expect("held");
        let base = (160u64 << 30) + 0x55_0010;
        space.hold(base, 4096).expect("held");
        let all: Vec<f32> = (0..64).map(|n| n as f32 + 0.5).collect();
        // SAFETY: our own numbers.
        unsafe { space.write(base, all.as_ptr().cast(), 256) }.expect("written");
        let begins = [0u32, 1, 2, 3, 7, 20];
        for (slot, first) in (30..).zip(begins) {
            let view = BufferView { unordered: false, form: Form::Typed { format: 6, texel: 12 }, address: base + 4 * u64::from(first), count: 2, shift: 0, stride: 12 };
            assert!(v.buffer(slot, &view), "a view of floats from number {first} on");
        }
        // SAFETY: a program of ours with its own signature; heaps, views and memory that live until the list has run.
        unsafe {
            let signature: ID3D12RootSignature = gpu.device.CreateRootSignature(0, &code).expect("a signature");
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::ManuallyDrop::new(Some(signature.clone())),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            };
            let state: ID3D12PipelineState = gpu.device.CreateComputePipelineState(&desc).expect("a pipeline");
            gpu.run(|l| {
                l.SetDescriptorHeaps(&v.heaps());
                l.SetComputeRootSignature(&signature);
                l.SetPipelineState(&state);
                for (n, slot) in (0..begins.len() as u32).map(|n| (n, 30 + n)) {
                    l.SetComputeRootDescriptorTable(0, v.card(slot));
                    l.SetComputeRootUnorderedAccessView(1, space.va(out) + 32 * u64::from(n));
                    l.Dispatch(1, 1, 1);
                }
            });
        }
        let (buffer, at) = space.place(out).expect("memory");
        for (n, first) in begins.into_iter().enumerate() {
            let read: Vec<f32> = gpu.read_buffer(buffer, at + 32 * n as u64, 24).as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
            assert_eq!(read, all[first as usize..][..6], "from number {first} on");
        }
        assert_eq!((v.counts.between.load(Relaxed), gpu.complaints()), (0, Vec::new()));
    }

    /// The engine writes a buffer's views before it says that it made it. When it takes its time they show the title's memory until then.
    #[test]
    fn a_view_follows_its_buffer_to_the_cards_memory() {
        use windows::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        let Some(gpu) = Gpu::get() else { return };
        pieces::open_with(&gpu.device).expect("a device that opens memory");
        let piece = pieces::new(16 << 20, 0).expect("a piece") as u64;
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let v = Views::new(&gpu.device, space.clone(), textures, tables.clone(), Files::new(&gpu.device).expect("the books")).expect("views");
        let memory = vec![0u64; 4 * TITLE as usize];
        let heap = memory.as_ptr() as u64;
        let device = Writer::new(v.clone(), (&raw const heap) as usize);
        let at = |slot: u32| heap + 32 * u64::from(slot);
        let write = |slot: u32, address: u64| {
            let mut desc = [0u32; 16];
            (desc[0], desc[1], desc[2], desc[4], desc[6], desc[8]) = (39, 1, 0x1688, 0, 16, 1);
            (desc[10], desc[11]) = (address as u32, (address >> 32) as u32);
            device.placed(at(slot), false, &[1; 14], &desc);
            // SAFETY: a record in memory of this test's.
            unsafe { v.record(slot, at(slot)) };
        };
        let words = |slot: u32| gpu.read_buffer(&tables.resource, Views::table(slot, true), 4);
        // Two buffers in different 64 KiB, and somebody has a copy of the first one's record.
        let (a, b) = (piece + 5 * 65536 + 256, piece + 9 * 65536 + 4);
        write(100, a);
        write(101, b);
        // SAFETY: as above.
        unsafe {
            std::ptr::copy_nonoverlapping(at(100) as *const Words, at(5000) as *mut Words, 1);
            v.entry(5000, at(5000));
        }
        assert_eq!(v.of(5000), 100);
        std::thread::sleep(2 * ANNOUNCED);
        v.settle();
        let shown = [a, b].map(|a| space.va(a));
        assert_eq!((space.may_go(a), space.may_go(b), [100, 101].map(|s| v.va(s))), (true, true, shown));
        // The first is announced: its view shows the card's memory now. Nothing happens to the other's, which has another view by then.
        assert_eq!(space.hold(a, 1024), Ok(true));
        v.moved(a, 1024);
        assert_eq!((v.va(100), v.va(100) != shown[0], v.of(5000)), (space.va(a), true, 100));
        assert!(words(5000) == words(100));
        // (Not either where the title's memory was shown before, to somebody who had an address alone. The view is written, and then comes the buffer.)
        let c = piece + 20 * 65536;
        assert_eq!(space.show(c + 512, 8, Wants::Always("a test")), Ok(true));
        write(102, c);
        let before = space.va(c);
        assert_eq!((v.va(102), space.hold(c, 4096)), (before, Ok(true)));
        v.moved(c, 4096);
        assert!(v.va(102) != before && v.va(102) == space.va(c));
        write(101, a + 16);
        assert_eq!(space.hold(b, 1024), Ok(true));
        v.moved(b, 1024);
        v.moved(a, 1024);
        assert_eq!((v.va(101), v.counts.moved.load(Relaxed), v.loose.lock().unwrap().len()), (space.va(a + 16), 2, 0));
        // Streamed memory is never shown for such a view. It names the buffer's place on the card from the beginning, however late that is announced.
        // SAFETY: a plain reservation of this test's.
        let streamed = unsafe { VirtualAlloc(None, 1 << 20, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as u64 + 3 * 65536;
        write(103, streamed);
        std::thread::sleep(2 * ANNOUNCED);
        v.settle();
        assert_eq!((space.is_shown(streamed), space.opened_by_address(), space.hold(streamed, 1024)), (false, 0, Ok(false)));
        assert_eq!(v.va(103), space.va(streamed));
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// The engine's persistent heap as its device and its tables' writers leave it: a copy of a record needs no view, unless its original
    /// is another by now.
    #[test]
    fn a_ready_tables_place_names_the_view_it_has_a_copy_of() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let v = Views::new(&gpu.device, space.clone(), textures, tables.clone(), Files::new(&gpu.device).expect("the books")).expect("views");
        let memory = vec![0u64; 4 * TITLE as usize];
        let heap = memory.as_ptr() as u64;
        let device = Writer::new(v.clone(), (&raw const heap) as usize);
        let at = |slot: u32| heap + 32 * u64::from(slot);
        let address = 9u64 << 30;
        space.hold(address, 65536).expect("held");
        let buffer = |slot: u32, first: u32| {
            let mut desc = [0u32; 16];
            (desc[0], desc[1], desc[2], desc[4], desc[6], desc[8]) = (39, 1, 0x1688, first, 16, 1);
            (desc[10], desc[11]) = (address as u32, (address >> 32) as u32);
            device.placed(at(slot), false, &[1; 14], &desc);
        };
        let words = |slot: u32| {
            let read = |packed| gpu.read_buffer(&tables.resource, Views::table(slot, packed), 4);
            [false, true].map(|packed| u32::from_le_bytes(read(packed).try_into().unwrap()))
        };
        // SAFETY: records in memory of this test's.
        unsafe {
            buffer(100, 5);
            v.record(100, at(100));
            let copy = |from: u32, to: u32| std::ptr::copy_nonoverlapping(at(from) as *const Words, at(to) as *mut Words, 1);
            copy(100, 5000);
            for n in 1..3 {
                v.entry(5000, at(5000));
                assert_eq!((v.of(5000), v.of(100), v.counts.entries()), (100, 100, (n, n)));
                assert_eq!((words(5000), words(100)), ([100, 100 | 1 << 28], [100, 100 | 1 << 28]));
            }
            assert_eq!(v.counts.buffers.load(Relaxed), 1, "one view for all of them");
            // The original is another view now: the copy goes on showing what it showed, in its own slot, and nobody has to say so.
            buffer(100, 6);
            v.record(100, at(100));
            assert_eq!((v.of(5000), v.va(5000), v.va(100)), (5000, space.va(address + 20), space.va(address + 24)));
            assert_eq!((words(5000), words(100)), ([5000, 5000 | 1 << 28], [100, 100 | 2 << 28]));
            assert_eq!(v.counts.given.load(Relaxed), 1);
            // Copied again, by the device this time, it is the new one: of its own for a while, then the original's.
            device.copied(at(5000), at(100), 1);
            assert_eq!((v.of(5000), v.va(5000)), (5000, space.va(address + 24)));
            (0..200).for_each(|_| v.frame());
            v.entry(5000, at(5000));
            assert_eq!((v.of(5000), words(5000)), (100, [100, 100 | 2 << 28]));
            // A place the engine writes one view after the other into, to copy each away, and tells nobody of.
            for (n, to) in (7..).zip(5010..5014) {
                buffer(101, n);
                copy(101, to);
                v.entry(to, at(to));
            }
            assert_eq!((5010..5014).map(|to| (v.of(to), v.va(to))).collect::<Vec<_>>(), (0..4).map(|n| (5010 + n, space.va(address + 28 + 4 * u64::from(n)))).collect::<Vec<_>>());
            assert_eq!(v.va(101), 0, "it was never spoken of");
            // What the engine makes right in the table.
            device.constants(at(5001), address + 256, 256);
            v.entry(5001, at(5001));
            let short = short_word(space.short(address + 256, 256).expect("a short address"));
            assert_eq!((v.of(5001), v.va(5001), words(5001)), (5001, space.va(address + 256), [short; 2]));
            // A place that held a copy, written as a view of its own.
            buffer(5000, 8);
            v.record(5000, at(5000));
            assert_eq!((v.of(5000), words(5000)), (5000, [5000; 2]));
            // An original that is given back, once no list reads it: it keeps nothing alive, and the copy shows what it did.
            let shape = [3, 0, 0, 0, 64, 0, 64, 1 | 1 << 16, 28, 1, 0, 0, 1, 0];
            let object = 0x7000usize;
            let texture = v.textures.of(object, &shape).expect("a texture");
            let holders = || Arc::strong_count(&texture);
            let before = holders();
            buffer(102, 20);
            v.record(102, at(102));
            copy(102, 5020);
            v.entry(5020, at(5020));
            assert_eq!(v.of(5020), 102);
            v.own(102, object, &shape, None, false);
            assert_eq!(holders(), before + 1);
            v.given_back(102, at(102));
            assert_eq!((v.of(5020), v.va(5020), v.va(102)), (5020, space.va(address + 80), 0));
            (0..FRAMES).for_each(|_| v.frame());
            assert_eq!((holders(), v.counts.ended.load(Relaxed)), (before, 0));
            // (One that shows a buffer is left as it is.)
            v.given_back(100, at(100));
            assert_eq!(v.va(100), space.va(address + 24));
            // One made for a draw, somewhere else, copied into a table: it has no original.
            let mine = [0u64; 4];
            device.constants(mine.as_ptr() as u64, address + 512, 48);
            assert_eq!(Views::constants_at(mine.as_ptr() as u64), Some((address + 512, 48)));
            device.copied(at(5002), mine.as_ptr() as u64, 1);
            assert_eq!((v.of(5002), v.va(5002)), (5002, space.va(address + 512)));
        }
        let c = &v.counts;
        assert_eq!((c.entries(), c.no_room.load(Relaxed)), ((11, 4), 0));
        let said = gpu.complaints();
        assert!(said.is_empty(), "{}", said.join(" | "));
    }

    #[test]
    fn constants_back_the_reserved_low_range_only_on_the_first_copy() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).unwrap());
        let textures = Arc::new(Textures::new(&gpu.device).unwrap());
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).unwrap());
        let v = Views::new(&gpu.device, space.clone(), textures, tables, Files::new(&gpu.device).unwrap()).unwrap();
        v.frame();
        let lazy = lazy_copies_on();
        assert_eq!(v.copies.lock().unwrap().is_none(), lazy);
        let address = (9u64 << 30) + 16;
        space.hold(address, 256).unwrap();
        let bytes = [0xabu8; 256];
        // SAFETY: both source and held range cover the whole array.
        unsafe { space.write(address, bytes.as_ptr(), 256) }.unwrap();
        let before = space.counts.heaps.load(Relaxed);
        let (va, short) = v.copy_constants(20, address, 256).unwrap();
        let next = v.copy_constants(21, address, 256).unwrap();
        assert_eq!(space.counts.heaps.load(Relaxed) - before, if lazy { COPIES } else { 0 });
        let copies = v.copies.lock().unwrap();
        let memory = &copies.as_ref().unwrap().memory;
        assert_eq!((va, short), (memory.va, short_word(memory.short)));
        assert_eq!(next, (va + 256, short_word(memory.short + 256)));
        let (window, offset) = space.place(memory.short).unwrap();
        assert_eq!(gpu.read_buffer(window, offset, 512), bytes.repeat(2));
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn draw_slots_only_share_identical_read_views_within_one_list() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).unwrap());
        let textures = Arc::new(Textures::new(&gpu.device).unwrap());
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).unwrap());
        let v = Views::new(&gpu.device, space.clone(), textures, tables, Files::new(&gpu.device).unwrap()).unwrap();
        let address = 9u64 << 30;
        space.hold(address, 65536).unwrap();
        let mut ring = DrawViews::new();
        let draw = |ring: &mut DrawViews, unordered: bool, first, count, stride| {
            let mut d = [0u32; 16];
            let i = if unordered { 2 } else { 4 };
            (d[1], d[i], d[i + 2], d[i + 3]) = (1, first, count, stride);
            (d[10], d[11]) = (address as u32, (address >> 32) as u32);
            let w = records::placed(&v.shapes, unordered, &[1; 14], &d, records::NOWHERE).unwrap();
            // SAFETY: the record is on this thread's stack for the whole call.
            unsafe { v.draw_slot(ring, w.as_ptr() as u64) }
        };
        let first = draw(&mut ring, false, 1, 16, 4);
        assert_eq!(v.bytes_in(first), (space.va(address + 4), 68, false));
        assert_eq!(v.shift(first), 1);
        assert_eq!(draw(&mut ring, false, 1, 16, 4), first);
        assert_ne!(draw(&mut ring, false, 2, 15, 4), first, "same aligned range, different shift");
        let second = draw(&mut ring, false, 1, 16, 4);
        assert_eq!(second == first, v.options.opt2);
        assert_ne!(draw(&mut ring, false, 1, 17, 4), second);
        let four = draw(&mut ring, false, 2, 16, 4);
        assert_ne!(draw(&mut ring, false, 1, 8, 8), four, "same bytes, different stride");
        let write = draw(&mut ring, true, 1, 16, 4);
        assert_ne!(draw(&mut ring, true, 1, 16, 4), write);
        assert!(v.bytes_in(write).2);
        let last = draw(&mut ring, false, 1, 16, 4);
        ring.begin(false);
        assert_ne!(draw(&mut ring, false, 1, 16, 4), last);
        // With range hashing the 18-dword reads no longer evict the first 17-dword read.
        let writes = if !v.options.opt2 { 10 } else if v.optimize() { 8 } else { 9 };
        assert_eq!(ring.used, writes);
        ring.report(&v);
        ring.report(&v);
        let writes = u64::from(writes);
        assert_eq!([&v.counts.transient, &v.counts.buffers, &v.counts.reused].map(|n| n.load(Relaxed)), [writes, writes, 11 - writes]);
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// Wave D2.4 (`P0-8`, `P0-9`):
    /// 1. `Views::copied()` clears stale `short_of`/`shift_of`/`len_of`/`texture_of` and updates `va_of` on ring wraparound.
    /// 2. `Views::moved()` advances `move_epoch()` so per-list descriptor caches invalidate immediately.
    /// 3. `Views::transient_cached()` never marks `Says::Constant` or unbacked addresses as cacheable.
    #[test]
    fn wave_d24_copied_clears_stale_ring_metadata_and_moved_bumps_epoch() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let v = Views::new(&gpu.device, space.clone(), textures, tables, Files::new(&gpu.device).expect("books")).expect("views");
        let slot = TITLE + 7;
        let addr = 10u64 << 30;
        space.hold(addr, 65536).expect("hold");
        // Seed stale ring metadata simulating a prior shifted short-constant / texture / buffer occupant.
        v.says_all(slot, space.va(addr), 256, 0x1234_5678, 12, 16);
        v.len_of[slot as usize].store(1024 | UNORDERED, Relaxed);
        v.texture_of[slot as usize].store(42, Relaxed);
        assert_ne!(v.short_of[slot as usize].load(Relaxed), 0);
        assert_ne!(v.shift_of[slot as usize].load(Relaxed), 0);

        // Overwrite with `copied()` and assert ALL stale metadata is cleared and new VA/size recorded.
        let copy_va = space.va(addr + 256);
        v.copied(slot, copy_va, 512);
        assert_eq!(v.bytes(slot), (copy_va, 512));
        assert_eq!(v.short_of[slot as usize].load(Relaxed), 0);
        assert_eq!(v.shift_of[slot as usize].load(Relaxed), 0);
        assert_eq!(v.len_of[slot as usize].load(Relaxed), 0);
        assert_eq!(v.texture_of[slot as usize].load(Relaxed), 0);

        // `moved()` must strictly advance `move_epoch()`.
        let e0 = v.move_epoch();
        v.moved(addr, 1024);
        assert!(v.move_epoch() > e0, "move_epoch must advance on Views::moved()");

        // `transient_cached()` caches backed 256B-aligned CBVs & backed placed arena/title buffer views under
        // `move_epoch`, while rejecting unaligned (`off_256`) constants, unbacked addresses, and placed textures.
        let heap = vec![0u64; 32];
        let device = Writer::new(v.clone(), heap.as_ptr() as usize);
        let rec_aligned = heap.as_ptr() as u64;
        let rec_unaligned = unsafe { heap.as_ptr().add(4) } as u64;
        let rec_unbacked = unsafe { heap.as_ptr().add(8) } as u64;
        let rec_placed_buf = unsafe { heap.as_ptr().add(12) } as u64;
        let rec_placed_tex = unsafe { heap.as_ptr().add(16) } as u64;

        // 1. Backed 256B-aligned CBV -> cacheable.
        device.constants(rec_aligned, addr + 256, 256);
        let (ok, cacheable) = unsafe { v.transient_cached(TITLE + 8, rec_aligned) };
        assert!(ok && cacheable, "backed 256B-aligned CBV must be cacheable under move_epoch");

        // 2. Backed unaligned (`off_256`) CBV -> NOT cacheable.
        device.constants(rec_unaligned, addr + 16, 256);
        let (ok, cacheable) = unsafe { v.transient_cached(TITLE + 9, rec_unaligned) };
        assert!(ok && !cacheable, "unaligned off-256 CBV must never be cached in transient_slots");

        // 3. Unbacked CBV -> NOT cacheable.
        device.constants(rec_unbacked, 30u64 << 30, 256);
        let (ok, cacheable) = unsafe { v.transient_cached(TITLE + 10, rec_unbacked) };
        assert!(ok && !cacheable, "unbacked CBV must not be cached");

        // 4. Backed placed buffer view -> cacheable (including arena CPU pointer translated via `title_address`).
        let arena_addr = 14u64 << 30;
        let arena_cpu = space.arena(arena_addr, 256 << 10, 64 << 10, 128 << 10).expect("arena") as u64;
        let buf_res: [u32; 14] = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let mut buf_desc = [0u32; 16];
        buf_desc[0] = 39;
        buf_desc[1] = 1;
        buf_desc[2] = 0x1688;
        buf_desc[6] = 64;
        buf_desc[8] = 1;
        buf_desc[10] = arena_cpu as u32;
        buf_desc[11] = (arena_cpu >> 32) as u32;
        device.placed(rec_placed_buf, false, &buf_res, &buf_desc);
        let (ok, cacheable) = unsafe { v.transient_cached(TITLE + 11, rec_placed_buf) };
        assert!(ok && cacheable, "arena CPU-pointer placed buffer view must translate via title_address() and cache");

        // 5. Placed texture view -> NOT cacheable.
        let tex_res: [u32; 14] = [3, 0, 0, 0, 64, 0, 64, 1 | (1 << 16), 28, 1, 0, 0, 0, 0];
        let mut tex_desc = [0u32; 16];
        tex_desc[0] = 28;
        tex_desc[1] = 4;
        tex_desc[2] = 0x1688;
        tex_desc[5] = 1;
        tex_desc[10] = addr as u32;
        tex_desc[11] = (addr >> 32) as u32;
        device.placed(rec_placed_tex, false, &tex_res, &tex_desc);
        let (ok, cacheable) = unsafe { v.transient_cached(TITLE + 12, rec_placed_tex) };
        assert!(ok && !cacheable, "placed texture view must never be cached in transient_slots");

        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// Wave D2.6 (`D2.6.2`): Non-blocking zombie reaper frees retired `Keep::Ours(Arc<Tex>)` pinned in persistent
    /// descriptor slots once `>= ZOMBIE_REAP_FRAMES` frames have elapsed since `Textures::let_go()`, moving them
    /// through `Views::old` for `FRAMES` more frames before releasing their final `Arc<Tex>` with zero GPU UAF.
    #[test]
    fn wave_d26_zombie_reaper_frees_retired_ours_safely() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let v = Views::new(&gpu.device, space, textures.clone(), tables, Files::new(&gpu.device).expect("books")).expect("views");
        let shape = [3, 0, 0, 0, 128, 0, 128, 1 | (1 << 16), 28, 1, 0, 0, 1, 0];
        let zombie_obj = 0x7700usize;
        let live_obj = 0x7800usize;
        let ztex = textures.of(zombie_obj, &shape).expect("zombie tex");
        let zbytes = ztex.total_bytes();
        let zweak = Arc::downgrade(&ztex);
        drop(ztex);
        let ltex = textures.of(live_obj, &shape).expect("live tex");
        let lweak = Arc::downgrade(&ltex);
        drop(ltex);

        // Pin the retired texture in TWO persistent slots and keep `live_obj` active in slot 107.
        v.own(105, zombie_obj, &shape, None, false);
        v.own(106, zombie_obj, &shape, None, false);
        v.own(107, live_obj, &shape, None, false);
        textures.let_go(zombie_obj, 0);
        // Drain `Textures::gone` (`FRAMES + 2` frames): now ONLY `Views::keeps` holds zombie refs (2 slots).
        for _ in 0..(FRAMES + 2) {
            textures.frame();
        }
        assert_eq!(zweak.strong_count(), 2, "only the 2 persistent view slots should still pin the retired texture");
        assert_eq!(v.reap_retired_ours(ZOMBIE_REAP_FRAMES), (0, 0), "must not reap before ZOMBIE_REAP_FRAMES");

        // Advance past `ZOMBIE_REAP_FRAMES` and invoke the reaper.
        for _ in 0..ZOMBIE_REAP_FRAMES {
            textures.frame();
        }
        let went0 = v.went();
        let (reaped_slots, reaped_bytes) = v.reap_retired_ours(ZOMBIE_REAP_FRAMES);
        if reap_zombie_views_on() {
            assert_eq!(reaped_slots, 2, "both persistent slots holding the retired texture must be reaped");
            assert_eq!(reaped_bytes, zbytes, "unique texture bytes must not be double-counted across 2 slots");
            assert_eq!(v.counts.reaped_textures.load(Relaxed), 1);
            assert!(v.went() > went0, "went epoch must advance so recorder transient ring caches invalidate");
            assert!(v.shown(105).is_none() && v.shown(106).is_none(), "reaped slots must be nulled");
            assert!(v.shown(107).is_some(), "live texture slot must never be reaped");
            // Deferred safety window: reaped refs stay in `Views::old` for `FRAMES` more frames before dropping.
            assert_eq!(zweak.strong_count(), 2, "reaped refs must wait in Views::old for FRAMES frames");
            for _ in 0..(FRAMES - 1) {
                v.frame();
            }
            assert_eq!(zweak.strong_count(), 2, "must still be alive before FRAMES full views frames elapse");
            v.frame();
            assert_eq!(zweak.strong_count(), 0, "zombie texture must be completely freed after Views::old drains");
            assert!(lweak.strong_count() > 0, "live texture must stay alive");
            assert!(v.line().contains("zombie slots"), "telemetry line must report reaped zombies: {}", v.line());
        } else {
            assert_eq!((reaped_slots, reaped_bytes), (0, 0));
            assert_eq!(zweak.strong_count(), 2, "LARP_REAP_ZOMBIE_VIEWS=0 must disable zombie reaping");
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// Wave D2.7.4: Verifies `Views::frame()` keeps `retained_retired_epoch() == 0` when no view pins a retired
    /// texture (zero shard locks!), retains the watch while a pinned zombie is younger than `ZOMBIE_REAP_FRAMES`,
    /// reaps it automatically via `Views::frame()` once matured, and CAS-clears back to `0` afterward.
    #[test]
    fn wave_d274_zombie_reaper_zero_lock_fast_path_and_frame_triggered_reap() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("space"));
        let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
        let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
        let v = Views::new(&gpu.device, space, textures.clone(), tables, Files::new(&gpu.device).expect("books")).expect("views");
        let shape = [3, 0, 0, 0, 128, 0, 128, 1 | (1 << 16), 28, 1, 0, 0, 1, 0];

        // 1. Clean texture retirement (never pinned in a view): epoch stays 0 across full `ZOMBIE_REAP_PERIOD`.
        let clean = textures.of(0x8800, &shape).expect("clean");
        drop(clean);
        textures.let_go(0x8800, 0);
        for _ in 0..ZOMBIE_REAP_PERIOD {
            textures.frame();
            v.frame();
        }
        assert_eq!(textures.retained_retired_epoch(), 0, "cleanly released texture must keep zero-lock fast path");

        // 2. Pinned zombie texture: `Textures::frame()` bumps epoch after `FRAMES`; an early `Views::frame()` tick
        // before `ZOMBIE_REAP_FRAMES` must NOT prematurely clear the epoch; once matured, `Views::frame()` reaps it
        // and clears `retained_retired_epoch` back to 0!
        let zombie = textures.of(0x8801, &shape).expect("zombie");
        let zweak = Arc::downgrade(&zombie);
        drop(zombie);
        v.own(108, 0x8801, &shape, None, false);
        textures.let_go(0x8801, 0);
        for _ in 0..(FRAMES + 2) {
            textures.frame();
        }
        assert!(textures.retained_retired_epoch() > 0, "pinned retired texture must arm zombie watch");
        // Advance to next `ZOMBIE_REAP_PERIOD` tick while zombie age is still < `ZOMBIE_REAP_FRAMES` (age ~8 < 24).
        for _ in 0..ZOMBIE_REAP_PERIOD {
            v.frame();
        }
        assert!(textures.retained_retired_epoch() > 0, "young retired zombie must keep watch armed until mature");
        // Mature past `ZOMBIE_REAP_FRAMES` and trigger `Views::frame()` tick.
        for _ in 0..ZOMBIE_REAP_FRAMES {
            textures.frame();
        }
        for _ in 0..ZOMBIE_REAP_PERIOD {
            v.frame();
        }
        if reap_zombie_views_on() {
            assert_eq!(v.counts.reaped_slots.load(Relaxed), 1, "Views::frame() must automatically reap matured zombie");
            assert_eq!(textures.retained_retired_epoch(), 0, "watch must CAS-clear back to 0 once all zombies are gone");
            assert_eq!(zweak.strong_count(), 1, "reaped zombie must wait FRAMES frames in Views::old");
            for _ in 0..FRAMES {
                v.frame();
            }
            assert_eq!(zweak.strong_count(), 0, "reaped zombie must drain out of Views::old after FRAMES frames");
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn only_slots_the_engine_never_writes_are_clamped() {
        for slot in [0, 1, SAMPLERS - 1, SAMPLERS, SAMPLERS + 1, SAMPLER_SLOTS - 1] {
            for clamp in [false, true] {
                let d = fallback_sampler(slot, clamp);
                let past = if clamp && slot >= SAMPLERS { D3D12_TEXTURE_ADDRESS_MODE_CLAMP } else { D3D12_TEXTURE_ADDRESS_MODE_WRAP };
                assert_eq!([d.AddressU, d.AddressV, d.AddressW], [past; 3], "{slot}");
                assert_eq!((d.Filter, d.MipLODBias, d.MinLOD, d.MaxLOD), (D3D12_FILTER_MIN_MAG_MIP_LINEAR, 0.0, 0.0, f32::MAX));
            }
        }
    }

    /// Reads a texture of the columns 0 and 1 at its left edge and in its middle, through both kinds of slots.
    #[test]
    fn unwritten_sampler_slots_stay_linear_and_clamped_in_every_heap() {
        const READ: &str = r#"Texture2D<float> t : register(t0); SamplerState s : register(s0); RWByteAddressBuffer o : register(u0);
            [RootSignature("DescriptorTable(SRV(t0)), DescriptorTable(Sampler(s0)), UAV(u0)")]
            [numthreads(1,1,1)] void main() {
                o.Store(0, asuint(t.SampleLevel(s, float2(0, 0.5), 0))); o.Store(4, asuint(t.SampleLevel(s, float2(0.5, 0.5), 0))); }"#;
        let (Some(gpu), Some(code)) = (Gpu::get(), crate::render::pipelines::tests::compiled("cs_6_0", READ)) else { return };
        let d = &gpu.device;
        // SAFETY: our own shader with its root signature; plain creations.
        let (root, state, texture, shown) = unsafe {
            let root: ID3D12RootSignature = d.CreateRootSignature(0, &code).unwrap();
            let mut desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            };
            let state: ID3D12PipelineState = d.CreateComputePipelineState(&desc).unwrap();
            std::mem::ManuallyDrop::drop(&mut desc.pRootSignature);
            let plane = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: 2,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R32_FLOAT,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                ..Default::default()
            };
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let mut texture: Option<ID3D12Resource> = None;
            d.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &plane, D3D12_RESOURCE_STATE_COMMON, None, &mut texture).unwrap();
            let texture = texture.unwrap();
            let shown = Heap::new(d, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 1, true).unwrap();
            d.CreateShaderResourceView(&texture, None, shown.at(0));
            (root, state, texture, shown)
        };
        let rows = super::super::testgpu::committed(d, D3D12_HEAP_TYPE_DEFAULT, 256, D3D12_RESOURCE_FLAG_NONE);
        gpu.write_buffer(&rows, 0, &[0f32, 1.0].map(f32::to_le_bytes).concat());
        gpu.copy_rows(&texture, &rows, DXGI_FORMAT_R32_FLOAT, [2, 1], 256, true);
        // Transition the uploaded texture from COPY_DEST to NON_PIXEL_SHADER_RESOURCE for D3D12 debug layer parity.
        gpu.run(|l| {
            let transition = D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        pResource: std::mem::ManuallyDrop::new(Some(texture.clone())),
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
                        StateAfter: D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                    }),
                },
            };
            // SAFETY: live texture just uploaded via `copy_rows`, transitioning once before compute SRV reads.
            unsafe {
                l.ResourceBarrier(&[transition]);
            }
        });
        let out = super::super::testgpu::committed(d, D3D12_HEAP_TYPE_DEFAULT, 256, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        let space = Arc::new(Space::new(d).unwrap());
        for clamp in [true, false] {
            let tables = Arc::new(Mapped::new(d, WORDS + 65536).unwrap());
            let options = Options { clamp, ..Options::new() };
            let v = Views::with(d, space.clone(), Arc::new(Textures::new(d).unwrap()), tables, Files::new(d).unwrap(), options).unwrap();
            for frame in 0..=FRAMES {
                for (slot, edge) in [(0, 0.5), (SAMPLERS - 1, 0.5), (SAMPLERS, if clamp { 0.0 } else { 0.5 }), (SAMPLER_SLOTS - 1, if clamp { 0.0 } else { 0.5 })] {
                    // SAFETY: heaps and memory that live until the list has run.
                    gpu.run(|l| unsafe {
                        l.SetDescriptorHeaps(&[Some(shown.heap.clone()), v.heaps()[1].clone()]);
                        l.SetComputeRootSignature(&root);
                        l.SetPipelineState(&state);
                        l.SetComputeRootDescriptorTable(0, shown.card(0));
                        l.SetComputeRootDescriptorTable(1, v.sampler_card(slot));
                        l.SetComputeRootUnorderedAccessView(2, out.GetGPUVirtualAddress());
                        l.Dispatch(1, 1, 1);
                    });
                    let read: Vec<f32> = gpu.read_buffer(&out, 0, 8).as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
                    assert_eq!(read, [edge, 0.5], "slot {slot}, frame {frame}, clamp {clamp}");
                }
                v.frame();
            }
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    fn lighting_views(gpu: &Gpu) -> Views {
        let d = &gpu.device;
        let space = Arc::new(Space::new(d).unwrap());
        let textures = Arc::new(Textures::new(d).unwrap());
        let tables = Arc::new(Mapped::new(d, WORDS + 65536).unwrap());
        let views = Views::new(d, space, textures, tables, Files::new(d).unwrap()).unwrap();
        Arc::try_unwrap(views).unwrap_or_else(|_| panic!("only the test owns the views"))
    }

    #[test]
    fn lighting_reads_match_the_full_decoder() {
        let Some(gpu) = Gpu::get() else { return };
        let mut v = lighting_views(&gpu);
        let address = 9u64 << 30;
        let cpu = v.space.arena(address, 65536, 65536, 65536).unwrap() as u64;
        let mut check = |w: Words| {
            v.options.lighting = false;
            let expected = v.raw_bytes_of(&w);
            v.options.lighting = true;
            assert_eq!(v.raw_bytes_of(&w), expected, "{w:x?}");
            if placed_srv(&w) {
                assert_eq!(v.placed_buffer(&w), v.draw_buffer(&records::read(&v.shapes, &w).unwrap()), "{w:x?}");
            }
        };
        let shapes = Shapes::new(1);
        let mut d = [0; 16];
        d[1] = decode::BUFFER;
        for at in [0, cpu, cpu + 4, address + 12, address + 3, 1 << 62 | 1234] {
            (d[10], d[11]) = (at as u32, (at >> 32) as u32);
            for (format, stride, raw) in [(39, 0, 1), (39, 0, 0), (0, 12, 0), (0, 0, 0), (6, 0, 0), (42, 0, 0), (255, 0, 0)] {
                (d[0], d[7], d[8]) = (format, stride, raw);
                for (low, high, count) in [(0, 0, 0), (3, 0, 13), (u32::MAX, 255, u32::MAX)] {
                    (d[4], d[5], d[6]) = (low, high, count);
                    check(records::placed(&shapes, false, &[1; 14], &d, 11).unwrap());
                }
            }
        }
        check([0; 8]);
        check(records::constants(address, 256, 1));
        let object = crate::render::resources::tests::buffer(address, 65536);
        let name = Name::of(object);
        for unordered in [false, true] {
            check(records::of_object(unordered, name, None, 0).unwrap());
            check(records::of_object(unordered, name, Some(&whole_buffer(128, unordered)), 0).unwrap());
            check(records::of_object(unordered, name, Some(&[28, 4, 0, 0, 0, 1, 0, 0, 0, 0]), 0).unwrap());
        }
        assert_eq!(crate::render::objects::tests::call!(object, 0x10), 0);
        check(records::of_object(false, name, None, 0).unwrap());
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn compact_read_keys_distinguish_every_decoded_buffer_format() {
        let mut reads = Vec::new();
        for format in 0..=255 {
            let mut words = whole_buffer(128, false);
            words[0] = format;
            words[8] = 0;
            if let Ok(v) = decode::buffer(&words, false, 65536) {
                reads.push(v);
            }
        }
        for (first, count, stride) in [(0, 32, 4), (1, 31, 4), (2, 30, 4), (3, 29, 4), (0, 16, 8), (0, 32, 65535)] {
            let words = [0, decode::BUFFER, 0, 0, first, 0, count, stride, 0, 0];
            reads.push(decode::buffer(&words, false, 65536).unwrap());
        }
        for a in &reads {
            let key = ReadKey::of(a);
            assert!(key != ReadKey::default());
            for b in &reads {
                assert_eq!(key == ReadKey::of(b), a == b, "{a:?} vs {b:?}");
            }
        }
    }

    #[test]
    fn batched_look_through_matches_per_slot_stale_eviction_across_shards() {
        assert!(sweep_opt_word(None));
        for on in ["1", "on", "TRUE", "yes", "auto"] {
            assert!(sweep_opt_word(Some(on)));
        }
        for off in ["0", "off", "FALSE", "no", " 0 "] {
            assert!(!sweep_opt_word(Some(off)));
        }
        let Some(gpu) = Gpu::get() else { return };
        let run_case = |batched: bool| {
            let space = Arc::new(Space::new(&gpu.device).expect("space"));
            let textures = Arc::new(Textures::new(&gpu.device).expect("textures"));
            let tables = Arc::new(Mapped::new(&gpu.device, WORDS + 65536).expect("tables"));
            let v = Views::new(&gpu.device, space, textures, tables, Files::new(&gpu.device).expect("books")).expect("views");
            let shape_color = [3, 0, 0, 0, 64, 0, 64, 1 | 1 << 16, 28, 1, 0, 0, 1, 0];
            let shape_depth = [3, 0, 0, 0, 64, 0, 64, 1 | 1 << 16, 118, 1, 0, 0, 6, 0];
            let _t1 = v.textures.of(0x9100, &shape_color).expect("color 1");
            let _t2 = v.textures.of(0x9101, &shape_color).expect("color 2");
            let depth = v.textures.of(0x9102, &shape_depth).expect("depth");
            assert!(depth.ensure_twins().is_some(), "depth twins materialize cleanly");

            let each = TITLE.div_ceil(ROUND);
            let live_slots = [17u32, 17 + SHARDS as u32, 42, each * 3 + 9];
            let stale_unkept = [19u32, 19 + SHARDS as u32, 19 + 2 * SHARDS as u32, 88, each * 3 + 15];
            let stale_mismatch = [33u32, 33 + SHARDS as u32];

            for &slot in &live_slots {
                v.own(slot, 0x9100, &shape_color, None, false);
            }
            let twin_slot = 55u32;
            v.own(twin_slot, 0x9102, &shape_depth, Some(&[56, 4, 0, 0, 0, 0, 0, 0, 0, 0]), true);
            assert!(!v.is_stale(twin_slot));

            for &slot in &stale_unkept {
                v.own(slot, 0x9100, &shape_color, None, false);
                v.turn(slot, None);
                assert!(v.is_stale(slot));
            }
            for &slot in &stale_mismatch {
                v.own(slot, 0x9101, &shape_color, None, false);
                v.stands_in[slot as usize].store(0xdead_beef, Release);
                assert!(v.is_stale(slot));
            }

            v.look_through_with(0, batched);
            let after_round0 = (
                v.counts.stale.load(Relaxed),
                live_slots.map(|s| v.stands_in[s as usize].load(Acquire) != 0),
                v.stands_in[twin_slot as usize].load(Acquire) != 0,
                stale_unkept.map(|s| v.stands_in[s as usize].load(Acquire) != 0),
                stale_mismatch.map(|s| v.stands_in[s as usize].load(Acquire) != 0),
            );
            v.look_through_with(3, batched);
            let after_round3 = (
                v.counts.stale.load(Relaxed),
                live_slots.map(|s| v.stands_in[s as usize].load(Acquire) != 0),
                v.stands_in[twin_slot as usize].load(Acquire) != 0,
                stale_unkept.map(|s| v.stands_in[s as usize].load(Acquire) != 0),
                stale_mismatch.map(|s| v.stands_in[s as usize].load(Acquire) != 0),
            );
            (after_round0, after_round3)
        };
        let per_slot = run_case(false);
        let batched = run_case(true);
        assert_eq!(batched, per_slot);
        assert_eq!(batched.0, (6, [true; 4], true, [false, false, false, false, true], [false, false]));
        assert_eq!(batched.1, (7, [true; 4], true, [false; 5], [false, false]));
        let said = gpu.complaints();
        assert!(said.is_empty(), "{}", said.join(" | "));
    }
}
