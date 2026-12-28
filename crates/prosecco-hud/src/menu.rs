//! The F10 menu: a card down the left side, so the game stays in view while
//! you change it. Every row says when a change counts, and whatever waits
//! for the next start stays listed until it has happened.

use crate::geometry::{Point, Rect, Size};
use crate::letters::{Face, Type, lines, seat, trim, width};
use crate::paint::{Picture, Sheet};
use crate::palette::{CARD, CORAL, Colour, EDGE, ICE, INK, LINE, MUTED, SOFT, TEXT};
use crate::{KeyHint, Verdict, Vram, chevron, draw_hint, gb, glass, hint_width};

/// The card's size; it is always the same.
pub const SIZE: Size = Size::new(560.0, 640.0);

#[derive(Debug, Clone, PartialEq, Default)]
pub struct MenuView {
    pub version: String,
    pub tabs: Vec<String>,
    pub tab: usize,
    pub fps: Option<f32>,
    pub vram: Option<Vram>,
    pub verdict: Option<Verdict>,
    pub rows: Vec<Row>,
    /// The selected setting, as an index in `rows`.
    pub selected: usize,
    /// How far the list is scrolled.
    pub scroll: f32,
    pub info: Info,
    /// What just happened.
    pub status: Option<Status>,
    /// Saved, and not in the running game yet.
    pub waiting: Vec<Waiting>,
    pub hints: Vec<KeyHint>,
    /// What lies under the pointer, to light it.
    pub hover: Option<Target>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    /// `apart` starts a new part of the page.
    Heading { title: String, note: Option<String>, apart: bool },
    Setting(Setting),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Setting {
    pub label: String,
    pub control: Control,
    /// Differs from its default.
    pub changed: bool,
    pub note: Note,
}

/// The line under a setting's name.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Note {
    pub text: String,
    pub tone: Tone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tone {
    #[default]
    Quiet,
    /// Chosen, but not running yet.
    Waiting,
    /// The choice does not do what it says.
    Problem,
}

impl Note {
    pub fn quiet(text: impl Into<String>) -> Self {
        Self { text: text.into(), tone: Tone::Quiet }
    }

    pub fn waiting(text: impl Into<String>) -> Self {
        Self { text: text.into(), tone: Tone::Waiting }
    }

    pub fn problem(text: impl Into<String>) -> Self {
        Self { text: text.into(), tone: Tone::Problem }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Control {
    Stepper { value: String, index: usize, count: usize },
    Switch(bool),
    Slider { value: String, fraction: f32 },
    Key { text: String, listening: bool },
    Button(String),
    /// Shown, not changeable here.
    Fixed(String),
}

/// What the selected setting is about.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Info {
    pub title: String,
    /// What to do about a choice that does not work.
    pub notice: Option<String>,
    pub about: String,
    /// "Usually", "Balanced".
    pub facts: Vec<(String, String)>,
    /// It can go back to its default.
    pub reset: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub text: String,
    pub problem: bool,
}

/// A saved change that this run does not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub label: String,
    pub now: String,
    pub next: String,
}

/// What the pointer is on. Rows are indices in [`MenuView::rows`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Target {
    Tab(usize),
    Close,
    /// A setting, beside its control.
    Row(usize),
    Previous(usize),
    Next(usize),
    Switch(usize),
    /// A slider, and the fraction the pointer means.
    Slider(usize, f32),
    /// A key binding or a button.
    Press(usize),
    Reset,
    /// The scroll bar, and the scroll the pointer means.
    Scrollbar(f32),
}

const X: f32 = 30.0;
const END: f32 = SIZE.width - X;
const CLOSE: Point = Point::new(SIZE.width - 34.0, 34.0);
const TABS: f32 = 112.0;
const TAB: Type = Type(Face::Firm, 16.0);
const LIST: Rect = Rect::new(14.0, 134.0, SIZE.width - 28.0, 346.0);
const STRIP: f32 = 54.0;
const INFO: f32 = LIST.y + LIST.h;
const KEYS: f32 = SIZE.height - 24.0;
const ROW: f32 = 54.0;
const LABEL: Type = Type(Face::Firm, 16.5);
const VALUE: Type = Type(Face::Bold, 15.5);
const NOTE: Type = Type(Face::Read, 13.5);
const BODY: Type = Type(Face::Read, 14.5);
const KNOB: f32 = 15.0;
const VALUE_ROOM: f32 = 138.0;
const RESET: Rect = Rect::new(END - 116.0, INFO + 10.0, 116.0, 28.0);

