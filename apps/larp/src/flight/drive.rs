//! Drive a real vehicle on a private profile. Only setup can place the car.
//! Vehicle and collision command layouts from LARP Even Better's bench_route.rs
//! and spawn_spot.rs (GPL-3.0-or-later). See CREDITS.md.
use super::{
    AFTER_LOADING, Command, Measured, SHOWN, Stretch, Title, bits, from_vector, report,
    road::{Pilot, Road, signed, xy},
    vector,
};
use larp_gpu::bench_frames;
use larp_hle::{
    modules::{gameinput as pad, lifecycle},
    vehicle::{self, Seat},
};
use std::{path::PathBuf, sync::atomic::Ordering, time::Instant};

const VEHICLE: Command = Command {
    rva: 0x4bf5050,
    cells: 3,
};
const EXISTS: Command = Command {
    rva: 0x3c07510,
    cells: 2,
};
const POSITION: Command = Command {
    rva: 0x3c09d00,
    cells: 3,
};
const HEADING: Command = Command {
    rva: 0x3c09ed0,
    cells: 2,
};
const MOVE: Command = Command {
    rva: 0x3c13760,
    cells: 9,
};
const TURN: Command = Command {
    rva: 0x3c13b80,
    cells: 3,
};
const SEAT: Command = Command {
    rva: 0x4bf8ea0,
    cells: 5,
};
const LAST: Command = Command {
    rva: 0x4501530,
    cells: 0,
};
pub(super) const COLLISION: Command = Command {
    rva: 0x4469e80,
    cells: 2,
};

/// SAFETY: only after the executable hash has matched the supported build.
pub(super) unsafe fn supported(base: usize) -> bool {
    [
        (MOVE, 0x87, 0xf9f5_fd94_f97b_c258_u64),
        (TURN, 0x4b, 0xba3b_9ae4_30d4_63f9),
        (SEAT, 0x75, 0x61e3_f9c2_08a4_f29d),
        (LAST, 0x4c, 0xf4f4_e615_d069_188d),
        (COLLISION, 0x46, 0x9d5f_cc36_f5c8_df0e),
    ]
    .into_iter()
    .all(|(cmd, offset, hash)| unsafe {
        std::ptr::read_unaligned((base + cmd.rva + offset) as *const u64) == hash
    })
}

type Handle = [u64; 2];
unsafe fn valid(title: Title, h: Handle) -> bool {
    h != [0; 2] && unsafe { title.call(EXISTS, &h)[0] as u32 != 0 }
}
unsafe fn car(title: Title, ped: Handle) -> Option<Handle> {
    if vehicle::seat() != Seat::Driver {
        return None;
    }
    let v = unsafe { title.call(VEHICLE, &[ped[0], ped[1], 0]) };
    unsafe { valid(title, v) }.then_some(v)
}

/// Read only, while recording the user's own driving line, separate from the camera.
pub(super) unsafe fn position(title: Title) -> Option<[f32; 3]> {
    let ped = unsafe { title.player() }?;
    let [a, b] = unsafe { car(title, ped) }?;
    from_vector(unsafe { title.call(POSITION, &[a, b, 0]) })
}

enum Phase {
    Loading(Option<Instant>),
    Waiting(Instant),
    Staging(Instant),
    Driving(Pilot),
}

pub(super) struct Drive {
    route: Vec<Stretch>,
    roads: Vec<Option<Road>>,
    results: Option<PathBuf>,
    scores: Vec<Measured>,
    car: Handle,
    phase: Phase,
    from: [f32; 3],
    heading: f32,
}

impl Drive {
    pub(super) fn new(route: Vec<Stretch>, results: Option<PathBuf>) -> Result<Self, String> {
        let roads = route
            .iter()
            .map(|r| {
                Road::new(r)
                    .map(Some)
                    .map_err(|e| format!("{} — {e}", r.name))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            route,
            roads,
            results,
            scores: vec![],
            car: [0; 2],
            phase: Phase::Loading(None),
            from: [0.; 3],
            heading: 0.,
        })
    }

    pub(super) unsafe fn tick(&mut self, title: Title, now: Instant, dt: f32) -> bool {
        let outcome = unsafe { self.step(title, now, dt) };
        if matches!(outcome, Ok(false)) {
            return false;
        }
        pad::drive_release();
        pad::tap_a(false);
        bench_frames::cancel();
        let why = outcome.err();
        if let Some(why) = why {
            tracing::warn!(why, "benchmark: incomplete road run");
        }
        report::snapshot(self.results.as_ref(), &self.scores, 1, why.is_some(), why);
        lifecycle::end_flight();
        true
    }

