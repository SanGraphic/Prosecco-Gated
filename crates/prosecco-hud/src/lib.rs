//! What Prosecco draws over the game, written for Prosecco: the F9 display
//! ([`perf`]), the F10 menu ([`menu`]) and what appears at the top of the
//! picture ([`notice`]).
//!
//! Each is a plain value that says how large it is and paints itself into a
//! [`Picture`]. Nothing here knows about D3D12, windows, files or the game:
//! `larp-gpu` puts the pictures on the frame and `larp-hle` fills the menu.
//! Lengths are in units of a 1280 x 720 picture.

pub mod geometry;
mod glass;
mod letters;
pub mod menu;
pub mod notice;
mod paint;
mod palette;
pub mod perf;

pub use geometry::{Point, Rect, Size};
pub use menu::MenuView;
pub use notice::Notice;
pub use paint::{Picture, Sheet};
pub use perf::PerfView;

use letters::{Face, Type};

/// Whether one line of the menu's status has room for all of `text`.
pub fn status_fits(text: &str) -> bool {
    menu::status_fits(text)
}

/// A row's warning shows in full: the information panel cuts it after two lines.
pub fn notice_fits(text: &str) -> bool {
    menu::notice_fits(text)
}

/// "18,204".
pub fn count(value: u64) -> String {
    let digits = value.to_string();
    let first = digits.len() % 3;
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && i % 3 == first {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// What holds the frame rate back, in a sentence anyone can read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub says: String,
    /// What would help, if anything would.
    pub tip: Option<String>,
    /// Something is wrong, as opposed to busy.
    pub trouble: bool,
}

/// Keys and what they do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyHint {
    pub keys: Vec<String>,
    pub action: String,
}

/// The card's memory.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Vram {
    pub used: u64,
    /// The line the engine tries to stay under.
    pub safe: Option<u64>,
    /// All the card has: the rim of the glass and the end of the bar.
    pub card: u64,
    /// So little is left that it is worth a warning. The safe line and
    /// Windows' budget are passed in ordinary play.
    pub full: bool,
    /// What fills it, largest first.
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub name: String,
    pub bytes: u64,
}

fn gb(bytes: u64) -> f32 {
    (bytes as f64 / f64::from(1u32 << 30)) as f32
}

impl Vram {
    /// How full the glass is, and where its line is.
    fn levels(&self) -> (f32, Option<f32>) {
        let rim = self.card.max(1) as f64;
        let share = |bytes: u64| ((bytes as f64 / rim) as f32).clamp(0.0, 1.0);
        (share(self.used), self.safe.map(share).filter(|s| *s > 0.0))
    }
}

const KEY: Type = Type(Face::Bold, 13.0);
const KEY_SAYS: Type = Type(Face::Read, 14.0);
const KEY_HEIGHT: f32 = 22.0;

fn key_width(key: &str) -> f32 {
    if arrow(key).is_some() { KEY_HEIGHT } else { (letters::width(key, KEY) + 14.0).max(KEY_HEIGHT) }
}

/// Which way an arrow key points, as a unit vector.
fn arrow(key: &str) -> Option<(f32, f32)> {
    Some(match key {
        "↑" => (0.0, -1.0),
        "↓" => (0.0, 1.0),
        "←" => (-1.0, 0.0),
        "→" => (1.0, 0.0),
        _ => return None,
    })
}

fn hint_width(hint: &KeyHint) -> f32 {
    hint.keys.iter().map(|k| key_width(k) + 4.0).sum::<f32>() + 4.0 + letters::width(&hint.action, KEY_SAYS)
}

/// A key drawn as a key, then its meaning.
fn draw_hint(sheet: &mut Sheet, x: f32, middle: f32, hint: &KeyHint) {
    let mut x = x;
    for key in &hint.keys {
        let w = key_width(key);
        sheet.outline(Rect::new(x, middle - KEY_HEIGHT / 2.0, w, KEY_HEIGHT), 6.0, 1.0, palette::EDGE);
        let at = Point::new(x + w / 2.0, middle);
        if let Some(way) = arrow(key) {
            chevron(sheet, at, way, 4.0, 1.6, palette::TEXT);
        } else {
            sheet.write_around(Point::new(at.x, letters::seat(middle, KEY)), key, KEY, palette::TEXT);
        }
        x += w + 4.0;
    }
    sheet.write(Point::new(x + 4.0, letters::seat(middle, KEY_SAYS)), &hint.action, KEY_SAYS, palette::SOFT);
}

fn chevron(sheet: &mut Sheet, at: Point, (dx, dy): (f32, f32), size: f32, width: f32, colour: palette::Colour) {
    let arm = |side: f32| {
        Point::new(at.x - dx * size / 2.0 + dy * side * size, at.y - dy * size / 2.0 + dx * side * size)
    };
    let tip = Point::new(at.x + dx * size / 2.0, at.y + dy * size / 2.0);
    sheet.stroke(&[arm(1.0), tip, arm(-1.0)], width, colour);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_grouped_in_threes() {
        for (n, s) in [(0, "0"), (999, "999"), (1000, "1,000"), (18204, "18,204"), (1234567, "1,234,567")] {
            assert_eq!(count(n), s);
        }
    }

    #[test]
    fn the_glass_never_overflows_or_divides_by_nothing() {
        let v = Vram { used: u64::MAX, safe: Some(0), card: 0, full: true, parts: vec![] };
        assert_eq!(v.levels(), (1.0, None));
        assert_eq!(Vram::default().levels(), (0.0, None));
    }
}
