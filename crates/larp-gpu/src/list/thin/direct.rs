//! Draws written down from the engine's own state, without its flush
//! (`PROSECCO_DIRECT_DRAWS`, a trial on two of its ten draw functions).
//!
//! A draw function of the engine (`draw_indexed(context, count, instances,
//! first, base)`) looks at the bits its passes raised in the context, calls
//! a method of the list for each thing that changed, and then the draw. The
//! methods are ours ([`super`]) and write words down. Here the words are
//! made from the context itself, and the engine's function is not run.
//!
//! The idea, the places in the context and what a flush leaves behind are
//! from Darner's native renderer (`native/crates/darner-pc/src/render/
//! engine.rs`, `recorder.rs` and `hooks.rs`, v2026.12.25.01, GPL-3.0-or-
//! later), which replaces all ten. This is not that code: Darner makes the
//! card's commands from the context, we make the words of our own lists, so
//! everything behind them (`crate::draw`) stays as it is.
//!
//! **Learned, not assumed.** Which raised bit makes the engine send what is
//! not written here. Draws are sorted by what the engine decides by
//! ([`Key`]), and for each kind the engine's own words are read first: each
//! command must be one we can make from the context, bit for bit
//! ([`Piece`]), always the same ones in the same order, and the function
//! must have changed nothing but the four words a flush changes, neither in
//! the context nor in the part of the list the title sees. After
//! [`NEEDED`] draws of a kind without a difference we make them, and one in
//! up to [`FURTHEST`] is made by the engine again and compared. One
//! difference, at any time, gives the kind back to the engine for good.
//! Draws that bind a table, a pipeline or a target are such kinds: their
//! commands are none of the pieces.
//!
//! What this cannot see: a change the function makes outside the context
//! and the list. Darner's replacement makes none, for the same build.

use super::super::{List, This, state};
use super::{
    BLEND_FACTOR, Front, GRAPHICS_CONSTANTS, INDEX_BUFFER, Plain, ROOT_VIEW, SCISSORS, VERTEX_BUFFERS, VIEWPORTS, chunk,
    commands, front, is_front, is_pure_state_op, repeatable,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering::{Acquire, Relaxed, Release}};
use std::sync::{OnceLock, RwLock};
use std::time::Instant;

/// Places in the engine's context (`rage` graphics context of 1.0.2.1).
mod at {
    /// Bits raised since the last flush.
    pub(super) const PENDING: usize = 0x20;
    /// Addresses of the root shader and unordered access views.
    pub(super) const SHADER: usize = 0xda40;
    pub(super) const UNORDERED: usize = 0xda80;
    /// "Something was recorded".
    pub(super) const WORKED: usize = 0x121a4;
    pub(super) const BLEND_FACTOR: usize = 0x12310;
    /// The graphics programs' record: which root parameters they take.
    pub(super) const LAYOUT: usize = 0x12328;
    pub(super) const VIEWPORT: usize = 0x12338;
    pub(super) const SCISSOR: usize = 0x12350;
    pub(super) const QUAD_MASK: usize = 0x12360;
    pub(super) const STENCIL: usize = 0x12368;
    pub(super) const DEPTH_STATE: usize = 0x1236e;
    pub(super) const DEPTH_BOUNDS: usize = 0x12370;
    pub(super) const TOPOLOGY: usize = 0x1237d;
    pub(super) const VERTEX: usize = 0x12420;
    /// Bits that wait for the next draw, and for the next dispatch.
    pub(super) const DRAW_BITS: usize = 0x12520;
    pub(super) const DISPATCH_BITS: usize = 0x12528;
    pub(super) const VERTEX_COUNT: usize = 0x12530;
    pub(super) const VERTEX_PLACE: usize = 0x12538;
    pub(super) const INDEX: usize = 0x12638;
    /// The open list, and the barrier groups that wait.
    pub(super) const LIST: usize = 0x12780 + 0x48;
    pub(super) const GROUPS: usize = 0x12780 + 0x1b1a0;
    pub(super) const CONSTANTS: usize = 0x47a48;
}
/// In the programs' record: first or only root parameter, and number, of the
/// constants, the shader views and the unordered access views.
const ROOTS: usize = 0x56;

