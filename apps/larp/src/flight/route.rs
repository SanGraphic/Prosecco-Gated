//! The benchmark's route: stretches of camera points in a text file, and where the camera is between them.
//! After LARP Even Better's `bench_route.rs` (GPL-3.0-or-later, CREDITS.md).

/// The most of one stretch, and the most stretches, that are read or recorded.
pub const LONGEST: f32 = 300.0;
pub const MOST: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub at: f32,
    pub place: [f32; 3],
    /// Degrees.
    pub pitch: f32,
    pub yaw: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stretch {
    pub name: String,
    pub points: Vec<Point>,
}

impl Stretch {
    pub fn seconds(&self) -> f32 {
        self.points.last().map_or(0.0, |p| p.at)
    }

    /// The camera at `t` seconds: straight between the points, the turn the short way round.
    pub fn at(&self, t: f32) -> Point {
        let next = self.points.partition_point(|p| p.at <= t).clamp(1, self.points.len() - 1);
        let (a, b) = (self.points[next - 1], self.points[next]);
        let span = b.at - a.at;
        let k = if span > 0.0 { ((t - a.at) / span).clamp(0.0, 1.0) } else { 1.0 };
        let mix = |x: f32, y: f32| x + (y - x) * k;
        Point {
            at: t,
            place: std::array::from_fn(|i| mix(a.place[i], b.place[i])),
            pitch: mix(a.pitch, b.pitch),
            yaw: wrap(a.yaw + short_way(a.yaw, b.yaw) * k),
        }
    }

    fn usable(&self) -> bool {
        let numbers = |p: &Point| p.place.iter().chain([&p.at, &p.pitch, &p.yaw]).all(|v| v.is_finite());
        self.points.len() >= 2
            && self.points[0].at == 0.0
            && self.points.iter().all(numbers)
            && self.points.windows(2).all(|w| w[0].at < w[1].at)
            && (1.0..=LONGEST + 1.0).contains(&self.seconds())
    }
}

/// `[-180, 180)`.
pub fn wrap(degrees: f32) -> f32 {
    (degrees + 180.0).rem_euclid(360.0) - 180.0
}

pub fn short_way(from: f32, to: f32) -> f32 {
    wrap(to - from)
}

/// `stretch <name>` starts one, `point <seconds> <x> <y> <z> <pitch> <yaw>` goes on with it, `#` starts a comment.
pub fn read(text: &str) -> Result<Vec<Stretch>, String> {
    let mut found: Vec<Stretch> = Vec::new();
    for (n, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        let Some((key, rest)) = line.split_once(char::is_whitespace) else {
            if line.is_empty() {
                continue;
            }
            return Err(format!("line {} is not a stretch or a point", n + 1));
        };
        match key {
            "stretch" => found.push(Stretch { name: rest.trim().to_owned(), points: Vec::new() }),
            "point" => {
                let numbers: Vec<f32> = rest.split_whitespace().filter_map(|w| w.parse().ok()).collect();
                let (Some(stretch), &[at, x, y, z, pitch, yaw]) = (found.last_mut(), &numbers[..]) else {
                    return Err(format!("line {} is not a point of a stretch", n + 1));
                };
                stretch.points.push(Point { at, place: [x, y, z], pitch, yaw });
            }
            _ => return Err(format!("line {} is not a stretch or a point", n + 1)),
        }
    }
    if found.is_empty() || found.len() > MOST {
        return Err(format!("{} stretches, 1 to {MOST} can be flown", found.len()));
    }
    match found.iter().find(|s| !s.usable()) {
        Some(s) => Err(format!("the stretch \"{}\" cannot be flown", s.name)),
        None => Ok(found),
    }
}

pub fn write(stretches: &[Stretch]) -> String {
    let mut text = String::from("# The route of Prosecco's benchmark: seconds, x, y, z, pitch and yaw in degrees.\n");
    for s in stretches {
        text += &format!("stretch {}\n", s.name);
        for Point { at, place: [x, y, z], pitch, yaw } in &s.points {
            text += &format!("point {at:.3} {x:.3} {y:.3} {z:.3} {pitch:.2} {yaw:.2}\n");
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(at: f32, x: f32, yaw: f32) -> Point {
        Point { at, place: [x, 2.0, 3.0], pitch: -5.0, yaw }
    }

    #[test]
    fn a_route_reads_back_as_it_was_written() {
        let route = vec![
            Stretch { name: "Downtown".into(), points: vec![point(0.0, 1.0, 170.0), point(2.0, 5.0, -170.0)] },
            Stretch { name: "Outside the city".into(), points: vec![point(0.0, 9.0, 0.0), point(1.5, 8.0, 10.0)] },
        ];
        assert_eq!(read(&write(&route)).unwrap(), route);
    }

    #[test]
    fn the_camera_turns_the_short_way() {
        let s = Stretch { name: "a".into(), points: vec![point(0.0, 0.0, 170.0), point(2.0, 4.0, -170.0)] };
        let half = s.at(1.0);
        assert_eq!(half.place, [2.0, 2.0, 3.0]);
        assert!((half.yaw.abs() - 180.0).abs() < 0.01, "{}", half.yaw);
        assert_eq!(s.at(-1.0).place[0], 0.0);
        assert_eq!(s.at(9.0).place[0], 4.0);
    }

    #[test]
    fn what_cannot_be_flown_is_refused() {
        for bad in [
            "", "point 0 1 2 3 4 5\n", "stretch a\npoint 0 1 2 3 4 5\n", "stretch a\npoint 0 1 2 3 4\npoint 2 1 2 3 4 5\n",
            "stretch a\npoint 0 1 2 3 4 5\npoint 0 1 2 3 4 5\n", "stretch a\npoint 0 1 2 3 4 5\npoint 900 1 2 3 4 5\n",
            "stretch a\npoint 0 1 2 NaN 4 5\npoint 2 1 2 3 4 5\n", "zone a\n",
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }
}
