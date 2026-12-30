//! Reads from the game's files, done by threads of ours (docs/PC_SYSTEM.md, "Files").
//!
//! The console had a piece of hardware that read, unpacked and put in place what the engine asked for. Here a few threads do: each takes the next
//! read, has it from Windows, unpacks it into its place and says that it has landed. What is urgent goes first, but not at the cost of everything
//! else ([`Lanes`]).

use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use larp_formats::bcpack::{self, Tables};
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, GetThreadPriority, INFINITE, SetThreadPriority, THREAD_PRIORITY, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_BELOW_NORMAL,
    THREAD_PRIORITY_NORMAL, WaitOnAddress, WakeByAddressAll,
};

use super::files::File;
use super::shield;
use super::store::{Key, Store};
use super::warm::{self, Warm};
use crate::render::{Landing, landed, landing};

/// Urgent batch queue wait threshold (microseconds) above which a Zen 4 background-biased decode worker
/// temporarily lifts priority from `THREAD_PRIORITY_BELOW_NORMAL` to `THREAD_PRIORITY_NORMAL`.
const URGENT_LIFT_US: u64 = 4_000;
/// Optional hysteresis hold (`LARP_PC_READ_DEMOTE_HOLD_MS`, default `0 ms` in Wave D3.3 after A/B testing proved
/// `150 ms` hold competed with 6C/12T recording threads for `+1.55 ms` p50 recording cost).
fn urgent_demote_hold_from(value: Option<&str>) -> Duration {
    let ms = value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0)
        .min(500);
    Duration::from_millis(ms)
}

fn urgent_demote_hold() -> Duration {
    static HOLD: OnceLock<Duration> = OnceLock::new();
    *HOLD.get_or_init(|| urgent_demote_hold_from(std::env::var("LARP_PC_READ_DEMOTE_HOLD_MS").ok().as_deref()))
}
static URGENT_PRIORITY_LIFTS: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static URGENT_LIFTED: Cell<bool> = const { Cell::new(false) };
    static URGENT_LIFT_UNTIL: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// `LARP_PC_READ_PRIORITY_OPT=0` restores per-piece `ReadRank::set` on helper groups (Wave D3.2/D3.3 `P6`).
fn read_priority_opt_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| enabled("LARP_PC_READ_PRIORITY_OPT"))
}

#[inline]
fn should_bias_reader_bg(reader: usize, workers: usize, zen4_active: bool) -> bool {
    reader >= workers && zen4_active
}

#[inline]
fn urgent_pick_lift_action(zen4_bg: bool, currently_lifted: bool, urgent: bool, waited_us: u64) -> bool {
    zen4_bg && !currently_lifted && urgent && waited_us > URGENT_LIFT_US
}

#[inline]
fn urgent_drain_demote_action(zen4_bg: bool, currently_lifted: bool, urgent_queue_empty: bool) -> bool {
    zen4_bg && currently_lifted && urgent_queue_empty
}

#[inline]
fn urgent_drain_demote_with_hold(
    zen4_bg: bool,
    currently_lifted: bool,
    urgent_queue_empty: bool,
    hold_expired: bool,
    opt_on: bool,
) -> bool {
    urgent_drain_demote_action(zen4_bg, currently_lifted, urgent_queue_empty) && (!opt_on || hold_expired)
}

/// What was done to a file's bytes, and has to be undone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Packing {
    None,
    /// zlib.
    Stream,
    /// A texture of the format BC1…BC7, by that number, packed the console's own way.
    Blocks(u8),
}

/// Where a read has its bytes from.
#[derive(Clone, Copy)]
pub(super) enum Source {
    /// This file, from this byte on.
    File(&'static File, u64),
    /// Memory of the engine's.
    Memory(usize),
}

/// One read: so many bytes, unpacked to so many, to an address.
#[derive(Clone, Copy)]
pub(super) struct Read {
    pub(super) from: Source,
    pub(super) stored: u32,
    pub(super) packing: Packing,
    pub(super) to: usize,
    pub(super) bytes: u32,
}

/// How many reads somebody waits for are still on their way.
#[derive(Default)]
pub(super) struct Left {
    reads: AtomicU32,
    /// How many of them did not work.
    failed: AtomicU32,
    /// Somebody has asked whether they are all there while they were not: who asked first has the lowest number.
    asked: AtomicU64,
}

/// How many of those there are now.
static ASKED: AtomicU32 = AtomicU32::new(0);

impl Left {
    pub(super) fn none(&self) -> bool {
        self.reads.load(SeqCst) == 0
    }

    pub(super) fn add(&self, reads: usize) {
        self.reads.fetch_add(reads as u32, SeqCst);
    }

    /// Somebody would go on if they were all there.
    pub(super) fn ask(&self) {
        static NUMBERS: AtomicU64 = AtomicU64::new(1);
        if self.asked.load(Relaxed) != 0 || self.none() {
            return;
        }
        if self.asked.compare_exchange(0, NUMBERS.fetch_add(1, Relaxed), SeqCst, SeqCst).is_ok() {
            ASKED.fetch_add(1, SeqCst);
            if self.none() {
                self.answered();
            }
        }
    }

    fn answered(&self) {
        if self.asked.swap(0, SeqCst) != 0 {
            ASKED.fetch_sub(1, SeqCst);
        }
    }

    fn one_less(&self, ok: bool) {
        if !ok {
            self.failed.fetch_add(1, SeqCst);
        }
        if self.reads.fetch_sub(1, SeqCst) == 1 {
            self.answered();
            // SAFETY: an address nobody writes through here.
            unsafe { WakeByAddressAll(self.reads.as_ptr().cast()) };
        }
    }

    /// Until there are none.
    pub(super) fn wait(&self) {
        let mut began = None;
        loop {
            let left = self.reads.load(SeqCst);
            if left == 0 {
                if let Some(since) = began
                    && let Some(reads) = READS.get()
                {
                    reads.counts.blocked.fetch_max(Instant::now().duration_since(since).as_micros() as u64, Relaxed);
                }
                return;
            }
            began.get_or_insert_with(Instant::now);
            // SAFETY: both hold four bytes; it returns when they differ, or somebody says that they do.
            unsafe { WaitOnAddress(self.reads.as_ptr().cast(), (&raw const left).cast(), 4, INFINITE) };
        }
    }
}

/// A read on its way.
pub(super) struct Underway {
    read: Read,
    landing: Landing,
    left: Arc<Left>,
    since: Instant,
    queued: Instant,
    /// Number of consecutive pieces of this submission remaining, including this one.
    run: usize,
    number: u64,
    lane: usize,
}

impl Underway {
    /// (The renderer is asked at once where it goes: what a texture is read into is known by its address only until all of it is there.)
    pub(super) fn new(read: Read, left: Arc<Left>) -> Underway {
        let landing = landing(read.to, read.bytes as usize);
        let since = Instant::now();
        Underway { landing, read, left, since, queued: since, run: 1, number: 0, lane: URGENT }
    }

    fn piece(&self) -> Option<(&'static File, u64, u64)> {
        let read = &self.read;
        let Source::File(file, at) = read.from else {
            return None;
        };
        if matches!(read.packing, Packing::Blocks(_)) || matches!(self.landing, Landing::Across) || read.stored == 0 || read.bytes == 0 || read.to == 0 {
            return None;
        }
        let end = at.checked_add(u64::from(read.stored))?;
        (end <= file.bytes).then_some((file, at, end))
    }

    /// What it takes of the threads' time, more or less.
    fn cost(&self) -> u64 {
        (16 << 10) + u64::from(self.read.stored.max(self.read.bytes))
    }
}

/// How urgent a read is: what plays next, what the player is about to see, the rest.
pub(super) const URGENT: usize = 0;
pub(super) const SOON: usize = 1;
pub(super) const SOMETIME: usize = 2;

/// Keep the caller's allocation. A barrier can overtake thousands of pieces without
/// moving any of them under the lanes lock. The time belongs to the whole submission.
struct Batch {
    queued: Instant,
    pieces: std::vec::IntoIter<Underway>,
}

enum Queue {
    Flat(VecDeque<Underway>),
    Batches(VecDeque<Batch>),
}

impl Queue {
    fn is_empty(&self) -> bool {
        match self {
            Self::Flat(q) => q.is_empty(),
            Self::Batches(q) => q.is_empty(),
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Flat(q) => q.len(),
            Self::Batches(q) => q.iter().map(|b| b.pieces.len()).sum(),
        }
    }

    /// The head and the distance to the next candidate in this representation.
    fn head(&self, i: usize) -> Option<(&Underway, usize)> {
        match self {
            Self::Flat(q) => q.get(i).map(|one| (one, one.run)),
            Self::Batches(q) => Some((q.get(i)?.pieces.as_slice().first()?, 1)),
        }
    }

