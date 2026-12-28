//! Draws every panel over a stand-in for the game, to look at.
//! `cargo run -p prosecco-hud --example preview -- 1.5 out` writes PPM files.

use prosecco_hud::menu::{Control, Info, MenuView, Note, Row, Setting, Status, Target, Waiting};
use prosecco_hud::perf::{Cpu, Full, Idle, Lows, OnScreen, Pipelines};
use prosecco_hud::{KeyHint, Notice, Part, PerfView, Picture, Verdict, Vram};
use std::io::Write;

fn save(dir: &str, name: &str, scale: f32, panels: &[(Picture, f32, f32)]) {
    let (w, h) = ((1280.0 * scale) as usize, (720.0 * scale) as usize);
    let mut out = vec![[0u8; 3]; w * h];
    for (i, p) in out.iter_mut().enumerate() {
        let (x, y) = (i % w, i / w);
        // Bright windows and a pale road: the hardest thing to read over.
        let lit = (x / (14 + w / 160)) % 3 != 1 && (y / (12 + h / 90)) % 3 != 2;
        *p = if y > h * 7 / 10 { [148, 140, 150] } else if lit { [238, 190, 140] } else { [58, 40, 84] };
    }
    for (picture, left, top) in panels {
        let (left, top) = ((left * scale) as usize, (top * scale) as usize);
        for (i, [r, g, b, a]) in picture.pixels.iter().enumerate() {
            let at = (top + i / picture.width as usize) * w + left + i % picture.width as usize;
            if let Some(p) = out.get_mut(at) {
                let keep = 255 - u16::from(*a);
                *p = std::array::from_fn(|c| ([*r, *g, *b][c] as u16 + u16::from(p[c]) * keep / 255) as u8);
            }
        }
    }
    let mut file = std::fs::File::create(format!("{dir}/{name}.ppm")).unwrap();
    write!(file, "P6 {w} {h} 255\n").unwrap();
    file.write_all(out.as_flattened()).unwrap();
}

