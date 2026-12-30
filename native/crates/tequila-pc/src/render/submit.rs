//! Our lists on the card's queues, in the engine's order (`docs/PC_RENDER.md`, "Submission").
//!
//! The engine takes lists, closes them, publishes them in batches, and a thread of its own gives those to its queues. It still does, but the
//! lists and queues it has are ours ([`super::objects`]). A list of the engine's is no more than an order: which lists of ours run, which
//! word it waits for, which it writes behind that ([`Order`]). Its five queues are five of the card's, and each gets that order as it is.
//! (With one of the card's for the four that only have dispatches a frame took as long; and what waits there for a word that is written later
//! has to be held back here, for a queue that waits does nothing else.)
//!
//! **Words.** The engine's queues wait for each other with words in memory whose values only rise. On the card each is a fence
//! ([`Signals`]): the write is a signal, the wait a wait, and either may come first. The memory follows when the card has come that far,
//! which a thread sees to ([`Submission::work`]): the engine's processor looks at some, and at the words of the batches.
//! `LARP_PC_SUBMIT_REUSE_WAIT=0` registers a new queue wait on every CPU wake and polling timeout.
//! `LARP_PC_QUEUE_COALESCE=0` restores per-list copy lookahead, waits even for dependencies already ordered on
//! this queue, and sharing a pending compute signal only when there were no intervening orders.
//! `LARP_PC_SUBMIT_OPT=0`: among others, words whose places in the table of known ones collide are looked up under the lock, and memory
//! follows the fences under the lock whoever writes a word needs. What lists kept for the card is dropped under the lock whoever begins one needs, what
//! they touched under their queue's, and who begins a frame is woken under the one of what is to land.
//!
//! A list and its memory are used again when the card is through with their batch. What was used last is used next, so that few are in use. To begin
//! them anew takes the driver up to half a millisecond after a long list, so a thread of its own does it ahead ([`Submission::make_ready`]).
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentThread, GetCurrentThreadId, INFINITE, SetEvent, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_HIGHEST, WaitForSingleObject, WaitOnAddress,
    WakeByAddressAll,
};
use windows::core::Interface;

use super::clock;
use super::files::word;
use super::labels;
use super::layouts::Split;
use super::mapper::Mapper;
use super::objects;
use super::overlap::{self, Side, Why};
use super::recorder::{Lists, Open, Retained};
use super::slow::{self, On};
use crate::d3d::err;

#[path = "commands.rs"]
mod commands;
use commands::{Batch, Landings, Options};

// Never return a failed dependency to code that will submit a list, write an
// engine word or publish a completion. Strings are built only on failure.
#[inline]
pub(super) fn checked<T>(device: &ID3D12Device, op: &'static str, target: u64, result: windows::core::Result<T>) -> T {
    result.unwrap_or_else(|e| {
        let hr = e.code().0 as u32;
        super::crash::dependency(device, &format!("{op} target={target} HRESULT={hr:#010x}"), hr)
    })
}

/// The engine's queues: the one for graphics, four for dispatches alone.
pub(crate) const QUEUES: usize = 5;
/// The card's queues: one for each of the engine's queues, one dedicated async compute queue per engine queue for raytracing structure builds
/// running beside it (eliminating cross-queue head-of-line blocking and cross-queue wait/write deadlock cycles), and two for the end of a frame
/// that runs beside the next ([`overlap`]): for Ray Reconstruction, and for all behind it up to the present.
pub(crate) const CARDS: usize = QUEUES * 2 + 2;
const BESIDE: usize = QUEUES;
const ALONE: usize = QUEUES * 2;
const LAST: usize = QUEUES * 2 + 1;
/// How often words are looked at that no signal of a batch tells of (milliseconds).
const LOOK: u32 = 1;
/// How long whoever met it has to say that the device is gone, before the thread that follows the queues does.
const ANOTHER: Duration = Duration::from_secs(2);

/// How long [`Submission::still`] waits for the card, and for lists that are not sent yet: another thread may be about to.
const THROUGH: Duration = Duration::from_millis(500);
const UNSENT: Duration = Duration::from_millis(20);

/// The event is also woken by CPU writes. Neither that wake nor a polling timeout cancels a
/// successful D3D12 registration. Each target is the sampled value + 1 on a queue-owned
/// monotone fence, so the same snapshot (with the same active `BESIDE` mask) is still covered by
/// the outstanding ANY wait.
#[derive(Default)]
struct FenceWait {
    armed: Option<([u64; CARDS], [bool; QUEUES])>,
}

impl FenceWait {
    fn arm<E>(&mut self, done: [u64; CARDS], active_beside: [bool; QUEUES], reuse: bool, register: impl FnOnce(&[u64; CARDS]) -> Result<(), E>) -> Result<(), E> {
        if reuse && self.armed == Some((done, active_beside)) {
            return Ok(());
        }
        self.armed = None;
        register(&done.map(|d| d + 1))?;
        self.armed = Some((done, active_beside));
        Ok(())
    }
}

pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
fn queue_list(recorded: &ID3D12GraphicsCommandList7, inherited: bool) -> windows::core::Result<ID3D12CommandList> {
    if inherited {
        let base: &ID3D12CommandList = recorded.into();
        Ok(base.clone())
    } else {
        recorded.cast()
    }
}

/// One thing the engine's list has its queue do.
pub(crate) enum Order {
    /// Run a list of ours.
    Run(Open),
    /// Run one with builds on the queue beside the graphics queue, behind all before it here. The first list that needs them waits for it.
    Beside(Open),
    /// Run one that only computes on a queue for itself, behind all before it here. With it begins the end of the frame ([`overlap`]).
    Alone(Open),
    /// Run a list of ours that nobody on the card waits for: behind the word that is written next, or in front of the next list here. (The engine's
    /// processor hears of this batch only when it is through too.)
    Late(Open),
    /// Go on when the word there is at least so much.
    Wait { address: u64, value: u64 },
    /// Write it when all before is done. Others may wait for it.
    Write { address: u64, value: u64 },
    /// The same for a word nobody waits for: it may be late.
    Note { address: u64, value: u32 },
}

/// The most a thread sleeps on a word before it looks again by itself (milliseconds): should nobody wake it, that costs a moment and not the game.
const ASLEEP: u32 = 25;

/// How the engine's threads waited for words of ours: over at once, soon, by our call, by the time ([`ASLEEP`]); how long they slept in all.
static WAITS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static SLEPT: AtomicU64 = AtomicU64::new(0);
static SUBMIT_OPT2: LazyLock<bool> = LazyLock::new(|| super::dlss_inputs::says("LARP_PC_SUBMIT_OPT2"));

#[derive(Default)]
struct Listeners {
    events: Vec<(u64, usize)>,
    sleepers: [usize; 2],
}

/// A word of ours that the engine's processor looks at: how far a queue is.
#[repr(C, align(64))]
#[derive(Default)]
pub(crate) struct Word {
    value: AtomicU64,
    /// Events that somebody wants to be set, and from what value on; plus active sleeper counts.
    listeners: Mutex<Listeners>,
    /// What it will be when the end of a frame that runs beside the next one is over too ([`Self::wait_soon`]).
    soon: AtomicU64,
}

impl Word {
    pub(crate) fn address(&self) -> u64 {
        self.value.as_ptr() as u64
    }

    pub(crate) fn now(&self) -> u64 {
        self.value.load(Acquire)
    }

    pub(crate) fn reached(&self, value: u64) {
        self.value.store(value, Release);
        let advanced = self.advance_soon(value);
        let mut listeners = lock(&self.listeners);
        if advanced && (!*SUBMIT_OPT2 || listeners.sleepers[1] != 0) {
            // SAFETY: an address is all this is: nothing is read there.
            unsafe { WakeByAddressAll(self.soon.as_ptr().cast()) };
        }
        if !*SUBMIT_OPT2 || listeners.sleepers[0] != 0 {
            // SAFETY: as above.
            unsafe { WakeByAddressAll(self.value.as_ptr().cast()) };
        }
        listeners.events.retain(|&(from, event)| from > value || !set(event));
    }

    /// All of the queue's that `value` stands behind is through but the end of a frame.
    fn soon(&self, value: u64) {
        if self.advance_soon(value) && (!*SUBMIT_OPT2 || lock(&self.listeners).sleepers[1] != 0) {
            // SAFETY: as in [`Self::reached`].
            unsafe { WakeByAddressAll(self.soon.as_ptr().cast()) };
        }
    }

    fn advance_soon(&self, value: u64) -> bool {
        // (Only the thread that follows the queues says so, and who sets a fence nobody waits for that way.)
        // (In one step: should two follow them, the value never falls.)
        self.soon.try_update(Release, Relaxed, |now| (!Self::there(now, value)).then_some(value)).is_ok()
    }

    /// Whether `now` is at least `value`, as the engine compares it: 56 bits, which may begin anew.
    fn there(now: u64, value: u64) -> bool {
        now.wrapping_sub(value) & 1 << 55 == 0
    }

    /// The calling thread sleeps until the word is at least `value` ([`Self::there`]).
    pub(crate) fn wait(&self, value: u64) {
        self.waits(&self.value, value);
    }

    /// The same for the thread that begins a frame and lets the card fall so far behind: what is left of the end of a frame is not waited for, if it
    /// is nothing that the frame about to begin could get in the way of ([`overlap::End::is_apart`]).
    pub(crate) fn wait_soon(&self, value: u64) {
        self.waits(&self.soon, value);
    }

    fn waits(&self, word: &AtomicU64, value: u64) {
        let there = |now: u64| Self::there(now, value);
        let over = |how: usize| {
            WAITS[how].fetch_add(1, Relaxed);
        };
        if there(word.load(Acquire)) {
            return over(0);
        }
        // (Going to sleep and being woken takes longer than what is left of many of these waits.)
        for _ in 0..64 {
            std::hint::spin_loop();
            if there(word.load(Acquire)) {
                return over(1);
            }
        }
        let since = Instant::now();
        let mut late = false;
        labels::sleeps(self.address(), value);
        let _held = slow::Held::now();
        // Register before the final load. A publisher takes this same lock
        // after its store, so either it sees us or we see the new value.
        // WaitOnAddress also compares the value before actually sleeping.
        let which = usize::from(std::ptr::eq(word, &self.soon));
        if *SUBMIT_OPT2 {
            lock(&self.listeners).sleepers[which] += 1;
        }
        loop {
            let now = word.load(Acquire);
            if there(now) {
                break;
            }
            // SAFETY: the word, and what it was, for as long as the call takes. (It comes back at once if that is not what is there any more.)
            late = unsafe { WaitOnAddress(word.as_ptr().cast(), (&raw const now).cast(), 8, Some(ASLEEP)) }.is_err();
        }
        if *SUBMIT_OPT2 {
            lock(&self.listeners).sleepers[which] -= 1;
        }
        SLEPT.fetch_add(since.elapsed().as_micros() as u64, Relaxed);
        labels::wakes(self.address(), value);
        slow::spent(On::Card, since.elapsed());
        over(if late { 3 } else { 2 });
    }

    /// `event` is set as soon as the word is at least `value`.
    pub(crate) fn tell(&self, value: u64, event: usize) {
        let mut listeners = lock(&self.listeners);
        // (Under the lock: what is reached meanwhile finds it there.)
        if self.now() >= value {
            set(event);
        } else {
            listeners.events.push((value, event));
        }
    }
}

/// Sets an event of the engine's. `true`: it is done with.
fn set(event: usize) -> bool {
    // SAFETY: an event the engine gave us for this.
    let _ = unsafe { SetEvent(HANDLE(event as *mut _)) };
    true
}

/// A list and the memory its commands are in.
struct Pair {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList7,
    kind: usize,
    /// It is begun, and the card is not through with it; and whether it was sent to a queue.
    begun: bool,
    sent: bool,
    since: Instant,
    /// Resources of a replacement end, until the card is through with it.
    ending: Option<Box<Split>>,
    /// Whatever else it needs until then ([`Open::holds`]).
    holds: Vec<Retained>,
}

/// What pairs kept for the card, on its way out. Dropping COM resources or shelf rooms outside
/// the `pairs` mutex keeps recording threads unblocked.
#[derive(Default)]
struct Left {
    endings: Vec<Box<Split>>,
    holds: Vec<Retained>,
}

impl Left {
    /// Takes all the pair has, if it has anything. (Only once the card is through with it, or it will not run.)
    fn take(&mut self, pair: &mut Pair) -> bool {
        if pair.ending.is_none() && pair.holds.is_empty() {
            return false;
        }
        self.endings.extend(pair.ending.take());
        self.holds.append(&mut pair.holds);
        true
    }

    fn clear(&mut self) {
        self.endings.clear();
        self.holds.clear();
    }
}

