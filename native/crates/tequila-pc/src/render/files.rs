//! The textures of the game's files, from their bytes to the slots that show them (`docs/PC_RENDER.md`, "The files' textures").
//!
//! The engine decides by itself which levels of a texture it wants, asks the storage queue for their bytes and writes the views. Where it kept
//! the address of the levels' memory it has a **handle** now ([`super::handles`]: the functions in which it took, grew and gave back that memory
//! are replaced for good). Here are the books of those handles ([`Files`]): which levels a texture has, which are on their way, which slots
//! show it.
//!
//! The levels a handle is to have next are a [`Change`]. The bytes of its reads land in buffers of ours; the thread that brings the last of one
//! lays the levels in it out in rows. When all are there, a texture for just these levels is filled by the card's copying queue: with the rows,
//! and with the levels the older one has already. Then the handle's slots are written anew, and the older texture goes when no list reads it.
//! So the picture never waits for a texture, and what it shows is always whole. Only work that would read one that is on its way, and may be done
//! only once, waits for it ([`Files::wait`]).
//!
//! A texture nobody shows any more stays on the card as long as there is room ([`Store`]): when the engine wants it again, nothing is read.
//!
//! The few textures the title fills itself lie in memory of its own, at an address. Their handles are ours alone ([`Files::plain`]); every time the
//! title says that it wrote one, what lies there becomes a new texture, which takes the place of the one before ([`Plain`]).

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
#[cfg(test)]
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant};

use larp_formats::texture::Layout;
use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Resource};
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::Threading::GetCurrentProcess;

use super::fast::Map;
use super::files_card::{Card, Done, Job, Made, Tex, Upload, Worker, copy_pipeline_on};
use super::files_tiles::{self as tiles, Key, Read, Rows};
use super::handles::{self, Content, CpuImage, HANDLE, Kind, Loaded, Range};
use super::lend::Ranks;

/// Whether the engine has a handle where it had an address.
pub(crate) use super::handles::is_handle;

/// Single rollback for streaming changes, independent of the existing per-feature switches.
pub(super) fn stream_opt() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("LARP_PC_STREAM_OPT"))
}

/// Rollback for the work taken out of the locks that frames, storage and upload threads share.
pub(super) fn files_opt2() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("LARP_PC_FILES_OPT2"))
}

/// Rollback for read coverage, mip scheduling and title-owned texture work.
fn files_opt() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("LARP_PC_FILES_OPT"))
}

/// Frames after which no list reads a slot any more that belonged to a handle the engine gave up.
const FRAMES: u64 = 6;
/// Of the card's memory, what textures nobody shows leave to everybody else.
const RESERVE: u64 = 1 << 30;
/// Maximum reserve left for driver, RT, FG and desktop when trimming unused textures.
const KEPT_RESERVE_MAX: u64 = 2 << 30;
/// Default caps on unused textures kept for reuse (`LARP_KEPT_MIPS_MB` overrides).
const KEPT_CAP_SMALL: u64 = 256 << 20;
const KEPT_CAP_MIDDLE: u64 = 768 << 20;
const KEPT_CAP_LARGE: u64 = 1536 << 20;
/// Wave D2.9.3: graduated pre-cliff soft kept-texture floor (`32 MiB`) when `< 12 GiB` local VRAM exceeds
/// `headroom_target` (frees up to `224 MiB` proactively without camera-turn mip thrash; collapses to `0 MiB`
/// above `physical - 192 MiB`).
const KEPT_SOFT_FLOOR_PRE_CLIFF: u64 = 32 << 20;
/// Wave D3.1 / D3.5: GPU-only smart mip-0 pressure shedder constants (`LARP_FILES_MIP0_SHED=0` disables; `=1` forces ON).
/// Auto-enabled strictly before the 5.85 GiB PCIe cliff on `<= 6.5 GiB` GPUs (`5,760 MiB` activate / `5,600 MiB` release
/// on 5,920 MiB RTX 4050 — keeping healthy `<= 5,759 MiB` gameplay 0% active while preventing Q3/Q4 VRAM from hovering
/// right on the `5,856+ MiB` WDDM spill line), rate-limited to `15` frames (`0.5 s`) per pass so `worker.turn() -> trim()`
/// can never self-trigger a feedback loop, and protecting bound handles below physical VRAM + recently promoted handles (`600 f`).
const MIP0_SHED_MAX_VRAM: u64 = 6_656 << 20;
const MIP0_SHED_ACTIVATE_MAX: u64 = 5_760 << 20;
const MIP0_SHED_HEADROOM_ACTIVATE: u64 = 160 << 20;
const MIP0_SHED_RELEASE_HYSTERESIS: u64 = 160 << 20;
const MIP0_SHED_INTERVAL_FRAMES: u64 = 15;
const MIP0_SHED_MIN_AGE_FRAMES: u64 = 300;
const MIP0_SHED_PROMOTE_COOLDOWN_FRAMES: u64 = 600;
const MIP0_SHED_COOLDOWN_FRAMES: u64 = 300;
const MIP0_SHED_MIN_DIM: u32 = 1024;
const MIP0_SHED_MIN_MIPS: u32 = 3;
const MIP0_SHED_MIN_MIP0_BYTES: u64 = 512 << 10;
const MIP0_SHED_MAX_PER_TURN: usize = 4;
const MIP0_SHED_MAX_BYTES_PER_TURN: u64 = 16 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mip0ShedMode {
    Off,
    Auto,
    Force,
}

fn mip0_shed_mode() -> Mip0ShedMode {
    static MODE: OnceLock<Mip0ShedMode> = OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("LARP_FILES_MIP0_SHED").ok().as_deref().map(str::trim) {
        Some(v) if v.eq_ignore_ascii_case("0") || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("no") => {
            Mip0ShedMode::Off
        }
        Some(v) if v.eq_ignore_ascii_case("1") || v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes") => {
            Mip0ShedMode::Force
        }
        _ => Mip0ShedMode::Auto,
    })
}

fn mip0_shed_step(was_active: bool, local: super::card::LocalVram, mode: Mip0ShedMode) -> bool {
    if mode == Mip0ShedMode::Off || local.physical == 0 {
        return false;
    }
    let user_cap = super::card::user_vram_cap_bytes();
    let effective_phys = if user_cap > 0 { local.physical.min(user_cap) } else { local.physical };
    if mode == Mip0ShedMode::Auto && user_cap == 0 && effective_phys > MIP0_SHED_MAX_VRAM {
        return false;
    }
    let activate = if user_cap > 0 {
        effective_phys.saturating_sub(MIP0_SHED_HEADROOM_ACTIVATE)
    } else {
        MIP0_SHED_ACTIVATE_MAX.min(effective_phys.saturating_sub(MIP0_SHED_HEADROOM_ACTIVATE))
    };
    let release = activate.saturating_sub(MIP0_SHED_RELEASE_HYSTERESIS);
    if local.used >= activate {
        true
    } else if was_active && local.used > release {
        true
    } else {
        false
    }
}
/// The same if Windows does not say how much there is: bytes of such textures.
const UNTOLD: u64 = 1 << 30;

fn proactive_kept_cap(base_most: u64, local_used: u64, headroom_target: u64, physical: u64, clamp_enabled: bool) -> u64 {
    if !clamp_enabled || physical == 0 || physical >= (12 << 30) {
        return base_most;
    }
    if local_used > physical.saturating_sub(192 << 20) {
        0
    } else if headroom_target > 0 && local_used > headroom_target {
        base_most.min(KEPT_SOFT_FLOOR_PRE_CLIFF)
    } else {
        base_most
    }
}

fn kept_reserve(budget: u64) -> u64 {
    (budget / 7).clamp(RESERVE, KEPT_RESERVE_MAX)
}

fn kept_ceiling(budget: Option<u64>, manual_mb: Option<&str>) -> u64 {
    if let Some(mb) = manual_mb.and_then(|v| v.trim().parse::<u64>().ok()) {
        return mb.saturating_mul(1 << 20);
    }
    match budget {
        Some(b) if b < (10 << 30) => KEPT_CAP_SMALL,
        Some(b) if b < (18 << 30) => KEPT_CAP_MIDDLE,
        Some(_) => KEPT_CAP_LARGE,
        None => UNTOLD,
    }
}

fn kept_most(budget: Option<(u64, u64)>, spare: u64, kept: u64, beside: u64, manual_mb: Option<&str>, v7: bool) -> u64 {
    let cap = kept_ceiling(budget.map(|(b, _)| b), manual_mb);
    let room = budget.map_or(UNTOLD, |(budget, used)| {
        let others = used.saturating_sub(spare + kept);
        // Extra burst headroom on small local budgets. Only the automatic reuse cache gives up room.
        let extra = if v7 && budget < (10 << 30) && !manual_mb.is_some_and(|v| v.trim().parse::<u64>().is_ok()) {
            128 << 20
        } else {
            0
        };
        budget.saturating_sub(kept_reserve(budget) + extra).saturating_sub(others).saturating_sub(beside)
    });
    room.min(cap)
}

fn memory_v7() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| matches!(std::env::var("PROSECCO_MEMORY_V7").as_deref(), Ok("1")))
}

fn kept_asked() -> Option<&'static str> {
    static ASKED: OnceLock<Option<String>> = OnceLock::new();
    ASKED.get_or_init(|| std::env::var("LARP_KEPT_MIPS_MB").ok()).as_deref()
}
/// Bytes of loaded textures that wait for a thread to lay them out. (Past it whoever brings one does it himself.)
const STAGED: usize = 256 << 20;
/// Memory for reads that is kept for the next ones, in blocks of two to the power of so much and more.
const BLOCKS: usize = 96 << 20;
const LEAST: u32 = 12;
const CLASSES: usize = 16;
/// How long the processor waits for a texture it wants to look into.
const LOOK: Duration = Duration::from_secs(2);
/// So often somebody looks after the textures in the title's memory ([`Files::look_over`]), at so many bytes of it at the most.
const ROUND: Duration = Duration::from_millis(250);
const ROUND_BYTES: u64 = 8 << 20;
/// Frames after which one of them that no slot shows is forgotten.
const ALONE: u64 = 600;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Tests: the card is through with a texture so long after its first bytes at the soonest (`LARP_PC_RENDER_LATE_FILES`, milliseconds).
fn late_files() -> Duration {
    static LATE: OnceLock<Duration> = OnceLock::new();
    *LATE.get_or_init(|| Duration::from_millis(std::env::var("LARP_PC_RENDER_LATE_FILES").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0)))
}

/// A texture of the files as a view shows it.
#[derive(Clone)]
pub(crate) struct FileTexture {
    /// The view's words, with the levels as the texture has them.
    pub(crate) words: [u32; 10],
    /// (Whoever shows it holds the place it lies in.)
    there: Arc<Made>,
}

impl FileTexture {
    pub(crate) fn resource(&self) -> &ID3D12Resource {
        &self.there.resource
    }
}

/// Who writes the views of the files' textures into slots. A slot has a turn, which ends when something else is written into it.
///
/// Nobody hands a slot what it is to show: he says that there is something new, and `now` answers what there is at that moment. It is asked while
/// the slot is nobody else's. So whoever is held up on his way to a slot never brings it something older than it has.
pub(crate) trait Shows: Send + Sync {
    /// The slot is still in this turn.
    fn there(&self, slot: u32, turn: u32) -> bool;
    /// There is something new for it, or what was on its way came to nothing.
    fn arrived(&self, slot: u32, turn: u32, now: &dyn Fn() -> Seen);
    /// The engine gave up what it shows some frames ago.
    fn left(&self, slot: u32, turn: u32);
    /// The title wrote what it shows. If that is still on its way (`now`), whoever reads the slot from now on waits for it.
    fn awaited(&self, slot: u32, turn: u32, now: &dyn Fn() -> bool);
}

/// What a resource object that the engine asks for with a handle in the address's place is to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asked {
    /// One of the texture behind the handle.
    Given,
    /// None: the handle is of a texture the engine streams, or of none any more.
    Nothing,
    Refused,
}

/// What there is to show of a handle just now.
pub(crate) enum Seen {
    /// This (`None`: the texture has no such view). `coming`: what the view is meant for is still on its way.
    Here { what: Option<FileTexture>, coming: bool },
    /// Nothing yet, but the card is about to have it.
    Coming,
    Nothing,
}

/// Blocks of memory reads go into, by size.
#[derive(Default)]
struct Blocks(Mutex<([Vec<usize>; CLASSES], usize)>);

/// One of them.
struct Block {
    at: usize,
    class: usize,
    blocks: Arc<Blocks>,
}

impl Blocks {
    fn layout(class: usize) -> std::alloc::Layout {
        std::alloc::Layout::from_size_align(1 << (LEAST as usize + class), 64).expect("a power of two")
    }

    fn take(self: &Arc<Self>, bytes: usize) -> Block {
        let class = (bytes.next_power_of_two().trailing_zeros().max(LEAST) - LEAST) as usize;
        let free = {
            let mut b = lock(&self.0);
            let free = b.0.get_mut(class).and_then(Vec::pop);
            b.1 -= if free.is_some() { Self::layout(class).size() } else { 0 };
            free
        };
        let at = free.unwrap_or_else(|| {
            let layout = Self::layout(class);
            // SAFETY: a layout of some size. (Noughts: nobody ever sees what somebody else left there.)
            let at = unsafe { std::alloc::alloc_zeroed(layout) };
            if at.is_null() {
                std::alloc::handle_alloc_error(layout);
            }
            at as usize
        });
        Block { at, class, blocks: self.clone() }
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        let bytes = Blocks::layout(self.class).size();
        {
            let mut b = lock(&self.blocks.0);
            if self.class < CLASSES && b.1 + bytes <= BLOCKS {
                b.0[self.class].push(self.at);
                b.1 += bytes;
                return;
            }
        }
        // SAFETY: a block of this layout nobody else has.
        unsafe { std::alloc::dealloc(self.at as *mut u8, Blocks::layout(self.class)) };
    }
}

/// Where bytes of the game's files go that somebody wants at an address.
pub(crate) enum Landing {
    /// There.
    There,
    /// Into what the bytes of a texture's levels are read into, from this one of them on.
    Texture(Arc<Buffer>, usize),
    /// Partly into that: nowhere.
    Across,
}

/// Where the bytes of one read land.
pub(crate) struct Buffer {
    block: Block,
    bytes: usize,
    handle: u64,
    /// The change they are for (`None`: for nobody).
    change: Option<u64>,
    /// Where they lie in the texture's bytes.
    offset: u64,
    landed: Mutex<Landed>,
}

#[derive(Default)]
struct Landed {
    /// What is there: from, to. No two of them touch.
    pieces: BTreeMap<usize, usize>,
    bytes: usize,
    failed: bool,
}