    fn take(&mut self, lane: usize, i: usize) -> Option<Underway> {
        match self {
            Self::Flat(q) => q.remove(i),
            Self::Batches(q) => {
                let batch = q.get_mut(i)?;
                let mut next = batch.pieces.next()?;
                next.queued = batch.queued;
                next.lane = lane;
                if batch.pieces.len() == 0 {
                    q.remove(i);
                }
                Some(next)
            }
        }
    }
}

/// The reads nobody has begun yet, by how urgent they are. Each kind pays for what it takes, the more urgent ones less, and the one that has paid
/// least is next.
///
/// What is urgent is done in the order it came in: the engine reads its textures into a ring of sixteen places and gives them back in that order. It
/// asks only for the oldest of those. So when it asks for something else, it waits for that, and what it asked for first goes before the oldest,
/// [`Lanes::BEFORE`] times in a row at the most. (From Tequila's `crates/larp-hle/src/modules/dstorage.rs`, GPL-3.0-or-later, which has it from VODKA
/// v0.9.1. `LARP_DSTORAGE_BARRIER_PRIO=0`: only in the order.)
struct Lanes {
    waiting: [Queue; 3],
    paid: [u64; 3],
    /// How often in a row something went before the oldest; nothing: it never does.
    before: Option<u32>,
    rebase: bool,
    /// Limit for lower lanes together, or just SOMETIME during pressure on rollback.
    most: Option<usize>,
    active: [usize; 3],
    /// Keep the last slot available even before the first urgent submission.
    reserve: bool,
    /// Of the regular threads (`reader < workers`), how many are currently busy with a read (for `want_help`).
    busy: usize,
    /// When something more urgent came last.
    pressed: Option<Instant>,
}

impl Default for Lanes {
    fn default() -> Lanes {
        Lanes {
            waiting: std::array::from_fn(|_| Queue::Flat(VecDeque::new())),
            paid: [0; 3],
            before: Some(0),
            rebase: true,
            most: None,
            active: [0; 3],
            reserve: false,
            busy: 0,
            pressed: None,
        }
    }
}

impl Lanes {
    const PRICE: [u64; 3] = [1, 4, 16];
    const BEFORE: u32 = 3;
    /// So long after the last of the more urgent reads one thread stays free for the next.
    const PRESSED: Duration = Duration::from_millis(250);

    fn new(opt: bool, group: bool) -> Self {
        let mut lanes = Self { reserve: opt, ..Self::default() };
        if opt && group {
            lanes.waiting = std::array::from_fn(|_| Queue::Batches(VecDeque::new()));
        }
        lanes
    }

    #[cfg(test)]
    fn add(&mut self, lane: usize, reads: impl Iterator<Item = Underway>) {
        self.submit(lane, reads.collect());
    }

    fn submit(&mut self, lane: usize, reads: Vec<Underway>) {
        // (One that had nothing to do cannot save up for later.)
        if self.waiting[lane].is_empty() {
            if let Some(least) = (0..3).filter(|&other| !self.waiting[other].is_empty()).map(|other| self.paid[other]).min() {
                self.paid[lane] = self.paid[lane].max(least);
            } else if self.rebase {
                // A lane that ran alone in the previous burst must not owe the next one
                // its entire cost. Otherwise background work can outrank a new urgent burst.
                self.paid = [0; 3];
                self.before = self.before.map(|_| 0);
            }
        }
        let queued = Instant::now();
        if lane != SOMETIME {
            self.pressed = Some(queued);
        }
        match &mut self.waiting[lane] {
            Queue::Flat(q) => q.extend(reads.into_iter().map(|read| Underway { lane, queued, ..read })),
            Queue::Batches(q) => {
                // Both stream hand-in and synchronous reads submit one Left. Also
                // accept mixed submissions, with one barrier candidate per run.
                let mut pieces = reads.into_iter();
                if lane == URGENT {
                    while let Some(head) = pieces.as_slice().first()
                        && head.run < pieces.len()
                    {
                        let run = head.run;
                        let part = pieces.by_ref().take(run).collect::<Vec<_>>();
                        q.push_back(Batch { queued, pieces: part.into_iter() });
                    }
                }
                if pieces.len() != 0 {
                    q.push_back(Batch { queued, pieces });
                }
            }
        }
    }

    /// Which of the urgent ones goes before the oldest.
    fn awaited(&self) -> Option<usize> {
        if ASKED.load(Relaxed) == 0 || self.before.is_none_or(|n| n >= Self::BEFORE) {
            return None;
        }
        let waiting = &self.waiting[URGENT];
        let oldest = &waiting.head(0)?.0.left;
        // Only a run's head can win (same Left, earliest index). Removing it leaves
        // every other piece's suffix length valid, even for a barrier overtaking FIFO.
        let mut best = (u64::MAX, usize::MAX);
        let mut i = 0;
        while let Some((one, step)) = waiting.head(i) {
            if !Arc::ptr_eq(&one.left, oldest) {
                let asked = one.left.asked.load(Relaxed);
                if asked != 0 {
                    best = best.min((asked, i));
                }
            }
            i += step;
        }
        (best.1 != usize::MAX).then_some(best.1)
    }

    /// The reserved slot follows the work, not a particular thread. Any sleeper
    /// can accept a single urgent read woken by notify_one.
    fn may(&self, lane: usize) -> bool {
        let Some(most) = self.most else { return true };
        if self.reserve {
            return lane == URGENT || self.active[SOON] + self.active[SOMETIME] < most;
        }
        lane != SOMETIME || self.active[SOMETIME] < most || self.pressed.is_none_or(|at| at.elapsed() >= Self::PRESSED)
    }

    /// A thread is through with what it took from this lane.
    fn over(&mut self, lane: usize) {
        self.active[lane] = self.active[lane].saturating_sub(1);
    }

    /// Somebody who sleeps could do something: he may have found only what he was not to begin.
    fn spare(&self) -> bool {
        self.most.is_some()
            && (!self.waiting[SOMETIME].is_empty() && self.may(SOMETIME)
                || self.reserve && !self.waiting[SOON].is_empty() && self.may(SOON))
    }

    fn next(&mut self) -> Option<Underway> {
        // Never make the first urgent reader repay old debt. The other readers
        // still use the weighted prices so a steady urgent stream cannot starve I/O.
        let lane = if self.reserve && self.most.is_some() && self.active[URGENT] == 0 && !self.waiting[URGENT].is_empty() {
            URGENT
        } else {
            (0..3).filter(|&lane| !self.waiting[lane].is_empty() && self.may(lane)).min_by_key(|&lane| self.paid[lane])?
        };
        let first = if lane == URGENT { self.awaited() } else { None };
        if lane == URGENT {
            self.before = self.before.map(|n| if first.is_some() { n + 1 } else { 0 });
        }
        let next = self.waiting[lane].take(lane, first.unwrap_or(0))?;
        self.paid[lane] += next.cost() * Self::PRICE[lane];
        self.active[lane] += 1;
        Some(next)
    }

    fn waiting(&self) -> usize {
        self.waiting.iter().map(Queue::len).sum()
    }

    /// Whether the helpers have something to do: much is waiting, or something urgent does and none of the `workers` is free for it.
    fn want_help(&self, workers: usize, read_help: bool) -> bool {
        if !read_help {
            return self.waiting() >= workers * 4;
        }
        self.waiting() >= (workers * 2).max(4) || self.busy >= workers && [URGENT, SOON].iter().any(|&lane| !self.waiting[lane].is_empty())
    }

    /// Group consecutive pieces without crossing a completion boundary.
    fn group(&mut self, first: &Underway, cached: impl Fn(&Read) -> bool) -> Vec<Underway> {
        const MAX_SPAN: u64 = 256 << 10;
        const MAX_GAP: u64 = 4 << 10;
        const MAX_PIECES: usize = 8;
        const MAX_UNPACKED: u64 = 512 << 10;
        let Some((file, from, mut end)) = first.piece().filter(|_| !cached(&first.read)) else {
            return Vec::new();
        };
        let queue = &mut self.waiting[first.lane];
        let mut group = Vec::new();
        let mut unpacked = u64::from(first.read.bytes);
        while group.len() + 1 < MAX_PIECES {
            let Some((next, _)) = queue.head(0).filter(|(next, _)| Arc::ptr_eq(&first.left, &next.left)) else {
                break;
            };
            let Some((other, at, next_end)) = next.piece() else {
                break;
            };
            if !std::ptr::eq(file, other) || at < end || at - end > MAX_GAP || next_end - from > MAX_SPAN || cached(&next.read) {
                break;
            }
            unpacked += u64::from(next.read.bytes);
            if unpacked > MAX_UNPACKED {
                break;
            }
            let next = queue.take(first.lane, 0).unwrap();
            self.paid[first.lane] += next.cost() * Self::PRICE[first.lane];
            group.push(next);
            end = next_end;
        }
        group
    }

    /// What comes behind this one, as far as anyone knows by now.
    fn behind(&self, lane: usize, guard: bool) -> Option<Read> {
        if guard && self.waiting[..lane].iter().any(|q| !q.is_empty()) {
            return None;
        }
        self.waiting[lane].head(0).map(|(next, _)| next.read)
    }
}

fn group_runs(reads: &mut [Underway]) {
    for run in reads.chunk_by_mut(|a, b| Arc::ptr_eq(&a.left, &b.left)) {
        for (i, piece) in run.iter_mut().rev().enumerate() {
            piece.run = i + 1;
        }
    }
}

/// The bytes something is being read into, for whoever wants to give that memory to somebody else.
#[derive(Default)]
struct Places {
    /// By where they begin (and by the read's number: there may be two), up to [`Places::SHORT`] bytes of them.
    short: BTreeMap<(usize, u64), usize>,
    long: Vec<(usize, u64, usize)>,
}

impl Places {
    const SHORT: usize = 1 << 20;

