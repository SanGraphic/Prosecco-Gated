//! Outfit for names and figures, Figtree for sentences: the launcher's type.

use crate::geometry::Point;
use crate::paint::Sheet;
use crate::palette::Colour;
use ab_glyph::{Font, FontRef, GlyphId, point};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Face {
    /// Outfit: the name, headings and large figures.
    Light,
    Name,
    Strong,
    /// Figtree: everything that is read.
    Read,
    Firm,
    Bold,
}

/// A face at a size, in design units per em.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Type(pub Face, pub f32);

/// Both families are drawn on 1000 units and cut by assets/make_fonts.py.
const EM: f32 = 1000.0;
const CAP: f32 = 0.70;

struct Cut {
    font: FontRef<'static>,
    /// In Figtree all figures take as much as the widest, so that columns
    /// stand still. Outfit's large ones would fall apart that way.
    figure: Option<f32>,
}

fn cut(face: Face) -> &'static Cut {
    static CUTS: LazyLock<[Cut; 6]> = LazyLock::new(|| {
        let files: [&[u8]; 6] = [
            include_bytes!("../assets/Outfit-400.ttf"),
            include_bytes!("../assets/Outfit-500.ttf"),
            include_bytes!("../assets/Outfit-600.ttf"),
            include_bytes!("../assets/Figtree-400.ttf"),
            include_bytes!("../assets/Figtree-500.ttf"),
            include_bytes!("../assets/Figtree-600.ttf"),
        ];
        let mut read = 0;
        files.map(|bytes| {
            read += 1;
            let font = FontRef::try_from_slice(bytes).expect("bundled font");
            let figure = (read > 3)
                .then(|| ('0'..='9').map(|c| font.h_advance_unscaled(font.glyph_id(c))).fold(0.0, f32::max));
            Cut { font, figure }
        })
    });
    &CUTS[face as usize]
}

/// Walks `text`, calling `each` with every glyph and its left edge, and
/// returns the width. Lengths do not depend on the output's resolution, so
/// lines break the same everywhere.
fn walk(text: &str, Type(face, size): Type, mut each: impl FnMut(GlyphId, f32)) -> f32 {
    let Cut { font, figure } = cut(face);
    let unit = size / EM;
    let mut x = 0.0;
    let mut last: Option<(GlyphId, bool)> = None;
    for c in text.chars() {
        let mut id = font.glyph_id(c);
        if id.0 == 0 {
            id = font.glyph_id('?');
        }
        let own = font.h_advance_unscaled(id);
        let fixed = figure.filter(|_| c.is_ascii_digit());
        if let Some((before, was_fixed)) = last && !(fixed.is_some() || was_fixed) {
            x += font.kern_unscaled(before, id);
        }
        let advance = fixed.unwrap_or(own);
        each(id, (x + (advance - own) / 2.0) * unit);
        x += advance;
        last = Some((id, fixed.is_some()));
    }
    x * unit
}

pub fn width(text: &str, of: Type) -> f32 {
    walk(text, of, |_, _| ())
}

/// `text`, cut with an ellipsis when it is wider than `room`.
pub fn trim(text: &str, of: Type, room: f32) -> String {
    if width(text, of) <= room {
        return text.to_owned();
    }
    let mut out = String::new();
    for c in text.chars() {
        out.push(c);
        out.push('…');
        if width(&out, of) > room {
            out.truncate(out.len() - '…'.len_utf8() - c.len_utf8());
            let kept = out.trim_end().len();
            out.truncate(kept);
            if width("…", of) <= room {
                out.push('…');
            }
            return out;
        }
        out.truncate(out.len() - '…'.len_utf8());
    }
    out
}

/// `text` in at most `most` lines no wider than `room`.
pub fn lines(text: &str, of: Type, room: f32, most: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut words = text.split_whitespace().peekable();
    while words.peek().is_some() && out.len() < most {
        if out.len() + 1 == most {
            out.push(trim(&words.by_ref().collect::<Vec<_>>().join(" "), of, room));
            break;
        }
        let mut line = String::new();
        while let Some(&word) = words.peek() {
            let next = if line.is_empty() { word.to_owned() } else { format!("{line} {word}") };
            if width(&next, of) > room {
                if line.is_empty() {
                    line = trim(word, of, room);
                    words.next();
                }
                break;
            }
            line = next;
            words.next();
        }
        out.push(line);
    }
    out
}

