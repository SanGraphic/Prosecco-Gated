//! The second list of tiles for the reflections keeps buffers of its own.
//!
//! The engine makes its reflections' pictures and buffers anew whenever a quality changes, each from the object its slot holds (+0x1eea9e0). Light
//! gathered at the screen's size (the finest quality) needs only one of the two lists of tiles, and the second one's slots get the first one's
//! buffers and views (+0x1eece61). At the next lower quality the engine made the second list from what its slots held, which was the first one's: both
//! lists in one buffer, or the first one's given up under it, and reflections broke into squares until the next start. So before the engine makes
//! them, the second list gets back what it had of its own.
//!
//! Ported from VODKA 0.9.0 (`apps/larp/src/hooks.rs`, `reflection_tiles`), found and made there by man4red; GPL-3.0-or-later.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering::*};

use larp_game::hooks::ReflectionTiles;

type Slots = [AtomicUsize; ReflectionTiles::KINDS];

/// Default-ON kill-switch (`LARP_REFLECTION_TILES=0` disables).
pub(super) fn enabled() -> bool {
    !std::env::var("LARP_REFLECTION_TILES")
        .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

/// The engine's function that makes them.
static SETUP: AtomicUsize = AtomicUsize::new(0);
/// Where the slots are: of the first list and of the second, buffers and then views.
static AT: OnceLock<[(usize, usize); 2]> = OnceLock::new();
/// What the second list has of its own while its slots hold what is the first one's.
static OWN: [Slots; 2] = [const { [const { AtomicUsize::new(0) }; ReflectionTiles::KINDS] }; 2];

/// The reset and destroy callbacks run on the title's render reset thread.
/// Invalidate earlier snapshots if either callback is entered recursively.
static GENERATION: AtomicUsize = AtomicUsize::new(0);

type Lists = [(&'static Slots, &'static Slots, &'static Slots); 2];

fn restore(first: &Slots, second: &Slots, own: &Slots) -> usize {
    let mut restored = 0;
    for ((a, b), slot) in first.iter().zip(second).zip(own) {
        let cached = slot.swap(0, Relaxed);
        let object = b.load(Relaxed);
        if object != 0 && object == a.load(Relaxed) {
            b.store(cached, Relaxed);
            restored += 1;
        }
    }
    restored
}

/// Restore independent slots before setup and park those replaced by aliases.
fn with_own(lists: &[(&Slots, &Slots, &Slots)], generation: &AtomicUsize, setup: impl FnOnce()) -> usize {
    let previous = generation.fetch_add(1, Relaxed);
    let current = previous.wrapping_add(1);
    let each = || lists.iter().flat_map(|&(first, second, own)| first.iter().zip(second).zip(own));
    let shares = |a: &AtomicUsize, b: &AtomicUsize| {
        let object = b.load(Relaxed);
        object != 0 && object == a.load(Relaxed)
    };
    let shared = lists.iter().map(|&(a, b, own)| restore(a, b, own)).sum();
    let before: Vec<usize> = each().map(|((_, b), _)| b.load(Relaxed)).collect();
    setup();
    if generation.load(Relaxed) != current {
        return shared;
    }
    for (((a, b), own), before) in each().zip(before) {
        if before != 0 && shares(a, b) {
            own.store(before, Relaxed);
        }
    }
    shared
}

extern "system" fn made(reset: usize) {
    // SAFETY: the function whose place this took, with its own argument.
    let engines: extern "system" fn(usize) = unsafe { std::mem::transmute(SETUP.load(Acquire)) };
    // Keep the previous reset callback before calling the title.
    super::ultra::prepare_sr_reset();
    let Some(lists) = active_lists() else { return engines(reset) };
    let shared = with_own(&lists, &GENERATION, || engines(reset));
    if shared != 0 {
        tracing::info!(shared, "V7.1.4: restored independent reflection tiles");
    }
}

fn active_lists() -> Option<Lists> {
    let at = AT.get()?;
    // SAFETY: pointers of the engine's own data, `KINDS` side by side, which only this function of its writes, on the thread that is here.
    let slots = |address: usize| unsafe { &*(address as *const Slots) };
    Some([0, 1].map(|i| (slots(at[i].0), slots(at[i].1), &OWN[i])))
}

/// Invalidate in-flight snapshots before the title can release the pointers.
fn before_destroy(lists: &[(&Slots, &Slots, &Slots)], generation: &AtomicUsize) {
    generation.fetch_add(1, Relaxed);
    for &(first, second, own) in lists {
        restore(first, second, own);
    }
}

pub(super) fn prepare_destroy() {
    if let Some(lists) = active_lists() {
        before_destroy(&lists, &GENERATION);
    }
}

/// # Safety
/// See [`super::install`].
pub(super) unsafe fn install(base: usize) -> bool {
    const WHAT: &str = "the reflections' lists of tiles";
    let Some(tiles) = super::places().ok().and_then(|h| h.reflection_tiles.as_ref()) else {
        return false;
    };
    if !super::image::matches(base, tiles.setup.rva, tiles.setup.entry) {
        return false;
    }
    // SAFETY: the title has not started, and the matched entry takes one pointer.
    match unsafe { super::before(base, &tiles.setup, made as *const () as usize, &SETUP, WHAT) } {
        Ok(()) => {
            let _ = AT.set(tiles.slots.map(|(first, second)| (base + first, base + second)));
            tracing::info!("V7.1.4: independent reflection tile reset active");
            true
        }
        Err(e) => {
            tracing::warn!("{e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slots() -> Slots {
        [const { AtomicUsize::new(0) }; ReflectionTiles::KINDS]
    }

    fn values(of: &Slots) -> [usize; ReflectionTiles::KINDS] {
        of.each_ref().map(|v| v.load(Relaxed))
    }

    /// The engine's: each list from the object in its slot or a new one; at the screen's size the second slots get what the first ones have.
    fn engine(first: &Slots, second: &Slots, full: bool, next: &AtomicUsize) {
        for (a, b) in first.iter().zip(second) {
            for slot in [a, b] {
                if slot.load(Relaxed) == 0 && !(full && std::ptr::eq(slot, b)) {
                    slot.store(next.fetch_add(0x10, Relaxed), Relaxed);
                }
            }
            if full {
                b.store(a.load(Relaxed), Relaxed);
            }
        }
    }

    #[test]
    fn the_second_list_keeps_its_own_over_a_quality_that_needs_one() {
        let (first, second, own, next) = (slots(), slots(), slots(), AtomicUsize::new(0x100));
        let generation = AtomicUsize::new(0);
        let run = |full| with_own(&[(&first, &second, &own)], &generation, || engine(&first, &second, full, &next));
        assert_eq!(run(false), 0);
        let (a, b) = (values(&first), values(&second));
        assert!(a.iter().all(|v| !b.contains(v)));
        for _ in 0..3 {
            assert_eq!(run(true), 0);
            assert_eq!((values(&second), values(&own)), (a, b));
            // Once more at the same quality.
            assert_eq!(run(true), 3);
            assert_eq!((values(&second), values(&own)), (a, b));
            assert_eq!(run(false), 3);
            assert_eq!((values(&first), values(&second), values(&own)), (a, b, [0; 3]));
        }
        // None was made or lost on the way.
        assert_eq!(next.load(Relaxed), 0x100 + 6 * 0x10);
    }

    #[test]
    fn a_start_at_the_finest_quality_gets_a_second_list_after_it() {
        let (first, second, own, next) = (slots(), slots(), slots(), AtomicUsize::new(0x100));
        let generation = AtomicUsize::new(0);
        let run = |full| with_own(&[(&first, &second, &own)], &generation, || engine(&first, &second, full, &next));
        assert_eq!(run(true), 0);
        assert_eq!(run(false), 3);
        assert!(values(&first).iter().zip(values(&second)).all(|(a, b)| *a != b));
    }

    #[test]
    fn nested_destroy_invalidates_the_outer_snapshot() {
        let (first, second, own, next) = (slots(), slots(), slots(), AtomicUsize::new(0x100));
        let generation = AtomicUsize::new(0);
        let lists = [(&first, &second, &own)];
        engine(&first, &second, false, &next);
        let released = values(&second);
        with_own(&lists, &generation, || engine(&first, &second, true, &next));
        with_own(&lists, &generation, || {
            before_destroy(&lists, &generation);
            assert_eq!(values(&second), released);
            for slot in first.iter().chain(&second) {
                slot.store(0, Relaxed);
            }
            engine(&first, &second, true, &next);
        });
        assert_eq!(values(&own), [0; 3]);
        with_own(&lists, &generation, || engine(&first, &second, false, &next));
        assert!(values(&second).iter().all(|ptr| *ptr != 0 && !released.contains(ptr)));
    }

    #[test]
    fn outer_reset_cannot_replace_nested_reset_ownership() {
        let (first, second, own, next) = (slots(), slots(), slots(), AtomicUsize::new(0x100));
        let generation = AtomicUsize::new(0);
        let lists = [(&first, &second, &own)];
        engine(&first, &second, false, &next);
        let replaced = values(&second);
        let mut newest = [0; 3];
        with_own(&lists, &generation, || {
            for slot in &second {
                slot.store(0, Relaxed);
            }
            engine(&first, &second, false, &next);
            newest = values(&second);
            with_own(&lists, &generation, || engine(&first, &second, true, &next));
        });
        assert_ne!(newest, replaced);
        assert_eq!(values(&own), newest);
        with_own(&lists, &generation, || engine(&first, &second, false, &next));
        assert_eq!(values(&second), newest);
    }

    #[test]
    fn replacement_without_an_alias_expires_the_cache() {
        let (first, second, own) = (slots(), slots(), slots());
        first[0].store(0x100, Relaxed);
        second[0].store(0x300, Relaxed);
        own[0].store(0x200, Relaxed);

        assert_eq!(restore(&first, &second, &own), 0);
        assert_eq!(second[0].load(Relaxed), 0x300);
        assert_eq!(own[0].load(Relaxed), 0);
    }

    #[test]
    fn the_slots_lie_apart() {
        let tiles = super::super::places().unwrap().reflection_tiles.as_ref().expect("this build's");
        let mut all = tiles.slots.map(|(a, b)| [a, b]).concat();
        all.sort_unstable();
        assert!(all.iter().all(|at| at % 8 == 0));
        assert!(all.windows(2).all(|w| w[1] - w[0] >= ReflectionTiles::KINDS * 8));
    }
}
