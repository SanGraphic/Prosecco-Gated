//! The layouts of our textures in the list being recorded, and the barriers between its commands (`docs/PC_RENDER.md`, "Barriers").
//!
//! The rule that keeps lists independent of each other: every texture is at **home** (`COMMON`) when a list begins and when it ends. Home
//! is good for reading and copying on any queue, so only three things leave it: what shaders write, targets, and depth.
//!
//! * What shaders write is what the engine says: its barriers, and its note of the first state it wants a texture in in a segment
//!   ([`Tracker::state`]). That is remembered over the ends of our lists ([`Tracker::enter`]).
//! * A target is one as long as it is bound ([`Tracker::bind`]): the next draw into something else, a dispatch or a copy takes it back to
//!   what the engine said of it. So the engine's own barriers for its targets are not needed, and neither is its book-keeping of them.
//!
//! Between two draws or dispatches of the engine's, what is waited for is what the engine says ([`super::waits`]). Around commands of our own it is
//! everything in front ([`Tracker::memory`]). On an idle card that costs 1 us either way; where there is work, a wait for everything keeps the card
//! from doing side by side what has nothing to do with each other. What does count too is that a texture's barrier says
//! exactly what is done in the layout it is written in ([`Layout::uses`]): "anything by anybody" on both sides took 2.6 us instead of a half
//! (measured in `barriers_cost.rs`), and there are some hundred in a frame.
use std::sync::Arc;

use windows::Win32::Graphics::Direct3D12::*;

use super::alias_heap::{AliasManager, AliasOwnership, AliasSlot};
use super::decode::Part;
use super::fast::Map;
use super::textures::Tex;
use super::waits::{Wait, Waits};

/// A layout a texture of ours can have.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub(crate) enum Layout {
    Home,
    /// Shaders write it.
    Written,
    Target,
    Depth,
    /// Depth that is tested against and may be read by shaders at the same time.
    DepthRead,
}

/// `LARP_PC_BARRIER_NARROW=0`: restores stock wide `Home` (`SYNC_ALL/COMMON`), no `DISCARD`, and full trailing waits.
pub(crate) fn narrow() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| !std::env::var("LARP_PC_BARRIER_NARROW").is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")))
}

/// `LARP_PRUNE_TEX_GLOBAL_WAIT=0`: keeps the stock redundant full-GPU `D3D12_GLOBAL_BARRIER` alongside `Written -> Home` texture barriers.
pub(crate) fn prune_tex_global_wait_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| !std::env::var("LARP_PRUNE_TEX_GLOBAL_WAIT").is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")))
}

impl Layout {
    fn api(self) -> D3D12_BARRIER_LAYOUT {
        match self {
            Layout::Home => D3D12_BARRIER_LAYOUT_COMMON,
            Layout::Written => D3D12_BARRIER_LAYOUT_UNORDERED_ACCESS,
            Layout::Target => D3D12_BARRIER_LAYOUT_RENDER_TARGET,
            Layout::Depth => D3D12_BARRIER_LAYOUT_DEPTH_STENCIL_WRITE,
            Layout::DepthRead => D3D12_BARRIER_LAYOUT_DIRECT_QUEUE_GENERIC_READ,
        }
    }

    /// Who does something with a texture in this layout, and what (stock wide `Home`).
    fn uses(self) -> (D3D12_BARRIER_SYNC, D3D12_BARRIER_ACCESS) {
        match self {
            // (Read by anybody, and copied from and into.)
            Layout::Home => (D3D12_BARRIER_SYNC_ALL, D3D12_BARRIER_ACCESS_COMMON),
            Layout::Written => (
                D3D12_BARRIER_SYNC(D3D12_BARRIER_SYNC_ALL_SHADING.0 | D3D12_BARRIER_SYNC_CLEAR_UNORDERED_ACCESS_VIEW.0),
                D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
            ),
            Layout::Target => (D3D12_BARRIER_SYNC_RENDER_TARGET, D3D12_BARRIER_ACCESS_RENDER_TARGET),
            Layout::Depth => (D3D12_BARRIER_SYNC_DEPTH_STENCIL, D3D12_BARRIER_ACCESS_DEPTH_STENCIL_WRITE),
            Layout::DepthRead => (
                D3D12_BARRIER_SYNC(D3D12_BARRIER_SYNC_DEPTH_STENCIL.0 | D3D12_BARRIER_SYNC_ALL_SHADING.0),
                D3D12_BARRIER_ACCESS(D3D12_BARRIER_ACCESS_DEPTH_STENCIL_READ.0 | D3D12_BARRIER_ACCESS_SHADER_RESOURCE.0),
            ),
        }
    }

    /// Narrowed sync/access masks: `Home` only synchronizes shading SRV reads and copies (never `SYNC_ALL/COMMON`),
    /// compute command lists only name compute/copy stages, and resources created with `D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE`
    /// never name `D3D12_BARRIER_ACCESS_SHADER_RESOURCE` (which causes `Close()` to return `E_INVALIDARG / 0x80070057`).
    fn uses_narrow(self, compute: bool, deny_srv: bool) -> (D3D12_BARRIER_SYNC, D3D12_BARRIER_ACCESS) {
        match self {
            Layout::Home if deny_srv => (
                D3D12_BARRIER_SYNC_COPY,
                D3D12_BARRIER_ACCESS(D3D12_BARRIER_ACCESS_COPY_SOURCE.0 | D3D12_BARRIER_ACCESS_COPY_DEST.0),
            ),
            Layout::Home => {
                let sync = if compute {
                    D3D12_BARRIER_SYNC(D3D12_BARRIER_SYNC_COMPUTE_SHADING.0 | D3D12_BARRIER_SYNC_COPY.0)
                } else {
                    D3D12_BARRIER_SYNC(D3D12_BARRIER_SYNC_ALL_SHADING.0 | D3D12_BARRIER_SYNC_COPY.0)
                };
                let access = D3D12_BARRIER_ACCESS(
                    D3D12_BARRIER_ACCESS_SHADER_RESOURCE.0
                        | D3D12_BARRIER_ACCESS_COPY_SOURCE.0
                        | D3D12_BARRIER_ACCESS_COPY_DEST.0,
                );
                (sync, access)
            }
            Layout::DepthRead if deny_srv => (D3D12_BARRIER_SYNC_DEPTH_STENCIL, D3D12_BARRIER_ACCESS_DEPTH_STENCIL_READ),
            Layout::Written if compute => (
                D3D12_BARRIER_SYNC(D3D12_BARRIER_SYNC_COMPUTE_SHADING.0 | D3D12_BARRIER_SYNC_CLEAR_UNORDERED_ACCESS_VIEW.0),
                D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
            ),
            other => other.uses(),
        }
    }
}

/// A part of a texture: levels, slices and planes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Range {
    pub(crate) mips: [u32; 2],
    pub(crate) slices: [u32; 2],
    pub(crate) planes: [u32; 2],
}

/// `[mips, slices, planes]` of a texture.
fn shape(tex: &Tex) -> [u32; 3] {
    [tex.title.mips.max(1), tex.title.slices(), tex.planes.max(1)]
}

impl Range {
    pub(crate) fn whole(tex: &Tex) -> Range {
        let [m, s, p] = shape(tex);
        Range { mips: [0, m], slices: [0, s], planes: [0, p] }
    }

    /// The engine's short form of a part (`+0x4dbe170`): first level, plane and slice; their numbers; the texture's levels, or everything.
    pub(crate) fn of_engine(words: [u16; 3], tex: &Tex) -> Range {
        if words[2] >= 0xf000 {
            return Range::whole(tex);
        }
        let [first, count, _] = words.map(u32::from);
        Range { mips: [first & 0xf, count & 0xf], slices: [first >> 5, count >> 5], planes: [first >> 4 & 1, 1 + (count >> 4 & 1)] }.within(tex)
    }

    /// A barrier's `D3D12_BARRIER_SUBRESOURCE_RANGE`.
    pub(crate) fn of_barrier(sub: [u32; 6], tex: &Tex) -> Range {
        let [mips, slices, _] = shape(tex);
        if sub[1] != 0 {
            return Range { mips: [sub[0], sub[1]], slices: [sub[2], sub[3]], planes: [sub[4], sub[5]] }.within(tex);
        }
        if sub[0] == u32::MAX {
            return Range::whole(tex);
        }
        Range::one(sub[0], mips, slices).within(tex)
    }

    /// The subresource of number `n`.
    pub(crate) fn one(n: u32, mips: u32, slices: u32) -> Range {
        Range { mips: [n % mips, 1], slices: [n / mips % slices, 1], planes: [n / (mips * slices), 1] }
    }

    /// What a target view names, of plane `plane`.
    pub(crate) fn of_part(part: &Part, plane: u32) -> Range {
        Range { mips: [part.first_mip, part.mips], slices: [part.first_slice, part.slices], planes: [plane, 1] }
    }

    fn within(self, tex: &Tex) -> Range {
        let cut = |[first, count]: [u32; 2], of: u32| {
            let first = first.min(of);
            [first, count.min(of - first)]
        };
        let [m, s, p] = shape(tex);
        Range { mips: cut(self.mips, m), slices: cut(self.slices, s), planes: cut(self.planes, p) }
    }

    /// The numbers of its subresources in a texture of `mips` levels and `slices` slices.
    fn each(self, mips: u32, slices: u32) -> impl Iterator<Item = usize> {
        let run = |[first, count]: [u32; 2]| first..first + count;
        run(self.planes).flat_map(move |p| run(self.slices).flat_map(move |s| run(self.mips).map(move |m| (m + mips * (s + slices * p)) as usize)))
    }

    fn api(self) -> D3D12_BARRIER_SUBRESOURCE_RANGE {
        D3D12_BARRIER_SUBRESOURCE_RANGE {
            IndexOrFirstMipLevel: self.mips[0],
            NumMipLevels: self.mips[1],
            FirstArraySlice: self.slices[0],
            NumArraySlices: self.slices[1],
            FirstPlane: self.planes[0],
            NumPlanes: self.planes[1],
        }
    }
}

/// `LARP_PC_LAYOUTS_CPU_OPT=0`: layouts are always kept on the heap, and [`Tracker::written`] always looks at every texture.
fn cpu_opt() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("LARP_PC_LAYOUTS_CPU_OPT"))
}

/// `LARP_PC_LAYOUTS_OPT2=0`: what changes a texture several times before a command is given to the card step by step ([`Tracker::settle`]).
fn opt2() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("LARP_PC_LAYOUTS_OPT2"))
}

fn barriers_in_place_word(said: Option<&str>, legacy: Option<&str>) -> bool {
    let chosen = said.map(str::trim).filter(|v| !v.is_empty()).or_else(|| legacy.map(str::trim).filter(|v| !v.is_empty()));
    super::dlss_inputs::unless_off(chosen)
}

/// `LARP_PC_BARRIERS_IN_PLACE=0`: layout arrays fall back to heap storage on every state.
pub(super) fn barriers_in_place() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        barriers_in_place_word(
            std::env::var("LARP_PC_BARRIERS_IN_PLACE").ok().as_deref(),
            std::env::var("LARP_PC_RENDER_BARRIERS_IN_PLACE").ok().as_deref(),
        )
    })
}

#[derive(Clone, Copy)]
struct InPlace(bool);

impl Default for InPlace {
    fn default() -> Self {
        Self(cpu_opt() && barriers_in_place())
    }
}

/// `LARP_PC_BARRIER_V2=0` restores the original transfer, list-end and overlap paths.
pub(super) fn barrier_v2() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("LARP_PC_BARRIER_V2"))
}

/// The most subresources whose layouts are kept without an allocation: as many as fit where the pointer to more would be.
const FEW: usize = 22;
const _: () = assert!(size_of::<Layouts>() == 24);

/// A layout for each subresource of a texture. The states are made anew in every segment, so the usual ones must not cost an allocation.
enum Layouts {
    Few { all: [Layout; FEW], count: u8 },
    Many(Box<[Layout]>),
}

impl Layouts {
    fn home(count: usize, inline: bool) -> Self {
        if inline && count <= FEW {
            Layouts::Few { all: [Layout::Home; FEW], count: count as u8 }
        } else {
            Layouts::Many(vec![Layout::Home; count].into())
        }
    }
}

impl std::ops::Deref for Layouts {
    type Target = [Layout];
    #[inline]
    fn deref(&self) -> &[Layout] {
        match self {
            Layouts::Few { all, count } => &all[..usize::from(*count)],
            Layouts::Many(all) => all,
        }
    }
}

impl std::ops::DerefMut for Layouts {
    #[inline]
    fn deref_mut(&mut self) -> &mut [Layout] {
        match self {
            Layouts::Few { all, count } => &mut all[..usize::from(*count)],
            Layouts::Many(all) => all,
        }
    }
}

struct State {
    tex: Arc<Tex>,
    /// Of each subresource: the layout it has, and the one the engine said.
    now: Layouts,
    want: Layouts,
    /// The list being recorded may write it.
    wrote: bool,
    /// For [`super::overlap`]: the list being recorded had it in a layout for writing, and in the one for a test against it.
    drawn: bool,
    tested: bool,
}

impl State {
    fn new(tex: &Arc<Tex>, in_place: InPlace) -> Self {
        let n = shape(tex).iter().product::<u32>() as usize;
        let home = || Layouts::home(n, in_place.0);
        State { tex: tex.clone(), now: home(), want: home(), wrote: false, drawn: false, tested: false }
    }

    fn marks(&mut self, layout: Layout) {
        self.drawn |= matches!(layout, Layout::Written | Layout::Target | Layout::Depth);
        self.tested |= layout == Layout::DepthRead;
    }

    #[inline]
    fn track(&mut self, layout: Layout, in_place_wrote: &mut bool) {
        self.wrote |= layout != Layout::Home;
        *in_place_wrote |= layout != Layout::Home && self.tex.in_place.is_some();
        self.marks(layout);
    }
}

/// A bound target: the texture, its part and the layout it must have.
#[derive(Clone)]
pub(crate) struct Bound {
    pub(crate) tex: Arc<Tex>,
    pub(crate) range: Range,
    pub(crate) layout: Layout,
}

impl Bound {
    /// For people.
    pub(crate) fn says(&self) -> String {
        format!("tex{}:{:?}", self.tex.id, self.layout)
    }
}

/// One texture barrier to come. Of a depth texture whose twins shaders write ([`Tex::twins`]), [`Layout::Written`] is the twins': the texture
/// itself is at home meanwhile, and the texels go to the other side when that one is next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Change {
    resource: usize,
    id: u32,
    /// What shaders write in place of each of its planes (0: the texture has none such).
    twins: [usize; 2],
    /// The levels and slices there are.
    of: [u32; 2],
    from: Layout,
    to: Layout,
    /// `None`: all of it.
    range: Option<Range>,
    /// Of these planes the texels stay behind: whoever writes the twins next writes them all over ([`Tracker::does`]).
    anew: [bool; 2],
    /// Prior contents are provably dead (e.g. full-subresource clear): promote `Home -> Target|Depth` to `UNDEFINED + DISCARD`.
    discard: bool,
    /// Texture was created with `D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE`: must never emit `ACCESS_SHADER_RESOURCE`.
    deny_srv: bool,
    /// The previous list left this UAV at home. No command in this list has needed it yet.
    restored: bool,
    /// Processor-visible writes can trigger a readback before the next shader.
    in_place: bool,
    /// Wave D2.9 (`P5`): optional physical alias placement slot when backed by `TransientAliasHeap`.
    alias_slot: Option<AliasSlot>,
}

/// What a dispatch does to a plane of a depth texture whose twins shaders write.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Writes {
    #[default]
    Nothing,
    /// It writes some of it.
    Some,
    /// Every texel of it, whatever was there.
    All,
}

/// `LARP_PC_RENDER_HAND_ALL=1`: every copy is made that the title's barriers alone would ask for.
pub(crate) fn knows() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| !std::env::var("LARP_PC_RENDER_HAND_ALL").is_ok_and(|v| v.trim() == "1")) && !super::sides::before("depth")
}