const DRAW_MASK: u64 = 0x3ff_fffd_ffff;
const DISPATCH_MASK: u64 = 0x372_0002_f0ff;
/// Raised for a dispatch again when a draw used them up.
const SHARED: u64 = 0x70_0000_f0ff;
/// A pass wants to be called before the flush.
const CALL_BACK: u64 = 0x300_0000_0000;

/// Draws of a kind the engine's words must agree with ours in, in a row.
const NEEDED: u32 = 512;
/// The most draws of a trusted kind a thread makes between two comparisons.
const FURTHEST: u32 = 256;
/// Draws of a kind after which the whole context is compared, not only the
/// parts the flush works with.
const WHOLE: u32 = 24;
/// Kinds kept apart; draws of more are the engine's.
const MOST_KINDS: usize = 2048;
/// Room for the longest draw with its state, in words.
const ROOM: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Off,
    /// Compared and counted, never made here.
    Check,
    On,
}

impl Mode {
    /// `PROSECCO_DIRECT_DRAWS`: `1` on, `check`, else off.
    fn parse(asked: Option<&str>) -> Mode {
        match asked.map(str::trim) {
            Some("1" | "on") => Mode::On,
            Some("check") => Mode::Check,
            _ => Mode::Off,
        }
    }
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| Mode::parse(std::env::var("PROSECCO_DIRECT_DRAWS").ok().as_deref()))
}

/// Whether the draw functions are to be detoured to [`draw`] at all.
pub fn wanted() -> bool {
    mode() != Mode::Off
}

/// The engine's table of depth states, by address (0: not known).
static DEPTH_STATES: AtomicUsize = AtomicUsize::new(0);

/// Where the engine's table of depth states is. Call before the first draw.
pub fn depth_states(table: usize) {
    DEPTH_STATES.store(table, Release);
}

/// The call: `one` for the function that draws a single instance.
#[derive(Clone, Copy, Debug)]
pub struct Call {
    pub one: bool,
    pub count: u32,
    pub instances: u32,
    pub first: u32,
    pub base: i32,
}

/// # Safety
/// `place` can be read as a `T` (the engine's memory; no reference is made).
#[inline]
unsafe fn get<T: Copy>(place: usize) -> T {
    // SAFETY: the caller's.
    unsafe { (place as *const T).read_unaligned() }
}

/// # Safety
/// As [`get`], for writing.
#[inline]
unsafe fn put<T: Copy>(place: usize, value: T) {
    // SAFETY: the caller's.
    unsafe { (place as *mut T).write_unaligned(value) }
}

/// What the engine decides by, as far as it is known: draws that agree in it
/// are expected to send the same commands. (Where they do not, the kind
/// stays the engine's.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Key {
    bits: u64,
    roots: [u8; 6],
    one: bool,
    /// Nothing bound as vertices (1), as indices (2).
    bare: u8,
}

impl Key {
    /// # Safety
    /// `ctx` is a context of the engine's on the thread that records into it.
    unsafe fn of(ctx: usize, one: bool) -> Option<Key> {
        // SAFETY: the caller's; the record lives as long as its programs.
        unsafe {
            let record = get::<usize>(ctx + at::LAYOUT);
            if record == 0 {
                return None;
            }
            let vertices = (0..vertex_count(ctx)).any(|i| get::<usize>(ctx + at::VERTEX + 8 * i) != 0);
            let indices = get::<usize>(ctx + at::INDEX) != 0;
            Some(Key {
                bits: get::<u64>(ctx + at::DRAW_BITS) | get::<u64>(ctx + at::PENDING),
                roots: get(record + ROOTS),
                one,
                bare: u8::from(!vertices) | u8::from(!indices) << 1,
            })
        }
    }

    fn slot(&self) -> usize {
        let roots = self.roots.iter().fold(0u64, |h, &b| h << 8 | u64::from(b));
        let mixed = (self.bits ^ roots.rotate_left(17) ^ u64::from(self.one) << 63 ^ u64::from(self.bare) << 61)
            .wrapping_mul(0x9e37_79b9_7f4a_7c15);
        (mixed >> 57) as usize
    }
}

/// One command, as made from the context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Piece {
    Topology,
    Stencil,
    DepthBounds,
    QuadMask,
    BlendFactor,
    Viewport,
    Scissor,
    Indices,
    Vertices,
    Constants,
    /// The so-many-th root shader view, and unordered access view.
    Shader(u8),
    Unordered(u8),
    Draw,
}

