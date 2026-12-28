//! The glass: how much of the card's memory is in use.

use crate::geometry::{Point, Rect};
use crate::paint::Sheet;
use crate::palette::{CORAL, Colour, ICE, NIGHT, TEXT};

/// The bowl takes this much of the glass's height, the stem the rest.
const BOWL: f32 = 0.70;

/// Half the bowl's width at `level` (0 at the stem, 1 at the rim), as a
/// share of the glass's: the outline of the launcher's glass.
fn half(level: f32) -> f32 {
    0.5 * level.max(0.004).powf(0.4) * (1.13 - 0.2 * level) / 0.94
}

struct Bowl {
    middle: f32,
    width: f32,
    top: f32,
    height: f32,
}

impl Bowl {
    fn at(&self, level: f32, side: f32) -> Point {
        Point::new(self.middle + side * half(level) * self.width, self.top + (1.0 - level) * self.height)
    }

    /// The wine between two levels.
    fn slice(&self, from: f32, to: f32) -> Vec<Point> {
        const STEPS: usize = 20;
        // Finer towards the bottom, where the bowl turns fastest.
        let level = |i: usize| from + (to - from) * (i as f32 / STEPS as f32).powi(2);
        (0..=STEPS).map(|i| self.at(level(i), -1.0))
            .chain((0..=STEPS).rev().map(|i| self.at(level(i), 1.0)))
            .collect()
    }
}

/// Draws the glass in `rect`. `layers` splits the wine by what it is, from
/// the bottom up, each a share of the whole glass. Without them the part
/// above the line turns coral.
pub fn draw(sheet: &mut Sheet, rect: Rect, level: f32, line: Option<f32>, layers: &[(f32, Colour)]) {
    let thick = (rect.w / 34.0).clamp(1.3, 2.2);
    let bowl = Bowl {
        middle: rect.x + rect.w / 2.0,
        width: rect.w - 2.0 * thick,
        top: rect.y + thick / 2.0,
        height: rect.h * BOWL,
    };
    let level = if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 };
    if layers.is_empty() {
        let safe = line.unwrap_or(1.0);
        sheet.polygon(&bowl.slice(0.0, level.min(safe)), ICE, 1.0);
        if level > safe {
            sheet.polygon(&bowl.slice(safe, level), CORAL, 1.0);
        }
    } else {
        let mut from = 0.0;
        for &(share, colour) in layers {
            let to = (from + share.max(0.0)).min(level);
            if to > from {
                sheet.polygon(&bowl.slice(from, to), colour, 1.0);
                if from > 0.0 {
                    let edge = [bowl.at(from, -1.0), bowl.at(from, 1.0)];
                    sheet.stroke(&edge, 1.2, NIGHT);
                }
            }
            from = to;
        }
    }
    let mut wall = bowl.slice(0.0, 1.0);
    wall.push(wall[0]);
    sheet.stroke(&wall, thick, TEXT);
    let foot = rect.bottom() - thick / 2.0;
    let stem = [Point::new(bowl.middle, bowl.top + bowl.height), Point::new(bowl.middle, foot)];
    sheet.stroke(&stem, thick, TEXT);
    let base = rect.w * 0.30;
    sheet.stroke(&[Point::new(bowl.middle - base, foot), Point::new(bowl.middle + base, foot)], thick, TEXT);
    if let Some(line) = line {
        let (a, b) = (bowl.at(line, -1.0), bowl.at(line, 1.0));
        let out = rect.w * 0.07 + 1.0;
        sheet.stroke(&[Point::new(a.x - out, a.y), Point::new(b.x + out, b.y)], thick, TEXT);
    }
}