/// The title's programs that are known to do less to a depth texture than its barriers leave open: the entries of their table 1 that show one, and how
/// many texels each way a group writes all over (0: not all). One that lays out what the lights need writes every texel of both planes; one that sorts
/// water writes some of the depth plane; one that makes the depth as large as the screen writes all of that.
pub(crate) fn known(program: u64) -> Option<(&'static [u32], u32)> {
    match program {
        0xf0c9_1b4d_2578_f5bf => Some((&[2, 6], 8)),
        0xbad0_1f53_f532_48e5 => Some((&[5], 0)),
        0x53bf_43a0_abcc_da0e => Some((&[1], 8)),
        _ => None,
    }
}

/// The texture barriers to come. Those of one batch go into one call, in no order; what changes a part a second time waits for the next.
#[derive(Clone, Default)]
struct Pending {
    v2: bool,
    /// LARP_PC_BARRIER_OPT=0 keeps the original scan, range packing and UAV deferral.
    optimize: bool,
    /// Conservative membership filter for the borrowed resource pointers in changes.
    /// Removals can leave bits set. Only a miss lets us skip the overlap scan.
    resources: u64,
    changes: Vec<Change>,
    /// Where the last batch begins, and those before it.
    batch: usize,
    before: Vec<usize>,
    /// The textures with more than one change.
    again: Vec<u32>,
}

/// Puts what takes a texture of `mips` levels and `slices` slices from one set of layouts to another into as few parts as neighbours allow: each
/// subresource that changes is in one of them, no other is in any.
fn parts([mips, slices]: [u32; 2], was: &[Layout], then: impl Fn(usize) -> Layout, pack: bool, mut put: impl FnMut(Layout, Layout, Option<Range>)) {
    let step = |i: usize| (was[i], then(i));
    let first = step(0);
    if (1..was.len()).all(|i| step(i) == first) {
        if first.0 != first.1 {
            put(first.0, first.1, None);
        }
        return;
    }
    let of_plane = (mips * slices) as usize;
    for plane in 0..was.len() / of_plane {
        let at = |s: u32, m: u32| step(plane * of_plane + (s * mips + m) as usize);
        let mut s = 0;
        while s < slices {
            let mut end = s + 1;
            while end < slices && (0..mips).all(|m| at(end, m) == at(s, m)) {
                end += 1;
            }
            let mut m = 0;
            while m < mips {
                let (from, to) = at(s, m);
                let start = m;
                m += 1;
                while m < mips && at(s, m) == (from, to) {
                    m += 1;
                }
                if from != to {
                    let mut until = end;
                    if pack && slices > 1 && mips > 1 {
                        // Neighbouring slices can agree on this run alone. Require both edges
                        // to match so only its first slice emits it, with no overlaps or holes.
                        let same = |slice| {
                            (start == 0 || at(slice, start - 1) != (from, to))
                                && (m == mips || at(slice, m) != (from, to))
                                && (start..m).all(|i| at(slice, i) == (from, to))
                        };
                        if s > 0 && same(s - 1) {
                            continue;
                        }
                        while until < slices && same(until) {
                            until += 1;
                        }
                    }
                    put(from, to, Some(Range { mips: [start, m - start], slices: [s, until - s], planes: [plane as u32, 1] }));
                }
            }
            s = end;
        }
    }
}

impl Pending {
    fn clear(&mut self) {
        self.resources = 0;
        self.batch = 0;
        self.changes.clear();
        self.before.clear();
        self.again.clear();
    }

    /// Record the pointer and report only a definite miss. Match push's resource identity
    /// even if two IDs name one resource. High product bits mix aligned COM addresses.
    #[inline]
    fn note_resource(&mut self, resource: usize) -> bool {
        if !self.optimize {
            return false;
        }
        let bit = 1u64 << ((resource as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58);
        let absent = self.resources & bit == 0;
        self.resources |= bit;
        absent
    }

    /// Mark only newly appended restores. If turn folded into an older change,
    /// leave its original ordering in place (in particular for engine first uses).
    fn restores_since(&mut self, start: usize) {
        for c in self.changes.iter_mut().skip(start) {
            c.restored = c.twins[0] == 0 && c.from == Layout::Home && c.to == Layout::Written;
        }
    }

    /// At list end, undo only unissued changes, newest batch first. No command has used these
    /// intermediate layouts. A twin may have a copy between barriers, so keep that sequence intact.
    fn unwind(&mut self, states: &mut Map<u32, State>) -> bool {
        if self.changes.iter().any(|c| c.twins[0] != 0) {
            return false;
        }
        for c in self.changes.iter().rev() {
            let Some(state) = states.get_mut(&c.id) else {
                tracing::warn!(texture = c.id, "PC renderer: missing texture state while unwinding pending barriers");
                continue;
            };
            c.undo(state);
        }
        self.clear();
        true
    }

    /// After unwind, every subresource is visited once, in its actual layout. The resulting
    /// ranges are disjoint by construction, so they can all share the final batch.
    fn home(&mut self, state: &mut State) {
        let [mips, slices, _] = shape(&state.tex);
        parts([mips, slices], &state.now, |_| Layout::Home, self.optimize, |from, to, range| {
            let c = Change::new(&state.tex, from, to, range);
            self.note_resource(c.resource);
            self.changes.push(c);
        });
        state.now.fill(Layout::Home);
    }

    /// `true`: two changes of a part took each other back, but what was written between must still be seen.
    fn push(&mut self, c: Change) -> bool {
        if self.note_resource(c.resource) {
            self.changes.push(c);
            return false;
        }
        let (mut again, mut met) = (false, None);
        for (i, o) in self.changes.iter().enumerate().filter(|(_, o)| o.resource == c.resource) {
            again = true;
            if i >= self.batch && o.meets(&c) {
                met = Some(i);
                break;
            }
        }
        if let Some(i) = met {
            if self.changes[i].range == c.range {
                debug_assert_eq!(self.changes[i].to, c.from);
                self.changes[i].to = c.to;
                if self.changes[i].from == c.to {
                    self.changes.swap_remove(i);
                    return true;
                }
                return false;
            }
            self.before.push(self.batch);
            self.batch = self.changes.len();
        }
        if again && !self.again.contains(&c.id) {
            self.again.push(c.id);
        }
        self.changes.push(c);
        false
    }
}

/// One texture barrier. When `force_undefined` is true (placed/aliased RT/DS first-use or alias handoff),
/// ALWAYS emits `LayoutBefore = UNDEFINED, AccessBefore = NO_ACCESS, Flags = DISCARD` regardless of `narrow()`.
fn barrier(
    resource: usize,
    from: Layout,
    to: Layout,
    range: Option<Range>,
    discard: bool,
    compute: bool,
    wide_home: bool,
    deny_srv: bool,
    force_undefined: bool,
) -> D3D12_TEXTURE_BARRIER {
    let use_narrow = !wide_home && narrow();
    if (force_undefined || (use_narrow && discard)) && from == Layout::Home && matches!(to, Layout::Target | Layout::Depth) {
        let before_sync = if force_undefined {
            D3D12_BARRIER_SYNC_ALL
        } else {
            from.uses_narrow(compute, deny_srv).0
        };
        let (after, does) = if use_narrow { to.uses_narrow(compute, deny_srv) } else { to.uses() };
        return D3D12_TEXTURE_BARRIER {
            SyncBefore: before_sync,
            SyncAfter: after,
            AccessBefore: D3D12_BARRIER_ACCESS_NO_ACCESS,
            AccessAfter: does,
            LayoutBefore: D3D12_BARRIER_LAYOUT_UNDEFINED,
            LayoutAfter: to.api(),
            // SAFETY: the texture's own pointer, which its state keeps alive; it is only lent (nothing counts it).
            pResource: unsafe { std::mem::transmute::<usize, std::mem::ManuallyDrop<Option<ID3D12Resource>>>(resource) },
            Subresources: range.map_or(D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() }, Range::api),
            Flags: D3D12_TEXTURE_BARRIER_FLAG_DISCARD,
        };
    }
    let ((before, wrote), (after, does)) = if use_narrow {
        (from.uses_narrow(compute, deny_srv), to.uses_narrow(compute, deny_srv))
    } else {
        let pick = |layout: Layout| {
            if deny_srv && layout == Layout::DepthRead {
                (D3D12_BARRIER_SYNC_DEPTH_STENCIL, D3D12_BARRIER_ACCESS_DEPTH_STENCIL_READ)
            } else {
                layout.uses()
            }
        };
        (pick(from), pick(to))
    };
    D3D12_TEXTURE_BARRIER {
        SyncBefore: before,
        SyncAfter: after,
        AccessBefore: wrote,
        AccessAfter: does,
        LayoutBefore: from.api(),
        LayoutAfter: to.api(),
        // SAFETY: the texture's own pointer, which its state keeps alive; it is only lent (nothing counts it).
        pResource: unsafe { std::mem::transmute::<usize, std::mem::ManuallyDrop<Option<ID3D12Resource>>>(resource) },
        Subresources: range.map_or(D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() }, Range::api),
        Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
    }
}

/// One call's barriers: these waits, and these layouts change. Stack-allocated (zero heap allocs across 29M+ calls).
fn put(list: &ID3D12GraphicsCommandList7, waits: &Waits, textures: &[D3D12_TEXTURE_BARRIER]) -> bool {
    let mut wait_buf = [D3D12_GLOBAL_BARRIER::default(); 6];
    let mut n_waits = 0usize;
    for w in waits.api() {
        if n_waits < wait_buf.len() {
            wait_buf[n_waits] = w;
            n_waits += 1;
        }
    }
    let mut groups = [D3D12_BARRIER_GROUP::default(); 2];
    let mut n_groups = 0usize;
    if n_waits != 0 {
        groups[n_groups] = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_GLOBAL,
            NumBarriers: n_waits as u32,
            Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: wait_buf.as_ptr() },
        };
        n_groups += 1;
    }
    if !textures.is_empty() {
        groups[n_groups] = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_TEXTURE,
            NumBarriers: textures.len() as u32,
            Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: textures.as_ptr() },
        };
        n_groups += 1;
    }
    if n_groups != 0 {
        // SAFETY: the stack arrays live for the call, the textures in the tracker's states.
        unsafe { list.Barrier(&groups[..n_groups]) };
    }
    n_groups != 0
}

/// Copies the parts of a texture whose twins take over, or give back.
fn hand_over(list: &ID3D12GraphicsCommandList7, c: &Change) {
    let [mips, slices] = c.of;
    for i in c.parts().each(mips, slices) {
        let (plane, of_plane) = (i as u32 / (mips * slices), i as u32 % (mips * slices));
        let place = |resource: usize, part: u32| D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as in [`barrier`].
            pResource: unsafe { std::mem::transmute::<usize, std::mem::ManuallyDrop<Option<ID3D12Resource>>>(resource) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: part },
        };
        if c.is_anew(plane) {
            continue;
        }
        // (A twin has the one plane it stands for.)
        let (own, twin) = (place(c.resource, i as u32), place(c.twins[plane as usize], of_plane));
        let (to, from) = if c.to == Layout::Written { (twin, own) } else { (own, twin) };
        // SAFETY: a plane and a texture of the same shape and family, both at home.
        unsafe { list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
    }
}

impl Change {
    fn new(tex: &Tex, from: Layout, to: Layout, range: Option<Range>) -> Self {
        let [mips, slices, _] = shape(tex);
        Self {
            id: tex.id,
            resource: windows::core::Interface::as_raw(&tex.resource) as usize,
            twins: [tex.twin_raw(0), tex.twin_raw(1)],
            of: [mips, slices],
            from,
            to,
            range,
            anew: [false; 2],
            discard: false,
            deny_srv: tex.flags & (D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0 as u32) != 0,
            restored: false,
            in_place: tex.in_place.is_some(),
            alias_slot: tex.alias_slot(),
        }
    }

    /// The state is as if it had not been asked for. (What came after it must be undone already.)
    fn undo(&self, state: &mut State) {
        if let Some(range) = self.range {
            for i in range.each(self.of[0], self.of[1]) {
                debug_assert_eq!(state.now[i], self.to);
                state.now[i] = self.from;
            }
        } else {
            debug_assert!(state.now.iter().all(|&l| l == self.to));
            state.now.fill(self.from);
        }
    }

    /// It hands the texels to the twins or back.
    fn hands_over(&self) -> bool {
        self.twins[0] != 0 && (self.from == Layout::Written) != (self.to == Layout::Written)
    }

    /// Of this plane nothing is copied.
    fn is_anew(&self, plane: u32) -> bool {
        self.to == Layout::Written && self.anew[plane as usize]
    }

    /// It copies something.
    fn copies(&self) -> bool {
        let [first, count] = self.parts().planes;
        self.hands_over() && !(first..first + count).all(|p| self.is_anew(p))
    }

    /// The part it is of, of a texture with twins.
    fn parts(&self) -> Range {
        let planes = 1 + u32::from(self.twins[1] != 0);
        self.range.unwrap_or(Range { mips: [0, self.of[0]], slices: [0, self.of[1]], planes: [0, planes] })
    }

    /// The barriers of the twins for its part (respecting `compute` command-list legality and narrowed `Home`).
    fn of_twins(&self, from: Layout, to: Layout, compute: bool) -> impl Iterator<Item = D3D12_TEXTURE_BARRIER> {
        let (twins, of, parts) = (self.twins, self.range, self.parts());
        (parts.planes[0]..parts.planes[0] + parts.planes[1])
            .map(move |plane| barrier(twins[plane as usize], from, to, of.map(|r| Range { planes: [0, 1], ..r }), false, compute, false, false, false))
    }

    /// Whether the two have a subresource in common (of the same texture).
    fn meets(&self, other: &Change) -> bool {
        let (Some(a), Some(b)) = (self.range, other.range) else { return true };
        let runs = [(a.mips, b.mips), (a.slices, b.slices), (a.planes, b.planes)];
        runs.iter().all(|(x, y)| x[0] < y[0] + y[1] && y[0] < x[0] + x[1])
    }
}

/// Since the start (one recorder's).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Counts {
    pub(crate) emitted: u64,
    pub(crate) textures: u64,
    pub(crate) entered: u64,
    /// Parts of depth textures copied to what shaders write, or back.
    pub(crate) handed: u64,
    /// Full-subresource `Home -> Target|Depth` clears promoted to `UNDEFINED + DISCARD`.
    pub(crate) discarded: u64,
}

/// Enough to end a split if the engine discards its continuation. Keep the layouts together so a normal split
/// needs no allocation per texture. The pending changes borrow the resources kept here.
#[derive(Default)]
pub(crate) struct Split {
    elide: bool,
    dense: bool,
    in_place: InPlace,
    compute: bool,
    textures: Vec<Arc<Tex>>,
    now: Vec<Layout>,
    pending: Pending,
}

impl Split {
    pub(crate) fn finish(&self, list: &ID3D12GraphicsCommandList7) {
        let mut t = Tracker { elide: self.elide, dense: self.dense, in_place: self.in_place, compute: self.compute, pending: self.pending.clone(), ..Default::default() };
        let mut now = &self.now[..];
        for tex in &self.textures {
            let state = t.entry(tex);
            let (these, rest) = now.split_at(state.now.len());
            state.now.copy_from_slice(these);
            now = rest;
        }
        t.leave();
        t.emit(list);
    }
}

