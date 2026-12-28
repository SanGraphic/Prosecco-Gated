//! Replay the recorded vehicle and camera by elapsed time, without controlling the player.
use super::{
    road::{Road, signed, xy},
    *,
};
use larp_hle::modules::gameinput::tap_a;
enum State {
    Load(Option<Instant>),
    Stream(Instant),
    Spawn(Instant),
    Settle(Instant),
    Drive(Instant),
    Endpoint(Instant, Measured),
    Finish(Instant),
}
pub(super) struct Watch {
    cameras: Vec<Stretch>,
    routes: Vec<Stretch>,
    results: Option<PathBuf>,
    scores: Vec<Measured>,
    state: State,
    camera: u64,
    start: ([f32; 3], f32),
    angle: f32,
    worst: f32,
    travelled: f32,
    last: [f32; 3],
    pos: [f32; 4],
}
impl Watch {
    pub fn new(
        routes: Vec<Stretch>,
        cameras: Vec<Stretch>,
        results: Option<PathBuf>,
    ) -> Result<Self, String> {
        if routes.len() != cameras.len() {
            return Err("Missing camera track".into());
        }
        for (s, camera) in routes.iter().zip(&cameras) {
            Road::new(s)?;
            if s.points.len() != camera.points.len() || s.points.iter().zip(&camera.points).any(|(a,b)| a.at != b.at) {
                return Err("Car and camera timestamps do not match".into());
            }
        }
        let road = Road::new(routes.first().ok_or("No sections")?)?;
        let (start, angle) = road.start();
        Ok(Self {
            cameras,
            routes,
            results,
            scores: vec![],
            state: State::Load(None),
            camera: 0,
            start: (start, angle),
            angle,
            worst: 0.,
            travelled: 0.,
            last: start,
            pos: [0.; 4],
        })
    }
    unsafe fn look(
        &mut self,
        title: Title,
        p: [f32; 3],
        yaw: f32,
        dt: f32,
    ) -> Result<(), &'static str> {
        let point = chase(p, yaw);
        unsafe { self.view(title, p, point, dt) }
    }
    unsafe fn view(
        &mut self,
        title: Title,
        p: [f32; 3],
        point: Point,
        dt: f32,
    ) -> Result<(), &'static str> {
        let c = vector(point.place);
        let r = turn(point);
        let v = vector(std::array::from_fn(|i| {
            let v = (p[i] - self.last[i]) / dt;
            if v.is_finite() && v.abs() < 100. {
                v
            } else {
                0.
            }
        }));
        self.last = p;
        unsafe {
            if self.camera == 0 {
                let made = title.call(
                    CREATE_CAMERA_WITH_PARAMS,
                    &[
                        SCRIPTED_CAMERA,
                        c[0],
                        c[1],
                        r[0],
                        r[1],
                        bits(FIELD_OF_VIEW),
                        1,
                        YAW_PITCH_ROLL,
                    ],
                )[0] as u32;
                if made as i32 <= 0 {
                    return Err("No spectator camera");
                }
                self.camera = u64::from(made);
                title.call(SET_CAM_ACTIVE, &[self.camera, 1]);
                title.call(RENDER_SCRIPT_CAMS, &[1, 0, 0, 1, 0, 0]);
            }
            title.call(SET_CAM_COORD, &[self.camera, c[0], c[1], 0]);
            title.call(SET_CAM_ROT, &[self.camera, r[0], r[1], YAW_PITCH_ROLL, 0]);
            let focus = vector(p);
            title.call(SET_FOCUS_POS_AND_VEL, &[focus[0], focus[1], v[0], v[1]]);
            title.call(drive::COLLISION, &focus);
        }
        Ok(())
    }
    pub unsafe fn tick(&mut self, title: Title, t: Tick) -> bool {
        let result = unsafe { self.step(title, t) };
        if matches!(result, Ok(false)) {
            return false;
        }
        tap_a(false);
        bench_frames::cancel();
        unsafe {
            if self.camera != 0 {
                title.call(RENDER_SCRIPT_CAMS, &[0, 0, 0, 1, 0, 0]);
                title.call(SET_CAM_ACTIVE, &[self.camera, 0]);
                title.call(DESTROY_CAM, &[self.camera, 0]);
            }
            title.call(CLEAR_FOCUS, &[]);
        }
        if let Err(reason) = result {
            tracing::warn!(reason, "benchmark: spectator run incomplete");
        }
        report::snapshot(
            self.results.as_ref(),
            &self.scores,
            1,
            result.is_err(),
            result.err(),
        );
        larp_hle::modules::lifecycle::end_flight();
        true
    }
    unsafe fn step(&mut self, title: Title, t: Tick) -> Result<bool, &'static str> {
        let now = t.now;
        let dt = t.took.as_secs_f32();
        if t.new_owner && self.camera != 0 {
            self.camera = 0;
            return Err("Spectator camera script changed");
        }
        let i = self.scores.len();
        if let State::Finish(at) = self.state {
            if now.duration_since(at).as_secs() > 6 {
                return Err("NPC did not finish");
            }
            if npc::order(3, [0.; 3], 0., &mut self.pos)? != 2 {
                return Ok(false);
            }
            if i == self.routes.len() {
                return Ok(true);
            }
            npc::order(0, [0.; 3], 0., &mut self.pos)?;
            report::snapshot(self.results.as_ref(), &self.scores, 1, true, None);
            let road = Road::new(&self.routes[i])?;
            let (pos, yaw) = road.start();
            self.start = (pos, yaw);
            self.angle = yaw;
            self.worst = 0.;
            self.travelled = 0.;
            self.last = pos;
            self.state = State::Stream(now);
            if !unsafe { title.same_day(i) } {
                return Err("Cannot verify requested weather in the live weather table");
            }
        }
        let name = self.routes[i].name.clone();
        let duration = self.routes[i].seconds();
        let count = self.routes.len();
        let show = |phase, time, total| report::progress(phase, &name, i, count, time, total, 1, 1);
        if let State::Load(since) = &mut self.state {
            if since.is_none() {show("Loading the save", 0., 0.);}
            let ready = unsafe { title.player() }.is_some();
            tap_a(!ready && !SHOWN.load(Ordering::Acquire));
            if !ready {
                *since = None;
                return Ok(false);
            }
            SHOWN.store(true, Ordering::Release);
            let elapsed = now.duration_since(*since.get_or_insert(now));
            static WARM: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            let warm = *WARM.get_or_init(|| std::env::var("PROSECCO_BENCH_WARM").as_deref() == Ok("1"));
            if warm && elapsed < Duration::from_secs(300) {
                show("Play freely before replay", elapsed.as_secs_f32(), 300.);
                return Ok(false);
            }
            if elapsed < AFTER_LOADING {
                return Ok(false);
            }
            if !unsafe { title.same_day(i) } {
                return Err("Cannot verify requested weather in the live weather table");
            }
            self.state = State::Stream(now);
        }
        let (start, heading) = self.start;
        if let State::Stream(at) = self.state {
            unsafe { self.look(title, start, heading, 0.)? }
            let elapsed = now.duration_since(at);
            show("Loading the route", elapsed.as_secs_f32(), 12.);
            if elapsed < BEFORE_STRETCH {
                return Ok(false);
            }
            if !unsafe { title.yes(IS_CAM_RENDERING, &[self.camera]) }
                || !unsafe { title.seen_from() }.is_some_and(|p| distance(p, start) < NEAR)
            {
                return Err("Camera did not reach the road");
            }
            self.state = State::Spawn(now);
        }
        if let State::Spawn(at) = self.state {
            unsafe { self.look(title, start, heading, 0.)? }
            let elapsed = now.duration_since(at).as_secs_f32();
            show("Spawning the replay car", elapsed, 35.);
            if elapsed > 35. {
                return Err("NPC spawn timed out");
            }
            if npc::order(1, start, heading, &mut self.pos)? != 1 {
                return Ok(false);
            }
            self.state = State::Settle(now);
        }
        if let State::Settle(at) = self.state {
            let elapsed = now.duration_since(at).as_secs_f32();
            show("Checking the replay car", elapsed, 3.);
            unsafe { self.view(title, start, self.cameras[i].at(0.), 0.)? }
            // Pin the replay vehicle to the first sample during the pre-roll.
            if npc::order(4, start, heading, &mut self.pos)? != 1 {
                return Err("Lost NPC at start");
            }
            if elapsed < 3. {
                return Ok(false);
            }
            let [x, y, z, yaw] = self.pos;
            if xy(start, [x, y, z]) > 5.
                || (start[2] - z).abs() > 4.
                || signed(yaw - heading).abs() > 0.8
            {
                return Err("NPC missed the road start");
            }
            self.state = State::Drive(now);
            super::conditions::check_start();
            bench_frames::begin();
        }
        if let State::Drive(at) = self.state {
            let elapsed = now.duration_since(at).as_secs_f32();
            show("Replaying recorded drive", elapsed, duration);
            if elapsed > duration * 2.5 + 45. || dt >= 0.4 {
                return Err("Recorded drive interrupted or timed out");
            }
            if !unsafe { title.yes(IS_CAM_RENDERING, &[self.camera]) } {
                return Err("Spectator camera lost");
            }
            let (car, view) = sample(&self.routes[i], &self.cameras[i], elapsed, &mut self.angle);
            if npc::order(4, car, self.angle, &mut self.pos)? != 1 {
                return Err("Replay car lost");
            }
            // The plugin supplies a previous tick's position. A frozen car cannot
            // complete the benchmark simply by waiting out the recording.
            let error = distance(car, [self.pos[0], self.pos[1], self.pos[2]]);
            if error > 12. {
                return Err("Replay vehicle fell behind");
            }
            self.worst = self.worst.max(error);
            self.travelled += xy(self.last, car);
            unsafe { self.view(title, car, view, dt)? }
            if elapsed < duration {
                return Ok(false);
            }
            let mut score = capture(&name)?;
            score.distance = Some(self.travelled);
            score.deviation = Some(self.worst);
            score.duration = Some(elapsed);
            // Do not overwrite the final move with a stop in the same tick.
            self.state = State::Endpoint(now, score);
            return Ok(false);
        }
        if let State::Endpoint(at, _) = self.state {
            let end = self.routes[i].at(duration).place;
            if npc::order(4, end, self.angle, &mut self.pos)? != 1 {
                return Err("Replay car lost at endpoint");
            }
            if distance(end, [self.pos[0], self.pos[1], self.pos[2]]) > 0.5 {
                if now.duration_since(at).as_secs_f32() >= 2. {
                    return Err("Replay car missed the endpoint");
                }
                return Ok(false);
            }
            if let State::Endpoint(_, score) = std::mem::replace(&mut self.state, State::Finish(now)) {
                self.scores.push(score);
            }
            npc::order(3, [0.; 3], 0., &mut self.pos)?;
        }
        Ok(false)
    }
}

