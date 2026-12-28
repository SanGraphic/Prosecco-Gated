//! Follow a spatial path in order. No catch-up jumps after a traffic stop.
//! Heading is in radians, positive from north towards west. Stick right is positive.
use super::route::Stretch;

#[derive(Clone, Copy, Debug)]
struct Node {
    p: [f32; 3],
    s: f32,
    time: f32,
}

pub(super) fn xy(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn facing(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).atan2(b[1] - a[1])
}

pub(super) fn signed(angle: f32) -> f32 {
    angle.sin().atan2(angle.cos())
}

pub(super) struct Road {
    nodes: Vec<Node>,
    pub length: f32,
    pub gap_count: usize,
}

impl Road {
    pub fn new(section: &Stretch) -> Result<Self, &'static str> {
        let points = &section.points;
        if points.len() < 3 || points.len() > 4096 {
            return Err("Need between 3 and 4096 recorded points for a road section");
        }
        // Old F7 recordings can start with a single switch from the chase camera into the cab.
        let shift = xy(points[0].place, points[1].place);
        let skip = usize::from(
            shift > 2.5 && points[1].at < 0.6 && xy(points[1].place, points[2].place) < 0.35,
        );
        let mut nodes: Vec<Node> = Vec::new();
        let mut length = 0.0;
        let mut gap_count = 0;
        for (i, point) in points.iter().enumerate().skip(skip) {
            let p = point.place;
            if !p.iter().all(|v| v.is_finite() && v.abs() < 32000.0)
                || !(-120.0..=1200.0).contains(&p[2])
            {
                return Err("The recording is outside the supported driving area");
            }
            if i > skip && point.at - points[i - 1].at > 1.0 {
                gap_count += 1;
                if xy(p, points[i - 1].place) > 6.0 {
                    return Err("The recording skips part of the road. Record that section again");
                }
            }
            if let Some(last) = nodes.last() {
                let distance = xy(last.p, p);
                if distance > 28.0 || (p[2] - last.p[2]).abs() > 9.0 {
                    return Err("The route has a jump that a car cannot follow");
                }
                if distance < 1.5 && i + 1 != points.len() {
                    continue;
                }
                if distance < 0.05 {
                    continue;
                }
                length += distance;
            }
            nodes.push(Node {
                p,
                s: length,
                time: point.at,
            });
        }
        if length < 30.0 || length > 20000.0 || nodes.len() < 3 {
            return Err("Record a continuous road section of at least 30 metres");
        }
        Ok(Self {
            nodes,
            length,
            gap_count,
        })
    }

    fn at(&self, s: f32) -> Node {
        let s = s.clamp(0.0, self.length);
        let j = self
            .nodes
            .partition_point(|n| n.s < s)
            .clamp(1, self.nodes.len() - 1);
        let (a, b) = (self.nodes[j - 1], self.nodes[j]);
        let u = (s - a.s) / (b.s - a.s);
        Node {
            p: std::array::from_fn(|i| a.p[i] + u * (b.p[i] - a.p[i])),
            s,
            time: a.time + u * (b.time - a.time),
        }
    }

    pub fn start(&self) -> ([f32; 3], f32) {
        let a = self.nodes[0].p;
        (a, facing(a, self.at(6.0).p))
    }

    fn near(&self, p: [f32; 3], s: f32, ahead: f32) -> (f32, f32) {
        let left = (s - 3.0).max(0.0);
        let right = (s + ahead).min(self.length);
        let mut best = (s, f32::INFINITY);
        let i = self.nodes.partition_point(|n| n.s < left).saturating_sub(1);
        for pair in self.nodes[i..].windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if a.s > right {
                break;
            }
            let delta = ((p[0] - a.p[0]) * (b.p[0] - a.p[0]) + (p[1] - a.p[1]) * (b.p[1] - a.p[1]))
                / (b.s - a.s);
            let q = self.at((a.s + delta.clamp(0.0, b.s - a.s)).clamp(left, right));
            let err = xy(q.p, p);
            if err < best.1 {
                best = (q.s, err);
            }
        }
        best
    }

    // Use the recording for pace, but slow for turns within braking distance.
    fn desired(&self, s: f32) -> f32 {
        let a = self.at(s - 4.0);
        let b = self.at(s + 16.0);
        let mut speed = ((b.s - a.s) / (b.time - a.time).max(0.1)).clamp(5.0, 32.0);
        for dist in [0.0, 5.0, 10.0, 16.0, 24.0, 34.0, 46.0, 60.0, 76.0] {
            let u = (s + dist).max(5.0);
            if u + 5.0 > self.length {
                break;
            }
            let p = self.at(u).p;
            let bend = signed(facing(p, self.at(u + 5.0).p) - facing(self.at(u - 5.0).p, p)).abs();
            let curve = (23.0 / bend.max(0.01)).max(16.0);
            speed = speed.min((curve + 8.0 * (dist - 3.0_f32).max(0.0)).sqrt());
        }
        speed.min((20.0 + 7.0 * (self.length - s)).sqrt())
    }
}

