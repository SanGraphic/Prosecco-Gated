//! The F9 display: Glance, a small corner with the speed and what the picture
//! is made from, and Full, for when you want to know why.

use crate::geometry::{Point, Rect, Size};
use crate::letters::{Face, Type, lines, trim, width};
use crate::paint::{Picture, Sheet};
use crate::palette::{CORAL, Colour, ICE, INK, LAYERS, LINE, MUTED, SOFT, TEXT};
use crate::{Verdict, Vram, count, gb};

mod graph;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PerfView {
    /// Frames the game itself made in the last second. The big figure, unless
    /// [`Self::on_screen`] says more reach the screen; then the one beside it.
    pub fps: Option<f32>,
    pub frame_ms: Option<f32>,
    /// The last frames' times in milliseconds, oldest first.
    pub frames_ms: Vec<f32>,
    /// What reaches the screen while frame generation runs.
    pub on_screen: Option<OnScreen>,
    /// Why nothing is added, while [`Self::on_screen`] is empty.
    pub idle: Idle,
    pub lows: Option<Lows>,
    /// The size drawn at and the size shown, while something scales it.
    pub render: Option<([u32; 2], [u32; 2])>,
    pub verdict: Option<Verdict>,
    /// Everything else; without it this is Glance.
    pub full: Option<Box<Full>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OnScreen {
    /// "XeSS"; empty when nobody knows.
    pub by: String,
    pub ratio: f32,
    pub fps: f32,
}

/// Frame generation while it adds nothing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Idle {
    #[default]
    Off,
    /// Switched on, and standing aside: a loading screen, or a menu.
    Paused(String),
    /// Asked for, and it could not start.
    Failed(String),
}

/// The last minute's slowest frames, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lows {
    pub one_percent_ms: f32,
    pub tenth_percent_ms: f32,
    pub longest_ms: f32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Full {
    /// Prosecco's version, so that a screenshot says what it is of.
    pub version: String,
    pub vram: Option<Vram>,
    pub gpu_percent: Option<f32>,
    pub cpu: Option<Cpu>,
    pub ram: u64,
    /// The PC's memory; 0 if not known.
    pub ram_total: u64,
    /// The PC's memory lent to the card: used and budget.
    pub shared: Option<(u64, u64)>,
    pub frame_warp: Option<FrameWarp>,
    pub pipelines: Pipelines,
    /// Changes in F10 that wait for the next start.
    pub waiting: usize,
}

