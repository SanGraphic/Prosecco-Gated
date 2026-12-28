//! What appears at the top of the picture without being asked for.

use crate::geometry::{Point, Rect, Size};
use crate::letters::{Face, Type, lines, seat, trim, width};
use crate::paint::{Picture, Sheet};
use crate::palette::{CORAL, Colour, EDGE, ICE, LINE, MUTED, SOFT, TEXT};
use crate::{KeyHint, Verdict, count, draw_hint, glass, hint_width};

#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    /// Something hurts the frame rate, and what helps.
    Trouble { headline: String, detail: String, keys: Vec<KeyHint> },
    /// What holds the frame rate back, on one line.
    Verdict(Verdict),
    /// Work before or during play.
    Progress { headline: String, detail: Option<String>, done: Option<(u64, u64)>, warning: Option<String> },
    /// F2: the last minute was kept.
    Moment { number: u32, seconds_left: u32, tags: Vec<String>, chosen: Option<usize> },
}

const HEAD: Type = Type(Face::Name, 21.0);
const BODY: Type = Type(Face::Read, 15.0);
const FIRM: Type = Type(Face::Firm, 15.0);
const PILL: Type = Type(Face::Firm, 14.5);

/// The most a notice is ever wide.
const WIDTH: f32 = 446.0;

impl Notice {
    /// Its size with room for at most `most` across.
    pub fn size(&self, most: f32) -> Size {
        self.paint(most, &mut None)
    }

    pub fn draw(&self, scale: f32, most: f32, opacity: u32) -> Picture {
        let mut sheet = Sheet::panel(self.size(most), scale, opacity, self.corner());
        self.paint(most, &mut Some(&mut sheet));
        sheet.finish()
    }

    fn corner(&self) -> f32 {
        if matches!(self, Self::Verdict(_)) { 19.0 } else { 18.0 }
    }

    fn paint(&self, most: f32, sheet: &mut Option<&mut Sheet>) -> Size {
        let most = most.max(1.0);
        match self {
            Self::Trouble { headline, detail, keys } => trouble(headline, detail, keys, most, sheet),
            Self::Verdict(v) => verdict(v, most, sheet),
            Self::Progress { headline, detail, done, warning } => {
                progress(headline, detail.as_deref(), *done, warning.as_deref(), most, sheet)
            }
            Self::Moment { number, seconds_left, tags, chosen } => {
                moment(*number, *seconds_left, tags, *chosen, most, sheet)
            }
        }
    }
}

type Target<'a, 'b> = Option<&'a mut &'b mut Sheet>;

fn text(sheet: Target, x: f32, y: f32, what: &str, of: Type, colour: Colour) {
    if let Some(s) = sheet {
        s.write(Point::new(x, y), what, of, colour);
    }
}

/// A glass that is too full, then what is wrong and what to do.
fn trouble(headline: &str, detail: &str, keys: &[KeyHint], most: f32, sheet: &mut Option<&mut Sheet>) -> Size {
    const X: f32 = 68.0;
    let w = WIDTH.min(most);
    let room = (w - X - 20.0).max(0.0);
    let mut y = 32.0;
    for line in lines(headline, HEAD, room, 2) {
        text(sheet.as_mut(), X, y, &line, HEAD, CORAL);
        y += 25.0;
    }
    y -= 2.0;
    for line in lines(detail, BODY, room, 3) {
        text(sheet.as_mut(), X, y, &line, BODY, SOFT);
        y += 20.0;
    }
    if !keys.is_empty() {
        y += 10.0;
        let mut x = X;
        for key in keys {
            let wide = hint_width(key);
            if x > X && x + wide > w - 20.0 {
                x = X;
                y += 28.0;
            }
            if let Some(s) = sheet {
                draw_hint(s, x, y, key);
            }
            x += wide + 18.0;
        }
        y += 22.0;
    }
    let h = y.max(84.0);
    if let Some(s) = sheet {
        glass::draw(s, Rect::new(20.0, 18.0, 30.0, 52.0), 0.97, Some(0.72), &[]);
    }
    Size::new(w, h)
}

fn verdict(v: &Verdict, most: f32, sheet: &mut Option<&mut Sheet>) -> Size {
    const X: f32 = 34.0;
    let says = trim(&v.says, FIRM, (most - X - 18.0).max(0.0));
    let mut end = X + width(&says, FIRM);
    let y = seat(19.0, FIRM);
    let colour = if v.trouble { CORAL } else { ICE };
    if let Some(s) = sheet {
        s.dot(Point::new(20.0, 19.0), 4.0, colour);
    }
    text(sheet.as_mut(), X, y, &says, FIRM, TEXT);
    if let Some(tip) = &v.tip && says == v.says {
        let tip = trim(tip, BODY, (most - end - 10.0 - 18.0).max(0.0));
        if !tip.is_empty() {
            text(sheet.as_mut(), end + 10.0, y, &tip, BODY, SOFT);
            end += 10.0 + width(&tip, BODY);
        }
    }
    Size::new((end + 18.0).min(most), 38.0)
}