/// See the module. One for each context.
#[derive(Default)]
pub(crate) struct Tracker {
    lighting: bool,
    elide: bool,
    /// Each part of a texture changes once in front of a command ([`Self::settle`]).
    dense: bool,
    in_place: InPlace,
    defer_uavs: bool,
    /// Incremented by clears and copies, which can interrupt a draw sequence.
    pub(super) transfers: u64,
    states: Map<u32, State>,
    /// One of the states with [`Tex::in_place`] may have `wrote` set. While false, [`Self::written`] skips scanning `states`.
    in_place_wrote: bool,
    bound: Vec<Bound>,
    /// The bound targets are in their layouts.
    settled: bool,
    pending: Pending,
    /// What was written before must be seen by what comes: these waits.
    waits: Waits,
    /// The list before ended in the middle of its segment and left everything as it was: the next one goes on from there.
    carried: bool,
    /// Something was put into the list being recorded.
    emitted: bool,
    /// Compute command list (restricts barrier sync masks to compute/copy stages).
    compute: bool,
    /// Textures with a plane that is not where the title said, because the dispatch before did nothing to it ([`Self::does`]).
    behind: Vec<u32>,
    /// Ordinary UAVs still at Home across a transfer-only list.
    sleeping: Vec<u32>,
    delayed: Vec<Change>,
    last: Vec<Layout>,
    /// Reusable barrier scratch buffers eliminating tens of millions of per-call heap allocations in `emit_said()`.
    scratch_before: Vec<D3D12_TEXTURE_BARRIER>,
    scratch_after: Vec<D3D12_TEXTURE_BARRIER>,
    scratch_starts: Vec<usize>,
    /// Wave D2.9 (`P5`) & D3.2 (`P1`): per-list alias slab active-owner tracker & non-clear write set.
    alias: Option<Arc<AliasManager>>,
    alias_owners: AliasOwnership,
    /// Texture IDs that entered `Target`/`Depth`/`Written` in this list WITHOUT a whole-surface clear
    /// (prevents a later `clear()` in the same list from falsely setting `ALIAS_EVT_FIRST_WHOLE_CLEAR`).
    alias_non_clear_writes: Vec<u32>,
    pending_zero_init: Vec<Arc<Tex>>,
    pub(crate) counts: Counts,
}

impl Tracker {
    /// Attaches the shared RT/DS `AliasManager` so `Tracker` records pass lifetimes, runs first-use zero-init
    /// preambles for uninitialized placed RT/DS targets read before clear, and emits aliasing handoff barriers.
    pub(crate) fn with_alias(mut self, alias: Arc<AliasManager>) -> Self {
        self.alias = Some(alias);
        self
    }
    /// Compute lists return UAVs to COMMON before bring_rows, even when the engine splits a list.
    pub(crate) fn recording(compute_queue: bool) -> Self {
        let elide = super::dlss_inputs::says("LARP_PC_LAYOUT_ELIDE");
        Self {
            lighting: super::dlss_inputs::says("LARP_PC_LIGHTING_OPT"),
            pending: Pending { v2: barrier_v2(), optimize: super::dlss_inputs::says("LARP_PC_BARRIER_OPT"), ..Pending::default() },
            elide,
            dense: opt2(),
            in_place: InPlace::default(),
            compute: compute_queue,
            defer_uavs: elide && !compute_queue && super::dlss_inputs::says("LARP_PC_RENDER_DEFER_UAVS"),
            ..Self::default()
        }
    }

    pub(crate) fn set_compute(&mut self, compute: bool) {
        self.compute = compute;
    }

    #[inline]
    pub(super) fn targets_settled(&self) -> bool {
        self.settled
    }

    fn roundtrip_wait(waits: &mut Waits, layout: Layout, compute: bool) {
        if !narrow() {
            waits.all();
            return;
        }
        if compute {
            match layout {
                Layout::Written => {
                    if let Some(w) = Wait::UAV_SELF.for_compute() {
                        waits.add(w);
                    }
                }
                Layout::Home => {
                    if let Some(w) = Wait::HOME_SELF.for_compute() {
                        waits.add(w);
                    }
                }
                Layout::DepthRead => {}
                Layout::Target | Layout::Depth => waits.all(),
            }
            return;
        }
        match layout {
            Layout::Written => waits.add(Wait::UAV_SELF),
            Layout::Target => waits.add(Wait::TARGET_SELF),
            Layout::Depth => waits.add(Wait::DEPTH_SELF),
            Layout::Home => waits.add(Wait::HOME_SELF),
            Layout::DepthRead => {}
        }
    }

    /// Changes the layout of a part: one barrier where all of it was in one layout, else one for each subresource.
    /// Zero-alloc variant for transitioning to `state.want` without cloning `Box<[Layout]>`.
    fn turn_to_want(pending: &mut Pending, waits: &mut Waits, in_place_wrote: &mut bool, state: &mut State, range: Range, compute: bool) {
        if pending.optimize && !state.tex.can_twin && state.now.len() == 1 && range == Range::whole(&state.tex) {
            let target = state.want[0];
            let from = std::mem::replace(&mut state.now[0], target);
            state.track(target, in_place_wrote);
            if from != target && pending.push(Change::new(&state.tex, from, target, None)) {
                Self::roundtrip_wait(waits, target, compute);
            }
            return;
        }
        let [mips, slices, _] = shape(&state.tex);
        let now = &mut state.now;
        let want = &state.want;
        if state.tex.can_twin && range.each(mips, slices).any(|i| now[i] == Layout::Written || want[i] == Layout::Written) {
            let _ = state.tex.ensure_twins();
        }
        let mut each = range.each(mips, slices);
        let Some(first) = each.next() else { return };
        let in_place = state.tex.in_place.is_some();
        for i in range.each(mips, slices) {
            let t = want[i];
            state.wrote |= t != Layout::Home;
            *in_place_wrote |= t != Layout::Home && in_place;
            state.drawn |= matches!(t, Layout::Written | Layout::Target | Layout::Depth);
            state.tested |= t == Layout::DepthRead;
        }
        let (from, target) = (now[first], want[first]);
        let alike = each.all(|i| now[i] == from && want[i] == target);
        if alike {
            if from != target {
                let whole = range == Range::whole(&state.tex);
                if pending.push(Change::new(&state.tex, from, target, (!whole).then_some(range))) {
                    Self::roundtrip_wait(waits, target, compute);
                }
                range.each(mips, slices).for_each(|i| now[i] = target);
            }
            return;
        }
        if pending.optimize && !state.tex.can_twin && range == Range::whole(&state.tex) {
            let resource = windows::core::Interface::as_raw(&state.tex.resource) as usize;
            if pending.note_resource(resource) || !pending.changes.iter().any(|c| c.resource == resource) {
                parts([mips, slices], &state.now, |i| state.want[i], true, |from, to, range| {
                    pending.changes.push(Change::new(&state.tex, from, to, range));
                });
                state.now.copy_from_slice(&state.want);
                return;
            }
        }
        for i in range.each(mips, slices) {
            let (from, to) = (now[i], want[i]);
            if from != to {
                if pending.push(Change::new(&state.tex, from, to, Some(Range::one(i as u32, mips, slices)))) {
                    Self::roundtrip_wait(waits, to, compute);
                }
                now[i] = to;
            }
        }
    }

    /// Change a uniform range at once. On a mixed whole texture we can also
    /// pack the disjoint runs directly if no earlier change needs resolving.
    fn turn(pending: &mut Pending, waits: &mut Waits, in_place_wrote: &mut bool, state: &mut State, range: Range, compute: bool, to: impl Fn(&State, usize) -> Layout) {
        if pending.optimize && !state.tex.can_twin && state.now.len() == 1 && range == Range::whole(&state.tex) {
            let target = to(state, 0);
            let from = std::mem::replace(&mut state.now[0], target);
            state.track(target, in_place_wrote);
            if from != target && pending.push(Change::new(&state.tex, from, target, None)) {
                Self::roundtrip_wait(waits, target, compute);
            }
            return;
        }
        let [mips, slices, _] = shape(&state.tex);
        if state.tex.can_twin && range.each(mips, slices).any(|i| state.now[i] == Layout::Written || to(state, i) == Layout::Written) {
            let _ = state.tex.ensure_twins();
        }
        let mut each = range.each(mips, slices);
        let Some(first) = each.next() else { return };
        let (from, target) = (state.now[first], to(state, first));
        let alike = each.all(|i| state.now[i] == from && to(state, i) == target);
        if alike {
            state.track(target, in_place_wrote);
            if from != target {
                let whole = range == Range::whole(&state.tex);
                if pending.push(Change::new(&state.tex, from, target, (!whole).then_some(range))) {
                    Self::roundtrip_wait(waits, target, compute);
                }
                range.each(mips, slices).for_each(|i| state.now[i] = target);
            }
            return;
        }
        if pending.optimize && !state.tex.can_twin && range == Range::whole(&state.tex) {
            let resource = windows::core::Interface::as_raw(&state.tex.resource) as usize;
            if pending.note_resource(resource) || !pending.changes.iter().any(|c| c.resource == resource) {
                parts([mips, slices], &state.now, |i| to(state, i), true, |from, to, range| {
                    pending.changes.push(Change::new(&state.tex, from, to, range));
                });
                for i in 0..state.now.len() {
                    let target = to(state, i);
                    state.track(target, in_place_wrote);
                    state.now[i] = target;
                }
                return;
            }
        }
        for i in range.each(mips, slices) {
            let (from, to) = (state.now[i], to(state, i));
            state.track(to, in_place_wrote);
            if from != to {
                if pending.push(Change::new(&state.tex, from, to, Some(Range::one(i as u32, mips, slices)))) {
                    Self::roundtrip_wait(waits, to, compute);
                }
                state.now[i] = to;
            }
        }
    }

    /// Promotes a pending full-subresource `Home -> Target|Depth` barrier to `UNDEFINED + DISCARD`
    /// right before an unconditional full-subresource RTV/DSV clear.
    /// Returns `true` iff `range` covers the entire texture (used by `AliasManager V2` whole-clear-first proof).
    pub(crate) fn discard(&mut self, tex: &Arc<Tex>, range: Range) -> bool {
        let whole = range == Range::whole(tex)
            || (tex.depth()
                && range.mips == [0, tex.title.mips.max(1)]
                && range.slices == [0, tex.title.slices()]);
        if !narrow() {
            return whole;
        }
        let resource = windows::core::Interface::as_raw(&tex.resource) as usize;
        for c in &mut self.pending.changes[self.pending.batch..] {
            if c.resource != resource || c.hands_over() || c.from != Layout::Home || !matches!(c.to, Layout::Target | Layout::Depth) {
                continue;
            }
            let same_range = match c.range {
                None => whole,
                Some(r) => r == range,
            };
            if same_range {
                c.discard = true;
            }
        }
        whole
    }

    fn entry(&mut self, tex: &Arc<Tex>) -> &mut State {
        let in_place = self.in_place;
        self.states.entry(tex.id).or_insert_with(|| State::new(tex, in_place))
    }

    /// The engine says how a part of a texture is used from here on: shaders write it, or not. `now`: the change is due (a list of ours is
    /// being recorded, and it is no target the part becomes, which binding it sees to).
    /// Returns `true` iff every subresource in `range` was non-twin `Layout::Written` and transitioned to `Layout::Home` right now
    /// (so a per-texture `D3D12_TEXTURE_BARRIER` or `UAV_SELF` wait strictly covers it without needing a redundant full-GPU global barrier).
    #[inline]
    pub(crate) fn state(&mut self, tex: &Arc<Tex>, range: Range, written: bool, now: bool) -> bool {
        if !written && tex.needs_init() {
            self.pending_zero_init.push(tex.clone());
        }
        // Lighting begins with hundreds of first reads before the first write.
        // No texture can have left Home or be bound without an entry.
        if self.lighting && !written && self.states.is_empty() {
            return false;
        }
        self.set_state(tex, range, written, now)
    }

    fn set_state(&mut self, tex: &Arc<Tex>, range: Range, written: bool, now: bool) -> bool {
        let to = if written && tex.written() { Layout::Written } else { Layout::Home };
        let state = if to == Layout::Home {
            let Some(state) = self.states.get_mut(&tex.id) else { return false };
            state
        } else {
            let in_place = self.in_place;
            self.states.entry(tex.id).or_insert_with(|| State::new(tex, in_place))
        };
        let whole = self.lighting && range == Range::whole(tex);
        let mut all_written_to_home = now && to == Layout::Home && !tex.has_twins();
        let any;
        if whole {
            any = !state.now.is_empty();
            if all_written_to_home && !state.now.iter().all(|&l| l == Layout::Written) {
                all_written_to_home = false;
            }
            state.want.fill(to);
        } else {
            let [mips, slices, _] = shape(tex);
            let mut seen = false;
            for i in range.each(mips, slices) {
                seen = true;
                if state.now[i] != Layout::Written {
                    all_written_to_home = false;
                }
                state.want[i] = to;
            }
            any = seen;
        }
        if now && whole && state.now.len() == 1 && !state.tex.can_twin {
            let from = std::mem::replace(&mut state.now[0], to);
            state.track(to, &mut self.in_place_wrote);
            if from != to && self.pending.push(Change::new(&state.tex, from, to, None)) {
                Self::roundtrip_wait(&mut self.waits, to, self.compute);
            }
        } else if now {
            Self::turn(&mut self.pending, &mut self.waits, &mut self.in_place_wrote, state, range, self.compute, |_, _| to);
        }
        if self.bound.iter().any(|b| b.tex.id == tex.id) {
            self.settled = false;
        }
        any && all_written_to_home
    }

    /// The dispatch that comes next does this to the planes of a texture with twins, and nothing more. What it writes all over is not brought to the
    /// twin first, and a plane it leaves alone stays where it is, until something else comes ([`Self::others`]).
    pub(crate) fn does(&mut self, tex: &Tex, does: [Writes; 2]) {
        let Some(state) = self.states.get_mut(&tex.id) else { return };
        if shape(tex)[..2] != [1, 1] || !tex.has_twins() {
            return;
        }
        let resource = windows::core::Interface::as_raw(&tex.resource) as usize;
        let mut of_it = self.pending.changes.iter_mut().filter(|c| c.resource == resource);
        // (More than one: it went to and fro since the last command. Then it is as the title says.)
        let (Some(c), None) = (of_it.next(), of_it.next()) else { return };
        if c.to != Layout::Written || !c.hands_over() {
            return;
        }
        let [first, count] = c.parts().planes;
        c.anew = does.map(|d| d == Writes::All);
        if count == 2
            && let Some(left) = (first..first + count).find(|&p| does[p as usize] == Writes::Nothing)
            && does[1 - left as usize] != Writes::Nothing
        {
            c.range = Some(Range { mips: [0, 1], slices: [0, 1], planes: [1 - left, 1] });
            state.now[left as usize] = c.from;
            self.behind.push(tex.id);
        }
    }

    /// Something else comes next: planes that stayed behind go where the title said.
    #[inline]
    pub(crate) fn others(&mut self) {
        if !self.behind.is_empty() {
            self.catch_up();
        }
    }

    #[cold]
    fn catch_up(&mut self) {
        for id in self.behind.drain(..) {
            let Some(state) = self.states.get_mut(&id).filter(|_| !self.bound.iter().any(|b| b.tex.id == id)) else { continue };
            for i in 0..state.now.len() {
                if state.want[i] == Layout::Written && state.now[i] != Layout::Written {
                    Self::turn(&mut self.pending, &mut self.waits, &mut self.in_place_wrote, state, Range::one(i as u32, 1, 1), self.compute, |_, _| Layout::Written);
                }
            }
        }
    }

    /// What was written before is seen by what comes, whatever either is.
    pub(crate) fn memory(&mut self) {
        self.waits.all();
    }

    /// The engine says what waits for what.
    pub(crate) fn wait(&mut self, w: Wait) {
        self.waits.add(w);
    }

    /// The next draw's targets. (Told again for every draw: nothing to do as long as they are the same and nothing moved them.)
    pub(crate) fn bind(&mut self, targets: &[Bound]) {
        let same = self.bound.len() == targets.len()
            && self.bound.iter().zip(targets).all(|(a, b)| a.tex.id == b.tex.id && a.range == b.range && a.layout == b.layout);
        if same && self.settled {
            return;
        }
        if !same {
            // What is no target any more goes back; what stays one keeps its layout.
            let mut before = std::mem::take(&mut self.bound);
            for b in before.iter().filter(|b| !targets.iter().any(|t| t.tex.id == b.tex.id && t.range == b.range)) {
                self.back(b);
            }
            if self.in_place.0 {
                before.clear();
            } else {
                before = Vec::new();
            }
            before.extend_from_slice(targets);
            self.bound = before;
        }
        let in_place = self.in_place;
        for b in targets {
            let state = self.states.entry(b.tex.id).or_insert_with(|| State::new(&b.tex, in_place));
            Self::turn(&mut self.pending, &mut self.waits, &mut self.in_place_wrote, state, b.range, self.compute, |_, _| b.layout);
        }
        self.settled = true;
    }

