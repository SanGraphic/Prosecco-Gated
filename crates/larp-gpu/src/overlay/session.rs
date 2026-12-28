//! What this run of the game was like, for the launcher's look back: real
//! frames a second in play and in the heavy city, and graphics memory
//! against where the card is almost full. Rewritten beside `settings.ini` as
//! `last-session.json` every half minute, so a crash loses little.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;

/// Draws a frame that make it play rather than a menu or a pause, and those
/// of the heavy city (measured on the 3.5 hour run).
const PLAY: f64 = 1500.0;
const CITY: f64 = 7000.0;
const EVERY: Duration = Duration::from_secs(30);

/// One stretch of the frame line, about a second.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Stretch {
    pub frames: u32,
    pub took: Duration,
    pub draws: u64,
    /// The card's memory: (used, where it is almost full).
    pub vram: Option<(u64, u64)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
struct Kind {
    seconds: f64,
    frames: u64,
    /// The mean, as frames over time.
    fps: f64,
}

impl Kind {
    fn add(&mut self, s: &Stretch) {
        self.seconds += s.took.as_secs_f64();
        self.frames += u64::from(s.frames);
        self.fps = self.frames as f64 / self.seconds.max(0.001);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(crate) struct Record {
    schema: u32,
    run: u32,
    started: u64,
    updated: u64,
    version: String,
    play: Kind,
    city: Kind,
    /// Of play, in MB: the mean and the most in use, the line, and the share
    /// of play spent over it.
    used_mb: f64,
    peak_mb: f64,
    line_mb: f64,
    over_share: f64,
    #[serde(skip)]
    sampled: f64,
    #[serde(skip)]
    over: f64,
    #[serde(skip)]
    used_sum: f64,
}

impl Record {
    fn new(run: u32, started: u64) -> Self {
        Self { schema: 1, run, started, updated: started, version: super::version().into(), ..Self::default() }
    }

    fn add(&mut self, s: &Stretch) {
        // A stretch of a load or of a window in the background says nothing
        // about play.
        if s.frames == 0 || s.took > Duration::from_secs(5) {
            return;
        }
        let draws = s.draws as f64 / f64::from(s.frames);
        if draws <= PLAY {
            return;
        }
        self.play.add(s);
        if draws > CITY {
            self.city.add(s);
        }
        if let Some((used, line)) = s.vram.filter(|v| v.1 > 0) {
            let (seconds, mb) = (s.took.as_secs_f64(), |b: u64| b as f64 / 1048576.0);
            self.sampled += seconds;
            self.used_sum += mb(used) * seconds;
            self.over += if used > line { seconds } else { 0.0 };
            self.used_mb = self.used_sum / self.sampled;
            self.over_share = self.over / self.sampled;
            self.peak_mb = self.peak_mb.max(mb(used));
            self.line_mb = mb(line);
        }
    }
}

struct Live {
    record: Record,
    since_written: Duration,
}

static LIVE: Mutex<Option<Live>> = Mutex::new(None);
static FILE: OnceLock<PathBuf> = OnceLock::new();

pub fn set_folder(settings: &Path) {
    let _ = FILE.set(settings.with_file_name("last-session.json"));
}

fn clock() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// From the frame line, about once a second.
pub(crate) fn stretch(s: Stretch) {
    let mut held = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let live = held.get_or_insert_with(|| Live {
        record: Record::new(std::process::id(), clock()),
        since_written: Duration::ZERO,
    });
    live.record.add(&s);
    live.since_written += s.took;
    if live.since_written < EVERY || live.record.play.frames == 0 {
        return;
    }
    live.since_written = Duration::ZERO;
    live.record.updated = clock();
    let record = live.record.clone();
    drop(held);
    // One writer, and a record it had no time for is simply replaced.
    static WRITER: OnceLock<Option<mpsc::SyncSender<Record>>> = OnceLock::new();
    let writer = WRITER.get_or_init(|| {
        let path = FILE.get()?.clone();
        let (tx, rx) = mpsc::sync_channel::<Record>(1);
        std::thread::Builder::new().name("last-session".into()).spawn(move || {
            for record in rx {
                if let Err(error) = write(&path, &record) {
                    tracing::debug!(%error, "session record not written");
                }
            }
        }).ok()?;
        Some(tx)
    });
    if let Some(writer) = writer {
        let _ = writer.try_send(record);
    }
}

fn write(path: &Path, record: &Record) -> std::io::Result<()> {
    let next = path.with_extension("json.new");
    std::fs::write(&next, serde_json::to_vec(record)?)?;
    std::fs::rename(next, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn second(fps: u32, draws_each: u64, used_mb: u64) -> Stretch {
        Stretch {
            frames: fps, took: Duration::from_secs(1), draws: draws_each * u64::from(fps),
            vram: Some((used_mb << 20, 4800 << 20)),
        }
    }

    #[test]
    fn menus_and_loads_are_not_play_and_the_city_is_part_of_it() {
        let mut r = Record::new(1, 0);
        for _ in 0..600 {
            r.add(&second(60, 200, 3000));
        }
        assert_eq!(r.play, Kind::default());
        for _ in 0..100 {
            r.add(&second(30, 3000, 4700));
        }
        for _ in 0..100 {
            r.add(&second(24, 8000, 5000));
        }
        r.add(&Stretch { took: Duration::from_secs(20), ..second(24, 8000, 9000) });
        r.add(&second(0, 0, 9000));
        assert_eq!((r.play.seconds, r.city.seconds), (200.0, 100.0));
        assert_eq!((r.play.fps, r.city.fps), (27.0, 24.0));
        assert_eq!((r.used_mb, r.peak_mb, r.line_mb, r.over_share), (4850.0, 5000.0, 4800.0, 0.5));
    }

    #[test]
    fn the_record_replaces_the_one_before_whole() {
        let dir = std::env::temp_dir().join(format!("prosecco-session-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("last-session.json");
        std::fs::write(&path, "x".repeat(9000)).unwrap();
        let mut r = Record::new(7, 5);
        r.add(&second(30, 3000, 4700));
        write(&path, &r).unwrap();
        let read: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!((&read["run"], &read["play"]["fps"]), (&7.into(), &30.0.into()));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
