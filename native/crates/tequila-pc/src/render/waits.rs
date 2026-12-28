//! The engine's own waits, as it says them: what must be over (stages, and what they did to memory) and what goes on behind it.
//!
//! The engine writes them down as Direct3D's enhanced barriers do, in the same numbers. They are given to the card as they are said, as barriers
//! for all memory: a buffer of the engine's is a piece of one of ours, so the buffer itself does not matter. "Wait for everything" in the place of
//! each, which came first here, is right too, but the card then stood still between many small dispatches that have nothing to do with each other.
//! The rules are those of Tequila's classic renderer (`larp-gpu`'s `barriers.rs`).
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;

/// Stages and accesses, before and after.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Wait {
    pub(crate) sync: [u32; 2],
    pub(crate) access: [u32; 2],
}

const ALL: u32 = D3D12_BARRIER_SYNC_ALL.0 as u32;
const INDEX_INPUT: u32 = D3D12_BARRIER_SYNC_INDEX_INPUT.0 as u32;
const VERTEX: u32 = D3D12_BARRIER_SYNC_VERTEX_SHADING.0 as u32;
const PIXEL: u32 = D3D12_BARRIER_SYNC_PIXEL_SHADING.0 as u32;
const COMPUTE: u32 = D3D12_BARRIER_SYNC_COMPUTE_SHADING.0 as u32;
const SHADING: u32 = D3D12_BARRIER_SYNC_ALL_SHADING.0 as u32;
const CLEAR_UAV: u32 = D3D12_BARRIER_SYNC_CLEAR_UNORDERED_ACCESS_VIEW.0 as u32;
const INDIRECT: u32 = D3D12_BARRIER_SYNC_EXECUTE_INDIRECT.0 as u32;
const COPY: u32 = D3D12_BARRIER_SYNC_COPY.0 as u32;
const RAYTRACING: u32 = D3D12_BARRIER_SYNC_RAYTRACING.0 as u32;
const BUILD_AS: u32 = D3D12_BARRIER_SYNC_BUILD_RAYTRACING_ACCELERATION_STRUCTURE.0 as u32;
const COPY_AS: u32 = D3D12_BARRIER_SYNC_COPY_RAYTRACING_ACCELERATION_STRUCTURE.0 as u32;
/// Any access.
const COMMON: u32 = 0;
const WRITTEN: u32 = D3D12_BARRIER_ACCESS_UNORDERED_ACCESS.0 as u32;
const READ: u32 = D3D12_BARRIER_ACCESS_SHADER_RESOURCE.0 as u32;
const NUMBERS: u32 = D3D12_BARRIER_ACCESS_INDIRECT_ARGUMENT.0 as u32;
const VERTICES: u32 = (D3D12_BARRIER_ACCESS_VERTEX_BUFFER.0 | D3D12_BARRIER_ACCESS_INDEX_BUFFER.0) as u32;
const COPY_DEST: u32 = D3D12_BARRIER_ACCESS_COPY_DEST.0 as u32;
const COPIES: u32 = (D3D12_BARRIER_ACCESS_COPY_DEST.0 | D3D12_BARRIER_ACCESS_COPY_SOURCE.0) as u32;
const AS_READ: u32 = D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_READ.0 as u32;
const AS_WRITE: u32 = D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE.0 as u32;
const NO_ACCESS: u32 = D3D12_BARRIER_ACCESS_NO_ACCESS.0 as u32;

/// Pure read-only accesses (excludes `COMMON=0` and every write/read-write bit). A barrier where both before and after
/// are non-zero strict subsets of `PURE_READ` is a pure Read-After-Read (`RAR`) no-op in D3D12.
const PURE_READ: u32 = (D3D12_BARRIER_ACCESS_VERTEX_BUFFER.0
    | D3D12_BARRIER_ACCESS_CONSTANT_BUFFER.0
    | D3D12_BARRIER_ACCESS_INDEX_BUFFER.0
    | D3D12_BARRIER_ACCESS_DEPTH_STENCIL_READ.0
    | D3D12_BARRIER_ACCESS_SHADER_RESOURCE.0
    | D3D12_BARRIER_ACCESS_INDIRECT_ARGUMENT.0
    | D3D12_BARRIER_ACCESS_COPY_SOURCE.0
    | D3D12_BARRIER_ACCESS_RESOLVE_SOURCE.0
    | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_READ.0
    | D3D12_BARRIER_ACCESS_SHADING_RATE_SOURCE.0) as u32;