/// What the lists of a call said they touch: dropped when the queue's lock is free again.
#[allow(clippy::vec_box, reason = "they come in boxes")]
type Touched = Vec<Box<overlap::Touch>>;

thread_local! {
    /// The thread's own vectors for these, empty between two uses.
    static LEFT: Cell<Left> = const { Cell::new(Left { endings: Vec::new(), holds: Vec::new() }) };
    static TOUCHED: Cell<Touched> = const { Cell::new(Vec::new()) };
}

/// What goes out with the next call, and what is told of with the next signal.
#[derive(Default)]
struct Going {
    group: Vec<Option<ID3D12CommandList>>,
    batch: Batch,
    /// Graphics copies that run ahead have their own signal, separate from the engine's batch.
    ahead: Batch,
    /// Independent copies at the tail of an engine list, at most until sent().
    copies: Vec<(Open, commands::Command)>,
    signalled: u64,
    /// Last successful GPU wait or word signal on this physical queue. Never a CPU completion.
    ordered: Option<(u64, u64)>,
    /// No GPU work since the previous compute batch. Also check for a wait
    /// inserted by alone(), which holds end instead of this queue's going.
    idle_since: Option<u64>,
    /// Strictly monotonic fence sequence for this queue's `laid[which]` handoff to its paired `BESIDE + which` queue.
    laid_seq: u64,
    /// The signal of the queue beside this one behind builds that no list here has waited for yet (0: there are none).
    beside: u64,
    /// The last list left textures where its next one takes them up ([`Open::leads`]).
    led: Option<(u64, Box<Split>)>,
    /// What the engine's graphics queue is given is the end of a frame, and goes to the queue for that.
    end: bool,
    /// Lists that go behind the next word ([`Order::Late`]).
    late: Vec<Open>,
}

/// The end of a frame that ran, or runs, beside the next one.
#[derive(Default)]
struct End {
    /// What it reads and writes.
    of: overlap::End,
    /// Its queue's last signal, and the one behind the last end that is over (0: there was none).
    signalled: u64,
    n: u64,
    /// That was the end of the frame that was shown last. (Not every frame has one. Of what the frames write in turn there are three: who begins one
    /// wants the end of the third before it to be over, and only an end is behind the end before it.)
    of_last: bool,
    /// The queues that wait for that one already, or need not.
    waited: [bool; CARDS],
    /// Last external wait placed on each engine compute queue by alone().
    compute_wait: [u64; QUEUES],
    /// Words it writes: the card's fences for them must not fall.
    words: HashSet<u64>,
    /// Lists of the engine's queue since then ([`overlap::says`]).
    nth: u64,
    /// One began since the last present.
    began: bool,
    light: overlap::Light,
}

/// What happens when a queue has come to signal `n`.
#[derive(Default)]
struct Landing {
    n: u64,
    batch: Batch,
    /// The engine's word for it, and what it says then.
    word: Option<(Arc<Word>, u64)>,
    /// The queue for builds has to have come so far too: they read memory of this batch.
    beside: u64,
    /// And that for the end of a frame: what of it was in this batch, or is told of before.
    last: u64,
    /// Whether who begins a frame can go on without that ([`Word::wait_soon`]).
    soon: bool,
}

/// One of the card's queues.
struct Card {
    queue: ID3D12CommandQueue,
    kind: usize,
    done: ID3D12Fence,
    issued: AtomicU64,
    /// A lower bound on this queue's own monotone fence, never on a word supplied by the engine.
    completed: AtomicU64,
    going: Mutex<Going>,
    landing: Mutex<Landings>,
}

/// Since the start.
#[derive(Default)]
pub(crate) struct Counts {
    ran: [AtomicU64; CARDS],
    calls: [AtomicU64; CARDS],
    coalesced: AtomicU64,
    /// Lists that waited for builds beside the graphics queue, and times those were through before anybody needed them.
    joined: AtomicU64,
    over: AtomicU64,
    /// Lists that ran behind a word ([`Order::Late`]).
    late: AtomicU64,
    signals: AtomicU64,
    shared_signals: AtomicU64,
    /// Compute groups sent by a word wait, word write, end of an engine call or batch fence.
    compute_flushes: [AtomicU64; 4],
    /// Lists that never ran: the engine's began anew or was none of ours, or they are of the wrong kind for the queue.
    stale: AtomicU64,
    nowhere: AtomicU64,
    wrong: AtomicU64,
    /// Lists that did not run right behind the one they go on from, or had another behind them that does not go on from them.
    torn: AtomicU64,
    /// Time in the queues' `ExecuteCommandLists`.
    microseconds: AtomicU64,
    /// The longest time from a list's beginning until the card was through with it, in microseconds, since the last line. (What lists use is given
    /// back some frames after its last use: they have to be through by then.)
    longest: AtomicU64,
    /// Words that were as good as said while the end of a frame still ran ([`Word::wait_soon`]).
    soon: AtomicU64,
    /// Lists that were begun anew when somebody wanted one, not ahead of that, and the microseconds that took.
    unready: AtomicU64,
    waited: AtomicU64,
}

/// See the module.
pub(crate) struct Submission {
    device: ID3D12Device1,
    /// Who puts memory behind addresses our lists use: the queues wait for it.
    mapper: Arc<Mapper>,
    pairs: Mutex<Vec<Pair>>,
    /// Pairs nobody uses, by kind: as the card left them, and begun anew.
    free: [Mutex<Vec<usize>>; 2],
    ready: [Mutex<Vec<usize>>; 2],
    /// Whether there are more of the first kind since [`Self::make_ready`] looked.
    more: (Mutex<bool>, Condvar),
    cards: [Card; CARDS],
    /// Tracks whether each `BESIDE + i` async-build queue has ever received work, avoiding idle COM fence polling
    /// and unnecessary queue waits when `LARP_T4_P78_BUILDS=0`.
    beside_used: [AtomicBool; QUEUES],
    /// Per-queue handoff fences: how far each engine queue `0..QUEUES` is with what builds beside it (`BESIDE + which`) read.
    laid: [ID3D12Fence; QUEUES],
    /// (Taken behind [`Card::going`].)
    end: Mutex<End>,
    overlaps: overlap::Counts,
    dispatch_type: D3D12_COMMAND_LIST_TYPE,
    signals: Signals,
    coalesce: bool,
    across_lists: bool,
    options: Options,
    /// Wave D2.9.1 (`P5`): zero-fence batched Phase 5A placed RT/DS initialization on `cards[0].queue`.
    alias: OnceLock<Arc<super::alias_heap::AliasManager>>,
    rtds_init_fence: ID3D12Fence,
    rtds_init_seq: AtomicU64,
    rtds_init_waited: [AtomicU64; CARDS],
    pub(crate) counts: Counts,
}

// Tequila's larp-gpu/src/queues.rs::compute_type. Keep the engine's independent
// fence timelines even when the dispatch queues and lists are direct.
fn dispatch_type(value: Option<&str>) -> D3D12_COMMAND_LIST_TYPE {
    match value.map(str::trim) {
        Some("0" | "off" | "false" | "no" | "OFF" | "FALSE" | "NO") => D3D12_COMMAND_LIST_TYPE_DIRECT,
        _ => D3D12_COMMAND_LIST_TYPE_COMPUTE,
    }
}

/// Whether the engine's compute queues are queues of that kind.
pub(crate) fn computes_beside() -> bool {
    dispatch_type(std::env::var("LARP_ASYNC_COMPUTE").ok().as_deref()) == D3D12_COMMAND_LIST_TYPE_COMPUTE
}

// Direct3D reports UINT64_MAX on removal, including when individual fences
// are polled between two queue snapshots. Never publish it as GPU progress.
pub(super) fn reached(completed: u64, target: u64) -> bool {
    completed != u64::MAX && completed >= target
}

#[test]
fn v719_removed_fence_never_releases_a_reader_or_an_engine_word() {
    assert!(!reached(u64::MAX, 0));
    assert!(!reached(u64::MAX, 23));
    assert!(!reached(22, 23));
    assert!(reached(23, 23));
    assert!(reached(24, 23));
    assert!(reached(0, 0));
}