fn sample(car: &Stretch, camera: &Stretch, elapsed: f32, angle: &mut f32) -> ([f32; 3], Point) {
    let time = elapsed.clamp(0., car.seconds());
    let a = car.at((time - 0.15).max(0.)).place;
    let b = car.at(time + 0.15).place;
    if xy(a, b) > 0.15 {
        *angle = (a[0] - b[0]).atan2(b[1] - a[1]);
    }
    (car.at(time).place, camera.at(time))
}

#[test]
fn outside_replay_preserves_pauses_and_samples_beyond_thirty_seconds() {
    let data = "stretch Outside\npoint 0 0 0 3 0 0 # vehicle 0 4 0\npoint 31 0 100 3 0 0 # vehicle 0 104 0\npoint 35 0 100 3 0 0 # vehicle 0 104 0\npoint 45 0 200 3 0 0 # vehicle 0 204 0\n";
    let cars = track::read(data).unwrap();
    let cameras = route::read(data).unwrap();
    let end = cars[0].seconds();
    for (t, y) in [(33., 100.), (40., 150.), (end, 200.)] {
        assert_eq!(cameras[0].at(t).place[1], y);
        assert_eq!(cars[0].at(t).place[1], y + 4.);
    }
}
#[test]
fn full_replay_matches_supplied_vehicle_and_camera_tracks() {
    let Some(path) = std::env::var_os("PROSECCO_TEST_REPLAY_ROUTE") else { return };
    let text = std::fs::read_to_string(path).unwrap();
    let replay = Watch::new(track::read(&text).unwrap(), route::read(&text).unwrap(), None).unwrap();
    for (cars, views) in replay.routes.iter().zip(&replay.cameras) {
        let end = cars.seconds();
        let mut angle = 0.;
        for (car, view) in cars.points.iter().zip(&views.points) {
            let (p, c) = sample(cars, views, car.at, &mut angle);
            assert_eq!(c.at, view.at);
            assert!(distance(p, car.place) < 0.001);
            assert!(distance(c.place, view.place) < 0.001);
        }
        for fps in [20., 25., 30., 60.] {
            let (p, c) = sample(cars, views, (end * fps).ceil() / fps, &mut angle);
            assert_eq!(c.at, end);
            assert!(distance(p, cars.points.last().unwrap().place) < 0.001);
        }
        eprintln!("full replay verified {} samples through {end:.3}s", cars.points.len());
    }
}