    /// Nothing is drawn into for now: targets go back to what the engine said of them.
    #[cfg(test)]
    pub(crate) fn unbind(&mut self) {
        for b in std::mem::take(&mut self.bound) {
            self.back(&b);
        }
        self.settled = false;
    }

    fn back(&mut self, b: &Bound) {
        if let Some(state) = self.states.get_mut(&b.tex.id) {
            Self::turn_to_want(&mut self.pending, &mut self.waits, &mut self.in_place_wrote, state, b.range, self.compute);
        }
    }

    /// A command of ours (a copy) takes the part at home; [`Self::after_visit`] says that it is over.
    pub(crate) fn visit(&mut self, tex: &Arc<Tex>, range: Range) {
        if tex.needs_init() {
            self.pending_zero_init.push(tex.clone());
        }
        if let Some(state) = self.states.get_mut(&tex.id) {
            Self::turn(&mut self.pending, &mut self.waits, &mut self.in_place_wrote, state, range, self.compute, |_, _| Layout::Home);
        }
    }

    /// What was at home for a command goes back to what the engine said.
    pub(crate) fn after_visit(&mut self, tex: &Arc<Tex>, range: Range) {
        if let Some(state) = self.states.get_mut(&tex.id) {
            let start = self.pending.changes.len();
            Self::turn_to_want(&mut self.pending, &mut self.waits, &mut self.in_place_wrote, state, range, self.compute);
            if self.pending.optimize && self.defer_uavs && state.tex.in_place.is_none() {
                self.pending.restores_since(start);
            }
        }
        if self.bound.iter().any(|b| b.tex.id == tex.id) {
            self.settled = false;
        }
    }

    /// The list being recorded copies something into the texture.
    pub(crate) fn wrote(&mut self, tex: &Arc<Tex>) {
        if tex.in_place.is_some() {
            self.entry(tex).wrote = true;
            self.in_place_wrote = true;
        }
    }

    /// The textures the list may have written so far (since this was last asked) that the title's processor reads in place ([`Tex::in_place`]).
    pub(crate) fn written(&mut self) -> Vec<Arc<Tex>> {
        debug_assert!(self.in_place_wrote || !self.states.values().any(|s| s.wrote && s.tex.in_place.is_some()));
        if !std::mem::take(&mut self.in_place_wrote) && cpu_opt() {
            return Vec::new();
        }
        let read = |s: &mut State| (std::mem::take(&mut s.wrote) && s.tex.in_place.is_some()).then(|| s.tex.clone());
        self.states.values_mut().filter_map(read).collect()
    }

    /// A list begins: what the engine said of textures in this segment holds for it too. `waited`: whatever ran before it on its queue ended with a
    /// wait for everything.
    pub(crate) fn enter(&mut self, waited: bool) {
        self.begin_list(waited, false);
    }

    /// The recorder calls `restore_uavs` before the first possible shader user.
    pub(super) fn open_list(&mut self, waited: bool) {
        if self.defer_uavs && waited {
            self.begin_list(true, true);
        } else {
            self.enter(waited);
        }
    }

    fn begin_list(&mut self, waited: bool, lazy: bool) {
        self.emitted = false;
        self.settled = false;
        self.alias_non_clear_writes.clear();
        if !self.carried {
            self.alias_owners.clear();
        }
        if self.carried {
            let alias_v2_mode = self.alias.as_ref().is_some_and(|a| a.is_v2_mode());
            for state in self.states.values_mut() {
                for i in 0..state.now.len() {
                    state.marks(state.now[i]);
                }
                if alias_v2_mode && state.drawn && !self.alias_non_clear_writes.contains(&state.tex.id) {
                    self.alias_non_clear_writes.push(state.tex.id);
                }
            }
            return;
        }
        if !waited {
            self.waits.all();
        }
        debug_assert!(self.pending.changes.is_empty() && self.sleeping.is_empty());
        for state in self.states.values_mut() {
            if state.want.iter().any(|w| *w != Layout::Home) {
                if lazy && !state.tex.can_twin && state.tex.in_place.is_none() {
                    self.sleeping.push(state.tex.id);
                    continue;
                }
                self.counts.entered += 1;
                let whole = Range::whole(&state.tex);
                Self::turn_to_want(&mut self.pending, &mut self.waits, &mut self.in_place_wrote, state, whole, self.compute);
            }
        }
        if self.defer_uavs {
            self.pending.restores_since(0);
        }
    }

    /// A barrier before the first shader may already have cancelled the request
    /// or changed some mips. Leave active targets alone until back() unbinds them.
    #[inline]
    pub(super) fn restore_uavs(&mut self) {
        if self.sleeping.is_empty() {
            return;
        }
        let start = self.pending.changes.len();
        for id in self.sleeping.drain(..) {
            let Some(state) = self.states.get_mut(&id) else {
                tracing::warn!(texture = id, "PC renderer: missing texture state while restoring a deferred UAV");
                continue;
            };
            if state.now.iter().zip(state.want.iter()).any(|(&now, &want)| now == Layout::Home && want == Layout::Written) {
                self.counts.entered += 1;
                Self::turn(&mut self.pending, &mut self.waits, &mut self.in_place_wrote, state, Range::whole(&state.tex), self.compute, |s, i| {
                    if s.now[i] == Layout::Home { s.want[i] } else { s.now[i] }
                });
            }
        }
        // The draw or dispatch that woke these UAVs may itself be skipped.
        if self.pending.optimize && self.defer_uavs {
            self.pending.restores_since(start);
        }
    }

    /// Returns true if `tex_id` was already transitioned into a write layout without a whole-surface clear
    /// earlier in the current command list (Case B intra-list draw-before-clear guard).
    #[inline]
    pub(crate) fn was_written_without_clear(&self, tex_id: u32) -> bool {
        self.alias_non_clear_writes.contains(&tex_id)
    }

    /// What the list being recorded wrote or tested against so far, without clearing `drawn`/`tested` flags
    /// (used by `AliasManager V2` at `Recorder::close()` so `overlap::Touch` keeps exact parity).
    pub(crate) fn alias_touched(&self, mut f: impl FnMut(u32, bool)) {
        for (id, state) in &self.states {
            if state.drawn {
                f(*id, true);
            }
            if state.tested {
                f(*id, false);
            }
        }
    }

    /// What the list being recorded wrote or tested against so far, since this was last asked.
    pub(crate) fn touched(&mut self, mut written: impl FnMut(u32, bool)) {
        for (id, state) in &mut self.states {
            if std::mem::take(&mut state.drawn) {
                written(*id, true);
            }
            if std::mem::take(&mut state.tested) {
                written(*id, false);
            }
        }
    }

    /// A list ends, and the same segment's next one runs right behind it: textures stay where they are, and what waits waits in that one.
    pub(crate) fn carry(&mut self) {
        self.carried = true;
    }

    pub(crate) fn split(&self) -> Box<Split> {
        let mut textures = Vec::with_capacity(self.states.len());
        let mut now = Vec::with_capacity(self.states.values().map(|s| s.now.len()).sum());
        for state in self.states.values() {
            textures.push(state.tex.clone());
            now.extend_from_slice(&state.now);
        }
        Box::new(Split { elide: self.elide, dense: self.dense, in_place: self.in_place, compute: self.compute, textures, now, pending: self.pending.clone() })
    }

    /// A queue wait is an acquire, never a release. Only carry exclusive graphics layouts already established.
    pub(super) fn can_wait(&self) -> bool {
        self.pending.changes.is_empty()
            && self.behind.is_empty()
            && self.states.values().all(|s| !s.tex.has_twins() && s.tex.in_place.is_none() && !s.now.contains(&Layout::DepthRead))
    }

    pub(crate) fn carried(&self) -> bool {
        self.carried
    }

    pub(crate) fn emitted(&self) -> bool {
        self.emitted
    }

    #[cfg(test)]
    pub(super) fn defers_first_uses(&self) -> bool {
        self.pending.v2 && self.pending.optimize && self.defer_uavs
    }

    /// A list ends: everything goes home. Its [`Self::written`].
    pub(crate) fn leave(&mut self) -> Vec<Arc<Tex>> {
        self.carried = false;
        self.alias_owners.clear();
        self.alias_non_clear_writes.clear();
        self.pending_zero_init.clear();
        self.sleeping.clear();
        let written = self.written();
        self.bound.clear();
        self.settled = false;
        self.waits.all();
        let compact = self.elide && self.pending.unwind(&mut self.states);
        for state in self.states.values_mut() {
            if self.pending.v2 && state.now.iter().all(|&l| l == Layout::Home) {
                continue;
            }
            if compact && !state.tex.has_twins() {
                self.pending.home(state);
            } else {
                let whole = Range::whole(&state.tex);
                Self::turn(&mut self.pending, &mut self.waits, &mut self.in_place_wrote, state, whole, self.compute, |_, _| Layout::Home);
            }
        }
        written
    }

    /// Nothing recorded in the list is worth running: it is as if it had not begun (nothing was sent, everything is at home).
    pub(crate) fn forget(&mut self) {
        self.sleeping.clear();
        self.pending.clear();
        self.waits.clear();
        self.alias_owners.clear();
        self.alias_non_clear_writes.clear();
        self.pending_zero_init.clear();
    }

    /// The textures that left home in this segment.
    pub(crate) fn seen(&self) -> Vec<Arc<Tex>> {
        self.states.values().map(|s| s.tex.clone()).collect()
    }

    /// A segment of the engine's ended (no list is open): it says anew what it wants of a texture from here on.
    pub(crate) fn segment(&mut self) {
        debug_assert!(self.states.values().all(|s| s.now.iter().all(|l| *l == Layout::Home)));
        self.states.clear();
        self.in_place_wrote = false;
        self.sleeping.clear();
        self.behind.clear();
    }

    /// Whether a texture is written by shaders as far as the engine said (for the log).
    #[cfg(test)]
    fn layout(&self, tex: &Tex, subresource: usize) -> Layout {
        self.states.get(&tex.id).map_or(Layout::Home, |s| s.now[subresource])
    }

    /// No command has seen a layout between two changes that wait. Coalesce multi-step transitions per texture into
    /// minimal contiguous subresource ranges (`LARP_PC_LAYOUTS_OPT2`), preserving depth-twin handovers & `DISCARD`.
    fn settle(&mut self) {
        let Pending { changes, batch, before, again, optimize, .. } = &mut self.pending;
        if !self.dense || again.is_empty() || changes.iter().any(|c| c.hands_over() || c.discard) {
            return;
        }
        let mut returned = false;
        for id in again.drain(..) {
            let Some(state) = self.states.get_mut(&id) else {
                tracing::warn!(texture = id, "PC renderer: missing texture state while coalescing barriers");
                changes.retain(|c| c.id != id);
                returned = true;
                continue;
            };
            self.last.clear();
            self.last.extend_from_slice(&state.now);
            let mut restored = true;
            for c in changes.iter().rev().filter(|c| c.id == id) {
                c.undo(state);
                restored &= c.restored && c.to == Layout::Written;
            }
            let [mips, slices, _] = shape(&state.tex);
            let (was, last) = (&state.now, &self.last);
            returned |= changes.iter().filter(|c| c.id == id).any(|c| match c.range {
                Some(range) => range.each(mips, slices).any(|i| was[i] == last[i]),
                None => was.iter().zip(last).any(|(a, b)| a == b),
            });
            changes.retain(|c| c.id != id);
            parts([mips, slices], was, |i| last[i], *optimize, |from, to, range| {
                changes.push(Change { restored, ..Change::new(&state.tex, from, to, range) });
            });
            state.now.copy_from_slice(&self.last);
        }
        *batch = 0;
        before.clear();
        if returned {
            self.waits.all();
        }
    }

    /// Puts the barriers that wait into the list, in front of a command of our own: what the engine said of what comes is not said of that.
    pub(crate) fn emit(&mut self, list: &ID3D12GraphicsCommandList7) {
        if !self.waits.none() {
            self.waits.all();
        }
        self.emit_said(list);
    }

    /// A clear or copy cannot use a UAV. Leave unrelated deferred UAV restores and clean Home->UAV entries pending until a real shader user.
    pub(crate) fn emit_transfer(&mut self, list: &ID3D12GraphicsCommandList7) {
        self.transfers = self.transfers.wrapping_add(1);
        let v2 = self.pending.v2 && self.pending.optimize;
        if v2 && self.pending.changes.is_empty() {
            return self.emit_said(list);
        }
        self.settle();
        if !self.defer_uavs || !self.pending.before.is_empty() {
            return self.emit_said(list);
        }
        // First uses can arrive after open_list. Leave a whole batch of ordinary
        // COMMON -> UAV entries pending through an unrelated transfer. Never split
        // a batch that already has a wait, a target release, DISCARD, or a twin handover.
        if v2
            && self.waits.none()
            && self.pending_zero_init.is_empty()
            && self.pending.changes.iter().all(|c| {
                c.from == Layout::Home && c.to == Layout::Written && !c.hands_over() && !c.in_place && !c.discard
            })
        {
            return;
        }
        if self.pending.changes.iter().any(Change::hands_over) {
            return self.emit_said(list);
        }
        let restore = |c: &Change| c.restored && c.to == Layout::Written;
        let resources = self.pending.resources;
        if self.pending.changes.iter().all(restore) {
            std::mem::swap(&mut self.pending.changes, &mut self.delayed);
            self.emit_said(list);
            std::mem::swap(&mut self.pending.changes, &mut self.delayed);
        } else {
            self.delayed.extend(self.pending.changes.extract_if(.., |c| restore(c)));
            self.emit_said(list);
            self.pending.changes.append(&mut self.delayed);
        }
        // emit_said may have cleared the filter while the delayed changes were out.
        if !self.pending.changes.is_empty() {
            self.pending.resources = resources;
        }
    }

    /// Same as [`Self::emit`] when the upcoming internal command is strictly a copy / query resolve (`SYNC_COPY`).
    pub(crate) fn emit_for_copy(&mut self, list: &ID3D12GraphicsCommandList7) {
        if narrow() {
            self.waits.for_copy();
        } else if !self.waits.none() {
            self.waits.all();
        }
        self.emit_transfer(list);
    }

