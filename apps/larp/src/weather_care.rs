//! Weather care: a repair after loading a save and the F10 reset button.
//! `weather.rs` takes one [`Seen`] on the title's weather thread after its
//! update and does what [`Care::tick`] answers. Neither picks a weather: they
//! only let go of what stops the title's own cycle. Between loads and presses
//! nothing is looked at.

use std::time::{Duration, Instant};

/// Free roam lasts this long after a load before the repair looks.
const SETTLE: Duration = Duration::from_secs(10);
/// A second press within this time resets although the mission flag is on.
const SECOND_PRESS: Duration = Duration::from_secs(30);

/// The title's weather state after one update.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Seen {
    /// The title's own mission flag.
    pub flag: bool,
    /// Whether the mission script runs; `None` when the scripts can't be read.
    pub script: Option<bool>,
    pub presets: u32,
    pub clock_running: bool,
    /// Season set and season in it, and the story's least rank (`-1`: none).
    pub cycle: u32,
    pub season: u32,
    pub story_rank: i32,
    pub lock: i32,
    pub story_lock: bool,
    pub frozen: bool,
    pub forced: i32,
    pub overtime: i32,
    pub releasing: bool,
    pub scripted_change: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    FreeRoam,
    /// The flag says mission, but no mission script runs.
    Doubtful,
    Mission,
}

impl Seen {
    pub fn place(&self) -> Place {
        match (self.flag, self.script) {
            _ if self.presets > 0 || self.script == Some(true) => Place::Mission,
            (true, Some(false)) => Place::Doubtful,
            (true, _) => Place::Mission,
            (false, _) => Place::FreeRoam,
        }
    }

    fn held(&self) -> bool {
        self.lock >= 0 || self.frozen || self.forced >= 0
    }

    fn changing(&self) -> bool {
        // Frozen, the title does not move a scripted change on: it would never end.
        self.releasing || (self.scripted_change && !self.frozen) || self.overtime >= 0
    }

    fn behind(&self) -> bool {
        self.cycle < 4 && self.story_rank > (self.cycle * 2 + self.season) as i32
    }

    /// What keeps the title's cycle from moving on, for the log.
    fn blockers(&self) -> String {
        let mut out = Vec::new();
        match self.place() {
            Place::FreeRoam => {}
            Place::Doubtful => out.push("mission flag on, no mission script".to_owned()),
            Place::Mission if self.presets > 0 => out.push(format!("scene weather ({})", self.presets)),
            Place::Mission => out.push("mission".to_owned()),
        }
        if self.lock >= 0 {
            out.push(format!("locked to #{}{}", self.lock, if self.story_lock { " (story weather)" } else { "" }));
        }
        if self.frozen {
            out.push("frozen".to_owned());
        }
        if self.forced >= 0 {
            out.push(format!("forced to #{}", self.forced));
        }
        if self.releasing {
            out.push("lock being released".to_owned());
        } else if self.overtime >= 0 {
            out.push(format!("timed change to #{}", self.overtime));
        }
        if self.scripted_change {
            out.push("scripted change".to_owned());
        }
        if self.cycle >= 4 {
            out.push("special season".to_owned());
        }
        if self.behind() {
            out.push(format!("season behind the story (rank {})", self.story_rank));
        }
        if out.is_empty() { "nothing".to_owned() } else { out.join(", ") }
    }

}

/// What the weather thread must do now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Do {
    /// Let go of the lock, freeze and forced type.
    pub release: Option<&'static str>,
    /// Move the season up to the story's rank.
    pub season: Option<i32>,
}

/// What the button did, for the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    Released,
    NothingHeld,
    Changing,
    Mission,
    PressAgain,
}

#[derive(Debug, Default)]
pub(crate) struct Care {
    /// A load waits for its repair.
    pending: bool,
    settled: Duration,
    doubt_logged: bool,
    asked_at: Option<Instant>,
}

impl Care {
    pub const fn new() -> Self {
        Self {
            pending: false,
            settled: Duration::ZERO,
            doubt_logged: false,
            asked_at: None,
        }
    }

    /// A load still waits for its repair.
    pub fn waiting(&self) -> bool {
        self.pending
    }

    pub fn loaded(&mut self) {
        self.pending = true;
        self.settled = Duration::ZERO;
        self.doubt_logged = false;
        self.asked_at = None;
    }

