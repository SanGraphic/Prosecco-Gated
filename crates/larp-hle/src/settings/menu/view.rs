//! Build a picture and its row-to-item map together, only on changes.

use super::*;
use catalog::Kind;
use change::{Steps, default_value, effective, enforced};
use larp_game::settings::{Target as OptionTarget, When};
use prosecco_hud::{KeyHint, menu::{Control, Info, Note, Row, Setting, Waiting}};

pub(super) fn refresh(s: &mut State, now: Instant, mut dirty: bool) {
    let generation = overlay::advisor::generation();
    if s.menu.sampled.is_none_or(|t| now.duration_since(t) >= Duration::from_millis(500)) {
        let stats = overlay::settings_stats();
        dirty |= stats != s.menu.stats;
        s.menu.stats = stats;
        let frame_gen = larp_gpu::dlssfg::live();
        dirty |= frame_gen != s.menu.frame_gen;
        s.menu.frame_gen = frame_gen;
        s.menu.sampled = Some(now);
    }
    // The weather thread answers the reset button some time after the press.
    let reset = crate::settings::weather_reset_code();
    dirty |= std::mem::replace(&mut s.menu.weather_reset_seen, reset) != reset;
    // The title takes a change at its next frame: say so once it has.
    let applying = s.opts.iter().filter(|o| o.queued.is_some()).count();
    if std::mem::replace(&mut s.menu.applying, applying) != applying {
        dirty = true;
        if applying == 0
            && let Some(status) = s.menu.status.as_mut().filter(|status| !status.problem)
        {
            status.text = status.text.replace(HANDING, "On now.");
        }
    }
    if !dirty && generation == s.menu.limiter_seen {
        return;
    }
    s.menu.limiter_seen = generation;
    let view = build(s);
    if s.menu.shown.as_ref() != Some(&view) {
        overlay::show_settings(view.clone());
        s.menu.shown = Some(view);
    }
}

/// The end of a status while the title has not taken the change yet.
pub(super) const HANDING: &str = "Handing it to the game.";

fn visible(s: &State, item: Item) -> bool {
    let Item::Option(key) = item else { return true };
    option(s, key).is_some() && catalog::relevant(key, &|k| {
        option(s, k).and_then(|opt| effective(s, opt)).unwrap_or_default()
    })
}

pub(super) fn build(s: &mut State) -> MenuView {
    let page = s.menu.page;
    let mut rows = Vec::new();
    let mut items = Vec::new();
    for group in catalog::groups(Tab::ALL[page]) {
        let mut entries = group.items.iter().copied().filter(|&item| visible(s, item)).peekable();
        if entries.peek().is_none() && !group.major {
            continue;
        }
        if !group.title.is_empty() {
            rows.push(Row::Heading {
                title: group.title.into(),
                note: group.note.map(str::to_owned),
                apart: group.major,
            });
            items.push(None);
        }
        for item in entries {
            rows.push(Row::Setting(setting(s, item)));
            items.push(Some(item));
        }
    }

    let selected = s.menu.selected().and_then(|item| items.iter().position(|&i| i == Some(item)))
        .or_else(|| items.iter().position(Option::is_some)).unwrap_or_default();
    let item = items.get(selected).copied().flatten();
    s.menu.positions[page].item = item;
    s.menu.items = items;
    let mut view = MenuView {
        version: overlay::version().into(),
        tabs: Tab::ALL.map(|t| t.name().into()).into(),
        tab: page,
        verdict: overlay::advisor::latest().and_then(|d| d.limiter()),
        fps: s.menu.stats.0,
        vram: s.menu.stats.1.clone(),
        selected,
        scroll: s.menu.positions[page].scroll,
        info: item.map(|i| info(s, i)).unwrap_or_default(),
        status: s.menu.status.clone().or_else(|| item.and_then(|i| status(s, i))),
        waiting: waiting(s),
        hints: hints(s.menu.rebind.is_some()),
        hover: s.menu.hover,
        rows,
    };
    view.scroll = view.scroll.min(view.scroll_most());
    if std::mem::take(&mut s.menu.reveal) && item.is_some() {
        view.scroll = view.scroll_to(selected);
    }
    s.menu.positions[page].scroll = view.scroll;
    view
}

fn hints(listening: bool) -> Vec<KeyHint> {
    let hint = |keys: &[&str], action: &str| KeyHint {
        keys: keys.iter().map(|k| (*k).into()).collect(),
        action: action.into(),
    };
    if listening {
        return vec![hint(&["Esc"], "Cancel"), hint(&["Delete"], "Clear"), hint(&["F10"], "Hide")];
    }
    vec![
        hint(&["↑", "↓"], "Move"), hint(&["←", "→"], "Change"),
        hint(&["Tab"], "Next tab"), hint(&["F10"], "Hide"),
    ]
}