/// The baseline that puts capitals and figures in the middle of a row.
pub fn seat(middle: f32, Type(_, size): Type) -> f32 {
    middle + size * CAP / 2.0
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
struct Key {
    face: Face,
    size: u32,
    glyph: u16,
    /// Quarters of a pixel to the right.
    shift: u8,
}

/// A glyph's coverage and where it lies from its pen position.
#[derive(Default)]
struct Stamp {
    left: i32,
    top: i32,
    width: i32,
    cover: Vec<u8>,
}

impl Stamp {
    fn cut(key: Key) -> Self {
        let font = &cut(key.face).font;
        // ab_glyph's scale is ascent to descent, not the em.
        let scale = f32::from_bits(key.size) * font.height_unscaled() / EM;
        let glyph = GlyphId(key.glyph).with_scale_and_position(scale, point(f32::from(key.shift) / 4.0, 0.0));
        let Some(outline) = font.outline_glyph(glyph) else { return Self::default() };
        let bounds = outline.px_bounds();
        let (w, h) = (bounds.width() as usize, bounds.height() as usize);
        let mut cover = vec![0; w * h];
        outline.draw(|x, y, c| {
            if let Some(to) = cover.get_mut(y as usize * w + x as usize) {
                *to = (c.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        });
        Self { left: bounds.min.x as i32, top: bounds.min.y as i32, width: w as i32, cover }
    }
}

thread_local! {
    // The drawing thread sees the same few sizes again and again. Start over
    // when a resize has filled the drawer with sizes nobody needs.
    static STAMPS: RefCell<(HashMap<Key, Stamp>, usize)> = RefCell::default();
}
const DRAWER: usize = 3 << 20;

impl Sheet {
    /// Writes `text` with its baseline starting at `at`. Returns its width.
    pub fn write(&mut self, at: Point, text: &str, of: Type, colour: Colour) -> f32 {
        let s = self.scale();
        let pixels = of.1 * s;
        if !(pixels > 0.0 && pixels <= 1024.0 && at.x.is_finite() && at.y.is_finite()) {
            return width(text, of);
        }
        let y = (at.y * s).round() as i32;
        STAMPS.with_borrow_mut(|(stamps, bytes)| {
            if *bytes > DRAWER {
                stamps.clear();
                *bytes = 0;
            }
            walk(text, of, |glyph, x| {
                let quarters = ((at.x + x) * s * 4.0).round() as i32;
                let key = Key {
                    face: of.0, size: pixels.to_bits(), glyph: glyph.0, shift: quarters.rem_euclid(4) as u8,
                };
                let stamp = stamps.entry(key).or_insert_with(|| {
                    let stamp = Stamp::cut(key);
                    *bytes += stamp.cover.len();
                    stamp
                });
                if stamp.width > 0 {
                    let left = quarters.div_euclid(4) + stamp.left;
                    for (i, &c) in stamp.cover.iter().enumerate() {
                        if c > 0 {
                            let (dx, dy) = (i as i32 % stamp.width, i as i32 / stamp.width);
                            self.dab(left + dx, y + stamp.top + dy, colour, f32::from(c) / 255.0);
                        }
                    }
                }
            })
        })
    }

    /// The same, ending at `at`.
    pub fn write_before(&mut self, at: Point, text: &str, of: Type, colour: Colour) -> f32 {
        let w = width(text, of);
        self.write(Point::new(at.x - w, at.y), text, of, colour);
        w
    }

    /// The same, around `at`.
    pub fn write_around(&mut self, at: Point, text: &str, of: Type, colour: Colour) {
        self.write(Point::new(at.x - width(text, of) / 2.0, at.y), text, of, colour);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Size;
    use crate::palette::TEXT;
    use Face::*;

    const FACES: [Face; 6] = [Light, Name, Strong, Read, Firm, Bold];

    #[test]
    fn figures_stand_still_and_letters_kern() {
        for face in FACES {
            let of = Type(face, 20.0);
            for n in 0..10 * i32::from(matches!(face, Read | Firm | Bold)) {
                assert_eq!(width(&format!("{n}1.{n}"), of), width("00.0", of));
            }
            assert!(width("To", of) < width("T", of) + width("o", of), "{face:?}");
        }
    }

    #[test]
    fn everything_the_panels_say_has_a_glyph() {
        for face in FACES {
            for c in "Prosecco 0123456789.,%×·°–’“”…:?+/()".chars() {
                assert_ne!(cut(face).font.glyph_id(c).0, 0, "{face:?} {c}");
            }
        }
    }

    #[test]
    fn lines_and_trims_never_overflow() {
        let of = Type(Read, 14.0);
        let long = "Your graphics card is the limit here, and that is normal. Donaudampfschifffahrtsgesellschaftskapitän";
        for room in [0.5, 5.0, 40.0, 130.0, 400.0] {
            assert!(width(&trim(long, of, room), of) <= room);
            let out = lines(long, of, room, 3);
            assert!(out.len() <= 3 && out.iter().all(|l| width(l, of) <= room), "{room}: {out:?}");
        }
        assert_eq!(lines("Steady now", of, 500.0, 2), ["Steady now"]);
        assert!(lines("", of, 500.0, 2).is_empty());
    }

    #[test]
    fn capitals_sit_in_the_middle() {
        for face in FACES {
            let of = Type(face, 40.0);
            let mut sheet = Sheet::clear(Size::new(80.0, 60.0), 1.0);
            sheet.write(Point::new(4.0, seat(30.0, of)), "H", of, TEXT);
            let p = sheet.finish();
            let rows: Vec<_> = (0..60).filter(|y| (0..80).any(|x| p.pixels[y * 80 + x][3] > 127)).collect();
            assert!((rows[0] + rows[rows.len() - 1] + 1).abs_diff(60) <= 2, "{face:?} {rows:?}");
        }
    }
}