    fn add(&mut self, at: usize, number: u64, bytes: usize) {
        if bytes <= Self::SHORT {
            self.short.insert((at, number), bytes);
        } else {
            self.long.push((at, number, bytes));
        }
    }

    fn remove(&mut self, at: usize, number: u64) {
        if self.short.remove(&(at, number)).is_none() {
            self.long.retain(|&(_, other, _)| other != number);
        }
    }

    fn any_in(&self, at: usize, bytes: usize) -> bool {
        let end = at.saturating_add(bytes);
        let meets = |from: usize, bytes: usize| from < end && from.saturating_add(bytes) > at;
        let first = at.saturating_sub(Self::SHORT);
        self.short.range((first, 0)..(end, 0)).any(|(&(from, _), &bytes)| meets(from, bytes)) || self.long.iter().any(|&(from, _, bytes)| meets(from, bytes))
    }
}

/// What has been done since the last time somebody asked.
#[derive(Default)]
struct Counts {
    reads: AtomicU64,
    stored: AtomicU64,
    bytes: AtomicU64,
    kept: AtomicU64,
    reading: AtomicU64,
    unpacking: AtomicU64,
    /// The longest a read has waited for its turn, in microseconds.
    waited: AtomicU64,
    started: [AtomicU64; 3],
    queue_us: [AtomicU64; 3],
    blocked: AtomicU64,
    prefetch_us: AtomicU64,
    to_decode_us: AtomicU64,
    zlib_us: AtomicU64,
    bcpack_us: AtomicU64,
    failed: AtomicU64,
    helped: AtomicU64,
    late: AtomicU64,
    grouped: AtomicU64,
    recovered: AtomicU64,
}

/// The threads and what they have to do.
struct Reads {
    lanes: Mutex<Lanes>,
    more: Condvar,
    help: Condvar,
    workers: usize,
    helpers: usize,
    opt: bool,
    read_help: bool,
    group_reads: bool,
    read_retry: bool,
    group_runs: bool,
    lazy_places: bool,
    guard: bool,
    unpin: bool,
    shield: ReaderShield,
    places: Mutex<Places>,
    numbers: AtomicU64,
    store: Option<Store>,
    warm: Warm,
    tables: Option<Tables>,
    counts: Counts,
}

static READS: OnceLock<Reads> = OnceLock::new();

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a thread keeps for its reads.
#[derive(Default)]
struct Room {
    packed: Vec<u8>,
    other: Vec<u8>,
    unpacker: Option<larp_deflate::Decompressor>,
    experiment_worker: bool,
}

/// Restore the actual calling-thread rank even on failures.
pub(super) struct ReadRank(THREAD_PRIORITY);

impl ReadRank {
    pub(super) fn for_disk(enabled: bool) -> Option<Self> {
        if !enabled {
            return None;
        }
        // SAFETY: query only the calling thread.
        let previous = unsafe { GetThreadPriority(GetCurrentThread()) };
        (previous < THREAD_PRIORITY_ABOVE_NORMAL).then(|| Self::set(THREAD_PRIORITY_ABOVE_NORMAL)).flatten()
    }

    pub(super) fn set(rank: THREAD_PRIORITY) -> Option<Self> {
        // SAFETY: only the calling thread's rank is affected.
        unsafe {
            let thread = GetCurrentThread();
            let previous = GetThreadPriority(thread);
            (previous != i32::MAX && SetThreadPriority(thread, rank) != 0).then(|| Self(previous))
        }
    }
}

impl Drop for ReadRank {
    fn drop(&mut self) {
        // SAFETY: the guard stays on the originating thread.
        unsafe { SetThreadPriority(GetCurrentThread(), self.0) };
    }
}

const LATE: Duration = Duration::from_millis(500);

fn helper_unpack_rank(lane: usize, waited: Duration) -> THREAD_PRIORITY {
    if lane == URGENT || waited >= LATE { THREAD_PRIORITY_NORMAL } else { THREAD_PRIORITY_BELOW_NORMAL }
}

/// Computes the single hoisted group priority for a helper batch (strictly `<= THREAD_PRIORITY_NORMAL` so helpers
/// never preempt frame/recording threads while replacing up to 16 per-piece `SetThreadPriority` syscalls with 1 pair).
fn helper_group_unpack_rank(items: impl IntoIterator<Item = (usize, Duration)>) -> THREAD_PRIORITY {
    if items.into_iter().any(|(lane, waited)| lane == URGENT || waited >= LATE) {
        THREAD_PRIORITY_NORMAL
    } else {
        THREAD_PRIORITY_BELOW_NORMAL
    }
}

fn env_on(name: &str) -> bool {
    !std::env::var(name).is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

fn local_proxy(found: impl FnMut(&str) -> bool) -> bool {
    ["winmm.dll", "version.dll", "dinput8.dll"].into_iter().any(found)
}

impl Room {
    const KEPT: usize = 16 << 20;

    /// What only one read in many has needed goes again.
    fn tidy(&mut self) {
        for buffer in [&mut self.packed, &mut self.other] {
            if buffer.capacity() > Self::KEPT {
                *buffer = Vec::new();
            }
        }
    }
}

/// What is wrong with a read.
enum Wrong {
    /// Its bytes are not to be had.
    Gone(String),
    /// They make no sense.
    Damaged(String),
}

impl<T: Into<String>> From<T> for Wrong {
    fn from(why: T) -> Wrong {
        Wrong::Damaged(why.into())
    }
}

/// The first so many bytes of a buffer, which grows for them. Where the PC has no memory left for that, `free` gives back what can be done without, and
/// it is tried once more; none: there is none then either. (From Tequila's `crates/larp-hle/src/modules/dstorage.rs`, GPL-3.0-or-later.)
fn part(buffer: &mut Vec<u8>, bytes: usize, free: impl FnOnce()) -> Option<&mut [u8]> {
    if buffer.len() < bytes {
        // Doubling a 9 MiB buffer for a 10 MiB read would make tidy discard it immediately.
        // Keep geometric growth up to the limit and ask only for the bytes needed above it.
        let room = if bytes > buffer.capacity() && buffer.capacity() > Room::KEPT / 2 && pool_opt() {
            buffer.try_reserve_exact(bytes.max(Room::KEPT) - buffer.len())
        } else {
            buffer.try_reserve(bytes - buffer.len())
        };
        if room.is_err() {
            *buffer = Vec::new();
            free();
            buffer.try_reserve_exact(bytes).ok()?;
        }
        buffer.resize(bytes, 0);
    }
    Some(&mut buffer[..bytes])
}

/// What [`Lanes::before`] begins with, as the player says.
fn ordered(asked: Option<&str>) -> Option<u32> {
    let off = asked.is_some_and(|v| ["0", "off", "false", "no"].iter().any(|w| v.trim().eq_ignore_ascii_case(w)));
    (!off).then_some(0)
}

pub(super) fn enabled(name: &str) -> bool {
    shield::on(std::env::var(name).ok().as_deref(), true)
}

pub(super) fn dstorage_opt() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| enabled("LARP_PC_DSTORAGE_OPT"))
}

fn read_help_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| enabled("PROSECCO_READ_HELP"))
}

pub(super) fn pool_opt() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| enabled("LARP_PC_STREAM_POOL_OPT"))
}

/// Size the automatic pool using the whole process, including CPUs outside the frame mask.
/// LARP_PC_READ_WORKERS=0 keeps Native's base pool. An explicit size still wins.
fn workers(base: usize, logical: usize, scale: bool, asked: Option<&str>) -> usize {
    match asked.and_then(|v| v.trim().parse::<usize>().ok()) {
        Some(0) => return base.max(1),
        Some(n) => return n.min(16),
        None => {}
    }
    let floor = match logical {
        20.. => 8,
        16.. if scale => 6,
        12.. if scale => 5,
        _ => 1,
    };
    let count = base.max(floor);
    if scale && logical != 0 { count.min((logical / 2).max(1)) } else { count }
}

/// How many of the threads may do what is wanted sometime while the rest keeps coming. (With fewer than three, one is too many to go without.)
/// `LARP_PC_FILES_OPT2=0`: all of them.
fn background(workers: usize, on: bool) -> Option<usize> {
    (on && workers >= 3).then(|| workers - 1)
}

#[derive(Clone, Copy)]
enum ReaderShield {
    Late { large: bool },
    UrgentMips,
    Full,
}

impl ReaderShield {
    fn new(logical: usize, frame_threads: usize, scale: bool, asked: Option<&str>) -> Self {
        let large = frame_threads > 16;
        if shield::on(asked, large) {
            Self::Full
        } else if scale && logical >= 12 && shield::on(asked, true) {
            // On a smaller frame mask, lift just reader zero for urgent textures.
            Self::UrgentMips
        } else {
            Self::Late { large }
        }
    }