impl Landed {
    /// Until the first gap, the union is just 0..bytes. Materialize it only if a read arrives out of order.
    fn receive(&mut self, from: usize, to: usize, fast: bool) {
        if fast && self.pieces.is_empty() {
            if from <= self.bytes {
                self.bytes = self.bytes.max(to);
                return;
            }
            if self.bytes != 0 {
                self.pieces.insert(0, self.bytes);
            }
        }
        self.add(from, to);
    }

    /// These are there as well. (Some may come twice.)
    fn add(&mut self, from: usize, to: usize) {
        let (mut all, mut before) = ((from, to), 0);
        while let Some((&a, &b)) = self.pieces.range(..=to).next_back().filter(|&(_, &end)| end >= from) {
            self.pieces.remove(&a);
            before += b - a;
            all = (all.0.min(a), all.1.max(b));
        }
        self.pieces.insert(all.0, all.1);
        self.bytes += all.1 - all.0 - before;
    }
}

/// What a texture is called in the game's files, and its first level: the same name is the same picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Name {
    path: u32,
    index: u32,
    first: u32,
}

/// A whole texture on the card.
struct Stored {
    tex: Arc<Tex>,
    key: Key,
    /// Handles that have it, or are about to. With none it is kept since then ([`Store::kept`]).
    users: u32,
    since: u64,
    bytes: u64,
}

/// Every whole texture of a name.
#[derive(Default)]
struct Store {
    named: Map<Name, Stored>,
    /// Those nobody has, the one that was let go first in front.
    kept: BTreeMap<u64, Name>,
    kept_bytes: u64,
    /// The last handle left before the copy worker allocated the texture. Recheck only these, by their unique keep number.
    pending: Vec<u64>,
    times: u64,
}

impl Store {
    fn find(&mut self, name: Name, key: &Key) -> Option<Arc<Tex>> {
        let s = self.named.get_mut(&name).filter(|s| s.key == *key && !s.tex.failed())?;
        if s.users == 0 {
            self.kept.remove(&s.since);
            self.kept_bytes -= s.bytes;
        }
        s.users += 1;
        Some(s.tex.clone())
    }

    /// A new one has this name from now on, and one that has it. `false`: another in use has the name already.
    fn enter(&mut self, name: Name, key: Key, tex: &Arc<Tex>) -> bool {
        if let Some(s) = self.named.get(&name) {
            if s.users > 0 && !s.tex.failed() {
                return false;
            }
            self.forget(name);
        }
        self.named.insert(name, Stored { tex: tex.clone(), key, users: 1, since: 0, bytes: 0 });
        true
    }

    fn forget(&mut self, name: Name) {
        if let Some(s) = self.named.remove(&name).filter(|s| s.users == 0) {
            self.kept.remove(&s.since);
            self.kept_bytes -= s.bytes;
        }
    }

    fn invalidate(&mut self, tex: &Arc<Tex>) {
        self.named.retain(|_, entry| {
            if !Arc::ptr_eq(&entry.tex, tex) {
                return true;
            }
            if entry.users == 0 {
                self.kept.remove(&entry.since);
                self.kept_bytes -= entry.bytes;
            }
            false
        });
    }

    /// One less has it.
    fn leave(&mut self, name: Name, tex: &Arc<Tex>) {
        let Some(s) = self.named.get_mut(&name).filter(|s| Arc::ptr_eq(&s.tex, tex)) else { return };
        s.users -= 1;
        if s.users == 0 {
            // The last handle can go before there is a texture on the card, or there never is one.
            // Kept with no bytes, what it takes later would count for nothing.
            let Some(bytes) = tex.allocated() else {
                self.named.remove(&name);
                return;
            };
            if bytes == 0 {
                self.named.remove(&name);
                return;
            }
            self.times += 1;
            (s.since, s.bytes) = (self.times, bytes);
            self.kept.insert(s.since, name);
            self.kept_bytes += s.bytes;
        }
    }

    fn charge_pending(&mut self) {
        self.pending.retain(|since| {
            let Some(name) = self.kept.get(since) else { return false };
            let Some(s) = self.named.get_mut(name) else { return false };
            let Some(bytes) = s.tex.allocated() else { return true };
            s.bytes = bytes;
            self.kept_bytes += bytes;
            false
        });
    }

    /// Lets go of those nobody has, but for so many bytes. How many went.
    fn trim(&mut self, bytes: u64) -> u64 {
        self.trim_into(bytes, None)
    }

    fn trim_into(&mut self, bytes: u64, mut retired: Option<&mut Vec<Arc<Tex>>>) -> u64 {
        let mut n = 0;
        while (bytes == 0 || self.kept_bytes > bytes)
            && let Some((_, name)) = self.kept.pop_first()
        {
            if let Some(s) = self.named.remove(&name) {
                self.kept_bytes -= s.bytes;
                if let Some(retired) = &mut retired {
                    retired.push(s.tex);
                }
                n += 1;
            }
        }
        n
    }
}

/// The levels a handle is to have next: from `first` on, of which `new` (from, up to) come with reads of their own.
struct Change {
    id: u64,
    first: u32,
    new: (u32, u32),
    tex: Option<Arc<Tex>>,
    /// Reads not all of whose bytes are laid out.
    open: u32,
    /// All of its reads are asked for.
    issued: bool,
    /// All slices from new.0 up to this level are laid out by a single read.
    through: u32,
    /// Pieces from partial reads, and all uploads in arrival order.
    done: BTreeSet<(u32, u32)>,
    uploads: Vec<Upload>,
    name: Option<Name>,
    /// Its texture was on the card already.
    found: bool,
    since: Option<Instant>,
}

impl Change {
    /// Card::lay returns a subset of the requested pieces, each at most once. A full read therefore
    /// needs no set nodes. A later in-place read can extend the range even after a shorter one landed.
    fn laid(&mut self, new: (u32, u32), slices: u32, done: Vec<(u32, u32)>, fast: bool) {
        if fast && new.0 == self.new.0 && done.len() as u64 == u64::from(new.1 - new.0) * u64::from(slices) {
            self.through = self.through.max(new.1);
        } else {
            self.done.extend(done);
        }
    }

    fn covers(&self, new: (u32, u32), slices: u32) -> bool {
        (new.0.max(self.through)..new.1).all(|level| (0..slices).all(|s| self.done.contains(&(level, s))))
    }
}

/// What a loaded texture has beside the others: it came whole with its resource and never changes.
struct Loading {
    /// The title's texture names the handle, and whether anybody has said so.
    named: bool,
    told: bool,
    /// Resource objects of the title's that stand for it.
    objects: u32,
    /// The beginning of its bytes, for the title's function that reads rows.
    start: Arc<[u8]>,
}

/// What a texture in memory of the title's own has beside the others: the title writes it as often as it likes.
struct Plain {
    address: u64,
    /// The [`sum`] of what it was made from the last time, and another one that was seen in its memory since.
    sum: Option<u64>,
    seen: Option<u64>,
    /// The one on its way has begun to be read: what is written from now on may not be in it.
    begun: bool,
    /// It was written while the one before was on its way.
    again: bool,
    /// The object it belonged to is gone: what lies in the memory now may be anything.
    left: bool,
    /// No slot has shown it since this frame.
    alone: Option<u64>,
}

/// A slot, its turn, and the words of its view (`None`: all of the texture).
type Ask = (u32, u32, Option<[u32; 10]>);

struct Record {
    key: Key,
    layout: Option<Arc<Layout>>,
    kind: Kind,
    cpu_read: bool,
    shifted: bool,
    content: Option<Content>,
    changes: VecDeque<Change>,
    changed: u64,
    /// The first level requested by the title. Rejections change what can be
    /// shown, but the title will still send just the next incremental range.
    target: u32,
    /// The texture after every change that is complete, the name it has in the store, and whether nothing is missing in it.
    latest: Option<Arc<Tex>>,
    name: Option<Name>,
    whole: bool,
    /// The one the card is through with, and how many are on their way there.
    shown: Option<Arc<Tex>>,
    shown_whole: bool,
    flying: u32,
    /// Goes up with everything that came, or came to nothing.
    came: u32,
    /// The slots that show it: the slot's turn, and the view's words (`None`: all of the texture).
    slots: Map<u32, (u32, Option<[u32; 10]>)>,
    look_at: usize,
    /// Last frame this handle was created, upgraded, published, or bound to a view slot (LRU for D3.2 mip-0 shedding).
    last_touch: u64,
    /// Last frame RAGE explicitly promoted this handle to `mip-0` (`0` = never promoted via `set_levels`).
    last_promoted: u64,
    /// Last frame Wave D3.2 shed `mip-0` from this handle (`0` = never shed).
    last_shed: u64,
    /// The finest level for the processor: its slices so far, and all of them.
    plain: BTreeMap<u32, Vec<u8>>,
    image: Option<CpuImage>,
    loaded: Option<Loading>,
    own: Option<Plain>,
}

impl Record {
    fn new(key: Key, layout: Option<Arc<Layout>>, kind: Kind) -> Record {
        Record {
            key,
            layout,
            kind,
            cpu_read: false,
            shifted: false,
            content: None,
            changes: VecDeque::new(),
            changed: 0,
            target: 0,
            latest: None,
            name: None,
            whole: false,
            shown: None,
            shown_whole: false,
            flying: 0,
            came: 0,
            slots: Map::default(),
            look_at: 64,
            last_touch: 0,
            last_promoted: 0,
            last_shed: 0,
            plain: BTreeMap::new(),
            image: None,
            loaded: None,
            own: None,
        }
    }

    /// The slots that show it.
    fn asks(&self) -> Vec<Ask> {
        self.slots.iter().map(|(&slot, &(turn, words))| (slot, turn, words)).collect()
    }

    /// Whether what a view with these words shows of `tex` is about to be replaced.
    fn coming(&self, words: Option<&[u32; 10]>, tex: &Tex) -> bool {
        self.flying > 0 && (self.own.is_some() || finer(words, tex))
    }

    fn mips(&self) -> u32 {
        self.layout.as_ref().map_or(0, |l| l.desc.mips)
    }

    /// The levels a change to `first` brings itself: those the last one did not have. A part of a volume's bytes is worth nothing by itself; if one
    /// before it may have come to nothing, a volume's change has to bring all.
    fn brings(&self, first: u32) -> (u32, u32) {
        let before = self.target;
        if first < before
            && self.layout.as_ref().is_some_and(|l| tiles::volume(l))
            && (!self.whole || self.latest.as_ref().is_none_or(|t| t.held > before) || self.changes.iter().any(|c| c.first > before))
        {
            return (first, self.mips().max(first));
        }
        (first, before.max(first))
    }
}

/// Keep adjacent releases from one frame together. A slot can return in a different turn, so keep every pair in release order.
#[derive(Default)]
struct Leaving {
    batches: VecDeque<(u64, Vec<(u32, u32)>)>,
}

impl Leaving {
    const BATCH: usize = 4096;

    fn add(&mut self, frame: u64, slots: impl ExactSizeIterator<Item = (u32, u32)>) {
        if slots.len() == 0 {
            return;
        }
        if let Some((last, batch)) = self.batches.back_mut()
            && *last == frame
            && batch.len() + slots.len() <= Self::BATCH
        {
            batch.extend(slots);
        } else {
            self.batches.push_back((frame, slots.collect()));
        }
    }

    fn front_frame(&self) -> u64 {
        self.batches.front().map_or(u64::MAX, |l| l.0)
    }

    fn due(&mut self, now: u64) -> Option<impl Iterator<Item = Vec<(u32, u32)>> + use<>> {
        let mut ready = std::iter::from_fn(|| {
            let (since, _) = self.batches.front()?;
            if since + FRAMES > now {
                return None;
            }
            self.batches.pop_front().map(|(_, slots)| slots)
        });
        let first = ready.next()?;
        let others: Vec<_> = ready.collect();
        Some(std::iter::once(first).chain(others))
    }
}

struct Books {
    /// By a handle's number: which generation of it is the one there is, and that.
    all: Vec<(u16, Option<Box<Record>>)>,
    free: VecDeque<u32>,
    /// The handles of the textures in the title's own memory, by address and description.
    plain: BTreeMap<(u64, Key), u64>,
    store: Store,
    /// Slots of handles that were given up, and in which frame.
    leaving: Leaving,
    /// The frame of the first of them (`u64::MAX`: there are none), for frames that begin to see without the lock.
    first_left: Arc<AtomicU64>,
}

fn record(all: &mut [(u16, Option<Box<Record>>)], handle: u64) -> Option<&mut Record> {
    let (n, generation) = handles::parts(handle)?;
    let (is, r) = all.get_mut(n as usize)?;
    if *is == generation { r.as_deref_mut() } else { None }
}

/// The texture a synchronous reader is waiting for.
pub(crate) enum For {
    Handle(u64),
    Slot(u32),
}