impl Submission {
    /// `graphics`: the card's queue that runs the engine's graphics queue. Those for its compute queues are made here.
    pub(crate) fn new(device: &ID3D12Device, graphics: ID3D12CommandQueue, mapper: Arc<Mapper>) -> Result<Submission, String> {
        let card = |queue: ID3D12CommandQueue, kind| -> Result<Card, String> {
            // SAFETY: a plain creation.
            let done = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.map_err(err("a fence for our lists"))?;
            Ok(Card { queue, kind, done, issued: AtomicU64::new(0), completed: AtomicU64::new(0), going: Mutex::default(), landing: Mutex::default() })
        };
        let dispatch_type = dispatch_type(std::env::var("LARP_ASYNC_COMPUTE").ok().as_deref());
        tracing::info!("dispatch queues: async compute {}", if dispatch_type == D3D12_COMMAND_LIST_TYPE_COMPUTE { "on" } else { "off" });
        // (None goes first: the end of a frame beside the next one is over no sooner for it.)
        let compute = || {
            let desc = D3D12_COMMAND_QUEUE_DESC { Type: dispatch_type, ..Default::default() };
            // SAFETY: a plain creation.
            card(unsafe { device.CreateCommandQueue(&desc) }.map_err(err("a queue for dispatches"))?, 1)
        };
        // (The window's too, and as urgent as that is: [`super::screen`].)
        let desc = D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, Priority: D3D12_COMMAND_QUEUE_PRIORITY_HIGH.0, ..Default::default() };
        // SAFETY: a plain creation.
        let last = card(unsafe { device.CreateCommandQueue(&desc) }.map_err(err("a queue for the end of a frame"))?, 0)?;
        overlap::has_queue(device, &last.queue);
        let signals = Signals::new(device, last.done.clone())?;
        let coalesce = super::dlss_inputs::says("LARP_PC_QUEUE_COALESCE");
        let laid_fence = || {
            // SAFETY: a plain creation.
            unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.map_err(err("a fence for builds"))
        };
        const _: () = assert!(QUEUES == 5);
        Ok(Submission {
            cards: [
                card(graphics, 0)?,
                compute()?,
                compute()?,
                compute()?,
                compute()?,
                compute()?,
                compute()?,
                compute()?,
                compute()?,
                compute()?,
                compute()?,
                last,
            ],
            end: Mutex::default(),
            beside_used: [const { AtomicBool::new(false) }; QUEUES],
            overlaps: overlap::Counts::default(),
            laid: [laid_fence()?, laid_fence()?, laid_fence()?, laid_fence()?, laid_fence()?],
            dispatch_type,
            device: device.cast().map_err(err("a device that waits for several fences"))?,
            mapper,
            pairs: Mutex::default(),
            free: Default::default(),
            ready: Default::default(),
            more: Default::default(),
            signals,
            coalesce,
            across_lists: coalesce && super::dlss_inputs::says("LARP_PC_SUBMIT_COALESCE"),
            options: Options::new(),
            alias: OnceLock::new(),
            rtds_init_fence: laid_fence()?,
            rtds_init_seq: AtomicU64::new(0),
            rtds_init_waited: [const { AtomicU64::new(0) }; CARDS],
            counts: Counts::default(),
        })
    }

    /// Arms zero-fence batched Phase 5A placed RT/DS initialization on `cards[0].queue` (called once at startup).
    pub(crate) fn attach_alias(&self, alias: Arc<super::alias_heap::AliasManager>) {
        alias.arm_batched_init();
        let _ = self.alias.set(alias);
    }

    /// Drains all newly created Phase 5A placed RT/DS textures and submits ONE batched `DiscardResource` DIRECT
    /// command list on `cards[0].queue` with zero CPU fence waits. MUST be called with zero `Card::going` locks held.
    fn flush_rtds_inits(&self, alias: &super::alias_heap::AliasManager) {
        let mut g0 = lock(&self.cards[0].going);
        let items = alias.take_pending_inits();
        if items.is_empty() {
            return;
        }
        let Ok(init) = self.open(false) else {
            return;
        };
        super::alias_heap::AliasManager::record_batched_discard_init(&init.list, &items);
        // SAFETY: fresh graphics list initialized solely with `Barrier + DiscardResource + Barrier`.
        let closed = unsafe { init.list.Close() }.and_then(|()| self.options.command(&init));
        let cmd = checked(&self.device, "closing batched rtds init list", init.number as u64, closed);
        let held: Vec<ID3D12Resource> = items.into_iter().map(|(r, _)| r).collect();
        {
            let pair = &mut lock(&self.pairs)[init.number];
            pair.sent = true;
            pair.holds.push(Retained::Resources(held));
        }
        let card0 = &self.cards[0];
        let exec = [Some(cmd.take(init.list))];
        // SAFETY: closed DIRECT list whose resources stay retained in `pair.holds` until `n` lands.
        unsafe { card0.queue.ExecuteCommandLists(&exec) };
        g0.signalled += 1;
        let n = g0.signalled;
        let mut init_batch = Batch::default();
        init_batch.ran.push((init.number, Vec::new()));
        card0.enqueue(&mut init_batch, Landing { n, ..Default::default() }, self.options.reuse);
        card0.signal(&self.device, "rtds init completion signal", n, self.options.idle_fences);
        let seq = self.rtds_init_seq.load(Relaxed) + 1;
        // SAFETY: `rtds_init_fence` lives as long as `self`.
        checked(&self.device, "rtds init handoff signal", seq, unsafe { card0.queue.Signal(&self.rtds_init_fence, seq) });
        self.rtds_init_seq.store(seq, Release);
        self.counts.ran[0].fetch_add(1, Relaxed);
        self.counts.calls[0].fetch_add(1, Relaxed);
    }

    /// Ensures any non-`cards[0]` queue (`COMPUTE`, `BESIDE`, `ALONE`, `LAST`) GPU-waits for the latest batched
    /// RT/DS init submission on `cards[0].queue` (0.5 ns fast-path when up-to-date; zero CPU stall).
    #[inline]
    fn wait_rtds_init_if_needed(&self, destination: usize, queue: &ID3D12CommandQueue) {
        if destination == 0 {
            return;
        }
        let seq = self.rtds_init_seq.load(Acquire);
        if seq > self.rtds_init_waited[destination].load(Relaxed) {
            // SAFETY: `rtds_init_fence` lives as long as `self`.
            let done = unsafe { self.rtds_init_fence.GetCompletedValue() };
            if !reached(done, seq) {
                // SAFETY: `rtds_init_fence` has already been signaled to `seq` on `cards[0].queue`.
                checked(&self.device, "queue wait for rtds init", seq, unsafe { queue.Wait(&self.rtds_init_fence, seq) });
            }
            self.rtds_init_waited[destination].store(seq, Relaxed);
        }
    }

    /// The card's queue for one of the engine's.
    pub(crate) fn queue(&self, which: usize) -> &ID3D12CommandQueue {
        &self.cards[which].queue
    }

    /// The engine's queue `which` is given a list with this in it. (It may stay here until [`Self::sent`].)
    pub(crate) fn go(&self, which: usize, orders: Vec<Order>) {
        if let Some(alias) = self.alias.get()
            && alias.has_pending_inits()
        {
            self.flush_rtds_inits(alias);
        }
        let card = &self.cards[which];
        // (In front of the lock: these go when that is free again. What the queue is given stays under it, for the lock's order is the queue's.)
        let mut touched = TOUCHED.take();
        let mut orders = orders.into_iter();
        let mut g = lock(&card.going);
        // Only examine an idle compute queue. Notes land on the CPU and a wait
        // decides below whether it needs a new completion point.
        if g.idle_since.is_some() && orders.as_slice().iter().any(|o| !self.coalesce || !matches!(o, Order::Wait { .. } | Order::Note { .. })) {
            g.idle_since = None;
        }
        // (The list that was given up last: builds that read what it was to write are given up with it.)
        let mut without = 0;
        let mut prepared = 0;
        let count = orders.len();
        if !g.copies.is_empty() {
            self.extend_copies(&mut g, &mut orders, &mut prepared, &mut touched, true);
        }
        while let Some(order) = orders.next() {
            match order {
                Order::Run(mut open) => {
                    if open.traces {
                        self.join(which, &mut g);
                    }
                    self.late(which, &mut g);
                    if prepared == 0 {
                        prepared = self.prepare_runs(card.kind, &mut open, orders.as_mut_slice());
                    }
                    if prepared == 0 {
                        without = open.name;
                        self.lost(open, &self.counts.wrong);
                        continue;
                    }
                    prepared -= 1;
                    match self.options.command(&open) {
                        Ok(list) => {
                            let led = g.led.as_ref().map_or(0, |(name, _)| *name);
                            if led != open.behind {
                                if self.counts.torn.fetch_add(1, Relaxed) < 8 {
                                    tracing::warn!("PC renderer: list {} expects list {} before it, found {}", open.name, open.behind, led);
                                }
                                // A discarded predecessor never established the layouts this list starts in.
                                if open.behind != 0 {
                                    without = open.name;
                                    self.give_back(open.number);
                                    continue;
                                }
                                // The predecessor ran but its end was discarded. End it before an independent list.
                                if let Err(why) = self.end_split(&mut g) {
                                    tracing::error!("PC renderer: could not end a split: {why}");
                                    without = open.name;
                                    self.give_back(open.number);
                                    continue;
                                }
                            }
                            if which == 0 && g.end && self.goes_ahead(&mut g, &open) {
                                self.flush(0, &mut g);
                                g.copies.push((open, list));
                                let first = orders.len() + 1 == count;
                                self.extend_copies(&mut g, &mut orders, &mut prepared, &mut touched, first);
                                continue;
                            }
                            self.keeps_apart(which, &mut g, &mut open);
                            if let Some(alog) = open.alias_log.take()
                                && let Some(alias) = self.alias.get()
                            {
                                alias.observe_submitted_list(which, g.end, &alog);
                            }
                            if self.signals.optimize {
                                touched.extend(open.touch.take());
                            }
                            g.led = open.leads.map(|s| (open.name, s));
                            super::listing::ran(open.name, which);
                            super::rays::ran(open.name);
                            super::neural::ran(open.name);
                            super::generate::ran(open.name);
                            labels::went("run", which, open.name, 0);
                            g.group.push(Some(list.take(open.list)));
                            g.batch.ran.push((open.number, open.marks));
                            self.counts.ran[which].fetch_add(1, Relaxed);
                        }
                        _ => {
                            without = open.name;
                            self.lost(open, &self.counts.wrong);
                        }
                    }
                }
                Order::Beside(open) | Order::Late(open) if open.behind != 0 && open.behind == without => self.lost(open, &self.counts.torn),
                Order::Late(open) => g.late.push(open),
                Order::Beside(open) => self.beside(which, &mut g, open),
                Order::Alone(open) if which != 0 => self.lost(open, &self.counts.wrong),
                Order::Alone(open) => self.alone(&mut g, open),
                Order::Wait { address, value } => {
                    // Flush even a satisfied wait. The next graphics list must still
                    // match g.led, and no command may move ahead of the queue wait.
                    self.flush_engine(which, &mut g, 0);
                    labels::went("waits", which, address, value);
                    let also = (which == 0 && g.end).then_some(&self.cards[LAST].queue);
                    let one = (self.coalesce && also.is_none()).then_some(&mut *g);
                    if self.signals.wait(&card.queue, also, address, value, one) {
                        g.idle_since = None;
                    }
                }
                Order::Write { address, value } => {
                    if which == 0 && g.led.is_some() {
                        // A signal releases work to other queues. Even if the
                        // recorder's normal tail was discarded, publish only after
                        // the returning barriers and any outstanding BLAS builds.
                        if let Err(why) = self.end_split(&mut g) {
                            tracing::error!("PC renderer: could not end a split before a word write: {why}");
                            drop(g);
                            touched.clear();
                            TOUCHED.set(touched);
                            return;
                        }
                    }
                    // (Who waits for the word on any queue may trace or compact structures built beside it.)
                    self.join(which, &mut g);
                    self.flush_engine(which, &mut g, 1);
                    labels::went("writes", which, address, value);
                    let mut end = lock(&self.end);
                    if which == 0 && g.end {
                        end.words.insert(address);
                        self.signals.write(&self.cards[LAST].queue, address, value, 0);
                    } else {
                        if end.words.contains(&address) && self.is_ahead(&mut end, which) {
                            // (The card's fence for the word must not fall: the end's queue says this too, behind both.)
                            g.signalled += 1;
                            let last = &self.cards[LAST].queue;
                            card.signal(&self.device, "engine signal before end word", g.signalled, self.options.idle_fences);
                            // SAFETY: a fence that lives as long as `self`.
                            checked(&self.device, "end wait for engine word", g.signalled, unsafe { last.Wait(&card.done, g.signalled) });
                            self.signals.write(last, address, value, 0);
                        } else {
                            let sent = self.signals.write(&card.queue, address, value, self.ahead(&end));
                            if self.coalesce {
                                g.ordered = sent.then_some((address, value));
                            }
                        }
                    }
                    drop(end);
                    self.late(which, &mut g);
                }
                Order::Note { address, value } => g.batch.notes.push((address, value)),
            }
        }
        drop(g);
        touched.clear();
        TOUCHED.set(touched);
    }

    /// Lists that waited for a word to go in front of them go out with the next call.
    fn late(&self, which: usize, g: &mut Going) {
        if g.late.is_empty() {
            return;
        }
        let mut late = std::mem::take(&mut g.late);
        for mut open in late.drain(..) {
            let Ok(list) = self.options.command(&open) else {
                self.lost(open, &self.counts.wrong);
                continue;
            };
            if self.prepare_runs(self.cards[which].kind, &mut open, &mut []) == 0 {
                self.lost(open, &self.counts.wrong);
                continue;
            }
            self.keeps_apart(which, g, &mut open);
            if let Some(alog) = open.alias_log.take()
                && let Some(alias) = self.alias.get()
            {
                alias.observe_submitted_list(which, g.end, &alog);
            }
            labels::went("late", which, open.name, 0);
            g.group.push(Some(list.take(open.list)));
            g.batch.ran.push((open.number, open.marks));
            self.counts.ran[which].fetch_add(1, Relaxed);
            self.counts.late.fetch_add(1, Relaxed);
        }
        if self.options.reuse {
            g.late = late;
        }
    }

    /// Builds run beside engine queue `which` on its dedicated `BESIDE + which` async compute queue, behind all `which` was given so far.
    fn beside(&self, which: usize, g: &mut Going, mut open: Open) {
        if which >= QUEUES {
            return self.lost(open, &self.counts.wrong);
        }
        let beside_idx = BESIDE + which;
        let first_beside = !self.beside_used[which].swap(true, Release);
        let card = &self.cards[beside_idx];
        let Ok(list) = self.options.command(&open) else {
            return self.lost(open, &self.counts.wrong);
        };
        if self.prepare_runs(card.kind, &mut open, &mut []) == 0 {
            return self.lost(open, &self.counts.wrong);
        }
        self.flush(which, g);
        let mut b = lock(&card.going);
        b.signalled += 1;
        let n = b.signalled;
        let mut end = lock(&self.end);
        // SAFETY: fences that live as long as `self`.
        unsafe {
            if which == 0 && g.end {
                let last = self.signals_last(&mut end);
                checked(&self.device, "build wait for end signal", last, card.queue.Wait(&self.cards[LAST].done, last));
            } else {
                // (What the builds read was looked at with the list that says what they build. The end only reads structures.)
                if end.of.traces && self.is_ahead(&mut end, beside_idx) {
                    end.waited[beside_idx] = true;
                    checked(&self.device, "build wait for previous end", end.n, card.queue.Wait(&self.cards[LAST].done, end.n));
                }
                g.laid_seq += 1;
                let laid_n = g.laid_seq;
                checked(&self.device, "engine signal before build", laid_n, self.cards[which].queue.Signal(&self.laid[which], laid_n));
                checked(&self.device, "build wait for engine", laid_n, card.queue.Wait(&self.laid[which], laid_n));
            }
        }
        drop(end);
        labels::went("beside", beside_idx, open.name, n);
        b.group.push(Some(list.take(open.list)));
        self.flush(beside_idx, &mut b);
        self.counts.ran[beside_idx].fetch_add(1, Relaxed);
        b.batch.ran.push((open.number, open.marks));
        card.enqueue(&mut b.batch, Landing { n, ..Default::default() }, self.options.reuse);
        card.signal(&self.device, "build completion signal", n, self.options.idle_fences);
        if first_beside {
            // Wake `work()` once so it adds this newly active `BESIDE` fence to `SetEventOnMultipleFenceCompletion`.
            // SAFETY: our own event handle.
            let _ = unsafe { SetEvent(self.signals.wake.0) };
        }
        g.beside = n;
    }

    /// The end of a frame begins: Ray Reconstruction runs on a queue of its own, behind all the engine's queue was given so far, and what comes behind it
    /// up to the present on the window's. If that is not to be, the engine's queue waits for it and goes on.
    fn alone(&self, g: &mut Going, mut open: Open) {
        if let Some(alog) = open.alias_log.take()
            && let Some(alias) = self.alias.get()
        {
            alias.observe_submitted_list(ALONE, true, &alog);
        }
        if g.end {
            // (Two pictures in one frame.)
            self.rejoin(g);
        }
        self.late(0, g);
        let card = &self.cards[ALONE];
        let kind = lock(&self.pairs)[open.number].kind;
        let (true, Ok(list)) = (kind == card.kind, self.options.command(&open)) else { return self.lost(open, &self.counts.wrong) };
        if let Err(why) = self.end_split(g) {
            tracing::error!("PC renderer: could not end a split: {why}");
            return self.lost(open, &self.counts.torn);
        }
        lock(&self.pairs)[open.number].sent = true;
        let at = Instant::now();
        self.flush(0, g);
        let mut end = lock(&self.end);
        let ours = &self.cards[0];
        // From here on nobody can meet the end before this one. (They come here long after it, as a rule.)
        for (which, card) in self.cards.iter().enumerate().filter(|&(which, _)| {
            which != LAST && !(which >= BESIDE && which < BESIDE + QUEUES && !self.beside_used[which - BESIDE].load(Acquire))
        }) {
            if self.is_ahead(&mut end, which) {
                end.waited[which] = true;
                if (1..QUEUES).contains(&which) {
                    end.compute_wait[which] = end.n;
                }
                // SAFETY: a fence that lives as long as `self`; its signal is on its queue already.
                checked(&self.device, "queue wait for previous end", end.n, unsafe { card.queue.Wait(&self.cards[LAST].done, end.n) });
            }
        }
        end.began = true;
        if overlap::ready() && open.touch.is_some() {
            end.light.before(&self.device, &ours.queue);
        }
        g.signalled += 1;
        let mut a = lock(&card.going);
        a.signalled += 1;
        let n = a.signalled;
        ours.signal(&self.device, "engine signal before reconstruction", g.signalled, self.options.idle_fences);
        // SAFETY: as above.
        checked(&self.device, "reconstruction wait for engine", g.signalled, unsafe { card.queue.Wait(&ours.done, g.signalled) });
        super::tickhold::sent(&ours.queue, at);
        g.end = overlap::ready() && open.touch.is_some();
        if g.end {
            end.of.begin();
            end.words.clear();
            if let Some(touch) = &open.touch {
                end.of.copied(&touch.copied);
            }
            overlap::notes(self.overlaps.ends.load(Relaxed) + 1, open.name, true, open.touch.as_deref());
            end.of.add(open.touch.as_deref());
        }
        labels::went("alone", ALONE, open.name, n);
        a.group.push(Some(list.take(open.list)));
        self.flush(ALONE, &mut a);
        self.counts.ran[ALONE].fetch_add(1, Relaxed);
        a.batch.ran.push((open.number, open.marks));
        card.enqueue(&mut a.batch, Landing { n, ..Default::default() }, self.options.reuse);
        card.signal(&self.device, "reconstruction completion signal", n, self.options.idle_fences);
        // SAFETY: as above.
        checked(&self.device, "graphics wait for reconstruction", n, unsafe { self.cards[if g.end { LAST } else { 0 }].queue.Wait(&card.done, n) });
    }

    /// The list only copies what the end of the frame has nothing to do with.
    fn goes_ahead(&self, g: &mut Going, open: &Open) -> bool {
        // (One of several that go on from each other has their textures as the one before left them.)
        let alone = g.led.is_none() && open.behind == 0 && open.leads.is_none();
        if !alone && overlap::says() && open.touch.as_deref().is_some_and(|t| t.is_all(false)) {
            static SAID: AtomicU64 = AtomicU64::new(0);
            if SAID.fetch_add(1, Relaxed) < 20 {
                tracing::info!("PC renderer: at the end of a frame: a list of copies goes on from list {}, or another from it ({}, {:?})", open.behind, open.leads.is_some(), g.led.as_ref().map(|l| l.0));
            }
        }
        alone && !open.traces && open.touch.as_deref().is_some_and(|t| t.may_go_ahead() && lock(&self.end).of.leaves_alone(t))
    }

    /// The engine can pass several lists to one runs() call. Only carry a group into
    /// the next list if it spans the whole current list, from first order to last.
    /// A failed check leaves the next order untouched and submits the prefix first.
    fn extend_copies(&self, g: &mut Going, orders: &mut std::vec::IntoIter<Order>, prepared: &mut usize, touched: &mut Touched, first: bool) {
        let mut copies = std::mem::take(&mut g.copies);
        let limit = if self.signals.optimize { 8 } else { 2 };
        while copies.len() < limit {
            let previous = copies.iter().map(|(open, _)| open);
            let Some(next) = self.adjacent_copy(g, previous, orders, prepared) else { break };
            copies.push(next);
        }
        g.copies = copies;
        if self.across_lists && first && orders.len() == 0 && g.copies.len() < limit
            && g.copies.first().is_some_and(|(o, _)| o.marks.is_empty() && o.touch.as_deref().is_some_and(|t| t.is_all(false) && !t.bytes_written.is_empty()))
        {
            return;
        }
        self.send_copies(g, Some(touched));
    }

    /// Run on graphics before the end's queue, with one signal and wait for the group.
    fn send_copies(&self, g: &mut Going, mut touched: Option<&mut Touched>) {
        debug_assert!(g.end && g.group.is_empty() && !g.copies.is_empty());
        let card = &self.cards[0];
        g.signalled += 1;
        let n = g.signalled;
        for (mut open, list) in g.copies.drain(..) {
            if let Some(alog) = open.alias_log.take()
                && let Some(alias) = self.alias.get()
            {
                alias.observe_submitted_list(0, true, &alog);
            }
            if self.signals.optimize && let Some(touched) = &mut touched {
                touched.extend(open.touch.take());
            }
            super::listing::ran(open.name, 0);
            super::rays::ran(open.name);
            labels::went("ahead", 0, open.name, n);
            g.group.push(Some(list.take(open.list)));
            g.ahead.ran.push((open.number, open.marks));
        }
        self.mapper.require_before(&card.queue, 0, g.group.len());
        // SAFETY: closed graphics lists kept until this signal lands.
        unsafe { card.queue.ExecuteCommandLists(&g.group) };
        card.enqueue(&mut g.ahead, Landing { n, ..Default::default() }, self.options.reuse);
        card.signal(&self.device, "copy-ahead completion signal", n, self.options.idle_fences);
        // SAFETY: a fence that lives as long as `self`.
        checked(&self.device, "end wait for copy-ahead", n, unsafe { self.cards[LAST].queue.Wait(&card.done, n) });
        self.counts.ran[0].fetch_add(g.group.len() as u64, Relaxed);
        g.group.clear();
        self.counts.calls[0].fetch_add(1, Relaxed);
    }

    /// The list writes the light's measure: at the end of a frame into our own memory, if it can be ([`overlap::Light`]).
    fn measures(&self, which: usize, g: &mut Going, end: &mut End, touch: &mut overlap::Touch, later: &overlap::Later) {
        if which == 0 && g.end && end.light.leaves(&self.device, later) {
            touch.bytes_written.retain(|w| w[0] != later.va);
            return;
        }
        if which == 0 {
            self.settles(g, end);
        }
        end.light.wrote(later);
    }

    /// What an end left in our own memory goes to its place now, on the queue the engine's lists go to.
    fn settles(&self, g: &mut Going, end: &mut End) {
        if end.light.is_pending() {
            self.flush(0, g);
            if !g.end && self.is_ahead(end, 0) {
                self.waits_for_end(end, 0, g, &[]);
            }
            end.light.settles(&self.device, &self.cards[if g.end { LAST } else { 0 }].queue);
        }
    }

    /// The next signal of the queue for the end of a frame, on its way.
    fn signals_last(&self, end: &mut End) -> u64 {
        end.signalled += 1;
        self.cards[LAST].signal(&self.device, "end completion signal", end.signalled, self.options.idle_fences);
        end.signalled
    }

    /// The signal behind the last end, if the card is not there yet.
    fn ahead(&self, end: &End) -> u64 {
        if end.n == 0 || self.cards[LAST].reached(end.n, self.options.fences) { 0 } else { end.n }
    }

    /// Whether the last end may still run while the queue `which` goes on.
    fn is_ahead(&self, end: &mut End, which: usize) -> bool {
        if end.n == 0 || end.waited[which] {
            return false;
        }
        if self.ahead(end) == 0 {
            end.waited = [true; CARDS];
            self.overlaps.free.fetch_add(u64::from(which == 0), Relaxed);
            return false;
        }
        true
    }

    fn waits_for_end(&self, end: &mut End, which: usize, g: &mut Going, whys: &[Why]) {
        self.flush(which, g);
        end.waited[which] = true;
        labels::went("behind the end", which, end.n, 0);
        // SAFETY: a fence that lives as long as `self`; its signal is on its queue already.
        checked(&self.device, "queue wait for end", end.n, unsafe { self.cards[which].queue.Wait(&self.cards[LAST].done, end.n) });
        self.overlaps.waits(whys);
        overlap::learn(whys);
    }

    /// A list of the end says what it reads and writes. One behind the end waits for it if the two could meet.
    fn keeps_apart(&self, which: usize, g: &mut Going, open: &mut Open) {
        let end = &mut *lock(&self.end);
        let of_end = which == 0 && g.end;
        if let Some(touch) = open.touch.as_deref_mut().filter(|t| !t.instead.is_empty()) {
            let side = match which {
                0 if g.end => Side::End,
                0 if end.n != 0 => Side::After,
                _ => Side::Neither,
            };
            self.overlaps.shown_anew.fetch_add(end.of.sorts_out(&self.device, touch, side), Relaxed);
        }
        if let Some(touch) = open.touch.as_deref_mut()
            && let Some(later) = touch.later.take()
        {
            self.measures(which, g, end, touch, &later);
        }
        let ends = self.overlaps.ends.load(Relaxed);
        if of_end {
            // (An end is of the frame before the one it ends.)
            overlap::notes(ends + 1, open.name, true, open.touch.as_deref());
            end.of.add(open.touch.as_deref());
            end.of.traces |= open.traces;
            return;
        }
        if end.n == 0 {
            return;
        }
        end.of.wrote_since(open.touch.as_deref());
        if which == 0 && overlap::says() {
            overlap::notes(ends, end.nth + 1, false, open.touch.as_deref());
            end.nth += 1;
            self.overlaps.meets(&end.of.meets(open.touch.as_deref()), end.nth);
        }
        if !self.is_ahead(end, which) {
            return;
        }
        let mut whys = end.of.meets(open.touch.as_deref());
        if open.traces && end.of.traces {
            whys.push(Why::Structures);
        }
        if !whys.is_empty() {
            self.waits_for_end(end, which, g, &whys);
        }
    }

    /// Whether what the engine's queue was given last is the end of a frame beside the next. (All of it is on its way then.)
    pub(super) fn at_the_end(&self) -> bool {
        let mut g = lock(&self.cards[0].going);
        self.late(0, &mut g);
        self.flush(0, &mut g);
        g.end
    }

    /// The window's list, which reads these textures, is on the queue for the end of the frame too. What comes next is the next frame.
    pub(super) fn is_over(&self, reads: &[u32]) {
        let mut g = lock(&self.cards[0].going);
        if !g.end {
            return;
        }
        if !g.copies.is_empty() {
            self.send_copies(&mut g, None);
        }
        if g.led.is_some() {
            return self.rejoin(&mut g);
        }
        let end = &mut *lock(&self.end);
        end.of.tells();
        reads.iter().for_each(|&t| end.of.read(t));
        end.n = self.signals_last(end);
        end.of_last = true;
        end.waited = std::array::from_fn(|which| which == LAST);
        end.nth = 0;
        g.end = false;
        self.overlaps.ends.fetch_add(1, Relaxed);
        self.overlaps.unsaid.fetch_add(u64::from(end.of.is_unsaid()), Relaxed);
    }

    /// The engine's queue goes on behind the end that was begun, as if there had been one queue. Without one: this frame had no such end.
    pub(super) fn goes_on(&self) {
        let mut g = lock(&self.cards[0].going);
        if g.end {
            return self.rejoin(&mut g);
        }
        let end = &mut *lock(&self.end);
        if !std::mem::take(&mut end.began) {
            end.of_last = false;
            self.settles(&mut g, end);
        }
        if end.n != 0 && self.ahead(end) == 0 {
            end.n = 0;
            end.of.begin();
            end.words.clear();
        }
    }

    fn rejoin(&self, g: &mut Going) {
        self.flush(0, g);
        let end = &mut *lock(&self.end);
        end.n = self.signals_last(end);
        end.of_last = false;
        // (The others may still meet it.)
        end.waited = std::array::from_fn(|which| which == LAST || which == 0);
        // SAFETY: a fence that lives as long as `self`; its signal is on its queue already.
        checked(&self.device, "graphics rejoin wait", end.n, unsafe { self.cards[0].queue.Wait(&self.cards[LAST].done, end.n) });
        g.end = false;
    }

    /// What engine queue `which` is given next needs the structures that are built beside it.
    fn join(&self, which: usize, g: &mut Going) {
        let n = std::mem::take(&mut g.beside);
        if n == 0 || which >= QUEUES {
            return;
        }
        let beside_card = &self.cards[BESIDE + which];
        if beside_card.reached(n, self.options.fences) {
            self.counts.over.fetch_add(1, Relaxed);
            return;
        }
        self.flush(which, g);
        self.counts.joined.fetch_add(1, Relaxed);
        labels::went("joins", which, 0, n);
        // SAFETY: a fence that lives as long as `self`; its signal is on its queue already.
        unsafe {
            checked(&self.device, "graphics wait for build", n, self.cards[which].queue.Wait(&beside_card.done, n));
            if which == 0 && g.end {
                checked(&self.device, "end wait for build", n, self.cards[LAST].queue.Wait(&beside_card.done, n));
            }
        }
    }

    fn end_split(&self, g: &mut Going) -> Result<(), String> {
        let Some((_, split)) = &g.led else { return Ok(()) };
        let end = self.open(false)?;
        super::work::begins(&end);
        split.finish(&end.list);
        super::work::ends(&end);
        super::trail::ends(&end);
        // SAFETY: a fresh graphics list. Its pair keeps the textures until the batch lands.
        let closed = unsafe { end.list.Close() }.and_then(|()| self.options.command(&end));
        // Losing the end of a split also invalidates every dependent list.
        let list = checked(&self.device, "closing the split barrier list", end.number as u64, closed);
        {
            let pair = &mut lock(&self.pairs)[end.number];
            pair.sent = true;
            pair.ending = g.led.take().map(|(_, split)| split);
        }
        g.group.push(Some(list.take(end.list)));
        g.batch.ran.push((end.number, end.marks));
        self.counts.ran[0].fetch_add(1, Relaxed);
        Ok(())
    }

    /// That was all of a call of the engine's: it goes out.
    pub(crate) fn sent(&self, which: usize) {
        self.flush_engine(which, &mut lock(&self.cards[which].going), 2);
    }

    #[inline]
    fn flush_engine(&self, which: usize, g: &mut Going, reason: usize) {
        if self.signals.optimize && (1..QUEUES).contains(&which) && !g.group.is_empty() {
            self.counts.compute_flushes[reason].fetch_add(1, Relaxed);
        }
        self.flush(which, g);
    }

    fn flush(&self, which: usize, g: &mut Going) {
        if !g.copies.is_empty() {
            self.send_copies(g, None);
        }
        if g.group.is_empty() {
            return;
        }
        let destination = if which == 0 && g.end { LAST } else { which };
        let queue = &self.cards[destination].queue;
        let began = Instant::now();
        let _held = slow::Held::now();
        self.wait_rtds_init_if_needed(destination, queue);
        self.mapper.require_before(queue, destination, g.group.len());
        // SAFETY: closed lists of the queue's kind, which nobody records into before the card is through with them.
        unsafe { queue.ExecuteCommandLists(&g.group) };
        if labels::on() {
            labels::went("called", which, began.elapsed().as_micros() as u64, g.group.len() as u64);
        }
        g.group.clear();
        let elapsed = began.elapsed();
        self.counts.calls[which].fetch_add(1, Relaxed);
        self.counts.microseconds.fetch_add(elapsed.as_micros() as u64, Relaxed);
        slow::spent(On::Lists, elapsed);
    }

    /// The engine wants `word` to say `value` when its queue has come so far: the end of a batch.
    pub(crate) fn signal(&self, which: usize, word: &Arc<Word>, value: u64) {
        let card = &self.cards[which];
        let at = Instant::now();
        let mut g = lock(&card.going);
        self.late(which, &mut g);
        self.flush_engine(which, &mut g, 3);
        // (What the engine's queue was given of a batch that ends behind the frame's end was told of there: [`Self::alone`].)
        let of_end = which == 0 && g.end;
        let n = g.signalled + u64::from(!of_end);
        labels::went("ends", which, word.address(), value);
        let mut landing = Landing { n, word: Some((word.clone(), value)), beside: g.beside, ..Default::default() };
        // Always publish the landing before its signal. Otherwise work() can pass it and sleep until an unrelated submission.
        if of_end {
            let mut end = lock(&self.end);
            landing.last = end.signalled + 1;
            card.enqueue(&mut g.batch, landing, self.options.reuse);
            self.signals_last(&mut end);
        } else {
            {
                let end = lock(&self.end);
                landing.last = self.ahead(&end);
                landing.soon = which == 0 && landing.last != 0 && overlap::runs_on() && end.of_last && end.of.is_apart();
                if self.signals.optimize && (1..QUEUES).contains(&which) {
                    let wait = end.compute_wait[which];
                    if g.idle_since.replace(wait) == Some(wait) && g.batch.ran.is_empty() && (self.coalesce || g.batch.notes.is_empty()) {
                        // Join only a still-pending landing under the same lock as
                        // land(). If it was already consumed, a fresh signal must
                        // wake the follower. Each CPU word keeps its own landing.
                        let mut queue = lock(&card.landing);
                        if queue.pending.back().is_some_and(|l| l.n == g.signalled) {
                            landing.n = g.signalled;
                            if !g.batch.notes.is_empty() {
                                landing.batch.notes = std::mem::take(&mut g.batch.notes);
                            }
                            queue.pending.push_back(landing);
                            self.counts.shared_signals.fetch_add(1, Relaxed);
                            return;
                        }
                    }
                }
            }
            g.signalled = n;
            if which == 0 {
                super::tickhold::sent(&card.queue, at);
            }
            card.enqueue(&mut g.batch, landing, self.options.reuse);
            card.signal(&self.device, "batch completion signal", n, self.options.idle_fences);
        }
        self.counts.signals.fetch_add(1, Relaxed);
    }

    /// The engine's processor wrote a word that a queue may wait for.
    pub(crate) fn told(&self, address: u64, value: u64) {
        labels::went("told", 0, address, value);
        self.signals.told(address, value);
    }

    /// Does what waited for the card, as far as it has come. How far that is.
    pub(crate) fn land(&self) -> [u64; CARDS] {
        // Always poll graphics for device removal, even if every timeline is idle. Skip unused BESIDE queues
        // to avoid pointless COM fence polls when `LARP_T4_P78_BUILDS=0`.
        let done: [u64; CARDS] = std::array::from_fn(|which| {
            if which >= BESIDE && which < BESIDE + QUEUES && !self.beside_used[which - BESIDE].load(Acquire) {
                0
            } else {
                let idle = self.options.idle_fences && which != 0;
                let cache = self.options.fences && (which == LAST || (which >= BESIDE && which < BESIDE + QUEUES));
                self.cards[which].snapshot(idle, cache)
            }
        });
        // Keep all command lists, descriptors and title words untouched.
        // work() needs the raw removal sentinel to report the device error.
        if done.contains(&u64::MAX) || self.mapper.failed() || super::crash::stopping() {
            // (Before the lists are anybody's again.)
            super::trail::stopped();
            return [u64::MAX; CARDS];
        }
        // (Behind that: a batch that is through finds the words it wrote in memory before its own is.)
        self.signals.look(self.options.fences.then_some(done[LAST]));
        let last = done[LAST];
        for (which, (card, &done_q)) in self.cards.iter().zip(&done).enumerate() {
            let beside = if which < QUEUES { done[BESIDE + which] } else { 0 };
            let mut landing = lock(&card.landing);
            let tell = |word: &Word, value: u64| {
                labels::went("soon", 0, word.address(), value);
                self.counts.soon.fetch_add(1, Relaxed);
                word.soon(value);
            };
            if which == 0 && self.signals.optimize {
                // (To wake a thread is a call of Windows': whoever signals a batch must not wait for that.)
                let next = |landing: &mut Landings| {
                    let mut through = landing.pending.iter_mut().take_while(|l| l.n <= done_q && l.beside <= beside);
                    through.find(|l| l.soon && l.word.is_some()).and_then(|l| {
                        l.soon = false;
                        l.word.clone()
                    })
                };
                while let Some((word, value)) = next(&mut landing) {
                    drop(landing);
                    tell(&word, value);
                    landing = lock(&card.landing);
                }
            } else if which == 0 {
                for l in landing.pending.iter_mut().take_while(|l| l.n <= done_q && l.beside <= beside).filter(|l| l.soon) {
                    l.soon = false;
                    if let Some((word, value)) = &l.word {
                        tell(word, *value);
                    }
                }
            }
            while let Some(l) = landing.pending.pop_front_if(|l| l.n <= done_q && l.beside <= beside && l.last <= last) {
                // Never hold landing across a callback, a pair/free lock or a notification.
                drop(landing);
                for (pair, marks) in &l.batch.ran {
                    if let Some(clock) = clock::running() {
                        clock.landed(which, *pair, marks);
                    }
                    super::work::landed(card.kind, *pair);
                    super::rings::landed(*pair);
                    super::trail::landed(*pair);
                    if !self.options.retire {
                        self.give_back(*pair);
                    }
                }
                if self.options.retire && !l.batch.ran.is_empty() {
                    if self.signals.optimize {
                        for some in l.batch.ran.chunks(32) {
                            self.let_go(some.iter().map(|r| r.0));
                        }
                        self.unused(card.kind, l.batch.ran.iter().map(|r| r.0));
                    } else {
                        self.retire(card.kind, &l.batch.ran);
                    }
                }
                for &(address, value) in &l.batch.notes {
                    if word(address & !7).is_some() {
                        // SAFETY: memory of the title's, which its card's queue was told to write.
                        unsafe { AtomicU32::from_ptr(address as *mut u32) }.store(value, Release);
                    }
                }
                if let Some((word, value)) = l.word {
                    labels::went("through", card.kind, word.address(), value);
                    word.reached(value);
                }
                // (What is not used again goes here, not under the lock.)
                let spare = Some(l.batch.empty()).filter(|_| self.options.reuse);
                landing = lock(&card.landing);
                if let Some(batch) = spare {
                    landing.recycle(batch);
                }
            }
        }
        done
    }

    fn register_wait(&self, fences: &[Option<ID3D12Fence>; CARDS], active_beside: &[bool; QUEUES], next: &[u64; CARDS]) -> windows::core::Result<()> {
        let mut active_fences: [Option<ID3D12Fence>; CARDS] = [const { None }; CARDS];
        let mut active_next = [0u64; CARDS];
        let mut active_count = 0usize;
        for which in 0..CARDS {
            if which >= BESIDE && which < BESIDE + QUEUES && !active_beside[which - BESIDE] {
                continue;
            }
            active_fences[active_count] = fences[which].clone();
            active_next[active_count] = next[which];
            active_count += 1;
        }
        // SAFETY: fences and an event that live as long as `self`; as many values as active fences.
        unsafe {
            self.device.SetEventOnMultipleFenceCompletion(
                active_fences.as_ptr(),
                active_next.as_ptr(),
                active_count as u32,
                D3D12_MULTIPLE_FENCE_WAIT_FLAG_ANY,
                self.signals.wake.0,
            )
        }
    }

    /// Follows the queues until the process ends.
    pub(crate) fn work(&self) {
        // SAFETY: this thread's own. (The engine's threads wait for what it writes.)
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
        crate::engine::placement::in_front();
        let fences: [Option<ID3D12Fence>; CARDS] = std::array::from_fn(|which| Some(self.cards[which].done.clone()));
        let reuse = super::dlss_inputs::says("LARP_PC_SUBMIT_REUSE_WAIT");
        let mut wait = FenceWait::default();
        let mut gone = false;
        loop {
            let done = self.land();
            if done.contains(&u64::MAX) {
                if gone {
                    // (No present may come any more to say it: the engine waits for what does not come back.)
                    super::crash::ended(&self.device, "nothing that was sent to the card comes back");
                }
                gone = true;
                tracing::error!("PC renderer: the card's device is gone: nothing that was sent to it comes back{}", super::trail::stopped());
                std::thread::sleep(ANOTHER);
                continue;
            }
            let active_beside: [bool; QUEUES] = std::array::from_fn(|i| self.beside_used[i].load(Acquire));
            let asked = wait.arm(done, active_beside, reuse, |next| self.register_wait(&fences, &active_beside, next));
            if let Err(e) = &asked {
                static FIRST: std::sync::Once = std::sync::Once::new();
                FIRST.call_once(|| tracing::warn!("PC renderer: could not register a fence wait ({e}), polling until the next successful registration"));
            }
            let limit = if asked.is_err() || self.signals.any_late() { LOOK } else { INFINITE };
            // SAFETY: as above.
            unsafe { WaitForSingleObject(self.signals.wake.0, limit) };
        }
    }

    /// Whether the card is through with every list that was begun before `when`, and none of those is still being written.
    pub(crate) fn through(&self, when: Instant) -> bool {
        !self.mapper.failed() && !super::crash::stopping() && lock(&self.pairs).iter().all(|p| !p.begun || p.since > when)
    }

    /// Since when it was begun, for [`Self::lasted`].
    fn release(pair: &mut Pair) -> Instant {
        (pair.begun, pair.sent) = (false, false);
        pair.ending = None;
        pair.holds.clear();
        pair.since
    }

    /// (Not under the lock of the pairs: whoever begins a list needs that.)
    fn lasted(&self, since: Instant) {
        self.counts.longest.fetch_max(since.elapsed().as_micros() as u64, Relaxed);
    }

    /// The card is through with these pairs, or they will not run: what they kept goes outside the lock.
    fn let_go(&self, numbers: impl Iterator<Item = usize> + Clone) -> usize {
        let mut left = LEFT.take();
        let (oldest, kind) = loop {
            let (mut oldest, mut kind, mut any) = (None::<Instant>, 0, false);
            let mut pairs = lock(&self.pairs);
            for number in numbers.clone() {
                let pair = &mut pairs[number];
                if left.take(pair) {
                    any = true;
                } else {
                    Self::release(pair);
                }
                oldest = Some(oldest.map_or(pair.since, |o| o.min(pair.since)));
                kind = pair.kind;
            }
            drop(pairs);
            if !any {
                break (oldest, kind);
            }
            left.clear();
        };
        LEFT.set(left);
        if let Some(since) = oldest {
            self.lasted(since);
        }
        kind
    }

    /// Whoever wants a list may have these now.
    fn unused(&self, kind: usize, numbers: impl Iterator<Item = usize>) {
        lock(&self.free[kind]).extend(numbers);
        *lock(&self.more.0) = true;
        self.more.1.notify_one();
    }

    fn give_back(&self, pair: usize) {
        super::trail::landed(pair);
        if self.signals.optimize {
            let kind = self.let_go(std::iter::once(pair));
            return self.unused(kind, std::iter::once(pair));
        }
        let (since, kind) = {
            let pair = &mut lock(&self.pairs)[pair];
            (Self::release(pair), pair.kind)
        };
        self.lasted(since);
        self.unused(kind, std::iter::once(pair));
    }

    /// Begins a pair anew that nobody uses.
    fn anew(&self, number: usize) -> Result<(), String> {
        let (allocator, list) = {
            let p = &lock(&self.pairs)[number];
            (p.allocator.clone(), p.list.clone())
        };
        // SAFETY: the card is through with them, and nobody else has them.
        unsafe {
            allocator.Reset().map_err(err("a list's memory again"))?;
            list.Reset(&allocator, None).map_err(err("a list again"))
        }
    }

    /// Begins those anew that are not, so far. `false`: the device is gone.
    pub(crate) fn all_ready(&self) -> bool {
        for (free, ready) in self.free.iter().zip(&self.ready) {
            loop {
                let Some(number) = lock(free).pop() else { break };
                if self.anew(number).is_err() {
                    // (Whoever wants one says what is wrong.)
                    lock(free).push(number);
                    return false;
                }
                lock(ready).push(number);
            }
        }
        true
    }

    /// Begins lists anew as soon as the card is through with them, until the process ends.
    pub(crate) fn make_ready(&self) {
        // SAFETY: this thread's own.
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
        crate::engine::placement::in_front();
        while self.all_ready() {
            let mut more = lock(&self.more.0);
            while !std::mem::take(&mut *more) {
                more = self.more.1.wait(more).unwrap_or_else(|e| e.into_inner());
            }
        }
    }

    /// A list of ours that will not run.
    fn lost(&self, open: Open, how: &AtomicU64) {
        how.fetch_add(1, Relaxed);
        self.give_back(open.number);
    }

    /// What the engine's list had in it when it began anew.
    pub(crate) fn forgotten(&self, orders: Vec<Order>) {
        for order in orders {
            if let Order::Run(open) | Order::Beside(open) | Order::Alone(open) | Order::Late(open) = order {
                self.lost(open, &self.counts.stale);
            }
        }
    }

    pub(crate) fn line(&self) -> String {
        let c = &self.counts;
        let n = |v: &AtomicU64| v.load(Relaxed);
        let all = |v: &[AtomicU64]| v.iter().map(|v| n(v).to_string()).collect::<Vec<_>>().join("+");
        // (Not in the line itself: the lock would be held until all of that is written.)
        let (made, open, oldest) = {
            let pairs = lock(&self.pairs);
            let begun = || pairs.iter().filter(|p| p.begun).map(|p| p.since);
            (pairs.len(), begun().count(), begun().min())
        };
        let oldest = oldest.map_or(Duration::ZERO, |since| since.elapsed());
        self.overlaps.all().iter().for_each(|l| tracing::info!("PC renderer: beside the end of a frame: {l}"));
        format!(
            "lists: {} run in {} calls, on the graphics queue, the four compute queues, the five for builds beside them ({} times a list waited for \
             those, {} times they were through by then) and the two for the end of a frame{}, {} of them behind a word that others wait for; {:.1} ms in those calls; {} signals; {} lists made, {} begun anew only \
             when wanted, {:.1} ms; the card was \
             through with one {} ms after its beginning at the latest since the last line, {open} are begun now, the oldest {} ms ago; {} \
             never ran because the engine's list began anew, {} had none to run in, {} of the wrong kind, {} torn from the one they go on from; {}; the engine's threads waited for a queue {} times \
             (over at once + soon + woken + not woken), {:.0} ms asleep in all; {} times all but the end of a frame was through first; {} adjacent copies combined; \
             {} empty compute batches shared a signal; compute calls at wait+write+send+signal: {}",
            all(&c.ran),
            all(&c.calls),
            n(&c.joined),
            n(&c.over),
            self.overlaps.line().unwrap_or_default(),
            n(&c.late),
            n(&c.microseconds) as f64 / 1000.0,
            n(&c.signals),
            made,
            n(&c.unready),
            n(&c.waited) as f64 / 1000.0,
            c.longest.swap(0, Relaxed) / 1000,
            oldest.as_millis(),
            n(&c.stale),
            n(&c.nowhere),
            n(&c.wrong),
            n(&c.torn),
            self.signals.line(),
            all(&WAITS),
            n(&SLEPT) as f64 / 1000.0,
            n(&c.soon),
            n(&c.coalesced),
            n(&c.shared_signals),
            all(&c.compute_flushes),
        )
    }
}

