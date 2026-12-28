//! Shapes and glyphs painted over one another into a premultiplied picture.

use crate::geometry::{Point, Rect, Size};
use crate::palette::{Colour, NIGHT};

/// A drawn panel: rows from top to bottom, colour already multiplied by alpha.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[u8; 4]>,
}

/// Paints in design units onto a picture `scale` times as fine.
pub struct Sheet {
    scale: f32,
    width: i32,
    height: i32,
    pixels: Vec<[u8; 4]>,
    clip: [i32; 4],
}

/// The largest picture a panel may ask for.
const MOST: u64 = 8192 * 4320;

/// How solid a panel is for the player's opacity setting. Below about 80%
/// of the way the words stop being readable over a bright street, so the
/// setting's range is squeezed into the top of the scale.
fn solidity(percent: u32) -> f32 {
    (0.80 + 0.20 * (percent.clamp(40, 100) - 40) as f32 / 50.0).min(1.0)
}

impl Sheet {
    /// An empty, see-through sheet. A size that makes no sense gives one pixel
    /// that nothing can be painted on.
    pub fn clear(size: Size, scale: f32) -> Self {
        let sane = |v: f32| v.is_finite() && v > 0.0;
        let (w, h) = ((size.width * scale).round().max(1.0), (size.height * scale).round().max(1.0));
        let fits = sane(size.width) && sane(size.height) && sane(scale)
            && w <= 16384.0 && h <= 16384.0 && w as u64 * h as u64 <= MOST;
        let (width, height) = if fits { (w as i32, h as i32) } else { (1, 1) };
        Self {
            scale: if fits { scale } else { 1.0 },
            width,
            height,
            pixels: vec![[0; 4]; width as usize * height as usize],
            clip: if fits { [0, 0, width, height] } else { [0; 4] },
        }
    }

    /// A panel with round corners.
    pub fn panel(size: Size, scale: f32, percent: u32, corner: f32) -> Self {
        let mut sheet = Self::clear(size, scale);
        // Follow the rounded pixel size, so that no edge is left half covered.
        let whole = Rect::new(0.0, 0.0, sheet.width as f32 / sheet.scale, sheet.height as f32 / sheet.scale);
        sheet.shape(whole, corner, None, NIGHT, solidity(percent));
        sheet
    }

