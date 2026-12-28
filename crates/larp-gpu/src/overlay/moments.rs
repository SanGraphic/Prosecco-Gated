//! F2 keeps a moment: the last minute's pace and what the card was doing,
//! one line in `moments.jsonl` beside `settings.ini`. A card then takes one
//! number key, so the player can say what they saw without leaving the game.
//! The file never leaves the PC by itself; the launcher's report offers it.

use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use prosecco_hud::Notice;
use serde_json::{Value, json};

/// What the number keys 1 to 4 say, in the card's order.
pub const TAGS: [&str; 4] = ["Stutter", "Blurry", "Flashing", "Looks wrong"];
/// How long the card waits for a number.
const OPEN: Duration = Duration::from_secs(8);
/// How long it stays once it has one.
const THANKS: Duration = Duration::from_secs(2);
const SECONDS: usize = 60;

/// Whole seconds of the title's frames, whether or not F9 shows.
struct Pace {
    /// (frames, slowest frame in ms), oldest first.
    seconds: VecDeque<(u32, f32)>,
    frames: u32,
    slowest: f32,
    sum: f32,
    last: Option<Instant>,
}

impl Pace {
    const fn new() -> Self {
        Self { seconds: VecDeque::new(), frames: 0, slowest: 0.0, sum: 0.0, last: None }
    }

    fn frame(&mut self, now: Instant) {
        let Some(last) = self.last.replace(now) else { return };
        let ms = now.duration_since(last).as_secs_f32() * 1000.0;
        self.frames += 1;
        self.slowest = self.slowest.max(ms);
        self.sum += ms;
        if self.sum >= 1000.0 {
            // A freeze of several seconds counts as one slow second, with
            // its real length.
            if self.seconds.len() == SECONDS {
                self.seconds.pop_front();
            }
            self.seconds.push_back((self.frames, self.slowest));
            (self.frames, self.slowest, self.sum) = (0, 0.0, 0.0);
        }
    }

    fn report(&self) -> Value {
        json!({
            "fps": self.seconds.iter().map(|s| s.0).collect::<Vec<_>>(),
            "slowest_ms": self.seconds.iter().map(|s| (s.1 * 10.0).round() as f64 / 10.0).collect::<Vec<_>>(),
        })
    }
}

/// The card on screen.
struct Card {
    number: u32,
    until: Instant,
    chosen: Option<usize>,
}

impl Card {
    fn notice(&self, now: Instant) -> Notice {
        let left = self.until.saturating_duration_since(now);
        Notice::Moment {
            number: self.number,
            seconds_left: left.as_millis().div_ceil(1000) as u32,
            tags: TAGS.map(String::from).into(),
            chosen: self.chosen,
        }
    }
}

static PACE: Mutex<Pace> = Mutex::new(Pace::new());
static CARD: Mutex<Option<Card>> = Mutex::new(None);
static FILE: Mutex<Option<PathBuf>> = Mutex::new(None);
static KEPT: AtomicU32 = AtomicU32::new(0);