    /// The same in front of a draw or dispatch of the engine's: what waits is what it said.
    pub(crate) fn emit_said(&mut self, list: &ID3D12GraphicsCommandList7) {
        if !self.pending_zero_init.is_empty() {
            for tex in self.pending_zero_init.drain(..) {
                if tex.take_needs_init() {
                    if !self.compute {
                        super::alias_heap::discard_init_on_list(list, &tex.resource, tex.depth());
                    } else {
                        let _ = tex.init_to_common_sync();
                    }
                }
            }
        }
        if self.pending.changes.is_empty() && self.waits.none() {
            return;
        }
        self.emitted = true;
        self.settle();
        if self.pending.changes.is_empty() {
            // A pure memory dependency needs no layout batches or texture scratch.
            self.counts.emitted += u64::from(put(list, &self.waits, &[]));
            self.waits.clear();
            return;
        }
        let changes = &self.pending.changes;
        self.scratch_starts.clear();
        self.scratch_starts.extend_from_slice(&self.pending.before);
        self.scratch_starts.push(self.pending.batch);
        let compute = self.compute;
        let alias_v2_mode = self.alias.as_ref().is_some_and(|a| a.is_v2_mode());
        let alias_full = self.alias.as_ref().is_some_and(|a| a.is_full());
        for n in 0..self.scratch_starts.len() {
            let from = self.scratch_starts[n];
            let to_idx = self.scratch_starts.get(n + 1).copied().unwrap_or(changes.len());
            let of = &changes[from..to_idx];
            // What hands texels to twins or back has the copy between two barriers: both sides at home, then where they go.
            self.scratch_before.clear();
            self.scratch_after.clear();
            let mut need_alias_flush = false;
            for c in of {
                let mut force_undefined = false;
                if alias_v2_mode
                    && matches!(c.to, Layout::Target | Layout::Depth | Layout::Written)
                    && !(c.from == Layout::Home && matches!(c.to, Layout::Target | Layout::Depth) && c.discard)
                    && !self.alias_non_clear_writes.contains(&c.id)
                {
                    self.alias_non_clear_writes.push(c.id);
                }
                if (alias_full || c.alias_slot.is_some())
                    && let Some(state) = self.states.get(&c.id)
                {
                    let tex = &state.tex;
                    let is_rtds = tex.flags & (super::textures::TARGET | super::textures::DEPTH) != 0;
                    if is_rtds {
                        let covers_whole = c.range.is_none()
                            || c.range == Some(Range::whole(tex))
                            || (tex.depth()
                                && c.range.is_some_and(|r| {
                                    r.mips == [0, tex.title.mips.max(1)] && r.slices == [0, tex.title.slices()]
                                }));
                        let is_clear_enter =
                            c.from == Layout::Home && matches!(c.to, Layout::Target | Layout::Depth) && c.discard && covers_whole;
                        if tex.needs_init() {
                            if is_clear_enter {
                                // First GPU use is an unconditional whole-resource clear: `UNDEFINED + DISCARD` initializes metadata for free!
                                tex.take_needs_init();
                                force_undefined = true;
                            } else if !compute {
                                if tex.take_needs_init() {
                                    super::alias_heap::discard_init_on_list(list, &tex.resource, tex.depth());
                                }
                            } else if tex.take_needs_init() {
                                let _ = tex.init_to_common_sync();
                            }
                        }
                        if let Some(slot) = c.alias_slot
                            && c.from == Layout::Home
                            && matches!(c.to, Layout::Target | Layout::Depth)
                        {
                            if c.discard && covers_whole {
                                // Wave D3.2 (`P1`): deterministic parallel-recording-safe Enhanced Barriers aliasing handoff!
                                // Every aliased target enters via whole-surface clear: unconditionally emit GLOBAL sync +
                                // UNDEFINED + DISCARD so parallel worker recording order can NEVER miss an alias owner switch.
                                need_alias_flush = true;
                                force_undefined = true;
                                super::alias_heap::note_alias_barrier();
                            } else {
                                let list_switched = self.alias_owners.activate(slot, c.id);
                                let global_switched = self.alias.as_ref().is_some_and(|a| a.activate_alias_owner(slot, c.id));
                                if list_switched || global_switched {
                                    need_alias_flush = true;
                                    force_undefined = true;
                                }
                            }
                        }
                    }
                }
                if !c.hands_over() {
                    if (force_undefined || (c.discard && narrow())) && c.from == Layout::Home && matches!(c.to, Layout::Target | Layout::Depth) {
                        self.counts.discarded += 1;
                    }
                    self.scratch_before.push(barrier(c.resource, c.from, c.to, c.range, c.discard, compute, false, c.deny_srv, force_undefined));
                    continue;
                }
                match (c.from, c.to) {
                    (Layout::Written, to) => {
                        self.scratch_before.extend(c.of_twins(Layout::Written, Layout::Home, compute));
                        if to != Layout::Home {
                            self.scratch_after.push(barrier(c.resource, Layout::Home, to, c.range, false, compute, false, c.deny_srv, false));
                        }
                    }
                    (from, _) => {
                        if from != Layout::Home {
                            self.scratch_before.push(barrier(c.resource, from, Layout::Home, c.range, false, compute, false, c.deny_srv, false));
                        }
                        self.scratch_after.extend(c.of_twins(Layout::Home, Layout::Written, compute));
                    }
                }
            }
            if need_alias_flush {
                // Enhanced Barriers aliasing flush: synchronize & invalidate prior overlapping alias owner's writes.
                let flush = D3D12_GLOBAL_BARRIER {
                    SyncBefore: D3D12_BARRIER_SYNC_ALL,
                    SyncAfter: D3D12_BARRIER_SYNC_ALL,
                    AccessBefore: D3D12_BARRIER_ACCESS_COMMON,
                    AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
                };
                let group = D3D12_BARRIER_GROUP {
                    Type: D3D12_BARRIER_TYPE_GLOBAL,
                    NumBarriers: 1,
                    Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &flush },
                };
                // SAFETY: `flush` lives for the duration of the Barrier call.
                unsafe { list.Barrier(&[group]) };
            }
            let hands = of.iter().filter(|c| c.copies()).count() as u64;
            if hands == 0 {
                self.scratch_before.append(&mut self.scratch_after);
            } else {
                self.waits.all();
            }
            self.counts.emitted += u64::from(put(list, &self.waits, &self.scratch_before));
            self.waits.clear();
            if hands != 0 {
                of.iter().filter(|c| c.copies()).for_each(|c| hand_over(list, c));
                self.counts.handed += hands;
                self.waits.all();
                self.counts.emitted += u64::from(put(list, &self.waits, &self.scratch_after));
                self.waits.clear();
            }
        }
        self.counts.textures += changes.len() as u64;
        self.pending.clear();
        self.waits.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::testgpu::Gpu;
    use crate::render::textures::{DEPTH, Shape, TARGET, Textures, UNORDERED};

    fn texture(textures: &Textures, mips: u32, slices: u32, format: u32, flags: u32) -> Arc<Tex> {
        Arc::new(textures.make(Shape { dimension: 3, width: 64, height: 64, depth: slices, mips, format, samples: 1, flags }).expect("a texture"))
    }

    #[test]
    fn the_engines_short_ranges_and_barriers_name_the_same_parts() {
        let Some(gpu) = Gpu::get() else { return };
        let textures = Textures::new(&gpu.device).expect("textures");
        let t = texture(&textures, 5, 3, 28, TARGET);
        let r = |mips, slices, planes| Range { mips, slices, planes };
        assert_eq!(Range::of_engine([0xffff, 0xffff, 0xffff], &t), r([0, 5], [0, 3], [0, 1]));
        // Level 2 to 3 of slice 1.
        assert_eq!(Range::of_engine([2 | 1 << 5, 2 | 1 << 5, 0x5003], &t), r([2, 2], [1, 1], [0, 1]));
        assert_eq!(Range::of_barrier([2, 2, 1, 1, 0, 1], &t), r([2, 2], [1, 1], [0, 1]));
        assert_eq!(Range::of_barrier([u32::MAX, 0, 0, 0, 0, 0], &t), Range::whole(&t));
        assert_eq!(Range::of_barrier([7, 0, 0, 0, 0, 0], &t), r([2, 1], [1, 1], [0, 1]));
        // Past the end: what there is of it.
        assert_eq!(Range::of_barrier([4, 9, 2, 9, 0, 9], &t), r([4, 1], [2, 1], [0, 1]));
        assert_eq!(r([1, 2], [1, 2], [0, 1]).each(5, 3).collect::<Vec<_>>(), [6, 7, 11, 12]);
    }