/// Where the controls' right edges stand in a row.
const RIGHT: f32 = END - 6.0;

fn knob(previous: bool, y: f32) -> Point {
    let x = if previous { RIGHT - 3.0 * KNOB - VALUE_ROOM } else { RIGHT - KNOB };
    Point::new(x, y)
}

fn track(y: f32) -> Rect {
    Rect::new(RIGHT - 60.0 - 150.0, y - 3.0, 150.0, 6.0)
}

fn slot(control: &Control, y: f32) -> Rect {
    let wide = match control {
        Control::Switch(_) => 50.0,
        Control::Key { text, .. } | Control::Button(text) => (width(text, VALUE) + 30.0).clamp(64.0, 230.0),
        Control::Slider { .. } => 60.0 + 150.0 + 12.0,
        Control::Stepper { .. } => 4.0 * KNOB + VALUE_ROOM,
        Control::Fixed(_) => 230.0,
    };
    Rect::new(RIGHT - wide, y - 16.0, wide, 32.0)
}

fn fraction(x: f32) -> f32 {
    let t = track(0.0);
    ((x - t.x) / t.w).clamp(0.0, 1.0)
}

impl Row {
    fn height(&self) -> f32 {
        match self {
            Self::Heading { note, apart, .. } => {
                let note = note.as_ref().map_or(0.0, |n| 19.0 * note_lines(n).len() as f32 + 4.0);
                36.0 + note + if *apart { 16.0 } else { 0.0 }
            }
            Self::Setting(_) => ROW,
        }
    }
}

fn note_lines(note: &str) -> Vec<String> {
    lines(note, NOTE, END - X - 10.0, 3)
}

impl MenuView {
    /// Draws at `scale`, on a card as solid as `opacity` asks.
    pub fn draw(&self, scale: f32, opacity: u32) -> Picture {
        let mut sheet = Sheet::panel(SIZE, scale, opacity, 24.0);
        self.header(&mut sheet);
        self.list(&mut sheet);
        self.strip(&mut sheet);
        self.info(&mut sheet);
        sheet.finish()
    }

    /// The part of the card the list may use.
    fn window(&self) -> Rect {
        let strip = if self.waiting.is_empty() { 0.0 } else { STRIP };
        Rect { h: LIST.h - strip, ..LIST }
    }

    /// The top of every row in the unscrolled list, and the list's end.
    fn tops(&self) -> Vec<f32> {
        let mut tops = vec![0.0];
        for row in &self.rows {
            tops.push(tops[tops.len() - 1] + row.height());
        }
        tops
    }

    /// The furthest the list scrolls.
    pub fn scroll_most(&self) -> f32 {
        let long: f32 = self.rows.iter().map(Row::height).sum();
        (long - self.window().h).max(0.0)
    }

    /// The scroll nearest to this one that shows `row` whole, with the
    /// heading above it when it is the first of its group.
    pub fn scroll_to(&self, row: usize) -> f32 {
        let tops = self.tops();
        if row >= self.rows.len() {
            return self.scroll.clamp(0.0, self.scroll_most());
        }
        let mut first = row;
        while first > 0 && matches!(self.rows[first - 1], Row::Heading { .. }) {
            first -= 1;
        }
        let window = self.window().h;
        let top = if tops[row + 1] - tops[first] <= window { tops[first] } else { tops[row] };
        self.scroll.clamp((tops[row + 1] - window).min(top), top).clamp(0.0, self.scroll_most())
    }

    fn bar(&self) -> Option<(Rect, Rect)> {
        let most = self.scroll_most();
        if most <= 0.0 {
            return None;
        }
        let w = self.window();
        let rail = Rect::new(SIZE.width - 13.0, w.y + 4.0, 4.0, w.h - 8.0);
        let h = (rail.h * w.h / (w.h + most)).max(30.0);
        let y = rail.y + (rail.h - h) * (self.scroll / most).clamp(0.0, 1.0);
        Some((rail, Rect { y, h, ..rail }))
    }