fn lock<T>(of: &'static Mutex<T>) -> MutexGuard<'static, T> {
    of.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where moments go: the folder of `settings.ini`.
pub fn set_folder(settings: &std::path::Path) {
    *lock(&FILE) = settings.parent().map(|dir| dir.join("moments.jsonl"));
}

/// One of the title's frames reached the host's present.
pub(crate) fn frame() {
    lock(&PACE).frame(Instant::now());
}

/// F2 went down. A second press while the card shows keeps another moment.
pub fn mark() {
    let now = Instant::now();
    let number = KEPT.fetch_add(1, Ordering::Relaxed) + 1;
    let card = Card { number, until: now + OPEN, chosen: None };
    super::show_moment(card.notice(now));
    let running = lock(&CARD).replace(card).is_some();
    let pace = lock(&PACE).report();
    let at = clock();
    // The card's figures take system queries and the file a disk: neither
    // belongs on the thread that reads the player's keys.
    let spawned = std::thread::Builder::new().name("moments".into()).spawn(move || {
        append(&line(number, at, pace));
        if !running {
            tick();
        }
    });
    if let Err(error) = spawned {
        tracing::warn!(%error, "moment not kept");
        *lock(&CARD) = None;
        super::hide_moment();
    }
}

/// A number key went down. Whether the card took it; the title gets it
/// otherwise.
pub fn tag(index: usize) -> bool {
    let now = Instant::now();
    let number = {
        let mut held = lock(&CARD);
        let Some(card) = held.as_mut().filter(|c| c.until > now && c.chosen.is_none()) else { return false };
        if index >= TAGS.len() {
            return false;
        }
        card.chosen = Some(index);
        card.until = now + THANKS;
        super::show_moment(card.notice(now));
        card.number
    };
    let at = clock();
    let _ = std::thread::Builder::new().name("moment-tag".into()).spawn(move || {
        append(&json!({ "moment": number, "run": std::process::id(), "at": at, "tag": TAGS[index] }));
    });
    true
}

/// Whether a number key would be taken now.
pub fn listening() -> bool {
    lock(&CARD).as_ref().is_some_and(|c| c.chosen.is_none() && c.until > Instant::now())
}

/// Counts the card down and takes it away.
fn tick() {
    loop {
        std::thread::sleep(Duration::from_millis(250));
        let now = Instant::now();
        let mut held = lock(&CARD);
        match held.as_ref() {
            Some(card) if card.until > now => super::show_moment(card.notice(now)),
            _ => {
                *held = None;
                super::hide_moment();
                return;
            }
        }
    }
}

fn clock() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn line(number: u32, at: u64, pace: Value) -> Value {
    let (_, vram) = super::perf::settings_stats();
    let verdict = super::advisor::latest().and_then(|d| d.limiter()).map(|v| v.says);
    json!({
        "moment": number,
        // Numbers start again with every run of the game.
        "run": std::process::id(),
        "at": at,
        "version": super::version(),
        "last_minute": pace,
        "card_busy_percent": super::perf::gpu_busy(),
        "vram": vram.map(|v| json!({
            "used": v.used, "card": v.card,
            "parts": v.parts.iter().map(|p| json!({ "name": p.name, "bytes": p.bytes })).collect::<Vec<_>>(),
        })),
        "render": crate::dlss::dispatch_sizes(),
        "frame_generation": crate::dlssfg::running().map(|g| g.name()),
        "says": verdict,
        "waiting_for_restart": super::waiting(),
    })
}

fn append(value: &Value) {
    let Some(path) = lock(&FILE).clone() else { return };
    let written = std::fs::OpenOptions::new().create(true).append(true).open(&path)
        .and_then(|mut file| file.write_all(format!("{value}\n").as_bytes()));
    if let Err(error) = written {
        tracing::warn!(%error, path = %path.display(), "moment not written");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_minute_keeps_whole_seconds_and_a_freeze_as_one() {
        let mut pace = Pace::new();
        let mut now = Instant::now();
        pace.frame(now);
        for _ in 0..70 * 40 {
            now += Duration::from_millis(25);
            pace.frame(now);
        }
        assert_eq!(pace.seconds.len(), SECONDS);
        assert!(pace.seconds.iter().all(|s| (40..=41).contains(&s.0) && (s.1 - 25.0).abs() < 0.1));
        now += Duration::from_secs(5);
        pace.frame(now);
        assert_eq!(pace.seconds.len(), SECONDS);
        assert!((pace.seconds.back().unwrap().1 - 5000.0).abs() < 1.0);
        assert_eq!(pace.report()["fps"].as_array().unwrap().len(), SECONDS);
    }

    // The card, the file and the count are process-wide: one test.
    #[test]
    fn a_moment_is_written_at_once_and_takes_one_tag() {
        let dir = std::env::temp_dir().join(format!("prosecco-moments-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!tag(0) && !listening());
        set_folder(&dir.join("settings.ini"));
        mark();
        assert!(listening());
        assert!(!tag(TAGS.len()));
        assert!(tag(1));
        assert!(!tag(2) && !listening(), "one tag each");
        mark();
        assert!(listening(), "a new moment takes its own");
        let read = || std::fs::read_to_string(dir.join("moments.jsonl")).unwrap_or_default();
        let deadline = Instant::now() + Duration::from_secs(5);
        while read().lines().count() < 3 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let lines: Vec<Value> = read().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().any(|l| l["moment"] == 1 && l["tag"] == "Blurry"));
        assert!(lines.iter().any(|l| l["moment"] == 2 && l["last_minute"].is_object()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_card_counts_down_to_zero() {
        let now = Instant::now();
        let card = Card { number: 3, until: now + OPEN, chosen: None };
        let left = |after| match card.notice(now + Duration::from_millis(after)) {
            Notice::Moment { seconds_left, .. } => seconds_left,
            _ => unreachable!(),
        };
        assert_eq!([0, 1, 7001, 8000, 9000].map(left), [8, 8, 1, 0, 0]);
    }
}