    /// Goes through what a frame does to textures; the debug layer checks every barrier against the ones before it.
    #[test]
    fn textures_leave_home_and_come_back_with_barriers_the_card_takes() {
        let Some(gpu) = Gpu::get() else { return };
        let textures = Textures::new(&gpu.device).expect("textures");
        let colour = texture(&textures, 4, 2, 28, TARGET | UNORDERED);
        let other = texture(&textures, 1, 1, 10, TARGET);
        let depth = texture(&textures, 1, 1, 45, DEPTH);
        let mut t = Tracker::default();
        let target = |tex: &Arc<Tex>, range, layout| Bound { tex: tex.clone(), range, layout };
        let level = |m| Range { mips: [m, 1], slices: [0, 1], planes: [0, 1] };
        let work = crate::render::testgpu::committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, 256, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        // (The second time level 3 is written already, so its neighbours change one by one, and level 2 in the barrier that waits for it.)
        for calls in [4, 2] {
            t.enter(false);
            gpu.run(|l| {
                // (A list of barriers alone is something the debug layer remarks on.)
                // SAFETY: a buffer of ours that outlives the run.
                unsafe { l.WriteBufferImmediate(1, &D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: work.GetGPUVirtualAddress(), Value: 1 }, None) };
                // Shaders write two levels, one is then drawn into and back.
                t.state(&colour, Range { mips: [1, 2], slices: [0, 2], planes: [0, 1] }, true, true);
                t.emit(l);
                assert_eq!((t.layout(&colour, 0), t.layout(&colour, 1), t.layout(&colour, 6)), (Layout::Home, Layout::Written, Layout::Written));
                let planes = |p| Range { mips: [0, 1], slices: [0, 1], planes: [p, 1] };
                let first = [target(&colour, level(1), Layout::Target), target(&depth, planes(0), Layout::DepthRead), target(&depth, planes(1), Layout::Depth)];
                t.bind(&first);
                t.emit(l);
                let before = t.counts.textures;
                t.bind(&first);
                t.emit(l);
                assert_eq!((t.counts.textures, t.layout(&colour, 1)), (before, Layout::Target), "the same targets again cost nothing");
                // The engine reads the level while it is still bound; the next draw takes it back.
                t.state(&colour, level(1), false, true);
                t.emit(l);
                assert_eq!(t.layout(&colour, 1), Layout::Home);
                t.bind(&first);
                t.emit(l);
                assert_eq!(t.layout(&colour, 1), Layout::Target);
                // Another target: the first goes to what was said last, depth stays.
                t.bind(&[target(&other, Range::whole(&other), Layout::Target), first[1].clone(), first[2].clone()]);
                t.emit(l);
                assert_eq!((t.layout(&colour, 1), t.layout(&colour, 2), t.layout(&depth, 0)), (Layout::Home, Layout::Written, Layout::DepthRead));
                t.unbind();
                t.emit(l);
                assert_eq!((t.layout(&other, 0), t.layout(&depth, 1)), (Layout::Home, Layout::Home));
                // Changed twice before a command: one barrier where it is the same part, two calls where it is not.
                let before = (t.counts.emitted, t.counts.textures);
                t.state(&colour, level(2), false, true);
                t.bind(&[target(&colour, level(2), Layout::Target)]);
                t.emit(l);
                assert_eq!((t.counts.emitted - before.0, t.counts.textures - before.1), (1, 1));
                t.unbind();
                t.state(&colour, Range { mips: [1, 3], slices: [0, 1], planes: [0, 1] }, true, true);
                t.visit(&colour, level(2));
                t.emit(l);
                assert_eq!((t.counts.emitted - before.0, t.layout(&colour, 2), t.layout(&colour, 3)), (calls, Layout::Home, Layout::Written));
                t.after_visit(&colour, level(2));
                t.emit(l);
                assert_eq!(t.layout(&colour, 2), Layout::Written);
                t.leave();
                t.emit(l);
            });
            assert!((0..8).all(|i| t.layout(&colour, i) == Layout::Home), "everything is home at the end of a list");
        }
        // The second list began with what shaders write; a new segment does not.
        assert_eq!(t.counts.entered, 1);
        t.segment();
        t.enter(false);
        assert!(t.pending.changes.is_empty() && !t.waits.none());
        // Without a list only the wish is noted.
        t.state(&colour, level(3), true, false);
        assert!(t.pending.changes.is_empty());
        t.enter(false);
        assert_eq!(t.pending.changes.len(), 1);
        let said = gpu.complaints();
        assert!(said.is_empty(), "{}", said.join(" | "));
    }

    /// Over a split of the engine's list textures stay where they are, and what waited in the first list waits in the second.
    #[test]
    fn over_a_split_textures_stay_where_they_are() {
        let Some(gpu) = Gpu::get() else { return };
        let textures = Textures::new(&gpu.device).expect("textures");
        let colour = texture(&textures, 4, 1, 28, TARGET | UNORDERED);
        let level = |m| Range { mips: [m, 1], slices: [0, 1], planes: [0, 1] };
        let work = crate::render::testgpu::committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, 256, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        // SAFETY: a buffer of ours that outlives the run. (A list of barriers alone is something the debug layer remarks on.)
        let write = |l: &ID3D12GraphicsCommandList7| unsafe { l.WriteBufferImmediate(1, &D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: work.GetGPUVirtualAddress(), Value: 1 }, None) };
        let mut t = Tracker::default();
        t.enter(true);
        assert!(t.waits.none(), "the list before waited for everything");
        gpu.run(|l| {
            write(l);
            t.state(&colour, level(1), true, true);
            t.emit(l);
            t.state(&colour, level(2), true, true);
        });
        t.carry();
        t.enter(true);
        assert!(t.carried() && !t.emitted() && t.pending.changes.len() == 1);
        assert_eq!((t.layout(&colour, 1), t.layout(&colour, 2)), (Layout::Written, Layout::Written));
        gpu.run(|l| {
            write(l);
            t.emit(l);
            assert!(t.emitted());
            t.leave();
            assert!(!t.carried() && !t.waits.none());
            t.emit(l);
        });
        assert!((0..4).all(|i| t.layout(&colour, i) == Layout::Home));
        let said = gpu.complaints();
        assert!(said.is_empty(), "{}", said.join(" | "));
    }

    /// The card has no depth texture that shaders write: the texels go to another one, and come back when something else is next.
    #[test]
    fn what_shaders_write_of_a_depth_texture_goes_there_and_comes_back() {
        const ROW: u64 = 256;
        const SLICE: u64 = 64 * ROW;
        let Some(gpu) = Gpu::get() else { return };
        let device = &gpu.device;
        let textures = Textures::new(device).expect("textures");
        let tex = texture(&textures, 1, 3, 53, DEPTH | UNORDERED);
        let twin = tex.twin_resource(0).expect("one for shaders to write");
        let bytes = crate::render::testgpu::committed(device, D3D12_HEAP_TYPE_DEFAULT, 6 * SLICE, D3D12_RESOURCE_FLAG_NONE);
        let texels: Vec<u8> = (0..3 * SLICE / 2).flat_map(|i| ((i * 37 + 11) as u16).to_le_bytes()).collect();
        gpu.write_buffer(&bytes, 0, &texels);
        let slice = |s| Range { mips: [0, 1], slices: [s, 1], planes: [0, 1] };
        let lent = |r: &ID3D12Resource| std::mem::ManuallyDrop::new(Some(r.clone()));
        let texel_side = |s: u32| D3D12_TEXTURE_COPY_LOCATION {
            pResource: lent(&tex.resource),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: s },
        };
        let byte_side = |at: u64| D3D12_TEXTURE_COPY_LOCATION {
            pResource: lent(&bytes),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: at,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(53), Width: 64, Height: 64, Depth: 1, RowPitch: ROW as u32 },
                },
            },
        };
        // Views of what shaders write, one for each slice: where the processor finds them, and where the card does.
        // SAFETY: heaps of our own, views of a live texture.
        let (seen, plain, step) = unsafe {
            let heap = |flags| -> ID3D12DescriptorHeap {
                let desc = D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, NumDescriptors: 3, Flags: flags, NodeMask: 0 };
                device.CreateDescriptorHeap(&desc).expect("a heap")
            };
            let (seen, plain) = (heap(D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE), heap(D3D12_DESCRIPTOR_HEAP_FLAG_NONE));
            let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            for s in 0..3 {
                let asked = [57, 5, 0, s, 1, 0, 0, 0, 0, 0];
                let (w, _) = tex.view(Some(&asked), true).expect("a view for shaders to write");
                let w = crate::render::textures::as_desc::<D3D12_UNORDERED_ACCESS_VIEW_DESC, 10>(&w);
                for h in [&seen, &plain] {
                    let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: h.GetCPUDescriptorHandleForHeapStart().ptr + (s * step) as usize };
                    device.CreateUnorderedAccessView(tex.viewed(true, 0), None, Some(&w), at);
                }
            }
            (seen, plain, step)
        };
        let write = |l: &ID3D12GraphicsCommandList7, s: u32, value: u32| {
            // SAFETY: the views just made; the heap stays until the work is done.
            unsafe {
                l.SetDescriptorHeaps(&[Some(seen.clone())]);
                let card = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: seen.GetGPUDescriptorHandleForHeapStart().ptr + u64::from(s * step) };
                let here = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: plain.GetCPUDescriptorHandleForHeapStart().ptr + (s * step) as usize };
                l.ClearUnorderedAccessViewUint(card, here, &twin, &[value; 4], &[]);
            }
        };
        let mut t = Tracker::default();
        t.enter(false);
        gpu.run(|l| {
            t.emit(l);
            // SAFETY: whole slices, both sides at home.
            (0..3).for_each(|s| unsafe { l.CopyTextureRegion(&texel_side(s), 0, 0, 0, &byte_side(u64::from(s) * SLICE), None) });
            t.memory();
            // Slice 1: from home and home again.
            t.state(&tex, slice(1), true, true);
            t.emit(l);
            assert_eq!((t.counts.handed, t.layout(&tex, 1), t.layout(&tex, 0)), (1, Layout::Written, Layout::Home));
            write(l, 1, 0x1234);
            // Said twice before a command, there and back: nothing to do.
            t.state(&tex, slice(1), false, true);
            t.state(&tex, slice(1), true, true);
            t.memory();
            t.emit(l);
            assert_eq!(t.counts.handed, 1);
            t.state(&tex, slice(1), false, true);
            // Slice 2: a target, then written, then a target again, and home with the list's end.
            let target = [Bound { tex: tex.clone(), range: slice(2), layout: Layout::Depth }];
            t.bind(&target);
            t.emit(l);
            t.unbind();
            t.state(&tex, slice(2), true, true);
            t.emit(l);
            write(l, 2, 0x4321);
            t.state(&tex, slice(2), false, false);
            t.bind(&target);
            t.emit(l);
            assert_eq!((t.counts.handed, t.layout(&tex, 2)), (4, Layout::Depth));
            t.leave();
            t.emit(l);
        });
        let read_back = || {
            gpu.run(|l| {
                // SAFETY: as above.
                (0..3).for_each(|s| unsafe { l.CopyTextureRegion(&byte_side((3 + u64::from(s)) * SLICE), 0, 0, 0, &texel_side(s), None) });
            });
            let all = gpu.read_buffer(&bytes, 3 * SLICE, 3 * SLICE);
            // (Of each row what the texture has: 128 bytes.)
            move |s: u64, y: u64| all[(s * SLICE + y * ROW) as usize..][..128].to_vec()
        };
        let of = |value: u16| value.to_le_bytes().repeat(64);
        let row = read_back();
        for y in [0, 63] {
            assert_eq!(row(0, y), texels[(y * ROW) as usize..][..128], "nobody wrote the first slice");
            assert_eq!((row(1, y), row(2, y)), (of(0x1234), of(0x4321)));
        }
        // On a compute queue too.
        // SAFETY: objects of our own; the wait returns when the queue is done.
        unsafe {
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COMPUTE, ..Default::default() }).expect("a queue");
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COMPUTE).expect("an allocator");
            let l: ID3D12GraphicsCommandList7 = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COMPUTE, &allocator, None).expect("a list");
            t.segment();
            t.enter(false);
            t.state(&tex, slice(0), true, true);
            t.emit(&l);
            write(&l, 0, 0x777);
            t.leave();
            t.emit(&l);
            l.Close().expect("closed");
            queue.ExecuteCommandLists(&[Some(windows::core::Interface::cast(&l).expect("a list"))]);
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("a fence");
            queue.Signal(&fence, 1).expect("a signal");
            fence.SetEventOnCompletion(1, Default::default()).expect("done");
        }
        let row = read_back();
        assert_eq!((row(0, 0), row(0, 63), row(1, 5), row(2, 5)), (of(0x777), of(0x777), of(0x1234), of(0x4321)));
        let said = gpu.complaints();
        assert!(said.is_empty(), "{}", said.join(" | "));
    }
    /// Depth with a stencil: compute programs write each half on its own, and the other one keeps what it has.
    #[test]
    fn both_halves_of_depth_with_a_stencil_go_there_and_come_back() {
        const ROW: u64 = 256;
        const PART: u64 = 64 * ROW;
        let Some(gpu) = Gpu::get() else { return };
        let device = &gpu.device;
        let textures = Textures::new(device).expect("textures");
        // Two slices; the parts in the buffer as the texture numbers them: depth, depth, stencil, stencil.
        let tex = texture(&textures, 1, 2, 118, DEPTH | UNORDERED);
        let bytes = crate::render::testgpu::committed(device, D3D12_HEAP_TYPE_DEFAULT, 8 * PART, D3D12_RESOURCE_FLAG_NONE);
        let mut first = vec![0u8; 4 * PART as usize];
        for i in 0..2 * PART as usize / 4 {
            first[4 * i..][..4].copy_from_slice(&((i % 9973) as f32 / 9973.0).to_le_bytes());
        }
        for (i, b) in first[2 * PART as usize..].iter_mut().enumerate() {
            *b = if i % 256 < 64 { (i * 7 / 3) as u8 } else { 0 };
        }
        gpu.write_buffer(&bytes, 0, &first);
        let lent = |r: &ID3D12Resource| std::mem::ManuallyDrop::new(Some(r.clone()));
        let texels = |part: u32| D3D12_TEXTURE_COPY_LOCATION {
            pResource: lent(&tex.resource),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: part },
        };
        let place = |at: u64, part: u32| D3D12_TEXTURE_COPY_LOCATION {
            pResource: lent(&bytes),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: at + u64::from(part) * PART,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(if part < 2 { 39 } else { 60 }),
                        Width: 64,
                        Height: 64,
                        Depth: 1,
                        RowPitch: ROW as u32,
                    },
                },
            },
        };
        // The views compute programs write through: 16-bit numbers and bytes, as the engine asks for them.
        // SAFETY: heaps of our own, views of a live texture.
        let (seen, plain, step) = unsafe {
            let heap = |flags| -> ID3D12DescriptorHeap {
                let desc = D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, NumDescriptors: 4, Flags: flags, NodeMask: 0 };
                device.CreateDescriptorHeap(&desc).expect("a heap")
            };
            let (seen, plain) = (heap(D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE), heap(D3D12_DESCRIPTOR_HEAP_FLAG_NONE));
            let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            for part in 0..4 {
                let (slice, plane) = (part % 2, part / 2);
                let (w, of) = tex.view(Some(&[[56, 62][plane as usize], 5, 0, slice, 1, plane, 0, 0, 0, 0]), true).expect("a view");
                assert_eq!(of.plane, plane);
                let w = crate::render::textures::as_desc::<D3D12_UNORDERED_ACCESS_VIEW_DESC, 10>(&w);
                for h in [&seen, &plain] {
                    let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: h.GetCPUDescriptorHandleForHeapStart().ptr + (part * step) as usize };
                    device.CreateUnorderedAccessView(tex.viewed(true, plane), None, Some(&w), at);
                }
            }
            (seen, plain, step)
        };
        // A kind of light, as the engine writes it down and compares it, and bits beside it.
        let kind = |k: u32| k as f32 * 1.525_902_2e-5;
        let write = |l: &ID3D12GraphicsCommandList7, part: u32, value: u32| {
            // SAFETY: the views just made; the heap stays until the work is done.
            unsafe {
                l.SetDescriptorHeaps(&[Some(seen.clone())]);
                let card = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: seen.GetGPUDescriptorHandleForHeapStart().ptr + u64::from(part * step) };
                let here = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: plain.GetCPUDescriptorHandleForHeapStart().ptr + (part * step) as usize };
                if part < 2 {
                    l.ClearUnorderedAccessViewFloat(card, here, tex.viewed(true, 0), &[kind(value); 4], &[]);
                } else {
                    l.ClearUnorderedAccessViewUint(card, here, tex.viewed(true, 1), &[value; 4], &[]);
                }
            }
        };
        let read_back = || {
            gpu.run(|l| {
                // SAFETY: whole parts, both sides at home.
                (0..4).for_each(|p| unsafe { l.CopyTextureRegion(&place(4 * PART, p), 0, 0, 0, &texels(p), None) });
            });
            let all = gpu.read_buffer(&bytes, 4 * PART, 4 * PART);
            // (Of each row what the part has.)
            move |part: usize, y: usize| all[part * PART as usize + y * ROW as usize..][..if part < 2 { 256 } else { 64 }].to_vec()
        };
        let before = |part: usize, y: usize| first[part * PART as usize + y * ROW as usize..][..if part < 2 { 256 } else { 64 }].to_vec();
        let depth = |k: u32| kind(k).to_le_bytes().repeat(64);
        let mut t = Tracker::default();
        t.enter(false);
        gpu.run(|l| {
            t.emit(l);
            // SAFETY: whole parts, both sides at home.
            (0..4).for_each(|p| unsafe { l.CopyTextureRegion(&texels(p), 0, 0, 0, &place(0, p), None) });
            t.memory();
            // The stencil of the second slice alone, then both halves of the first.
            t.state(&tex, Range { mips: [0, 1], slices: [1, 1], planes: [1, 1] }, true, true);
            t.emit(l);
            assert_eq!((t.counts.handed, t.layout(&tex, 3), t.layout(&tex, 1)), (1, Layout::Written, Layout::Home));
            write(l, 3, 0x85);
            t.state(&tex, Range { mips: [0, 1], slices: [0, 1], planes: [0, 2] }, true, true);
            t.emit(l);
            write(l, 0, 3);
            write(l, 2, 7);
            t.leave();
            t.emit(l);
        });
        let row = read_back();
        for y in [0, 31, 63] {
            assert_eq!((row(0, y), row(2, y)), (depth(3), vec![7; 64]), "row {y}: both halves written");
            assert_eq!((row(1, y), row(3, y)), (before(1, y), vec![0x85; 64]), "row {y}: the stencil alone");
        }
        // All of it at once, of which one part is written, on its way to be a target that is only compared.
        t.segment();
        t.enter(false);
        gpu.run(|l| {
            t.state(&tex, Range::whole(&tex), true, true);
            t.emit(l);
            write(l, 1, 254);
            t.state(&tex, Range::whole(&tex), false, false);
            t.bind(&[Bound { tex: tex.clone(), range: Range::whole(&tex), layout: Layout::DepthRead }]);
            t.emit(l);
            assert_eq!(t.layout(&tex, 1), Layout::DepthRead);
            t.leave();
            t.emit(l);
        });
        let row = read_back();
        for y in [0, 63] {
            assert_eq!((row(0, y), row(1, y), row(2, y), row(3, y)), (depth(3), depth(254), vec![7; 64], vec![0x85; 64]), "row {y}");
        }
        let said = gpu.complaints();
        assert!(said.is_empty(), "{}", said.join(" | "));
    }

    /// Of a program that is known to write all of a depth texture nothing is brought to where it writes, and what one leaves alone stays behind.
    #[test]
    fn what_a_dispatch_is_known_to_do_saves_copies_and_changes_nothing() {
        const PART: u64 = 64 * 256;
        let Some(gpu) = Gpu::get() else { return };
        let device = &gpu.device;
        let textures = Textures::new(device).expect("textures");
        let tex = texture(&textures, 1, 1, 118, DEPTH | UNORDERED);
        let bytes = crate::render::testgpu::committed(device, D3D12_HEAP_TYPE_DEFAULT, 2 * PART, D3D12_RESOURCE_FLAG_NONE);
        // SAFETY: heaps of our own, views of live textures.
        let (seen, plain, step) = unsafe {
            let heap = |flags| -> ID3D12DescriptorHeap {
                let desc = D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, NumDescriptors: 2, Flags: flags, NodeMask: 0 };
                device.CreateDescriptorHeap(&desc).expect("a heap")
            };
            let (seen, plain) = (heap(D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE), heap(D3D12_DESCRIPTOR_HEAP_FLAG_NONE));
            let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            for (plane, format) in [(0, 0), (1, 62)] {
                let (w, part) = tex.view(Some(&[format, 4, 0, plane, 0, 0, 0, 0, 0, 0]), true).expect("a view for shaders to write");
                assert_eq!(part.plane, plane);
                let w = crate::render::textures::as_desc::<D3D12_UNORDERED_ACCESS_VIEW_DESC, 10>(&w);
                for h in [&seen, &plain] {
                    let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: h.GetCPUDescriptorHandleForHeapStart().ptr + (plane * step) as usize };
                    device.CreateUnorderedAccessView(tex.viewed(true, plane), None, Some(&w), at);
                }
            }
            (seen, plain, step)
        };
        let write = |l: &ID3D12GraphicsCommandList7, plane: u32, value: u32| {
            // SAFETY: the views just made; the heap stays until the work is done.
            unsafe {
                l.SetDescriptorHeaps(&[Some(seen.clone())]);
                let card = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: seen.GetGPUDescriptorHandleForHeapStart().ptr + u64::from(plane * step) };
                let here = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: plain.GetCPUDescriptorHandleForHeapStart().ptr + (plane * step) as usize };
                let bits = if plane == 0 { (value as f32 / 256.0).to_bits() } else { value };
                l.ClearUnorderedAccessViewUint(card, here, tex.viewed(true, plane), &[bits; 4], &[]);
            }
        };
        let has = || {
            gpu.run(|l| {
                for plane in 0..2 {
                    let side = |r: &ID3D12Resource, to: Option<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>| D3D12_TEXTURE_COPY_LOCATION {
                        pResource: std::mem::ManuallyDrop::new(Some(r.clone())),
                        Type: if to.is_some() { D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT } else { D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX },
                        Anonymous: to.map_or(D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: plane }, |PlacedFootprint| D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint }),
                    };
                    let format = windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(if plane == 0 { 39 } else { 60 });
                    let place = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: u64::from(plane) * PART,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: 64, Height: 64, Depth: 1, RowPitch: 256 },
                    };
                    // SAFETY: whole parts, both sides at home.
                    unsafe { l.CopyTextureRegion(&side(&bytes, Some(place)), 0, 0, 0, &side(&tex.resource, None), None) };
                }
            });
            let (d, s) = (gpu.read_buffer(&bytes, 0, PART), gpu.read_buffer(&bytes, PART, PART));
            assert!((0..64).all(|y| d[y * 256..][..256] == d[..4].repeat(64)[..] && s[y * 256..][..64] == [s[0]; 64]), "all alike");
            ((f32::from_le_bytes([d[0], d[1], d[2], d[3]]) * 256.0) as u32, u32::from(s[0]))
        };
        let (mut t, whole) = (Tracker::default(), Range::whole(&tex));
        // What it is said to do, what is copied to the twins for it, which planes are theirs then, what it writes, and what is there in the end.
        use Writes::{All, Nothing, Some as Part};
        let all = [
            ([Part, Part], 1, [true, true], [Some(3), Some(7)], (3, 7)),
            ([Part, Nothing], 1, [true, false], [Some(9), None], (9, 7)),
            ([Nothing, Part], 1, [false, true], [None, Some(8)], (9, 8)),
            ([All, All], 0, [true, true], [Some(11), Some(5)], (11, 5)),
            ([All, Nothing], 0, [true, false], [Some(12), None], (12, 5)),
            ([Part, All], 1, [true, true], [None, Some(6)], (12, 6)),
            ([Nothing, Nothing], 1, [true, true], [None, None], (12, 6)),
        ];
        for (does, copied, theirs, writes, then) in all {
            for more in [false, true] {
                t.segment();
                t.enter(false);
                let before = t.counts.handed;
                gpu.run(|l| {
                    t.state(&tex, whole, true, true);
                    t.does(&tex, does);
                    t.emit_said(l);
                    assert_eq!(t.counts.handed - before, copied, "{does:?}");
                    assert_eq!([0, 1].map(|i| t.layout(&tex, i) == Layout::Written), theirs, "{does:?}");
                    (0..2).filter_map(|p| Some((p, writes[p as usize]?))).for_each(|(p, value)| write(l, p, value));
                    if more {
                        // Another one comes that may write either.
                        t.others();
                        t.memory();
                        t.emit_said(l);
                        assert_eq!([0, 1].map(|i| t.layout(&tex, i)), [Layout::Written; 2], "{does:?}");
                    }
                    t.state(&tex, whole, false, true);
                    t.emit_said(l);
                    t.leave();
                    t.emit(l);
                });
                assert_eq!(has(), then, "{does:?}, more: {more}");
            }
        }
        let said = gpu.complaints();
        assert!(said.is_empty(), "{}", said.join(" | "));
    }

    #[test]
    fn narrowed_home_discard_and_drained_leave_pass_debug_validation() {
        let Some(gpu) = Gpu::get() else { return };
        let textures = Textures::new(&gpu.device).expect("textures");
        let colour = texture(&textures, 1, 1, 28, TARGET | UNORDERED);
        let depth = texture(&textures, 1, 1, 45, DEPTH);
        let work = crate::render::testgpu::committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, 256, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        let mut t = Tracker::default();
        t.enter(true);
        gpu.run(|l| {
            // (A list of barriers alone is something the debug layer remarks on.)
            // SAFETY: a buffer of ours that outlives the run.
            unsafe { l.WriteBufferImmediate(1, &D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: work.GetGPUVirtualAddress(), Value: 1 }, None) };
            let bound = [
                Bound { tex: colour.clone(), range: Range::whole(&colour), layout: Layout::Target },
                Bound { tex: depth.clone(), range: Range::whole(&depth), layout: Layout::Depth },
            ];
            t.bind(&bound);
            t.discard(&colour, Range::whole(&colour));
            t.discard(&depth, Range::whole(&depth));
            t.emit_said(l);
            assert_eq!(t.counts.discarded, if narrow() { 2 } else { 0 });
            // DepthRead must never promote to DISCARD.
            t.unbind();
            t.emit_said(l);
            t.bind(&[Bound { tex: depth.clone(), range: Range::whole(&depth), layout: Layout::DepthRead }]);
            t.discard(&depth, Range::whole(&depth));
            t.emit_said(l);
            assert_eq!(t.counts.discarded, if narrow() { 2 } else { 0 });
            t.unbind();
            t.emit_said(l);
            t.leave();
            t.emit_said(l);
        });
        let said = gpu.complaints();
        assert!(said.is_empty(), "{}", said.join(" | "));
    }

    #[test]
    fn narrowed_deny_srv_roundtrips_compute_and_partial_discard_pass_debug_validation() {
        use windows::core::Interface;
        const DENY_SRV: u32 = D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0 as u32;
        let Some(gpu) = Gpu::get() else { return };
        let textures = Textures::new(&gpu.device).expect("textures");
        let deny_dsv = texture(&textures, 1, 1, 45, DEPTH | DENY_SRV);
        let mip_rtv = texture(&textures, 4, 1, 28, TARGET);
        let arr_rtv = texture(&textures, 3, 6, 28, TARGET);
        let vol_rtv = Arc::new(textures.make(Shape { dimension: 4, width: 32, height: 32, depth: 8, mips: 1, format: 28, samples: 1, flags: TARGET }).expect("3d rtv"));
        let msaa_rtv = Arc::new(textures.make(Shape { dimension: 3, width: 64, height: 64, depth: 1, mips: 1, format: 28, samples: 4, flags: TARGET }).expect("msaa rtv"));
        let msaa_dsv = Arc::new(textures.make(Shape { dimension: 3, width: 64, height: 64, depth: 1, mips: 1, format: 45, samples: 4, flags: DEPTH }).expect("msaa dsv"));
        let r8_tex = texture(&textures, 1, 1, 61, TARGET | UNORDERED);
        let d32s8 = texture(&textures, 1, 1, 19, DEPTH);
        let uav = texture(&textures, 1, 1, 28, UNORDERED | TARGET);
        let work = crate::render::testgpu::committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, 256, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        let mut t = Tracker::default();
        t.enter(true);
        gpu.run(|l| {
            unsafe { l.WriteBufferImmediate(1, &D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: work.GetGPUVirtualAddress(), Value: 1 }, None) };
            // 1. DENY_SHADER_RESOURCE DSV with DISCARD + DepthRead + return to Home.
            t.bind(&[Bound { tex: deny_dsv.clone(), range: Range::whole(&deny_dsv), layout: Layout::Depth }]);
            t.discard(&deny_dsv, Range::whole(&deny_dsv));
            t.emit_said(l);
            t.bind(&[Bound { tex: deny_dsv.clone(), range: Range::whole(&deny_dsv), layout: Layout::DepthRead }]);
            t.emit_said(l);
            t.unbind();
            t.emit_said(l);

            // 2. Partial-mip RTV, Array single-slice, 3D volume, MSAA 4x RTV/DSV, R8_UNORM, and 2-plane D32FS8 DISCARD.
            let mip1 = Range { mips: [1, 1], slices: [0, 1], planes: [0, 1] };
            t.bind(&[Bound { tex: mip_rtv.clone(), range: mip1, layout: Layout::Target }]);
            t.discard(&mip_rtv, mip1);
            t.emit_said(l);
            let slice2_mip1 = Range { mips: [1, 1], slices: [2, 1], planes: [0, 1] };
            t.bind(&[
                Bound { tex: arr_rtv.clone(), range: slice2_mip1, layout: Layout::Target },
                Bound { tex: vol_rtv.clone(), range: Range::whole(&vol_rtv), layout: Layout::Target },
                Bound { tex: r8_tex.clone(), range: Range::whole(&r8_tex), layout: Layout::Target },
            ]);
            t.discard(&arr_rtv, slice2_mip1);
            t.discard(&vol_rtv, Range::whole(&vol_rtv));
            t.discard(&r8_tex, Range::whole(&r8_tex));
            t.emit_said(l);
            t.bind(&[
                Bound { tex: msaa_rtv.clone(), range: Range::whole(&msaa_rtv), layout: Layout::Target },
                Bound { tex: msaa_dsv.clone(), range: Range::whole(&msaa_dsv), layout: Layout::Depth },
            ]);
            t.discard(&msaa_rtv, Range::whole(&msaa_rtv));
            t.discard(&msaa_dsv, Range::whole(&msaa_dsv));
            t.emit_said(l);
            t.unbind();
            t.emit_said(l);

            t.bind(&[Bound { tex: d32s8.clone(), range: Range::whole(&d32s8), layout: Layout::Depth }]);
            t.discard(&d32s8, Range::whole(&d32s8));
            t.emit_said(l);
            t.unbind();
            t.emit_said(l);
            let plane0 = Range { mips: [0, 1], slices: [0, 1], planes: [0, 1] };
            t.bind(&[Bound { tex: d32s8.clone(), range: plane0, layout: Layout::Depth }]);
            t.discard(&d32s8, plane0);
            t.emit_said(l);
            t.unbind();
            t.emit_said(l);

            // 3. All 4 roundtrip_wait barriers (UAV_SELF, TARGET_SELF, DEPTH_SELF, HOME_SELF) on Direct list.
            t.state(&uav, Range::whole(&uav), true, true);
            t.emit_said(l);
            t.state(&uav, Range::whole(&uav), false, true);
            t.state(&uav, Range::whole(&uav), true, true); // triggers UAV_SELF
            t.emit_said(l);
            t.state(&uav, Range::whole(&uav), false, true);
            t.emit_said(l);
            t.state(&uav, Range::whole(&uav), true, true);
            t.state(&uav, Range::whole(&uav), false, true); // triggers HOME_SELF
            t.emit_said(l);
            t.bind(&[Bound { tex: uav.clone(), range: Range::whole(&uav), layout: Layout::Target }]);
            t.emit_said(l);
            t.unbind();
            t.bind(&[Bound { tex: uav.clone(), range: Range::whole(&uav), layout: Layout::Target }]); // triggers TARGET_SELF
            t.emit_said(l);
            t.unbind();
            t.emit_said(l);
            t.bind(&[Bound { tex: deny_dsv.clone(), range: Range::whole(&deny_dsv), layout: Layout::Depth }]);
            t.emit_said(l);
            t.unbind();
            t.bind(&[Bound { tex: deny_dsv.clone(), range: Range::whole(&deny_dsv), layout: Layout::Depth }]); // triggers DEPTH_SELF
            t.emit_said(l);
            t.unbind();

            // 4. emit_for_copy (TO_COPY) + Wait::COPIED on Direct list.
            t.wait(Wait::UAV_SELF);
            t.emit_for_copy(l);
            t.wait(Wait::COPIED);
            t.leave();
            t.emit_said(l);
        });

        // 5. Compute command list: narrowed Home, Written, compute roundtrip, emit_for_copy, leave.
        let mut ct = Tracker::default();
        ct.set_compute(true);
        ct.enter(false);
        unsafe {
            let a: ID3D12CommandAllocator = gpu.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COMPUTE).expect("compute allocator");
            let l: ID3D12GraphicsCommandList = gpu.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COMPUTE, &a, None).expect("compute list");
            let l: ID3D12GraphicsCommandList7 = l.cast().expect("compute list 7");
            l.WriteBufferImmediate(1, &D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: work.GetGPUVirtualAddress(), Value: 2 }, None);
            ct.state(&uav, Range::whole(&uav), true, true);
            ct.emit_said(&l);
            ct.state(&uav, Range::whole(&uav), false, true);
            ct.state(&uav, Range::whole(&uav), true, true);
            ct.emit_said(&l);
            ct.wait(Wait::COPIED);
            ct.emit_for_copy(&l);
            ct.state(&uav, Range::whole(&uav), false, true);
            ct.leave();
            ct.emit_said(&l);
            l.Close().expect("compute list closes");
            gpu.execute_beside(&l);
        }

        let said = gpu.complaints();
        assert!(said.is_empty(), "{}", said.join(" | "));
    }

    /// Pre-Wave-D GPU barrier pruning: `Tracker::state()` reports exact `Written -> Home` coverage for non-twin textures
    /// so `recorder.rs` safely skips redundant full-GPU `D3D12_GLOBAL_BARRIER` L2 flushes while still emitting the per-texture
    /// `D3D12_TEXTURE_BARRIER`, and never skips `Home -> Home`, `Written -> Written`, `now=false`, or depth-twin handovers.
    #[test]
    fn written_to_home_coverage_prunes_redundant_global_wait_safely() {
        use windows::core::Interface;
        let Some(gpu) = Gpu::get() else { return };
        let textures = Textures::new(&gpu.device).expect("textures");
        let uav = texture(&textures, 2, 1, 28, TARGET | UNORDERED);
        let d32_uav = texture(&textures, 1, 1, 40, DEPTH | UNORDERED);
        let _ = d32_uav.ensure_twins();

        let mut t = Tracker::default();
        t.enter(true);
        // Untracked/Home -> Home is NOT covered (e.g. COPY_DEST -> SRV still needs a global wait!).
        assert!(!t.state(&uav, Range::whole(&uav), false, true));
        // Home -> Written is NOT a Written -> Home transition.
        assert!(!t.state(&uav, Range::whole(&uav), true, true));
        // Written -> Written (UAV -> UAV) is NOT covered (still needs global wait!).
        assert!(!t.state(&uav, Range::whole(&uav), true, true));
        // now=false (target transition deferred until bind) is NOT covered now.
        assert!(!t.state(&uav, Range::whole(&uav), false, false));
        // Written -> Home with now=true IS strictly covered by the texture barrier!
        assert!(t.state(&uav, Range::whole(&uav), false, true));
        // Depth texture with twins requires handover copies so returns false.
        assert!(!t.state(&d32_uav, Range::whole(&d32_uav), true, true));
        assert!(!t.state(&d32_uav, Range::whole(&d32_uav), false, true));

        // Execute a real Direct + Compute UAV -> Home barrier sequence with zero global wait under D3D12-Debug.
        let work = crate::render::testgpu::committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, 64, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        let run_seq = |compute: bool| {
            let mut tr = Tracker::default();
            tr.set_compute(compute);
            tr.enter(!compute);
            let kind = if compute { D3D12_COMMAND_LIST_TYPE_COMPUTE } else { D3D12_COMMAND_LIST_TYPE_DIRECT };
            unsafe {
                let a: ID3D12CommandAllocator = gpu.device.CreateCommandAllocator(kind).unwrap();
                let l: ID3D12GraphicsCommandList = gpu.device.CreateCommandList(0, kind, &a, None).unwrap();
                let l: ID3D12GraphicsCommandList7 = l.cast().unwrap();
                l.WriteBufferImmediate(1, &D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: work.GetGPUVirtualAddress(), Value: 1 }, None);
                assert!(!tr.state(&uav, Range::whole(&uav), true, true));
                tr.emit_said(&l);
                l.WriteBufferImmediate(1, &D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: work.GetGPUVirtualAddress(), Value: 2 }, None);
                assert!(tr.state(&uav, Range::whole(&uav), false, true));
                // Notice: NO tr.wait(...) added — only the per-texture UNORDERED_ACCESS -> COMMON barrier!
                assert!(tr.waits.none());
                tr.emit_said(&l);
                l.WriteBufferImmediate(1, &D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: work.GetGPUVirtualAddress(), Value: 3 }, None);
                tr.leave();
                tr.emit_said(&l);
                l.Close().unwrap();
                if compute { gpu.execute_beside(&l); } else { gpu.execute(&l); }
            }
        };
        run_seq(false);
        run_seq(true);
        let said = gpu.complaints();
        assert!(said.is_empty(), "D3D12-Debug complaints: {}", said.join(" | "));
    }

    /// Wave D2.4 (`P1-10`): compute-queue twin handovers must never emit graphics-only sync/access bits (`ALL_SHADING`),
    /// and `waits::is_home_covered` must validate BOTH producer and consumer sides (rejecting `COPY_DEST` producers).
    #[test]
    fn wave_d24_compute_twins_and_home_covered_producer_check() {
        use windows::core::Interface;
        const COMPUTE: u32 = D3D12_BARRIER_SYNC_COMPUTE_SHADING.0 as u32;
        const COPY: u32 = D3D12_BARRIER_SYNC_COPY.0 as u32;
        const WRITTEN: u32 = D3D12_BARRIER_ACCESS_UNORDERED_ACCESS.0 as u32;
        const READ: u32 = D3D12_BARRIER_ACCESS_SHADER_RESOURCE.0 as u32;
        const COPY_DEST: u32 = D3D12_BARRIER_ACCESS_COPY_DEST.0 as u32;
        // Producer check: `COPY_DEST` producer is NOT covered by a `Written(UAV) -> Home` barrier!
        assert!(!super::super::waits::is_home_covered([COPY, COMPUTE], [COPY_DEST, READ], true, false));
        assert!(!super::super::waits::is_home_covered([COPY, COMPUTE], [COPY_DEST, READ], false, false));
        assert!(!super::super::waits::is_home_covered([COMPUTE, COMPUTE], [0, READ], true, false));
        assert!(super::super::waits::is_home_covered([COMPUTE, COMPUTE], [WRITTEN, READ], true, false));

        let Some(gpu) = Gpu::get() else { return };
        let textures = Textures::new(&gpu.device).expect("textures");
        let d32_uav = texture(&textures, 1, 1, 53, DEPTH | UNORDERED);
        let _ = d32_uav.ensure_twins().expect("twins");
        assert!(d32_uav.has_twins());
        let work = crate::render::testgpu::committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, 64, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        let mut ct = Tracker::default();
        ct.set_compute(true);
        ct.enter(false);
        unsafe {
            let a: ID3D12CommandAllocator = gpu.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COMPUTE).expect("alloc");
            let l: ID3D12GraphicsCommandList = gpu.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COMPUTE, &a, None).expect("list");
            let l: ID3D12GraphicsCommandList7 = l.cast().expect("list7");
            l.WriteBufferImmediate(1, &D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: work.GetGPUVirtualAddress(), Value: 1 }, None);
            // Handover to twin on compute queue + round-trip toggle + handover back to home!
            ct.state(&d32_uav, Range::whole(&d32_uav), true, true);
            ct.emit_said(&l);
            ct.state(&d32_uav, Range::whole(&d32_uav), false, true);
            ct.state(&d32_uav, Range::whole(&d32_uav), true, true);
            ct.emit_said(&l);
            ct.leave();
            ct.emit_said(&l);
            l.Close().expect("close");
            gpu.execute_beside(&l);
        }
        let said = gpu.complaints();
        assert!(said.is_empty(), "D3D12-Debug complaints: {}", said.join(" | "));
    }

    #[test]
    fn layouts_are_the_same_kept_inline_or_on_the_heap() {
        for count in [1, 2, FEW, FEW + 1, 60] {
            let (mut inline, mut heap) = (Layouts::home(count, true), Layouts::home(count, false));
            assert_eq!(matches!(inline, Layouts::Few { .. }), count <= FEW);
            assert!(matches!(heap, Layouts::Many(_)));
            assert_eq!(*inline, vec![Layout::Home; count][..]);
            for all in [&mut inline, &mut heap] {
                all[count - 1] = Layout::Written;
            }
            assert_eq!(*inline, *heap);
            assert_eq!(inline.iter().filter(|l| **l == Layout::Written).count(), 1);
            for all in [&mut inline, &mut heap] {
                all.fill(Layout::Target);
            }
            assert_eq!(*inline, *heap);
        }
    }

    #[test]
    fn home_returns_only_emitted_ranges_and_coalesces_dense_barriers() {
        let Some(gpu) = Gpu::get() else { return };
        let textures = Textures::new(&gpu.device).unwrap();
        let colour = texture(&textures, 5, 3, 28, TARGET | UNORDERED);
        let depth = texture(&textures, 1, 1, 45, DEPTH);
        let work = crate::render::testgpu::committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, 256, D3D12_RESOURCE_FLAG_NONE);
        let used = Range { mips: [1, 2], slices: [0, 2], planes: [0, 1] };
        let all = Range::whole(&colour);
        for (elide, dense) in [(false, false), (true, true)] {
            let mut t = Tracker { elide, dense, ..Default::default() };
            gpu.run(|l| {
                t.enter(true);
                t.state(&colour, used, true, true);
                t.bind(&[Bound { tex: depth.clone(), range: Range::whole(&depth), layout: Layout::DepthRead }]);
                t.emit(l);
                unsafe { l.WriteBufferImmediate(1, &D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: work.GetGPUVirtualAddress(), Value: 1 }, None) };
                t.state(&colour, all, true, true);
                t.visit(&colour, all);
                assert!(!t.pending.before.is_empty());
                let before = (t.counts.emitted, t.counts.textures);
                t.leave();
                assert!(!t.waits.none());
                t.emit(l);
                let cost = (t.counts.emitted - before.0, t.counts.textures - before.1);
                assert_eq!(cost, if elide { (1, 2) } else { (2, 13) });
                assert!((0..15).all(|i| t.layout(&colour, i) == Layout::Home));
                assert_eq!(t.layout(&depth, 0), Layout::Home);
            });
            assert_eq!(gpu.complaints(), Vec::<String>::new());
        }
    }

    #[test]
    fn ordinary_uavs_sleep_through_transfers_and_coalesce_pending_mips() {
        let Some(gpu) = Gpu::get() else { return };
        let textures = Textures::new(&gpu.device).unwrap();
        let tex = texture(&textures, 2, 1, 28, UNORDERED);
        let other = texture(&textures, 2, 1, 28, UNORDERED);
        let mut t = Tracker { elide: true, dense: true, defer_uavs: true, ..Default::default() };
        t.state(&tex, Range::whole(&tex), true, false);
        gpu.run(|l| {
            t.open_list(true);
            t.emit_transfer(l);
            // SAFETY: both textures have identical shapes and are in COMMON.
            unsafe { l.CopyResource(&other.resource, &tex.resource) };
            t.wait(Wait::COPIED);
            t.leave();
            t.emit_said(l);
            assert_eq!((t.counts.entered, t.counts.textures), (0, 0));
            t.open_list(true);
            t.carry();
            t.open_list(true);
            t.state(&tex, Range::one(0, 2, 1), false, true);
            t.restore_uavs();
            assert_eq!((t.layout(&tex, 0), t.layout(&tex, 1)), (Layout::Home, Layout::Written));
            t.emit_said(l);
            t.leave();
            t.emit_said(l);
            assert_eq!((t.counts.entered, t.counts.textures), (1, 2));
        });
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn packed_runs_cover_exactly_the_changed_subresources() {
        use Layout::{Home, Written};
        let mut saved = 0;
        for bits in 0..=u16::MAX {
            let mask = |shift: usize| std::array::from_fn::<_, 8, _>(|i| if bits & (1 << (shift + i)) == 0 { Home } else { Written });
            let (was, want) = (mask(0), mask(8));
            let [plain, packed] = [false, true].map(|pack| {
                let mut now = was;
                let mut count = 0;
                parts([4, 2], &was, |i| want[i], pack, |from, to, range| {
                    count += 1;
                    assert_ne!(from, to);
                    let range = range.unwrap_or(Range { mips: [0, 4], slices: [0, 2], planes: [0, 1] });
                    for i in range.each(4, 2) {
                        assert_eq!((now[i], want[i]), (from, to));
                        now[i] = to;
                    }
                });
                assert_eq!(now, want);
                count
            });
            assert!(packed <= plain);
            saved += plain - packed;
        }
        assert!(saved > 0);
    }

    #[test]
    fn mixed_entries_pack_before_settle_even_with_filter_collisions() {
        let Some(gpu) = Gpu::get() else { return };
        let textures = Textures::new(&gpu.device).unwrap();
        let tex = texture(&textures, 6, 4, 28, UNORDERED);
        let work = crate::render::testgpu::committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, 256, D3D12_RESOURCE_FLAG_NONE);
        let follow = |t: &Tracker, card: &mut Map<u32, Vec<Layout>>| {
            for c in &t.pending.changes {
                let state = card.get_mut(&c.id).unwrap();
                let range = c.range.unwrap_or(Range { mips: [0, c.of[0]], slices: [0, c.of[1]], planes: [0, 1] });
                for i in range.each(c.of[0], c.of[1]) {
                    assert_eq!(state[i], c.from);
                    state[i] = c.to;
                }
            }
        };
        let costs = [false, true].map(|optimize| {
            let mut t = Tracker { elide: true, dense: true, defer_uavs: true, ..Default::default() };
            t.pending.optimize = optimize;
            let whole = Range::whole(&tex);
            t.state(&tex, Range { mips: [0, 3], ..whole }, true, false);
            t.state(&tex, Range { mips: [4, 2], slices: [1, 2], ..whole }, true, false);
            t.open_list(true);
            t.pending.resources = u64::MAX;
            t.restore_uavs();
            let built = t.pending.changes.len();
            let mut card = Map::default();
            card.insert(tex.id, vec![Layout::Home; 24]);
            gpu.run(|list| {
                t.settle();
                follow(&t, &mut card);
                assert_eq!(card[&tex.id], &*t.states[&tex.id].want);
                t.emit_said(list);
                // SAFETY: a live buffer between the two barrier groups.
                unsafe { list.WriteBufferImmediate(1, &D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: work.GetGPUVirtualAddress(), Value: 1 }, None) };
                t.memory();
                t.leave();
                follow(&t, &mut card);
                assert_eq!(card[&tex.id], [Layout::Home; 24]);
                t.emit_said(list);
            });
            assert_eq!(gpu.complaints(), Vec::<String>::new());
            (built, t.counts.textures, t.counts.emitted)
        });
        assert_eq!(costs, [(16, 8, 2), (2, 4, 2)]);
    }

    #[test]
    fn transfers_delay_only_unused_uav_enters_and_preserve_waits() {
        let Some(gpu) = Gpu::get() else { return };
        let textures = Textures::new(&gpu.device).unwrap();
        let [a, b, c] = [(); 3].map(|_| texture(&textures, 1, 1, 28, UNORDERED));
        let whole = Range::whole(&a);
        let bytes = crate::render::testgpu::committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, 64 * 256, D3D12_RESOURCE_FLAG_NONE);
        let format = windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM;
        let costs = [false, true].map(|optimize| {
            let pixels: Vec<_> = (0..64 * 256).map(|i| (i * 13) as u8 ^ u8::from(optimize)).collect();
            gpu.write_buffer(&bytes, 0, &pixels);
            gpu.copy_rows(&a.resource, &bytes, format, [64; 2], 256, true);
            let mut t = Tracker { elide: true, dense: true, defer_uavs: true, ..Default::default() };
            t.pending.optimize = optimize;
            t.state(&a, whole, true, false);
            gpu.run(|list| {
                t.open_list(true);
                t.restore_uavs();
                t.emit_transfer(list);
                // SAFETY: identical textures at home. No shader uses a before leave.
                unsafe { list.CopyResource(&c.resource, &b.resource) };
                t.wait(Wait::COPIED);
                t.leave();
                assert!(!t.waits.none());
                t.emit_said(list);
            });
            let cost = (t.counts.emitted, t.counts.textures);
            gpu.run(|list| {
                t.open_list(true);
                t.restore_uavs();
                t.state(&c, whole, true, true);
                t.emit_said(list);
                assert_eq!(t.counts.textures - cost.1, 2);
                t.wait(Wait::FULL);
                t.state(&a, whole, true, true);
                assert!(t.pending.changes.is_empty() && !t.waits.none());
                t.emit_said(list);
                t.visit(&a, whole);
                t.emit_transfer(list);
                // SAFETY: the release to COMMON cannot be deferred.
                unsafe { list.CopyResource(&b.resource, &a.resource) };
                t.after_visit(&a, whole);
                t.wait(Wait::COPIED);
                t.state(&c, whole, false, true);
                t.emit_transfer(list);
                assert!(t.waits.none());
                assert_eq!(t.pending.changes.len(), usize::from(optimize));
                // SAFETY: b and c have identical shapes, both at home.
                unsafe { list.CopyResource(&c.resource, &b.resource) };
                t.wait(Wait::COPIED);
                t.visit(&a, whole);
                if optimize {
                    assert!(t.pending.changes.is_empty() && !t.waits.none());
                }
                t.emit_transfer(list);
                // SAFETY: revisiting a cancelled its pending restore or released it.
                unsafe { list.CopyResource(&a.resource, &c.resource) };
                t.wait(Wait::COPIED);
                t.after_visit(&a, whole);
                t.emit_said(list);
                assert_eq!(t.layout(&a, 0), Layout::Written);
                t.leave();
                t.emit_said(list);
            });
            gpu.copy_rows(&a.resource, &bytes, format, [64; 2], 256, false);
            assert_eq!(gpu.read_buffer(&bytes, 0, 64 * 256), pixels);
            assert_eq!(gpu.complaints(), Vec::<String>::new());
            cost
        });
        assert_eq!(costs, [(2, 2), (1, 0)]);
    }

    #[test]
    fn lighting_first_uses_preserve_barriers_and_touches() {
        let Some(gpu) = Gpu::get() else { return };
        let textures = Textures::new(&gpu.device).unwrap();
        let single = texture(&textures, 1, 1, 28, TARGET | UNORDERED);
        let copy = texture(&textures, 1, 1, 28, TARGET | UNORDERED);
        let bytes = crate::render::testgpu::committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, 64 * 256, D3D12_RESOURCE_FLAG_NONE);
        let format = windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM;
        let chain = texture(&textures, 4, 2, 28, UNORDERED);
        let mut trackers = [false, true].map(|lighting| Tracker { lighting, ..Tracker::recording(false) });
        let [whole, levels] = [&single, &chain].map(|tex| Range::whole(tex));
        let mip = Range::one(6, 4, 2);
        let target = Bound { tex: single.clone(), range: whole, layout: Layout::Target };
        let mut traces = Vec::new();
        for t in &mut trackers {
            let pixels: Vec<_> = (0..64 * 256).map(|i| (i * 13) as u8 ^ u8::from(t.lighting)).collect();
            gpu.write_buffer(&bytes, 0, &pixels);
            gpu.copy_rows(&single.resource, &bytes, format, [64; 2], 256, true);
            let mut trace = Vec::new();
            gpu.run(|list| {
                t.enter(true);
                assert!(!t.state(&single, whole, false, true));
                assert!(!t.state(&single, whole, true, false));
                t.bind(std::slice::from_ref(&target));
                assert!(!t.state(&single, whole, true, true));
                assert!(!t.targets_settled());
                t.unbind();
                trace.push(t.pending.changes.clone());
                t.emit_said(list);
                t.touched(|_, _| {});
                assert!(!t.state(&single, whole, true, true));
                let mut touched = Vec::new();
                t.touched(|id, drawn| touched.push((id, drawn)));
                assert_eq!(touched, [(single.id, true)]);
                assert!(!t.state(&chain, mip, true, true));
                trace.push(t.pending.changes.clone());
                t.emit_said(list);
                assert!(!t.state(&chain, levels, true, true));
                assert!(t.state(&single, whole, false, true));
                assert!(!t.state(&single, whole, true, true));
                assert!(!t.waits.none());
                t.settle();
                trace.push(t.pending.changes.clone());
                t.emit_said(list);
                t.leave();
                t.emit_said(list);
                // SAFETY: identical textures, both back in COMMON for the copy.
                unsafe { list.CopyResource(&copy.resource, &single.resource) };
            });
            gpu.copy_rows(&copy.resource, &bytes, format, [64; 2], 256, false);
            assert_eq!(gpu.read_buffer(&bytes, 0, 64 * 256), pixels);
            traces.push(trace);
        }
        assert_eq!(traces[0], traces[1]);
        let counts = trackers.map(|t| (t.counts.emitted, t.counts.textures, t.counts.handed));
        assert_eq!(counts[0], counts[1]);
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn first_uses_wait_through_copies_and_survive_discarded_continuation() {
        assert!(barriers_in_place_word(None, None));
        assert!(!barriers_in_place_word(Some("0"), None));
        assert!(!barriers_in_place_word(Some("off"), Some("1")));
        assert!(!barriers_in_place_word(None, Some("0")));
        assert!(barriers_in_place_word(Some("1"), Some("0")));
        let Some(gpu) = Gpu::get() else { return };
        let textures = Textures::new(&gpu.device).unwrap();
        let [a, b] = [(); 2].map(|_| texture(&textures, 2, 1, 28, TARGET | UNORDERED));
        let whole = Range::whole(&a);
        let mut t = Tracker { elide: true, dense: true, defer_uavs: true, in_place: InPlace(true), ..Default::default() };
        t.pending.optimize = true;
        t.pending.v2 = true;
        assert!(t.defers_first_uses());
        gpu.run(|l| {
            t.open_list(true);
            t.state(&a, whole, true, true);
            t.emit_transfer(l);
            assert_eq!(t.pending.changes.len(), 1, "clean Home->UAV defers across transfer");
            t.wait(Wait::COPIED);
            t.emit_transfer(l);
            assert_eq!((t.counts.emitted, t.counts.textures), (1, 1));
            t.visit(&a, whole);
            t.state(&b, whole, true, true);
            t.emit_transfer(l);
            assert_eq!((t.counts.emitted, t.counts.textures), (2, 3));
            t.visit(&b, whole);
            t.emit_transfer(l);
            // SAFETY: both textures were released to COMMON before this copy.
            unsafe { l.CopyResource(&b.resource, &a.resource) };
            t.wait(Wait::COPIED);
            t.leave();
            t.emit_said(l);
            t.segment();
            t.open_list(true);
            t.state(&b, Range::one(0, 2, 1), true, true);
            t.emit_said(l);
            t.state(&b, Range::one(1, 2, 1), true, true);
            t.emit_transfer(l);
            assert_eq!(t.pending.changes.len(), 1);
            t.carry();
            t.split().finish(l);
            // SAFETY: finish returned mip 0 and discarded the unissued entry of mip 1.
            unsafe { l.CopyResource(&a.resource, &b.resource) };
        });
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }
}