const _: () = assert!(
    PURE_READ
        & (D3D12_BARRIER_ACCESS_RENDER_TARGET.0
            | D3D12_BARRIER_ACCESS_UNORDERED_ACCESS.0
            | D3D12_BARRIER_ACCESS_DEPTH_STENCIL_WRITE.0
            | D3D12_BARRIER_ACCESS_STREAM_OUTPUT.0
            | D3D12_BARRIER_ACCESS_COPY_DEST.0
            | D3D12_BARRIER_ACCESS_RESOLVE_DEST.0
            | D3D12_BARRIER_ACCESS_RAYTRACING_ACCELERATION_STRUCTURE_WRITE.0) as u32
        == 0
);

static RAR_PRUNED: AtomicU64 = AtomicU64::new(0);

/// Total pure Read-After-Read (`RAR`) global barriers safely pruned across the session.
pub(crate) fn rar_pruned() -> u64 {
    RAR_PRUNED.load(Relaxed)
}

/// Whether BOTH the producer (`sync[0]`, `access[0]`) AND consumer (`sync[1]`, `access[1]`) sides of a
/// `Said::Texture(WRITTEN -> Home)` barrier are strictly covered by the emitted `Written -> Home` texture barrier
/// (`Layout::Written` -> `Layout::Home::uses_narrow(compute, deny_srv)`) so a redundant full-GPU `D3D12_GLOBAL_BARRIER`
/// can be skipped safely (never skipping if e.g. `COPY_DEST` or non-UAV producer access was requested).
pub(crate) fn is_home_covered(sync: [u32; 2], access: [u32; 2], compute: bool, deny_srv: bool) -> bool {
    let allowed_before_sync = if compute {
        COMPUTE | CLEAR_UAV
    } else {
        SHADING | VERTEX | PIXEL | COMPUTE | CLEAR_UAV
    };
    let before_sync_ok = sync[0] != 0 && (sync[0] & !allowed_before_sync == 0);
    let before_access_ok = access[0] != COMMON && access[0] != NO_ACCESS && (access[0] & !WRITTEN == 0);
    let allowed_after_sync = if deny_srv {
        COPY
    } else if compute {
        COMPUTE | COPY
    } else {
        SHADING | VERTEX | PIXEL | COMPUTE | COPY
    };
    let allowed_after_access = if deny_srv { COPIES } else { READ | COPIES };
    let after_sync_ok = sync[1] == 0 || (sync[1] & !allowed_after_sync == 0);
    let after_access_ok = access[1] == NO_ACCESS || (access[1] != COMMON && access[1] & !allowed_after_access == 0);
    before_sync_ok && before_access_ok && after_sync_ok && after_access_ok
}

/// Sync and access bits legal on a `D3D12_COMMAND_LIST_TYPE_COMPUTE` command list.
const COMPUTE_STAGES: u32 = ALL | COMPUTE | COPY | INDIRECT | CLEAR_UAV | RAYTRACING | BUILD_AS | COPY_AS;
const COMPUTE_ACCESSES: u32 = 0x2 | NUMBERS | READ | COPIES | WRITTEN | AS_READ | AS_WRITE;

/// The stages and accesses the engine has words for.
const STAGES: u32 = 0x1 | 0x4 | 0x8 | 0x10 | 0x20 | 0x40 | 0x80 | 0x200 | 0x400 | 0x800 | 0x1000;
const ACCESSES: u32 = 0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x20 | 0x40 | 0x80 | 0x200 | 0x400 | 0x800 | 0x1000 | 0x2000 | 0x1_0000;

/// What may be done to a texture in each layout that no other contains. A barrier for all memory changes no layout: what it names of a texture's
/// accesses, before and after, must go with one of them, or the list does not close.
const TOGETHER: [u32; 5] = [0x80 | 0x400 | 0x800 | 0x10, 0x80 | 0x800 | 0x40 | 0x2000 | 0x1_0000, 0x8, 0x20 | 0x40, 0x1000];

/// More different waits than this at one place, and it is waited for everything.
const MOST: usize = 6;