fn value(opt: &Opt, number: Option<f64>) -> String {
    let Some(v) = number else { return "Game".into() };
    if let Some(c) = opt.def.choices.iter().find(|c| (c.value - v).abs() < 1e-4) {
        return catalog::choice(opt.def.key, c.text).into_owned();
    }
    if opt.def.target == OptionTarget::PanelScale {
        return format!("{:.0}%", v * 100.0);
    }
    opt.number(v).replace('x', "×")
}

fn shown_value(s: &State, opt: &Opt, number: Option<f64>) -> String {
    if framegen::is_auto(s, opt) { framegen::auto_label(&s.menu.frame_gen) } else { value(opt, number) }
}

const NOW: &str = "Changes right away";
const LATER: &str = "Changes at the next start";
const FIXED: &str = "Fixed outside the game";

/// What runs now and what the next start brings, where the two differ.
fn step(s: &State, opt: &Opt, saved: Option<usize>) -> Option<(String, String)> {
    let number = |pick: Option<usize>| pick.map(|i| opt.def.choices[i].value).or_else(|| default_value(s, opt));
    let (now, next) = (number(opt.running), number(saved));
    // Saving the default in so many words changes nothing.
    let same = match (now, next) {
        (Some(a), Some(b)) => (a - b).abs() < 1e-4,
        (a, b) => a.is_none() && b.is_none(),
    };
    (!same && saved != opt.running).then(|| (value(opt, now), value(opt, next)))
}

/// Every saved change that this run does not have yet.
pub(super) fn waiting(s: &State) -> Vec<Waiting> {
    let options = s.opts.iter()
        .filter(|o| enforced(o).is_none() && !o.def.at_launch() && matches!(o.when(s.live), When::Start(_)))
        .filter_map(|o| {
            let (now, next) = step(s, o, o.wanted)?;
            Some(Waiting { label: catalog::words(o.def.key).label.into(), now, next })
        });
    let controls = [Id::PromptStyle, Id::VehicleAutoCenter].into_iter().filter_map(|id| {
        let (now, next) = controls::waiting(id)?;
        Some(Waiting { label: controls::words(id).0.into(), now, next })
    });
    options.chain(controls).collect()
}

fn setting(s: &State, item: Item) -> Setting {
    let pending = s.menu.shown_index(item);
    match item {
        Item::Option(key) => {
            let opt = option(s, key).unwrap();
            let def = opt.def;
            let current = effective(s, opt);
            let control = if matches!(def.target, OptionTarget::OutputSize { .. }) {
                let (w, h) = output();
                Control::Fixed(if w == 0 { value(opt, current) } else { format!("{w}×{h}") })
            } else if enforced(opt).is_some() {
                Control::Fixed(shown_value(s, opt, current))
            } else {
                let steps = Steps::option(s, opt);
                let index = steps.at.unwrap_or_default();
                let count = steps.order.len();
                match catalog::kind(def) {
                    Kind::Fixed => Control::Fixed(value(opt, current)),
                    Kind::Switch => Control::Switch(current.is_some_and(|v| v != 0.0)),
                    Kind::Slider => Control::Slider {
                        value: value(opt, current),
                        fraction: index as f32 / count.saturating_sub(1).max(1) as f32,
                    },
                    Kind::Stepper => Control::Stepper { value: shown_value(s, opt, current), index, count },
                }
            };
            let saved = pending.or(opt.wanted);
            let note = if let Some(text) = framegen::report(s, key).tag {
                if text == framegen::RESTART { Note::waiting(text) } else { Note::problem(text) }
            } else if def.at_launch() {
                Note::quiet("Set in the launcher")
            } else if enforced(opt).is_some() {
                Note::quiet(if key == "reflection_quality" { "Set by BEER" } else { FIXED })
            } else if s.manager.is_none() && def.target.in_block() {
                Note::problem("Not available in this game version")
            } else {
                match opt.when(s.live) {
                    When::Start(_) => match step(s, opt, saved) {
                        Some((now, next)) => Note::waiting(format!("{now} now, {next} from the next start")),
                        None => Note::quiet(LATER),
                    },
                    _ if opt.queued.is_some() => Note::waiting("Handing it to the game"),
                    When::Reset => Note::quiet("Changes right away, with one flicker"),
                    When::Now => Note::quiet(NOW),
                }
            };
            let changed = enforced(opt).is_none() && saved.is_some_and(|i| {
                default_value(s, opt).is_none_or(|v| (def.choices[i].value - v).abs() >= 1e-4)
            });
            Setting { label: catalog::words(key).label.into(), control, note, changed }
        }
        Item::Control(id) => {
            if let Some((_, value)) = controls::fixed(id) {
                return Setting {
                    label: controls::words(id).0.into(),
                    control: Control::Fixed(value.into()),
                    note: Note::quiet(FIXED),
                    changed: false,
                };
            }
            let listening = s.menu.rebind.as_ref().is_some_and(|rb| id == Id::Bind(rb.control_idx));
            let control = if id == Id::ResetDefaults && s.menu.armed {
                Control::Button("Press again to reset".into())
            } else {
                controls::control(id, pending, listening)
            };
            let changed = !controls::is_default(id);
            let note = if matches!(id, Id::ResetDefaults | Id::ResetWeather) {
                Note::default()
            } else if controls::active().is_err() {
                Note::problem("Keyboard and mouse controls are off")
            } else if controls::waits_for_start(id, pending) {
                Note::waiting("Changes at the next start")
            } else if controls::next_start(id) {
                Note::quiet(LATER)
            } else if matches!(id, Id::Bind(_)) {
                Note::default()
            } else {
                Note::quiet(NOW)
            };
            Setting { label: controls::words(id).0.into(), control, note, changed }
        }
    }
}