impl Lists for Submission {
    fn through(&self, when: Instant) -> bool {
        Submission::through(self, when)
    }

    fn open(&self, compute: bool) -> Result<Open, String> {
        let kind = usize::from(compute);
        let ready = lock(&self.ready[kind]).pop();
        let number = match ready {
            Some(number) => Some(number),
            None => {
                let number = lock(&self.free[kind]).pop();
                if let Some(number) = number {
                    let began = Instant::now();
                    self.anew(number)?;
                    self.counts.unready.fetch_add(1, Relaxed);
                    self.counts.waited.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
                }
                number
            }
        };
        if let Some(number) = number {
            let list = {
                let p = &mut lock(&self.pairs)[number];
                (p.begun, p.since) = (true, Instant::now());
                p.list.clone()
            };
            let open = Open { list, number, name: 0, marks: Vec::new(), crumbs: Vec::new(), behind: 0, leads: None, traces: false, touch: None, alias_log: None, holds: Vec::new() };
            super::trail::begins(&open, compute);
            return Ok(open);
        }
        let kind_of = [D3D12_COMMAND_LIST_TYPE_DIRECT, self.dispatch_type][kind];
        // SAFETY: plain creations.
        let (allocator, list) = unsafe {
            let allocator: ID3D12CommandAllocator = self.device.CreateCommandAllocator(kind_of).map_err(err("memory for a list"))?;
            let list: ID3D12GraphicsCommandList = self.device.CreateCommandList(0, kind_of, &allocator, None).map_err(err("a list"))?;
            (allocator, list.cast::<ID3D12GraphicsCommandList7>().map_err(err("a list that knows barriers"))?)
        };
        let number = {
            let mut pairs = lock(&self.pairs);
            pairs.push(Pair { allocator, list: list.clone(), kind, begun: true, sent: false, since: Instant::now(), ending: None, holds: Vec::new() });
            pairs.len() - 1
        };
        let open = Open { list, number, name: 0, marks: Vec::new(), crumbs: Vec::new(), behind: 0, leads: None, traces: false, touch: None, alias_log: None, holds: Vec::new() };
        super::trail::begins(&open, compute);
        Ok(open)
    }