/// The engine's bits, by the stages Direct3D takes them with. A union of stages permits the union of their accesses.
fn valid(sync: u32, access: u32) -> bool {
    if sync == 0 {
        return access == NO_ACCESS;
    }
    if sync & ALL != 0 || access == COMMON || access == NO_ACCESS {
        return true;
    }
    let mut left = access;
    if sync & INDEX_INPUT != 0 {
        left &= !0x4;
    }
    if sync & (VERTEX | SHADING) != 0 {
        left &= !0x1;
    }
    if sync & (PIXEL | SHADING) != 0 {
        left &= !0x1_0000;
    }
    if sync & (VERTEX | PIXEL | COMPUTE | SHADING) != 0 {
        left &= !(0x2 | WRITTEN | READ);
    }
    if sync & 0x20 != 0 {
        left &= !(0x20 | 0x40);
    }
    if sync & 0x40 != 0 {
        left &= !0x8;
    }
    if sync & COPY != 0 {
        left &= !COPIES;
    }
    if sync & 0x400 != 0 {
        left &= !(0x1000 | 0x2000);
    }
    if sync & INDIRECT != 0 {
        left &= !NUMBERS;
    }
    left == 0
}

impl Wait {
    /// Everything before, for everything after.
    pub(crate) const FULL: Wait = Wait { sync: [ALL; 2], access: [COMMON; 2] };

    /// For the distant windows' lights, whose own barriers do not suffice: the dispatch in front of them wrote which are drawn, and what of them.
    pub(crate) const WINDOWS: Wait = Wait { sync: [COMPUTE, INDIRECT | SHADING], access: [WRITTEN, NUMBERS | READ] };

    /// Behind a copy, for whatever comes.
    pub(crate) const COPIED: Wait = Wait { sync: [COPY, ALL], access: [COPIES, COMMON] };

    /// Everything before, for an upcoming copy or query resolve.
    pub(crate) const TO_COPY: Wait = Wait { sync: [ALL, COPY], access: [COMMON, COMMON] };

    /// Narrow barrier after an inline compute pass (such as NRD REBLUR / BEER): waits for compute/copy writes
    /// before subsequent shaders, copies, or indirect dispatches without stalling or flushing unrelated RT/DS raster work.
    pub(crate) const COMPUTE_DONE: Wait = Wait {
        sync: [COMPUTE | COPY, SHADING | COPY | INDIRECT],
        access: [WRITTEN | COPY_DEST, READ | WRITTEN | COPIES | NUMBERS],
    };

    /// Same-layout round-trip wait when a subresource toggles away and back before any command runs.
    pub(crate) const UAV_SELF: Wait = Wait { sync: [SHADING | CLEAR_UAV, SHADING | CLEAR_UAV], access: [WRITTEN, WRITTEN] };
    pub(crate) const TARGET_SELF: Wait = Wait { sync: [0x40, 0x40], access: [0x8, 0x8] };
    pub(crate) const DEPTH_SELF: Wait = Wait { sync: [0x20, 0x20], access: [0x20, 0x20] };
    pub(crate) const HOME_SELF: Wait = Wait { sync: [SHADING | COPY, SHADING | COPY], access: [READ | COPIES, READ | COPIES] };

    /// A barrier of the engine's. `None`: it waits for nothing, or nothing waits.
    pub(crate) fn of(sync: [u32; 2], access: [u32; 2]) -> Option<Wait> {
        let known = sync.iter().all(|s| s & !STAGES == 0) && access.iter().all(|&a| a == NO_ACCESS || a & !ACCESSES == 0);
        if !known || !valid(sync[0], access[0]) || !valid(sync[1], access[1]) {
            return Some(Wait::FULL);
        }
        if sync.contains(&0) {
            return None;
        }
        // Pure Read-After-Read (`RAR`) global barrier: neither before nor after performs any write (and neither is `COMMON=0`).
        if super::layouts::narrow()
            && access[0] != COMMON
            && access[1] != COMMON
            && access[0] != NO_ACCESS
            && access[1] != NO_ACCESS
            && (access[0] & !PURE_READ) == 0
            && (access[1] & !PURE_READ) == 0
        {
            RAR_PRUNED.fetch_add(1, Relaxed);
            return None;
        }
        // (`ALL` stands alone.)
        let mut w = Wait { sync: sync.map(|s| if s & ALL != 0 { ALL } else { s }), access };
        // Some shaders read vertices or indices, and the dispatch that cuts parts reads their numbers.
        // They wait for writes, and another write has to wait for them. ALL covers their stages but not their accesses.
        for (s, a) in w.sync.iter_mut().zip(&mut w.access) {
            if *s & INDEX_INPUT != 0 {
                *s |= VERTEX;
            }
            if *s & INDIRECT != 0 {
                *s |= COMPUTE;
            }
            if *a & (VERTICES | NUMBERS) != 0 {
                *a |= READ;
            }
        }
        if !w.goes_together() {
            w.access = [COMMON; 2];
        }
        Some(w)
    }

