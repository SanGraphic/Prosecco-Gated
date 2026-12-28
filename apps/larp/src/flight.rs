//! The benchmark: the camera flies a recorded route by itself, always at the same hour in the same weather, and
//! what every stretch ran at is written down.
//!
//! After LARP Even Better's `bench_route.rs` and `spawn_spot.rs` (GPL-3.0-or-later, CREDITS.md), whose readings of
//! build 1.0.2.1 these are: the addresses of the title's script commands, the hook they are called from, which
//! script owns the camera, and how to tell that the camera took over.
//!
//! The launcher asks for it (`PROSECCO_FLIGHT`): `fly` flies the route at `PROSECCO_FLIGHT_ROUTE`, adds a line to
//! `PROSECCO_FLIGHT_RESULTS` and closes the game (it goes round twice, and the second lap counts); `record` lets the player drive and writes the route, a stretch
//! between two presses of F3. Drive follows the recording once with live vehicle controls. Without it nothing here is hooked.
//!
//! Every command is called on a script of the title's, inside its own call of `PLAYER_PED_ID`.

mod conditions;
mod drive;
mod npc;
mod report;
mod road;
mod route;
mod track;
mod watch;
use larp_gpu::bench_frames;

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use route::{Point, Stretch};

const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// A script command of the title's: where its handler is, and how many cells it takes.
#[derive(Clone, Copy)]
struct Command {
    rva: usize,
    cells: usize,
}

const PLAYER_PED_ID: Command = Command {
    rva: 0x450_4480,
    cells: 0,
};
const FREEZE_ENTITY_POSITION: Command = Command {
    rva: 0x3c0_8a00,
    cells: 3,
};
const IS_SCREEN_FADED_IN: Command = Command {
    rva: 0x3cd_48c0,
    cells: 0,
};
const CREATE_CAMERA_WITH_PARAMS: Command = Command {
    rva: 0x3cc_fee0,
    cells: 8,
};
const DESTROY_CAM: Command = Command {
    rva: 0x3cd_00e0,
    cells: 2,
};
const GET_GAMEPLAY_CAM_ROT: Command = Command {
    rva: 0x3cd_1fc0,
    cells: 1,
};
const GET_FINAL_RENDERED_CAM_COORD: Command = Command {
    rva: 0x3cd_2f10,
    cells: 0,
};
const IS_CAM_RENDERING: Command = Command {
    rva: 0x3cd_3ba0,
    cells: 1,
};
const RENDER_SCRIPT_CAMS: Command = Command {
    rva: 0x3cd_5ee0,
    cells: 6,
};
const SET_CAM_ACTIVE: Command = Command {
    rva: 0x3cd_64a0,
    cells: 2,
};
const SET_CAM_COORD: Command = Command {
    rva: 0x3cd_6540,
    cells: 4,
};
const SET_CAM_ROT: Command = Command {
    rva: 0x3cd_67e0,
    cells: 5,
};
const SET_CLOCK_TIME: Command = Command {
    rva: 0x3cd_69a0,
    cells: 4,
};
const GET_FRAME_COUNT: Command = Command {
    rva: 0x3e8_5700,
    cells: 0,
};
const SET_WEATHER_TYPE: Command = Command {
    rva: 0x3e9_20d0,
    cells: 7,
};
const CLEAR_FOCUS: Command = Command {
    rva: 0x445_c750,
    cells: 0,
};
const GET_ID_OF_THIS_THREAD: Command = Command {
    rva: 0x446_8ff0,
    cells: 0,
};
const SET_FOCUS_POS_AND_VEL: Command = Command {
    rva: 0x446_a220,
    cells: 4,
};

/// The first bytes of `PLAYER_PED_ID`; the first seven, whole instructions, go to the hook's copy.
const PED_ENTRY: [u8; 14] = [
    0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xce,
];
const PED_MOVED: usize = 7;

const CLEAR: u32 = name_hash("CLEAR");


const SCRIPTED_CAMERA: u64 = name_hash("DEFAULT_SCRIPTED_CAMERA") as u64;
const FIELD_OF_VIEW: f32 = 50.0;
const YAW_PITCH_ROLL: u64 = 2;

/// After the world is shown, and before each stretch: what is around the camera is still being read in.
const AFTER_LOADING: Duration = Duration::from_secs(8);
const BEFORE_STRETCH: Duration = Duration::from_secs(12);
/// This near, the camera is ours; for this long further off, it is not coming.
const NEAR: f32 = 25.0;
const NOT_COMING: Duration = Duration::from_secs(8);
/// How often a stretch is begun again before the flight is given up.
const TRIES: u32 = 3;
/// The script that ticks in most of this many frames owns the camera, until it is silent for that many.
const LISTEN: u32 = 60;
const SILENT: u32 = 90;
/// The first lap reads in and prepares what the last one is measured with.
const LAPS: u32 = 2;
/// A longer frame than this is a stutter.
const STUTTER_MS: f32 = 100.0;
/// A flight whose world is not shown by then is given up, so that the next can be flown.
const LONGEST_START: Duration = Duration::from_secs(15 * 60);
const RECORD_EVERY: f32 = 0.2;