    fn send(&self, open: Open, token: usize) {
        // SAFETY: the list a context of the engine's has open.
        match unsafe { objects::List::at(token) } {
            Some(list) => list.put(Order::Run(open)),
            None => self.lost(open, &self.counts.nowhere),
        }
    }

    fn beside(&self) -> bool {
        self.dispatch_type == D3D12_COMMAND_LIST_TYPE_COMPUTE
    }

    fn send_late(&self, open: Open, token: usize) {
        // SAFETY: as for `send`.
        match unsafe { objects::List::at(token) } {
            Some(list) => list.put(Order::Late(open)),
            None => self.lost(open, &self.counts.nowhere),
        }
    }

    fn send_beside(&self, open: Open, token: usize) {
        // SAFETY: as for `send`.
        match unsafe { objects::List::at(token) } {
            Some(list) => list.put(Order::Beside(open)),
            None => self.lost(open, &self.counts.nowhere),
        }
    }

    fn send_alone(&self, open: Open, token: usize) {
        // SAFETY: as for `send`.
        match unsafe { objects::List::at(token) } {
            Some(list) => list.put(Order::Alone(open)),
            None => self.lost(open, &self.counts.nowhere),
        }
    }

    fn waste(&self, open: Open) {
        super::rings::wasted(open.number);
        self.give_back(open.number);
    }