    /// One look at the weather, `elapsed` after the one before.
    pub fn tick(
        &mut self,
        seen: &Seen,
        pressed: bool,
        now: Instant,
        elapsed: Duration,
        mut say: impl FnMut(String),
    ) -> (Do, Option<Answer>) {
        if pressed {
            let (act, answer) = self.press(seen, now);
            say(format!("reset button: {answer:?}, in the way: {}", seen.blockers()));
            return (act, Some(answer));
        }
        if self.pending {
            return (self.repair(seen, elapsed, &mut say), None);
        }
        (Do::default(), None)
    }

    fn fix(seen: &Seen, why: &'static str) -> Do {
        Do {
            release: seen.held().then_some(why),
            season: seen.behind().then_some(seen.story_rank),
        }
    }

    fn press(&mut self, seen: &Seen, now: Instant) -> (Do, Answer) {
        let again = self.asked_at.take().is_some_and(|t| now.saturating_duration_since(t) <= SECOND_PRESS);
        // Without the scripts to go by, a press alone does not prove free roam.
        let doubtful = seen.place() == Place::Doubtful || seen.script.is_none();
        match seen.place() {
            Place::Mission => return (Do::default(), Answer::Mission),
            _ if doubtful && !again => {
                self.asked_at = Some(now);
                return (Do::default(), Answer::PressAgain);
            }
            _ => {}
        }
        if seen.changing() {
            return (Do::default(), Answer::Changing);
        }
        let act = Self::fix(seen, "Reset weather button");
        let answer = if act == Do::default() { Answer::NothingHeld } else { Answer::Released };
        (act, answer)
    }

    fn repair(&mut self, seen: &Seen, elapsed: Duration, say: &mut impl FnMut(String)) -> Do {
        let place = seen.place();
        // A mission flag is never overruled here, whatever the scripts say. The
        // button's second press is for one that is left over.
        if place == Place::Doubtful && !self.doubt_logged {
            self.doubt_logged = true;
            say("after load: the game reports a mission but no mission script runs; no repair while it does".into());
        }
        if place != Place::FreeRoam || !seen.clock_running || seen.changing() {
            return Do::default();
        }
        self.settled += elapsed;
        if self.settled < SETTLE {
            return Do::default();
        }
        self.pending = false;
        if seen.story_lock || seen.cycle >= 4 {
            say(format!("after load: left alone, the story holds this weather ({})", seen.blockers()));
            return Do::default();
        }
        let act = Self::fix(seen, "repair after load");
        if act == Do::default() {
            say("after load: nothing to repair".into());
        } else {
            say(format!("after load: repairing, in the way: {}", seen.blockers()));
        }
        act
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    const SEC: Duration = Duration::from_secs(1);

    fn calm() -> Seen {
        Seen {
            flag: false,
            script: Some(false),
            presets: 0,
            clock_running: true,
            cycle: 1,
            season: 0,
            story_rank: 2,
            lock: -1,
            story_lock: false,
            frozen: false,
            forced: -1,
            overtime: -1,
            releasing: false,
            scripted_change: false,
        }
    }

    /// Runs `secs` one-second ticks and returns the first action with its time.
    fn run(care: &mut Care, seen: Seen, secs: u32) -> Option<(u32, Do)> {
        let now = Instant::now();
        (1..=secs).find_map(|i| {
            let (act, _) = care.tick(&seen, false, now + SEC * i, SEC, |_| {});
            (act != Do::default()).then_some((i, act))
        })
    }

    fn loaded() -> Care {
        let mut care = Care::new();
        care.loaded();
        care
    }

    #[test]
    fn a_leftover_lock_goes_ten_seconds_into_free_roam_and_only_once_a_load() {
        for held in [
            Seen { lock: 5, ..calm() },
            Seen { frozen: true, ..calm() },
            Seen { forced: 7, ..calm() },
        ] {
            let mut care = loaded();
            let (at, act) = run(&mut care, held, 60).unwrap();
            assert_eq!((at, act.release, act.season), (10, Some("repair after load"), None));
            assert_eq!(run(&mut care, held, 600), None);
            care.loaded();
            assert!(run(&mut care, held, 60).is_some());
        }
        // Nothing was loaded: nothing to repair.
        assert_eq!(run(&mut Care::new(), Seen { frozen: true, ..calm() }, 600), None);
    }

    #[test]
    fn a_season_behind_the_story_is_moved_up_and_a_later_one_is_kept() {
        let act = run(&mut loaded(), Seen { story_rank: 6, ..calm() }, 60).unwrap().1;
        assert_eq!(act, Do { release: None, season: Some(6) });
        assert_eq!(run(&mut loaded(), Seen { story_rank: 1, ..calm() }, 60), None);
        assert_eq!(run(&mut loaded(), Seen { story_rank: 6, cycle: 4, ..calm() }, 60), None);
    }

    #[test]
    fn missions_scenes_stopped_clocks_and_running_changes_are_waited_for() {
        let held = Seen { lock: 5, ..calm() };
        for busy in [
            Seen { flag: true, script: Some(true), ..held },
            // A mission script counts even when the flag is off.
            Seen { script: Some(true), ..held },
            // The scripts can't be read: the flag is believed.
            Seen { flag: true, script: None, ..held },
            Seen { presets: 1, ..held },
            Seen { clock_running: false, ..held },
            Seen { releasing: true, ..held },
            Seen { scripted_change: true, ..held },
            Seen { overtime: 9, ..held },
        ] {
            let mut care = loaded();
            assert_eq!(run(&mut care, busy, 1_000), None, "{busy:?}");
            assert!(run(&mut care, held, 60).is_some());
        }
        // A frozen scripted change never ends by itself.
        assert!(run(&mut loaded(), Seen { scripted_change: true, frozen: true, ..calm() }, 60).is_some());
    }

    #[test]
    fn story_weather_is_left_alone_after_a_load() {
        for story in [
            Seen { lock: 42, story_lock: true, ..calm() },
            Seen { forced: 42, story_lock: true, ..calm() },
            Seen { cycle: 4, lock: 5, ..calm() },
            Seen { cycle: 5, frozen: true, ..calm() },
        ] {
            assert_eq!(run(&mut loaded(), story, 1_000), None, "{story:?}");
        }
    }

    #[test]
    fn a_mission_flag_without_its_script_is_logged_once_and_never_overruled() {
        let stuck = Seen { flag: true, lock: 5, ..calm() };
        let mut lines = Vec::new();
        let mut care = loaded();
        let now = Instant::now();
        for i in 1..=3_000 {
            assert_eq!(care.tick(&stuck, false, now + SEC * i, SEC, |s| lines.push(s)).0, Do::default());
        }
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("no mission script"));
        // Once the flag clears, the load still gets its repair.
        assert_eq!(run(&mut care, Seen { lock: 5, ..calm() }, 60).unwrap().0, 10);
    }