impl Piece {
    /// Which piece a command can only be.
    fn of(op: u64, args: &[u64], roots: &[u8; 6]) -> Option<Piece> {
        const TOPOLOGY: u64 = Plain::TOPOLOGY as u64;
        const STENCIL: u64 = Plain::STENCIL_REF as u64;
        const BOUNDS: u64 = Plain::DEPTH_BOUNDS as u64;
        const QUADS: u64 = Plain::QUAD_MASK as u64;
        const DRAW: u64 = Plain::DRAW_INDEXED as u64;
        Some(match op {
            TOPOLOGY => Piece::Topology,
            STENCIL => Piece::Stencil,
            BOUNDS => Piece::DepthBounds,
            QUADS => Piece::QuadMask,
            BLEND_FACTOR => Piece::BlendFactor,
            VIEWPORTS => Piece::Viewport,
            SCISSORS => Piece::Scissor,
            INDEX_BUFFER => Piece::Indices,
            VERTEX_BUFFERS => Piece::Vertices,
            GRAPHICS_CONSTANTS => Piece::Constants,
            DRAW => Piece::Draw,
            ROOT_VIEW => {
                let slot = u8::try_from(args.first()? >> 32).ok()?;
                let within = |first: u8, count: u8| slot.checked_sub(first).filter(|&i| i < count);
                match (within(roots[2], roots[3]), within(roots[4], roots[5])) {
                    (Some(i), None) => Piece::Shader(i),
                    (None, Some(i)) => Piece::Unordered(i),
                    _ => return None,
                }
            }
            _ => return None,
        })
    }

    /// Its words, header and all, put behind `words`: what the list's method
    /// would write ([`Front::put`], [`Front::put_with`]), but for a root
    /// view's size, which is 0. `None`: the context has nothing to make it of.
    ///
    /// # Safety
    /// As [`Key::of`], with the objects bound there alive.
    #[inline]
    unsafe fn encode(self, ctx: usize, roots: &[u8; 6], call: &Call, words: &mut Vec<u64>) -> Option<()> {
        let mut say = |op: u64, args: &[u64]| {
            words.push(op | (args.len() as u64) << 16);
            words.extend_from_slice(args);
        };
        let pair = |low: u32, high: u32| u64::from(low) | u64::from(high) << 32;
        // SAFETY: the caller's.
        unsafe {
            match self {
                Piece::Topology => say(Plain::TOPOLOGY as u64, &[u64::from(get::<u8>(ctx + at::TOPOLOGY))]),
                Piece::Stencil => say(Plain::STENCIL_REF as u64, &[u64::from(get::<u32>(ctx + at::STENCIL) & 0xff)]),
                Piece::DepthBounds => {
                    let [near, far] = depth_bounds(ctx).map(|v| u64::from(v.to_bits()));
                    say(Plain::DEPTH_BOUNDS as u64, &[near, far]);
                }
                Piece::QuadMask => say(Plain::QUAD_MASK as u64, &[get::<u64>(ctx + at::QUAD_MASK)]),
                Piece::BlendFactor => {
                    let [a, b] = get::<[u64; 2]>(ctx + at::BLEND_FACTOR);
                    say(BLEND_FACTOR, &[1, a, b]);
                }
                Piece::Viewport => {
                    let [a, b, c] = get::<[u64; 3]>(ctx + at::VIEWPORT);
                    say(VIEWPORTS, &[1, a, b, c]);
                }
                Piece::Scissor => {
                    let [x, y, w, h] = get::<[f32; 4]>(ctx + at::VIEWPORT);
                    let [left, top, right, bottom] = scissor(get(ctx + at::SCISSOR), [x, y, w, h]).map(|v| v as u32);
                    say(SCISSORS, &[1, pair(left, top), pair(right, bottom)]);
                }
                Piece::Indices => {
                    let (address, bytes, stride) = buffer(get::<usize>(ctx + at::INDEX))?;
                    /// `DXGI_FORMAT_R32_UINT`, `DXGI_FORMAT_R16_UINT`.
                    const FORMATS: [u32; 2] = [42, 57];
                    say(INDEX_BUFFER, &[1, address, pair(bytes, FORMATS[usize::from(stride != 4)])]);
                }
                Piece::Vertices => {
                    let mut args = [0u64; 2 + 2 * 16];
                    let mut n = 0;
                    for i in 0..vertex_count(ctx) {
                        // Empty places are left out and the rest moves up.
                        let object = get::<usize>(ctx + at::VERTEX + 8 * i);
                        if object == 0 {
                            continue;
                        }
                        let (address, bytes, _) = buffer(object)?;
                        let place = get::<u64>(ctx + at::VERTEX_PLACE + 8 * i);
                        let (offset, step) = ((place >> 32) as u32, place as u32);
                        args[2 + 2 * n] = address.wrapping_add(u64::from(offset));
                        args[3 + 2 * n] = pair(bytes.checked_sub(offset)?, step);
                        n += 1;
                    }
                    if n == 0 {
                        return None;
                    }
                    (args[0], args[1]) = (pair(0, n as u32), 1);
                    say(VERTEX_BUFFERS, &args[..2 + 2 * n]);
                }
                Piece::Constants => {
                    let (slot, count) = (roots[0], usize::from(roots[1]));
                    let mut args = [0u64; 2 + 32];
                    if count == 0 || count > 64 {
                        return None;
                    }
                    (args[0], args[1]) = (u64::from(slot), count as u64);
                    for i in 0..count {
                        let value = u64::from(get::<u32>(ctx + at::CONSTANTS + 4 * i));
                        args[2 + i / 2] |= value << (32 * (i % 2));
                    }
                    say(GRAPHICS_CONSTANTS, &args[..2 + count.div_ceil(2)]);
                }
                Piece::Shader(i) | Piece::Unordered(i) => {
                    let (first, count, from) = match self {
                        Piece::Shader(_) => (roots[2], roots[3], at::SHADER),
                        _ => (roots[4], roots[5], at::UNORDERED),
                    };
                    if i >= count.min(8) {
                        return None;
                    }
                    let slot = u64::from(first) + u64::from(i);
                    say(ROOT_VIEW, &[slot << 32, get::<u64>(ctx + from + 8 * usize::from(i)), 0]);
                }
                Piece::Draw => {
                    let instances = if call.one { 1 } else { call.instances };
                    // (The base as `Word` has it: its sign goes through all of the word.)
                    say(
                        Plain::DRAW_INDEXED as u64,
                        &[u64::from(call.count), u64::from(instances), u64::from(call.first), call.base as u64, 0],
                    );
                }
            }
        }
        Some(())
    }
}