    fn drop_broken(&self, open: Open) {
        super::rings::wasted(open.number);
        let pair = &mut lock(&self.pairs)[open.number];
        (pair.begun, pair.sent) = (false, false);
        pair.ending = None;
        pair.holds.clear();
    }

    fn still(&self, f: &mut dyn FnMut()) -> Result<(), [usize; 2]> {
        let began = Instant::now();
        loop {
            {
                // (Whoever begins a list needs these.)
                let pairs = lock(&self.pairs);
                let sent = pairs.iter().filter(|p| p.begun && p.sent).count();
                let unsent = pairs.iter().filter(|p| p.begun).count() - sent;
                if unsent + sent == 0 {
                    f();
                    return Ok(());
                }
                if began.elapsed() >= if unsent != 0 { UNSENT } else { THROUGH } {
                    return Err([unsent, sent]);
                }
            }
            // (The thread that follows the queues gives them back.)
            std::thread::sleep(Duration::from_micros(200));
        }
    }
}

/// An event, given back in the end.
struct Event(HANDLE);

// SAFETY: a handle of the process, for any of its threads.
unsafe impl Send for Event {}
// SAFETY: as above.
unsafe impl Sync for Event {}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: ours.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// A word of the engine's, as the card has it.
struct Signal {
    timeline: Arc<Timeline>,
    /// Whether somebody signals the fence as the word is written: a queue, or [`Signals::told`].
    followed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Writer {
    Queue(usize),
    Cpu(u32),
}

struct Timeline {
    fence: ID3D12Fence,
    first: Option<Writer>,
    last: AtomicU64,
    // A lower value may still be queued, even with increasing submissions
    // from different writers. Memory-following fences also keep their waits.
    may_rewind: AtomicBool,
}

impl Timeline {
    fn writing(&self, writer: Writer, value: u64, fell: &AtomicU64) {
        if value < self.last.swap(value, Relaxed) {
            self.may_rewind.store(true, Release);
            fell.fetch_add(1, Relaxed);
        } else if self.first != Some(writer) {
            self.may_rewind.store(true, Release);
        }
    }
}

/// A word and its fence that do not say the same yet.
struct Late {
    address: u64,
    value: u64,
    timeline: Arc<Timeline>,
    /// The card writes it: the memory follows the fence. Else a queue waits for one that nobody was seen to write: the fence follows the memory.
    by_card: bool,
    /// The end of the frame before has to be over too, up to this signal: who reads the word takes it that all before it is done.
    last: u64,
}

/// The engine has some forty words: with one place for each hash about a quarter of them would find theirs taken.
const KNOWN: usize = 64;
const PROBES: usize = 16;

/// The words the engine's queues wait for each other with, by address.
struct Signals {
    device: ID3D12Device,
    all: Mutex<HashMap<u64, Signal>>,
    // Only the identity of a followed fence is immutable. Never cache a word
    // value: both CPU and queue writes can rewind it.
    // Entries stay for good and are added under `all`, each at the first free
    // place from its own on: a lookup may stop at one that is empty.
    known: [OnceLock<(u64, Arc<Timeline>)>; KNOWN],
    late: Mutex<Vec<Late>>,
    /// Those of `late` that the card is through with, on their way to memory. (Taken before `late`.)
    through: Mutex<Vec<Late>>,
    any: AtomicBool,
    wake: Event,
    /// How far the queue for the end of a frame is.
    last: ID3D12Fence,
    /// Reuse the fence of a known writer for both queues and drop/publish off lock.
    optimize: bool,
    opt2: bool,
    waits: AtomicU64,
    completed_waits: AtomicU64,
    ordered_waits: AtomicU64,
    writes: AtomicU64,
    told: AtomicU64,
    /// Waits for words nobody was seen to write; writes of less than was there; words whose memory was gone.
    strange: AtomicU64,
    fell: AtomicU64,
    gone: AtomicU64,
}

impl Signals {
    fn new(device: &ID3D12Device, last: ID3D12Fence) -> Result<Signals, String> {
        // SAFETY: a plain creation.
        let wake = Event(unsafe { CreateEventW(None, false, false, None) }.map_err(err("an event for our lists"))?);
        Ok(Signals {
            device: device.clone(),
            all: Mutex::default(),
            known: std::array::from_fn(|_| OnceLock::new()),
            late: Mutex::default(),
            through: Mutex::default(),
            any: AtomicBool::new(false),
            wake,
            last,
            optimize: super::dlss_inputs::says("LARP_PC_SUBMIT_OPT"),
            opt2: *SUBMIT_OPT2,
            waits: AtomicU64::new(0),
            completed_waits: AtomicU64::new(0),
            ordered_waits: AtomicU64::new(0),
            writes: AtomicU64::new(0),
            told: AtomicU64::new(0),
            strange: AtomicU64::new(0),
            fell: AtomicU64::new(0),
            gone: AtomicU64::new(0),
        })
    }

