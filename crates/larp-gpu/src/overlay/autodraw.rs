//! Draw distance that follows the title's own frame rate
//! (`PROSECCO_AUTO_DRAW=1`; off otherwise). It gives distance up quickly when
//! real frames run short and takes it back slowly, never beyond what the
//! player picked. Only the figure is decided here: `larp_hle::settings` hands
//! it to the title at its frame boundary, like a pick in F10.

use std::ffi::OsStr;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

/// Draws a frame that make it play rather than a menu or a load.
const PLAY: f64 = 1500.0;
/// The least it goes to, in percent. Objects stop at 50% in any case
/// (`scaled_default`); below that only grass and small things give way.
const FLOOR: u32 = 35;
/// Only reduce detail below this real frame rate. Recovery keeps its own margin.
const LOW: f64 = 26.0;
const HIGH: f64 = 33.0;
/// Retain the previous sub-26 response and slower recovery.
const DOWN_STEP: u32 = 10;
const UP_STEP: u32 = 5;
/// Seconds of room before a step up, at first and at most.
const WAIT: u32 = 10;
const WAIT_MOST: u32 = 80;
/// A step down this soon after one up means the step up was a mistake.
const REGRET: u32 = 20;
/// Seconds without a step down after which old mistakes are forgotten.
const FORGIVEN: u32 = 120;
/// Seconds of play after a load or a menu that say nothing yet (the world is
/// still coming in), and the seconds away from play that make it one.
const SETTLE: u32 = 20;
const AWAY: u32 = 3;

fn asked(value: Option<&OsStr>) -> bool {
    value == Some(OsStr::new("1"))
}

pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| asked(std::env::var_os("PROSECCO_AUTO_DRAW").as_deref()))
}

struct Auto {
    percent: u32,
    recent: [f64; 3],
    seen: usize,
    calm: u32,
    wait: u32,
    since_up: u32,
    since_down: u32,
    settle: u32,
    away: u32,
}

impl Auto {
    const fn new() -> Self {
        // At the player's pick until a frame rate says otherwise.
        Self { percent: u32::MAX, recent: [0.0; 3], seen: 0, calm: 0, wait: WAIT, since_up: u32::MAX, since_down: 0, settle: SETTLE, away: 0 }
    }

    /// One second with too little drawn to be play.
    fn elsewhere(&mut self) {
        self.away = self.away.saturating_add(1);
        if self.away >= AWAY {
            (self.settle, self.seen, self.calm) = (SETTLE, 0, 0);
        }
    }

    /// One second of play at `fps`, with the title capped at `cap` (0: not).
    /// The new percentage when it changes.
    fn second(&mut self, fps: f64, cap: u32, most: u32) -> Option<u32> {
        let floor = FLOOR.min(most);
        let at = self.percent.clamp(floor, most);
        self.percent = at;
        self.since_up = self.since_up.saturating_add(1);
        self.since_down = self.since_down.saturating_add(1);
        self.away = 0;
        if self.settle > 0 {
            self.settle -= 1;
            return None;
        }
        if self.since_down >= FORGIVEN {
            self.wait = WAIT;
        }
        self.recent.rotate_left(1);
        self.recent[2] = fps;
        self.seen += 1;
        // The middle one of three: a single hitch is not a slow place.
        if self.seen < self.recent.len() {
            return None;
        }
        let mut sorted = self.recent;
        sorted.sort_by(f64::total_cmp);
        let median = sorted[1];
        let (mut low, mut high) = (LOW, HIGH);
        if cap > 0 && f64::from(cap) <= HIGH {
            // A cap leaves no room to see: reaching it is room enough.
            high = f64::from(cap) - 0.7;
            low = low.min(f64::from(cap) - 2.0);
        }
        // Two slow samples shouldn't trigger a cut on a recovered frame rate.
        if median < low && fps < low {
            self.calm = 0;
            if at == floor {
                return None;
            }
            if self.since_up <= REGRET {
                self.wait = (self.wait * 2).min(WAIT_MOST);
            }
            (self.since_down, self.seen) = (0, 0);
            self.percent = at.saturating_sub(DOWN_STEP).max(floor);
            return Some(self.percent);
        }
        self.calm = if median >= high { self.calm + 1 } else { 0 };
        if self.calm < self.wait || at == most {
            return None;
        }
        (self.calm, self.since_up, self.seen) = (0, 0, 0);
        self.percent = (at + UP_STEP).min(most);
        Some(self.percent)
    }
}

static AUTO: Mutex<Auto> = Mutex::new(Auto::new());
/// The player's pick in percent, the most it may go to.
static MOST: AtomicU32 = AtomicU32::new(100);
/// What it decided, and what the title was last given.
static WANTED: AtomicU32 = AtomicU32::new(u32::MAX);
static GIVEN: AtomicU32 = AtomicU32::new(u32::MAX);

/// From the frame line, about once a second.
pub(crate) fn second(fps: f64, draws: f64, cap: u32) {
    if !on() || !fps.is_finite() {
        return;
    }
    let most = MOST.load(Relaxed);
    let mut auto = AUTO.lock().unwrap_or_else(|e| e.into_inner());
    if draws < PLAY {
        auto.elsewhere();
        return;
    }
    if let Some(percent) = auto.second(fps, cap, most) {
        WANTED.store(percent, Relaxed);
        tracing::info!(percent, most, fps = format_args!("{fps:.1}"), draws = draws as u64, "AUTO_DRAW");
    }
}

fn limited(own: Option<f64>, wanted: u32) -> f64 {
    let own = own.unwrap_or(1.0);
    if wanted == u32::MAX { own } else { own.min(f64::from(wanted) / 100.0) }
}