    pub fn finish(self) -> Picture {
        Picture { width: self.width as u32, height: self.height as u32, pixels: self.pixels }
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Lays `colour` over one pixel.
    pub(crate) fn dab(&mut self, x: i32, y: i32, colour: Colour, cover: f32) {
        let [l, t, r, b] = self.clip;
        if x < l || x >= r || y < t || y >= b || cover.is_nan() || cover <= 0.0 {
            return;
        }
        over(&mut self.pixels[(y * self.width + x) as usize], colour, cover);
    }

    /// Paints with everything outside `rect` left as it is.
    pub fn within(&mut self, rect: Rect, paint: impl FnOnce(&mut Self)) {
        let before = self.clip;
        let edge = |v: f32| (v * self.scale).round() as i32;
        self.clip = [
            before[0].max(edge(rect.x)), before[1].max(edge(rect.y)),
            before[2].min(edge(rect.right())), before[3].min(edge(rect.bottom())),
        ];
        paint(self);
        self.clip = before;
    }

    pub fn fill(&mut self, rect: Rect, corner: f32, colour: Colour) {
        self.shape(rect, corner, None, colour, 1.0);
    }

    pub fn tint(&mut self, rect: Rect, corner: f32, colour: Colour, strength: f32) {
        self.shape(rect, corner, None, colour, strength);
    }

    /// A line `width` thick just inside the edge.
    pub fn outline(&mut self, rect: Rect, corner: f32, width: f32, colour: Colour) {
        self.shape(rect, corner, Some(width), colour, 1.0);
    }

    pub fn dot(&mut self, at: Point, radius: f32, colour: Colour) {
        self.fill(Rect::around(at, radius), radius, colour);
    }

    /// A round-cornered rectangle by its distance field; whole runs inside
    /// it skip the arithmetic.
    fn shape(&mut self, rect: Rect, corner: f32, stroke: Option<f32>, colour: Colour, strength: f32) {
        let s = self.scale;
        let all = [rect.x, rect.y, rect.w, rect.h, corner, strength];
        if !all.iter().all(|v| v.is_finite()) || rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        let (hw, hh) = (rect.w * s / 2.0, rect.h * s / 2.0);
        let (cx, cy) = (rect.x * s + hw, rect.y * s + hh);
        let r = (corner * s).clamp(0.0, hw.min(hh));
        let line = stroke.map(|w| (w * s).max(1.0));
        let [l, t, rr, b] = self.clip;
        let (x0, x1) = (((cx - hw).floor() as i32).max(l), ((cx + hw).ceil() as i32).min(rr));
        let (y0, y1) = (((cy - hh).floor() as i32).max(t), ((cy + hh).ceil() as i32).min(b));
        if x0 >= x1 {
            return;
        }
        let cover = |x: i32, y: i32| {
            let (px, py) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
            // Straight edges cover by overlap, so that thin bars keep their weight.
            let span = |c: f32, half: f32| ((c + 0.5).min(half) - (c - 0.5).max(-half)).clamp(0.0, 1.0);
            let flat = span(px, hw) * span(py, hh);
            let (dx, dy) = (px.abs() - (hw - r), py.abs() - (hh - r));
            let round = if dx > 0.0 && dy > 0.0 { (r - dx.hypot(dy) + 0.5).clamp(0.0, 1.0) } else { 1.0 };
            let outer = flat * round;
            let Some(line) = line else { return outer };
            let d = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
            outer * (d + line + 0.5).clamp(0.0, 1.0)
        };
        for y in y0..y1 {
            let deep = {
                let py = (y as f32 + 0.5 - cy).abs();
                // The run of columns that is covered whole on this row.
                if line.is_some() || py > hh - 1.0 {
                    x1..x1
                } else {
                    let inset = if py > hh - r { r } else { 1.0 };
                    let a = ((cx - hw + inset).ceil() as i32).clamp(x0, x1);
                    a..((cx + hw - inset).floor() as i32).clamp(a, x1)
                }
            };
            for x in (x0..deep.start).chain(deep.end..x1) {
                self.dab(x, y, colour, cover(x, y) * strength);
            }
            let row = (y * self.width) as usize;
            for pixel in &mut self.pixels[row + deep.start as usize..row + deep.end as usize] {
                over(pixel, colour, strength);
            }
        }
    }

    /// A closed shape. Each row is cut four times and each cut covers its
    /// columns exactly.
    pub fn polygon(&mut self, points: &[Point], colour: Colour, strength: f32) {
        const CUTS: i32 = 4;
        if points.len() < 3 || points.iter().any(|p| !p.x.is_finite() || !p.y.is_finite()) {
            return;
        }
        let s = self.scale;
        let (mut top, mut bottom) = (f32::MAX, f32::MIN);
        for p in points {
            (top, bottom) = (top.min(p.y * s), bottom.max(p.y * s));
        }
        let [l, t, r, b] = self.clip;
        let mut row = vec![0.0f32; (r - l).max(0) as usize];
        let mut cuts = Vec::new();
        for y in (top.floor() as i32).max(t)..(bottom.ceil() as i32).min(b) {
            row.fill(0.0);
            for cut in 0..CUTS {
                let at = y as f32 + (cut as f32 + 0.5) / CUTS as f32;
                cuts.clear();
                for (i, a) in points.iter().enumerate() {
                    let c = points[(i + 1) % points.len()];
                    let (ay, cy) = (a.y * s, c.y * s);
                    if (ay <= at) != (cy <= at) {
                        cuts.push(a.x * s + (at - ay) / (cy - ay) * (c.x - a.x) * s);
                    }
                }
                cuts.sort_unstable_by(f32::total_cmp);
                for pair in cuts.chunks_exact(2) {
                    let (from, to) = (pair[0].max(l as f32), pair[1].min(r as f32));
                    for x in from.floor() as i32..to.ceil() as i32 {
                        let part = (to.min(x as f32 + 1.0) - from.max(x as f32)).max(0.0);
                        row[(x - l) as usize] += part / CUTS as f32;
                    }
                }
            }
            for (i, &cover) in row.iter().enumerate() {
                if cover > 0.0 {
                    self.dab(l + i as i32, y, colour, cover.min(1.0) * strength);
                }
            }
        }
    }

    /// A line through `points` with round joins and ends.
    pub fn stroke(&mut self, points: &[Point], width: f32, colour: Colour) {
        let s = self.scale;
        if points.iter().any(|p| !p.x.is_finite() || !p.y.is_finite()) || !width.is_finite() {
            return;
        }
        let half = (width * s).max(1.0) / 2.0;
        let reach = half + 1.0;
        let at: Vec<[f32; 2]> = points.iter().map(|p| [p.x * s, p.y * s]).collect();
        let [l, t, r, b] = self.clip;
        let (mut x0, mut y0, mut x1, mut y1) = (r, b, l, t);
        for [x, y] in &at {
            (x0, x1) = (x0.min((x - reach).floor() as i32), x1.max((x + reach).ceil() as i32));
            (y0, y1) = (y0.min((y - reach).floor() as i32), y1.max((y + reach).ceil() as i32));
        }
        let (x0, x1) = (x0.max(l), x1.min(r));
        for y in y0.max(t)..y1.min(b) {
            let py = y as f32 + 0.5;
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let near = at.windows(2).fold(f32::MAX, |near, w| {
                    let ([ax, ay], [bx, by]) = (w[0], w[1]);
                    // Most of the segments are nowhere near this pixel.
                    if py < ay.min(by) - reach || py > ay.max(by) + reach {
                        return near;
                    }
                    let (dx, dy) = (bx - ax, by - ay);
                    let long = dx * dx + dy * dy;
                    let k = if long > 0.0 { (((px - ax) * dx + (py - ay) * dy) / long).clamp(0.0, 1.0) } else { 0.0 };
                    near.min((px - ax - k * dx).hypot(py - ay - k * dy))
                });
                self.dab(x, y, colour, (half - near + 0.5).clamp(0.0, 1.0));
            }
        }
    }
}