    /// The scroll a pointer at `at` means on the scroll bar.
    pub fn scroll_at(&self, at: Point) -> f32 {
        let Some((rail, thumb)) = self.bar() else { return 0.0 };
        ((at.y - rail.y - thumb.h / 2.0) / (rail.h - thumb.h)).clamp(0.0, 1.0) * self.scroll_most()
    }

    /// The fraction a pointer at `at` means on the slider of `row`, also when
    /// a drag has left it.
    pub fn slider_fraction(&self, row: usize, at: Point) -> f32 {
        match self.rows.get(row) {
            Some(Row::Setting(Setting { control: Control::Slider { .. }, .. })) => fraction(at.x),
            _ => 0.0,
        }
    }

    fn tab_places(&self) -> impl Iterator<Item = Rect> {
        let wide: f32 = self.tabs.iter().map(|t| width(t, TAB)).sum();
        let gaps = self.tabs.len().saturating_sub(1).max(1) as f32;
        let gap = ((END - X - wide) / gaps).clamp(8.0, 30.0);
        let mut x = X;
        self.tabs.iter().map(move |tab| {
            let w = width(tab, TAB);
            let place = Rect::new(x - gap / 2.0, TABS - 16.0, w + gap, 34.0);
            x += w + gap;
            place
        })
    }

    /// What is at `at`, from the card's top left corner.
    pub fn target(&self, at: Point) -> Option<Target> {
        if (at.x - CLOSE.x).hypot(at.y - CLOSE.y) <= 18.0 {
            return Some(Target::Close);
        }
        if let Some(i) = self.tab_places().position(|r| r.holds(at)) {
            return Some(Target::Tab(i));
        }
        if self.info.reset && RESET.holds(at) {
            return Some(Target::Reset);
        }
        let window = self.window();
        if at.y < window.y || at.y >= window.bottom() {
            return None;
        }
        if self.bar().is_some() && at.x >= SIZE.width - 20.0 && at.x < SIZE.width {
            return Some(Target::Scrollbar(self.scroll_at(at)));
        }
        if !window.holds(at) {
            return None;
        }
        let y = at.y - window.y + self.scroll;
        let tops = self.tops();
        let i = tops.windows(2).position(|t| y >= t[0] && y < t[1])?;
        let Row::Setting(setting) = &self.rows[i] else { return None };
        let middle = tops[i] + ROW / 2.0 - self.scroll + window.y;
        let slot = slot(&setting.control, middle);
        if !slot.holds(at) {
            return Some(Target::Row(i));
        }
        let near = |p: Point| (at.x - p.x).hypot(at.y - p.y) <= KNOB + 3.0;
        Some(match setting.control {
            Control::Stepper { index, count, .. } => {
                if near(knob(true, middle)) && index > 0 {
                    Target::Previous(i)
                } else if near(knob(false, middle)) && index + 1 < count {
                    Target::Next(i)
                } else {
                    Target::Row(i)
                }
            }
            Control::Switch(_) => Target::Switch(i),
            Control::Slider { .. } => Target::Slider(i, fraction(at.x)),
            Control::Key { .. } | Control::Button(_) => Target::Press(i),
            Control::Fixed(_) => Target::Row(i),
        })
    }