unsafe fn vertex_count(ctx: usize) -> usize {
    // SAFETY: the caller's.
    unsafe { get::<u32>(ctx + at::VERTEX_COUNT) }.min(16) as usize
}

/// A buffer object's address, bytes and stride. `None`: there is no object.
unsafe fn buffer(object: usize) -> Option<(u64, u32, u32)> {
    if object == 0 {
        return None;
    }
    // SAFETY: the caller's: a buffer object of the engine's.
    unsafe {
        let stride = u32::from(get::<u16>(object + 0xc)) & 0xfff;
        Some((get(object + 0x38), get::<u32>(object + 8).checked_mul(stride)?, stride))
    }
}

/// The depth bounds of a draw: the pass's where its depth state has the test.
unsafe fn depth_bounds(ctx: usize) -> [f32; 2] {
    let table = DEPTH_STATES.load(Relaxed);
    // SAFETY: the caller's; the table has every state the engine hands out.
    unsafe {
        let state = if table == 0 { 0 } else { get::<usize>(table + 8 * usize::from(get::<u16>(ctx + at::DEPTH_STATE))) };
        if state != 0 && get::<u32>(state + 0x44) != 0 { get(ctx + at::DEPTH_BOUNDS) } else { [0.0, 1.0] }
    }
}

/// The scissor rectangle of a draw: the pass's, no larger than the viewport
/// (left, top, right, bottom). Darner's `engine::scissor`.
fn scissor(pass: [i32; 4], viewport: [f32; 4]) -> [i32; 4] {
    let [x, y, w, h] = viewport;
    let (low, high) = ([x as i32, y as i32], [(w + x) as i32, (h + y) as i32]);
    let corner = |p: [i32; 2]| [0, 1].map(|i| if low[i] > p[i] { low[i] } else { p[i].min(high[i]) });
    let (a, b) = (corner([pass[0], pass[1]]), corner([pass[2].wrapping_add(pass[0]), pass[3].wrapping_add(pass[1])]));
    [a[0], a[1], b[0], b[1]]
}