/// Percent, of the whole processor and of one core.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cpu {
    pub own: f32,
    pub pc: f32,
    pub busiest_thread: Option<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FrameWarp {
    Active { input_age_ms: f32, gpu_ms: f32, degrees: f32 },
    /// Why it does not run, or that it could.
    Note { text: String, problem: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pipelines {
    pub ready: u64,
    pub making: u64,
    pub queued: u64,
}

/// Under this many real frames the big figure turns coral.
const TOO_SLOW: f32 = 25.0;

/// Both sizes are as wide, so the second press only adds rows below.
const WIDE: f32 = 156.0;
const X: f32 = 9.0;
const W: f32 = WIDE - 2.0 * X;
const END: f32 = WIDE - X;
const CORNER: f32 = 9.0;

const SAYS: Type = Type(Face::Firm, 11.5);
const SMALL: Type = Type(Face::Read, 11.0);
const FIGURE: Type = Type(Face::Firm, 11.0);
/// From one line of small type to the next.
const ROW: f32 = 13.5;

/// A figure that always has room: the panel never jumps for a silly value.
fn figure(v: f32, most: f32) -> String {
    if v.is_finite() { format!("{:.0}", v.clamp(0.0, most)) } else { "0".into() }
}

fn gigabytes(bytes: u64) -> String {
    format!("{:.1}", gb(bytes).min(999.9))
}

/// The card's memory as a bar: what fills it, and a mark at the safe line.
/// Coral only when the card is almost full, because sitting at the safe line
/// is where the engine means to be.
fn memory_bar(sheet: &mut Sheet, rect: Rect, vram: &Vram, parts: &[(f32, Colour)]) {
    let (level, line) = vram.levels();
    let round = rect.h / 2.0;
    sheet.fill(rect, round, LINE);
    let used = rect.w * level;
    if used > 0.0 {
        let start = |w: f32| Rect { w: w.max(rect.h), ..rect };
        match parts {
            [(first, colour), rest @ ..] if !vram.full && used > rect.h => {
                // The last part gives the round end, the first the round start.
                let end = rest.last().map_or(*colour, |p| p.1);
                sheet.fill(start(used), round, end);
                let mut x = rect.x + used * first;
                sheet.fill(start(used * first), round, *colour);
                sheet.fill(Rect::new(rect.x + round, rect.y, used * first - round, rect.h), 0.0, *colour);
                for (i, &(share, colour)) in rest.iter().enumerate() {
                    let to = x + used * share;
                    let stop = if i + 1 == rest.len() { rect.x + used - round } else { to };
                    sheet.fill(Rect::new(x, rect.y, stop - x, rect.h), 0.0, colour);
                    x = to;
                }
            }
            _ => sheet.fill(start(used), round, if vram.full { CORAL } else { ICE }),
        }
    }
    if let Some(line) = line {
        let x = (rect.x + rect.w * line).min(rect.right() - 2.0);
        sheet.fill(Rect::new(x - 2.0, rect.y - 3.0, 4.0, rect.h + 6.0), 1.0, INK);
        sheet.fill(Rect::new(x - 0.75, rect.y - 3.0, 1.5, rect.h + 6.0), 1.0, TEXT);
    }
}

impl PerfView {
    /// What the eye sees: the frames on screen, else the real ones.
    fn speed(&self) -> (String, Colour) {
        let Some(real) = self.fps else { return ("··".into(), MUTED) };
        let seen = self.on_screen.as_ref().map_or(real, |s| s.fps);
        (figure(seen, 999.0), if real < TOO_SLOW { CORAL } else { TEXT })
    }

    /// The line beside the big figure: the real frames where they are not it.
    fn beside(&self) -> String {
        match (&self.on_screen, self.fps) {
            (Some(_), Some(fps)) => format!("{} real FPS", figure(fps, 999.0)),
            _ => "FPS".into(),
        }
    }

    fn time(&self) -> String {
        self.frame_ms.map_or_else(|| "Measuring".into(), |ms| {
            let ms = if ms.is_finite() { ms.clamp(0.0, 9999.0) } else { 0.0 };
            if ms < 100.0 { format!("{ms:.1} ms") } else { format!("{ms:.0} ms") }
        })
    }

    fn low(&self) -> String {
        self.lows.map_or_else(|| "1% low ··".into(), |l| {
            format!("1% low {}", figure(1000.0 / l.one_percent_ms, 999.0))
        })
    }

    /// "1114×626 to 1920×1080", or by the lines where that is too wide.
    fn drawn(&self, room: f32) -> Option<String> {
        let ([rw, rh], [ow, oh]) = self.render?;
        let long = format!("{rw}×{rh} to {ow}×{oh}");
        Some(if width(&long, SMALL) <= room { long } else { trim(&format!("{rh}p to {oh}p"), SMALL, room) })
    }

    /// Whether frame generation adds frames, by name.
    fn extra(&self) -> (String, Colour) {
        let named = |by: &str| if by.is_empty() { "Frame gen".to_owned() } else { by.to_owned() };
        match (&self.on_screen, &self.idle) {
            (Some(s), _) => {
                let near = s.ratio.round();
                let ratio = if (s.ratio - near).abs() <= 0.15 { format!("{near:.0}x") } else { format!("{:.1}x", s.ratio) };
                (format!("{} on, {ratio}", named(&s.by)), ICE)
            }
            (None, Idle::Paused(by)) => (format!("{} paused", named(by)), SOFT),
            (None, Idle::Failed(by)) => (format!("{} failed", named(by)), CORAL),
            (None, Idle::Off) => ("Frame gen off".into(), MUTED),
        }
    }

    /// The big figure, and two short lines beside it.
    fn paint_speed(&self, sheet: &mut Sheet, top: f32) {
        const TALL: f32 = 24.0;
        let (fps, colour) = self.speed();
        let w = sheet.write(Point::new(X - 1.0, top + TALL), &fps, Type(Face::Light, 34.0), colour);
        let room = (END - X - w - 7.0).max(0.0);
        let (extra, tone) = self.extra();
        let dot = if tone == MUTED { 0.0 } else { 9.0 };
        let extra = trim(&extra, FIGURE, room - dot);
        sheet.write_before(Point::new(END, top + 8.5), &trim(&self.beside(), FIGURE, room), FIGURE, TEXT);
        let w = sheet.write_before(Point::new(END, top + TALL - 0.5), &extra, FIGURE, tone);
        if dot > 0.0 {
            sheet.dot(Point::new(END - w - 6.0, top + TALL - 4.35), 2.4, tone);
        }
    }

    fn sentence(&self) -> (&str, Colour) {
        match &self.verdict {
            Some(v) => (&v.says, if v.trouble { CORAL } else { TEXT }),
            None => ("Getting a feel for it.", SOFT),
        }
    }

    pub fn size(&self) -> Size {
        match &self.full {
            Some(full) => Size::new(WIDE, self.paint_full(full, &mut None)),
            None => Size::new(WIDE, self.paint_small(&mut None)),
        }
    }

    /// Draws at `scale`, on a panel as solid as `opacity` asks.
    pub fn draw(&self, scale: f32, opacity: u32) -> Picture {
        let mut sheet = Sheet::panel(self.size(), scale, opacity, CORNER);
        match &self.full {
            Some(full) => {
                self.paint_full(full, &mut Some(&mut sheet));
            }
            None => {
                self.paint_small(&mut Some(&mut sheet));
            }
        }
        sheet.finish()
    }

    /// What both sizes begin with, from `top` down, its line `tall` high.
    /// Returns where it ends.
    fn paint_glance(&self, sheet: &mut Option<&mut Sheet>, top: f32, tall: f32) -> f32 {
        let drawn = self.drawn(W);
        let last = top + 38.0 + if drawn.is_some() { ROW } else { 0.0 };
        if let Some(s) = sheet.as_deref_mut() {
            self.paint_speed(s, top);
            s.write(Point::new(X, top + 38.0), &self.time(), SMALL, SOFT);
            s.write_before(Point::new(END, top + 38.0), &self.low(), SMALL, SOFT);
            s.write(Point::new(X, last), &drawn.unwrap_or_default(), SMALL, MUTED);
            graph::draw(s, Rect::new(X, last + 4.0, W, tall), &self.frames_ms, self.full.is_some());
        }
        last + 4.0 + tall
    }

    /// Lays Glance out, and paints it when there is a sheet. Returns its height.
    fn paint_small(&self, sheet: &mut Option<&mut Sheet>) -> f32 {
        let mut y = self.paint_glance(sheet, 9.0, 14.0);
        // It speaks only of trouble; Full always says what it thinks.
        if let Some(v) = self.verdict.as_ref().filter(|v| v.trouble) {
            y = write_lines(sheet, y + ROW - 1.0, &v.says, SAYS, CORAL) - ROW + 1.0;
        }
        y + 7.0
    }

    /// Lays Full out, and paints it when there is a sheet. Returns its height.
    fn paint_full(&self, full: &Full, sheet: &mut Option<&mut Sheet>) -> f32 {
        if let Some(s) = sheet.as_deref_mut() {
            s.write(Point::new(X, 18.0), "Prosecco", Type(Face::Strong, 11.5), TEXT);
            s.write_before(Point::new(END, 18.0), &trim(&full.version, SMALL, 70.0), SMALL, MUTED);
        }
        let mut y = self.paint_glance(sheet, 26.0, 28.0) + 15.0;
        let (text, colour) = self.sentence();
        y = write_lines(sheet, y, text, SAYS, colour);
        if let Some(tip) = self.verdict.as_ref().and_then(|v| v.tip.as_deref()) {
            y = write_lines(sheet, y, tip, SMALL, SOFT);
        }
        y -= 6.0;
        // The card's memory, and what is in it.
        if let Some(vram) = &full.vram {
            rule(sheet, y);
            let parts = &vram.parts[..vram.parts.len().min(LAYERS.len())];
            if let Some(s) = sheet.as_deref_mut() {
                let total = parts.iter().map(|p| p.bytes as f64).sum::<f64>().max(1.0);
                let shares: Vec<_> = parts.iter().zip(LAYERS)
                    .map(|(p, c)| ((p.bytes as f64 / total) as f32, c)).collect();
                s.write(Point::new(X, y + 14.0), "VRAM", SMALL, SOFT);
                let text = format!("{} of {} GB", gigabytes(vram.used), gigabytes(vram.card));
                s.write_before(Point::new(END, y + 14.0), &text, FIGURE, if vram.full { CORAL } else { TEXT });
                memory_bar(s, Rect::new(X, y + 21.0, W, 5.0), vram, &shares);
            }
            let mut cells: Vec<Cell> = parts.iter().zip(LAYERS)
                .map(|(p, colour)| Cell { mark: Mark::Part(colour), label: &p.name, value: gigabytes(p.bytes) }).collect();
            if let Some(safe) = vram.safe {
                cells.push(Cell { mark: Mark::Line, label: "Safe line", value: gigabytes(safe) });
            }
            y = table(sheet, y + 40.0, &cells) - 6.0;
        }
        // How hard everything works.
        let mut cells: Vec<Cell> = Vec::new();
        let mut add = |label, value| cells.push(Cell { mark: Mark::None, label, value });
        let percent = |v: f32| format!("{}%", figure(v, 100.0));
        if let Some(v) = full.gpu_percent {
            add("Graphics card", percent(v));
        }
        if let Some(cpu) = full.cpu {
            add("Processor", percent(cpu.pc));
            if let Some(v) = cpu.busiest_thread {
                add("Busiest thread", percent(v));
            }
        }
        if full.ram_total > 0 {
            add("Game in RAM", format!("{} GB", gigabytes(full.ram)));
        }
        if let Some((used, _)) = full.shared {
            add("Spilled to RAM", format!("{} GB", gigabytes(used)));
        }
        if !cells.is_empty() {
            rule(sheet, y);
            y = table(sheet, y + 14.0, &cells) - 6.0;
        }
        // Odds and ends, each only while it has something to say.
        let mut notes: Vec<(String, Colour)> = Vec::new();
        match &full.frame_warp {
            Some(FrameWarp::Active { input_age_ms, .. }) => {
                notes.push((format!("Frame Warp on, aim is {} ms old", figure(*input_age_ms, 999.0)), MUTED));
            }
            Some(FrameWarp::Note { text, problem: true }) => notes.push((format!("Frame Warp: {text}"), CORAL)),
            _ => {}
        }
        let left = full.pipelines.making.saturating_add(full.pipelines.queued);
        if left > 0 {
            notes.push((format!("Still preparing {} effects", count(left)), CORAL));
        }
        match full.waiting {
            0 => {}
            1 => notes.push(("1 change in F10 waits for the next start".into(), CORAL)),
            n => notes.push((format!("{n} changes in F10 wait for the next start"), CORAL)),
        }
        if !notes.is_empty() {
            rule(sheet, y);
            y += 14.0;
            for (text, colour) in &notes {
                y = write_lines(sheet, y, text, SMALL, *colour);
            }
            y -= 6.0;
        }
        y + 3.0
    }
}

fn rule(sheet: &mut Option<&mut Sheet>, y: f32) {
    if let Some(s) = sheet.as_deref_mut() {
        s.fill(Rect::new(X, y, W, 1.0), 0.0, LINE);
    }
}

/// At most three lines of `text`, the first on `y`. Returns the next baseline.
fn write_lines(sheet: &mut Option<&mut Sheet>, mut y: f32, text: &str, of: Type, colour: Colour) -> f32 {
    for line in lines(text, of, W, 3) {
        if let Some(s) = sheet.as_deref_mut() {
            s.write(Point::new(X, y), &line, of, colour);
        }
        y += ROW;
    }
    y
}

#[derive(Clone, Copy)]
enum Mark {
    None,
    /// The colour a part has in the bar.
    Part(Colour),
    /// The safe line's.
    Line,
}

struct Cell<'a> {
    mark: Mark,
    label: &'a str,
    value: String,
}

/// A row for each cell, the first on `y`. Returns the next baseline.
fn table(sheet: &mut Option<&mut Sheet>, mut y: f32, cells: &[Cell]) -> f32 {
    for cell in cells {
        if let Some(s) = sheet.as_deref_mut() {
            let indent = match cell.mark {
                Mark::None => 0.0,
                Mark::Part(colour) => {
                    s.fill(Rect::new(X, y - 7.0, 6.0, 6.0), 1.5, colour);
                    10.0
                }
                Mark::Line => {
                    s.fill(Rect::new(X + 2.25, y - 8.5, 1.5, 9.0), 0.75, TEXT);
                    10.0
                }
            };
            let taken = s.write_before(Point::new(END, y), &cell.value, FIGURE, TEXT);
            s.write(Point::new(X + indent, y), &trim(cell.label, SMALL, W - indent - taken - 4.0), SMALL, SOFT);
        }
        y += ROW;
    }
    y
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Part;

    pub(crate) fn sample() -> PerfView {
        PerfView {
            fps: Some(29.0),
            frame_ms: Some(34.5),
            frames_ms: (0..350).map(|i| if i % 190 == 70 { 118.0 } else { 33.0 + (i % 5) as f32 }).collect(),
            on_screen: Some(OnScreen { by: "XeSS".into(), ratio: 2.0, fps: 58.0 }),
            idle: Idle::Off,
            lows: Some(Lows { one_percent_ms: 47.0, tenth_percent_ms: 60.0, longest_ms: 118.0 }),
            render: Some(([1114, 626], [1920, 1080])),
            verdict: Some(Verdict { says: "Your graphics card is the limit here, and that is normal.".into(), tip: None, trouble: false }),
            full: None,
        }
    }

    fn memory() -> Option<Vram> {
        Some(Vram {
            used: 5 << 30, safe: Some(4900 << 20), card: 6 << 30, full: false,
            parts: vec![Part { name: "City textures".into(), bytes: 2 << 30 }, Part { name: "Ray tracing".into(), bytes: 1 << 30 }],
        })
    }

    fn check(view: &PerfView) {
        for scale in [0.74, 1.0, 2.22] {
            let (size, picture) = (view.size(), view.draw(scale, 80));
            assert_eq!(picture.width, (size.width * scale).round() as u32);
            assert_eq!(picture.height, (size.height * scale).round() as u32);
            assert!(picture.pixels.iter().any(|p| p[0] > 200));
        }
    }

    #[test]
    fn glance_keeps_its_size_while_the_numbers_move() {
        let mut view = sample();
        let size = view.size();
        for fps in [None, Some(0.0), Some(9.0), Some(144.0), Some(f32::NAN), Some(f32::MAX)] {
            view.fps = fps;
            view.on_screen = None;
            view.frame_ms = fps;
            view.frames_ms.truncate(3);
            assert_eq!(view.size(), size);
            check(&view);
        }
    }

    #[test]
    fn full_grows_only_for_what_there_is_to_say() {
        let mut view = sample();
        view.full = Some(Box::default());
        let bare = view.size().height;
        check(&view);
        let full = view.full.as_mut().unwrap();
        full.gpu_percent = Some(97.0);
        full.cpu = Some(Cpu { own: 40.0, pc: 61.0, busiest_thread: Some(92.0) });
        full.waiting = 2;
        full.vram = memory();
        assert!(view.size().height > bare);
        // It has to fit on a 720-line picture at its usual size.
        view.full.as_mut().unwrap().vram.as_mut().unwrap().parts = vec![Part { name: "Ray tracing".into(), bytes: 1 << 30 }; 6];
        assert!(view.size().height < 640.0, "{}", view.size().height);
        assert_eq!(view.size().width, sample().size().width);
        check(&view);
    }

    #[test]
    fn absurd_values_are_drawn_without_a_fuss() {
        let long = "An absurdly long name that goes on ".repeat(9);
        let view = PerfView {
            fps: Some(f32::INFINITY), frame_ms: Some(-1.0), frames_ms: vec![f32::NAN, f32::MAX, -4.0, 0.0],
            on_screen: Some(OnScreen { by: long.clone(), ratio: f32::NAN, fps: f32::MAX }),
            idle: Idle::Failed(long.clone()),
            lows: Some(Lows { one_percent_ms: 0.0, tenth_percent_ms: 0.0, longest_ms: 0.0 }),
            render: Some(([u32::MAX; 2], [1; 2])),
            verdict: Some(Verdict { says: long.clone(), tip: Some(long.clone()), trouble: true }),
            full: Some(Box::new(Full {
                version: long.clone(),
                vram: Some(Vram { used: u64::MAX, safe: Some(1), card: 0, full: true,
                    parts: vec![Part { name: long.clone(), bytes: u64::MAX }; 12] }),
                gpu_percent: Some(f32::NAN), cpu: Some(Cpu { own: 1e9, pc: -3.0, busiest_thread: Some(1e9) }),
                ram: u64::MAX, ram_total: 1, shared: Some((u64::MAX, 0)),
                frame_warp: Some(FrameWarp::Note { text: long, problem: true }),
                pipelines: Pipelines { ready: u64::MAX, making: u64::MAX, queued: u64::MAX }, waiting: usize::MAX,
            })),
        };
        check(&view);
    }

    #[test]
    fn glance_has_room_for_all_it_says() {
        let room = W;
        let mut view = sample();
        assert_eq!(view.drawn(room).unwrap(), "1114×626 to 1920×1080", "{} of {room}", width("1114×626 to 1920×1080", SMALL));
        view.render = Some(([2560, 1440], [3840, 2160]));
        assert!(width(&view.drawn(room).unwrap(), SMALL) <= room);
        let beside = |view: &PerfView, fps: &str| width(fps, Type(Face::Light, 34.0)) + 16.0 + width(&view.extra().0, FIGURE);
        for by in ["DLSS", "FSR", "XeSS"] {
            view.on_screen = Some(OnScreen { by: by.into(), ratio: 2.0, fps: 144.0 });
            assert!(beside(&view, "144") <= room, "{by}: {}", beside(&view, "144"));
            view.on_screen = None;
            for idle in [Idle::Paused(by.into()), Idle::Failed(by.into())] {
                view.idle = idle;
                assert!(beside(&view, "88") <= room);
            }
        }
    }

    #[test]
    fn it_says_whether_extra_frames_are_made() {
        let mut view = sample();
        assert_eq!((view.extra().0.as_str(), view.speed().0.as_str()), ("XeSS on, 2x", "58"));
        assert_eq!(view.beside(), "29 real FPS");
        view.on_screen = None;
        assert_eq!((view.speed().0.as_str(), view.beside().as_str()), ("29", "FPS"));
        for (idle, badge) in [
            (Idle::Off, "Frame gen off"),
            (Idle::Paused("XeSS".into()), "XeSS paused"),
            (Idle::Failed("XeSS".into()), "XeSS failed"),
        ] {
            view.idle = idle;
            assert_eq!(view.extra().0, badge);
            check(&view);
        }
    }
}