    /// Projects an engine wait onto sync/access bits valid on a `D3D12_COMMAND_LIST_TYPE_COMPUTE` command list,
    /// avoiding blanket `SYNC_ALL/COMMON` stalls on async compute queues while stripping graphics-only stages.
    pub(crate) fn for_compute(self) -> Option<Wait> {
        let map_sync = |mut s: u32| -> u32 {
            if s & ALL != 0 {
                return ALL;
            }
            if s & SHADING != 0 {
                s = (s & !SHADING) | COMPUTE;
            }
            s & COMPUTE_STAGES
        };
        let sync = self.sync.map(map_sync);
        if sync[0] == 0 || sync[1] == 0 {
            return None;
        }
        let mut access = [0u32; 2];
        for i in 0..2 {
            let orig = self.access[i];
            let mapped = if orig == COMMON || orig == NO_ACCESS { orig } else { orig & COMPUTE_ACCESSES };
            access[i] = if orig != COMMON && orig != NO_ACCESS && mapped == 0 { COMMON } else { mapped };
            if !valid(sync[i], access[i]) {
                access[i] = COMMON;
            }
        }
        let mut w = Wait { sync, access };
        if !w.goes_together() {
            w.access = [COMMON; 2];
        }
        Some(w)
    }

    /// Whether Direct3D takes its accesses in a barrier for all memory.
    fn goes_together(&self) -> bool {
        let [before, after] = self.access;
        if before == COMMON || after == COMMON {
            // (Any access before has any behind it. The other way round is taken.)
            return after == COMMON && before != NO_ACCESS;
        }
        if before == NO_ACCESS || after == NO_ACCESS {
            return false;
        }
        let of_textures = (before | after) & TOGETHER.iter().fold(0, |all, l| all | l);
        TOGETHER.iter().any(|l| of_textures & !l == 0)
    }

    fn covers(&self, o: &Wait) -> bool {
        let stages = |s: u32| if s & SHADING != 0 { s | VERTEX | PIXEL | COMPUTE } else { s };
        (0..2).all(|i| {
            (self.sync[i] == ALL || stages(self.sync[i]) & stages(o.sync[i]) == stages(o.sync[i]))
                && (self.access[i] == COMMON || o.access[i] != COMMON && self.access[i] & o.access[i] == o.access[i])
        })
    }

    /// The two in one, where it asks for no pair of stages that neither does.
    fn with(&self, o: &Wait) -> Option<Wait> {
        if self.sync != o.sync {
            return None;
        }
        let either = |i: usize| if self.access[i] == COMMON || o.access[i] == COMMON { COMMON } else { self.access[i] | o.access[i] };
        let w = Wait { sync: self.sync, access: [either(0), either(1)] };
        w.goes_together().then_some(w)
    }

    fn api(&self) -> D3D12_GLOBAL_BARRIER {
        D3D12_GLOBAL_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC(self.sync[0] as i32),
            SyncAfter: D3D12_BARRIER_SYNC(self.sync[1] as i32),
            AccessBefore: D3D12_BARRIER_ACCESS(self.access[0] as i32),
            AccessAfter: D3D12_BARRIER_ACCESS(self.access[1] as i32),
        }
    }
}

/// Whether the engine's waits are given on as they are said (`LARP_PC_RENDER_EXACT_WAITS=0`: for each it is waited for everything).
pub(crate) fn exact() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_PC_RENDER_EXACT_WAITS").map_or(true, |v| v.trim() != "0"))
}

/// The waits in front of the next command.
#[derive(Default)]
pub(crate) struct Waits(Vec<Wait>);

impl Waits {
    pub(crate) fn add(&mut self, w: Wait) {
        if self.0.iter().any(|o| o.covers(&w)) {
            return;
        }
        self.0.retain(|o| !w.covers(o));
        if let Some((o, both)) = self.0.iter_mut().find_map(|o| o.with(&w).map(|both| (o, both))) {
            *o = both;
        } else if self.0.len() == MOST {
            self.all();
        } else {
            self.0.push(w);
        }
    }

    /// Widens pending waits only to a specific consumer (`TO_COPY` instead of `FULL`) when narrowing is enabled.
    pub(crate) fn for_copy(&mut self) {
        if !self.0.is_empty() {
            self.add(Wait::TO_COPY);
        }
    }