    // SAFETY: called only on a scripting tick with the title and command checks above.
    unsafe fn step(&mut self, title: Title, now: Instant, dt: f32) -> Result<bool, &'static str> {
        let i = self.scores.len();
        let r = &self.route[i];
        let show = |phase, elapsed, duration| {
            report::progress(phase, &r.name, i, self.route.len(), elapsed, duration, 1, 1)
        };
        let ped = unsafe { title.player() };
        if let Phase::Loading(since) = &mut self.phase {
            show("Loading the save", 0., 0.);
            pad::tap_a(ped.is_none() && !SHOWN.load(Ordering::Acquire));
            let Some(ped) = ped else {
                *since = None;
                return Ok(false);
            };
            SHOWN.store(true, Ordering::Release);
            if now.duration_since(*since.get_or_insert(now)) < AFTER_LOADING {
                return Ok(false);
            }
            if vehicle::seat() == Seat::None {
                let last = unsafe { title.call(LAST, &[]) };
                if unsafe { valid(title, last) } {
                    unsafe {
                        title.call(SEAT, &[ped[0], ped[1], last[0], last[1], u32::MAX as u64]);
                    }
                }
            }
            self.phase = Phase::Waiting(now);
            return Ok(false);
        }
        if let Phase::Waiting(since) = self.phase {
            let elapsed = now.duration_since(since).as_secs_f32();
            show("Get into a road car", elapsed, 120.);
            if elapsed > 120. {
                return Err("No road car was ready within two minutes. Load a save near a car.");
            }
            let Some(ped) = ped else { return Ok(false) };
            let Some(vehicle) = (unsafe { car(title, ped) }) else {
                return Ok(false);
            };
            self.car = vehicle;
            let road = self.roads[i].as_ref().ok_or("No road for this section")?;
            (self.from, self.heading) = road.start();
            let [a, b] = vehicle;
            let mut ground = self.from;
            ground[2] -= 1.;
            let v = vector(ground);
            tracing::info!(
                name = r.name,
                length = road.length,
                gaps = road.gap_count,
                "benchmark: preparing road section"
            );
            unsafe {
                if !title.same_day(i) {
                    return Err("Cannot verify requested weather in the live weather table");
                }
                title.call(COLLISION, &v);
                title.call(MOVE, &[a, b, v[0], v[1], 1, 0, 0, 0, bits(-1.)]);
                title.call(TURN, &[a, b, bits(self.heading)]);
            }
            self.phase = Phase::Staging(now);
            return Ok(false);
        }
        let ped = ped.ok_or("The game stopped showing the road")?;
        if unsafe { car(title, ped) } != Some(self.car) {
            return Err("The driver left or changed the car");
        }
        let [a, b] = self.car;
        let pos = from_vector(unsafe { title.call(POSITION, &[a, b, 0]) })
            .ok_or("No vehicle position")?;
        let heading = f32::from_bits(unsafe { title.call(HEADING, &self.car)[0] } as u32);
        if !heading.is_finite() {
            return Err("No vehicle heading");
        }
        if let Phase::Staging(since) = self.phase {
            let t = now.duration_since(since).as_secs_f32();
            show("Getting the car ready", t, 6.);
            unsafe {
                title.call(COLLISION, &vector(self.from));
            }
            pad::drive_controls(0., 0., 0.);
            if t < 6. {
                return Ok(false);
            }
            if !pad::drive_active() {
                if t < 20. {
                    return Ok(false);
                }
                return Err(
                    "The game did not accept driving controls. Keep the game focused and menus closed.",
                );
            }
            if xy(pos, self.from) > 5.
                || (pos[2] - self.from[2]).abs() > 5.
                || signed(heading - self.heading).abs() > 0.75
            {
                return Err("The road start was obstructed or the car did not settle on the route");
            }
            self.phase =
                Phase::Driving(Pilot::new(self.roads[i].take().ok_or("Missing road")?, pos));
            super::conditions::check_start();
            bench_frames::begin();
        }
        let Phase::Driving(pilot) = &mut self.phase else {
            return Err("Unexpected driving state");
        };
        if !pad::drive_active() || dt >= 0.4 {
            return Err("Drive interrupted by a pause, long stall or lost input focus");
        }
        let c = pilot.command(pos, heading, dt)?;
        show("Driving", pilot.elapsed, r.seconds());
        if pilot.elapsed > r.seconds() * 2.5 + 45. {
            return Err("The car took too long to complete this section");
        }
        if !c.finished {
            pad::drive_controls(c.steer, c.gas, c.brake);
            return Ok(false);
        }
        pad::drive_release();
        let mut m = super::capture(&r.name)?;
        m.distance = Some(pilot.travelled);
        m.deviation = Some(pilot.worst);
        m.duration = Some(pilot.elapsed);
        tracing::info!(?m, "benchmark: completed road section");
        self.scores.push(m);
        if self.scores.len() == self.route.len() {
            return Ok(true);
        }
        report::snapshot(self.results.as_ref(), &self.scores, 1, true, None);
        self.phase = Phase::Waiting(now);
        Ok(false)
    }
}