/// What a flush for a draw leaves of the raised bits: (pending, for draws,
/// for dispatches).
fn flushed(pending: u64, draw: u64, dispatch: u64) -> [u64; 3] {
    let before = draw | pending & DRAW_MASK;
    [0, 0, dispatch | pending & DISPATCH_MASK | if before & SHARED != 0 { SHARED } else { 0 }]
}

/// The parts of the context a flush works with, and the list's header.
const WINDOWS: [(usize, usize); 4] = [(0, 0x40), (at::SHADER, 0x80), (0x12198, 0x680), (0x47a40, 0x80)];
/// The context up to what is known to be in it.
const CONTEXT: usize = 0x47a40;
const LIST_HEADER: usize = std::mem::offset_of!(List, recorded) & !7;

#[derive(Default)]
struct Seen(Vec<u64>);

impl Seen {
    /// The places looked at, in order.
    fn places(whole: bool) -> impl Iterator<Item = usize> {
        let whole = whole.then_some((0x40, CONTEXT - 0x40));
        WINDOWS.into_iter().chain(whole).flat_map(|(from, len)| (from..from + len).step_by(8))
    }

    /// The words of the context, and of the list, before the call.
    unsafe fn take(ctx: usize, list: This, whole: bool) -> Seen {
        // SAFETY: the caller's: a context and an open list of its own. Other
        // threads may write to words of them; each is read once.
        let read = |place: usize| unsafe { (place as *const u64).read_volatile() };
        let context = Self::places(whole).map(|p| read(ctx + p));
        Seen(context.chain((0..LIST_HEADER).step_by(8).map(|p| read(list as usize + p))).collect())
    }

    /// As it has to be after the flush.
    fn flush(&mut self, whole: bool) {
        let word = |place: usize| Self::places(false).position(|p| p == place & !7).unwrap_or(0);
        let [pending, draw, dispatch] = [at::PENDING, at::DRAW_BITS, at::DISPATCH_BITS].map(word);
        let left = flushed(self.0[pending], self.0[draw], self.0[dispatch]);
        (self.0[pending], self.0[draw], self.0[dispatch]) = (left[0], left[1], left[2]);
        let shift = 8 * (at::WORKED & 7);
        let worked = word(at::WORKED);
        self.0[worked] = self.0[worked] & !(0xff << shift) | 1 << shift;
        if whole {
            // (The windows' words come a second time.)
            let n = Self::places(false).count();
            for place in [at::PENDING, at::DRAW_BITS, at::DISPATCH_BITS, at::WORKED & !7] {
                if (0x40..CONTEXT).contains(&place) {
                    self.0[n + (place - 0x40) / 8] = self.0[word(place)];
                }
            }
        }
    }

    /// The first word that differs: its place in the context, or in the list.
    fn differs(&self, now: &Seen, whole: bool) -> Option<(&'static str, usize)> {
        let i = self.0.iter().zip(&now.0).position(|(a, b)| a != b)?;
        Some(match Self::places(whole).nth(i) {
            Some(place) => ("context", place),
            None => ("list", (i - Self::places(whole).count()) * 8),
        })
    }
}

const LEARNING: u8 = 0;
const TRUSTED: u8 = 1;
const REFUSED: u8 = 2;

/// A kind of draw.
struct Kind {
    key: Key,
    state: AtomicU8,
    pieces: OnceLock<Box<[Piece]>>,
    /// Draws the engine's words agreed with ours in.
    agreed: AtomicU32,
    /// Draws of the kind, and those made here (counted now and then).
    draws: AtomicU64,
    ours: AtomicU64,
    why: OnceLock<String>,
}

impl Kind {
    fn refuse(&self, why: impl FnOnce() -> String) {
        self.state.store(REFUSED, Release);
        if self.why.get().is_none() {
            let why = why();
            tracing::debug!(key = ?self.key, "direct draws: a kind stays the engine's: {why}");
            let _ = self.why.set(why);
        }
    }