#[derive(Clone, Copy)]
enum Arrival<'a> {
    Filled(&'a Arc<Tex>, bool),
    Rejected { tex: &'a Arc<Tex>, producer: bool },
    Unchanged,
}

impl Books {
    fn get(&mut self, handle: u64) -> Option<&mut Record> {
        record(&mut self.all, handle)
    }

    fn for_plain(&mut self, address: u64, mut visit: impl FnMut(u64, &mut Record)) {
        let handles = self.plain.range((address, [0; 14])..=(address, [u32::MAX; 14])).map(|(_, &h)| h);
        let each = |h| {
            if let Some(r) = record(&mut self.all, h) {
                visit(h, r);
            }
        };
        // Mutating records does not change the address index. Avoid a temporary Vec on every write.
        if files_opt() {
            handles.for_each(each);
        } else {
            handles.collect::<Vec<_>>().into_iter().for_each(each);
        }
    }

    fn insert(&mut self, r: Record) -> Option<u64> {
        let n = match self.free.pop_front() {
            Some(n) => n,
            None if self.all.len() < 1 << 24 => {
                self.all.push((1, None));
                self.all.len() as u32 - 1
            }
            None => return None,
        };
        let (generation, place) = &mut self.all[n as usize];
        *place = Some(Box::new(r));
        Some(handles::handle_of(n, *generation))
    }

    /// The handle names nothing any more: what it had is let go, and its slots are emptied when no list reads them.
    fn remove(&mut self, handle: u64, frame: u64) -> Option<Box<Record>> {
        self.get(handle)?;
        let (n, _) = handles::parts(handle)?;
        let (generation, place) = &mut self.all[n as usize];
        let r = place.take()?;
        *generation = generation.wrapping_add(1).max(1);
        self.free.push_back(n);
        if let Some(p) = &r.own {
            self.plain.remove(&(p.address, r.key));
        }
        for c in r.changes.iter().filter(|c| c.found) {
            if let (Some(name), Some(tex)) = (c.name, &c.tex) {
                self.store.leave(name, tex);
            }
        }
        if let (Some(name), Some(tex)) = (r.name, &r.latest) {
            self.store.leave(name, tex);
        }
        if !r.slots.is_empty() {
            self.leaving.add(frame, r.slots.iter().map(|(&slot, &(turn, _))| (slot, turn)));
            self.left();
        }
        Some(r)
    }

    fn left(&self) {
        self.first_left.store(self.leaving.front_frame(), Relaxed);
    }
}

/// Whole reads have the same level-major order regardless of format or dimensions. Share the
/// common 2D and cube schedules. Leave byte coverage, tails and partial volumes to Read::pieces.
fn read_pieces(read: &Read<'_>, new: (u32, u32), fast: bool) -> (Cow<'static, [(u32, u32)]>, bool) {
    const fn schedule<const N: usize>(slices: u32) -> [(u32, u32); N] {
        let mut entries = [(0, 0); N];
        let mut i = 0;
        while i < N {
            entries[i] = (i as u32 / slices, i as u32 % slices);
            i += 1;
        }
        entries
    }
    const LEVELS: usize = 16;
    static FLAT: [(u32, u32); LEVELS] = schedule(1);
    static CUBE: [(u32, u32); LEVELS * 6] = schedule(6);

    if fast && read.offset == 0 && read.bytes.len() as u64 >= read.image.size {
        let first = new.0.max(read.shift);
        let end = new.1.min(read.image.desc.mips + read.shift);
        if first < end && end as usize <= LEVELS {
            let range = first as usize..end as usize;
            match tiles::slices(read.image) {
                1 => return (Cow::Borrowed(&FLAT[range]), false),
                6 => return (Cow::Borrowed(&CUBE[range.start * 6..range.end * 6]), false),
                _ => {}
            }
        }
    }
    let (pieces, partly) = read.pieces(new);
    (Cow::Owned(pieces), partly)
}

fn missing_pieces(layout: &Layout, done: &[(u32, u32)], fast: bool) -> Vec<(u32, u32)> {
    let slices = tiles::slices(layout);
    // Read::pieces emits unique pairs in order. Card::lay only filters that sequence.
    if fast && done.len() as u64 == u64::from(layout.desc.mips) * u64::from(slices) {
        return Vec::new();
    }
    let all = (0..layout.desc.mips).flat_map(|level| (0..slices).map(move |s| (level, s)));
    all.filter(|p| if fast { done.binary_search(p).is_err() } else { !done.contains(p) }).collect()
}

/// A texture that waits for a thread to lay it out.
struct Load {
    handle: u64,
    layout: Arc<Layout>,
    bytes: Bytes,
}

enum Bytes {
    /// Of a loaded one.
    Kept(Vec<u8>, Arc<Tex>),
    /// In the title's memory. Only the rollback path makes a texture before checking the bytes.
    At(u64, Option<Arc<Tex>>),
}

#[derive(Default)]
struct Counts {
    /// Handles given out for whole ranges, for ranges that grow in place, and for loaded textures; given up.
    whole: AtomicU64,
    in_place: AtomicU64,
    loaded: AtomicU64,
    released: AtomicU64,
    grown: AtomicU64,
    shrunk: AtomicU64,
    /// Changes that were answered from the card, and the bytes nobody had to read for them.
    found: AtomicU64,
    saved: AtomicU64,
    reads: AtomicU64,
    read: AtomicU64,
    failed: AtomicU64,
    /// Bytes laid out in rows, and microseconds that took.
    laid: AtomicU64,
    laying: AtomicU64,
    /// Changes after which the texture stayed as it was, and textures with pieces nobody brought.
    refused: AtomicU64,
    patched: AtomicU64,
    /// Textures shown, microseconds from their first bytes until then, in all and at the most.
    shown: AtomicU64,
    way: AtomicU64,
    way_most: AtomicU64,
    /// Uses of handles there are not (any more).
    stale: AtomicU64,
    trimmed: AtomicU64,
    charged_late: AtomicU64,
    /// Wave D3.2: GPU-only mip-0 pressure sheds (count and reclaimed mip-0 bytes).
    mip0_shed: AtomicU64,
    mip0_shed_bytes: AtomicU64,
    images: AtomicU64,
    starts: AtomicU64,
    objects: AtomicU64,
    /// Of the textures in the title's memory: read, of these the same as before; writes the title told of, and those it did not; forgotten.
    plain: AtomicU64,
    same: AtomicU64,
    written: AtomicU64,
    unsaid: AtomicU64,
    alone: AtomicU64,
}

/// See the module.
pub(crate) struct Files {
    card: Arc<Card>,
    books: Mutex<Books>,
    /// Reads whose bytes are not all there, by the address of their memory; how many.
    buffers: RwLock<BTreeMap<usize, Arc<Buffer>>>,
    reading: AtomicUsize,
    blocks: Arc<Blocks>,
    layouts: Mutex<Map<(Key, u32), Option<Arc<Layout>>>>,
    tell: OnceLock<Weak<dyn Shows>>,
    /// Goes up with every texture the card is through with.
    done: (Mutex<u64>, Condvar),
    loads: (Mutex<VecDeque<Load>>, Condvar),
    ranks: Ranks,
    staged: AtomicUsize,
    /// When somebody looked after the textures in the title's memory, and where he stopped.
    round: Mutex<(Instant, usize)>,
    frame: AtomicU64,
    /// [`Books::first_left`].
    first_left: Arc<AtomicU64>,
    /// Wave D3.2 / D3.1 hysteresis latch for GPU-only mip-0 pressure shedding (`5,856 -> 5,680 MiB`).
    mip0_shed_active: AtomicBool,
    /// Last frame a mip-0 pressure shedding pass executed (rate-limits `trim()` to once per `MIP0_SHED_INTERVAL_FRAMES`).
    mip0_shed_last_frame: AtomicU64,
    counts: Counts,
    odd: Mutex<BTreeMap<&'static str, u64>>,
}

/// Scalar 4-lane sum of bytes, bit-exact with the original implementation.
fn sum_scalar(bytes: &[u8]) -> u64 {
    const ODD: u64 = 0x9e37_79b9_7f4a_7c15;
    let mix = |s: u64, w: [u8; 8]| (s ^ u64::from_le_bytes(w)).wrapping_mul(ODD).rotate_left(29);
    let mut s0 = bytes.len() as u64;
    let mut s1 = 1u64;
    let mut s2 = 2u64;
    let mut s3 = 3u64;
    let (rows, rem) = bytes.as_chunks::<32>();
    for row in rows {
        s0 = mix(s0, [row[0], row[1], row[2], row[3], row[4], row[5], row[6], row[7]]);
        s1 = mix(s1, [row[8], row[9], row[10], row[11], row[12], row[13], row[14], row[15]]);
        s2 = mix(s2, [row[16], row[17], row[18], row[19], row[20], row[21], row[22], row[23]]);
        s3 = mix(s3, [row[24], row[25], row[26], row[27], row[28], row[29], row[30], row[31]]);
    }
    let mut last = [0u8; 32];
    last[..rem.len()].copy_from_slice(rem);
    s0 = mix(s0, [last[0], last[1], last[2], last[3], last[4], last[5], last[6], last[7]]);
    s1 = mix(s1, [last[8], last[9], last[10], last[11], last[12], last[13], last[14], last[15]]);
    s2 = mix(s2, [last[16], last[17], last[18], last[19], last[20], last[21], last[22], last[23]]);
    s3 = mix(s3, [last[24], last[25], last[26], last[27], last[28], last[29], last[30], last[31]]);
    let mut all = 0u64;
    for s in [s0, s1, s2, s3] {
        all = mix(all, s.to_le_bytes());
    }
    all
}

/// Hardware-accelerated 4-lane AES-NI sum (64 bytes/iter).
/// Only compared in-memory against itself to detect changes in title-owned textures.
#[target_feature(enable = "aes")]
unsafe fn sum_aes(bytes: &[u8]) -> u64 {
    use std::arch::x86_64::{__m128i, _mm_aesenc_si128, _mm_cvtsi128_si64, _mm_loadu_si128, _mm_set_epi64x, _mm_srli_si128};
    const ODD: u64 = 0x9e37_79b9_7f4a_7c15;
    let len = bytes.len() as i64;
    let mut a = _mm_set_epi64x(0x243f_6a88_85a3_08d3_u64 as i64, len);
    let mut b = _mm_set_epi64x(0x1319_8a2e_0370_7344_u64 as i64, len ^ 1);
    let mut c = _mm_set_epi64x(0xa409_3822_299f_31d0_u64 as i64, len ^ 2);
    let mut d = _mm_set_epi64x(0x082e_fa98_ec4e_6c89_u64 as i64, len ^ 3);
    let (blocks, rem) = bytes.as_chunks::<64>();
    for block in blocks {
        let p = block.as_ptr();
        // SAFETY: `block` is 64 readable bytes; unaligned loads are allowed.
        unsafe {
            let v0 = _mm_loadu_si128(p.cast::<__m128i>());
            let v1 = _mm_loadu_si128(p.add(16).cast::<__m128i>());
            let v2 = _mm_loadu_si128(p.add(32).cast::<__m128i>());
            let v3 = _mm_loadu_si128(p.add(48).cast::<__m128i>());
            a = _mm_aesenc_si128(a, v0);
            b = _mm_aesenc_si128(b, v1);
            c = _mm_aesenc_si128(c, v2);
            d = _mm_aesenc_si128(d, v3);
        }
    }
    if !rem.is_empty() {
        let mut tail = [0u8; 64];
        tail[..rem.len()].copy_from_slice(rem);
        let p = tail.as_ptr();
        // SAFETY: `tail` is 64 readable bytes on the stack.
        unsafe {
            let v0 = _mm_loadu_si128(p.cast::<__m128i>());
            let v1 = _mm_loadu_si128(p.add(16).cast::<__m128i>());
            let v2 = _mm_loadu_si128(p.add(32).cast::<__m128i>());
            let v3 = _mm_loadu_si128(p.add(48).cast::<__m128i>());
            a = _mm_aesenc_si128(a, v0);
            b = _mm_aesenc_si128(b, v1);
            c = _mm_aesenc_si128(c, v2);
            d = _mm_aesenc_si128(d, v3);
        }
    }
    let len_mix = _mm_set_epi64x(len.wrapping_mul(ODD as i64), len);
    let ab = _mm_aesenc_si128(a, b);
    let cd = _mm_aesenc_si128(c, d);
    let m0 = _mm_aesenc_si128(ab, cd);
    let m1 = _mm_aesenc_si128(m0, ab);
    let m2 = _mm_aesenc_si128(m1, len_mix);
    let lo = _mm_cvtsi128_si64(m2) as u64;
    let hi = _mm_cvtsi128_si64(_mm_srli_si128::<8>(m2)) as u64;
    lo ^ hi.rotate_left(29).wrapping_mul(ODD)
}

fn use_aes() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::arch::is_x86_feature_detected!("aes") && super::dlss_inputs::says("LARP_PC_FILES_SUM_AES"))
}

/// A sum of bytes, to see whether they changed.
fn sum(bytes: &[u8]) -> u64 {
    if use_aes() {
        // SAFETY: `use_aes()` verified CPU support for AES-NI.
        unsafe { sum_aes(bytes) }
    } else {
        sum_scalar(bytes)
    }
}

/// Copies `to.len()` bytes of the title's memory from `address` on into uninitialized `to`.
/// Returns `true` only if `ReadProcessMemory` succeeds and reads the full slice.
fn copied_uninit(address: u64, to: &mut [std::mem::MaybeUninit<u8>]) -> bool {
    if to.is_empty() {
        return true;
    }
    let mut read = 0usize;
    // SAFETY: Windows reads our own process into `to` (which has room for `to.len()` bytes)
    // and writes the actual byte count into `read`.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            address as *const _,
            to.as_mut_ptr().cast(),
            to.len(),
            Some(&mut read),
        )
    }
    .is_ok();
    ok && read == to.len()
}

/// Copies the title's memory from `address` on into `to`. `false`: there is not so much of it (any more).
pub(super) fn copied(address: u64, to: &mut [u8]) -> bool {
    // SAFETY: Windows reads our own process, and says so if it cannot; `to` has room for as much.
    unsafe { ReadProcessMemory(GetCurrentProcess(), address as *const _, to.as_mut_ptr().cast(), to.len(), None) }.is_ok()
}

/// The word at `address` in the title's memory, if there is memory.
///
/// (Windows can also be asked what there is ([`super::buffers::readable`]). But it says how far that goes on, too, and looks at every page for
/// it: on a gigabyte that is two milliseconds. This is one microsecond.)
pub(super) fn word(address: u64) -> Option<u64> {
    let mut bytes = [0; 8];
    copied(address, &mut bytes).then(|| u64::from_le_bytes(bytes))
}