fn over(pixel: &mut [u8; 4], Colour(rgb): Colour, cover: f32) {
    if cover >= 1.0 {
        *pixel = [rgb[0], rgb[1], rgb[2], 255];
        return;
    }
    let keep = 1.0 - cover;
    let mix = |new: u8, old: u8| (f32::from(new) * cover + f32::from(old) * keep).round() as u8;
    *pixel = [mix(rgb[0], pixel[0]), mix(rgb[1], pixel[1]), mix(rgb[2], pixel[2]), mix(255, pixel[3])];
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{CORAL, ICE};

    fn alpha(p: &Picture, x: u32, y: u32) -> u8 {
        p.pixels[(y * p.width + x) as usize][3]
    }

    #[test]
    fn a_panel_is_round_and_as_solid_as_asked() {
        for (percent, solid) in [(40, 204), (80, 245), (90, 255), (100, 255)] {
            let p = Sheet::panel(Size::new(80.0, 60.0), 1.0, percent, 12.0).finish();
            assert_eq!(alpha(&p, 40, 30), solid);
            assert_eq!(alpha(&p, 0, 0), 0);
            assert_eq!(alpha(&p, 0, 30), solid);
        }
    }

    #[test]
    fn colour_never_exceeds_alpha() {
        let mut sheet = Sheet::panel(Size::new(90.0, 70.0), 1.37, 60, 9.0);
        sheet.dot(Point::new(30.2, 30.7), 11.3, ICE);
        sheet.outline(Rect::new(3.3, 4.1, 60.0, 40.0), 8.0, 1.5, CORAL);
        sheet.polygon(&[Point::new(5.0, 60.0), Point::new(44.0, 3.0), Point::new(80.0, 66.0)], ICE, 0.5);
        sheet.stroke(&[Point::new(2.0, 2.0), Point::new(70.0, 50.0)], 3.0, CORAL);
        for [r, g, b, a] in sheet.finish().pixels {
            assert!(r <= a && g <= a && b <= a);
        }
    }

    #[test]
    fn thin_bars_keep_their_weight_anywhere() {
        let ink = |x: f32| -> f32 {
            let mut sheet = Sheet::clear(Size::new(20.0, 10.0), 1.0);
            sheet.fill(Rect::new(x, 2.0, 0.6, 5.0), 0.0, ICE);
            sheet.finish().pixels.iter().map(|p| f32::from(p[3]) / 255.0).sum()
        };
        for x in [3.0, 3.3, 3.7] {
            assert!((ink(x) - 3.0).abs() < 0.05, "{}", ink(x));
        }
    }

    #[test]
    fn nonsense_never_allocates_or_panics() {
        for (size, scale) in [
            (Size::new(f32::NAN, 5.0), 1.0), (Size::new(1e9, 1e9), 1.0), (Size::new(5.0, 5.0), 0.0),
            (Size::new(-3.0, 5.0), 1.0), (Size::new(5.0, 5.0), f32::INFINITY),
        ] {
            let mut sheet = Sheet::panel(size, scale, 100, 4.0);
            sheet.fill(Rect::new(0.0, 0.0, 9.0, 9.0), 1.0, ICE);
            assert_eq!(sheet.finish().pixels, [[0; 4]]);
        }
        let mut sheet = Sheet::clear(Size::new(10.0, 10.0), 1.0);
        sheet.fill(Rect::new(f32::NAN, 0.0, 9.0, 9.0), 1.0, ICE);
        sheet.polygon(&[Point::new(f32::INFINITY, 0.0); 4], ICE, 1.0);
        sheet.stroke(&[Point::new(0.0, f32::NAN), Point::new(3.0, 3.0)], 1.0, ICE);
        assert!(sheet.finish().pixels.iter().all(|p| p[3] == 0));
    }

    #[test]
    fn painting_stays_inside_the_window() {
        let mut sheet = Sheet::clear(Size::new(20.0, 20.0), 2.0);
        sheet.within(Rect::new(5.0, 5.0, 5.0, 5.0), |s| s.fill(Rect::new(0.0, 0.0, 20.0, 20.0), 3.0, ICE));
        let p = sheet.finish();
        assert_eq!(p.pixels.iter().filter(|p| p[3] > 0).count(), 100);
        assert_eq!((alpha(&p, 10, 10), alpha(&p, 19, 19), alpha(&p, 20, 20)), (255, 255, 0));
    }
}