    fn header(&self, sheet: &mut Sheet) {
        let (level, line) = self.vram.as_ref().map_or((0.0, None), Vram::levels);
        glass::draw(sheet, Rect::new(X, 20.0, 34.0, 60.0), level, line, &[]);
        const TITLE: Type = Type(Face::Strong, 36.0);
        let x = X + 50.0;
        let after = x + sheet.write(Point::new(x, 50.0), "Prosecco", TITLE, TEXT);
        sheet.write(Point::new(after + 9.0, 50.0), &self.version, NOTE, MUTED);
        let (text, colour) = match &self.vram {
            Some(v) => {
                let used = gb(v.used).min(999.9);
                let card = gb(v.card).min(999.9);
                (format!("{used:.1} of {card:.1} GB in the glass"), if v.full { CORAL } else { SOFT })
            }
            None => ("Looking at your graphics card".into(), SOFT),
        };
        sheet.write(Point::new(x, 73.0), &text, BODY, colour);
        if let Some(fps) = self.fps.filter(|f| f.is_finite()) {
            let end = CLOSE.x - 32.0;
            let unit = Type(Face::Bold, 13.5);
            let w = sheet.write_before(Point::new(end, 73.0), "real FPS now", unit, SOFT);
            let figure = format!("{:.0}", fps.clamp(0.0, 999.0));
            sheet.write_before(Point::new(end - w - 7.0, 73.0), &figure, Type(Face::Name, 26.0), TEXT);
        }
        if self.hover == Some(Target::Close) {
            sheet.dot(CLOSE, 17.0, CARD);
        }
        for side in [-1.0, 1.0] {
            let (a, b) = (Point::new(CLOSE.x - 5.0, CLOSE.y - 5.0 * side), Point::new(CLOSE.x + 5.0, CLOSE.y + 5.0 * side));
            sheet.stroke(&[a, b], 1.8, SOFT);
        }
        for (i, (tab, place)) in self.tabs.iter().zip(self.tab_places()).enumerate() {
            let on = i == self.tab;
            let colour = if on { TEXT } else if self.hover == Some(Target::Tab(i)) { SOFT } else { MUTED };
            let middle = place.middle().x;
            sheet.write_around(Point::new(middle, TABS + 4.0), tab, TAB, colour);
            if on {
                // Three bubbles instead of an underline.
                for (dx, r) in [(-7.0, 1.6), (0.0, 2.6), (7.0, 1.6)] {
                    sheet.dot(Point::new(middle + dx, TABS + 14.0), r, ICE);
                }
            }
        }
    }

    fn list(&self, sheet: &mut Sheet) {
        let window = self.window();
        let tops = self.tops();
        sheet.within(window, |sheet| {
            for (i, row) in self.rows.iter().enumerate() {
                let y = window.y + tops[i] - self.scroll;
                if y + row.height() <= window.y || y >= window.bottom() {
                    continue;
                }
                match row {
                    Row::Heading { title, note, apart } => {
                        let mut y = y;
                        if *apart {
                            sheet.fill(Rect::new(X, y + 10.0, END - X, 1.0), 0.0, LINE);
                            y += 16.0;
                        }
                        sheet.write(Point::new(X, y + 25.0), title, Type(Face::Name, 16.0), ICE);
                        for (k, line) in note.iter().flat_map(|n| note_lines(n)).enumerate() {
                            sheet.write(Point::new(X, y + 45.0 + 19.0 * k as f32), &line, NOTE, MUTED);
                        }
                    }
                    Row::Setting(setting) => self.setting(sheet, i, setting, y),
                }
            }
        });
        if let Some((rail, thumb)) = self.bar() {
            sheet.tint(rail, 2.0, LINE, 0.6);
            let lit = matches!(self.hover, Some(Target::Scrollbar(_)));
            sheet.fill(thumb, 2.0, if lit { SOFT } else { EDGE });
        }
    }

    fn setting(&self, sheet: &mut Sheet, i: usize, setting: &Setting, y: f32) {
        let middle = y + ROW / 2.0;
        if i == self.selected {
            sheet.fill(Rect::new(LIST.x + 4.0, y + 1.0, LIST.w - 10.0, ROW - 2.0), 16.0, CARD);
        }
        let room = slot(&setting.control, middle).x - X - 12.0;
        let label = trim(&setting.label, LABEL, room);
        let after = sheet.write(Point::new(X, y + 24.0), &label, LABEL, TEXT);
        if setting.changed && after + 14.0 < room {
            sheet.dot(Point::new(X + after + 10.0, y + 18.5), 2.8, ICE);
        }
        let colour = if setting.note.tone == Tone::Quiet { MUTED } else { CORAL };
        sheet.write(Point::new(X, y + 43.0), &trim(&setting.note.text, NOTE, room), NOTE, colour);
        self.control(sheet, i, setting, middle);
    }