fn fixed_info(title: &str, about: &str, var: &str) -> Info {
    Info {
        title: title.into(),
        about: format!("{about} {var} fixes this value from outside the game."),
        ..Info::default()
    }
}

fn info(s: &State, item: Item) -> Info {
    let report = match item {
        Item::Option(key) => framegen::report(s, key),
        Item::Control(_) => Default::default(),
    };
    let mut facts = Vec::new();
    let (title, about, applies, default, reset) = match item {
        Item::Option(key) => {
            let opt = option(s, key).unwrap();
            let words = catalog::words(key);
            if opt.def.at_launch() {
                return Info { title: words.label.into(), about: words.about.into(), ..Info::default() };
            }
            if key == "reflection_quality" && enforced(opt).is_some() {
                return Info {
                    title: words.label.into(),
                    about: "BEER sets reflection quality. Choose Standard reflections in the launcher to use your saved choice.".into(),
                    ..Info::default()
                };
            }
            if opt.env.is_some() && let Some(var) = opt.def.env {
                let facts = framegen::facts(s, key);
                return Info { notice: report.notice, facts, ..fixed_info(words.label, words.about, var) };
            }
            let applies = match opt.when(s.live) {
                When::Now => "Right away",
                When::Reset => "Right away, with one flicker",
                When::Start(_) => "At the next start",
            };
            facts = framegen::facts(s, key);
            let default = if key == framegen::GENERATOR {
                framegen::auto_label(&s.menu.frame_gen)
            } else {
                value(opt, default_value(s, opt))
            };
            let reset = s.menu.shown_index(item).or(opt.wanted).is_some();
            (words.label, words.about.to_owned(), report.applies.unwrap_or(applies), default, reset)
        }
        Item::Control(id) => {
            let (label, about) = controls::words(id);
            if let Some((var, _)) = controls::fixed(id) {
                return fixed_info(label, about, var);
            }
            if matches!(id, Id::ResetDefaults | Id::ResetWeather) {
                return Info { title: label.into(), about: about.into(), ..Info::default() };
            }
            let applies = if controls::next_start(id) { "At the next start" } else { "Right away" };
            let reset = s.menu.shown_index(item).is_some() || !controls::is_default(id);
            (label, about.into(), applies, controls::default_text(id), reset)
        }
    };
    facts.insert(0, ("Applies".into(), applies.into()));
    facts.push(("Default".into(), default));
    Info { title: title.into(), notice: report.notice, about, facts, reset }
}

fn status(s: &State, item: Item) -> Option<Status> {
    let text = match item {
        Item::Control(_) if s.menu.rebind.is_some() => "Press a key or Mouse1 to Mouse5.".into(),
        Item::Control(Id::ResetWeather) => {
            let (text, problem) = crate::settings::weather_reset_status();
            return (!text.is_empty()).then(|| Status { text: text.into(), problem });
        }
        Item::Control(_) => controls::active().err()?.to_owned(),
        Item::Option(key) => {
            let opt = option(s, key)?;
            if s.manager.is_none() && opt.def.target.in_block() && !opt.def.at_launch() {
                return Some(Status {
                    text: "This game build cannot apply this setting.".into(),
                    problem: true,
                });
            }
            if framegen::report(s, key).blocked && s.menu.frame_gen.running.is_none() {
                return Some(Status { text: "Frame generation is not running.".into(), problem: true });
            }
            if matches!(opt.when(s.live), When::Start(_)) && let Some((now, _)) = step(s, opt, opt.wanted) {
                format!("Saved. This run keeps {now} until you restart the game.")
            } else {
                crate::settings::ours_status(opt.def)
            }
        }
    };
    (!text.is_empty()).then_some(Status { text, problem: false })
}