    fn lift(self, reader: usize, urgent: bool, texture: bool, waited: Duration) -> shield::Lift {
        let (on, large) = match self {
            Self::Late { large } => (false, large),
            Self::UrgentMips => (reader == 0 && urgent && texture, false),
            Self::Full => (true, true),
        };
        // Lift::Most requests HIGHEST. Keep every reader at or below ABOVE_NORMAL.
        match shield::lift(on, large, reader, urgent, texture, waited) {
            shield::Lift::No => shield::Lift::No,
            shield::Lift::Step | shield::Lift::Most => shield::Lift::Step,
        }
    }
}

impl Reads {
    fn new(workers: usize, store: Option<Store>) -> Reads {
        Self::with_shield(workers, store, ReaderShield::Late { large: false })
    }

    fn with_shield(workers: usize, store: Option<Store>, shield: ReaderShield) -> Reads {
        let workers = workers.max(1);
        let helpers = if env_on("LARP_LOAD_WORKERS") { workers.max(4) } else { 0 };
        let want_group = env_on("LARP_GROUP_READS");
        let want_retry = env_on("LARP_READ_RETRY");
        // Be conservative about local proxy files, including those loaded after
        // the archive workers start. Never look in Windows' system directory.
        let program = std::env::current_exe().ok();
        let modded = !crate::mods::blamed(String::new()).is_empty()
            || local_proxy(|name| {
                crate::mods::beside(name).is_some_and(|path| path.is_file())
                    || program.as_deref().and_then(std::path::Path::parent).is_some_and(|dir| dir.join(name).is_file())
            });
        if modded && (want_group || want_retry) {
            tracing::info!("files: mod or local proxy detected, grouping and unbuffered read retry skipped");
        }
        let tables = Tables::builtin().inspect_err(|why| tracing::error!("files: no packed texture can be read: {why:?}")).ok();
        let opt = dstorage_opt();
        let group_runs = enabled("LARP_PC_READ_BATCH");
        Reads {
            lanes: Mutex::new(Lanes {
                before: ordered(std::env::var("LARP_DSTORAGE_BARRIER_PRIO").ok().as_deref()),
                rebase: enabled("LARP_PC_READ_REBASE"),
                ..Lanes::new(opt, group_runs)
            }),
            more: Condvar::new(),
            help: Condvar::new(),
            workers,
            helpers,
            opt,
            read_help: read_help_on(),
            group_reads: want_group && !modded,
            read_retry: want_retry && !modded,
            group_runs,
            lazy_places: enabled("LARP_PC_READ_PLACES"),
            guard: enabled("LARP_PC_PREFETCH_GUARD"),
            unpin: shield::on(std::env::var("LARP_PC_READ_UNPIN").ok().as_deref(), false),
            shield,
            places: Mutex::default(),
            numbers: AtomicU64::new(1),
            store,
            warm: Warm::asked(),
            tables,
            counts: Counts::default(),
        }
    }

    /// Begins with these, when their turn comes.
    fn start(&self, lane: usize, mut reads: Vec<Underway>) {
        if self.group_runs && lane == URGENT {
            group_runs(&mut reads);
        }
        let first = self.numbers.fetch_add(reads.len() as u64, Relaxed);
        {
            // Texture-only batches never use the pool's destination index. Publish all
            // other destinations under one guard before making any reads runnable.
            let mut places = (!self.lazy_places).then(|| lock(&self.places));
            for (underway, number) in reads.iter_mut().zip(first..) {
                if matches!(underway.landing, Landing::There) {
                    underway.number = number;
                    places.get_or_insert_with(|| lock(&self.places)).add(underway.read.to, number, underway.read.bytes as usize);
                }
            }
        }
        let n = reads.len();
        let wake_helpers = {
            let mut lanes = lock(&self.lanes);
            lanes.submit(lane, reads);
            self.helpers != 0 && lanes.want_help(self.workers, self.read_help)
        };
        if n == 1 { self.more.notify_one() } else { self.more.notify_all() }
        if wake_helpers {
            self.help.notify_all();
        }
    }

