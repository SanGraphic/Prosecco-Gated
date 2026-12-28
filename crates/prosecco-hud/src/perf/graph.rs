//! The frame-time line. Its pooling and its marking of slow frames are
//! VODKA's (`larp-overlay/src/perf/graph.rs`, GPL-3.0, skuza and
//! contributors), adapted to Prosecco's sheet and colours.

use crate::geometry::{Point, Rect};
use crate::letters::{Face, Type, seat};
use crate::paint::Sheet;
use crate::palette::{CORAL, ICE, LINE, MUTED};

/// Units of width to a point: about 200 ms of frames are averaged into one,
/// so steady play is a flat line, and a slow frame stands out of it.
const BUCKET: f32 = 4.5;
const AXIS: f32 = 20.0;

/// The points of the line, and the time from which a frame is slow.
fn trace(frames: &[f32], width: f32) -> (Vec<f32>, f32) {
    let mut samples: Vec<_> = frames.iter().copied().filter(|v| v.is_finite() && *v >= 0.0).collect();
    let n = samples.len();
    if n == 0 {
        return (samples, 30.0);
    }
    // Pooling maxima biases the median upwards, so the raw frames come first.
    let mut sorted = samples.clone();
    sorted.sort_unstable_by(f32::total_cmp);
    let median = sorted[n / 2] / 2.0 + sorted[(n - 1) / 2] / 2.0;
    let threshold = 30.0_f32.max(1.5 * median);
    let buckets = ((width / BUCKET).round() as usize).clamp(24, 64);
    if n > buckets {
        for i in 0..buckets {
            let bucket = &samples[i * n / buckets..(i + 1) * n / buckets];
            let most = bucket.iter().copied().fold(0.0, f32::max);
            samples[i] = if most > threshold {
                most
            } else {
                (bucket.iter().map(|&v| f64::from(v)).sum::<f64>() / bucket.len() as f64) as f32
            };
        }
        samples.truncate(buckets);
    }
    (samples, threshold)
}

/// The runs of samples over `threshold`, first and last.
fn peaks(samples: &[f32], threshold: f32) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (i, _) in samples.iter().enumerate().filter(|(_, v)| **v > threshold) {
        match out.last_mut() {
            Some((_, last)) if *last + 1 == i => *last = i,
            _ => out.push((i, i)),
        }
    }
    out
}

/// The line of one peak, from where it leaves `base` to where it returns.
fn cap(points: &[Point], (first, last): (usize, usize), base: f32) -> Vec<Point> {
    let crossing = |a: Point, b: Point| {
        // Subpixel differences can round to the same coordinate.
        let part = if a.y == b.y { 0.5 } else { (base - a.y) / (b.y - a.y) };
        Point::new(a.x + (b.x - a.x) * part, base)
    };
    let mut path = Vec::with_capacity(last - first + 5);
    if first > 0 {
        path.push(crossing(points[first - 1], points[first]));
    }
    path.extend_from_slice(&points[first..=last]);
    if last + 1 < points.len() {
        path.push(crossing(points[last], points[last + 1]));
    }
    path
}

/// Draws the last frames into `rect`, with a scale in milliseconds beside them if `scale`.
pub(super) fn draw(sheet: &mut Sheet, rect: Rect, frames: &[f32], scale: bool) {
    let axis = if scale { AXIS } else { 0.0 };
    let plot = Rect::new(rect.x + axis, rect.y, rect.w - axis, rect.h);
    let (samples, threshold) = trace(frames, plot.w);
    let longest = samples.iter().copied().fold(0.0, f32::max);
    // Ordinary frames stay readable when a loading stall hits the ceiling.
    let top = (longest * 1.1).clamp(46.0, 100.0);
    let y = |v: f32| (plot.bottom() - v / top * plot.h).clamp(plot.y, plot.bottom());
    if scale {
        let of = Type(Face::Read, 11.0);
        let mut above = f32::MIN;
        for (time, label) in [(33.3, "33"), (16.7, "17")] {
            // A low graph has no room for both.
            if y(time) - above >= 11.0 {
                sheet.write(Point::new(rect.x, seat(y(time), of)), label, of, MUTED);
                above = y(time);
            }
            sheet.fill(Rect::new(plot.x, y(time) - 0.5, plot.w, 1.0), 0.0, LINE);
        }
    }
    sheet.fill(Rect::new(plot.x, plot.bottom() - 1.0, plot.w, 1.0), 0.0, LINE);
    if samples.len() < 2 {
        return;
    }
    let step = (plot.w - 2.0) / (samples.len() - 1) as f32;
    let points: Vec<_> = samples.iter().enumerate()
        .map(|(i, &v)| Point::new(plot.x + 1.0 + i as f32 * step, y(v))).collect();
    let base = y(threshold);
    sheet.within(plot, |sheet| {
        let mut fill = points.clone();
        fill.push(Point::new(points[points.len() - 1].x, plot.bottom()));
        fill.push(Point::new(points[0].x, plot.bottom()));
        sheet.polygon(&fill, ICE, 0.14);
        sheet.stroke(&points, 1.2, ICE);
        for peak in peaks(&samples, threshold) {
            let path = cap(&points, peak, base);
            let mut fill = path.clone();
            fill.push(Point::new(path[path.len() - 1].x, base));
            fill.push(Point::new(path[0].x, base));
            sheet.polygon(&fill, CORAL, 0.35);
            sheet.within(Rect::new(plot.x, plot.y, plot.w, (base - plot.y).max(0.0)), |sheet| {
                sheet.stroke(&path, 1.4, CORAL);
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steady_play_is_flat_and_hitches_survive() {
        let mut frames = vec![33.0; 360];
        for i in (0..360).step_by(4) {
            frames[i] = 37.0;
        }
        frames[200] = 90.0;
        let (samples, threshold) = trace(&frames, 320.0);
        assert_eq!(threshold, 49.5);
        assert_eq!(peaks(&samples, threshold).len(), 1);
        assert!(samples.contains(&90.0));
        let calm = samples.iter().filter(|&&v| v < threshold);
        assert!(calm.clone().all(|v| (33.0..36.0).contains(v)), "{samples:?}");
        assert_eq!(calm.count(), samples.len() - 1);
    }

    #[test]
    fn peaks_meet_the_threshold_and_stop_at_the_edges() {
        let samples = [40.0, 20.0, 50.0, 10.0, 40.0, 45.0];
        let points: Vec<_> = samples.iter().enumerate().map(|(i, v)| Point::new(i as f32 * 12.0, 50.0 - v)).collect();
        let found = peaks(&samples, 30.0);
        assert_eq!(found, [(0, 0), (2, 2), (4, 5)]);
        assert_eq!(cap(&points, found[0], 20.0), [points[0], Point::new(6.0, 20.0)]);
        assert_eq!(cap(&points, found[2], 20.0), [Point::new(44.0, 20.0), points[4], points[5]]);
    }

    #[test]
    fn nothing_to_show_is_no_trouble() {
        assert_eq!(trace(&[], 300.0), (vec![], 30.0));
        assert!(trace(&[f32::NAN, -1.0, f32::INFINITY], 300.0).0.is_empty());
    }
}