    /// Where the word may be among the known ones, in the order to look.
    #[inline]
    fn places(&self, address: u64) -> impl Iterator<Item = &OnceLock<(u64, Arc<Timeline>)>> {
        let first = (address.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58) as usize;
        let probes = if self.optimize { PROBES } else { 1 };
        (first..first + probes).map(|i| &self.known[i % KNOWN])
    }

    #[inline]
    fn known(&self, address: u64) -> Option<&Arc<Timeline>> {
        self.places(address).map_while(OnceLock::get).find(|(at, _)| *at == address).map(|(_, timeline)| timeline)
    }

    /// The word's fence for a write or a wait (`None`), and whether a writer is known.
    fn fence(&self, address: u64, write: Option<(Writer, u64)>) -> (Arc<Timeline>, bool) {
        if self.opt2 && let Some(timeline) = self.known(address) {
            if let Some((writer, value)) = write {
                timeline.writing(writer, value, &self.fell);
            }
            return (timeline.clone(), true);
        }
        let mut all = lock(&self.all);
        let s = match all.entry(address) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                // SAFETY: a plain creation.
                let fence = checked(&self.device, "engine word fence creation", 0, unsafe { self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) });
                let timeline = Arc::new(Timeline {
                    fence,
                    first: write.map(|(writer, _)| writer),
                    last: AtomicU64::new(0),
                    may_rewind: AtomicBool::new(write.is_none()),
                });
                e.insert(Signal { timeline, followed: false })
            }
        };
        if let Some((writer, value)) = write {
            s.timeline.writing(writer, value, &self.fell);
            if !std::mem::replace(&mut s.followed, true) {
                // From now on it is signalled as it is written: nothing may set it to what the memory said some time ago.
                lock(&self.late).retain(|l| l.by_card || l.address != address);
                if self.opt2 && let Some(place) = self.places(address).find(|p| p.get().is_none()) {
                    // (`all` is locked: nobody else takes the place, and no word comes here twice.)
                    let _ = place.set((address, s.timeline.clone()));
                }
            }
        }
        (s.timeline.clone(), s.followed)
    }

    fn write(&self, queue: &ID3D12CommandQueue, address: u64, value: u64, last: u64) -> bool {
        self.writes.fetch_add(1, Relaxed);
        let writer = Writer::Queue(queue.as_raw() as usize);
        let (timeline, _) = self.fence(address, Some((writer, value)));
        // SAFETY: a fence that lives as long as `self`.
        checked(&self.device, "engine word signal", value, unsafe { queue.Signal(&timeline.fence, value) });
        self.is_late(Late { address, value, timeline, by_card: true, last });
        true
    }

    /// Whether a new completion point is needed. The caller always keeps the execution
    /// boundary. Only a single physical queue can use its own prior ordering, and
    /// only for a known, single GPU writer that has never rewound the word.
    fn wait(&self, queue: &ID3D12CommandQueue, also: Option<&ID3D12CommandQueue>, address: u64, value: u64, mut one: Option<&mut Going>) -> bool {
        self.waits.fetch_add(1 + u64::from(also.is_some()), Relaxed);
        let mut known = None;
        let mut needed = false;
        for q in [Some(queue), also].into_iter().flatten() {
            let (timeline, followed) = known.take().unwrap_or_else(|| self.fence(address, None));
            let fence = &timeline.fence;
            let stable = followed && !timeline.may_rewind.load(Acquire);
            let gpu = matches!(timeline.first, Some(Writer::Queue(_)));
            let prior = one.take().filter(|_| stable && gpu);
            if prior.as_ref().and_then(|g| g.ordered).is_some_and(|(at, n)| at == address && n >= value) {
                self.ordered_waits.fetch_add(1, Relaxed);
                continue;
            }
            // SAFETY: a plain query. Never count device removal as completion.
            let complete = self.opt2 && stable && reached(unsafe { fence.GetCompletedValue() }, value);
            if complete {
                self.completed_waits.fetch_add(1, Relaxed);
                // A new GPU dependency can be complete before look() has copied
                // its word to memory. Don't attach it to an older landing that
                // the follower may already be draining. CPU words are in place.
                needed |= gpu;
            } else {
                needed = true;
                // SAFETY: a fence that lives as long as `self`, on the queues' device.
                checked(&self.device, "engine word wait", value, unsafe { q.Wait(fence, value) });
                if let Some(g) = prior {
                    g.ordered = Some((address, value));
                }
            }
            if (self.optimize || self.opt2) && followed {
                known = Some((timeline, true));
                continue;
            }
            // SAFETY: a plain query.
            let there = reached(unsafe { fence.GetCompletedValue() }, value);
            // (One that was set once and for all is waited for again and again.)
            if !followed && !there {
                // A writer could have appeared between fence() and Wait(). Keep the same all -> late order as fence()
                // so an old memory value can never be registered to signal a fence that now has a writer.
                let all = lock(&self.all);
                if all.get(&address).is_some_and(|s| s.followed) {
                    continue;
                }
                self.strange.fetch_add(1, Relaxed);
                self.is_late(Late { address, value, timeline, by_card: false, last: 0 });
            }
        }
        needed
    }

    fn told(&self, address: u64, value: u64) {
        self.told.fetch_add(1, Relaxed);
        // SAFETY: the calling thread's own ID.
        let writer = Writer::Cpu(unsafe { GetCurrentThreadId() });
        let (timeline, _) = self.fence(address, Some((writer, value)));
        // SAFETY: as above.
        checked(&self.device, "CPU word signal", value, unsafe { timeline.fence.Signal(value) });
    }

    fn is_late(&self, l: Late) {
        lock(&self.late).push(l);
        if !self.any.swap(true, Release) {
            // SAFETY: ours.
            let _ = unsafe { SetEvent(self.wake.0) };
        }
    }

    fn any_late(&self) -> bool {
        self.any.load(Acquire)
    }

    /// Lets memory and fences say the same.
    fn look(&self, mut last: Option<u64>) {
        if !self.any_late() {
            return;
        }
        // One at a time: the values of a word get to memory in their order, and who comes second finds there what the first took.
        let mut through = lock(&self.through);
        let mut late = lock(&self.late);
        through.extend(late.extract_if(.., |l| self.is_through(l, &mut last)).filter(|l| l.by_card));
        if self.optimize && !through.is_empty() {
            // Asking Windows for each word takes long. Whoever writes one meanwhile must not wait for that.
            drop(late);
            through.drain(..).for_each(|l| self.publish(&l));
            late = lock(&self.late);
        } else {
            through.drain(..).for_each(|l| self.publish(&l));
        }
        // Only now: until then nobody may take it that memory has it all.
        self.any.store(!late.is_empty(), Release);
    }

    /// Whether the fence has come so far, for a word the card writes. For any other the fence follows the memory here.
    fn is_through(&self, l: &Late, last: &mut Option<u64>) -> bool {
        if l.by_card {
            // Word fences may fall. Only LAST has a monotone timeline we can reuse across writes.
            // SAFETY: plain queries.
            if !reached(unsafe { l.timeline.fence.GetCompletedValue() }, l.value) {
                return false;
            }
            if last.is_none_or(|done| !reached(done, l.last)) {
                // SAFETY: LAST lives with the submission.
                let done = unsafe { self.last.GetCompletedValue() };
                if let Some(cached) = last {
                    *cached = done;
                }
                return reached(done, l.last);
            }
            return true;
        }
        let Some(now) = word(l.address) else {
            self.gone.fetch_add(1, Relaxed);
            return true;
        };
        if now >= l.value {
            // SAFETY: nobody else signals it (see [`Self::fence`], which takes the lock of `late`).
            checked(&self.device, "CPU late word signal", now, unsafe { l.timeline.fence.Signal(now) });
        }
        now >= l.value
    }

    /// The memory follows the fence.
    fn publish(&self, l: &Late) {
        if word(l.address).is_none() {
            self.gone.fetch_add(1, Relaxed);
            return;
        }
        // SAFETY: memory of the title's with a word its queues use, which is there.
        unsafe { AtomicU64::from_ptr(l.address as *mut u64) }.store(l.value, Release);
        labels::went("in memory", 0, l.address, l.value);
    }

    fn line(&self) -> String {
        let n = |v: &AtomicU64| v.load(Relaxed);
        let known = lock(&self.all).len();
        format!(
            "{known} words between the queues: {} waits, {} writes of the card's, {} of the processor's; {} waits for one nobody was seen to write, {} \
             writes of less than was there, {} words whose memory was gone; {} waits already complete; {} waits already ordered",
            n(&self.waits),
            n(&self.writes),
            n(&self.told),
            n(&self.strange),
            n(&self.fell),
            n(&self.gone),
            n(&self.completed_waits),
            n(&self.ordered_waits),
        )
    }
}

#[cfg(test)]
#[path = "submit_tests.rs"]
mod tests;

#[cfg(test)]
mod opt_tests {
    use super::*;
    use crate::render::testgpu::Gpu;

