//! The engine's buffers: which bytes of the title's memory have a copy on the card (`docs/PC_RENDER.md`, "Memory").
//!
//! A buffer object of the engine's names bytes of the title's memory. Most are filled by the processor alone: once, when the object is
//! made, or between a lock and its unlock. The card gets a copy then, at the same address of its own space ([`Space`]). Memory in which both
//! are to see each other's writes at any time is shown to the card where it is, and nothing is ever copied. But only what was opened for that when it
//! was new ([`pieces`]). The dents of a car are such buffers in streamed memory: they get a copy when the engine has filled them ([`Buffers::filled`]).
use std::cell::Cell;
use std::collections::{BTreeSet, HashMap, hash_map};
use std::sync::atomic::{AtomicU64, Ordering::{Acquire, Relaxed, Release}};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use windows::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};

use super::dlss_inputs::says;
use super::files;
use super::rings;
use super::slow::{self, On};
use super::space::{GRANULE, Space, Wants};
use crate::system::{memory, pieces};
use crate::title::get;

/// A buffer object of the engine's as it is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seen {
    address: u64,
    len: u64,
    bind: u16,
    flags: u16,
}

/// Its bind bit for constants: the object then has a view record of its own.
const CONSTANTS: u16 = 4;
/// The memory flags that say it lies inside another object's bytes.
const INSIDE: u16 = 0x2040;

impl Seen {
    /// # Safety
    /// `object` is a buffer or a texture object of the engine's, alive for the call.
    unsafe fn at(object: usize) -> Seen {
        // SAFETY: the caller's.
        unsafe {
            let bind = get::<u16>(object + 0xe);
            let len = u64::from(get::<u32>(object + 8)) * u64::from(get::<u16>(object + 0xc) & 0xfff);
            let memory = get::<u64>(object + 0x18);
            Seen {
                address: if memory == 0 && bind & CONSTANTS == 0 { get::<u64>(object + 0x38) } else { memory },
                // (What programs read as constants, vertices or indices the engine makes a multiple of 16.)
                len: if bind & 7 != 0 { len.next_multiple_of(16) } else { len },
                bind,
                flags: get::<u16>(object + 0x10),
            }
        }
    }

    fn texture(&self) -> bool {
        self.flags & 0x1f80 == 0x980
    }

    /// The processor and the card see each other's writes in this memory.
    fn coherent(&self) -> bool {
        self.flags & 3 >= 2
    }
}

/// The two ways a buffer can keep memory alive. Both indexes live under the same lock and leave it together.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Record {
    address: u64,
    len: u64,
    shown: bool,
}

/// LARP_PC_BUF_SIMD_OPT=0 restores the locked registry walks.
fn buffer_simd_opt() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| says("LARP_PC_BUF_SIMD_OPT"))
}

/// Both hints are maintained under the owning shard lock. Neither holds a pointer to a buffer.
struct Hints {
    id: u64,
    starts: Box<[AtomicU64]>,
    retired: Box<[AtomicU64]>,
}

// Engine objects are aligned and often a fixed stride apart. Take high product bits.
fn object_hash(object: usize) -> usize {
    object.wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

impl Hints {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Relaxed),
            starts: (0..16384).map(|_| AtomicU64::new(0)).collect(),
            retired: (0..1024).map(|_| AtomicU64::new(0)).collect(),
        }
    }

    // Streaming removes objects by start, including shown objects. Fold the title's address
    // space into 1 MiB buckets. Collisions only send us through the ordinary locked search.
    fn bucket(&self, region: u64) -> &AtomicU64 {
        &self.starts[region as usize % self.starts.len()]
    }

    fn empty(&self, address: u64, len: u64) -> bool {
        let first = address >> 20;
        let last = address.saturating_add(len.saturating_sub(1)) >> 20;
        last - first < 64 && (first..=last).all(|i| self.bucket(i).load(Acquire) == 0)
    }

    fn generation(&self, object: usize) -> &AtomicU64 {
        &self.retired[object_hash(object) >> 54]
    }

    fn remove(&self, object: usize, address: u64) {
        self.generation(object).fetch_add(1, Release);
        self.bucket(address >> 20).fetch_sub(1, Release);
    }
}

#[derive(Clone, Copy)]
struct Held {
    registry: u64,
    object: usize,
    generation: u64,
    range: (u64, u64),
}

// A small ring per set keeps successive frames' objects without shared cursor traffic.
// Removal (including streaming) revokes every thread's hit before unlocking the book.
#[derive(Default)]
struct Recent {
    slots: [Cell<Option<Held>>; 4],
    next: Cell<usize>,
}

thread_local! {
    static RECENT: [Recent; 16] = Default::default();
}

#[derive(Default)]
struct Books {
    hints: Option<Arc<Hints>>,
    by_object: HashMap<usize, Record>,
    by_address: BTreeSet<(u64, usize)>,
    held: usize,
}

impl Books {
    fn insert(&mut self, object: usize, record: Record) {
        if let Some(hints) = &self.hints {
            hints.bucket(record.address >> 20).fetch_add(1, Release);
        }
        let old = self.by_object.insert(object, record);
        debug_assert!(old.is_none(), "the old buffer must be released first");
        self.by_address.insert((record.address, object));
        self.held += usize::from(!record.shown);
    }

    fn remove(&mut self, object: usize) -> Option<Record> {
        let record = self.by_object.remove(&object)?;
        if let Some(hints) = &self.hints {
            hints.remove(object, record.address);
        }
        self.by_address.remove(&(record.address, object));
        self.held -= usize::from(!record.shown);
        Some(record)
    }