    fn control(&self, sheet: &mut Sheet, i: usize, setting: &Setting, y: f32) {
        let here = |t: Target| self.hover == Some(t);
        let value = |sheet: &mut Sheet, x: f32, text: &str, colour| {
            sheet.write_before(Point::new(x, seat(y, VALUE)), text, VALUE, colour);
        };
        match &setting.control {
            Control::Stepper { value: text, index, count } => {
                for (previous, live) in [(true, *index > 0), (false, index + 1 < *count)] {
                    let at = knob(previous, y);
                    let lit = live && here(if previous { Target::Previous(i) } else { Target::Next(i) });
                    sheet.dot(at, KNOB, if lit { EDGE } else { LINE });
                    let colour = if live { TEXT } else { EDGE };
                    chevron(sheet, at, (if previous { -1.0 } else { 1.0 }, 0.0), 5.0, 1.8, colour);
                }
                let middle = Point::new((knob(true, y).x + knob(false, y).x) / 2.0, seat(y, VALUE));
                sheet.write_around(middle, &trim(text, VALUE, VALUE_ROOM - 6.0), VALUE, ICE);
            }
            Control::Switch(on) => {
                let r = Rect::new(RIGHT - 50.0, y - 14.0, 50.0, 28.0);
                let lit = here(Target::Switch(i));
                sheet.fill(r, 14.0, if *on { ICE } else if lit { EDGE } else { LINE });
                let x = if *on { r.right() - 14.0 } else { r.x + 14.0 };
                sheet.dot(Point::new(x, y), 10.0, if *on { INK } else { SOFT });
                value(sheet, r.x - 10.0, if *on { "On" } else { "Off" }, if *on { ICE } else { SOFT });
            }
            Control::Slider { value: text, fraction } => {
                let t = track(y);
                let share = if fraction.is_finite() { fraction.clamp(0.0, 1.0) } else { 0.0 };
                sheet.fill(t, 3.0, LINE);
                sheet.fill(Rect { w: (t.w * share).max(6.0), ..t }, 3.0, ICE);
                let lit = matches!(self.hover, Some(Target::Slider(row, _)) if row == i);
                sheet.dot(Point::new(t.x + t.w * share, y), if lit { 10.0 } else { 8.5 }, TEXT);
                value(sheet, RIGHT, &trim(text, VALUE, 50.0), ICE);
            }
            Control::Key { text, listening } => {
                let r = slot(&setting.control, y);
                if *listening {
                    sheet.fill(r, 10.0, ICE);
                } else {
                    if here(Target::Press(i)) {
                        sheet.fill(r, 10.0, LINE);
                    }
                    sheet.outline(r, 10.0, 1.2, EDGE);
                }
                let at = Point::new(r.middle().x, seat(y, VALUE));
                sheet.write_around(at, &trim(text, VALUE, r.w - 14.0), VALUE, if *listening { INK } else { TEXT });
            }
            Control::Button(text) => {
                let r = slot(&setting.control, y);
                if here(Target::Press(i)) {
                    sheet.fill(r, 16.0, LINE);
                }
                sheet.outline(r, 16.0, 1.2, EDGE);
                sheet.write_around(Point::new(r.middle().x, seat(y, VALUE)), &trim(text, VALUE, r.w - 16.0), VALUE, TEXT);
            }
            Control::Fixed(text) => value(sheet, RIGHT, &trim(text, VALUE, 220.0), SOFT),
        }
    }

    /// What waits for the next start. It goes only when the game has it.
    fn strip(&self, sheet: &mut Sheet) {
        let (title, detail) = match self.waiting.as_slice() {
            [] => return,
            [one] => (
                "1 change waits for the next start".to_owned(),
                format!("{}: running {}, then {}", one.label, one.now, one.next),
            ),
            many => (
                format!("{} changes wait for the next start", many.len()),
                many.iter().map(|w| format!("{} to {}", w.label, w.next)).collect::<Vec<_>>().join(", "),
            ),
        };
        let r = Rect::new(LIST.x + 4.0, INFO - STRIP + 4.0, LIST.w - 10.0, STRIP - 8.0);
        sheet.tint(r, 14.0, CORAL, 0.13);
        sheet.dot(Point::new(X + 2.0, r.y + 23.0), 5.0, CORAL);
        let (x, room) = (X + 20.0, END - X - 26.0);
        sheet.write(Point::new(x, r.y + 19.0), &trim(&title, Type(Face::Bold, 14.5), room), Type(Face::Bold, 14.5), CORAL);
        sheet.write(Point::new(x, r.y + 37.0), &trim(&detail, NOTE, room), NOTE, SOFT);
    }