    /// The engine's words of one draw against ours.
    unsafe fn compare(&self, ctx: usize, call: &Call, theirs: &[u64]) -> Result<(), String> {
        let mut pieces: smallvec::SmallVec<[Piece; 24]> = smallvec::SmallVec::new();
        let mut words = Vec::with_capacity(theirs.len());
        for (op, args) in commands(theirs) {
            let piece = Piece::of(op, args, &self.key.roots).ok_or_else(|| format!("command {op} is none we make"))?;
            words.clear();
            // SAFETY: the caller's.
            let made = unsafe { piece.encode(ctx, &self.key.roots, call, &mut words) };
            if made.is_none() {
                return Err(format!("nothing to make {piece:?} of"));
            }
            // The size of a root view is the thread's, and used up by now.
            let compared = args.len() - usize::from(op == ROOT_VIEW);
            if words.len() != 1 + args.len() || words[1..=compared] != args[..compared] {
                return Err(format!("{piece:?} is {:x?}, made as {:x?}", args, &words[1..]));
            }
            pieces.push(piece);
        }
        if pieces.last() != Some(&Piece::Draw) || pieces.iter().filter(|p| **p == Piece::Draw).count() != 1 {
            return Err(format!("no single draw at the end: {pieces:?}"));
        }
        let known = self.pieces.get_or_init(|| pieces.to_vec().into_boxed_slice());
        if known[..] != pieces[..] {
            return Err(format!("{pieces:?}, and before {known:?}"));
        }
        Ok(())
    }
}

/// The kinds, for good (at most [`MOST_KINDS`]).
static KINDS: RwLock<Option<HashMap<Key, &'static Kind>>> = RwLock::new(None);

fn kind(key: Key) -> Option<&'static Kind> {
    let found = KINDS.read().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|k| k.get(&key).copied());
    if found.is_some() {
        return found;
    }
    let mut kinds = KINDS.write().unwrap_or_else(|e| e.into_inner());
    let kinds = kinds.get_or_insert_with(HashMap::new);
    if let Some(kind) = kinds.get(&key) {
        return Some(kind);
    }
    if kinds.len() >= MOST_KINDS {
        return None;
    }
    let kind: &'static Kind = Box::leak(Box::new(Kind {
        key,
        state: AtomicU8::new(LEARNING),
        pieces: OnceLock::new(),
        agreed: AtomicU32::new(0),
        draws: AtomicU64::new(0),
        ours: AtomicU64::new(0),
        why: OnceLock::new(),
    }));
    kinds.insert(key, kind);
    Some(kind)
}

/// What a thread keeps of a kind it draws.
#[derive(Clone, Copy)]
struct Near {
    kind: &'static Kind,
    /// Counted here since they were last added to the kind's.
    draws: u32,
    ours: u32,
    /// Ours until the engine makes one again, and how many next time.
    left: u32,
    next: u32,
}

impl Near {
    fn new(kind: &'static Kind) -> Near {
        Near { kind, draws: 0, ours: 0, left: 1, next: 2 }
    }

    fn count(&mut self) {
        self.kind.draws.fetch_add(u64::from(std::mem::take(&mut self.draws)), Relaxed);
        self.kind.ours.fetch_add(u64::from(std::mem::take(&mut self.ours)), Relaxed);
    }

    /// Whether the engine makes this one of a trusted kind, to be compared.
    fn again(&mut self) -> bool {
        self.left -= 1;
        if self.left != 0 {
            return false;
        }
        (self.left, self.next) = (self.next, (self.next * 2).min(FURTHEST));
        true
    }
}

struct Thread {
    near: [Option<Near>; 128],
    words: Vec<u64>,
    draws: u32,
}

thread_local! {
    static THREAD: RefCell<Thread> = const { RefCell::new(Thread { near: [None; 128], words: Vec::new(), draws: 0 }) };
}

/// Draws in all, those left to the engine without a look, and times:
/// nanoseconds and how many were timed, of the engine's function and ours.
static DRAWS: AtomicU64 = AtomicU64::new(0);
static PASSED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
const PASSED_FOR: [&str; 4] = ["no open list of ours", "a pass calls back", "barriers wait", "no programs or too many kinds"];
static TIMES: [[AtomicU64; 2]; 2] = [const { [const { AtomicU64::new(0) }; 2] }; 2];

fn timed(ours: bool, began: Instant) {
    let [sum, n] = &TIMES[usize::from(ours)];
    sum.fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
    n.fetch_add(1, Relaxed);
}