fn key(keys: &[&str], action: &str) -> KeyHint {
    KeyHint { keys: keys.iter().map(|k| (*k).into()).collect(), action: action.into() }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let scale: f32 = args.next().and_then(|s| s.parse().ok()).unwrap_or(1.5);
    let dir = args.next().unwrap_or_else(|| "preview".into());
    std::fs::create_dir_all(&dir).unwrap();
    let hud = 0.74 * scale;
    let part = |name: &str, mb: u64| Part { name: name.into(), bytes: mb << 20 };
    let vram = |mb: u64| Vram { used: mb << 20, safe: Some(4900 << 20), card: 6141 << 20, full: mb > 5600, parts: vec![
        part("City textures", 1945), part("Streaming in", 1230), part("Ray tracing", 716),
        part("Buildings and people", 560), part("Extra frames", 360), part("Everything else", 300)] };
    let noise = |i: usize| ((i * 7919) % 13) as f32;
    let mut view = PerfView {
        fps: Some(29.0), frame_ms: Some(34.0),
        frames_ms: (0..350).map(|i| if i == 121 || i == 244 { 92.0 } else { 32.0 + noise(i) / 4.0 }).collect(),
        on_screen: Some(OnScreen { by: "XeSS".into(), ratio: 2.0, fps: 58.0 }),
        idle: Idle::Off,
        lows: Some(Lows { one_percent_ms: 47.0, tenth_percent_ms: 80.0, longest_ms: 112.0 }),
        render: Some(([1114, 626], [1920, 1080])),
        verdict: Some(Verdict { says: "Your graphics card is the limit here, and that is normal.".into(),
            tip: Some("Lower the upscaling mode for more speed.".into()), trouble: false }),
        full: None,
    };
    save(&dir, "glance", scale, &[(view.draw(hud, 80), 11.0, 11.0)]);
    let mut bad = PerfView { fps: Some(18.0), frame_ms: Some(55.6), ..view.clone() };
    bad.on_screen = None;
    bad.idle = Idle::Paused("XeSS".into());
    bad.frames_ms = (0..350).map(|i| if i > 288 { 60.0 + noise(i) * 3.0 } else { 34.0 + noise(i) / 3.0 }).collect();
    bad.verdict = Some(Verdict { says: "Graphics memory is almost full. Lower the textures one step.".into(), tip: None, trouble: true });
    let alert = Notice::Trouble { headline: "Graphics memory is almost full".into(),
        detail: "Expect stutter and soft textures until you leave this area. Lowering the textures one step helps.".into(),
        keys: vec![key(&["F10"], "Settings"), key(&["F11"], "Not now")] };
    let w = alert.size(700.0).width * 0.74;
    save(&dir, "trouble", scale, &[(bad.draw(hud, 80), 11.0, 11.0), (alert.draw(hud, 700.0, 80), 640.0 - w / 2.0, 13.0)]);
    view.full = Some(Box::new(Full {
        version: "6.0.3".into(), vram: Some(vram(4700)),
        gpu_percent: Some(97.0), cpu: Some(Cpu { own: 44.0, pc: 61.0, busiest_thread: Some(88.0) }),
        ram: 9 << 30, ram_total: 16 << 30,
        pipelines: Pipelines { ready: 18000, making: 2, queued: 9 }, waiting: 2, ..Full::default()
    }));
    let w = view.size().width * 0.74;
    save(&dir, "full", scale, &[(view.draw(hud, 80), 1280.0 - 11.0 - w, 11.0)]);
    let moment = |chosen| Notice::Moment { number: 2, seconds_left: 6, chosen,
        tags: ["Stutter", "Blurry", "Flashing", "Looks wrong"].map(String::from).into() };
    let progress = Notice::Progress { headline: "Filling the glass".into(), detail: None, done: Some((11640, 18204)), warning: None };
    let line = Notice::Verdict(Verdict { says: "Your graphics card is the limit here.".into(), tip: Some("Lower the upscaling mode for more speed.".into()), trouble: false });
    save(&dir, "notices", scale, &[
        (moment(None).draw(hud, 700.0, 80), 20.0, 20.0), (moment(Some(1)).draw(hud, 700.0, 80), 400.0, 20.0),
        (progress.draw(hud, 700.0, 80), 20.0, 250.0), (line.draw(hud, 900.0, 80), 400.0, 250.0),
    ]);
    let row = |label: &str, control, changed, note| Row::Setting(Setting { label: label.into(), control, changed, note });
    let step = |value: &str, index, count| Control::Stepper { value: value.into(), index, count };
    let now = || Note::quiet("Counts right away");
    let mut menu = MenuView {
        version: "6.0.0".into(), tabs: ["Graphics", "Display", "Controls", "Key bindings", "Advanced"].map(String::from).into(),
        tab: 0, fps: Some(29.4), vram: Some(vram(4700)), verdict: None, selected: 2, scroll: 0.0,
        rows: vec![
            Row::Heading { title: "Picture".into(), note: None, apart: false },
            row("Upscaling", step("DLSS", 1, 4), false, Note::quiet("Counts from the next start")),
            row("Upscaling mode", step("Quality", 2, 4), true, Note::waiting("Running Balanced, Quality from the next start")),
            row("Sharpness", Control::Slider { value: "40%".into(), fraction: 0.4 }, false, now()),
            row("Ray Reconstruction", Control::Switch(false), false, now()),
            Row::Heading { title: "Smoothness and response".into(), note: None, apart: false },
            row("Frame generation", step("2x", 1, 2), true, Note::problem("Not running: needs DLSS, FSR or XeSS")),
            row("Smooth frame pacing", Control::Switch(true), false, now()),
            row("Jump", Control::Key { text: "Space".into(), listening: false }, false, now()),
            row("Reset weather", Control::Button("Reset".into()), false, now()),
        ],
        info: Info { title: "Upscaling mode".into(), notice: None,
            about: "Lower modes draw fewer pixels for more speed. Native draws every pixel.".into(),
            facts: vec![("Usually".into(), "Balanced".into())], reset: true },
        status: Some(Status { text: "Saved. This run keeps Balanced until you restart the game.".into(), problem: false }),
        waiting: vec![Waiting { label: "Upscaling mode".into(), now: "Balanced".into(), next: "Quality".into() }],
        hints: vec![key(&["↑", "↓"], "Move"), key(&["←", "→"], "Change"), key(&["Tab"], "Next page"), key(&["F10"], "Close")],
        hover: Some(Target::Next(2)),
    };
    save(&dir, "menu", scale, &[(menu.draw(scale, 80), 28.0, 40.0)]);
    menu.waiting.clear();
    menu.scroll = menu.scroll_most();
    menu.selected = 8;
    menu.tab = 3;
    save(&dir, "menu-end", scale, &[(menu.draw(scale, 60), 28.0, 40.0)]);
}
