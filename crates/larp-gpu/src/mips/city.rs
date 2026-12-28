//! What Prosecco's memory work picks on top of the base engine, and whether the
//! last few frames ran slow.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Choices {
    /// The tightest gap for a piece of geometry, not the first that fits.
    pub(crate) best_gap: bool,
    /// A copy goes where it fits exactly before a larger hole is cut.
    pub(crate) exact_copy: bool,
    /// An empty geometry heap goes back sooner while the card is over budget.
    pub(crate) spare: bool,
}

fn selected(mut enabled: impl FnMut(&str) -> bool) -> Choices {
    Choices {
        best_gap: enabled("LARP_CITY_BEST_GAP"),
        exact_copy: enabled("LARP_CITY_EXACT_COPY"),
        spare: enabled("LARP_CITY_TRIM_SPARE"),
    }
}

pub(crate) fn choices() -> Choices {
    static MODES: OnceLock<Choices> = OnceLock::new();
    *MODES.get_or_init(|| selected(|key| std::env::var(key).as_deref() == Ok("1")))
}

/// The last eight frames, one bit each: longer than a 24th of a second.
static LATE: AtomicU8 = AtomicU8::new(0);

/// Six of the last eight frames were slow: background work steps back.
pub(super) fn slow_frames() -> bool {
    LATE.load(Relaxed).count_ones() >= 6
}

/// At each presented frame, `us` after the one before.
pub(crate) fn presented(us: u32) {
    LATE.store((LATE.load(Relaxed) << 1) | u8::from(us > 41_666), Relaxed);
    crate::vice::tick(us);
}

#[test]
fn city52_independent_choices() {
    let names = ["LARP_CITY_BEST_GAP", "LARP_CITY_EXACT_COPY", "LARP_CITY_TRIM_SPARE"];
    assert_eq!(selected(|_| false), Choices::default());
    for mask in 0..8 {
        let e = selected(|key| mask & (1 << names.iter().position(|&n| n == key).unwrap()) != 0);
        assert_eq!([e.best_gap, e.exact_copy, e.spare], [1, 2, 4].map(|bit| mask & bit != 0));
    }
}