/// The title's name hash (Jenkins one-at-a-time over the lower-case name).
const fn name_hash(name: &str) -> u32 {
    let bytes = name.as_bytes();
    let (mut h, mut i) = (0u32, 0);
    while i < bytes.len() {
        h = h.wrapping_add(bytes[i].to_ascii_lowercase() as u32);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
        i += 1;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

static PED_BEFORE: AtomicUsize = AtomicUsize::new(0);
static BASE: AtomicUsize = AtomicUsize::new(0);
static ON: AtomicBool = AtomicBool::new(false);
pub(crate) fn active() -> bool { ON.load(Ordering::Acquire) }
static BUSY: AtomicBool = AtomicBool::new(false);
static SHOWN: AtomicBool = AtomicBool::new(false);
static RUN: Mutex<Option<Run>> = Mutex::new(None);

struct Run {
    owner: Owner,
    last_frame: Option<u32>,
    last_tick: Instant,
    job: Job,
}

enum Job {
    Fly(Flight),
    Drive(drive::Drive),
    Spectate(watch::Watch),
    Record(Recording),
}

/// Before any title code runs.
pub fn install(hash: &str, base: usize) -> Result<(), String> {
    let Ok(what) = std::env::var("PROSECCO_FLIGHT") else {
        return Ok(());
    };
    let path = |key| {
        std::env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let results = path("PROSECCO_FLIGHT_RESULTS");
    let job = match (what.as_str(), path("PROSECCO_FLIGHT_ROUTE")) {
        ("record", Some(file)) => Ok(Job::Record(Recording::new(file, results.clone()))),
        ("fly" | "drive", Some(file)) => std::fs::read_to_string(&file)
            .map_err(|e| format!("the route could not be read: {e}"))
            .and_then(|text| {
                report::identify(&text);
                conditions::load(&text);
                let cameras = route::read(&text)?;
                if what == "drive" {
                    track::read(&text).map(|v| (v,cameras))
                } else {
                    Ok((cameras, Vec::new()))
                }
            })
            .and_then(|(route,cameras)| {
                if what == "drive" {
                    if std::env::var("PROSECCO_BENCH_NPC").as_deref() == Ok("1") {
                        watch::Watch::new(route, cameras, results.clone()).map(Job::Spectate)
                    } else {
                        drive::Drive::new(route, results.clone()).map(Job::Drive)
                    }
                } else {
                    Ok(Job::Fly(Flight::new(route, results.clone())))
                }
            }),
        _ => return Ok(()),
    };
    // SAFETY: the image of this build is mapped at `base`, no title code runs yet, and the bytes are compared.
    let hooked = |job| unsafe {
        let target = base + PLAYER_PED_ID.rva;
        if hash != BUILD
            || std::slice::from_raw_parts(target as *const u8, PED_ENTRY.len()) != PED_ENTRY
        {
            return Err(String::from(
                "this is not the version of the game the benchmark knows",
            ));
        }
        if !matches!(job, Job::Record(_)) {
            let private = path("PROSECCO_FLIGHT_COPY").and_then(|x| x.canonicalize().ok());
            let active = path("LARP_DATA_DIR").and_then(|x| x.canonicalize().ok());
            if private != active
                || !private
                    .as_deref()
                    .and_then(|p| p.file_name())
                    .is_some_and(|n| n.to_string_lossy().starts_with("benchmark-data-"))
            {
                return Err("No isolated copy of the save was confirmed".into());
            }
        }
        if matches!(job, Job::Drive(_) | Job::Spectate(_)) && !drive::supported(base) {
            return Err("The game does not match the driving commands".into());
        }
        BASE.store(base, Ordering::Release);
        larp_loader::detour(
            target,
            &PED_ENTRY[..PED_MOVED],
            &[],
            player_ped_id as *const () as usize,
            &PED_BEFORE,
        )
        .map_err(|e| e.to_string())?;
        Ok(job)
    };
    match job.and_then(hooked) {
        Ok(job) => {
            tracing::info!(what, "benchmark: ready");
            if !matches!(job, Job::Record(_)) {
                larp_hle::modules::gameinput::tap_a(true);
                std::thread::spawn(move || {
                    std::thread::sleep(LONGEST_START);
                    if !SHOWN.load(Ordering::Acquire) && ON.load(Ordering::Acquire) {
                        ON.store(false, Ordering::Release);
                        larp_hle::modules::gameinput::tap_a(false);
                        report::snapshot(
                            results.as_ref(),
                            &[],
                            0,
                            true,
                            Some("The save did not load"),
                        );
                        larp_hle::modules::lifecycle::end_flight();
                    }
                });
            }
            *RUN.lock().unwrap_or_else(|e| e.into_inner()) = Some(Run {
                owner: Owner::default(),
                last_frame: None,
                last_tick: Instant::now(),
                job,
            });
            ON.store(true, Ordering::Release);
        }
        Err(why) => {
            tracing::error!(why, "benchmark: not started");
            report::snapshot(results.as_ref(), &[], 0, true, Some(&why));
            return Err(why);
        }
    }
    Ok(())
}

/// How the title passes a command its cells.
#[repr(C)]
struct Context {
    args: *mut u64,
    ret: *mut u64,
    argc: i32,
    retc: i32,
}

#[repr(align(16))]
struct Cells([u64; 16]);

type Handler = unsafe extern "system" fn(*mut c_void);

unsafe extern "system" fn player_ped_id(context: *mut c_void) {
    let before = PED_BEFORE.load(Ordering::Relaxed);
    if before != 0 {
        // SAFETY: the handler as it was, with the title's own argument.
        unsafe { std::mem::transmute::<usize, Handler>(before)(context) };
    }
    // A negative count asks for the command's name, not for the command.
    // SAFETY: the title's own context.
    if !ON.load(Ordering::Relaxed)
        || context.is_null()
        || unsafe { (*context.cast::<Context>()).argc } < 0
    {
        return;
    }
    // The commands called below may come back here.
    if BUSY
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    let done = std::panic::catch_unwind(|| {
        let mut run = RUN.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(run) = run.as_mut() {
            // SAFETY: on a script of the build checked by `install`.
            unsafe { run.tick(Title(BASE.load(Ordering::Acquire))) };
        }
    });
    if done.is_err() {
        ON.store(false, Ordering::Release);
        larp_hle::modules::gameinput::drive_release();
        larp_hle::modules::gameinput::tap_a(false);
        bench_frames::cancel();
        tracing::error!("benchmark: stopped by a panic");
        if std::env::var("PROSECCO_FLIGHT").is_ok_and(|m| m == "drive" || m == "fly") {
            larp_hle::modules::lifecycle::end_flight();
        }
    }
    BUSY.store(false, Ordering::Release);
}

/// The title's image, for its commands. They may be called only on one of its scripts.
#[derive(Clone, Copy)]
struct Title(usize);

fn bits(v: f32) -> u64 {
    u64::from(v.to_bits())
}

fn vector([x, y, z]: [f32; 3]) -> [u64; 2] {
    [bits(x) | (bits(y) << 32), bits(z)]
}

fn from_vector(cells: [u64; 2]) -> Option<[f32; 3]> {
    let v = [cells[0] as u32, (cells[0] >> 32) as u32, cells[1] as u32].map(f32::from_bits);
    v.iter().all(|v| v.is_finite()).then_some(v)
}

impl Title {
    unsafe fn call(self, command: Command, args: &[u64]) -> [u64; 2] {
        assert_eq!(command.cells, args.len());
        let handler = if command.rva == PLAYER_PED_ID.rva {
            PED_BEFORE.load(Ordering::Acquire)
        } else {
            self.0 + command.rva
        };
        let (mut given, mut back) = (Cells([0; 16]), Cells([0; 16]));
        given.0[..args.len()].copy_from_slice(args);
        let mut context = Context {
            args: given.0.as_mut_ptr(),
            ret: back.0.as_mut_ptr(),
            argc: args.len() as i32,
            retc: 4,
        };
        // SAFETY: the handler of this build, on a script of the title's, by contract.
        unsafe { std::mem::transmute::<usize, Handler>(handler)((&raw mut context).cast()) };
        [back.0[0], back.0[1]]
    }

    unsafe fn yes(self, command: Command, args: &[u64]) -> bool {
        unsafe { self.call(command, args)[0] & 0xff != 0 }
    }

    /// The player, once the world is shown.
    unsafe fn player(self) -> Option<[u64; 2]> {
        unsafe {
            let ped = self.call(PLAYER_PED_ID, &[]);
            (ped != [0, 0] && self.yes(IS_SCREEN_FADED_IN, &[])).then_some(ped)
        }
    }

    /// Where the picture is seen from.
    unsafe fn seen_from(self) -> Option<[f32; 3]> {
        unsafe { from_vector(self.call(GET_FINAL_RENDERED_CAM_COORD, &[])) }
    }

    /// Reapply the requested conditions at the start of each section.
    unsafe fn same_day(self, index: usize) -> bool {
        let (minute,weather,known)=conditions::prepare(index);
        unsafe {
            self.call(SET_CLOCK_TIME, &[u64::from(minute/60), u64::from(minute%60), 0, 0]);
            if known {
                self.call(SET_WEATHER_TYPE, &[u64::from(weather), 1, 0, 1, bits(0.0), 0, 0]);
            }
        }
        known || weather == CLEAR
    }
}

/// Which of the title's scripts owns the camera: a script camera goes when its script does, and several call
/// `PLAYER_PED_ID` in a frame.
#[derive(Default)]
struct Owner {
    script: Option<(u32, u32)>,
    since: Option<u32>,
    /// By script: its ticks, and the frame of the last.
    heard: BTreeMap<u32, (u32, u32)>,
}

impl Owner {
    /// Whether `script` is the one.
    fn is(&mut self, script: u32, frame: u32) -> bool {
        if let Some((owner, last)) = self.script {
            if owner == script {
                self.script = Some((owner, frame));
                return true;
            }
            if frame.wrapping_sub(last) < SILENT {
                return false;
            }
            self.script = None;
        }
        let since = *self.since.get_or_insert(frame);
        let heard = self.heard.entry(script).or_default();
        if heard.0 == 0 || heard.1 != frame {
            *heard = (heard.0 + 1, frame);
        }
        if frame.wrapping_sub(since) < LISTEN {
            return false;
        }
        let most = self
            .heard
            .iter()
            .max_by_key(|(id, (ticks, _))| (*ticks, Reverse(**id)))
            .map(|(id, _)| *id);
        self.script = most.map(|id| (id, frame));
        self.since = None;
        self.heard.clear();
        most == Some(script)
    }
}

impl Run {
    unsafe fn tick(&mut self, title: Title) {
        let (frame, script) = unsafe {
            (
                title.call(GET_FRAME_COUNT, &[])[0] as u32,
                title.call(GET_ID_OF_THIS_THREAD, &[])[0] as u32,
            )
        };
        if self.last_frame == Some(frame) {
            return;
        }
        let before = self.owner.script.map(|(id, _)| id);
        if !self.owner.is(script, frame) {
            return;
        }
        let now = Instant::now();
        let took = now.duration_since(self.last_tick);
        (self.last_frame, self.last_tick) = (Some(frame), now);
        let new_owner = before != Some(script);
        let over = unsafe {
            match &mut self.job {
                Job::Fly(flight) => flight.tick(
                    title,
                    Tick {
                        now,
                        took,
                        new_owner,
                    },
                ),
                Job::Spectate(w) => w.tick(
                    title,
                    Tick {
                        now,
                        took,
                        new_owner,
                    },
                ),
                Job::Drive(drive) => drive.tick(title, now, took.as_secs_f32()),
                Job::Record(recording) => recording.tick(title, now),
            }
        };
        if over {
            ON.store(false, Ordering::Release);
        }
    }
}

#[derive(Clone, Copy)]
struct Tick {
    now: Instant,
    took: Duration,
    new_owner: bool,
}

/// What a stretch ran at.
#[derive(Clone, Debug, PartialEq)]
struct Measured {
    name: String,
    fps: f32,
    /// Of the slowest hundredth of the frames.
    low: f32,
    worst_ms: f32,
    stutters: usize,
    frames: usize,
    late30: usize,
    late24: usize,
    over40: usize,
    over65: usize,
    slow5: Option<f32>,
    conditions: Option<conditions::Check>,
    slow30: Option<f32>,
    output: Option<f32>,
    distance: Option<f32>,
    deviation: Option<f32>,
    duration: Option<f32>,
}

fn capture(name: &str) -> Result<Measured, &'static str> {
    let frames = bench_frames::finish();
    if frames.len() < 2 {
        return Err("No usable original frame intervals were captured");
    }
    let mut m = measured(name, &frames);
    m.output = bench_frames::output_fps();
    m.conditions = conditions::result();
    Ok(m)
}

fn measured(name: &str, frames: &[f32]) -> Measured {
    let fps = |ms: &[f32]| {
        let all: f32 = ms.iter().sum();
        if all > 0.0 {
            ms.len() as f32 * 1000.0 / all
        } else {
            0.0
        }
    };
    let mut slowest = frames.to_vec();
    slowest.sort_by(|a, b| b.total_cmp(a));
    Measured {
        name: name.to_owned(),
        fps: fps(frames),
        low: fps(&slowest[..frames.len().min((frames.len() / 100).max(1))]),
        worst_ms: slowest.first().copied().unwrap_or(0.0),
        stutters: frames.iter().filter(|ms| **ms > STUTTER_MS).count(),
        frames: frames.len(),
        late30: frames.iter().filter(|&&v| v > 1000. / 30.).count(),
        late24: frames.iter().filter(|&&v| v > 1000. / 24.).count(),
        slow30: report::slow30(frames),
        slow5: report::slow_window(frames, 5000.),
        over40: frames.iter().filter(|&&v| v > 40.).count(),
        over65: frames.iter().filter(|&&v| v > 65.).count(),
        conditions: None,
        output: None,
        distance: None,
        deviation: None,
        duration: None,
    }
}

enum Phase {
    /// The world is not shown yet, or since when it is.
    Loading(Option<Instant>),
    Settling(Instant),
    Flying(Instant),
}

struct Flight {
    route: Vec<Stretch>,
    results: Option<PathBuf>,
    stretch: usize,
    lap: u32,
    tries: u32,
    phase: Phase,
    camera: u64,
    player: [u64; 2],
    /// Since when the picture is not seen from our camera.
    away: Option<Instant>,
    place: [f32; 3],
    done: Vec<Measured>,
}

impl Flight {
    fn new(route: Vec<Stretch>, results: Option<PathBuf>) -> Self {
        Self {
            route,
            results,
            stretch: 0,
            lap: 1,
            tries: 0,
            phase: Phase::Loading(None),
            camera: 0,
            player: [0; 2],
            away: None,
            place: [0.0; 3],
            done: Vec::new(),
        }
    }

    /// True once it is over.
    unsafe fn tick(&mut self, title: Title, t: Tick) -> bool {
        if t.new_owner && !matches!(self.phase, Phase::Loading(_)) {
            // The camera went with its script.
            self.camera = 0;
            return unsafe { self.again(title, t.now, "the game's script ended") };
        }
        let section = &self.route[self.stretch];
        let (phase, elapsed, duration) = match self.phase {
            Phase::Loading(_) => ("Loading the save", 0., 0.),
            Phase::Settling(s) => (
                "Loading the scene",
                t.now.duration_since(s).as_secs_f32(),
                BEFORE_STRETCH.as_secs_f32(),
            ),
            Phase::Flying(s) => (
                if self.lap == 1 {
                    "Warming up"
                } else {
                    "Measuring"
                },
                t.now.duration_since(s).as_secs_f32(),
                section.seconds(),
            ),
        };
        report::progress(
            phase,
            &section.name,
            self.stretch,
            self.route.len(),
            elapsed,
            duration,
            self.lap,
            LAPS,
        );
        match self.phase {
            Phase::Loading(since) => {
                let player = unsafe { title.player() };
                // Someone has to press A in the title's menu; in the world the same key acts.
                larp_hle::modules::gameinput::tap_a(player.is_none());
                let Some(player) = player else {
                    self.phase = Phase::Loading(None);
                    return false;
                };
                SHOWN.store(true, Ordering::Release);
                self.player = player;
                let since = since.unwrap_or(t.now);
                self.phase = Phase::Loading(Some(since));
                t.now.duration_since(since) >= AFTER_LOADING && unsafe { self.begin(title, t.now) }
            }
            Phase::Settling(since) => {
                let first = self.route[self.stretch].points[0];
                unsafe { self.look(title, first, 0.0) };
                if t.now.duration_since(since) >= BEFORE_STRETCH && self.away.is_none() {
                    conditions::check_start();
                    bench_frames::begin();
                    self.phase = Phase::Flying(t.now);
                    return false;
                }
                unsafe { self.lost(title, t.now) }
            }
            Phase::Flying(since) => {
                let at = t.now.duration_since(since).as_secs_f32();
                let stretch = &self.route[self.stretch];
                if at < stretch.seconds() {
                    let point = stretch.at(at);
                    unsafe { self.look(title, point, t.took.as_secs_f32()) };
                    return unsafe { self.lost(title, t.now) };
                }
                let measured = match capture(&stretch.name) {
                    Ok(m) => m,
                    Err(why) => return unsafe { self.fail(title, why) },
                };
                tracing::info!(?measured, lap = self.lap, "benchmark: a stretch is done");
                self.done.push(measured);
                if self.stretch + 1 < self.route.len() || self.lap < LAPS {
                    report::snapshot(self.results.as_ref(), &self.done, self.lap, true, None);
                }
                (self.stretch, self.tries) = (self.stretch + 1, 0);
                if self.stretch < self.route.len() {
                    return unsafe { self.begin(title, t.now) };
                }
                if self.lap < LAPS {
                    (self.lap, self.stretch) = (self.lap + 1, 0);
                    self.done.clear();
                    return unsafe { self.begin(title, t.now) };
                }
                unsafe { self.end(title, None) }
            }
        }
    }

    /// Puts the camera at the start of the stretch.
    unsafe fn begin(&mut self, title: Title, now: Instant) -> bool {
        let first = self.route[self.stretch].points[0];
        (self.away, self.place) = (None, first.place);
        unsafe {
            if !title.same_day(self.stretch) {
                return self.fail(title, "Cannot verify requested weather in the live weather table");
            }
            if self.camera == 0 {
                let (p, r) = (vector(first.place), turn(first));
                let made = title.call(
                    CREATE_CAMERA_WITH_PARAMS,
                    &[
                        SCRIPTED_CAMERA,
                        p[0],
                        p[1],
                        r[0],
                        r[1],
                        bits(FIELD_OF_VIEW),
                        1,
                        YAW_PITCH_ROLL,
                    ],
                )[0] as u32;
                if made as i32 <= 0 {
                    return self.fail(title, "the game gave no camera");
                }
                self.camera = u64::from(made);
                title.call(FREEZE_ENTITY_POSITION, &[self.player[0], self.player[1], 1]);
            }
            self.show(title);
        }
        self.phase = Phase::Settling(now);
        false
    }

    unsafe fn show(&self, title: Title) {
        unsafe {
            title.call(SET_CAM_ACTIVE, &[self.camera, 1]);
            title.call(RENDER_SCRIPT_CAMS, &[1, 0, 0, 1, 0, 0]);
        }
    }

    /// Moves the camera to `point`, and with it what the title reads in; the last move took `seconds`.
    unsafe fn look(&mut self, title: Title, point: Point, seconds: f32) {
        let (p, r) = (vector(point.place), turn(point));
        let speed: [f32; 3] = std::array::from_fn(|i| {
            let v = (point.place[i] - self.place[i]) / seconds;
            if v.abs() < 150.0 { v } else { 0.0 }
        });
        self.place = point.place;
        let v = vector(speed);
        unsafe {
            title.call(SET_CAM_COORD, &[self.camera, p[0], p[1], 0]);
            title.call(SET_CAM_ROT, &[self.camera, r[0], r[1], YAW_PITCH_ROLL, 0]);
            title.call(SET_FOCUS_POS_AND_VEL, &[p[0], p[1], v[0], v[1]]);
        }
    }

    /// Watches whether the picture is seen from our camera. True if the flight is over for it.
    unsafe fn lost(&mut self, title: Title, now: Instant) -> bool {
        let ours = unsafe {
            title.yes(IS_CAM_RENDERING, &[self.camera])
                && title
                    .seen_from()
                    .is_some_and(|p| distance(p, self.place) < NEAR)
        };
        if ours {
            self.away = None;
            return false;
        }
        let since = *self.away.get_or_insert(now);
        if now.duration_since(since) >= NOT_COMING {
            return unsafe { self.again(title, now, "the game kept its own camera") };
        }
        unsafe { self.show(title) };
        false
    }

    unsafe fn again(&mut self, title: Title, now: Instant, why: &str) -> bool {
        bench_frames::cancel();
        self.tries += 1;
        tracing::warn!(
            why,
            tries = self.tries,
            "benchmark: the stretch is begun again"
        );
        unsafe {
            if self.tries > TRIES {
                return self.fail(title, why);
            }
            self.let_go(title);
            self.begin(title, now)
        }
    }

    unsafe fn let_go(&mut self, title: Title) {
        unsafe {
            title.call(RENDER_SCRIPT_CAMS, &[0, 0, 0, 1, 0, 0]);
            if self.camera != 0 {
                title.call(SET_CAM_ACTIVE, &[self.camera, 0]);
                title.call(DESTROY_CAM, &[self.camera, 0]);
            }
            title.call(CLEAR_FOCUS, &[]);
            title.call(FREEZE_ENTITY_POSITION, &[self.player[0], self.player[1], 0]);
        }
        self.camera = 0;
    }

    unsafe fn fail(&mut self, title: Title, why: &str) -> bool {
        unsafe { self.end(title, Some(why)) }
    }

    unsafe fn end(&mut self, title: Title, why: Option<&str>) -> bool {
        unsafe { self.let_go(title) };
        bench_frames::cancel();
        report::snapshot(
            self.results.as_ref(),
            &self.done,
            self.lap,
            why.is_some(),
            why,
        );
        larp_hle::modules::lifecycle::end_flight();
        true
    }
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter()
        .zip(b)
        .map(|(a, b)| (a - b) * (a - b))
        .sum::<f32>()
        .sqrt()
}

/// Radians, as the camera takes its turn.
fn turn(point: Point) -> [u64; 2] {
    vector([point.pitch.to_radians(), 0.0, point.yaw.to_radians()])
}

fn quoted(text: &str) -> String {
    let safe: String = text
        .chars()
        .map(|c| match c {
            '"' => String::from("\\\""),
            '\\' => String::from("\\\\"),
            c if c.is_control() => String::from(" "),
            c => String::from(c),
        })
        .collect();
    format!("\"{safe}\"")
}

fn line(m: &Measured) -> String {
    let mut entry = format!(
        "{{\"name\":{},\"fps\":{:.2},\"low\":{:.2},\"worstMs\":{:.1},\"stutters\":{},\"frames\":{},\"late30\":{},\"late24\":{}",
        quoted(&m.name),
        m.fps,
        m.low,
        m.worst_ms,
        m.stutters,
        m.frames,
        m.late30,
        m.late24
    );
    entry.push_str(&format!(",\"over40\":{},\"over65\":{}", m.over40,m.over65));
    if let Some(c) = m.conditions {c.write(&mut entry);}
    for (label, metric) in [
        ("slow5", m.slow5),
        ("slow30", m.slow30),
        ("generatedFps", m.output),
        ("distanceM", m.distance),
        ("maxErrorM", m.deviation),
        ("seconds", m.duration),
    ] {
        if let Some(value) = metric.filter(|v| v.is_finite()) {
            entry.push_str(&format!(",\"{label}\":{value:.2}"));
        }
    }
    entry.push('}');
    entry
}

/// Adds a line to the results: when, what the launcher said about the run (JSON of its own), and `result`.
fn write_down(file: Option<&PathBuf>, result: &str) {
    use std::io::Write;
    let Some(file) = file else { return };
    let when = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let about = std::env::var("PROSECCO_FLIGHT_ABOUT").unwrap_or_else(|_| String::from("null"));
    let identity = report::identity(file);
    let text = format!("{{\"when\":{when},\"about\":{about},{identity},{result}}}\n");
    let written = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .and_then(|mut f| f.write_all(text.as_bytes()));
    if let Err(e) = written {
        tracing::error!("benchmark: the result was not written: {e}");
    }
}

/// What the first stretches are called, in the order the player is asked to drive them.
const NAMES: [&str; 2] = ["Downtown", "Outside the city"];

struct Recording {
    file: PathBuf,
    results: Option<PathBuf>,
    scores: Vec<Measured>,
    done: Vec<Stretch>,
    scenes: Vec<conditions::Scene>,
    pending: conditions::Scene,
    since: Option<Instant>,
    points: Vec<Point>,
    pressed: bool,
    cars: Vec<Vec<track::Sample>>,
    current: Vec<track::Sample>,
}

impl Recording {
    fn new(file: PathBuf, results: Option<PathBuf>) -> Self {
        Self {
            file,
            results,
            scores: vec![],
            done: Vec::new(),
            since: None,
            points: Vec::new(),
            pressed: false,
            cars: vec![],
            current: vec![],
            scenes: Vec::new(),
            pending: conditions::Scene::default(),
        }
    }

    /// F3 begins a stretch and ends it; it is over when there are as many as can be flown.
    unsafe fn tick(&mut self, title: Title, now: Instant) -> bool {
        let down = larp_hle::modules::lifecycle::f3_held();
        let press = down && !std::mem::replace(&mut self.pressed, down);
        self.pressed = down;
        let section = NAMES.get(self.done.len()).copied().unwrap_or("New section");
        report::progress(
            if self.since.is_some() {
                "Recording"
            } else {
                "Press F3 to record"
            },
            section,
            self.done.len(),
            route::MOST,
            self.since
                .map_or(0., |t| now.duration_since(t).as_secs_f32()),
            route::LONGEST,
            1,
            1,
        );
        let Some(since) = self.since else {
            // SAFETY: on a script of the title's, by contract.
            if press && unsafe { title.player() }.is_some() {
                self.pending = conditions::Scene::observe();
                tracing::info!(recorded=?self.pending,"benchmark: recording conditions");
                bench_frames::begin();
                self.current.clear();
                (self.since, self.points) = (Some(now), Vec::new());
                sound(&[(880, 200)]);
                tracing::info!("benchmark: recording a stretch");
            }
            return false;
        };
        let at = now.duration_since(since).as_secs_f32();
        if self.points.last().is_none_or(|p| at - p.at >= RECORD_EVERY) {
            // SAFETY: as above.
            let (place, turned) = unsafe {
                (
                    title.seen_from(),
                    from_vector(title.call(GET_GAMEPLAY_CAM_ROT, &[YAW_PITCH_ROLL])),
                )
            };
            if let (Some(place), Some([pitch, _, yaw])) = (place, turned) {
                let at = if self.points.is_empty() { 0.0 } else { at };
                self.current.push(unsafe { drive::position(title) });
                self.points.push(Point {
                    at,
                    place,
                    pitch: pitch.to_degrees(),
                    yaw: route::wrap(yaw.to_degrees()),
                });
            }
        }
        if !press && at < route::LONGEST {
            return false;
        }
        self.since = None;
        let name = NAMES.get(self.done.len()).map_or_else(
            || format!("Stretch {}", self.done.len() + 1),
            |n| (*n).into(),
        );
        let score = capture(&name);
        let mut all = self.done.clone();
        all.push(Stretch {
            name,
            points: std::mem::take(&mut self.points),
        });
        let mut cars = self.cars.clone();
        cars.push(std::mem::take(&mut self.current));
        let mut text = track::write(&all, &cars);
        for (i, scene) in self.scenes.iter().chain([&self.pending]).enumerate() {
            scene.append(&mut text,i);
        }
        match route::read(&text).and_then(|_| self.keep(&text)) {
            Ok(()) => {
                self.scenes.push(self.pending);
                self.cars = cars;
                self.done = all;
                report::identify(&text);
                let why = score.as_ref().err().copied();
                if let Ok(m) = score {
                    self.scores.push(m);
                }
                report::snapshot(
                    self.results.as_ref(),
                    &self.scores,
                    1,
                    self.scores.len() != self.done.len(),
                    why,
                );
                sound(&[(660, 150), (880, 150)]);
                tracing::info!(
                    stretches = self.done.len(),
                    "benchmark: the route is written"
                );
            }
            Err(why) => {
                sound(&[(300, 500)]);
                tracing::error!(why, "benchmark: the stretch is not kept");
            }
        }
        self.done.len() >= route::MOST
    }

    /// The route as it was stays beside it.
    fn keep(&self, text: &str) -> Result<(), String> {
        let new = self.file.with_extension("new");
        let write = || {
            if let Some(folder) = self.file.parent() {
                std::fs::create_dir_all(folder)?;
            }
            std::fs::write(&new, text)?;
            if self.done.is_empty() && self.file.is_file() {
                std::fs::rename(&self.file, self.file.with_extension("before"))?;
            }
            std::fs::rename(&new, &self.file)
        };
        write().map_err(|e: std::io::Error| e.to_string())
    }
}

/// The player hears that the key was taken; nothing of ours is on the picture then.
fn sound(notes: &'static [(u32, u32)]) {
    std::thread::spawn(move || {
        notes
            .iter()
            .for_each(|&(pitch, ms)| larp_hle::modules::lifecycle::beep(pitch, ms))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_hash_as_the_title_has_them() {
        assert_eq!(SCRIPTED_CAMERA, 0x0192_86a9);
        assert_eq!(name_hash("clear"), CLEAR);
    }

    #[test]
    fn a_vector_goes_through_its_cells() {
        assert_eq!(
            from_vector(vector([1.5, -2.0, 30.25])),
            Some([1.5, -2.0, 30.25])
        );
        assert_eq!(from_vector(vector([1.5, f32::NAN, 3.0])), None);
    }

    #[test]
    fn the_script_with_most_ticks_owns_the_camera() {
        let mut owner = Owner::default();
        for frame in 0..=LISTEN {
            let last = frame == LISTEN;
            assert_eq!(owner.is(7, frame), last, "{frame}");
            assert!(frame % 3 != 0 || !owner.is(3, frame));
        }
        assert!(!owner.is(3, LISTEN + 1));
        assert!(owner.is(7, LISTEN + 1));
        // Silent, so another is listened for.
        assert!(!owner.is(3, LISTEN + 1 + SILENT));
        assert_eq!(owner.script, None);
        assert!(owner.is(3, LISTEN + 1 + SILENT + LISTEN));
    }

    #[test]
    fn a_stretch_is_measured_by_the_time_it_took() {
        let mut frames = vec![20.0; 198];
        frames.extend([200.0, 100.0]);
        let m = measured("Downtown", &frames);
        assert!((m.fps - 200.0 * 1000.0 / 4260.0).abs() < 0.01);
        assert!((m.low - 1000.0 / 150.0).abs() < 0.01);
        assert_eq!((m.worst_ms, m.stutters, m.frames), (200.0, 1, 200));
        assert_eq!(measured("none", &[]).fps, 0.0);
    }

    #[test]
    fn a_result_is_one_line_of_json() {
        let m = Measured {
            name: "a \"b\"\n".into(),
            fps: 28.456,
            low: 19.0,
            worst_ms: 88.0,
            stutters: 0,
            frames: 900,
            ..measured("test", &[])
        };
        assert_eq!(
            line(&m),
            r#"{"name":"a \"b\" ","fps":28.46,"low":19.00,"worstMs":88.0,"stutters":0,"frames":900,"late30":0,"late24":0,"over40":0,"over65":0}"#
        );
    }
}