    fn drain(&mut self, address: u64, len: u64, gone: &mut Vec<(usize, Record)>) {
        let end = address.saturating_add(len.max(1));
        while let Some(&(at, object)) = self.by_address.range((address, 0)..(end, 0)).next() {
            // (The entry goes in any case, or the search would find it for ever.)
            self.by_address.remove(&(at, object));
            match self.by_object.entry(object) {
                hash_map::Entry::Occupied(e) if e.get().address == at => {
                    let record = e.remove();
                    if let Some(hints) = &self.hints {
                        hints.remove(object, record.address);
                    }
                    self.held -= usize::from(!record.shown);
                    gone.push((object, record));
                }
                // One that lies elsewhere by now stays: this memory is not its own.
                _ => tracing::warn!("PC renderer: no buffer {object:#x} at {at:#x} any more, its address is forgotten"),
            }
        }
    }
}

/// Split by object, since a remake can move to an entirely different address. The pager visits one shard at a time.
struct Registry {
    shards: Box<[Mutex<Books>]>,
    hints: Option<Arc<Hints>>,
}

impl Registry {
    fn new(sharded: bool) -> Self {
        Self::with_hints(sharded, buffer_simd_opt())
    }

    fn with_hints(sharded: bool, enabled: bool) -> Self {
        let hints = enabled.then(|| Arc::new(Hints::new()));
        let shards = (0..if sharded { 32 } else { 1 }).map(|_| Mutex::new(Books { hints: hints.clone(), ..Books::default() })).collect();
        Self { shards, hints }
    }

    fn held(&self, object: usize) -> Option<(u64, u64)> {
        let lock = || self.book(object).lock().unwrap_or_else(|e| e.into_inner());
        let lookup = |b: &Books| {
            let r = b.by_object.get(&object)?;
            (!r.shown).then_some((r.address, r.len))
        };
        let Some(hints) = &self.hints else { return lookup(&lock()) };
        RECENT.with(|sets| {
            let set = &sets[object_hash(object) >> 60];
            let generation = hints.generation(object);
            for slot in &set.slots {
                if let Some(hit) = slot.get() && hit.object == object && hit.registry == hints.id && hit.generation == generation.load(Acquire) {
                    return Some(hit.range);
                }
            }
            // Sample the generation while the record cannot be removed or remade.
            let book = lock();
            let range = lookup(&book)?;
            let next = set.next.get();
            set.slots[next].set(Some(Held { registry: hints.id, object, generation: generation.load(Relaxed), range }));
            set.next.set((next + 1) % set.slots.len());
            Some(range)
        })
    }

    fn book(&self, object: usize) -> &Mutex<Books> {
        let hash = object_hash(object) >> 59;
        &self.shards[hash & (self.shards.len() - 1)]
    }

    fn drain_with(&self, address: u64, len: u64, scratch: impl FnOnce() -> Vec<(usize, Record)>) -> Vec<(usize, Record)> {
        // Test before borrowing scratch so an empty range takes no registry or scratch locks.
        if self.hints.as_ref().is_some_and(|h| h.empty(address, len)) {
            return Vec::new();
        }
        let mut gone = scratch();
        for shard in &self.shards {
            shard.lock().unwrap_or_else(|e| e.into_inner()).drain(address, len, &mut gone);
        }
        gone
    }

    #[cfg(test)]
    fn drain(&self, address: u64, len: u64) -> Vec<(usize, Record)> {
        self.drain_with(address, len, Vec::new)
    }
}

/// `LARP_PC_BUFFERS_OPT2=0` makes fresh Vec allocations during `streamed_out`.
fn buffers_opt2() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| says("LARP_PC_BUFFERS_OPT2"))
}

/// See the module.
pub(crate) struct Buffers {
    space: Arc<Space>,
    books: Registry,
    handed: bool,
    pieces: bool,
    in_place: bool,
    arena_parts: bool,
    lean_counts: bool,
    opt2: bool,
    /// Lent to one [`Self::streamed_out`] at a time. Another meanwhile makes its own.
    streamed: Mutex<Vec<(usize, Record)>>,
    /// Is told of the view record a buffer of constants was made with (the device wrote it, not the function that says so for the others).
    constants: Box<dyn Fn(usize) + Send + Sync>,
    /// Is told of bytes that the card finds somewhere else from now on ([`Space::hold`]): views of them may be there already.
    moved: Box<dyn Fn(u64, u64) + Send + Sync>,
    counts: Counts,
    whys: Mutex<HashMap<String, u64>>,
}

#[derive(Default)]
struct Counts {
    made: AtomicU64,
    gone: AtomicU64,
    remade: AtomicU64,
    stream_ranges: AtomicU64,
    /// Held objects still present at pool return. Most have already gone through `released`.
    streamed_out: AtomicU64,
    shown: AtomicU64,
    /// Coherent ones that lie beside memory of the card's: they get a copy at each unlock.
    beside: AtomicU64,
    /// Coherent ones in memory that was not opened when it was new. They get copies, too.
    streamed: AtomicU64,
    /// Those in the block of the frames' data, which is the card's memory itself.
    framed: AtomicU64,
    nowhere: AtomicU64,
    /// Those in the pool of the render targets, which only the card writes: it has memory for them, and there are no bytes to copy.
    pooled: AtomicU64,
    unlocks: AtomicU64,
    parts: AtomicU64,
    bytes: AtomicU64,
    filled: AtomicU64,
    microseconds: AtomicU64,
    already_there: AtomicU64,
}

/// Whether the processor may read all of the bytes, of which there are some.
///
/// The game's memory comes and goes in whole pages of ours, so a byte of each is enough. (Windows has a function that says it, but it goes over all
/// the memory round the address that is of the same kind, a page at a time: up to a millisecond, and a hundred models can arrive in one frame.)
fn readable(address: u64, len: u64, permanent: bool) -> bool {
    let Some(end) = address.checked_add(len) else { return false };
    if len == 0 || permanent && pieces::committed(address as usize, len as usize) {
        return true;
    }
    let next = (address + 1).checked_next_multiple_of(GRANULE).unwrap_or(end);
    std::iter::once(address).chain((next..end).step_by(GRANULE as usize)).all(|at| files::copied(at, &mut [0]))
}

fn piece_end(address: u64) -> Option<u64> {
    pieces::end(address as usize).map(|end| end as u64)
}