    fn info(&self, sheet: &mut Sheet) {
        sheet.fill(Rect::new(X, INFO, END - X, 1.0), 0.0, LINE);
        let room = END - X;
        let head = Type(Face::Name, 17.0);
        let title_room = if self.info.reset { room - RESET.w - 14.0 } else { room };
        sheet.write(Point::new(X, INFO + 29.0), &trim(&self.info.title, head, title_room), head, TEXT);
        if self.info.reset {
            if self.hover == Some(Target::Reset) {
                sheet.fill(RESET, 14.0, LINE);
            }
            sheet.outline(RESET, 14.0, 1.0, EDGE);
            sheet.write_around(Point::new(RESET.middle().x, seat(RESET.middle().y, NOTE)), "Back to usual", NOTE, SOFT);
        }
        let mut y = INFO + 51.0;
        let mut left = 3;
        let mut paragraph = |sheet: &mut Sheet, text: &str, colour: Colour, most: usize| {
            for line in lines(text, BODY, room, most.min(left)) {
                sheet.write(Point::new(X, y), &line, BODY, colour);
                y += 19.0;
                left -= 1;
            }
        };
        if let Some(status) = &self.status {
            paragraph(sheet, &status.text, if status.problem { CORAL } else { ICE }, 1);
        }
        if let Some(notice) = &self.info.notice {
            paragraph(sheet, notice, CORAL, 2);
        }
        paragraph(sheet, &self.info.about, SOFT, 3);
        let facts = self.info.facts.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join("   ");
        sheet.write(Point::new(X, KEYS - 25.0), &trim(&facts, NOTE, room), NOTE, MUTED);
        let mut x = X;
        for hint in &self.hints {
            let w = hint_width(hint);
            if x + w > END + 1.0 {
                break;
            }
            draw_hint(sheet, x, KEYS, hint);
            x += w + 16.0;
        }
    }
}

pub(crate) fn status_fits(text: &str) -> bool {
    width(text, BODY) <= SIZE.width - 2.0 * X
}