    /// Helpers participate only while they are wanted ([`Lanes::want_help`]).
    fn work(&self, reader: usize) {
        /// RAII guard so a panic while executing a read can never leak `active[lane]` or `busy`.
        struct ActiveGuard<'a> {
            lanes: &'a Mutex<Lanes>,
            lane: Option<usize>,
            regular_busy: bool,
        }
        impl Drop for ActiveGuard<'_> {
            fn drop(&mut self) {
                if self.lane.is_some() || self.regular_busy {
                    let mut lanes = lock(self.lanes);
                    if let Some(lane) = self.lane.take() {
                        lanes.over(lane);
                    }
                    if std::mem::take(&mut self.regular_busy) {
                        lanes.busy = lanes.busy.saturating_sub(1);
                    }
                }
            }
        }
        let helper = reader >= self.workers;
        // Wave D2.9.3: keep primary decode workers (`0..self.workers`) at `THREAD_PRIORITY_NORMAL` (never starved
        // behind CPU-heavy recording/job waves) while biasing burst helper workers (`>= self.workers`) to `BELOW_NORMAL`
        // with automatic `> 4 ms` `URGENT` priority lift.
        if helper {
            crate::engine::placement::bias_background_thread(reader);
        }
        let zen4_bg = should_bias_reader_bg(reader, self.workers, crate::engine::placement::zen4_placement_active());
        let prio_opt = read_priority_opt_on();
        let demote_hold = if prio_opt { urgent_demote_hold() } else { Duration::ZERO };
        URGENT_LIFTED.set(false);
        URGENT_LIFT_UNTIL.set(None);
        let drop_raised = |raised: &mut Option<shield::Raised>| {
            if raised.take().is_some() && zen4_bg && !URGENT_LIFTED.get() {
                // SAFETY: this worker's own thread; shield::end() resets to NORMAL, restore Zen 4 background priority.
                unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
            }
        };
        let mut room = Room { experiment_worker: self.helpers != 0, ..Room::default() };
        let mut together = Vec::new();
        let mut active = ActiveGuard { lanes: &self.lanes, lane: None, regular_busy: false };
        let mut raised = None;
        loop {
            let (next, group, behind, spare) = {
                // Carry a step only across an uncontended handoff. Never sleep
                // or wait for a producer at elevated priority.
                let mut lanes = if raised.is_some() {
                    self.lanes.try_lock().unwrap_or_else(|_| {
                        drop_raised(&mut raised);
                        lock(&self.lanes)
                    })
                } else {
                    lock(&self.lanes)
                };
                if let Some(lane) = active.lane.take() {
                    lanes.over(lane);
                }
                if std::mem::take(&mut active.regular_busy) {
                    lanes.busy = lanes.busy.saturating_sub(1);
                }
                let next = loop {
                    let hold_expired = URGENT_LIFT_UNTIL.get().is_none_or(|until| Instant::now() >= until);
                    if urgent_drain_demote_with_hold(zen4_bg, URGENT_LIFTED.get(), lanes.waiting[URGENT].is_empty(), hold_expired, prio_opt)
                        && raised.is_none()
                    {
                        drop(lanes);
                        URGENT_LIFTED.set(false);
                        URGENT_LIFT_UNTIL.set(None);
                        // SAFETY: this worker's own thread; urgent queue is empty and hold expired so restore BELOW_NORMAL off-lock.
                        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
                        lanes = lock(&self.lanes);
                        continue;
                    }
                    if (!helper || lanes.want_help(self.workers, self.read_help))
                        && let Some(next) = lanes.next()
                    {
                        break next;
                    }
                    if raised.is_some() {
                        // Demotion may deschedule us immediately. Release the lock
                        // first, then recheck the predicate to avoid a lost wake.
                        drop(lanes);
                        drop_raised(&mut raised);
                        lanes = lock(&self.lanes);
                        continue;
                    }
                    if prio_opt && zen4_bg && URGENT_LIFTED.get() {
                        // Never sleep on the condvar while lifted; drop lock first to avoid a lost wake.
                        drop(lanes);
                        URGENT_LIFTED.set(false);
                        URGENT_LIFT_UNTIL.set(None);
                        // SAFETY: this worker's own thread; restoring BELOW_NORMAL before sleeping.
                        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
                        lanes = lock(&self.lanes);
                        continue;
                    }
                    if helper && (0..3).any(|lane| !lanes.waiting[lane].is_empty() && lanes.may(lane)) {
                        // Helper just released a lower-lane concurrency slot (`lanes.over(lane)`) or
                        // declined remaining work because `want_help` turned false; wake a sleeping
                        // regular worker on `self.more` so queued reads can never stall on lost wake.
                        self.more.notify_one();
                    }
                    let wakes = if helper { &self.help } else { &self.more };
                    lanes = wakes.wait(lanes).unwrap_or_else(|e| e.into_inner());
                };
                active.lane = Some(next.lane);
                if !helper {
                    active.regular_busy = true;
                    lanes.busy += 1;
                    // (What came while one of us was free may have woken nobody else.)
                    if self.helpers != 0 && self.read_help && lanes.busy == self.workers && lanes.want_help(self.workers, true) {
                        self.help.notify_all();
                    }
                }
                let group_threshold = if self.read_help { self.workers } else { self.workers + self.helpers };
                let group = if self.group_reads && lanes.waiting() > group_threshold {
                    lanes.group(&next, |read| self.streamed(read).is_some_and(|key| self.warm.has(&key)))
                } else {
                    Vec::new()
                };
                let behind = lanes.behind(next.lane, self.guard);
                let spare = lanes.spare();
                (next, group, behind, spare)
            };
            if spare {
                self.more.notify_one();
            }
            let now_pick = Instant::now();
            let pick_waited_us = now_pick.saturating_duration_since(next.queued).as_micros() as u64;
            if urgent_pick_lift_action(zen4_bg, URGENT_LIFTED.get(), next.lane == URGENT, pick_waited_us) {
                URGENT_LIFTED.set(true);
                if !demote_hold.is_zero() {
                    URGENT_LIFT_UNTIL.set(Some(now_pick + demote_hold));
                }
                URGENT_PRIORITY_LIFTS.fetch_add(1, Relaxed);
                if raised.is_none() {
                    // SAFETY: this worker's own thread; temporarily lift for urgent batch drain.
                    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_NORMAL) };
                }
            } else if !demote_hold.is_zero() && zen4_bg && URGENT_LIFTED.get() && next.lane == URGENT {
                URGENT_LIFT_UNTIL.set(Some(now_pick + demote_hold));
            }
            let mut behind = behind;
            if !group.is_empty() && let Some(read) = behind.take() {
                let began = Instant::now();
                self.soon(&read);
                self.counts.prefetch_us.fetch_max(began.elapsed().as_micros() as u64, Relaxed);
            }
            let file_read = self.read_group(&next, &group, &mut together);
            let _group_helper_rank = if prio_opt && helper {
                let now_grp = Instant::now();
                let rank = helper_group_unpack_rank(
                    std::iter::once(&next)
                        .chain(group.iter())
                        .map(|o| (o.lane, now_grp.saturating_duration_since(o.since))),
                );
                // If Zen 4 urgent-lift already holds this helper at NORMAL (and not shield-raised), skip redundant syscall!
                if zen4_bg && URGENT_LIFTED.get() && raised.is_none() && rank == THREAD_PRIORITY_NORMAL {
                    None
                } else {
                    ReadRank::set(rank)
                }
            } else {
                None
            };
            for one in std::iter::once(next).chain(group) {
                let now = Instant::now();
                let waited = now.saturating_duration_since(one.since);
                let queued = now.saturating_duration_since(one.queued);
                self.counts.started[one.lane].fetch_add(1, Relaxed);
                self.counts.queue_us[one.lane].fetch_max(queued.as_micros() as u64, Relaxed);
                self.counts.waited.fetch_max(waited.as_micros() as u64, Relaxed);
                self.counts.late.fetch_add(u64::from(waited >= LATE), Relaxed);
                self.counts.helped.fetch_add(u64::from(helper), Relaxed);
                let texture = matches!(one.landing, Landing::Texture(..));
                let urgent = one.lane != SOMETIME;
                let critical = one.left.asked.load(Relaxed) != 0 || shield::late(urgent, waited) || urgent && texture;
                let carry = self.opt && one.lane == URGENT && !helper;
                if !carry {
                    drop_raised(&mut raised);
                }
                crate::engine::placement::behind(!(self.unpin && critical && reader < shield::READERS));
                let lift = self.shield.lift(reader, urgent, texture, waited);
                let prev_raised = raised.is_some();
                shield::adjust(&mut raised, lift);
                if prev_raised && raised.is_none() && zen4_bg && !URGENT_LIFTED.get() {
                    // SAFETY: this worker's own thread; shield::end() resets to NORMAL, restore Zen 4 background priority.
                    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
                }
                let helper_rank = if !prio_opt && helper { ReadRank::set(helper_unpack_rank(one.lane, waited)) } else { None };
                super::quiet::next(urgent, texture);
                let delayed = carry && queued >= Duration::from_millis(1);
                if (!self.guard || !(critical || delayed))
                    && let Some(read) = behind.take()
                {
                    let began = Instant::now();
                    self.soon(&read);
                    self.counts.prefetch_us.fetch_max(began.elapsed().as_micros() as u64, Relaxed);
                }
                let packed = file_read.and_then(|from| {
                    let (_, at, end) = one.piece()?;
                    together.get((at - from) as usize..(end - from) as usize)
                });
                self.finish(one, &mut room, packed);
                drop(helper_rank);
                if !carry {
                    drop_raised(&mut raised);
                }
            }
        }
    }

    fn read_group(&self, first: &Underway, group: &[Underway], packed: &mut Vec<u8>) -> Option<u64> {
        let (_, _, end) = group.last()?.piece()?;
        let (file, from, _) = first.piece()?;
        let bytes = part(packed, (end - from) as usize, || {})?;
        let began = Instant::now();
        let texture = matches!(first.landing, Landing::Texture(..));
        super::quiet::next(first.lane != SOMETIME, texture);
        let read = file.read_once(from, bytes, self.helpers != 0);
        self.counts.reading.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        if read.is_ok() {
            self.counts.grouped.fetch_add(group.len() as u64, Relaxed);
            Some(from)
        } else {
            None
        }
    }

    /// Complete each landing and signal each request individually.
    fn finish(&self, underway: Underway, room: &mut Room, packed: Option<&[u8]>) {
        let Underway { read, landing, left, number, queued, .. } = underway;
        let there = matches!(landing, Landing::There);
        let ok = !matches!(landing, Landing::Across) && self.do_it(&read, room, packed, queued);
        self.counts.reads.fetch_add(1, Relaxed);
        if !ok {
            self.counts.failed.fetch_add(1, Relaxed);
        }
        landed(landing, read.bytes as usize, ok);
        // Inline reads (number zero) were never registered.
        if there && (number != 0 || !self.lazy_places) {
            lock(&self.places).remove(read.to, number);
        }
        left.one_less(ok);
    }

    fn soon(&self, read: &Read) {
        let Source::File(file, at) = read.from else { return };
        // (Of what was kept the file's own bytes are not read.)
        let kept = match (read.packing, &self.store) {
            (Packing::Blocks(format), Some(store)) => store.has(&Key::new(file, at, read.stored, read.bytes, format)),
            (Packing::Stream, _) => self.streamed(read).is_some_and(|key| self.warm.has(&key)),
            _ => false,
        };
        if !kept && read.bytes != 0 && read.to != 0 {
            file.soon(at, read.stored.into());
        }
    }

    /// Whether the bytes are in their place. If not, there are noughts.
    fn do_it(&self, read: &Read, room: &mut Room, packed: Option<&[u8]>, queued: Instant) -> bool {
        if read.bytes == 0 {
            return true;
        }
        if read.to == 0 {
            said(read, "there is no place for it");
            return false;
        }
        // SAFETY: the place is the engine's for this read, or the renderer's, which has as many bytes; nobody else touches it until it has landed.
        let out = unsafe { std::slice::from_raw_parts_mut(read.to as *mut u8, read.bytes as usize) };
        let mut why = String::new();
        let mut damaged = false;
        // If the grouped bytes fail to decode, retry that piece through the ordinary read path.
        for bytes in packed.into_iter().map(Some).chain([None, None]) {
            let done = self.unpacked(read, out, room, bytes, queued);
            room.tidy();
            match done {
                Ok(n) => return self.record_success(read, out, n),
                Err(Wrong::Damaged(wrong)) => {
                    why = wrong;
                    damaged = bytes.is_none();
                }
                Err(Wrong::Gone(wrong)) => {
                    why = wrong;
                    damaged = false;
                    break;
                }
            }
        }
        if self.read_retry
            && damaged
            && read.packing != Packing::None
            && let Source::File(file, at) = read.from
        {
            let began = Instant::now();
            let bytes = file.from_drive(at, read.stored as usize);
            self.counts.reading.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
            match bytes {
                Ok(bytes) => {
                    let done = self.unpacked(read, out, room, Some(&bytes), queued);
                    room.tidy();
                    match done {
                        Ok(n) => {
                            if self.counts.recovered.fetch_add(1, Relaxed) == 0 {
                                tracing::warn!("files: {} at {at:#x} recovered with an unbuffered read after {why}", file.name);
                            }
                            return self.record_success(read, out, n);
                        }
                        Err(Wrong::Damaged(wrong) | Wrong::Gone(wrong)) => {
                            why = format!("{why}; unbuffered bytes could not be unpacked: {wrong}");
                        }
                    }
                }
                Err(error) => why = format!("{why}; unbuffered read failed: {error}"),
            }
        }
        said(read, &why);
        out.fill(0);
        false
    }

    fn record_success(&self, read: &Read, out: &mut [u8], bytes: usize) -> bool {
        out[bytes..].fill(0);
        self.counts.stored.fetch_add(u64::from(read.stored), Relaxed);
        self.counts.bytes.fetch_add(bytes as u64, Relaxed);
        true
    }

    /// How a stream's bytes are kept for a while ([`warm`]), if they are.
    fn streamed(&self, read: &Read) -> Option<warm::Key> {
        if read.packing != Packing::Stream || read.stored == 0 || !self.warm.takes(read.bytes as usize) {
            return None;
        }
        Some(match read.from {
            Source::File(file, at) => warm::Key::File(Key::new(file, at, read.stored, read.bytes, 0)),
            // SAFETY: the engine's memory, which has as many bytes until the read has landed.
            Source::Memory(at) => warm::Key::of_memory(unsafe { std::slice::from_raw_parts(at as *const u8, read.stored as usize) }, read.bytes),
        })
    }

    /// Fills `out` from its beginning on, and says how far.
    fn unpacked(&self, read: &Read, out: &mut [u8], room: &mut Room, supplied: Option<&[u8]>, queued: Instant) -> Result<usize, Wrong> {
        let stored = read.stored as usize;
        if read.packing == Packing::None {
            let out = out.get_mut(..stored).ok_or("it is longer than its place")?;
            if let Some(bytes) = supplied {
                out.copy_from_slice(bytes);
            } else {
                self.have(read, out, room.experiment_worker)?;
            }
            return Ok(stored);
        }
        let stream = self.streamed(read);
        if let Some(n) = stream.as_ref().and_then(|key| self.warm.get(key, out)) {
            return Ok(n);
        }
        let Room { packed, other, unpacker, experiment_worker } = room;
        let key = match (read.packing, read.from, &self.store) {
            (Packing::Blocks(format), Source::File(file, at), Some(store)) => {
                let key = Key::new(file, at, read.stored, read.bytes, format);
                let began = Instant::now();
                let n = store.get(&key, &file.name, out, other);
                self.counts.reading.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
                if let Some(n) = n {
                    self.counts.kept.fetch_add(1, Relaxed);
                    return Ok(n);
                }
                Some((store, key, file))
            }
            _ => None,
        };
        let packed = if let Some(bytes) = supplied {
            bytes
        } else {
            match read.from {
                // SAFETY: the engine's memory, which has as many bytes until the read has landed.
                Source::Memory(at) => unsafe { std::slice::from_raw_parts(at as *const u8, stored) },
                Source::File(..) => {
                    let free = || {
                        *other = Vec::new();
                        self.warm.let_go();
                        if let Some(store) = &self.store {
                            store.let_go();
                        }
                    };
                    let packed = part(packed, stored, free).ok_or_else(|| Wrong::Gone("the PC has no memory left for it".into()))?;
                    self.have(read, packed, *experiment_worker)?;
                    &*packed
                }
            }
        };
        let began = Instant::now();
        let decoding = || {
            let now = Instant::now();
            self.counts.to_decode_us.fetch_max(now.saturating_duration_since(queued).as_micros() as u64, Relaxed);
            now
        };
        let n = match read.packing {
            Packing::Blocks(format) => {
                let tables = self.tables.as_ref().ok_or_else(|| Wrong::Gone("there are no tables for it".into()))?;
                let since = decoding();
                let decoded = bcpack::decode(format, packed, out, tables);
                self.counts.bcpack_us.fetch_max(since.elapsed().as_micros() as u64, Relaxed);
                decoded.map(|()| out.len()).map_err(|e| format!("a packed texture: {e:?}"))
            }
            _ => {
                if unpacker.is_none() {
                    *unpacker = larp_deflate::Decompressor::new();
                }
                let unpacker = unpacker.as_mut().ok_or_else(|| Wrong::Gone("no memory to unpack it".into()))?;
                // (What is kept is unpacked beside its place: the card's memory is slow to read.)
                let mut room = stream.and_then(|key| Some((key, self.warm.room(&key, out.len())?)));
                let since = decoding();
                let decoded = match &mut room {
                    Some((_, there)) if self.warm.uninit => unpacker.zlib_uninit(packed, &mut there.spare_capacity_mut()[..out.len()]),
                    Some((_, there)) => unpacker.zlib(packed, there),
                    None => unpacker.zlib(packed, out),
                };
                self.counts.zlib_us.fetch_max(since.elapsed().as_micros() as u64, Relaxed);
                let n = decoded.map_err(|e| format!("a packed stream: {e:?}"))?;
                if let Some((key, mut there)) = room {
                    // SAFETY: only a successful libdeflate result guarantees that exactly
                    // this prefix is initialized. The rest is never copied or cached.
                    unsafe { there.set_len(n) };
                    out[..n].copy_from_slice(&there);
                    self.warm.put(key, there);
                }
                Ok(n)
            }
        }?;
        self.counts.unpacking.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        if let Some((store, key, file)) = key {
            store.keep(key, &file.name, &out[..n]);
        }
        Ok(n)
    }

    /// The bytes as they are stored.
    fn have(&self, read: &Read, out: &mut [u8], experiment_worker: bool) -> Result<(), Wrong> {
        match read.from {
            Source::File(file, at) => {
                let began = Instant::now();
                file.read_ranked(at, out, experiment_worker).map_err(|e| Wrong::Gone(e.to_string()))?;
                self.counts.reading.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
            }
            // SAFETY: the engine's memory, which has as many bytes until the read has landed.
            Source::Memory(at) => out.copy_from_slice(unsafe { std::slice::from_raw_parts(at as *const u8, out.len()) }),
        }
        Ok(())
    }
}