thread_local! {
    /// What a thread copies the title's memory into.
    static COPY: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Shows a copy of the title's memory (`None`: it cannot be read), and says its [`sum`].
fn with_copy<R>(address: u64, bytes: usize, look: impl FnOnce(Option<(u64, &[u8])>) -> R) -> R {
    /// So much is kept for the next one.
    const KEEP: usize = 8 << 20;
    COPY.with_borrow_mut(|copy| {
        copy.clear();
        copy.reserve(bytes);
        let done = copied_uninit(address, &mut copy.spare_capacity_mut()[..bytes]);
        let r = if done {
            // SAFETY: `copied_uninit` returned `true`, confirming `ReadProcessMemory`
            // initialized all `bytes` bytes in `copy`'s spare capacity.
            unsafe { copy.set_len(bytes) };
            look(Some((sum(copy), &copy[..])))
        } else {
            look(None)
        };
        if copy.capacity() > KEEP {
            *copy = Vec::new();
        }
        r
    })
}

/// What a texture shows with a view's words.
fn shown(tex: &Arc<Tex>, words: Option<&[u32; 10]>) -> Option<FileTexture> {
    Some(FileTexture { words: tex.view(words)?, there: tex.there()? })
}

/// A view asks for finer levels than the texture has.
fn finer(words: Option<&[u32; 10]>, tex: &Tex) -> bool {
    words.map_or(0, |w| w[4]) < tex.held
}

impl Files {
    /// Bytes of the heaps its textures lie in, and how many of them nobody has.
    pub(super) fn memory(&self) -> (u64, u64) {
        self.card.memory()
    }

    pub(crate) fn new(device: &ID3D12Device) -> Result<Arc<Files>, String> {
        let first_left = Arc::new(AtomicU64::new(u64::MAX));
        Ok(Arc::new(Files {
            card: Card::new(device)?,
            books: Mutex::new(Books {
                all: Vec::new(),
                free: VecDeque::new(),
                plain: BTreeMap::new(),
                store: Store::default(),
                leaving: Leaving::default(),
                first_left: first_left.clone(),
            }),
            buffers: RwLock::default(),
            reading: AtomicUsize::new(0),
            blocks: Arc::default(),
            layouts: Mutex::default(),
            tell: OnceLock::new(),
            done: Default::default(),
            loads: Default::default(),
            ranks: Ranks::default(),
            staged: AtomicUsize::new(0),
            round: Mutex::new((Instant::now(), 0)),
            frame: AtomicU64::new(0),
            first_left,
            mip0_shed_active: AtomicBool::new(false),
            mip0_shed_last_frame: AtomicU64::new(0),
            counts: Counts::default(),
            odd: Mutex::default(),
        }))
    }

    /// Who writes the slots. (Once.)
    pub(crate) fn shown_by(&self, who: Weak<dyn Shows>) {
        let _ = self.tell.set(who);
    }

    fn books(&self) -> MutexGuard<'_, Books> {
        lock(&self.books)
    }

    /// Counts something that should not be, and says the first of its kind whole.
    fn odd(&self, what: &'static str, whole: impl FnOnce() -> String) {
        let n = {
            let mut all = lock(&self.odd);
            let n = all.entry(what).or_default();
            *n += 1;
            *n
        };
        if n <= 3 {
            tracing::info!(what, "PC renderer: a file's texture: {}", whole());
        }
    }

    fn stale(&self, what: &'static str, handle: u64) {
        self.counts.stale.fetch_add(1, Relaxed);
        self.odd(what, || format!("of {handle:#x}, which there is not"));
    }

    fn layout(&self, key: &Key) -> Option<Arc<Layout>> {
        self.layout_at(key, 0)
    }

    fn layout_at(&self, key: &Key, first: u32) -> Option<Arc<Layout>> {
        if first != 0 && !stream_opt() {
            return tiles::from_level(key, first).map(Arc::new);
        }
        let id = (*key, first);
        let all = lock(&self.layouts);
        if let Some(l) = all.get(&id) {
            return l.clone();
        }
        let held = (!stream_opt()).then_some(all);
        let l = if first == 0 { tiles::layout(key) } else { tiles::from_level(key, first) }.map(Arc::new);
        let mut all = held.unwrap_or_else(|| lock(&self.layouts));
        if let Some(known) = all.get(&id) {
            return known.clone();
        }
        all.insert(id, l.clone());
        drop(all);
        if first == 0 && l.is_none() {
            self.odd("a description nobody knows how it lies in memory", || format!("{key:x?}"));
        }
        l
    }

    // ---- What the engine wants.

    fn open(&self, store: &mut Store, r: &mut Record, first: u32, new: (u32, u32)) {
        let name = r.content.filter(|_| !r.cpu_read && r.layout.is_some()).map(|c| Name { path: c.path, index: c.index, first });
        let found = name.and_then(|n| store.find(n, &r.key));
        self.counts.found.fetch_add(u64::from(found.is_some()), Relaxed);
        let tex = found.clone().or_else(|| r.layout.as_ref().map(|l| Tex::new(&self.card, &r.key, l, first)));
        r.changed += 1;
        r.target = first;
        r.changes.push_back(Change {
            id: r.changed,
            first,
            new,
            tex,
            open: 0,
            issued: false,
            through: new.0,
            done: BTreeSet::new(),
            uploads: Vec::new(),
            name,
            found: found.is_some(),
            since: None,
        });
    }

    /// Completes what is complete, in the order it was asked for.
    fn advance(&self, books: &mut Books, handle: u64) {
        let Books { all, store, .. } = books;
        let Some(r) = record(all, handle) else { return };
        while r.changes.front().is_some_and(|c| c.issued && c.open == 0) {
            let c = r.changes.pop_front().expect("just seen");
            self.complete(store, handle, r, c);
        }
    }

    fn complete(&self, store: &mut Store, handle: u64, r: &mut Record, c: Change) {
        let (Some(l), Some(tex)) = (r.layout.clone(), c.tex) else { return };
        let since = c.since.unwrap_or_else(Instant::now);
        let mut name = c.name;
        let (mut whole, mut uploads, mut kept) = (true, c.uploads, None);
        if c.found {
            if tex.failed() {
                if let Some(name) = name {
                    store.leave(name, &tex);
                }
                return;
            }
            // (It was sent to the card before this: nothing is to be done but to wait for its turn.)
            if let (Some(n), Some(t)) = (c.name, &r.latest)
                && Arc::ptr_eq(t, &tex)
            {
                return store.leave(n, &tex);
            }
        } else {
            let (mips, slices, volume) = (l.desc.mips, tiles::slices(&l), tiles::volume(&l));
            let before = r.latest.as_ref().map(|t| t.held);
            let shrinks = c.new.0 == c.new.1;
            // Levels it counts on that never came, or none of those it brings.
            let lacks = c.new.1 < mips && before.is_none_or(|first| first > c.new.1);
            let nothing = !shrinks && c.through == c.new.0 && !c.done.iter().any(|&(level, _)| (c.new.0..c.new.1).contains(&level));
            if shrinks && before == Some(c.first) {
                return;
            }
            if lacks || nothing || c.first >= mips {
                self.counts.refused.fetch_add(1, Relaxed);
                return self.odd("levels that came to nothing", || format!("{handle:#x} from {} on, new {:?}, it has {before:?} of {mips}", c.first, c.new));
            }
            let pieces = |level: u32| (0..slices).map(move |s| (level, s));
            let mut missing: Vec<(u32, u32)> = (c.through..c.new.1.min(mips)).flat_map(pieces).filter(|p| !c.done.contains(p)).collect();
            let older = (c.first..mips).filter(|level| !(c.new.0..c.new.1).contains(level));
            // Newly read levels form a prefix. Downgrades have an empty prefix, and a full
            // replacement needs no walk over the mip chain to discover it keeps nothing.
            let levels = if files_opt() && c.first == c.new.0 { mips.saturating_sub(c.new.1) as usize } else { older.clone().count() };
            let count = levels * slices as usize;
            whole = missing.is_empty();
            if count > 0
                && let Some(old) = &r.latest
            {
                whole &= r.whole;
                let mut parts = Vec::with_capacity(count);
                for (level, slice) in older.flat_map(pieces) {
                    match Card::common(old, &tex, level, slice) {
                        Some(p) => parts.push(p),
                        None => missing.push((level, slice)),
                    }
                }
                kept = Some((old.clone(), parts));
            }
            if !missing.is_empty() {
                whole = false;
                // (What is whole is not given up for something that is not.)
                if volume || r.whole {
                    self.counts.refused.fetch_add(1, Relaxed);
                    return self.odd("levels with pieces missing", || format!("{handle:#x} from {} on, new {:?}: {:?}", c.first, c.new, &missing[..missing.len().min(4)]));
                }
                self.counts.patched.fetch_add(1, Relaxed);
                uploads.extend(self.card.blank(&tex, &l, &missing));
            }
            name = name.filter(|&n| whole && store.enter(n, r.key, &tex));
        }
        r.flying += 1;
        self.card.send(Job { alias: c.found, whole, handle, into: tex.clone(), uploads, kept, since });
        if let (Some(n), Some(old)) = (r.name.take(), r.latest.take()) {
            store.leave(n, &old);
        }
        (r.latest, r.name, r.whole) = (Some(tex), name, whole);
    }

    // ---- Bytes.

    /// Bytes of a buffer are there. The thread that brings the last of them lays them out.
    /// Where bytes go that somebody wants there.
    pub(super) fn landing(&self, at: usize, bytes: usize) -> Landing {
        if self.reading.load(Relaxed) == 0 {
            return Landing::There;
        }
        let end = at.saturating_add(bytes);
        let all = self.buffers.read().unwrap_or_else(|e| e.into_inner());
        let around = all.range(..=at).next_back().filter(|&(&a, b)| a + b.bytes > at);
        let within = (around.is_none() || !files_opt()) && all.range(at..end).next().is_some_and(|(&a, _)| a > at);
        match around {
            Some((&a, b)) if end <= a + b.bytes => Landing::Texture(b.clone(), at - a),
            None if !within => Landing::There,
            _ => {
                self.odd("a request past the end of a buffer", || format!("{bytes} bytes at {at:#x}"));
                Landing::Across
            }
        }
    }

    pub(super) fn bytes_landed(&self, b: &Arc<Buffer>, from: usize, bytes: usize, ok: bool) {
        let failed = {
            let mut l = lock(&b.landed);
            let was = l.bytes;
            l.receive(from, (from + bytes).min(b.bytes), files_opt());
            l.failed |= !ok;
            if l.bytes < b.bytes || was == b.bytes {
                return;
            }
            l.failed
        };
        self.buffers.write().unwrap_or_else(|e| e.into_inner()).remove(&b.block.at);
        self.reading.fetch_sub(1, Relaxed);
        if failed {
            self.counts.failed.fetch_add(1, Relaxed);
            self.odd("a read that failed", || format!("{} bytes at {:#x} of {:#x}", b.bytes, b.offset, b.handle));
        }
        let (layout, shift, tex, new, plain) = {
            let mut books = self.books();
            let Some(r) = books.get(b.handle) else { return };
            let front = r.changes.front().map(|c| c.id);
            let (cpu_read, shifted, kind, key, held) = (r.cpu_read, r.shifted, r.kind, r.key, r.latest.as_ref().map(|t| t.held));
            let Some(c) = r.changes.iter_mut().find(|c| Some(c.id) == b.change) else { return };
            c.since.get_or_insert_with(Instant::now);
            match (r.layout.clone(), c.tex.clone()) {
                (Some(l), Some(tex)) if !failed => {
                    let shift = (shifted && c.first > 0).then_some((key, c.first));
                    // A read of the whole texture for a few new levels: it also brings those an earlier change should have, if that came to nothing or may.
                    let all = b.offset == 0 && b.bytes as u64 >= l.size && kind == Kind::InPlace && !shifted && !tiles::volume(&l);
                    let more = all && c.new.0 < c.new.1 && c.new.1 < l.desc.mips && (held.is_none_or(|h| h > c.new.1) || front != Some(c.id));
                    let new = if more { (c.first, l.desc.mips) } else { c.new };
                    (l, shift, tex, new, cpu_read)
                }
                _ => {
                    // (There is nothing to lay out: the change goes on without it.)
                    c.open -= 1;
                    return self.advance(&mut books, b.handle);
                }
            }
        };
        // A cube can have many separate reads of the same shifted layout. No tile math under the handle lock.
        let image = shift.and_then(|(key, first)| self.layout_at(&key, first).map(|l| (l, first)));
        let began = Instant::now();
        // SAFETY: every byte of it is there, and nobody writes to it any more: requests that brought them are over.
        let bytes = unsafe { std::slice::from_raw_parts(b.block.at as *const u8, b.bytes) };
        let read = match &image {
            Some((l, shift)) => Read { bytes, offset: b.offset, image: l, shift: *shift },
            None => Read { bytes, offset: b.offset, image: &layout, shift: 0 },
        };
        let (pieces, partly) = read_pieces(&read, new, files_opt());
        if partly {
            self.odd("a read with levels cut in two", || format!("{} bytes at {:#x} of {:#x} for {new:?} of {:?}, slices of {:#x}", b.bytes, b.offset, b.handle, layout.desc, layout.slice_size));
        }
        let laid = if pieces.is_empty() { None } else { self.card.lay(&tex, &read, &pieces) };
        let slices: Vec<(u32, Vec<u8>)> = if plain { pieces.iter().filter(|p| p.0 == 0).filter_map(|&p| Some((p.1, plain_rows(&read, p)?))).collect() } else { Vec::new() };
        self.counts.laid.fetch_add(b.bytes as u64, Relaxed);
        self.counts.laying.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        let mut books = self.books();
        let Some(r) = books.get(b.handle) else { return };
        r.plain.extend(slices);
        if plain && r.image.is_none() && r.plain.len() as u32 >= tiles::slices(&layout) {
            let slices = std::mem::take(&mut r.plain);
            if files_opt2() {
                drop(books);
                let image = picture(&layout, 0, joined(slices));
                books = self.books();
                let Some(r) = books.get(b.handle) else { return };
                r.image.get_or_insert(image);
            } else {
                r.image = Some(picture(&layout, 0, slices.into_values().flatten().collect()));
            }
        }
        let Some(r) = books.get(b.handle) else { return };
        let Some(c) = r.changes.iter_mut().find(|c| Some(c.id) == b.change) else { return };
        if let Some((upload, done)) = laid {
            c.uploads.push(upload);
            c.laid(new, tiles::slices(&layout), done, files_opt());
        }
        if new.1 > c.new.1 && c.covers(new, tiles::slices(&layout)) {
            c.new = new;
        }
        c.open -= 1;
        self.advance(&mut books, b.handle);
    }

    /// Lays a loaded texture out and sends it to the card.
    fn load(&self, handle: u64, tex: &Arc<Tex>, layout: &Arc<Layout>, bytes: &[u8]) {
        let began = Instant::now();
        let read = Read { bytes, offset: 0, image: layout, shift: 0 };
        let (pieces, partly) = read_pieces(&read, (0, layout.desc.mips), files_opt());
        let (mut uploads, done) = match (!pieces.is_empty()).then(|| self.card.lay(tex, &read, &pieces)).flatten() {
            Some((upload, done)) => (vec![upload], done),
            None => (Vec::new(), Vec::new()),
        };
        let missing = missing_pieces(layout, &done, files_opt());
        if partly || !missing.is_empty() {
            self.odd("a loaded texture whose bytes are not all there", || format!("{handle:#x}: {} bytes of {:?} ({}), {} pieces missing", bytes.len(), layout.desc, layout.size, missing.len()));
            self.counts.patched.fetch_add(1, Relaxed);
            uploads.extend(self.card.blank(tex, layout, &missing));
        }
        self.counts.laid.fetch_add(bytes.len() as u64, Relaxed);
        self.counts.laying.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        self.card.send(Job { alias: false, whole: missing.is_empty() && !partly, handle, into: tex.clone(), uploads, kept: None, since: began });
    }

    // ---- The title's own memory.

    /// The handle of the texture of this description in memory of the title's own. (Nobody asked for it before: what lies there is on its way now.)
    pub(crate) fn plain(&self, address: u64, desc: &[u32; 14]) -> Option<u64> {
        let key = tiles::key(desc);
        let layout = self.layout(&key).filter(|_| address != 0)?;
        let mut books = self.books();
        let handle = match books.plain.get(&(address, key)) {
            Some(&handle) => handle,
            None => {
                let mut r = Record::new(key, Some(layout), Kind::Whole);
                r.own = Some(Plain { address, sum: None, seen: None, begun: false, again: false, left: true, alone: None });
                let handle = books.insert(r)?;
                books.plain.insert((address, key), handle);
                handle
            }
        };
        let r = books.get(handle)?;
        let p = r.own.as_mut()?;
        p.alone = None;
        if std::mem::take(&mut p.left) {
            self.read_again(handle, r);
        }
        Some(handle)
    }

    /// The same if somebody asked for it before.
    pub(crate) fn known(&self, address: u64, desc: &[u32; 14]) -> Option<u64> {
        self.books().plain.get(&(address, tiles::key(desc))).copied()
    }

    /// What lies in the title's memory now is on its way to the card: at once, or behind the one that is.
    fn read_again(&self, handle: u64, r: &mut Record) {
        let (Some(p), Some(layout)) = (&mut r.own, &r.layout) else { return };
        p.again = r.flying > 0 && p.begun;
        if r.flying > 0 {
            return;
        }
        (r.flying, p.begun) = (1, false);
        let eager = (!files_opt()).then(|| Tex::new(&self.card, &r.key, layout, 0));
        let load = Load { handle, layout: layout.clone(), bytes: Bytes::At(p.address, eager) };
        lock(&self.loads.0).push_back(load);
        self.loads.1.notify_one();
    }

    /// Lays out what lies in the title's memory, if it is not what is shown already.
    fn load_plain(&self, l: &Load, address: u64, eager: Option<&Arc<Tex>>) {
        self.counts.plain.fetch_add(1, Relaxed);
        if let Some(p) = self.books().get(l.handle).and_then(|r| r.own.as_mut()) {
            p.begun = true;
        }
        with_copy(address, l.layout.size as usize, |copy| {
            let new = {
                let mut books = self.books();
                let Some(r) = books.get(l.handle) else { return };
                let Some(p) = r.own.as_mut() else { return };
                p.seen = None;
                match copy {
                    Some((sum, _)) if p.sum.replace(sum) != Some(sum) => Some(r.key),
                    _ => None,
                }
            };
            match (copy, new) {
                (Some((_, bytes)), Some(key)) => {
                    // Construct Tex outside Books, and skip it entirely for unchanged memory.
                    match eager {
                        Some(tex) => self.load(l.handle, tex, &l.layout, bytes),
                        None => self.load(l.handle, &Tex::new(&self.card, &key, &l.layout, 0), &l.layout, bytes),
                    }
                }
                (Some(_), None) => {
                    self.counts.same.fetch_add(1, Relaxed);
                    self.finish(l.handle, Arrival::Unchanged);
                }
                (None, _) => {
                    self.odd("a texture in memory that is not there", || format!("{address:#x}: {:?}", l.layout.desc));
                    self.finish(l.handle, Arrival::Unchanged);
                }
            }
        });
    }

    /// Looks after the textures in the title's memory, a part of them at a time. Those no slot shows any more are forgotten. The memory of the others is
    /// compared with what they were made from: a write the title said nothing of is found so. (Twice the same, or it is being written.)
    fn look_over(&self) {
        let who = self.tell.get().and_then(Weak::upgrade);
        let now = self.frame.load(Relaxed);
        let mut looks = Vec::new();
        let mut gone = Vec::new();
        {
            let mut round = lock(&self.round);
            let mut books = self.books();
            let all: Vec<u64> = books.plain.values().copied().collect();
            let (mut bytes, first) = (0, round.1);
            for n in 0..all.len() {
                let handle = all[(first + n) % all.len()];
                let Some(r) = books.get(handle) else { continue };
                if let Some(who) = &who {
                    r.slots.retain(|&slot, &mut (turn, _)| who.there(slot, turn));
                }
                let (Some(p), Some(layout)) = (&mut r.own, &r.layout) else { continue };
                if r.slots.is_empty() {
                    if now >= *p.alone.get_or_insert(now) + ALONE && r.flying == 0 {
                        self.counts.alone.fetch_add(1, Relaxed);
                        gone.extend(books.remove(handle, now));
                    }
                    continue;
                }
                p.alone = None;
                if r.flying == 0 && !p.left && (looks.is_empty() || bytes + layout.size <= ROUND_BYTES) {
                    bytes += layout.size;
                    looks.push((handle, p.address, layout.size as usize));
                    round.1 = (first + n + 1) % all.len();
                }
            }
            round.0 = Instant::now();
        }
        drop(gone);
        for (handle, address, bytes) in looks {
            let Some(sum) = with_copy(address, bytes, |copy| copy.map(|c| c.0)) else { continue };
            let mut books = self.books();
            let Some(r) = books.get(handle).filter(|r| r.flying == 0) else { continue };
            let Some(p) = r.own.as_mut() else { continue };
            if p.sum == Some(sum) {
                p.seen = None;
            } else if p.seen.replace(sum) == Some(sum) {
                self.counts.unsaid.fetch_add(1, Relaxed);
                let what = format!("{address:#x}: {:?}", r.layout.as_ref().map(|l| l.desc));
                self.read_again(handle, r);
                drop(books);
                self.odd("a texture in memory the title wrote without a word", || what);
            }
        }
    }

    // ---- The card's end.

    fn done(&self, what: Done) {
        match what {
            Done::Filled(job) => self.publish(job),
            Done::Rejected(job) => self.finish(job.handle, Arrival::Rejected { tex: &job.into, producer: !job.alias }),
            Done::Moved(tex) => self.moved(&tex),
        }
    }

    /// A texture lies elsewhere from now on: the slots that show it are written anew. (Lists that read them have the other place until they have run.)
    fn moved(&self, tex: &Arc<Tex>) {
        let handles = lock(&tex.by).clone();
        for handle in handles {
            let told = self.books().get(handle).filter(|r| r.shown.as_ref().is_some_and(|t| Arc::ptr_eq(t, tex))).map_or(Vec::new(), |r| r.asks());
            self.tell(handle, told);
        }
    }

    /// Slots that show a handle are to look what there is to show now.
    fn tell(&self, handle: u64, slots: Vec<Ask>) {
        if let Some(who) = self.tell.get().and_then(Weak::upgrade) {
            for (slot, turn, words) in slots {
                who.arrived(slot, turn, &|| self.seen(handle, words.as_ref()));
            }
        }
    }

    /// The card is through with a texture: every slot that shows its handle shows it.
    fn publish(&self, job: Job) {
        let Job { handle, into: tex, uploads, kept, since, whole, .. } = job;
        let over = files_opt2().then_some((uploads, kept));
        let late = late_files();
        if !late.is_zero() {
            std::thread::sleep(late.saturating_sub(since.elapsed()));
        }
        self.finish(handle, Arrival::Filled(&tex, whole));
        drop(over);
        let (c, way) = (&self.counts, since.elapsed().as_micros() as u64);
        c.shown.fetch_add(1, Relaxed);
        c.way.fetch_add(way, Relaxed);
        c.way_most.fetch_max(way, Relaxed);
    }

    /// What was on its way to a handle is there, or came to nothing.
    fn finish(&self, handle: u64, arrival: Arrival<'_>) {
        let mut _before = None;
        let told = {
            let mut books = self.books();
            if let Arrival::Filled(tex, _) = arrival {
                // (Those that show something else by now are forgotten from time to time.)
                let mut by = lock(&tex.by);
                if by.len() >= 16 && by.len().is_power_of_two() {
                    by.retain(|&h| books.get(h).is_some_and(|r| r.shown.as_ref().is_some_and(|t| Arc::ptr_eq(t, tex))));
                }
                if !by.contains(&handle) {
                    by.push(handle);
                }
            }
            let Books { all, store, .. } = &mut *books;
            if let Arrival::Rejected { tex, producer: true } = arrival {
                // Also evict a producer whose original handle was released.
                store.invalidate(tex);
            }
            record(all, handle).map_or(Vec::new(), |r| {
                r.flying -= 1;
                r.came = r.came.wrapping_add(1);
                match arrival {
                    Arrival::Filled(tex, whole) => {
                        _before = std::mem::replace(&mut r.shown, Some(tex.clone()));
                        r.shown_whole = whole;
                        r.last_touch = self.frame.load(Relaxed);
                    }
                    Arrival::Rejected { tex, .. } => {
                        if r.latest.as_ref().is_some_and(|latest| Arc::ptr_eq(latest, tex)) {
                            if let Some(name) = r.name.take() {
                                store.leave(name, tex);
                            }
                            r.latest = r.shown.clone();
                            r.whole = r.shown_whole;
                        }
                        if let Some(plain) = &mut r.own {
                            plain.sum = None;
                            plain.seen = None;
                        }
                    }
                    Arrival::Unchanged => {}
                }
                if r.own.as_ref().is_some_and(|p| p.again) {
                    self.read_again(handle, r);
                }
                // (A slot whose handle never had anything keeps what it showed before.)
                if r.shown.is_some() || r.own.is_some() { r.asks() } else { Vec::new() }
            })
        };
        drop(_before);
        self.tell(handle, told);
        *lock(&self.done.0) += 1;
        self.done.1.notify_all();
    }

    /// Sends textures to the card and shows them when they are there, until the process ends.
    pub(crate) fn work(&self) {
        if copy_pipeline_on() {
            self.ranks.join();
        }
        let mut worker = Worker::default();
        loop {
            if worker.turn(&self.card, &mut |d| self.done(d)) {
                self.trim();
            }
            worker.wait(&self.card);
        }
    }

    /// The next one that waits for a thread to lay it out is through when this returns.
    #[cfg(test)]
    pub(crate) fn once(&self) {
        let next = lock(&self.loads.0).pop_front();
        if let Some(l) = next {
            self.lay(&l);
        }
        let mut worker = Worker::default();
        loop {
            worker.turn(&self.card, &mut |d| self.done(d));
            if worker.idle(&self.card) {
                break;
            }
            worker.wait(&self.card);
        }
    }

    /// Everything that was asked for is done when this returns.
    #[cfg(test)]
    pub(crate) fn settle(&self) {
        loop {
            let Some(l) = lock(&self.loads.0).pop_front() else { break };
            self.lay(&l);
        }
        let mut worker = Worker::default();
        loop {
            worker.turn(&self.card, &mut |d| self.done(d));
            if worker.idle(&self.card) {
                break;
            }
            worker.wait(&self.card);
        }
        // (One that was written while it was on its way comes again.)
        if !lock(&self.loads.0).is_empty() {
            self.settle();
        }
    }

    fn lay(&self, l: &Load) {
        match &l.bytes {
            Bytes::Kept(bytes, tex) => {
                self.load(l.handle, tex, &l.layout, bytes);
                self.staged.fetch_sub(bytes.len(), Relaxed);
            }
            Bytes::At(address, eager) => self.load_plain(l, *address, eager.as_ref()),
        }
    }

    /// Lays loaded textures and those in the title's memory out, and looks after the latter, until the process ends.
    pub(crate) fn work_loads(&self) {
        if copy_pipeline_on() {
            self.ranks.join();
        }
        loop {
            let load = {
                let mut all = lock(&self.loads.0);
                loop {
                    match all.pop_front() {
                        Some(l) => break Some(l),
                        // (One at a time is enough for that.)
                        None if self.round.try_lock().is_ok_and(|r| r.0.elapsed() >= ROUND) => break None,
                        None => all = self.loads.1.wait_timeout(all, ROUND).unwrap_or_else(|e| e.into_inner()).0,
                    }
                }
            };
            match load {
                Some(l) => self.lay(&l),
                None => self.look_over(),
            }
        }
    }

    /// Wave D3.2 / D3.1: GPU-only smart mip-0 pressure shedder (`0` disk I/O, `0` CPU decode, strictly upholding all
    /// 5 Anti-Black-Texture Invariants: zero permanent failure latch, never below `mip-1..N`, SRV swaps only
    /// after GPU copy fence completes, immediate `FRAMES = 6` old `mip-0` retirement, exact `first = 1` view words).
    ///
    /// Performs `Tex::new()` (`CreatePlacedResource`) strictly OUTSIDE `self.books()` so recording threads calling
    /// `Files::view()` never stall behind heap allocation, and protects bound handles when `allow_bound == false`
    /// (pre-cliff `5,856..5,920 MiB`) plus handles promoted to `mip-0` within `600 f` or shed within `300 f`.
    fn shed_mip0_under_pressure(&self, now: u64, max_count: usize, max_bytes: u64, allow_bound: bool) -> (usize, u64) {
        struct Plan {
            handle: u64,
            key: Key,
            layout: Arc<Layout>,
            old: Arc<Tex>,
            name_1: Option<Name>,
            found: Option<Arc<Tex>>,
            mip0_bytes: u64,
        }
        // Phase 1: Select top `<= max_count` candidates under `self.books()` without allocating D3D12 resources.
        let plans: Vec<Plan> = {
            let mut books = self.books();
            let Books { all, store, .. } = &mut *books;
            let mut candidates: Vec<(bool, u64, u64, u64)> = Vec::new();
            for (idx, (generation, slot)) in all.iter().enumerate() {
                let Some(r) = slot.as_deref() else { continue };
                let bound = !r.slots.is_empty();
                if (bound && !allow_bound)
                    || r.own.is_some()
                    || r.loaded.is_some()
                    || r.cpu_read
                    || !r.changes.is_empty()
                    || r.flying > 0
                    || !r.shown_whole
                    || now.saturating_sub(r.last_touch) < MIP0_SHED_MIN_AGE_FRAMES
                    || (r.last_promoted != 0 && now.saturating_sub(r.last_promoted) < MIP0_SHED_PROMOTE_COOLDOWN_FRAMES)
                    || (r.last_shed != 0 && now.saturating_sub(r.last_shed) < MIP0_SHED_COOLDOWN_FRAMES)
                {
                    continue;
                }
                let Some(old) = r.shown.as_ref() else { continue };
                if old.base != 0 || old.held != 0 {
                    continue;
                }
                let Some(l) = r.layout.as_ref() else { continue };
                if tiles::volume(l)
                    || l.desc.mips < MIP0_SHED_MIN_MIPS
                    || l.desc.width.max(l.desc.height) < MIP0_SHED_MIN_DIM
                {
                    continue;
                }
                let mip0_bytes = Rows::of(l, 0, 1).bytes().saturating_mul(u64::from(tiles::slices(l)));
                if mip0_bytes < MIP0_SHED_MIN_MIP0_BYTES {
                    continue;
                }
                let handle = handles::handle_of(idx as u32, *generation);
                // Prioritize unbound (`slots.is_empty()`) handles first, then oldest LRU, then largest mip-0 bytes.
                candidates.push((bound, r.last_touch, mip0_bytes, handle));
            }
            if candidates.is_empty() {
                return (0, 0);
            }
            candidates.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(b.2.cmp(&a.2)));
            let mut planned = Vec::with_capacity(max_count);
            let mut planned_bytes = 0u64;
            for (_, _, mip0_bytes, handle) in candidates {
                if planned.len() >= max_count || (!planned.is_empty() && planned_bytes.saturating_add(mip0_bytes) > max_bytes) {
                    break;
                }
                let Some(r) = record(all, handle) else { continue };
                let (Some(old), Some(layout)) = (r.shown.clone(), r.layout.clone()) else { continue };
                let name_1 = r.content.map(|c| Name { path: c.path, index: c.index, first: 1 });
                let found = name_1.and_then(|n| store.find(n, &r.key));
                planned.push(Plan { handle, key: r.key, layout, old, name_1, found, mip0_bytes });
                planned_bytes = planned_bytes.saturating_add(mip0_bytes);
            }
            planned
        };
        if plans.is_empty() {
            return (0, 0);
        }

        // Phase 2: Perform D3D12 `Tex::new()` (`CreatePlacedResource`) strictly OFF-LOCK.
        let mut prepared: Vec<(Plan, Arc<Tex>, Option<(Arc<Tex>, Vec<(u32, u32)>)>)> = Vec::with_capacity(plans.len());
        let mut orphan_found: Vec<(Name, Arc<Tex>)> = Vec::new();
        for plan in plans {
            let tex = plan.found.clone().unwrap_or_else(|| Tex::new(&self.card, &plan.key, &plan.layout, 1));
            // Invariant #2 & #5: skip if block alignment forced `base == 0` (would not save mip-0 VRAM).
            if tex.base != 1 || tex.held != 1 {
                if let (Some(n), Some(t)) = (plan.name_1, plan.found) {
                    orphan_found.push((n, t));
                }
                continue;
            }
            let kept = if plan.found.is_some() {
                None
            } else {
                let slices = tiles::slices(&plan.layout);
                let expected = (plan.layout.desc.mips - 1) as usize * slices as usize;
                let mut parts = Vec::with_capacity(expected);
                let mut complete = true;
                'levels: for level in 1..plan.layout.desc.mips {
                    for slice in 0..slices {
                        match Card::common(&plan.old, &tex, level, slice) {
                            Some(p) => parts.push(p),
                            None => {
                                complete = false;
                                break 'levels;
                            }
                        }
                    }
                }
                if !complete || parts.is_empty() {
                    continue;
                }
                Some((plan.old.clone(), parts))
            };
            prepared.push((plan, tex, kept));
        }

        // Phase 3: Re-verify state under `self.books()` and commit GPU copy jobs.
        let (mut shed_count, mut shed_bytes) = (0usize, 0u64);
        let mut jobs: Vec<Job> = Vec::with_capacity(prepared.len());
        {
            let mut books = self.books();
            let Books { all, store, .. } = &mut *books;
            for (n, t) in orphan_found {
                store.leave(n, &t);
            }
            for (plan, tex, kept) in prepared {
                let still_eligible = record(all, plan.handle).is_some_and(|r| {
                    r.own.is_none()
                        && r.loaded.is_none()
                        && !r.cpu_read
                        && r.changes.is_empty()
                        && r.flying == 0
                        && r.shown_whole
                        && (allow_bound || r.slots.is_empty())
                        && r.shown.as_ref().is_some_and(|s| Arc::ptr_eq(s, &plan.old))
                });
                if !still_eligible {
                    if let (Some(n), Some(t)) = (plan.name_1, plan.found) {
                        store.leave(n, &t);
                    }
                    continue;
                }
                let r = record(all, plan.handle).expect("verified above");
                let new_name = if plan.found.is_some() {
                    plan.name_1
                } else {
                    plan.name_1.filter(|&n| store.enter(n, r.key, &tex))
                };
                // Drop old `mip-0` from `store` without keeping it idle in `store.kept` so freed VRAM returns immediately.
                if let (Some(old_n), Some(old_latest)) = (r.name.take(), r.latest.take()) {
                    store.leave(old_n, &old_latest);
                    if store.named.get(&old_n).is_some_and(|s| s.users == 0) {
                        store.forget(old_n);
                    }
                }
                r.flying += 1;
                r.last_touch = now;
                r.last_shed = now;
                (r.latest, r.name, r.whole) = (Some(tex.clone()), new_name, true);
                // Note: `r.target` stays untouched so engine incremental `brings()` never desyncs; `r.shown` stays
                // `old` until GPU copy fence lands (`Worker::land` -> `Files::publish`) guaranteeing zero black frames!
                jobs.push(Job {
                    alias: plan.found.is_some(),
                    whole: true,
                    handle: plan.handle,
                    into: tex,
                    uploads: Vec::new(),
                    kept,
                    since: Instant::now(),
                });
                shed_count += 1;
                shed_bytes = shed_bytes.saturating_add(plan.mip0_bytes);
            }
        }
        for job in jobs {
            self.card.send(job);
        }
        if shed_count > 0 {
            self.counts.mip0_shed.fetch_add(shed_count as u64, Relaxed);
            self.counts.mip0_shed_bytes.fetch_add(shed_bytes, Relaxed);
        }
        (shed_count, shed_bytes)
    }

    /// Returns `true` and advances the frame watermark at most once per `MIP0_SHED_INTERVAL_FRAMES` frames
    /// so `worker.turn() -> trim()` can never self-trigger a continuous copy-queue feedback loop.
    fn try_claim_mip0_shed_slot(&self, now: u64) -> bool {
        let last = self.mip0_shed_last_frame.load(Relaxed);
        if last != 0 && now < last.saturating_add(MIP0_SHED_INTERVAL_FRAMES) {
            return false;
        }
        self.mip0_shed_last_frame.compare_exchange(last, now.max(1), Relaxed, Relaxed).is_ok()
    }

    /// Textures nobody shows go when the card has no room for them.
    fn trim(&self) {
        let budget = self.card.budget();
        let (files_local, spare, beside) = self.card.usage();
        let local = super::card::local_vram_snapshot();
        let was_shedding = self.mip0_shed_active.load(Relaxed);
        let now_shedding = mip0_shed_step(was_shedding, local, mip0_shed_mode());
        if now_shedding != was_shedding {
            self.mip0_shed_active.store(now_shedding, Relaxed);
            tracing::info!(
                active = now_shedding,
                used_mib = local.used >> 20,
                phys_mib = local.physical >> 20,
                "PC renderer: Wave D3.2 GPU-only mip-0 pressure shedder state changed"
            );
        }
        if now_shedding {
            let now = self.frame.load(Relaxed);
            if self.try_claim_mip0_shed_slot(now) {
                let allow_bound = local.physical != 0 && local.used >= local.physical;
                let _ = self.shed_mip0_under_pressure(now, MIP0_SHED_MAX_PER_TURN, MIP0_SHED_MAX_BYTES_PER_TURN, allow_bound);
            }
        }
        let mut retired = Vec::new();
        let mut books = self.books();
        let before = books.store.kept_bytes;
        books.store.charge_pending();
        let kept = books.store.kept_bytes;
        if kept > before {
            self.counts.charged_late.fetch_add(kept - before, Relaxed);
        }
        // (What nobody shows is no reason to stream less.)
        if let Some((budget, used)) = budget {
            crate::system::pool_size::card(used.saturating_sub(spare + kept), budget.saturating_sub(RESERVE));
        }
        crate::system::pool_size::card_local(local.used, files_local, local.headroom_target, local.physical);
        let base_most = kept_most(budget, spare, kept, beside, kept_asked(), memory_v7()).min(super::promise::may_stay(kept, spare));
        let most = proactive_kept_cap(
            base_most,
            local.used,
            local.headroom_target,
            local.physical,
            crate::system::pool_size::stream_clamp_enabled(),
        );
        let gone = if stream_opt() { books.store.trim_into(most, Some(&mut retired)) } else { books.store.trim(most) };
        drop(books);
        drop(retired);
        self.counts.trimmed.fetch_add(gone, Relaxed);
    }

    // ---- Views.

    /// The view of a handle is written into a slot in this turn: what there is to show, and it is told of everything that comes.
    pub(crate) fn view(&self, handle: u64, slot: u32, turn: u32, words: Option<&[u32; 10]>) -> Seen {
        let mut books = self.books();
        let Some(r) = books.get(handle) else {
            drop(books);
            self.stale("a view", handle);
            return Seen::Nothing;
        };
        if r.slots.len() >= r.look_at {
            if let Some(who) = self.tell.get().and_then(Weak::upgrade) {
                r.slots.retain(|&s, &mut (turn, _)| who.there(s, turn));
            }
            r.look_at = (2 * r.slots.len()).max(64);
        }
        r.slots.insert(slot, (turn, words.copied()));
        r.last_touch = self.frame.load(Relaxed);
        if stream_opt() {
            return Self::snapshot(books, handle, words);
        }
        drop(books);
        self.seen(handle, words)
    }

    /// What there is to show of a handle just now with these words.
    fn seen(&self, handle: u64, words: Option<&[u32; 10]>) -> Seen {
        Self::snapshot(self.books(), handle, words)
    }

    fn snapshot(mut books: MutexGuard<'_, Books>, handle: u64, words: Option<&[u32; 10]>) -> Seen {
        let Some(r) = books.get(handle) else { return Seen::Nothing };
        let (tex, coming) = match &r.shown {
            Some(t) => (t.clone(), r.coming(words, t)),
            None if r.flying > 0 => return Seen::Coming,
            None => return Seen::Nothing,
        };
        drop(books);
        Seen::Here { what: shown(&tex, words), coming }
    }

    /// What the books say of the textures a slot shows, for the log.
    pub(crate) fn said_of(&self, slot: u32) -> String {
        let books = self.books();
        let of = books.all.iter().filter_map(|(_, r)| r.as_deref()).filter_map(|r| r.slots.get(&slot).map(|s| (r, s.0)));
        let all: Vec<String> = of
            .map(|(r, turn)| {
                let own = r.own.as_ref().map(|p| format!(", the title's own at {:#x} (again: {}, left: {})", p.address, p.again, p.left));
                let shown = r.shown.as_ref().map(|t| t.held);
                let (what, open) = (&r.key[2..10], r.changes.iter().map(|c| (c.first, c.open, c.issued)).collect::<Vec<_>>());
                format!("turn {turn}, {what:?} shown from {shown:?}, {} on their way, {} came, changes {open:?}{}", r.flying, r.came, own.unwrap_or_default())
            })
            .collect();
        if all.is_empty() { "of nobody's".into() } else { all.join("; ") }
    }

    /// What a handle shows with these words right now, for work that is about to read it: one that is on its way is waited for.
    pub(crate) fn now(&self, handle: u64, words: Option<&[u32; 10]>, limit: Duration) -> Option<FileTexture> {
        let mut first = None;
        let mut ready = || {
            let mut books = self.books();
            let Some(r) = books.get(handle) else { return true };
            let first = *first.get_or_insert(r.came);
            // (One the title writes faster than it is brought: the next may have been read before the last write, the one behind it was not.)
            let enough = r.own.is_some() && r.came.wrapping_sub(first) >= 2;
            enough || r.flying == 0 || r.shown.as_ref().is_some_and(|t| !r.coming(words, t))
        };
        if !ready() {
            let _now = self.card.hurry(handle);
            self.wait(limit, &For::Handle(handle), ready);
        }
        let tex = self.books().get(handle)?.shown.clone()?;
        shown(&tex, words)
    }

    /// While somebody keeps this, nothing of the handle's is held for a later frame ([`Card::hurry`]).
    pub(super) fn hurry(&self, handle: u64) -> super::files_card::Hurry<'_> {
        self.card.hurry(handle)
    }

    fn first(&self, who: &For) {
        let mut books = self.books();
        let mut wanted = |handle| match who {
            For::Handle(h) => *h == handle,
            For::Slot(slot) => books.get(handle).is_some_and(|record| record.slots.contains_key(slot)),
        };
        {
            let mut loads = lock(&self.loads.0);
            if let Some(load) = loads.iter().position(|l| wanted(l.handle)).and_then(|n| loads.remove(n)) {
                loads.push_front(load);
            }
        }
        self.card.first(wanted);
    }

    /// Wait for either publication or the caller's original timeout.
    pub(crate) fn wait(&self, limit: Duration, who: &For, mut so: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + limit;
        if copy_pipeline_on() {
            let ready = so();
            if ready || limit.is_zero() {
                return ready;
            }
            let _waits = self.card.waits();
            let _lent = self.ranks.lend();
            let interval = Duration::from_millis(1);
            let mut looked = None::<Instant>;
            loop {
                // Queue promotion takes the books lock. Keep it outside the
                // publication lock, which the reporter needs to wake readers.
                if looked.is_none_or(|last| last.elapsed() >= interval) {
                    self.first(who);
                    looked = Some(Instant::now());
                }
                let done = lock(&self.done.0);
                if so() {
                    return true;
                }
                let left = end.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return false;
                }
                let result = self.done.1.wait_timeout(done, left.min(interval));
                drop(result.unwrap_or_else(|e| e.into_inner()));
            }
        }
        let mut done = lock(&self.done.0);
        loop {
            if so() {
                return true;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            done = self.done.1.wait_timeout(done, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    pub(crate) fn frame(&self) {
        self.card.begins();
        crate::system::pool_frame();
        let now = self.frame.fetch_add(1, Relaxed) + 1;
        // (Most frames nothing leaves: those need not wait for whoever has the handles.)
        if files_opt2() && now < self.first_left.load(Relaxed).saturating_add(FRAMES) {
            return;
        }
        let gone = {
            let mut books = self.books();
            let due = books.leaving.due(now);
            books.left();
            due
        };
        if let Some(gone) = gone
            && let Some(who) = self.tell.get().and_then(Weak::upgrade)
        {
            gone.flatten().for_each(|(slot, turn)| who.left(slot, turn));
        }
    }

    /// A loaded texture nothing of the title's names any more goes. What it had is given back, for the caller to let go of without the lock.
    #[must_use]
    fn unnamed(&self, books: &mut Books, handle: u64) -> Option<Box<Record>> {
        let over = books.get(handle).and_then(|r| r.loaded.as_ref()).is_some_and(|l| l.told && !l.named && l.objects == 0);
        if !over {
            return None;
        }
        self.counts.released.fetch_add(1, Relaxed);
        books.remove(handle, self.frame.load(Relaxed))
    }

    pub(crate) fn line(&self) -> String {
        let c = &self.counts;
        let n = |v: &AtomicU64| v.load(Relaxed);
        let (there, slots, flying, open, kept, kept_bytes, plain) = {
            let b = self.books();
            let all = b.all.iter().filter_map(|(_, r)| r.as_ref());
            let (there, slots, flying, open) = all.fold((0, 0, 0, 0), |(t, s, f, o), r| (t + 1, s + r.slots.len(), f + r.flying, o + r.changes.len()));
            (there, slots, flying, open, b.store.kept.len(), b.store.kept_bytes, b.plain.len())
        };
        let odd: Vec<String> = lock(&self.odd).iter().map(|(k, n)| format!("{k} ({n})")).collect();
        let shown = n(&c.shown).max(1);
        format!(
            "files: {there} handles in {slots} slots ({} whole, {} that grow, {} loaded so far; {} given up), {} times finer, {} coarser, {open} changes open, {flying} on their way; \
             {} reads with {} MiB ({} failed), {} answered from the card ({} MiB not read); {} MiB laid out in {:.0} ms; {} shown, {:.2} ms after their first bytes, {:.0} at the most; \
             {} came to nothing, {} patched; {kept} kept with {} MiB, {} let go; mip0_shed={} ({} MiB); the processor looked into {}, took {} beginnings; {} objects; {} stale; in the title's own memory {plain}: written {} times, and {} without a word; {} read, {} the same as before, {} \
             forgotten; {}{}",
            n(&c.whole),
            n(&c.in_place),
            n(&c.loaded),
            n(&c.released),
            n(&c.grown),
            n(&c.shrunk),
            n(&c.reads),
            n(&c.read) >> 20,
            n(&c.failed),
            n(&c.found),
            n(&c.saved) >> 20,
            n(&c.laid) >> 20,
            n(&c.laying) as f64 / 1000.0,
            n(&c.shown),
            n(&c.way) as f64 / 1000.0 / shown as f64,
            n(&c.way_most) as f64 / 1000.0,
            n(&c.refused),
            n(&c.patched),
            kept_bytes >> 20,
            n(&c.trimmed),
            n(&c.mip0_shed),
            n(&c.mip0_shed_bytes) >> 20,
            n(&c.images),
            n(&c.starts),
            n(&c.objects),
            n(&c.stale),
            n(&c.written),
            n(&c.unsaid),
            n(&c.plain),
            n(&c.same),
            n(&c.alone),
            self.card.line(),
            if odd.is_empty() { String::new() } else { format!("; odd: {}", odd.join(", ")) },
        )
    }
}

/// A piece's rows without gaps.
fn plain_rows(read: &Read<'_>, piece: (u32, u32)) -> Option<Vec<u8>> {
    let r = Rows::of(read.image, piece.0 - read.shift, 1);
    let mut to = vec![0; r.bytes() as usize];
    read.lay(&[piece], &[(0, r)], &mut to)[0].then_some(to)
}

/// The slices' rows, one behind the other.
fn joined(slices: BTreeMap<u32, Vec<u8>>) -> Vec<u8> {
    let mut all: Vec<Vec<u8>> = slices.into_values().collect();
    if all.len() == 1 { all.remove(0) } else { all.concat() }
}

/// A level's rows, slice after slice, as the title's readers get them.
fn picture(l: &Layout, level: u32, bytes: Vec<u8>) -> CpuImage {
    let r = Rows::of(l, level, 1);
    let of = |n: u32| (n >> level).max(1);
    let depth = if tiles::volume(l) { of(l.desc.depth) } else { tiles::slices(l) };
    CpuImage { bytes: bytes.into(), width: of(l.desc.width), height: of(l.desc.height), depth, row_bytes: r.row, rows: r.rows }
}

/// What the functions in place of the engine's streaming ask ([`super::handles`], which says what each is for).
impl Files {
    pub(super) fn hand_out(&self, range: &Range) -> u64 {
        match range.kind {
            Kind::Whole => &self.counts.whole,
            Kind::InPlace => &self.counts.in_place,
        }
        .fetch_add(1, Relaxed);
        let key = tiles::key(&range.desc);
        let mut r = Record::new(key, self.layout(&key), range.kind);
        (r.cpu_read, r.shifted, r.content) = (range.cpu_read, range.shifted, range.content);
        r.last_touch = self.frame.load(Relaxed);
        // Most ranges have only one change in flight. Allocate its slot before taking the handle lock.
        if files_opt() {
            r.changes = VecDeque::with_capacity(1);
        }
        let new = (range.first, r.mips().max(range.first));
        let mut books = self.books();
        self.open(&mut books.store, &mut r, range.first, new);
        books.insert(r).unwrap_or(HANDLE)
    }

    pub(super) fn set_levels(&self, handle: u64, first: u32) {
        let mut books = self.books();
        let Books { all, store, .. } = &mut *books;
        let Some(r) = record(all, handle).filter(|r| r.loaded.is_none()) else {
            drop(books);
            return self.stale("levels", handle);
        };
        let now = self.frame.load(Relaxed);
        if first < r.target {
            self.counts.grown.fetch_add(1, Relaxed);
            if first == 0 {
                r.last_promoted = now.max(1);
            }
        } else {
            self.counts.shrunk.fetch_add(1, Relaxed);
        }
        r.last_touch = now;
        let new = r.brings(first);
        self.open(store, r, first, new);
    }

    pub(super) fn wants_reads(&self, handle: u64) -> bool {
        self.books().get(handle).and_then(|r| r.changes.back()).is_none_or(|c| c.issued || !c.found)
    }

    pub(super) fn not_read(&self, bytes: u64) {
        self.counts.saved.fetch_add(bytes, Relaxed);
    }

    pub(super) fn read_into(&self, handle: u64, offset: u64, bytes: u64) -> *mut u8 {
        self.counts.reads.fetch_add(1, Relaxed);
        self.counts.read.fetch_add(bytes, Relaxed);
        let block = self.blocks.take(bytes as usize);
        let at = block.at;
        let change = {
            let mut books = self.books();
            let open = books.get(handle).and_then(|r| r.changes.back_mut()).filter(|c| !c.issued && !c.found);
            open.map(|c| {
                c.open += 1;
                c.id
            })
        };
        if change.is_none() {
            self.stale("a read", handle);
        }
        let b = Arc::new(Buffer { block, bytes: bytes as usize, handle, change, offset, landed: Mutex::default() });
        self.buffers.write().unwrap_or_else(|e| e.into_inner()).insert(at, b);
        self.reading.fetch_add(1, Relaxed);
        at as *mut u8
    }

    pub(super) fn issued(&self, handle: u64) {
        let mut books = self.books();
        match books.get(handle).and_then(|r| r.changes.iter_mut().rev().find(|c| !c.issued)) {
            Some(c) => c.issued = true,
            None => {
                drop(books);
                return self.stale("the end of its reads", handle);
            }
        }
        self.advance(&mut books, handle);
    }

    pub(super) fn reads_pending(&self, handle: u64) -> bool {
        self.books().get(handle).is_some_and(|r| r.changes.iter().any(|c| c.open > 0))
    }

    pub(super) fn release(&self, handle: u64) {
        let gone = self.books().remove(handle, self.frame.load(Relaxed));
        match gone {
            Some(r) => {
                self.counts.released.fetch_add(1, Relaxed);
                if r.changes.iter().any(|c| c.open > 0) {
                    self.odd("given up with reads on their way", || format!("{handle:#x}"));
                }
            }
            None => self.stale("the end", handle),
        }
    }

    pub(super) fn cpu_image(&self, handle: u64) -> Option<CpuImage> {
        self.books().get(handle)?.image.clone()
    }

    pub(super) fn hand_out_loaded(&self, l: &Loaded) -> u64 {
        self.counts.loaded.fetch_add(1, Relaxed);
        let key = tiles::key(&l.desc);
        let layout = self.layout(&key);
        let bytes: &[u8] = if l.memory == 0 || l.size == 0 {
            &[]
        } else {
            // SAFETY: the title has read all of the texture before it puts it in its place.
            unsafe { std::slice::from_raw_parts(l.memory as *const u8, l.size as usize) }
        };
        let tex = layout.as_ref().filter(|_| !bytes.is_empty()).map(|l| Tex::new(&self.card, &key, l, 0));
        let mut r = Record::new(key, layout.clone(), Kind::Whole);
        (r.latest, r.whole, r.flying) = (tex.clone(), true, u32::from(tex.is_some()));
        r.loaded = Some(Loading { named: false, told: false, objects: 0, start: bytes[..l.row_prefix_len.min(bytes.len())].into() });
        let Some(handle) = self.books().insert(r) else { return HANDLE };
        let (Some(tex), Some(layout)) = (tex, layout) else {
            self.odd("a loaded texture with nothing to show", || format!("{} bytes of {key:x?}", l.size));
            return handle;
        };
        // (Its memory may go as soon as it is in its place: what waits is a copy.)
        if self.staged.fetch_add(bytes.len(), Relaxed) + bytes.len() <= STAGED {
            let held = (!stream_opt()).then(|| lock(&self.loads.0));
            let load = Load { handle, layout, bytes: Bytes::Kept(bytes.to_vec(), tex) };
            held.unwrap_or_else(|| lock(&self.loads.0)).push_back(load);
            self.loads.1.notify_one();
        } else {
            self.staged.fetch_sub(bytes.len(), Relaxed);
            self.load(handle, &tex, &layout, bytes);
        }
        handle
    }

    pub(super) fn is_loaded(&self, handle: u64) -> bool {
        self.books().get(handle).is_some_and(|r| r.loaded.is_some())
    }

    pub(super) fn field_names(&self, handle: u64, names: bool) {
        let mut books = self.books();
        if let Some(l) = books.get(handle).and_then(|r| r.loaded.as_mut()) {
            (l.named, l.told) = (names, true);
            let gone = self.unnamed(&mut books, handle);
            drop(books);
            drop(gone);
        }
    }

    pub(super) fn level_image(&self, handle: u64, level: u32) -> Option<CpuImage> {
        self.counts.images.fetch_add(1, Relaxed);
        {
            let _now = self.card.hurry(handle);
            self.wait(LOOK, &For::Handle(handle), || self.books().get(handle).is_none_or(|r| r.flying == 0));
        }
        let (tex, layout) = {
            let mut books = self.books();
            // (One with an object may be another by now: the title draws and copies into those.)
            let r = books.get(handle).filter(|r| r.loaded.as_ref().is_some_and(|l| l.objects == 0))?;
            (r.shown.clone()?, r.layout.clone()?)
        };
        Some(picture(&layout, level, self.card.read(&tex, &layout, level)?))
    }

    pub(super) fn memory_start(&self, handle: u64, bytes: usize) -> Result<Arc<[u8]>, String> {
        self.counts.starts.fetch_add(1, Relaxed);
        let mut books = self.books();
        let l = books.get(handle).and_then(|r| r.loaded.as_ref()).ok_or("no loaded texture")?;
        // (All that the title can reach of a texture this wide, or all there is.)
        if l.start.is_empty() && bytes > 0 { Err("nothing of its bytes is kept".into()) } else { Ok(l.start.clone()) }
    }

}

/// What the engine's objects of textures say ([`super::resources`]).
impl Files {
    /// It asks for one with a handle in the address's place, and describes the texture.
    pub(super) fn object_asked(&self, handle: u64, desc: &[u32; 14]) -> Asked {
        let mut books = self.books();
        let Some(r) = books.get(handle) else {
            drop(books);
            self.stale("an object", handle);
            return Asked::Nothing;
        };
        let Some(l) = r.loaded.as_mut() else { return Asked::Nothing };
        // (Whatever is in its gaps says nothing. How it lies in memory is left out where the title's own function made the description.)
        let same = (0..desc.len()).all(|i| matches!(i, 1 | 13) || desc[i] == r.key[i] || i == 11 && desc[i] == 0);
        if r.latest.is_none() || !same {
            self.odd("an object that is not like its texture", || format!("{handle:#x}: {desc:x?}, not {:x?}", r.key));
            return Asked::Refused;
        }
        l.objects += 1;
        self.counts.objects.fetch_add(1, Relaxed);
        Asked::Given
    }

    /// One of a handle is gone.
    pub(super) fn object_gone(&self, handle: u64) {
        let mut books = self.books();
        if let Some(l) = books.get(handle).and_then(|r| r.loaded.as_mut()) {
            l.objects = l.objects.saturating_sub(1);
            let gone = self.unnamed(&mut books, handle);
            drop(books);
            drop(gone);
        }
    }

    /// The title made one whose memory of its own begins at `address`, or has written all it wanted into the textures there.
    pub(super) fn memory_written(&self, address: u64) {
        let mut told = Vec::new();
        self.books().for_plain(address, |handle, r| {
            let Some(p) = r.own.as_mut() else { return };
            self.counts.written.fetch_add(1, Relaxed);
            p.left = false;
            self.read_again(handle, r);
            told.extend(r.slots.iter().map(|(&slot, &(turn, _))| (handle, slot, turn)));
        });
        if let Some(who) = self.tell.get().and_then(Weak::upgrade) {
            for (handle, slot, turn) in told {
                who.awaited(slot, turn, &|| self.books().get(handle).is_some_and(|r| r.flying > 0));
            }
        }
    }

    /// One whose memory begins there is gone.
    pub(super) fn memory_left(&self, address: u64) {
        self.books().for_plain(address, |_, r| {
            if let Some(p) = r.own.as_mut() {
                p.left = true;
            }
        });
    }
}

#[cfg(test)]
#[path = "files_tests.rs"]
pub(super) mod tests;

#[cfg(test)]
mod scheduling_tests {
    use super::super::files_tiles::tests::described;
    use super::*;

    fn change(new: (u32, u32)) -> Change {
        Change {
            id: 1,
            first: new.0,
            new,
            tex: None,
            open: 1,
            issued: true,
            through: new.0,
            done: BTreeSet::new(),
            uploads: Vec::new(),
            name: None,
            found: false,
            since: None,
        }
    }

    #[test]
    fn sequential_then_gapped_arrivals_count_overlaps_once() {
        let (mut old, mut fast) = (Landed::default(), Landed::default());
        for (a, b) in [(0, 4), (0, 4), (2, 6), (6, 8), (12, 15), (20, 24), (3, 13), (10, 21), (0, 24)] {
            old.receive(a, b, false);
            fast.receive(a, b, true);
            assert_eq!(fast.bytes, old.bytes);
            if b <= 8 {
                assert!(fast.pieces.is_empty());
            }
        }
        assert_eq!(fast.pieces, old.pieces);
    }

    #[test]
    fn schedules_match_tile_coverage_and_failed_parts() {
        for (dim, slices) in [(3, 1), (3, 6), (3, 3), (4, 4)] {
            let key = described(dim, 128, 128, slices, 8, 28);
            let layout = tiles::layout(&key).unwrap();
            let bytes = vec![0; layout.size as usize];
            for shift in [0, 2] {
                let shifted = tiles::from_level(&key, shift).unwrap();
                for offset in [0, 1] {
                    let read = Read { bytes: &bytes[offset..shifted.size as usize], offset: offset as u64, image: &shifted, shift };
                    for range in [(0, 8), (1, 5), (4, 4), (6, 12), (10, 11)] {
                        let (old, partly) = read.pieces(range);
                        let (plan, cut) = read_pieces(&read, range, true);
                        assert_eq!((&*plan, cut), (&old[..], partly));
                    }
                }
            }
            let read = Read { bytes: &bytes, offset: 0, image: &layout, shift: 0 };
            let (mut done, _) = read.pieces((0, 8));
            while !done.is_empty() {
                assert_eq!(missing_pieces(&layout, &done, true), missing_pieces(&layout, &done, false));
                done.remove(done.len() / 2);
            }
            assert_eq!(missing_pieces(&layout, &[], true).len(), 8 * tiles::slices(&layout) as usize);
        }
    }

    #[test]
    fn partial_and_full_mip_promotions_in_either_order() {
        let short = (2, 4);
        let long = (2, 6);
        let pieces: Vec<_> = (2..6).flat_map(|m| (0..6).map(move |s| (m, s))).collect();
        for order in [[0, 1, 2], [1, 0, 2], [2, 1, 0]] {
            let (mut fast, mut old) = (change(short), change(short));
            let reads = [(short, &pieces[..12]), (long, &pieces[11..23]), (long, &pieces[23..])];
            for i in order {
                let (new, done) = reads[i];
                fast.laid(new, 6, done.to_vec(), true);
                old.laid(new, 6, done.to_vec(), false);
                for end in 3..=6 {
                    assert_eq!(fast.covers((2, end), 6), old.covers((2, end), 6));
                }
            }
            assert!(fast.covers(long, 6));
            fast.laid(long, 6, pieces.clone(), true);
            assert_eq!(fast.through, 6);
        }
    }

    #[test]
    fn plain_load_defers_construction_and_keeps_unchanged_pixels() {
        let Some(gpu) = super::super::testgpu::Gpu::get() else { return };
        let files = Files::new(&gpu.device).unwrap();
        let key = described(3, 64, 64, 1, 1, 28);
        let bytes = vec![7u8; tiles::layout(&key).unwrap().size as usize];
        let at = bytes.as_ptr() as u64;
        let handle = files.plain(at, &key).unwrap();
        files.settle();
        let old = files.books().get(handle).unwrap().shown.clone().unwrap();
        files.memory_written(at);
        let load = lock(&files.loads.0).pop_front().unwrap();
        assert_eq!(matches!(load.bytes, Bytes::At(_, None)), files_opt());
        files.lay(&load);
        assert_eq!(files.counts.same.load(Relaxed), 1);
        assert_eq!(files.counts.shown.load(Relaxed), 1);
        let mut books = files.books();
        let r = books.get(handle).unwrap();
        assert_eq!(r.flying, 0);
        assert!(Arc::ptr_eq(&old, r.shown.as_ref().unwrap()));
        std::hint::black_box(bytes);
    }

    #[test]
    fn wave_d293_graduated_proactive_kept_cap() {
        let base = 256u64 << 20;
        let phys = 5_920u64 << 20;
        let headroom = 5_408u64 << 20;
        // 1. >= 12 GiB GPU or kill-switch OFF leaves base_most untouched.
        assert_eq!(proactive_kept_cap(base, 15 << 30, 14 << 30, 16 << 30, true), base);
        assert_eq!(proactive_kept_cap(base, 5_800 << 20, headroom, phys, false), base);
        // 2. Under headroom_target: full base_most retained.
        assert_eq!(proactive_kept_cap(base, headroom, headroom, phys, true), base);
        // 3. Over headroom_target (5,408 MiB) but below physical - 192 MiB (5,728 MiB): soft 32 MiB anti-thrash floor.
        assert_eq!(proactive_kept_cap(base, 5_500 << 20, headroom, phys, true), KEPT_SOFT_FLOOR_PRE_CLIFF);
        assert_eq!(proactive_kept_cap(16 << 20, 5_500 << 20, headroom, phys, true), 16 << 20);
        // 4. Emergency > physical - 192 MiB (5,728 MiB): collapses to 0 MiB.
        assert_eq!(proactive_kept_cap(base, 5_729 << 20, headroom, phys, true), 0);
    }

    #[test]
    fn sum_detects_single_bit_and_length_changes_and_with_copy_avoids_zeroing() {
        let has_aes = std::arch::is_x86_feature_detected!("aes");
        for len in [0usize, 1, 7, 8, 31, 32, 33, 63, 64, 65, 127, 128, 131, 4096] {
            let mut data = vec![0u8; len];
            for (i, b) in data.iter_mut().enumerate() {
                *b = ((i * 37) ^ (i >> 3) ^ 0x5a) as u8;
            }
            let scalar = sum_scalar(&data);
            assert_eq!(scalar, sum_scalar(&data), "sum_scalar repeatable at len={len}");
            if has_aes {
                let aes = unsafe { sum_aes(&data) };
                assert_eq!(aes, unsafe { sum_aes(&data) }, "sum_aes repeatable at len={len}");
            }
        }
        let mut buf = vec![0u8; 131];
        for (i, b) in buf.iter_mut().enumerate() {
            *b = ((i * 53) + 11) as u8;
        }
        let base_scalar = sum_scalar(&buf);
        let base_aes = has_aes.then(|| unsafe { sum_aes(&buf) });
        for i in 0..buf.len() {
            for bit in 0..8 {
                buf[i] ^= 1 << bit;
                assert_ne!(sum_scalar(&buf), base_scalar, "scalar missed flip at byte={i} bit={bit}");
                if let Some(base) = base_aes {
                    assert_ne!(unsafe { sum_aes(&buf) }, base, "aes missed flip at byte={i} bit={bit}");
                }
                buf[i] ^= 1 << bit;
            }
        }
        let zero_lens = [0usize, 1, 31, 32, 63, 64, 65];
        let mut seen_scalar = BTreeSet::new();
        let mut seen_aes = BTreeSet::new();
        for len in zero_lens {
            let zeros = vec![0u8; len];
            assert!(seen_scalar.insert(sum_scalar(&zeros)), "scalar length collision at len={len}");
            if has_aes {
                assert!(seen_aes.insert(unsafe { sum_aes(&zeros) }), "aes length collision at len={len}");
            }
        }
        let make = |n: usize, seed: u8| -> Vec<u8> {
            (0..n).map(|i| seed.wrapping_add((i.wrapping_mul(31) ^ (i >> 5)) as u8)).collect()
        };
        for src in [make(64, 1), make(128 << 10, 2), make(32, 3), Vec::new()] {
            let got = with_copy(src.as_ptr() as u64, src.len(), |res| {
                let (h, bytes) = res.expect("valid read");
                assert_eq!(bytes, &src[..]);
                h
            });
            assert_eq!(got, sum(&src));
        }
        assert!(with_copy(0x1000, 4096, |res| res.is_none()), "invalid ReadProcessMemory must return None");
        let big = make(9 << 20, 7);
        let got_big = with_copy(big.as_ptr() as u64, big.len(), |res| {
            let (h, bytes) = res.expect("large read");
            assert_eq!(bytes, &big[..]);
            h
        });
        assert_eq!(got_big, sum(&big));
        assert_eq!(COPY.with_borrow(|c| c.capacity()), 0, "COPY capacity above KEEP must be released");
    }

    #[test]
    fn wave_d3_gpu_only_mip0_shedder_preserves_mip1_pixels_and_anti_black_invariants() {
        use super::super::files_tiles::tests::painted;
        use super::super::card::LocalVram;

        // 1. Wave D3.5 pre-cliff hysteresis (5,760 MiB activate -> 5,600 MiB release on 5,920 MiB 6 GB GPU):
        // MUST stay 0% active across normal healthy gameplay (5,550..5,759 MiB!), auto >6.5 GiB off, kill-switch off.
        let phys = 5_920u64 << 20;
        let snap = |used_mb: u64| LocalVram { used: used_mb << 20, dxgi_budget: 5_152 << 20, physical: phys, headroom_target: 5_570 << 20 };
        assert!(!mip0_shed_step(false, snap(5_550), Mip0ShedMode::Auto));
        assert!(!mip0_shed_step(false, snap(5_759), Mip0ShedMode::Auto));
        assert!(mip0_shed_step(false, snap(5_760), Mip0ShedMode::Auto));
        assert!(mip0_shed_step(true, snap(5_601), Mip0ShedMode::Auto));
        assert!(!mip0_shed_step(true, snap(5_600), Mip0ShedMode::Auto));
        assert!(!mip0_shed_step(false, snap(6_100), Mip0ShedMode::Off));
        assert!(!mip0_shed_step(
            false,
            LocalVram { used: 7_800 << 20, dxgi_budget: 7_200 << 20, physical: 8_192 << 20, headroom_target: 7_600 << 20 },
            Mip0ShedMode::Auto
        ));
        assert!(mip0_shed_step(
            false,
            LocalVram { used: 7_800 << 20, dxgi_budget: 7_200 << 20, physical: 8_192 << 20, headroom_target: 7_600 << 20 },
            Mip0ShedMode::Force
        ));

        // 2. Live RTX 4050 GPU verification of off-lock `Tex::new()`, rate-limit slot, bound/promote guards,
        // and all 5 Anti-Black-Texture Invariants.
        let Some(gpu) = super::super::testgpu::Gpu::get() else { return };
        let files = Files::new(&gpu.device).unwrap();
        // Frame-interval rate limiter prevents `worker.turn() -> trim()` self-triggering loop.
        assert!(files.try_claim_mip0_shed_slot(100));
        assert!(!files.try_claim_mip0_shed_slot(100));
        assert!(!files.try_claim_mip0_shed_slot(100 + MIP0_SHED_INTERVAL_FRAMES - 1));
        assert!(files.try_claim_mip0_shed_slot(100 + MIP0_SHED_INTERVAL_FRAMES));

        let key = described(3, 1024, 1024, 1, 11, 98); // 1024x1024 BC7, 11 mips (~1 MiB mip-0)
        let layout = tiles::layout(&key).unwrap();
        let (tiled, expected_mips) = painted(&layout, 42);
        let range = Range {
            desc: key,
            first: 0,
            kind: Kind::Whole,
            cpu_read: false,
            shifted: false,
            content: Some(Content { path: 7, index: 11 }),
        };
        let handle = files.hand_out(&range);
        let ptr = files.read_into(handle, 0, tiled.len() as u64);
        assert!(!ptr.is_null());
        // SAFETY: `read_into` allocated `tiled.len()` writable bytes.
        unsafe { std::ptr::copy_nonoverlapping(tiled.as_ptr(), ptr, tiled.len()) };
        let buf = files.buffers.read().unwrap().get(&(ptr as usize)).unwrap().clone();
        files.bytes_landed(&buf, 0, tiled.len(), true);
        files.issued(handle);
        files.settle();

        let (old_tex, old_bytes) = {
            let mut books = files.books();
            let r = books.get(handle).unwrap();
            let shown = r.shown.clone().unwrap();
            assert_eq!((shown.base, shown.held, r.flying), (0, 0, 0));
            let b = shown.bytes();
            (shown, b)
        };
        assert!(old_bytes >= (1 << 20), "1024x1024 BC7 full chain should occupy >= 1 MiB, got {old_bytes}");

        // Too young (< 300 frames): must NOT be shed!
        assert_eq!(files.shed_mip0_under_pressure(MIP0_SHED_MIN_AGE_FRAMES - 1, 4, 16 << 20, true), (0, 0));

        // Bound handle below physical VRAM (`allow_bound == false`): MUST NOT be shed!
        {
            let mut books = files.books();
            let r = books.get(handle).unwrap();
            r.slots.insert(1, (1, None));
            r.last_promoted = 100;
        }
        assert_eq!(files.shed_mip0_under_pressure(100 + MIP0_SHED_PROMOTE_COOLDOWN_FRAMES, 4, 16 << 20, false), (0, 0));
        // Even with `allow_bound == true`, recently promoted (< 600 frames) MUST NOT be shed!
        assert_eq!(files.shed_mip0_under_pressure(100 + MIP0_SHED_PROMOTE_COOLDOWN_FRAMES - 1, 4, 16 << 20, true), (0, 0));

        // At age >= 300 and promotion cooldown >= 600 with `allow_bound == true`: issues GPU-only mip-0 shed job.
        let reads_before = files.counts.reads.load(Relaxed);
        let laid_before = files.counts.laid.load(Relaxed);
        let shed_frame = 100 + MIP0_SHED_PROMOTE_COOLDOWN_FRAMES;
        let (shed_n, shed_b) = files.shed_mip0_under_pressure(shed_frame, 4, 16 << 20, true);
        assert_eq!(shed_n, 1);
        assert!(shed_b >= (1 << 20));
        assert_eq!((files.counts.reads.load(Relaxed), files.counts.laid.load(Relaxed)), (reads_before, laid_before));

        // Invariant #3: BEFORE GPU copy fence completes, `r.shown` MUST remain the intact `old_tex` (`mip-0..10`)!
        {
            let mut books = files.books();
            let r = books.get(handle).unwrap();
            assert_eq!(r.flying, 1);
            assert_eq!(r.last_shed, shed_frame);
            assert!(Arc::ptr_eq(r.shown.as_ref().unwrap(), &old_tex));
        }

        // Complete the GPU-to-GPU copy job & drop our local `old_tex` ref.
        files.settle();
        drop(old_tex);

        // Invariants #2, #4 & #5: `r.shown` is now `mip-1..10`, view words are exact, and GPU pixels match `painted` byte-for-byte!
        let new_tex = {
            let mut books = files.books();
            let r = books.get(handle).unwrap();
            let shown = r.shown.clone().unwrap();
            assert_eq!((shown.base, shown.held, r.flying, r.shown_whole), (1, 1, 0, true));
            assert!(shown.bytes() < old_bytes / 2, "shed texture must shrink by >50%: {} vs {}", shown.bytes(), old_bytes);
            // View asking for full mip-0..11 maps cleanly to `begin=0, count=10` of `mip-1..10` (zero out-of-bounds/black reads).
            let view = shown.view(Some(&[98, 4, 0x1688, 0, 0, 11, 0, 0, 0, 0])).expect("valid mip-1..10 SRV");
            assert_eq!((view[4], view[5]), (0, 10));
            shown
        };
        for level in 1..4u32 {
            assert_eq!(
                files.card.read(&new_tex, &layout, level).expect("read GPU mip"),
                expected_mips[&(level, 0)],
                "GPU-copied mip {level} must match original painted bytes with zero black corruption"
            );
        }
        assert_eq!(files.counts.mip0_shed.load(Relaxed), 1);
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }
}