    #[test]
    fn the_button_resets_in_free_roam_only() {
        let press = |care: &mut Care, seen: Seen, now: Instant| care.tick(&seen, true, now, SEC, |_| {});
        let now = Instant::now();
        let mut care = Care::new();
        let held = Seen { lock: 42, story_lock: true, ..calm() };
        let (act, answer) = press(&mut care, held, now);
        assert_eq!((act.release, answer), (Some("Reset weather button"), Some(Answer::Released)));
        assert_eq!(press(&mut care, calm(), now), (Do::default(), Some(Answer::NothingHeld)));
        assert_eq!(
            press(&mut care, Seen { flag: true, script: Some(true), ..held }, now),
            (Do::default(), Some(Answer::Mission))
        );
        assert_eq!(press(&mut care, Seen { presets: 1, ..held }, now), (Do::default(), Some(Answer::Mission)));
        assert_eq!(press(&mut care, Seen { releasing: true, ..held }, now), (Do::default(), Some(Answer::Changing)));
        // In doubt it takes a second press soon after the first.
        let doubt = Seen { flag: true, ..held };
        assert_eq!(press(&mut care, doubt, now).1, Some(Answer::PressAgain));
        assert_eq!(press(&mut care, doubt, now + SEC * 31).1, Some(Answer::PressAgain));
        assert_eq!(press(&mut care, doubt, now + SEC * 40).1, Some(Answer::Released));
        assert_eq!(press(&mut care, doubt, now + SEC * 41).1, Some(Answer::PressAgain));
        // So it does when the scripts can't be read.
        let mut care = Care::new();
        let blind = Seen { script: None, ..held };
        assert_eq!(press(&mut care, blind, now).1, Some(Answer::PressAgain));
        assert_eq!(press(&mut care, blind, now + SEC).1, Some(Answer::Released));
    }

    #[test]
    fn the_blockers_name_what_is_in_the_way() {
        assert_eq!(calm().blockers(), "nothing");
        let all = Seen {
            flag: true,
            lock: 42,
            story_lock: true,
            frozen: true,
            forced: 3,
            overtime: 4,
            scripted_change: true,
            story_rank: 6,
            ..calm()
        };
        assert_eq!(
            all.blockers(),
            "mission flag on, no mission script, locked to #42 (story weather), frozen, forced to #3, \
             timed change to #4, scripted change, season behind the story (rank 6)"
        );
    }

}