/// A read went wrong.
fn said(read: &Read, why: &str) {
    static SAID: AtomicU64 = AtomicU64::new(0);
    if SAID.fetch_add(1, Relaxed) < 32 {
        let from = match read.from {
            Source::File(file, at) => format!("{} at {at:#x}", file.name),
            Source::Memory(at) => format!("memory at {at:#x}"),
        };
        tracing::error!("files: {} bytes of {from} ({:?}, {} unpacked) cannot be read: {why}", read.stored, read.packing, read.bytes);
    }
}

fn reads() -> &'static Reads {
    READS.get().expect("the threads are there before the game")
}

/// Begins with these, when their turn comes.
pub(super) fn start(lane: usize, all: Vec<Underway>) {
    reads().start(lane, all);
}

/// Does these, comes back when all of them are done, and says whether all of them worked.
pub(super) fn now(all: Vec<Read>) -> bool {
    thread_local! {
        static ROOM: std::cell::RefCell<Room> = std::cell::RefCell::default();
    }
    /// So many whoever asks does alone: the threads would not have woken up sooner.
    const ALONE: usize = 2;
    let left = Arc::new(Left::default());
    left.add(all.len());
    let mut all: Vec<Underway> = all.into_iter().map(|read| Underway::new(read, left.clone())).collect();
    let mine = if all.len() <= ALONE { all.split_off(0) } else { Vec::new() };
    if !all.is_empty() {
        left.ask();
        start(URGENT, all);
    }
    for read in mine {
        ROOM.with_borrow_mut(|room| reads().finish(read, room, None));
    }
    left.wait();
    left.failed.load(SeqCst) == 0
}

/// Whether something is being read into these bytes.
pub(super) fn into(at: usize, bytes: usize) -> bool {
    READS.get().is_some_and(|reads| lock(&reads.places).any_in(at, bytes))
}

/// How it goes, for the log.
pub(super) fn line() -> String {
    let Some(reads) = READS.get() else {
        return "files: none yet".into();
    };
    let take = |count: &AtomicU64| count.swap(0, Relaxed);
    let (counts, mb) = (&reads.counts, |bytes: u64| bytes as f64 / (1 << 20) as f64);
    let waiting = lock(&reads.lanes).waiting();
    format!(
        "files: {} reads, {:.1} MiB to {:.1} MiB, {} textures as they were kept, {}; {} ms reading, {} ms unpacking, {} ms the longest wait, {waiting} waiting, {} tried again, {} failed; {} by helpers, {} late, {} grouped, {} unbuffered recoveries; {}; \
         urgent={} soon={} background={} urgent_queue_max_us={} soon_queue_max_us={} background_queue_max_us={} caller_wait_max_us={} \
         prefetch_max_us={} to_decode_max_us={} zlib_max_us={} bcpack_max_us={} {} urgent_lifts={}",
        take(&counts.reads),
        mb(take(&counts.stored)),
        mb(take(&counts.bytes)),
        take(&counts.kept),
        reads.warm.line(),
        take(&counts.reading) / 1000,
        take(&counts.unpacking) / 1000,
        take(&counts.waited) / 1000,
        super::files::AGAIN.load(Relaxed),
        take(&counts.failed),
        take(&counts.helped),
        take(&counts.late),
        take(&counts.grouped),
        take(&counts.recovered),
        reads.store.as_ref().map_or_else(|| "nothing is kept".into(), Store::line),
        take(&counts.started[URGENT]),
        take(&counts.started[SOON]),
        take(&counts.started[SOMETIME]),
        take(&counts.queue_us[URGENT]),
        take(&counts.queue_us[SOON]),
        take(&counts.queue_us[SOMETIME]),
        take(&counts.blocked),
        take(&counts.prefetch_us),
        take(&counts.to_decode_us),
        take(&counts.zlib_us),
        take(&counts.bcpack_us),
        shield::line(),
        URGENT_PRIORITY_LIFTS.swap(0, Relaxed),
    )
}