pub(crate) fn notice_fits(text: &str) -> bool {
    lines(text, BODY, END - X, 3).len() <= 2
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setting(label: &str, control: Control) -> Row {
        Row::Setting(Setting { label: label.into(), control, changed: true, note: Note::quiet("Counts right away") })
    }

    fn view() -> MenuView {
        MenuView {
            version: "6.0.0".into(),
            tabs: ["Graphics", "Display", "Controls", "Keys", "Advanced"].map(String::from).into(),
            rows: vec![
                Row::Heading { title: "Picture".into(), note: None, apart: false },
                setting("Upscaling", Control::Stepper { value: "DLSS".into(), index: 1, count: 3 }),
                setting("Sharpness", Control::Slider { value: "40%".into(), fraction: 0.4 }),
                setting("Motion blur", Control::Switch(true)),
                setting("Jump", Control::Key { text: "Space".into(), listening: false }),
                setting("Weather", Control::Button("Reset".into())),
                setting("Screen", Control::Fixed("1920 × 1080".into())),
                Row::Heading { title: "More".into(), note: Some("Careful now. ".repeat(12)), apart: true },
                setting("First", Control::Stepper { value: "Low".into(), index: 0, count: 2 }),
                setting("Last", Control::Stepper { value: "High".into(), index: 1, count: 2 }),
            ],
            selected: 1,
            info: Info { title: "Upscaling".into(), about: "About it.".into(), reset: true, ..Info::default() },
            ..MenuView::default()
        }
    }

    /// Everything the pointer can find, by looking everywhere.
    fn sweep(view: &MenuView) -> Vec<Target> {
        let mut found: Vec<Target> = Vec::new();
        for y in 0..SIZE.height as i32 / 6 {
            for x in 0..SIZE.width as i32 / 6 {
                if let Some(t) = view.target(Point::new(x as f32 * 6.0 + 0.5, y as f32 * 6.0 + 0.5)) {
                    let t = match t {
                        Target::Slider(i, _) => Target::Slider(i, 0.0),
                        Target::Scrollbar(_) => Target::Scrollbar(0.0),
                        t => t,
                    };
                    if !found.contains(&t) {
                        found.push(t);
                    }
                }
            }
        }
        found
    }

    #[test]
    fn every_control_can_be_reached_and_dead_ends_cannot() {
        let mut v = view();
        let found = sweep(&v);
        for t in [Target::Close, Target::Tab(0), Target::Tab(4), Target::Previous(1), Target::Next(1),
            Target::Slider(2, 0.0), Target::Switch(3), Target::Press(4), Target::Press(5), Target::Row(6),
            Target::Reset, Target::Scrollbar(0.0)]
        {
            assert!(found.contains(&t), "{t:?}");
        }
        assert!(!found.contains(&Target::Row(0)) && !found.iter().any(|t| matches!(t, Target::Tab(5))));
        v.scroll = v.scroll_most();
        v.info.reset = false;
        let found = sweep(&v);
        assert!(found.contains(&Target::Next(8)) && !found.contains(&Target::Previous(8)));
        assert!(found.contains(&Target::Previous(9)) && !found.contains(&Target::Next(9)));
        assert!(!found.contains(&Target::Reset));
    }

    #[test]
    fn a_slider_means_what_it_shows() {
        let v = view();
        let t = track(0.0);
        for f in [0.0, 0.25, 1.0] {
            assert!((v.slider_fraction(2, Point::new(t.x + t.w * f, 400.0)) - f).abs() < 1e-4);
        }
        assert_eq!(v.slider_fraction(2, Point::new(-500.0, 0.0)), 0.0);
        assert_eq!(v.slider_fraction(2, Point::new(5000.0, 0.0)), 1.0);
        assert_eq!(v.slider_fraction(1, Point::new(t.right(), 0.0)), 0.0);
    }

    #[test]
    fn the_selected_row_is_scrolled_into_view_with_its_heading() {
        let mut v = view();
        assert_eq!(v.scroll_to(1), 0.0);
        v.scroll = v.scroll_to(9);
        assert_eq!(v.scroll, v.scroll_most());
        v.scroll = v.scroll_to(1);
        assert_eq!(v.scroll, 0.0, "the heading comes back too");
        let (rail, _) = v.bar().unwrap();
        assert_eq!(v.scroll_at(Point::new(0.0, rail.bottom())), v.scroll_most());
        assert_eq!(v.scroll_at(Point::new(0.0, rail.y)), 0.0);
        assert_eq!(v.scroll_to(99), 0.0);
    }

    #[test]
    fn a_waiting_change_takes_room_from_the_list_and_covers_no_control() {
        let mut v = view();
        let before = v.scroll_most();
        v.waiting = vec![Waiting { label: "Upscaling".into(), now: "Balanced".into(), next: "Quality".into() }];
        assert_eq!(v.scroll_most(), before + STRIP);
        for x in 0..SIZE.width as i32 {
            assert_eq!(v.target(Point::new(x as f32, INFO - STRIP / 2.0)), None);
        }
    }

    #[test]
    fn long_words_and_odd_numbers_draw() {
        let long = "Unreasonably long words in every place there is ".repeat(8);
        let mut v = view();
        v.waiting = vec![Waiting { label: long.clone(), now: long.clone(), next: long.clone() }; 7];
        v.status = Some(Status { text: long.clone(), problem: true });
        v.info = Info { title: long.clone(), notice: Some(long.clone()), about: long.clone(),
            facts: vec![(long.clone(), long.clone())], reset: true };
        v.rows.push(setting(&long, Control::Stepper { value: long.clone(), index: 9, count: 0 }));
        v.rows.push(setting(&long, Control::Slider { value: long.clone(), fraction: f32::NAN }));
        v.rows.push(setting(&long, Control::Key { text: long.clone(), listening: true }));
        v.tabs = vec![long; 3];
        v.fps = Some(f32::NAN);
        v.vram = Some(Vram { used: u64::MAX, ..Vram::default() });
        for scale in [0.75, 1.0, 2.25] {
            v.scroll = v.scroll_most();
            let p = v.draw(scale, 80);
            assert_eq!((p.width, p.height), ((SIZE.width * scale) as u32, (SIZE.height * scale) as u32));
        }
        assert_eq!(MenuView::default().target(Point::new(200.0, 300.0)), None);
        MenuView::default().draw(1.0, 100);
    }
}