/// A lock can name just the changed bytes. For a suballocation the pointer, not these offsets, says where the bytes begin.
fn part(s: &Seen, [begin, end]: [u64; 2]) -> Option<(u64, u64)> {
    (s.flags & INSIDE == 0 && begin < end && end <= s.len).then(|| (begin, end - begin))
}

/// Destination offset, source offset and length. Some locks hand out a pointer
/// *inside* the buffer. That offset is already included in the source pointer.
/// Keep explicit ranges relative to the whole for base and staging pointers.
fn unlock_range(s: &Seen, from: u64, bounds: [u64; 2], handed: u64) -> (u64, u64, u64) {
    let inside = s.flags & INSIDE != 0;
    let base = if inside { from } else { s.address };
    let offset = from.checked_sub(base).filter(|&off| off < s.len);
    if let Some((begin, len)) = part(s, bounds)
        && let Some(src) = begin.checked_sub(offset.unwrap_or(0))
    {
        return (begin, src, len);
    }
    let Some(off) = offset else { return (0, 0, s.len) };
    let remaining = s.len - off;
    if bounds[0] == bounds[1] && handed != 0 && handed <= remaining {
        let aligned = if s.bind & 7 != 0 { handed.next_multiple_of(16) } else { handed };
        return (off, 0, aligned.min(remaining));
    }
    // A malformed size or absent range must never read past an interior pointer.
    (off, 0, remaining)
}

impl Buffers {
    pub(crate) fn new(space: Arc<Space>, constants: Box<dyn Fn(usize) + Send + Sync>, moved: Box<dyn Fn(u64, u64) + Send + Sync>) -> Buffers {
        Buffers {
            space,
            books: Registry::new(says("LARP_PC_BUFFER_SHARDS")),
            handed: says("LARP_PC_BUFFER_HANDED"),
            pieces: says("LARP_PC_BUFFER_PIECES"),
            in_place: says("LARP_PC_BUFFER_IN_PLACE"),
            arena_parts: says("LARP_PC_BUFFER_ARENA_PARTS"),
            lean_counts: says("LARP_PC_BUFFER_COUNTERS"),
            opt2: buffers_opt2(),
            streamed: Mutex::default(),
            constants,
            moved,
            counts: Counts::default(),
            whys: Mutex::default(),
        }
    }