/// Starts the threads.
pub(super) fn install(threads: usize, store: Option<Store>) -> Result<(), String> {
    let logical = std::thread::available_parallelism().map_or(0, usize::from);
    let frame_threads = crate::engine::placement::frame_threads();
    let scale = enabled("LARP_PC_READS_SCALE");
    let shield = ReaderShield::new(logical, frame_threads, scale, std::env::var("LARP_DSTORAGE_SHIELD").ok().as_deref());
    let scaled = workers(threads, logical, scale, std::env::var("LARP_PC_READ_WORKERS").ok().as_deref());
    if READS.set(Reads::with_shield(scaled, store, shield)).is_err() {
        return Err("the threads that read are there already".into());
    }
    let config = reads();
    let bg = background(scaled, enabled("LARP_PC_FILES_OPT2"));
    lock(&config.lanes).most = bg;
    tracing::info!(
        workers = scaled,
        helpers = config.helpers,
        logical,
        base = threads,
        frame_threads,
        scale,
        background = bg,
        dstorage_opt = config.opt,
        read_help = config.read_help,
        batch = config.group_runs,
        grouped = config.group_reads,
        retry = config.read_retry,
        rebase = lock(&config.lanes).rebase,
        lazy_places = config.lazy_places,
        prefetch_guard = config.guard,
        unpin = config.unpin,
        shield = !matches!(shield, ReaderShield::Late { .. }),
        "files: the threads that read for a waiting frame are {}",
        match shield {
            ReaderShield::Full => "lifted",
            ReaderShield::UrgentMips => "lifted for urgent textures on reader 0 or for late reads",
            ReaderShield::Late { .. } => "lifted only for what is late",
        }
    );
    for i in 0..scaled + config.helpers {
        std::thread::Builder::new()
            .name(format!("pc-reads-{i}"))
            .spawn(move || reads().work(i))
            .map_err(|e| format!("a thread that reads files: {e}"))?;
    }
    if reads().store.is_some() {
        let helper_idx = scaled + config.helpers;
        std::thread::Builder::new()
            .name("pc-kept".into())
            .spawn(move || {
                crate::engine::placement::bias_background_thread(helper_idx);
                reads().store.as_ref().map(Store::work)
            })
            .map_err(|e| format!("the thread that keeps textures: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "reads_tests.rs"]
mod tests;

#[cfg(test)]
mod burst_tests {
    use super::*;

    #[test]
    fn growth_within_the_scratch_limit_survives_tidy() {
        let mut room = Room::default();
        let mib = 1 << 20;
        for bytes in [9 * mib, 10 * mib] {
            part(&mut room.packed, bytes, || panic!("unexpected allocation failure")).unwrap();
            room.tidy();
        }
        if pool_opt() {
            assert_eq!(room.packed.len(), 10 * mib);
            let at = room.packed.as_ptr();
            part(&mut room.packed, Room::KEPT, || panic!("already reserved")).unwrap();
            assert_eq!(room.packed.as_ptr(), at);
        }
        part(&mut room.packed, Room::KEPT + 1, || panic!("unexpected allocation failure")).unwrap();
        room.tidy();
        assert_eq!(room.packed.capacity(), 0);
    }

    fn piece(left: &Arc<Left>, number: u64) -> Underway {
        let read = Read { from: Source::Memory(0), stored: 0, packing: Packing::None, to: 0, bytes: 0 };
        Underway { number, ..Underway::new(read, left.clone()) }
    }

    #[test]
    fn both_inflate_paths_cache_only_verified_bytes_and_leave_the_tail_alone() {
        use super::super::files::tests::stream;
        let plain = vec![0x5a; 5000];
        let packed = stream(&plain);
        let mut reads = Reads::new(1, None);
        let mut room = Room::default();
        for uninit in [false, true] {
            reads.warm = Warm::new(1 << 20);
            reads.warm.uninit = uninit;
            let read = Read { from: Source::Memory(packed.as_ptr() as usize), stored: packed.len() as u32, packing: Packing::Stream, to: 0, bytes: 8192 };
            let mut out = [0xaa; 8192];
            let bad = Read { stored: read.stored - 1, ..read };
            assert!(reads.unpacked(&bad, &mut out, &mut room, None, Instant::now()).is_err());
            assert!(!reads.warm.has(&reads.streamed(&bad).unwrap()));
            assert_eq!(out, [0xaa; 8192]);
            for _ in 0..2 {
                out.fill(0xaa);
                assert_eq!(reads.unpacked(&read, &mut out, &mut room, None, Instant::now()).ok(), Some(plain.len()));
                assert_eq!(&out[..plain.len()], plain);
                assert!(out[plain.len()..].iter().all(|b| *b == 0xaa));
                assert!(reads.warm.has(&reads.streamed(&read).unwrap()));
            }
        }
    }

    #[test]
    fn automatic_reader_counts_and_rollback() {
        for (logical, base, scaled, previous) in [
            (8, 2, 2, 2),
            (12, 3, 5, 3),
            (15, 3, 5, 3),
            (16, 4, 6, 4),
            (19, 4, 6, 4),
            (20, 5, 8, 8),
            (24, 6, 8, 8),
        ] {
            assert_eq!(workers(base, logical, true, None), scaled);
            assert_eq!(workers(base, logical, false, None), previous);
        }
        assert_eq!(workers(4, 0, true, None), 4);
        assert_eq!(workers(2, 1, true, None), 1);
        for logical in 2..=64 {
            assert!(workers(16, logical, true, None) <= logical / 2);
        }
    }

    #[test]
    fn urgent_textures_on_reader_zero_use_the_logical_cpu_count() {
        use shield::Lift::{No, Step};
        for (logical, frames) in [(8, 8), (11, 11), (12, 8), (12, 12), (16, 16), (20, 12), (24, 16)] {
            let shield = ReaderShield::new(logical, frames, true, None);
            let previous = ReaderShield::new(logical, frames, false, None);
            assert_eq!(shield.lift(0, true, true, Duration::ZERO), if logical >= 12 { Step } else { No });
            assert_eq!(ReaderShield::new(logical, frames, true, Some("off")).lift(0, true, true, Duration::ZERO), No);
            assert_eq!(previous.lift(0, true, true, Duration::ZERO), No);
            for policy in [shield, previous] {
                assert_eq!(policy.lift(1, true, true, Duration::ZERO), No);
                assert_eq!(policy.lift(0, true, false, Duration::ZERO), No);
                assert_eq!(policy.lift(0, false, true, Duration::ZERO), No);
                assert_eq!(policy.lift(0, true, false, Duration::from_millis(10)), Step);
                assert_eq!(policy.lift(0, false, false, Duration::from_millis(30)), Step);
            }
        }
    }

    #[test]
    fn idle_debt_cannot_delay_the_next_turn() {
        let left = Arc::new(Left::default());
        for rebase in [false, true] {
            let mut lanes = Lanes { rebase, ..Default::default() };
            lanes.add(URGENT, (0..100).map(|i| piece(&left, i)));
            while lanes.next().is_some() {}
            lanes.add(SOMETIME, (0..10).map(|i| piece(&left, i)));
            lanes.add(URGENT, std::iter::once(piece(&left, 100)));
            assert!(lanes.behind(SOMETIME, true).is_none());
            assert!(lanes.behind(SOMETIME, false).is_some());
            assert_eq!(lanes.next().unwrap().lane, if rebase { URGENT } else { SOMETIME });
        }
    }

    #[test]
    fn background_reads_leave_a_thread_free_while_urgent_ones_come() {
        assert_eq!([1, 2, 3, 6].map(|n| background(n, true)), [None, None, Some(2), Some(5)]);
        assert_eq!(background(6, false), None);
        let left = Arc::new(Left::default());
        let lane = |lanes: &mut Lanes| lanes.next().map(|n| n.lane);
        let mut lanes = Lanes { most: Some(2), ..Default::default() };
        lanes.add(SOMETIME, (0..12).map(|i| piece(&left, i)));
        for _ in 0..4 {
            assert_eq!(lane(&mut lanes), Some(SOMETIME));
            assert!(lanes.spare());
        }
        for urgent in [URGENT, SOON] {
            lanes.add(urgent, std::iter::once(piece(&left, 20)));
            assert!(!lanes.spare());
            assert_eq!(lane(&mut lanes), Some(urgent));
            assert_eq!(lane(&mut lanes), None);
            lanes.add(urgent, std::iter::once(piece(&left, 21)));
            assert_eq!(lane(&mut lanes), Some(urgent));
        }
        lanes.over(URGENT);
        assert_eq!((lane(&mut lanes), lanes.active[SOMETIME]), (None, 4));
        for _ in 0..3 {
            lanes.over(SOMETIME);
        }
        assert!(lanes.spare());
        assert_eq!((lane(&mut lanes), lanes.spare(), lane(&mut lanes)), (Some(SOMETIME), false, None));
        lanes.pressed = Instant::now().checked_sub(Lanes::PRESSED);
        assert!(lanes.spare());
        assert_eq!(lane(&mut lanes), Some(SOMETIME));
    }

    #[test]
    fn lower_lanes_cannot_occupy_the_last_reader_or_delay_a_new_burst() {
        let left = Arc::new(Left::default());
        for group in [true, false] {
            let mut lanes = Lanes { most: Some(2), ..Lanes::new(true, group) };
            lanes.add(SOMETIME, (0..4).map(|i| piece(&left, i)));
            lanes.add(SOON, (4..8).map(|i| piece(&left, i)));
            lanes.pressed = Instant::now().checked_sub(Lanes::PRESSED);
            assert_eq!(lanes.next().unwrap().lane, SOON);
            assert_eq!(lanes.next().unwrap().lane, SOMETIME);
            assert!(lanes.next().is_none() && !lanes.spare());
            lanes.add(URGENT, std::iter::once(piece(&left, 8)));
            assert_eq!(lanes.next().unwrap().number, 8);
            lanes.over(URGENT);
            lanes.over(SOON);
            assert!(lanes.spare());
            lanes.paid[URGENT] = 1 << 28;
            lanes.add(URGENT, (9..11).map(|i| piece(&left, i)));
            assert_eq!(lanes.next().unwrap().number, 9);
            // The second free worker still pays down the other lanes' debt.
            assert_eq!(lanes.next().unwrap().lane, SOON);
            assert_eq!(lanes.next().unwrap().number, 10);
            assert!(lanes.next().is_none());
        }
    }

    #[test]
    fn urgent_dispatch_keeps_the_original_buffer_and_counts_pieces() {
        let mut lanes = Lanes::new(true, true);
        let left = Arc::new(Left::default());
        let mut batch: Vec<_> = (0..128).map(|i| piece(&left, i)).collect();
        group_runs(&mut batch);
        let original = batch.as_ptr();
        lanes.submit(URGENT, batch);
        let queue = &lanes.waiting[URGENT];
        assert_eq!(queue.len(), 128);
        assert!(std::ptr::eq(queue.head(0).unwrap().0, original));
        assert!(queue.head(1).is_none());
        let first = lanes.next().unwrap();
        assert_eq!(lanes.waiting[URGENT].len(), 127);
        for i in 1..128 {
            let next = lanes.next().unwrap();
            assert_eq!((next.queued, next.lane, next.number), (first.queued, URGENT, i));
        }
        assert!(lanes.next().is_none());
    }

    #[test]
    fn want_help_wakes_helpers_when_workers_busy_and_urgent_waiting() {
        let left = Arc::new(Left::default());
        let mut lanes = Lanes::new(true, true);
        lanes.busy = 4;
        lanes.add(SOMETIME, std::iter::once(piece(&left, 1)));
        assert!(!lanes.want_help(4, true), "background alone under threshold does not wake helpers");
        lanes.add(URGENT, std::iter::once(piece(&left, 2)));
        assert!(lanes.want_help(4, true), "busy workers + urgent read wakes helpers");
        assert!(!lanes.want_help(4, false), "PROSECCO_READ_HELP=0 restores workers * 4 threshold");
        lanes.busy = 3;
        assert!(!lanes.want_help(4, true), "free worker takes urgent read itself");
    }

    #[test]
    fn batch_heads_preserve_barrier_order_and_fifo_relief() {
        let lefts: Vec<_> = (0..5).map(|_| Arc::new(Left::default())).collect();
        let mut reference = Lanes::default();
        let mut grouped = Lanes::new(true, true);
        let mut batch = Vec::new();
        for (i, which) in [0, 1, 2, 0, 3, 4, 2].into_iter().enumerate() {
            for n in 0..64 {
                batch.push(piece(&lefts[which], (i * 64 + n) as u64));
                lefts[which].add(1);
            }
        }
        reference.add(URGENT, batch.iter().map(|u| piece(&u.left, u.number)));
        group_runs(&mut batch);
        grouped.submit(URGENT, batch);
        for i in [3, 1, 0, 4] {
            lefts[i].ask();
        }
        while let Some(next) = reference.next() {
            assert_eq!(grouped.next().unwrap().number, next.number);
            next.left.one_less(true);
        }
        assert!(grouped.next().is_none());
        assert!(lefts.iter().all(|left| left.none()));
    }

    #[test]
    fn wave_d29_urgent_decode_priority_lift_threshold() {
        // Wave D2.9.3: primary decode workers (0..workers) NEVER bias to BELOW_NORMAL; only burst helpers do.
        for r in 0..3 {
            assert!(!should_bias_reader_bg(r, 3, true), "primary worker {r} must stay NORMAL");
        }
        for r in 3..7 {
            assert!(should_bias_reader_bg(r, 3, true), "helper worker {r} must bias BELOW_NORMAL when zen4 active");
            assert!(!should_bias_reader_bg(r, 3, false), "helper worker {r} must respect LARP_ZEN4_PLACEMENT=0");
        }

        // Below or at URGENT_LIFT_US (4_000 us): zero Win32 priority syscalls in steady/idle loops.
        assert!(!urgent_pick_lift_action(true, false, true, 0));
        assert!(!urgent_pick_lift_action(true, false, true, URGENT_LIFT_US));
        // Non-urgent lanes never lift even with long waits.
        assert!(!urgent_pick_lift_action(true, false, false, 10_000));
        // Disabled Zen 4 placement never triggers background lift/demote syscalls.
        assert!(!urgent_pick_lift_action(false, false, true, 10_000));
        assert!(!urgent_drain_demote_action(false, true, true));

        // Exceeding URGENT_LIFT_US triggers lift exactly once while draining the urgent batch.
        assert!(urgent_pick_lift_action(true, false, true, URGENT_LIFT_US + 1));
        // Already lifted -> zero syscalls for subsequent urgent pieces.
        assert!(!urgent_pick_lift_action(true, true, true, URGENT_LIFT_US + 5_000));
        // Urgent queue still non-empty -> stays lifted (hysteresis).
        assert!(!urgent_drain_demote_action(true, true, false));
        // Urgent queue drained -> demote back to BELOW_NORMAL once.
        assert!(urgent_drain_demote_action(true, true, true));
        // Already demoted -> zero syscalls on idle loops.
        assert!(!urgent_drain_demote_action(true, false, true));
    }

    #[test]
    fn wave_d32_helper_group_rank_and_150ms_hysteresis() {
        // 1. Hoisted group rank strictly stays <= THREAD_PRIORITY_NORMAL (never preempts frame/recording threads).
        let bg_only = [(SOMETIME, Duration::from_millis(5)), (SOMETIME, Duration::from_millis(50))];
        assert_eq!(helper_group_unpack_rank(bg_only), THREAD_PRIORITY_BELOW_NORMAL);
        let mixed_urgent = [(SOMETIME, Duration::from_millis(5)), (URGENT, Duration::from_millis(1))];
        assert_eq!(helper_group_unpack_rank(mixed_urgent), THREAD_PRIORITY_NORMAL);
        let mixed_late = [(SOMETIME, Duration::from_millis(10)), (SOMETIME, LATE)];
        assert_eq!(helper_group_unpack_rank(mixed_late), THREAD_PRIORITY_NORMAL);
        assert!(helper_group_unpack_rank(mixed_urgent) <= THREAD_PRIORITY_NORMAL);

        // 2. Wave D3.3: default hold is 0 ms (immediate demote on empty urgent queue so 6C/12T recording threads
        // keep full priority), with opt-in `LARP_PC_READ_DEMOTE_HOLD_MS` hysteresis still supported.
        assert_eq!(urgent_demote_hold_from(None), Duration::ZERO);
        assert_eq!(urgent_demote_hold_from(Some("150")), Duration::from_millis(150));
        assert_eq!(urgent_demote_hold_from(Some("9999")), Duration::from_millis(500));
        assert!(urgent_drain_demote_with_hold(true, true, true, true, true), "0ms default hold demotes immediately when urgent queue empties");
        assert!(!urgent_drain_demote_with_hold(true, true, true, false, true), "opt-in hold keeps NORMAL while window active");
        assert!(urgent_drain_demote_with_hold(true, true, true, false, false), "kill-switch LARP_PC_READ_PRIORITY_OPT=0 demotes immediately");

        // 3. Helper-park wake predicate: when a helper finishes a lower-lane read under `most = Some(1)`
        // and `want_help` drops false with remaining SOMETIME work, a regular worker must be woken on `self.more`.
        let mut lanes = Lanes::new(true, true);
        lanes.most = Some(1);
        let mut buf = [0u8; 64];
        let read = Read { from: Source::Memory(1), stored: 64, packing: Packing::None, to: buf.as_mut_ptr() as usize, bytes: 64 };
        let left = Arc::new(Left::default());
        lanes.add(SOMETIME, (0..2).map(|_| Underway::new(read, left.clone())));
        let taken = lanes.next().expect("first SOMETIME item");
        assert!(!lanes.may(SOMETIME), "regular workers are blocked while active == most");
        lanes.over(taken.lane);
        assert!(!lanes.want_help(2, true), "helper declines remaining single item");
        assert!((0..3).any(|l| !lanes.waiting[l].is_empty() && lanes.may(l)), "helper must notify self.more before sleeping");
    }
}