/// The draw distance to give the title for the player's pick `own`.
pub fn scale(own: Option<f64>) -> Option<f64> {
    if !on() {
        return own;
    }
    MOST.store((own.unwrap_or(1.0) * 100.0).round().max(1.0) as u32, Relaxed);
    Some(limited(own, WANTED.load(Relaxed)))
}

/// The percentage decided since the title was last given one.
pub fn due() -> Option<u32> {
    let wanted = WANTED.load(Relaxed);
    (on() && wanted != GIVEN.load(Relaxed)).then_some(wanted)
}

pub fn given(percent: u32) {
    GIVEN.store(percent, Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Past the first seconds of play.
    fn settled() -> Auto {
        Auto { settle: 0, ..Auto::new() }
    }

    fn run(auto: &mut Auto, fps: f64, seconds: u32, most: u32) -> Vec<u32> {
        (0..seconds).filter_map(|_| auto.second(fps, 60, most)).collect()
    }

    #[test]
    fn only_the_exact_switch_turns_it_on() {
        for off in [None, Some(""), Some("0"), Some("true"), Some("1 ")] {
            assert!(!asked(off.map(OsStr::new)));
        }
        assert!(asked(Some(OsStr::new("1"))));
    }

    #[test]
    fn only_below_26_even_with_frame_caps() {
        for cap in [0, 30, 60] {
            for fps in [26.0, 26.01, 28.0, 29.99] {
                let mut auto = settled();
                for _ in 0..60 {
                    assert_eq!(auto.second(fps, cap, 70), None);
                }
                assert_eq!(auto.percent, 70);
                assert_eq!(auto.second(25.99, cap, 70), None);
                assert_eq!(auto.second(25.99, cap, 70), Some(60));
            }
        }
    }

    #[test]
    fn do_not_cut_detail_on_recovery_or_at_a_low_cap() {
        let mut auto = settled();
        assert!(run(&mut auto, 23.0, 2, 70).is_empty());
        assert!(run(&mut auto, 26.0, 6, 70).is_empty());
        for _ in 0..60 {
            assert_eq!(auto.second(24.0, 24, 70), None);
        }
        assert_eq!(auto.percent, 70);
    }

    #[test]
    fn a_slow_place_gives_distance_up_to_the_floor_and_no_further() {
        let mut auto = settled();
        assert_eq!(run(&mut auto, 20.0, 60, 70), [60, 50, 40, 35]);
        // A pick under the floor is the player's.
        let mut auto = settled();
        assert!(run(&mut auto, 20.0, 60, 30).is_empty());
        assert_eq!(auto.percent, 30);
    }

    #[test]
    fn one_hitch_changes_nothing() {
        let mut auto = settled();
        for second in 0..300 {
            let fps = if second % 5 == 0 { 9.0 } else { 31.0 };
            assert_eq!(auto.second(fps, 60, 70), None);
        }
    }

    #[test]
    fn room_brings_it_back_slowly_to_the_pick_and_never_past_it() {
        let mut auto = settled();
        run(&mut auto, 20.0, 30, 60);
        assert_eq!(auto.percent, 35);
        assert!(run(&mut auto, 40.0, 9, 60).is_empty());
        assert_eq!(run(&mut auto, 40.0, 120, 60), [40, 45, 50, 55, 60]);
        // Between the two marks it stays where it is.
        let mut auto = settled();
        run(&mut auto, 20.0, 30, 60);
        assert!(run(&mut auto, 31.5, 600, 60).is_empty());
    }

    #[test]
    fn a_step_up_that_cost_too_much_is_tried_less_and_less() {
        let mut auto = settled();
        run(&mut auto, 20.0, 30, 60);
        let mut ups = Vec::new();
        for second in 0..400u32 {
            // Only the floor holds the frame rate here.
            let fps = if auto.percent > 35 { 25.0 } else { 35.0 };
            if let Some(percent) = auto.second(fps, 60, 60) && percent > 35 {
                ups.push(second);
            }
        }
        assert!(ups.windows(3).all(|w| w[2] - w[1] >= w[1] - w[0]), "{ups:?}");
        assert!(ups.len() <= 9, "{ups:?}");
    }

    #[test]
    fn a_cap_at_thirty_still_lets_it_come_back() {
        let mut auto = settled();
        for _ in 0..30 {
            auto.second(20.0, 30, 60);
        }
        let back: Vec<u32> = (0..200).filter_map(|_| auto.second(29.8, 30, 60)).collect();
        assert_eq!(back, [40, 45, 50, 55, 60]);
    }

    #[test]
    fn a_load_or_a_menu_is_not_a_slow_place() {
        // As in the first seconds of a session: slow until the city is in.
        let mut auto = Auto::new();
        assert!(run(&mut auto, 18.0, SETTLE, 60).is_empty());
        assert!(run(&mut auto, 31.0, 300, 60).is_empty());
        for (away, steps) in [(1, true), (AWAY, false)] {
            let mut auto = settled();
            run(&mut auto, 31.0, 10, 60);
            (0..away).for_each(|_| auto.elsewhere());
            assert_eq!(!run(&mut auto, 18.0, SETTLE, 60).is_empty(), steps, "{away}");
        }
    }

    #[test]
    fn it_only_ever_lowers_the_pick() {
        assert_eq!(limited(Some(0.6), u32::MAX), 0.6);
        assert_eq!(limited(None, u32::MAX), 1.0);
        assert_eq!(limited(Some(0.6), 45), 0.45);
        assert_eq!(limited(Some(0.4), 45), 0.4);
    }
}