    fn book(&self, object: usize) -> MutexGuard<'_, Books> {
        self.books.book(object).lock().unwrap_or_else(|e| e.into_inner())
    }

    fn held(&self, object: usize) -> Option<(u64, u64)> {
        self.books.held(object)
    }

    fn why(&self, whole: &str) {
        let why = whole;
        // (Without its numbers, so that it is one reason.)
        let why = why.split(" at 0x").next().unwrap_or(why);
        let mut n = self.whys.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = n.get_mut(why) {
            *c += 1;
        } else if n.len() < 50 {
            tracing::warn!(whole, "PC renderer: a buffer the card does not get (counted from here on)");
            n.insert(why.to_owned(), 1);
        }
    }

    /// What an object says, with the title's address of its memory (the processor finds the frames' data elsewhere).
    ///
    /// # Safety
    /// As [`Seen::at`].
    unsafe fn seen(&self, object: usize) -> Seen {
        // SAFETY: the caller's.
        let mut s = unsafe { Seen::at(object) };
        s.address = self.space.title_address(s.address);
        s
    }

    /// Copies the processor's bytes at `from` to where the card reads the title's `address`.
    ///
    /// # Safety
    /// `from` is readable for `len` bytes.
    unsafe fn put(&self, address: u64, from: usize, len: u64) {
        // SAFETY: the caller's.
        match unsafe { self.space.write(address, from as *const u8, len) } {
            Ok(()) => _ = self.counts.bytes.fetch_add(len, Relaxed),
            Err(why) => self.why(&why),
        }
    }

    /// Whether a buffer both use lies in memory that was opened for the card when it was new. Opened later, by its address, a page of streamed memory
    /// would never go back to Windows, and what others write into it at that moment could be lost.
    fn may_be_shown(&self, s: &Seen, piece: Option<u64>) -> bool {
        /// How many are told of.
        const TOLD: u64 = 8;
        let yes = if self.pieces { piece.is_some() } else { pieces::around(s.address as usize).is_some() };
        if !yes && self.counts.streamed.fetch_add(1, Relaxed) < TOLD {
            tracing::info!("PC renderer: a buffer the processor and the card both use lies in streamed memory, and gets copies: {s:x?}");
        }
        yes
    }

    /// Where the bytes of a buffer lie that both use and that has memory of the card's: its processor does not see what the card writes.
    pub(crate) fn on_card(&self, object: usize) -> Option<(u64, u64)> {
        let b = self.book(object);
        let record = *b.by_object.get(&object)?;
        // SAFETY: the engine releases the object before freeing it. Keep its entry locked through the flag read.
        (!record.shown && unsafe { self.seen(object) }.coherent()).then_some((record.address, record.len))
    }

    fn took(&self, began: Instant) {
        let elapsed = began.elapsed();
        self.counts.microseconds.fetch_add(elapsed.as_micros() as u64, Relaxed);
        slow::spent(On::Buffers, if self.lean_counts { elapsed } else { began.elapsed() });
    }

    /// Mirror Space::write's identity check without taking a book lock. A single matching pointer proves
    /// only one granule. A longer range must also be backed in one window and match at every boundary.
    fn shown(&self, address: u64, len: u64) -> bool {
        let same = |at: u64| self.space.pointer(at) == Some(at as *mut u8);
        if !same(address) {
            return false;
        }
        let next = (address + 1).next_multiple_of(GRANULE);
        next >= address + len || (self.space.backed(address, len) && (next..address + len).step_by(GRANULE as usize).all(same))
    }

    /// The engine made a buffer, or made it again; its first bytes are in its memory.
    ///
    /// # Safety
    /// `object` is a buffer object of the engine's, alive for the call.
    pub(crate) unsafe fn created(&self, object: usize) {
        let began = Instant::now();
        // SAFETY: the caller's.
        let s = unsafe { self.seen(object) };
        if self.let_go(object) {
            self.counts.remade.fetch_add(1, Relaxed);
        }
        self.counts.made.fetch_add(1, Relaxed);
        if self.space.in_arena(s.address) {
            self.space.in_place(s.address, s.len);
            self.counts.framed.fetch_add(1, Relaxed);
            return;
        }
        if s.texture() || s.len == 0 || !Space::holds(s.address, s.len) {
            self.counts.nowhere.fetch_add(1, Relaxed);
            if s.address != 0 && s.len != 0 && !s.texture() {
                self.why(&format!("a buffer past the space's end at {:#x}: {s:?}", s.address));
            }
            return;
        }
        // SAFETY: the caller's.
        let alone = unsafe { rings::alone(get(object + 8), get(object + 0xc), s.bind) };
        let piece = if self.pieces { piece_end(s.address) } else { None };
        let shown = if s.coherent() && !alone && self.may_be_shown(&s, piece) {
            match self.space.show(s.address, s.len, Wants::Buffer) {
                Ok(true) => {
                    self.counts.shown.fetch_add(1, Relaxed);
                    self.book(object).insert(object, Record { address: s.address, len: s.len, shown: true });
                    true
                }
                Ok(false) => {
                    self.counts.beside.fetch_add(1, Relaxed);
                    false
                }
                Err(why) => {
                    self.why(&why);
                    false
                }
            }
        } else {
            false
        };
        if !shown {
            match self.space.hold(s.address, s.len) {
                Ok(moved) => {
                    self.book(object).insert(object, Record { address: s.address, len: s.len, shown: false });
                    let known = piece.is_some_and(|end| s.address + s.len <= end);
                    if memory::in_pool(s.address) {
                        self.space.mark_gpu_written(s.address, s.len);
                        self.counts.pooled.fetch_add(1, Relaxed);
                    } else {
                        if s.coherent() {
                            self.space.mark_gpu_written(s.address, s.len);
                        }
                        if known || readable(s.address, s.len, piece.is_some()) {
                            // SAFETY: entirely in a permanent piece, or just probed. The caller keeps the bytes alive.
                            unsafe { self.put(s.address, s.address as usize, s.len) };
                        } else {
                            self.why("memory the processor cannot read");
                        }
                    }
                    if moved {
                        (self.moved)(s.address, s.len);
                    }
                }
                Err(why) => self.why(&why),
            }
        }
        if s.bind & CONSTANTS != 0 {
            // SAFETY: the caller's: such an object has its record's address there.
            let record = unsafe { get::<usize>(object + 0x38) };
            if record != 0 {
                (self.constants)(record);
            }
        }
        self.took(began);
    }

    /// The processor is through with writing, by the engine's record of its lock (before the engine's own function ends that).
    ///
    /// # Safety
    /// `lock` is a lock of the engine's (64 bytes), its object and the memory it hands out alive for the call.
    pub(crate) unsafe fn unlocked(&self, lock: usize) {
        const TO_READ: u8 = 1;
        // SAFETY: the caller's.
        let (from, object, mode) = unsafe { (get::<usize>(lock), get::<usize>(lock + 0x30), get::<u8>(lock + 0x3c)) };
        if from == 0 || object == 0 || mode == TO_READ {
            return;
        }
        let began = Instant::now();
        // SAFETY: the caller's.
        let s = unsafe { self.seen(object) };
        if self.space.in_arena(s.address) {
            // Only a lock on this very buffer can narrow the cached frame heap's write-back. In particular, keep texture rows whole.
            let range = if self.arena_parts && !s.texture() && self.space.title_address(from as u64) == s.address {
                // SAFETY: the caller's lock.
                part(&s, unsafe { get(lock + 0x20) })
            } else {
                None
            };
            let (at, len) = range.unwrap_or((0, s.len));
            self.space.in_place(s.address + at, len);
            return;
        }
        if s.texture() {
            // Rows of texels, which the card copies from where it has memory for them.
            // SAFETY: the caller's: the lock says how many bytes it handed out.
            let len = u64::from(unsafe { get::<u32>(lock + 0x18) });
            if len != 0 && self.space.backed(from as u64, len) {
                // SAFETY: the memory of the lock.
                unsafe { self.put(from as u64, from, len) };
            }
            return;
        }
        if s.len == 0 || !Space::holds(s.address, s.len) {
            return;
        }
        // SAFETY: the caller's: what was written, if the engine says it (from the first byte of the whole).
        let bounds = unsafe { get(lock + 0x20) };
        // SAFETY: the lock's byte count is a 32-bit field.
        let handed = if self.handed { u64::from(unsafe { get::<u32>(lock + 0x18) }) } else { 0 };
        let (at, src, len) = unlock_range(&s, from as u64, bounds, handed);
        let partial = len != s.len;
        let inside = s.flags & INSIDE != 0;
        self.counts.unlocks.fetch_add(1, Relaxed);
        if partial || !self.lean_counts {
            self.counts.parts.fetch_add(u64::from(partial), Relaxed);
        }
        // Coherence alone is insufficient: streamed buffers, neighbours of card memory and particle bounds
        // still need writes. A separate source does too.
        if self.in_place && !inside && s.coherent() && from as u64 == s.address && self.shown(s.address + at, len) {
            self.counts.already_there.fetch_add(len, Relaxed);
            self.took(began);
            return;
        }
        // (Inside another object's bytes the pointer says where.)
        let address = if inside { from as u64 } else { s.address };
        // SAFETY: the memory of the lock, or the part of it that was written.
        unsafe { self.put(address + at, from + src as usize, len) };
        self.took(began);
    }

    /// The processor wrote a buffer's bytes without a lock (the engine's copies of vertices for its editor).
    ///
    /// # Safety
    /// As [`Self::created`].
    pub(crate) unsafe fn filled(&self, object: usize) {
        if let Some((address, len)) = self.held(object) {
            self.counts.filled.fetch_add(1, Relaxed);
            // SAFETY: the memory of a live buffer of the engine's.
            unsafe { self.put(address, address as usize, len) };
        }
    }

    /// The engine gives a buffer's memory up.
    pub(crate) fn released(&self, object: usize) {
        if self.let_go(object) {
            self.counts.gone.fetch_add(1, Relaxed);
        }
    }

    fn let_go(&self, object: usize) -> bool {
        let old = self.book(object).remove(object);
        self.retire(object, old)
    }

    /// Never wait for a readback or take Space's backing lock under a book lock.
    fn retire(&self, object: usize, old: Option<Record>) -> bool {
        rings::gone(object);
        let Some(Record { address, len, shown }) = old else { return false };
        if shown {
            self.space.no_longer(address, len);
        } else {
            self.space.let_go(address, len);
        }
        !shown
    }

    /// Remaining byte length from `address` to the end of the widest live card-backed buffer covering `address`.
    /// Used by root-UAV recording (`recorder.rs`) so live `Space::compact_step()` marks the full buffer tail `gpu_written`.
    pub(crate) fn extent_of(&self, address: u64) -> Option<u64> {
        let mut max_rem = 0u64;
        for shard in &self.books.shards {
            let b = shard.lock().unwrap_or_else(|e| e.into_inner());
            for &(start, obj) in b.by_address.range(..=(address, usize::MAX)).rev().take(32) {
                if let Some(r) = b.by_object.get(&obj)
                    && !r.shown
                {
                    let end = start.saturating_add(r.len);
                    if end > address {
                        max_rem = max_rem.max(end - address);
                    }
                }
            }
        }
        (max_rem != 0).then_some(max_rem)
    }

    /// Streamed memory goes back: the buffers that lie in it are gone, whatever becomes of their objects.
    pub(crate) fn streamed_out(&self, address: u64, len: u64) {
        /// Objects the list keeps room for.
        const KEPT: usize = 4096;
        self.counts.stream_ranges.fetch_add(1, Relaxed);
        let mut held = 0;
        let lent = || self.streamed.lock().unwrap_or_else(|e| e.into_inner());
        let mut gone = self.books.drain_with(address, len, || if self.opt2 { std::mem::take(&mut *lent()) } else { Vec::new() });
        // (Without a lock: see retire.)
        for (object, record) in gone.drain(..) {
            held += u64::from(self.retire(object, Some(record)));
        }
        if self.opt2 && (1..=KEPT).contains(&gone.capacity()) {
            // A list somebody else gave back meanwhile goes after the lock does.
            let _other = std::mem::replace(&mut *lent(), gone);
        }
        self.counts.streamed_out.fetch_add(held, Relaxed);
    }

    /// Every buffer there is, by address: its bytes, bind and memory flags, whether the card reads the title's own memory there, and for those
    /// that are meant to be read there what the system says of that memory.
    ///
    /// # Safety
    /// The engine makes and releases no buffer meanwhile (else a line is wrong).
    pub(crate) unsafe fn all(&self) -> String {
        let mut all = Vec::new();
        for shard in &self.books.shards {
            let b = shard.lock().unwrap_or_else(|e| e.into_inner());
            all.extend(b.by_object.iter().map(|(&o, r)| (r.address, r.len, o, r.shown)));
        }
        all.sort_unstable();
        let mut text = String::new();
        for (address, len, object, meant) in all {
            // SAFETY: the caller's: an object that is alive.
            let s = unsafe { Seen::at(object) };
            let there = self.space.pointer(address) == Some(address as *mut u8);
            text += &format!("{address:#x} +{len:#x} object {object:#x} bind {:#x} flags {:#x} {}", s.bind, s.flags, if there { "title" } else { "card" });
            if meant {
                let mut m = MEMORY_BASIC_INFORMATION::default();
                // SAFETY: a plain query into our own structure.
                unsafe { VirtualQuery(Some(address as *const _), &mut m, size_of_val(&m)) };
                text += &format!(
                    " MEANT allocation {:#x} region {:#x} +{:#x} protect {:#x} type {:#x}",
                    m.AllocationBase as usize, m.BaseAddress as usize, m.RegionSize, m.Protect.0, m.Type.0
                );
            }
            text.push('\n');
        }
        text
    }

    pub(crate) fn line(&self) -> String {
        let c = &self.counts;
        let n = |v: &AtomicU64| v.load(Relaxed);
        let (held, shown) = self.books.shards.iter().fold((0, 0), |(held, shown), shard| {
            let b = shard.lock().unwrap_or_else(|e| e.into_inner());
            (held + b.held, shown + b.by_object.len() - b.held)
        });
        format!(
            "buffers: {} made ({} shown in place, {} beside memory of the card's, {} in the frames' data, {} the card's alone, {} without memory), {} gone, {} streamed out, {held} held; {} unlocks ({} of a part), \
             {} filled; {} MiB copied, {:.1} ms; {:?}",
            n(&c.made),
            n(&c.shown),
            n(&c.beside),
            n(&c.framed),
            n(&c.pooled),
            n(&c.nowhere),
            n(&c.gone),
            n(&c.streamed_out),
            n(&c.unlocks),
            n(&c.parts),
            n(&c.filled),
            n(&c.bytes) >> 20,
            n(&c.microseconds) as f64 / 1000.0,
            self.whys.lock().unwrap_or_else(|e| e.into_inner()),
        ) + &rings::line() + &format!(
            "; {} MiB already in place; {shown} shown now, {} coherent in streamed memory, {} held replaced on remake, {} stream ranges returned",
            n(&c.already_there) >> 20, n(&c.streamed), n(&c.remade), n(&c.stream_ranges)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::testgpu::Gpu;
    use windows::Win32::System::Memory::{MEM_COMMIT, MEM_DECOMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};

    /// Memory at an address of the title's, for good.
    fn memory(at: usize, bytes: usize) -> usize {
        // SAFETY: a plain reservation of our own.
        let p = unsafe { VirtualAlloc(Some(at as *const _), bytes, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as usize;
        assert_eq!(p, at, "the place is free");
        p
    }

    fn put<T>(at: usize, value: T) {
        // SAFETY: memory of the test's.
        unsafe { (at as *mut T).write_unaligned(value) }
    }

    /// An engine's buffer: its bytes' address, count, stride, bind and memory flags.
    fn object(address: usize, count: u32, stride: u16, bind: u16, flags: u16) -> Box<[u64; 9]> {
        let o = Box::new([0u64; 9]);
        let at = o.as_ptr() as usize;
        put(at + 8, count);
        put(at + 0xc, stride);
        put(at + 0xe, bind);
        put(at + 0x10, flags);
        put(at + 0x18, address);
        o
    }

    fn lock(pointer: usize, object: usize, part: [u64; 2], mode: u8) -> Box<[u64; 8]> {
        let l = Box::new([0u64; 8]);
        let at = l.as_ptr() as usize;
        put(at, pointer);
        put(at + 0x20, part);
        put(at + 0x30, object);
        put(at + 0x3c, mode);
        l
    }

    #[test]
    fn bytes_with_a_page_missing_are_not_read() {
        const AT: usize = 0x9_4e00_0000;
        const BYTES: usize = 4 * GRANULE as usize;
        // Memory behind the first, the second and the fourth page.
        // SAFETY: plain reservations of our own.
        unsafe {
            assert_eq!(VirtualAlloc(Some(AT as *const _), BYTES, MEM_RESERVE, PAGE_READWRITE) as usize, AT, "the place is free");
            for page in [0, 1, 3] {
                assert!(!VirtualAlloc(Some((AT + page * GRANULE as usize) as *const _), GRANULE as usize, MEM_COMMIT, PAGE_READWRITE).is_null());
            }
        }
        let (at, page) = (AT as u64, GRANULE);
        for (from, len, there) in [
            (0, 1, true),
            (0, 2 * page, true),
            (page - 1, 2, true),
            (8, 2 * page - 8, true),
            (8, 2 * page - 7, false),
            (2 * page - 1, 1, true),
            (2 * page - 1, 2, false),
            (2 * page, 16, false),
            (page, 3 * page, false),
            (3 * page, page, true),
            (3 * page + 5, page, false),
        ] {
            assert_eq!(readable(at + from, len, false), there, "{from:#x} +{len:#x}");
        }
        assert!(!readable(0x10, 16, false));
    }

    #[test]
    fn only_valid_ranges_on_whole_objects_narrow_a_write() {
        let mut s = Seen { address: 0x1000, len: 48, bind: 1, flags: 0 };
        assert_eq!(part(&s, [0, 48]), Some((0, 48)));
        assert_eq!(part(&s, [47, 48]), Some((47, 1)));
        assert_eq!(part(&s, [3, 36]), Some((3, 33)));
        for bounds in [[0, 0], [4, 4], [47, 2], [0, 49], [4, u64::MAX]] {
            assert_eq!(part(&s, bounds), None);
        }
        for flag in [0x40, 0x2000, INSIDE] {
            s.flags = flag;
            assert_eq!(part(&s, [3, 36]), None);
        }
    }

    #[test]
    fn handed_locks_do_not_double_offset_or_read_beyond_the_object() {
        let s = Seen { address: 0x1000, len: 64, bind: 1, flags: 0 };
        let range = |at, bounds, handed| unlock_range(&s, s.address + at, bounds, handed);
        assert_eq!(range(0, [0, 0], 17), (0, 0, 32));
        assert_eq!(range(7, [5, 5], 9), (7, 0, 16));
        assert_eq!(range(61, [0, 0], 2), (61, 0, 3));
        assert_eq!(range(48, [0, 0], 0), (48, 0, 16));
        assert_eq!(range(48, [0, 0], 100), (48, 0, 16));
        assert_eq!(range(0, [7, 19], 32), (7, 7, 12));
        assert_eq!(range(7, [7, 19], 32), (7, 0, 12));
        assert_eq!(range(5, [7, 19], 32), (7, 2, 12));
        assert_eq!(range(0, [30, 4], 16), (0, 0, 64));
        assert_eq!(range(128, [4, 12], 5), (4, 4, 8));
        assert_eq!(range(128, [0, 0], 5), (0, 0, 64));
        assert_eq!(unlock_range(&Seen { bind: 0x10, ..s }, 0x1009, [0, 0], 5), (9, 0, 5));
        assert_eq!(unlock_range(&Seen { flags: INSIDE, ..s }, 0x2000, [4, 8], 16), (0, 0, 64));
    }

    #[test]
    fn streaming_removes_both_kinds_and_only_starts_in_the_range() {
        for sharded in [false, true] {
            let books = Registry::new(sharded);
            for (object, address, shown) in [(1, 99, true), (2, 100, false), (3, 100, true), (4, 199, false), (5, 200, false)] {
                books.book(object).lock().unwrap().insert(object, Record { address, len: 64, shown });
            }
            let mut gone = books.drain(100, 100);
            gone.sort_by_key(|&(o, _)| o);
            assert_eq!(gone.iter().map(|(o, r)| (*o, r.shown)).collect::<Vec<_>>(), [(2, false), (3, true), (4, false)]);
            assert_eq!(books.shards.iter().map(|b| b.lock().unwrap().held).sum::<usize>(), 1);
            assert!(books.drain(100, 100).is_empty());
            assert_eq!(books.drain(99, 0)[0].0, 1);
            assert_eq!(books.drain(200, 1)[0].0, 5);
            assert!(books.shards.iter().all(|b| b.lock().unwrap().by_address.is_empty()));
        }
    }

    #[test]
    fn an_address_without_its_buffer_is_forgotten() {
        let mut books = Books::default();
        books.insert(1, Record { address: 100, len: 64, shown: false });
        books.insert(3, Record { address: 500, len: 64, shown: false });
        // Object 2 is gone, and object 3 lies elsewhere.
        books.by_address.extend([(90, 2), (110, 3)]);
        let mut gone = Vec::new();
        books.drain(80, 100, &mut gone);
        assert_eq!(gone, [(1, Record { address: 100, len: 64, shown: false })]);
        assert_eq!((books.held, &books.by_address), (1, &BTreeSet::from([(500, 3)])));
        books.drain(500, 1, &mut gone);
        assert_eq!((gone.len(), gone[1].0, books.held), (2, 3, 0));
        assert!(books.by_object.is_empty() && books.by_address.is_empty());
    }

    #[test]
    fn aligned_objects_do_not_all_wait_for_one_shard() {
        let books = Registry::new(true);
        let first = books.book(0x1000).lock().unwrap();
        let independent = (1..=256).filter(|n| books.book(n * 0x1000).try_lock().is_ok()).count();
        assert!(independent > 220);
        drop(first);
    }

    #[test]
    fn registry_hints_survive_remakes_streaming_collisions_and_other_threads() {
        let books = Registry::with_hints(true, true);
        let other = Registry::with_hints(true, true);
        let object = 0x10100;
        let a = (1 << 20) - 1;
        let b = a + (16384 << 20);
        let insert = |id, address, shown| books.book(id).lock().unwrap().insert(id, Record { address, len: 4096, shown });
        insert(object, a, false);
        insert(object + 1, b, true);
        assert_eq!(books.held(object), Some((a, 4096)));
        assert_eq!(other.held(object), None);
        assert!(books.drain_with(a + 1, 0, || panic!("empty range borrowed scratch")).is_empty());
        std::thread::scope(|scope| {
            scope.spawn(|| {
                assert_eq!(books.drain(a, 2)[0].0, object);
                insert(object, a + 1, true);
            });
        });
        assert_eq!(books.held(object), None);
        assert_eq!(books.drain(b, 0)[0].0, object + 1);
        assert!(books.hints.as_ref().unwrap().empty(a, 1));
        assert_eq!(books.drain(a, 2)[0].0, object);
        insert(object, b, false);
        assert_eq!(books.held(object), Some((b, 4096)));
        books.book(object).lock().unwrap().remove(object);
        assert_eq!(books.held(object), None);
        assert!(books.hints.as_ref().unwrap().empty(b, 1));
    }

    #[test]
    fn eight_threads_releasing_and_streaming_retire_each_object_once() {
        const N: usize = 4096;
        for sharded in [false, true] {
            let books = Registry::new(sharded);
            let ready = std::sync::Barrier::new(8);
            let removed: Vec<_> = (0..N).map(|_| AtomicU64::new(0)).collect();
            std::thread::scope(|scope| {
                for thread in 0..8 {
                    let (books, ready, removed) = (&books, &ready, &removed);
                    scope.spawn(move || {
                        let mine = (thread..N).step_by(8);
                        for i in mine.clone() {
                            let object = (i + 1) * 256;
                            let record = Record { address: 0x10000 + i as u64 * 16, len: 16, shown: i % 3 == 0 };
                            books.book(object).lock().unwrap().insert(object, record);
                        }
                        ready.wait();
                        let address = 0x10000 + (thread * N / 8 * 16) as u64;
                        for (object, _) in books.drain(address, (N / 8 * 16) as u64) {
                            removed[object / 256 - 1].fetch_add(1, Relaxed);
                        }
                        for i in mine {
                            let object = (i + 1) * 256;
                            if books.book(object).lock().unwrap().remove(object).is_some() {
                                removed[i].fetch_add(1, Relaxed);
                            }
                        }
                    });
                }
            });
            assert!(removed.iter().all(|n| n.load(Relaxed) == 1));
            for shard in &books.shards {
                let b = shard.lock().unwrap();
                assert!(b.by_address.is_empty() && b.by_object.is_empty() && b.held == 0);
            }
        }
    }

    #[test]
    fn the_card_has_what_the_processor_wrote_as_long_as_the_buffer_lives() {
        let Some(gpu) = Gpu::get() else { return };
        const AT: usize = 0x9_4000_0000;
        let m = memory(AT, 1 << 20);
        let space = Arc::new(Space::new(&gpu.device).expect("the space"));
        let (told, went) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
        let buffers = Buffers::new(space.clone(), {
            let told = told.clone();
            Box::new(move |record| told.lock().unwrap().push(record))
        }, {
            let went = went.clone();
            Box::new(move |address, len| went.lock().unwrap().push((address, len)))
        });
        // SAFETY: the card's memory behind an address the test has backed.
        let on_card = |at: usize| unsafe { space.pointer(at as u64).expect("memory of the card's").cast::<u32>().read_unaligned() };
        let at = |o: &Box<[u64; 9]>| o.as_ptr() as usize;

        // Made with bytes in it, 20 of them rounded up to 32 (vertices).
        put(m + 0x100, [1u32, 2, 3, 4, 5]);
        let a = object(m + 0x100, 5, 4, 1, 0);
        // SAFETY: objects and locks of the test's, here and below.
        unsafe { buffers.created(at(&a)) };
        assert_eq!([0, 4, 16].map(|i| on_card(m + 0x100 + i)), [1, 2, 5]);
        assert_eq!(buffers.held(at(&a)), Some(((m + 0x100) as u64, 32)));
        assert_eq!(buffers.extent_of((m + 0x108) as u64), Some(24));
        // Written again, but the lock says only which part; then all of it; a lock to read changes nothing.
        put(m + 0x100, [10u32, 20, 30, 40, 50]);
        unsafe { buffers.unlocked(lock(m + 0x100, at(&a), [4, 12], 2).as_ptr() as usize) };
        assert_eq!([0, 4, 8, 12].map(|i| on_card(m + 0x100 + i)), [1, 20, 30, 4]);
        put(m + 0x100, [11u32, 21]);
        unsafe { buffers.unlocked(lock(m + 0x100, at(&a), [0, 0], 1).as_ptr() as usize) };
        assert_eq!(on_card(m + 0x100), 1);
        unsafe { buffers.unlocked(lock(m + 0x100, at(&a), [0, 0], 2).as_ptr() as usize) };
        assert_eq!([0, 4, 8].map(|i| on_card(m + 0x100 + i)), [11, 21, 30]);
        // Without a lock.
        put(m + 0x100, 12u32);
        unsafe { buffers.filled(at(&a)) };
        assert_eq!(on_card(m + 0x100), 12);

        // Memory both write is shown in place, if it was opened when it was new: nothing is copied, nothing is held.
        pieces::open_with(&gpu.device).expect("a device that opens memory");
        let new = pieces::new(1 << 20, 0).expect("a piece") + 0x2_0000;
        let b = object(new, 64, 4, 0, 2);
        unsafe { buffers.created(at(&b)) };
        put(new, 77u32);
        assert_eq!((on_card(new), space.pointer(new as u64).unwrap() as usize), (77, new));
        // Streamed memory was not: a copy when it is made and whenever the engine has filled it, and Windows gets the page back.
        let dents = object(m + 0x8_0000, 16, 4, 1, 2);
        put(m + 0x8_0000, 70u32);
        unsafe { buffers.created(at(&dents)) };
        put(m + 0x8_0000, 71u32);
        assert_eq!((space.is_shown((m + 0x8_0000) as u64), on_card(m + 0x8_0000)), (false, 70));
        unsafe { buffers.filled(at(&dents)) };
        assert_eq!((on_card(m + 0x8_0000), space.opened_by_address()), (71, 0));
        buffers.released(at(&dents));
        // SAFETY: memory of the test's that nobody has any more.
        unsafe { VirtualFree((m + 0x8_0000) as *mut _, 0x1_0000, MEM_DECOMMIT) }.expect("the page goes back");
        // Shown because a view of it came first: the buffer has the card's memory all the same, and who has views of it is told.
        let early = (m + 0x5_0000) as u64;
        assert_eq!(space.show(early, 64, Wants::Perhaps), Ok(true));
        let f = object(m + 0x5_0000, 16, 4, 0, 0);
        put(m + 0x5_0000, 8u32);
        unsafe { buffers.created(at(&f)) };
        assert_eq!((space.is_shown(early), on_card(m + 0x5_0000), std::mem::take(&mut *went.lock().unwrap())), (false, 8, vec![(early, 64)]));
        put(m + 0x5_0000, 9u32);
        assert_eq!(on_card(m + 0x5_0000), 8);
        buffers.released(at(&f));
        // The one both use goes, and nobody needs the title's memory there any more; made again it does.
        assert!(!space.may_go(new as u64));
        buffers.released(at(&b));
        assert!(space.may_go(new as u64));
        unsafe { buffers.created(at(&b)) };
        unsafe { buffers.created(at(&b)) };
        buffers.released(at(&b));
        assert!(space.may_go(new as u64) && went.lock().unwrap().is_empty());
        // Beside memory of the card's it gets a copy like the others.
        put(m + 0x200, 5u32);
        let c = object(m + 0x200, 4, 4, 0, 3);
        unsafe { buffers.created(at(&c)) };
        put(m + 0x200, 6u32);
        assert_eq!(on_card(m + 0x200), 5);
        unsafe { buffers.unlocked(lock(m + 0x200, at(&c), [0, 0], 2).as_ptr() as usize) };
        assert_eq!(on_card(m + 0x200), 6);

        // Constants: the record is passed on.
        let d = object(m + 0x3000, 4, 16, CONSTANTS, 0);
        put(at(&d) + 0x38, 0x1234usize);
        unsafe { buffers.created(at(&d)) };
        assert_eq!(*told.lock().unwrap(), [0x1234]);

        // Gone: by the engine's word, by streaming, and because the object was made again.
        let far = memory(AT + (32 << 20), 1 << 20);
        buffers.released(at(&a));
        buffers.released(at(&a));
        put(at(&d) + 0x18, far);
        unsafe { buffers.created(at(&d)) };
        let mut live_addresses: Vec<_> = buffers.books.shards.iter().flat_map(|s| s.lock().unwrap().by_address.iter().copied().collect::<Vec<_>>()).collect();
        live_addresses.sort_unstable();
        assert_eq!(live_addresses, [((m + 0x200) as u64, at(&c)), (far as u64, at(&d))]);
        assert!(space.backed(far as u64, 64));
        buffers.streamed_out(far as u64, 0x1000);
        let held_total: usize = buffers.books.shards.iter().map(|s| s.lock().unwrap().held).sum();
        assert_eq!(held_total, 1);
        buffers.released(at(&d));
        // (The memory goes some frames later, and only what nobody holds.)
        (0..10).for_each(|_| space.frame());
        assert!(space.backed((m + 0x200) as u64, 16) && !space.backed(far as u64, 16));
        // An object whose memory cannot be read has some on the card all the same.
        let e = object(AT + (64 << 20), 4, 4, 0, 0);
        unsafe { buffers.created(at(&e)) };
        assert_eq!(buffers.whys.lock().unwrap().keys().cloned().collect::<Vec<_>>(), ["memory the processor cannot read"]);
        // One in the pool of the render targets has too, and there it is as it should be.
        let pool = memory::pool_range(1 << 20);
        let f = object(pool + 0x100, 4, 4, 0, 1);
        // SAFETY: an object of the test's.
        unsafe { buffers.created(at(&f)) };
        assert!(space.backed(pool as u64 + 0x100, 16) && memory::in_pool(pool as u64) && !memory::in_pool(pool as u64 + (1 << 20)));
        assert_eq!((buffers.whys.lock().unwrap().values().sum::<u64>(), buffers.counts.pooled.load(Relaxed)), (1, 1));
        assert!(gpu.complaints().is_empty());
    }
}