/// The glass fills as the work gets done.
fn progress(
    headline: &str, detail: Option<&str>, done: Option<(u64, u64)>, warning: Option<&str>, most: f32,
    sheet: &mut Option<&mut Sheet>,
) -> Size {
    const X: f32 = 74.0;
    let w = WIDTH.min(most);
    let room = (w - X - 20.0).max(0.0);
    let done = done.filter(|&(_, all)| all > 0).map(|(ready, all)| (ready.min(all), all));
    let mut title = room;
    if let Some((ready, all)) = done {
        let percent = format!("{}%", u128::from(ready) * 100 / u128::from(all));
        let wide = width(&percent, HEAD);
        title -= wide + 12.0;
        text(sheet.as_mut(), w - 20.0 - wide, 33.0, &percent, HEAD, ICE);
    }
    text(sheet.as_mut(), X, 33.0, &trim(headline, HEAD, title), HEAD, TEXT);
    let mut y = 56.0;
    for line in lines(detail.unwrap_or("Slow once, so that driving is not."), BODY, room, 2) {
        text(sheet.as_mut(), X, y, &line, BODY, SOFT);
        y += 20.0;
    }
    if let Some((ready, all)) = done {
        let line = trim(&format!("{} of {} ready", count(ready), count(all)), BODY, room);
        text(sheet.as_mut(), X, y, &line, BODY, MUTED);
        y += 20.0;
    }
    if let Some(warning) = warning {
        for line in lines(warning, BODY, room, 2) {
            text(sheet.as_mut(), X, y, &line, BODY, CORAL);
            y += 20.0;
        }
    }
    let h = (y + 2.0).max(94.0);
    if let Some(s) = sheet {
        let level = done.map_or(0.12, |(ready, all)| (ready as f64 / all as f64) as f32);
        glass::draw(s, Rect::new(20.0, 16.0, 36.0, 62.0), level, None, &[]);
    }
    Size::new(w, h)
}

fn moment(
    number: u32, left: u32, tags: &[String], chosen: Option<usize>, most: f32, sheet: &mut Option<&mut Sheet>,
) -> Size {
    const X: f32 = 20.0;
    const H: f32 = 34.0;
    let w = WIDTH.min(most);
    let room = (w - 2.0 * X).max(0.0);
    text(sheet.as_mut(), X, 34.0, &trim(&format!("Moment {number} kept"), HEAD, room), HEAD, TEXT);
    let hides = format!("Hides in {left} s");
    if width(&hides, BODY) + 190.0 < room {
        text(sheet.as_mut(), w - X - width(&hides, BODY), 33.0, &hides, BODY, MUTED);
    }
    let mut y = 58.0;
    let says = match chosen.and_then(|i| tags.get(i)) {
        Some(tag) => format!("Noted: {}. It goes in your report.", tag.to_lowercase()),
        None => "The last 60 seconds are safe. Say what it was with a number, or just drive.".into(),
    };
    for line in lines(&says, BODY, room, 2) {
        text(sheet.as_mut(), X, y, &line, BODY, SOFT);
        y += 20.0;
    }
    y -= 4.0;
    let mut x = X;
    for (i, tag) in tags.iter().enumerate() {
        let key = (i + 1).to_string();
        let wide = 11.0 + width(&key, PILL) + 8.0 + width(tag, PILL) + 11.0;
        if x > X && x + wide > w - X {
            x = X;
            y += H + 8.0;
        }
        if let Some(s) = sheet {
            let pill = Rect::new(x, y, wide, H);
            let on = chosen == Some(i);
            if on {
                s.fill(pill, H / 2.0, LINE);
            }
            s.outline(pill, H / 2.0, 1.0, if on { ICE } else { EDGE });
            let base = seat(y + H / 2.0, PILL);
            let after = s.write(Point::new(x + 11.0, base), &key, PILL, ICE);
            s.write(Point::new(x + 19.0 + after, base), tag, PILL, TEXT);
        }
        x += wide + 8.0;
    }
    Size::new(w, y + if tags.is_empty() { 8.0 } else { H + 18.0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<Notice> {
        let long = "Something rather long happened here and it keeps going on ".repeat(6);
        let key = |k: &str, a: &str| KeyHint { keys: vec![k.into()], action: a.into() };
        vec![
            Notice::Trouble {
                headline: "Graphics memory is almost full".into(), detail: long.clone(),
                keys: vec![key("F10", "Settings"), key("F11", "Not now")],
            },
            Notice::Verdict(Verdict { says: long.clone(), tip: Some(long.clone()), trouble: true }),
            Notice::Verdict(Verdict { says: "Steady.".into(), tip: Some("Nothing to do.".into()), trouble: false }),
            Notice::Progress { headline: long.clone(), detail: None, done: Some((u64::MAX, u64::MAX)), warning: Some(long) },
            Notice::Progress { headline: "Filling the glass".into(), detail: None, done: Some((0, 0)), warning: None },
            Notice::Moment {
                number: 2, seconds_left: 5, chosen: Some(9),
                tags: ["Stutter", "Blurry", "Flashing", "Looks wrong"].map(String::from).into(),
            },
        ]
    }

    #[test]
    fn notices_fit_the_room_they_get() {
        for notice in all() {
            for most in [120.0, 320.0, 700.0, 1280.0] {
                let size = notice.size(most);
                assert!(size.width <= most && size.height < 420.0, "{notice:?} {size:?}");
                let p = notice.draw(0.9, most, 80);
                assert_eq!((p.width, p.height), ((size.width * 0.9).round() as u32, (size.height * 0.9).round() as u32));
            }
        }
    }

    #[test]
    fn progress_without_a_total_shows_no_percent() {
        let at = |done| Notice::Progress { headline: "Checking".into(), detail: None, done, warning: None }.size(500.0);
        assert_eq!(at(None), at(Some((3, 0))));
        assert!(at(Some((1, 2))).height > at(None).height);
    }
}