#[derive(Debug)]
pub(super) struct Control {
    pub steer: f32,
    pub gas: f32,
    pub brake: f32,
    pub finished: bool,
}

pub(super) struct Pilot {
    pub road: Road,
    pub along: f32,
    pub worst: f32,
    pub travelled: f32,
    pub elapsed: f32,
    last: [f32; 3],
    speed: f32,
    steer: f32,
    blocked: f32,
    checkpoint: f32,
    lost: f32,
}

impl Pilot {
    pub fn new(road: Road, p: [f32; 3]) -> Self {
        Self {
            road,
            along: 0.0,
            worst: 0.0,
            travelled: 0.0,
            elapsed: 0.0,
            last: p,
            speed: 0.0,
            steer: 0.0,
            blocked: 0.0,
            checkpoint: 0.0,
            lost: 0.0,
        }
    }

    pub fn goal(&self, s: f32) -> ([f32; 3], f32) {
        (
            self.road.at(s).p,
            self.road.desired(self.along).clamp(9., 21.),
        )
    }
    pub fn command(&mut self, p: [f32; 3], heading: f32, dt: f32) -> Result<Control, &'static str> {
        self.follow(p, heading, dt, false)
    }
    pub fn follow(
        &mut self,
        p: [f32; 3],
        heading: f32,
        dt: f32,
        npc: bool,
    ) -> Result<Control, &'static str> {
        if !dt.is_finite()
            || dt <= 0.0
            || dt > 1.0
            || !heading.is_finite()
            || !p.iter().all(|v| v.is_finite())
        {
            return Err("Driving was interrupted or the vehicle position was lost");
        }
        let moved = xy(p, self.last);
        if moved > 2.5 + dt * 65.0 {
            return Err("The car jumped away from the route");
        }
        self.travelled += moved;
        self.elapsed += dt;
        self.last = p;
        self.speed += (moved / dt - self.speed) * (dt / (0.18 + dt));
        let (s, dev) = self
            .road
            .near(p, self.along, (moved + 4.0).clamp(5.0, 35.0));
        self.along = self.along.max(s);
        self.worst = self.worst.max(dev);
        self.lost = if dev > (if npc { 10. } else { 7. }) {
            self.lost + dt
        } else {
            0.0
        };
        if self.lost > (if npc { 3.0 } else { 1.5 })
            || dev > (if npc { 18. } else { 13. })
            || (p[2] - self.road.at(self.along).p[2]).abs() > 7.0
        {
            return Err("The car went off the route. This run is incomplete");
        }
        if self.along >= self.checkpoint + 1.5 {
            self.blocked = 0.0;
            self.checkpoint = self.along;
        } else {
            self.blocked += dt;
        }
        if npc && self.blocked > 35. {
            return Err("NPC traffic stalled for 35 seconds");
        }
        if !npc && self.blocked > 12.0 {
            return Err("The car was blocked for 12 seconds. This run is incomplete");
        }
        let left = self.road.length - self.along;
        let end = self.road.at(self.road.length).p;
        let finished = left <= (if npc { 9. } else { 4. })
            && xy(p, end) < (if npc { 10. } else { 6. })
            && self.travelled >= self.road.length * 0.85;
        let look = (4.0 + 0.48 * self.speed).clamp(5.0, 19.0);
        let aim = self.road.at(self.along + look).p;
        let turn = signed(heading - facing(p, aim));
        let steer = if turn.abs() > 1.45 {
            turn.signum()
        } else {
            ((5.6 * turn.sin() / xy(p, aim).max(2.0)).atan() / 0.49).clamp(-1.0, 1.0)
        };
        self.steer += (steer - self.steer).clamp(-4.8 * dt, 4.8 * dt);
        let mut target = self.road.desired(self.along);
        if dev > 3.5 || turn.abs() > 0.65 {
            target = target.min(6.0);
        }
        let error = target - self.speed;
        let gas = (0.15 + 0.17 * error).clamp(0.0, 1.0);
        let brake = if self.speed > 1.0 {
            (-0.18 * (error + 0.8)).clamp(0.0, 0.9)
        } else {
            0.0
        };
        Ok(Control {
            steer: self.steer,
            gas: if brake > 0.0 { 0.0 } else { gas },
            brake,
            finished,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flight::route::{self, Point};

    fn test_road() -> Road {
        let points = (0..60)
            .map(|n| Point {
                at: n as f32 * 0.25,
                place: [0., n as f32 * 2., 2.],
                yaw: 0.,
                pitch: 0.,
            })
            .collect();
        Road::new(&Stretch {
            name: "Test".into(),
            points,
        })
        .unwrap()
    }
    #[test]
    fn npc_waits_for_traffic_but_times_out() {
        let road = test_road();
        let (p, h) = road.start();
        let mut pilot = Pilot::new(road, p);
        for _ in 0..33 {
            assert!(pilot.follow(p, h, 1., true).is_ok());
        }
        assert!(pilot.goal(40.).1 >= 9.);
        assert!((0..4).any(|_| pilot.follow(p, h, 1., true).is_err()));
    }
    #[test]
    fn blocked_and_off_course_cannot_pass() {
        let mut pilot = Pilot::new(test_road(), [0., 0., 2.]);
        assert!((0..400).any(|_| pilot.command([0., 0., 2.], 0., 0.04).is_err()));
        assert_eq!(pilot.along, 0.);
        assert!(pilot.command([0., 75., 2.], 0., 0.04).is_err());
    }
    #[test]
    fn right_stick_direction_and_order() {
        let mut p = Pilot::new(test_road(), [-1., 0., 2.]);
        assert!(p.command([-1., 0., 2.], 0., 0.04).unwrap().steer > 0.);
        let (along, _) = p.road.near([0., 104., 2.], 10., 5.);
        assert!(along <= 15.);
    }
    #[test]
    fn ordered_physics_simulation() {
        let Some(file) = std::env::var_os("PROSECCO_TEST_DRIVE_ROUTE") else {
            return;
        };
        let text = std::fs::read_to_string(file).unwrap();
        for section in route::read(&text).unwrap() {
            for hz in [20, 30, 60] {
                let dt = 1. / hz as f32;
                let road = Road::new(&section).unwrap();
                let (mut pos, mut heading) = road.start();
                let mut pilot = Pilot::new(road, pos);
                let mut speed = 0.0;
                let mut finished = false;
                for _ in 0..hz * 600 {
                    let c = pilot.command(pos, heading, dt).unwrap_or_else(|e| {
                        panic!(
                            "{} at {}m of {}m: {e}",
                            section.name, pilot.along, pilot.road.length
                        )
                    });
                    if c.finished {
                        finished = true;
                        break;
                    }
                    speed = (speed + dt * (5.5 * c.gas - 9.0 * c.brake - 0.042 * speed)).max(0.);
                    heading -= dt * speed * (c.steer * 0.49).tan() / 2.8;
                    pos[0] -= heading.sin() * dt * speed;
                    pos[1] += heading.cos() * dt * speed;
                    pos[2] = pilot.road.at(pilot.along).p[2];
                }
                eprintln!(
                    "{} {hz} Hz: {:.1} / {:.1} m, max deviation {:.2} m, {:.1} s",
                    section.name, pilot.along, pilot.road.length, pilot.worst, pilot.elapsed
                );
                assert!(finished && pilot.worst < 7.0);
            }
        }
    }
}