/// In place of an indexed draw function of the engine's. `original` runs it.
///
/// # Safety
/// Called as the engine calls it: `ctx` is a graphics context of the build
/// the places are of, on the thread that records into it, with everything
/// bound there alive.
pub unsafe fn draw(ctx: usize, call: Call, original: impl FnOnce() -> u64) -> u64 {
    // SAFETY: the caller's.
    unsafe { draw_as(mode(), ctx, call, original) }
}

unsafe fn draw_as(mode: Mode, ctx: usize, call: Call, original: impl FnOnce() -> u64) -> u64 {
    // SAFETY: the caller's, all the way down.
    unsafe {
        let list = get::<This>(ctx + at::LIST);
        let key = Key::of(ctx, call.one);
        let passed = if !is_front(list) || front(list).closed || front(list).recording.is_none() {
            Err(0)
        } else if key.is_some_and(|k| k.bits & CALL_BACK != 0) {
            Err(1)
        } else if get::<u32>(ctx + at::GROUPS) != 0 {
            Err(2)
        } else {
            key.ok_or(3)
        };
        let key = match passed {
            Ok(key) => key,
            Err(why) => {
                PASSED[why].fetch_add(1, Relaxed);
                return original();
            }
        };
        // What to do with it, decided with the thread's notes in hand; the
        // engine's function runs without them.
        let what = THREAD.try_with(|t| {
            let t = &mut *t.borrow_mut();
            t.draws += 1;
            if t.draws == 1024 {
                t.draws = 0;
                t.near.iter_mut().flatten().for_each(Near::count);
                report(1024);
            }
            let near = &mut t.near[key.slot()];
            if near.as_ref().is_none_or(|n| n.kind.key != key) {
                if let Some(old) = near {
                    old.count();
                }
                *near = kind(key).map(Near::new);
            }
            let Some(near) = near else { return Err(None) };
            near.draws += 1;
            match (near.kind.state.load(Acquire), mode) {
                (LEARNING, _) => Err(Some(near.kind)),
                (TRUSTED, Mode::On) if !near.again() => {
                    let began = (near.ours % 64 == 0).then(Instant::now);
                    if !write(ctx, list, &key, &call, near.kind, &mut t.words) {
                        return Err(None);
                    }
                    near.ours += 1;
                    if let Some(began) = began {
                        timed(true, began);
                    }
                    Ok(())
                }
                (TRUSTED, Mode::On) => Err(Some(near.kind)),
                (TRUSTED, _) if near.draws % 16 == 0 => Err(Some(near.kind)),
                _ => Err(None),
            }
        });
        match what {
            // The engine's function returns nothing.
            Ok(Ok(())) => 0,
            Ok(Err(Some(kind))) => watched(ctx, list, &call, kind, original),
            Ok(Err(None)) | Err(_) => original(),
        }
    }
}

/// Makes the draw: its words behind the list's, the raised bits used up.
/// `false`: nothing was done.
unsafe fn write(ctx: usize, list: This, key: &Key, call: &Call, kind: &Kind, words: &mut Vec<u64>) -> bool {
    let Some(pieces) = kind.pieces.get() else { return false };
    words.clear();
    for piece in pieces {
        // SAFETY: the caller's.
        if unsafe { piece.encode(ctx, &key.roots, call, words) }.is_none() {
            return false;
        }
    }
    // SAFETY: the caller's: this thread's context and open list.
    unsafe {
        let [pending, draw, dispatch] =
            flushed(get(ctx + at::PENDING), get(ctx + at::DRAW_BITS), get(ctx + at::DISPATCH_BITS));
        put(ctx + at::PENDING, pending);
        put(ctx + at::DRAW_BITS, draw);
        put(ctx + at::DISPATCH_BITS, dispatch);
        put(ctx + at::WORKED, 1u8);
        let front = front(list);
        let mut rest = &mut words[..];
        while let Some(&mut header) = rest.first_mut() {
            let (command, next) = rest.split_at_mut(1 + (header >> 16) as usize);
            if header & 0xffff == ROOT_VIEW {
                let slot = (command[1] >> 32) as u32;
                let uav = (0..key.roots[5]).any(|i| u32::from(key.roots[4]) + u32::from(i) == slot);
                command[3] = state::root_size(false, uav, slot, command[2]);
            }
            put_whole(front, command);
            rest = next;
        }
    }
    true
}

