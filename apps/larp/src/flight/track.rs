//! Optional per-point car track. Legacy readers ignore comments and get the camera path.
use super::route::{self, Stretch};
pub(super) type Sample = Option<[f32; 3]>;
pub(super) fn write(sections: &[Stretch], tracks: &[Vec<Sample>]) -> String {
    let camera = route::write(sections);
    let mut text = String::with_capacity(camera.len());
    let mut samples = tracks.iter().flatten();
    for line in camera.lines() {
        text.push_str(line);
        if line.starts_with("point ") {
            match samples.next().copied().flatten() {
                Some([x, y, z]) => text.push_str(&format!(" # vehicle {x:.3} {y:.3} {z:.3}")),
                None => text.push_str(" # vehicle missing"),
            }
        }
        text.push('\n');
    }
    text
}
pub(super) fn read(text: &str) -> Result<Vec<Stretch>, String> {
    let mut sections = route::read(text)?;
    if !text.contains("# vehicle ") {
        return Ok(sections);
    }
    let mut lines = text
        .lines()
        .filter(|s| s.trim_start().split_whitespace().next() == Some("point"));
    for section in &mut sections {
        for point in &mut section.points {
            let error = || {
                format!(
                    "{} needs a continuous road car recording. Start F3 after entering a car and stop before getting out.",
                    section.name
                )
            };
            let (_, raw) = lines
                .next()
                .and_then(|line| line.split_once("# vehicle "))
                .ok_or_else(error)?;
            let mut parts = raw.split_whitespace();
            let mut xyz = [0f32; 3];
            for v in &mut xyz {
                *v = parts
                    .next()
                    .and_then(|s| s.parse::<f32>().ok())
                    .filter(|x| x.is_finite())
                    .ok_or_else(error)?;
            }
            if parts.next().is_some() || super::distance(xyz, point.place) > 35. {
                return Err(error());
            }
            point.place = xyz;
        }
    }
    Ok(sections)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vehicle_and_camera_use_separate_tracks() {
        let text = "stretch City\npoint 0 0 0 1 0 0\npoint 4 0 40 1 0 0\n";
        let route = route::read(text).unwrap();
        assert_eq!(read(text).unwrap(), route);
        let encoded = write(&route, &[vec![Some([5., 3., 1.]), Some([6., 42., 1.])]]);
        assert_eq!(route::read(&encoded).unwrap(), route);
        assert_eq!(read(&encoded).unwrap()[0].points[1].place, [6., 42., 1.]);
        assert!(read(&encoded.replace("6.000", "NaN")).is_err());
        assert!(read(&write(&route, &[vec![None, None]])).is_err());
    }
}