    /// For everything.
    pub(crate) fn all(&mut self) {
        self.0.clear();
        self.0.push(Wait::FULL);
    }

    pub(crate) fn none(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    pub(crate) fn api(&self) -> impl Iterator<Item = D3D12_GLOBAL_BARRIER> + '_ {
        self.0.iter().map(Wait::api)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engines_waits_are_given_on_as_they_are_said() {
        let w = |s0, s1, a0, a1| Wait::of([s0, s1], [a0, a1]);
        // Shaders wrote, shaders read.
        assert_eq!(w(COMPUTE, PIXEL, WRITTEN, READ), Some(Wait { sync: [COMPUTE, PIXEL], access: [WRITTEN, READ] }));
        // Nothing waits, or nothing is waited for.
        assert_eq!(w(0, COMPUTE, NO_ACCESS, READ), None);
        assert_eq!(w(COMPUTE, 0, WRITTEN, NO_ACCESS), None);
        // Words nobody knows: everything.
        assert_eq!(w(0x4_0000, COMPUTE, WRITTEN, READ), Some(Wait::FULL));
        assert_eq!(w(COMPUTE, PIXEL, 0x4000, READ), Some(Wait::FULL));
        // A target that shaders read is another layout: the stages stay, the accesses are any.
        assert_eq!(w(0x40, PIXEL, 0x8, READ), Some(Wait { sync: [0x40, PIXEL], access: [0, 0] }));
        assert_eq!(w(COMPUTE, PIXEL, 0, READ).unwrap().access, [0, 0]);
        // Numbers of groups, and indices, are read by shaders too.
        let numbers = w(COMPUTE, INDIRECT, WRITTEN, NUMBERS).unwrap();
        assert_eq!((numbers.sync[1], numbers.access[1]), (INDIRECT | COMPUTE, NUMBERS | READ));
        let indices = w(COMPUTE, INDEX_INPUT, WRITTEN, 0x4).unwrap();
        assert_eq!((indices.sync[1], indices.access[1]), (INDEX_INPUT | VERTEX, 0x4 | READ));
    }

    #[test]
    fn known_bits_can_still_name_an_access_outside_its_stages() {
        assert_eq!(Wait::of([COPY, PIXEL], [WRITTEN, READ]), Some(Wait::FULL));
        assert_eq!(Wait::of([COMPUTE, PIXEL], [WRITTEN, NUMBERS]), Some(Wait::FULL));
        assert_eq!(Wait::of([COMPUTE, 0], [WRITTEN, READ]), Some(Wait::FULL));
    }

    #[test]
    fn shader_reads_of_indices_and_arguments_count_on_both_sides() {
        for (stage, access, shader) in [(INDEX_INPUT, 4, VERTEX), (VERTEX, 1, VERTEX), (INDIRECT, NUMBERS, COMPUTE)] {
            let before = Wait::of([stage, COMPUTE], [access, WRITTEN]).unwrap();
            assert_eq!((before.sync[0], before.access[0]), (stage | shader, access | READ));
            let after = Wait::of([COMPUTE, ALL], [WRITTEN, access]).unwrap();
            assert_eq!((after.sync[1], after.access[1]), (ALL, access | READ));
        }
    }

    #[test]
    fn waits_of_one_place_become_few_and_none_is_lost() {
        let mut all = Waits::default();
        let one = Wait::of([COMPUTE, COMPUTE], [WRITTEN, READ]).unwrap();
        all.add(one);
        all.add(one);
        assert_eq!(all.0, [one]);
        all.add(Wait::of([COMPUTE, COMPUTE], [WRITTEN, WRITTEN]).unwrap());
        assert_eq!(all.0, [Wait { sync: [COMPUTE; 2], access: [WRITTEN, READ | WRITTEN] }]);
        // Other stages: beside it.
        all.add(Wait::of([COMPUTE, PIXEL], [WRITTEN, READ]).unwrap());
        assert_eq!(all.0.len(), 2);
        // All shaders' covers both.
        all.add(Wait::of([SHADING, SHADING], [WRITTEN, READ | WRITTEN]).unwrap());
        assert_eq!(all.0.len(), 1);
        all.add(Wait::FULL);
        assert_eq!(all.0, [Wait::FULL]);
        all.add(one);
        assert_eq!(all.0, [Wait::FULL]);
        all.clear();
        assert!(all.none());
        for i in 0..=MOST as u32 {
            all.add(Wait { sync: [1 << [2, 3, 4, 5, 6, 7, 9][i as usize], 0x400], access: [0, 0] });
        }
        assert_eq!(all.0, [Wait::FULL]);
    }

    #[test]
    fn compute_waits_strip_graphics_stages_and_preserve_compute_copy_precision() {
        // Pure compute UAV -> SRV wait stays exact on compute queues (no SYNC_ALL).
        let cs = Wait::of([COMPUTE, COMPUTE], [WRITTEN, READ]).unwrap().for_compute().unwrap();
        assert_eq!(cs, Wait { sync: [COMPUTE, COMPUTE], access: [WRITTEN, READ] });
        // ALL_SHADING maps cleanly to COMPUTE_SHADING.
        let sh = Wait::of([COMPUTE, SHADING], [WRITTEN, READ]).unwrap().for_compute().unwrap();
        assert_eq!(sh, Wait { sync: [COMPUTE, COMPUTE], access: [WRITTEN, READ] });
        // Mixed PIXEL | COMPUTE strips PIXEL cleanly.
        let mixed = Wait::of([COMPUTE, PIXEL | COMPUTE], [WRITTEN, READ]).unwrap().for_compute().unwrap();
        assert_eq!(mixed, Wait { sync: [COMPUTE, COMPUTE], access: [WRITTEN, READ] });
        // Pure graphics-only wait becomes a no-op on compute queues.
        assert_eq!(Wait::of([PIXEL, 0x40], [READ, 0x8]).unwrap().for_compute(), None);
        // Copy -> Compute stays narrow and exact.
        let cp = Wait::of([COPY, COMPUTE], [COPY_DEST, READ]).unwrap().for_compute().unwrap();
        assert_eq!(cp, Wait { sync: [COPY, COMPUTE], access: [COPY_DEST, READ] });
        // COMPUTE_DONE is valid on direct queues.
        assert!(Wait::COMPUTE_DONE.goes_together());
    }

    #[test]
    fn rar_pruning_and_home_coverage_preserve_all_write_hazards() {
        const COPY_SRC: u32 = D3D12_BARRIER_ACCESS_COPY_SOURCE.0 as u32;
        // Pure RAR (SRV -> SRV, COPY_SRC -> SRV) is a sound no-op under narrow().
        let rar = Wait::of([PIXEL, COMPUTE], [READ, READ]);
        assert_eq!(rar.is_none(), super::super::layouts::narrow());
        let rar2 = Wait::of([COPY, PIXEL], [COPY_SRC, READ]);
        assert_eq!(rar2.is_none(), super::super::layouts::narrow());
        // RAW, WAR, WAW, COPY_DEST, and COMMON(0) must NEVER be pruned!
        assert!(Wait::of([COPY, PIXEL], [COPY_DEST, READ]).is_some());
        assert!(Wait::of([COMPUTE, PIXEL], [WRITTEN, READ]).is_some());
        assert!(Wait::of([PIXEL, COMPUTE], [READ, WRITTEN]).is_some());
        assert!(Wait::of([COMPUTE, COMPUTE], [WRITTEN, WRITTEN]).is_some());
        assert!(Wait::of([COMPUTE, PIXEL], [COMMON, READ]).is_some());
        assert!(Wait::of([COMPUTE, PIXEL], [READ, COMMON]).is_some());
        // is_home_covered: true only for stages/accesses strictly inside Layout::Home::uses_narrow().
        assert!(is_home_covered([COMPUTE, PIXEL], [WRITTEN, READ], false, false));
        assert!(is_home_covered([COMPUTE, COMPUTE], [WRITTEN, READ | COPY_SRC], true, false));
        assert!(!is_home_covered([COMPUTE, PIXEL], [WRITTEN, READ], true, false), "pixel stage not covered on compute list");
        assert!(!is_home_covered([COMPUTE, PIXEL], [WRITTEN, READ], false, true), "SRV access not covered on DENY_SRV texture");
        assert!(is_home_covered([COMPUTE, COPY], [WRITTEN, COPY_DEST], false, true), "COPY_DEST covered on DENY_SRV");
        assert!(!is_home_covered([COMPUTE, PIXEL], [WRITTEN, COMMON], false, false), "COMMON(0) must stay conservative");
        assert!(!is_home_covered([COMPUTE, INDIRECT], [WRITTEN, NUMBERS], false, false), "INDIRECT_ARGUMENT not covered by Home");
    }
}