/// A command with its header, as [`Front::put`] leaves it.
#[inline]
fn put_whole(front: &mut Front, command: &[u64]) {
    let op = command[0] & 0xffff;
    front.has_work |= !is_pure_state_op(op);
    let at = front.words.len();
    front.words.extend_from_slice(command);
    front.finish_command(at, op);
}

/// The engine's function, with its words and what it changed looked at.
unsafe fn watched(ctx: usize, list: This, call: &Call, kind: &Kind, original: impl FnOnce() -> u64) -> u64 {
    // SAFETY: the caller's. The front is not held over the engine's call,
    // which writes to it.
    unsafe {
        let whole = kind.agreed.load(Relaxed) < WHOLE;
        let (from, handed) = {
            let f = front(list);
            if f.words.len() + ROOM > chunk() {
                f.hand_over();
            }
            // A first command that repeats the one before it is left out of
            // the words: nothing to learn from.
            let repeats = f.words.get(f.last_command).is_some_and(|h| repeatable(h & 0xffff));
            (if repeats { usize::MAX } else { f.words.len() }, handed_of(f))
        };
        let mut before = Seen::take(ctx, list, whole);
        before.flush(whole);
        let began = Instant::now();
        let result = original();
        timed(false, began);
        let f = front(list);
        let same = get::<This>(ctx + at::LIST) == list && !f.closed && handed_of(f) == handed && f.words.len() > from;
        if !same {
            return result;
        }
        let compared = match before.differs(&Seen::take(ctx, list, whole), whole) {
            Some((of, place)) => Err(format!("the {of} is changed at {place:#x}")),
            None => kind.compare(ctx, call, &f.words[from..]),
        };
        match compared {
            Err(why) => kind.refuse(|| why),
            Ok(()) => {
                if kind.agreed.fetch_add(1, Relaxed) + 1 == NEEDED {
                    let _ = kind.state.compare_exchange(LEARNING, TRUSTED, Release, Relaxed);
                }
            }
        }
        result
    }
}

fn handed_of(front: &Front) -> Option<u64> {
    front.recording.as_ref().map(|r| r.handed.load(Relaxed))
}

/// Counts `more` draws, and says how it goes at every doubling from 2^17 on.
fn report(more: u64) {
    let before = DRAWS.fetch_add(more, Relaxed);
    let after = before + more;
    if after < 1 << 17 || before.leading_zeros() == after.leading_zeros() {
        return;
    }
    let mut kinds: Vec<&Kind> =
        KINDS.read().unwrap_or_else(|e| e.into_inner()).iter().flat_map(|k| k.values().copied()).collect();
    let of = |k: &Kind| (k.draws.load(Relaxed), k.ours.load(Relaxed));
    kinds.sort_by_key(|k| std::cmp::Reverse(of(k).0));
    let sum = |state: u8| kinds.iter().filter(|k| k.state.load(Relaxed) == state).map(|k| of(k).0).sum::<u64>();
    let mean = |ours: usize| TIMES[ours][0].load(Relaxed) / TIMES[ours][1].load(Relaxed).max(1);
    tracing::info!(
        draws = after,
        ours = kinds.iter().map(|k| of(k).1).sum::<u64>(),
        trusted_kinds = sum(TRUSTED),
        learning_kinds = sum(LEARNING),
        engines_kinds = sum(REFUSED),
        kinds = kinds.len(),
        engine_ns = mean(0),
        ours_ns = mean(1),
        "direct draws (PROSECCO_DIRECT_DRAWS): draws by what was learned of their kind; mean time of the engine's \
         function and of ours"
    );
    for (why, n) in PASSED_FOR.iter().zip(&PASSED) {
        let n = n.load(Relaxed);
        if n != 0 {
            tracing::info!(draws = n, "direct draws: left to the engine: {why}");
        }
    }
    for k in kinds.iter().take(8) {
        let state = ["learning", "trusted", "the engine's"][usize::from(k.state.load(Relaxed).min(2))];
        tracing::info!(
            draws = of(k).0,
            bits = format_args!("{:#x}", k.key.bits),
            state,
            pieces = ?k.pieces.get(),
            why = k.why.get().map_or("", String::as_str),
            "direct draws: a frequent kind"
        );
    }
}

#[cfg(test)]
mod tests;