    #[test]
    fn empty_compute_batches_share_only_an_outstanding_uninterrupted_signal() {
        let Some(gpu) = Gpu::get() else { return };
        for optimize in [false, true] {
            let mut s = Submission::new(&gpu.device, gpu.queue.clone(), Mapper::new(&gpu.device).unwrap()).unwrap();
            s.signals.optimize = optimize;
            let gate = AtomicU64::new(0);
            let address = gate.as_ptr() as u64;
            let words: [Arc<Word>; 4] = Default::default();
            s.told(address, 0);
            s.go(1, vec![Order::Wait { address, value: 1 }]);
            s.signal(1, &words[0], 1);
            s.signal(1, &words[1], 2);
            s.go(1, vec![Order::Wait { address, value: 2 }]);
            s.signal(1, &words[2], 3);
            assert_eq!(s.counts.signals.load(Relaxed), if optimize { 2 } else { 3 });
            assert_eq!(s.counts.shared_signals.load(Relaxed), u64::from(optimize));
            s.land();
            assert_eq!(words.each_ref().map(|w| w.now()), [0; 4]);
            let until = |i: usize| {
                let start = Instant::now();
                while words[i].now() == 0 {
                    s.land();
                    assert!(start.elapsed() < Duration::from_secs(5));
                    std::thread::yield_now();
                }
            };
            s.told(address, 1);
            until(1);
            assert_eq!(words.each_ref().map(|w| w.now()), [1, 2, 0, 0]);
            s.told(address, 2);
            until(2);
            // Once the previous landing has been consumed there must be a new wake.
            s.signal(1, &words[3], 4);
            until(3);
            assert_eq!(words.each_ref().map(|w| w.now()), [1, 2, 3, 4]);
            assert_eq!(s.counts.signals.load(Relaxed), if optimize { 3 } else { 4 });
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn early_and_final_word_waiters_and_events_are_independent() {
        use windows::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};

        let word = Arc::<Word>::default();
        // SAFETY: the test owns this event and joins every waiter before it goes.
        let event = Event(unsafe { CreateEventW(None, true, false, None) }.unwrap());
        word.tell(7, event.0.0 as usize);
        let (tx, rx) = std::sync::mpsc::channel();
        let waiters = [false, true, false, true].map(|early| {
            let (word, tx) = (word.clone(), tx.clone());
            std::thread::spawn(move || {
                if early { word.wait_soon(7) } else { word.wait(7) }
                tx.send(early).unwrap();
            })
        });
        let timeout = Duration::from_secs(5);
        let start = Instant::now();
        while *SUBMIT_OPT2 && lock(&word.listeners).sleepers != [2, 2] && start.elapsed() < timeout {
            std::thread::yield_now();
        }
        let registered = lock(&word.listeners).sleepers;
        word.soon(7);
        let early = [(); 2].map(|_| rx.recv_timeout(timeout));
        // SAFETY: a nonblocking query of our own event.
        let before = unsafe { WaitForSingleObject(event.0, 0) };
        word.reached(7);
        for waiter in waiters {
            waiter.join().unwrap();
        }
        assert_eq!(registered, if *SUBMIT_OPT2 { [2, 2] } else { [0, 0] });
        assert_eq!(early, [Ok(true); 2]);
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [false, false]);
        assert_eq!(before, WAIT_TIMEOUT);
        assert_eq!(unsafe { WaitForSingleObject(event.0, 0) }, WAIT_OBJECT_0);
        assert_eq!(lock(&word.listeners).sleepers, [0, 0]);
    }

    #[test]
    fn completed_waits_keep_list_boundaries_and_a_rewound_fence_blocks_again() {
        let Some(gpu) = Gpu::get() else { return };
        for opt2 in [false, true] {
            let mut s = Submission::new(&gpu.device, gpu.queue.clone(), Mapper::new(&gpu.device).unwrap()).unwrap();
            s.signals.opt2 = opt2;
            let gate = AtomicU64::new(0);
            let address = gate.as_ptr() as u64;
            let run = || {
                let open = s.open(false).unwrap();
                // SAFETY: a fresh list of this queue, with no commands.
                unsafe { open.list.Close() }.unwrap();
                Order::Run(open)
            };
            let done = Arc::<Word>::default();
            s.told(address, 5);
            s.go(0, vec![run(), Order::Wait { address, value: 5 }, run()]);
            s.signal(0, &done, 1);
            let until = |value| {
                let start = Instant::now();
                while done.now() < value {
                    s.land();
                    assert!(start.elapsed() < Duration::from_secs(5));
                    std::thread::yield_now();
                }
            };
            until(1);
            assert_eq!(s.counts.calls[0].load(Relaxed), 2);
            assert_eq!(s.signals.completed_waits.load(Relaxed), u64::from(opt2));
            s.told(address, 1);
            s.go(0, vec![Order::Wait { address, value: 3 }]);
            s.signal(0, &done, 2);
            std::thread::sleep(Duration::from_millis(10));
            s.land();
            let before = done.now();
            s.told(address, 3);
            until(2);
            assert_eq!(before, 1);
            assert_eq!(s.signals.fell.load(Relaxed), 1);
            assert_eq!(s.signals.completed_waits.load(Relaxed), u64::from(opt2));
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn a_pending_rewind_keeps_waits_even_while_the_completed_value_is_high() {
        let Some(gpu) = Gpu::get() else { return };
        // SAFETY: a separate fence to hold the queue before the rewind.
        let gate: ID3D12Fence = unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
        let mut signals = Signals::new(&gpu.device, gate.clone()).unwrap();
        signals.opt2 = true;
        let word = AtomicU64::new(5);
        let address = word.as_ptr() as u64;
        signals.write(&gpu.queue, address, 5, 0);
        gpu.run(|_| {});
        signals.look(None);
        signals.wait(&gpu.queue, None, address, 5, None);
        assert_eq!(signals.completed_waits.load(Relaxed), 1);
        // SAFETY: both fences live until the queue has drained.
        unsafe { gpu.queue.Wait(&gate, 1) }.unwrap();
        signals.write(&gpu.queue, address, 1, 0);
        // The queue had previously ordered 5. A pending rewind invalidates that
        // proof just as it invalidates the completed value.
        let mut g = Going { ordered: Some((address, 5)), ..Default::default() };
        let needed = signals.wait(&gpu.queue, None, address, 1, Some(&mut g));
        unsafe { gate.Signal(1) }.unwrap();
        gpu.run(|_| {});
        signals.look(None);
        assert!(needed);
        assert_eq!(signals.ordered_waits.load(Relaxed), 0);
        assert_eq!(word.load(Acquire), 1);
        assert_eq!(signals.completed_waits.load(Relaxed), 1);
        assert_eq!(signals.fell.load(Relaxed), 1);
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn both_queues_wait_for_the_same_known_writer() {
        let Some(gpu) = Gpu::get() else { return };
        // SAFETY: plain creations on the test device.
        let other: ID3D12CommandQueue = unsafe { gpu.device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()) }.unwrap();
        let fence = || -> ID3D12Fence {
            // SAFETY: as above.
            unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap()
        };
        for optimize in [false, true] {
            let mut signals = Signals::new(&gpu.device, fence()).unwrap();
            signals.optimize = optimize;
            let word = AtomicU64::new(1);
            let address = word.as_ptr() as u64;
            signals.told(address, 1);
            let done = [fence(), fence()];
            signals.wait(&gpu.queue, Some(&other), address, 2, None);
            for (queue, end) in [&gpu.queue, &other].into_iter().zip(&done) {
                // SAFETY: both fences stay live until the queues pass their waits.
                unsafe { queue.Signal(end, 1) }.unwrap();
            }
            // SAFETY: plain queries.
            let reached_both = || done.each_ref().map(|f| unsafe { f.GetCompletedValue() });
            std::thread::sleep(Duration::from_millis(10));
            let before = reached_both();
            signals.told(address, 2);
            let start = Instant::now();
            while reached_both() != [1, 1] {
                assert!(start.elapsed() < Duration::from_secs(5));
                std::thread::yield_now();
            }
            assert_eq!(before, [0, 0]);
            assert_eq!(signals.waits.load(Relaxed), 2);
            assert!(!signals.any_late());
        }
    }

    #[test]
    fn words_that_share_a_place_are_all_found_without_the_lock() {
        let Some(gpu) = Gpu::get() else { return };
        for optimize in [false, true] {
            // SAFETY: a plain creation on the test device.
            let last = unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
            let mut signals = Signals::new(&gpu.device, last).unwrap();
            (signals.optimize, signals.opt2) = (optimize, true);
            let inverse = (0..6).fold(1u64, |x, _| x.wrapping_mul(2u64.wrapping_sub(0x9e37_79b9_7f4a_7c15u64.wrapping_mul(x))));
            let words: Vec<u64> = (1..=PROBES as u64 + 2).map(|i| (63 << 58 | i).wrapping_mul(inverse)).collect();
            for (i, &address) in words.iter().enumerate() {
                assert!(signals.known(address).is_none());
                signals.told(address, i as u64 + 1);
                signals.told(address, i as u64 + 2);
            }
            let found = words.iter().filter(|&&a| signals.known(a).is_some()).count();
            assert_eq!(found, if optimize { PROBES } else { 1 });
            for (i, &address) in words.iter().enumerate() {
                let (timeline, followed) = signals.fence(address, None);
                assert!(followed && Arc::ptr_eq(&timeline, &lock(&signals.all)[&address].timeline), "word {i} has another's fence");
                // SAFETY: a plain query.
                assert_eq!(unsafe { timeline.fence.GetCompletedValue() }, i as u64 + 2);
            }
            assert_eq!(lock(&signals.all).len(), words.len());
            assert_eq!(signals.fell.load(Relaxed), 0);
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn memory_follows_in_order_and_what_is_not_through_stays() {
        let Some(gpu) = Gpu::get() else { return };
        for optimize in [false, true] {
            // SAFETY: plain creations on the test device.
            let last: ID3D12Fence = unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
            let mut signals = Signals::new(&gpu.device, last.clone()).unwrap();
            signals.optimize = optimize;
            let words: [AtomicU64; 4] = Default::default();
            let at = words.each_ref().map(|w| w.as_ptr() as u64);
            let has = || words.each_ref().map(|w| w.load(Acquire));
            signals.write(&gpu.queue, at[0], 3, 0);
            signals.write(&gpu.queue, at[1], 5, 1);
            signals.write(&gpu.queue, at[0], 7, 0);
            signals.write(&gpu.queue, 8, 1, 0);
            // SAFETY: a queue of the same device, which this holds up until its word is told of.
            let other: ID3D12CommandQueue = unsafe { gpu.device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()) }.unwrap();
            signals.wait(&other, None, at[2], 2, None);
            gpu.run(|_| {});
            signals.look(None);
            assert_eq!(has(), [7, 0, 0, 0]);
            assert_eq!(signals.gone.load(Relaxed), 1, "there is no memory at 8");
            assert!(signals.any_late() && lock(&signals.through).is_empty());
            assert_eq!(lock(&signals.late).iter().map(|l| l.address).collect::<Vec<_>>(), [at[1], at[2]]);
            words[2].store(2, Release);
            // SAFETY: ours.
            unsafe { last.Signal(1) }.unwrap();
            signals.look(None);
            assert_eq!(has(), [7, 5, 2, 0]);
            assert!(!signals.any_late() && lock(&signals.late).is_empty());
            // SAFETY: the other queue goes on, and is through before it goes.
            let done: ID3D12Fence = unsafe { gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
            unsafe {
                other.Signal(&done, 1).unwrap();
                done.SetEventOnCompletion(1, HANDLE::default()).unwrap();
            }
            // The next ones need no new memory.
            let room = lock(&signals.through).capacity();
            signals.write(&gpu.queue, at[3], 9, 0);
            gpu.run(|_| {});
            signals.look(None);
            assert_eq!((has(), lock(&signals.through).capacity()), ([7, 5, 2, 9], room));
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// Whoever hears of a batch finds the words it wrote in memory, also while others write and two threads look.
    #[test]
    fn a_batch_is_never_told_of_before_its_words() {
        const ROUNDS: u64 = 300;
        let Some(gpu) = Gpu::get() else { return };
        for optimize in [false, true] {
            let mut s = Submission::new(&gpu.device, gpu.queue.clone(), Mapper::new(&gpu.device).unwrap()).unwrap();
            s.signals.optimize = optimize;
            let words: [[AtomicU64; 4]; 3] = Default::default();
            let done: [Arc<Word>; 3] = Default::default();
            let over = AtomicU32::new(0);
            std::thread::scope(|scope| {
                for _ in 0..2 {
                    scope.spawn(|| {
                        while over.load(Acquire) < 3 {
                            s.land();
                        }
                    });
                }
                for which in 0..3 {
                    let (s, words, done, over) = (&s, &words[which], &done[which], &over);
                    scope.spawn(move || {
                        let began = Instant::now();
                        let mut wrong = 0;
                        for n in 1..=ROUNDS {
                            let open = s.open(which != 0).unwrap();
                            // SAFETY: a fresh list of ours, with no commands.
                            unsafe { open.list.Close() }.unwrap();
                            let writes = words.iter().map(|w| Order::Write { address: w.as_ptr() as u64, value: n });
                            s.go(which, std::iter::once(Order::Run(open)).chain(writes).collect());
                            s.signal(which, done, n);
                            while done.now() < n && began.elapsed() < Duration::from_secs(60) {
                                std::hint::spin_loop();
                            }
                            wrong += words.iter().filter(|w| w.load(Acquire) != n).count();
                        }
                        over.fetch_add(1, Release);
                        assert_eq!((wrong, done.now()), (0, ROUNDS));
                    });
                }
            });
            assert!(!s.signals.any_late());
            assert!(lock(&s.pairs).iter().all(|p| !p.begun), "a list was forgotten");
            assert_eq!([0, 1, 2].map(|q| (s.counts.ran[q].load(Relaxed), s.counts.calls[q].load(Relaxed))), [(ROUNDS, ROUNDS); 3]);
            assert_ne!(s.counts.longest.load(Relaxed), 0);
        }
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }
}