#[test]
fn downtown_preserves_recorded_speed_stops_and_endpoint() {
    let data = "stretch Downtown\npoint 0 0 0 3 0 0 # vehicle 0 4 0\npoint 31 0 100 3 0 0 # vehicle 0 104 0\npoint 35 0 100 3 0 0 # vehicle 0 104 0\npoint 115.439 0 200 3 0 0 # vehicle 0 204 0\n";
    let cars = track::read(data).unwrap();
    let mut cams = route::read(data).unwrap();
    let mut heading = 0.;
    for (t, y) in [(33., 100.), (75.2195, 150.), (115.5, 200.)] {
        let (p,c) = sample(&cars[0], &cams[0], t, &mut heading);
        assert!((c.place[1] - y).abs() < 0.001);
        assert!((p[1] - y - 4.).abs() < 0.001);
    }
    cams[0].points[2].at += 1.;
    assert!(Watch::new(cars, cams, None).is_err());
}
fn chase([x, y, z]: [f32; 3], yaw: f32) -> Point {
    Point {
        at: 0.,
        place: [x + 6.5 * yaw.sin(), y - 6.5 * yaw.cos(), z + 2.3],
        pitch: -11.,
        yaw: yaw.to_degrees(),
    }
}
#[test]
fn npc_camera_stays_behind_car() {
    let p = chase([1., 2., 0.], 0.);
    assert_eq!(p.place, [1., -4.5, 2.3]);
    let q = chase([0.; 3], std::f32::consts::FRAC_PI_2);
    assert!((q.place[0] - 6.5).abs() < 0.01);
}
