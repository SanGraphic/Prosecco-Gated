//! Backwards-compatible route metadata. No script call while recording.
use super::{CLEAR, name_hash, route};
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(super) struct Scene {
    minutes: Option<u32>,
    weather: Option<u32>,
}
static ROUTE: OnceLock<[Scene; route::MOST]> = OnceLock::new();
static CHECK: Mutex<Option<Check>> = Mutex::new(None);
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Check {
    requested: Scene,
    actual: Scene,
    known: bool,
}

impl Scene {
    pub fn observe() -> Self {
        let (minutes, weather, _) = crate::rain::scene(0);
        Self { minutes, weather }
    }
    pub fn append(self, text: &mut String, index: usize) {
        let value = |x: Option<u32>| x.map_or_else(|| "-".into(), |v| v.to_string());
        text.push_str(&format!(
            "# scene65 {index} {} {}\n",
            value(self.minutes),
            value(self.weather)
        ));
    }
    fn requested(self, night: bool, rain: bool) -> Self {
        Self {
            minutes: Some(if night {
                23 * 60
            } else {
                self.minutes.unwrap_or(12 * 60)
            }),
            weather: Some(if rain {
                name_hash("RAIN")
            } else {
                self.weather.unwrap_or(CLEAR)
            }),
        }
    }
}

fn parse(text: &str) -> [Scene; route::MOST] {
    let mut out = [Scene::default(); route::MOST];
    for line in text.lines().filter_map(|s| s.strip_prefix("# scene65 ")) {
        let mut words = line.split_whitespace();
        let Some(slot) = words
            .next()
            .and_then(|n| n.parse::<usize>().ok())
            .and_then(|i| out.get_mut(i))
        else {
            continue;
        };
        let minutes = words
            .next()
            .and_then(|x| x.parse().ok())
            .filter(|&m| m < 1440);
        let weather = words
            .next()
            .and_then(|x| x.parse().ok())
            .filter(|&w| w != 0);
        if words.next().is_none() {
            *slot = Scene { minutes, weather };
        }
    }
    out
}
pub(super) fn load(text: &str) {
    let _ = ROUTE.set(parse(text));
}

pub(super) fn prepare(index: usize) -> (u32, u32, bool) {
    let recorded = ROUTE
        .get()
        .and_then(|r| r.get(index))
        .copied()
        .unwrap_or_default();
    let flag = |s| std::env::var(s).as_deref() == Ok("1");
    let requested = recorded.requested(flag("PROSECCO_BENCH_NIGHT"), flag("PROSECCO_BENCH_RAIN"));
    let (minutes, weather) = (requested.minutes.unwrap(), requested.weather.unwrap());
    let (_, _, known) = crate::rain::scene(weather);
    tracing::info!(
        index,
        ?recorded,
        minutes,
        weather,
        known,
        "benchmark: conditions requested"
    );
    *CHECK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Check {
        requested,
        known,
        actual: Scene::default(),
    });
    (minutes, weather, known)
}

pub(super) fn check_start() {
    let mut slot = CHECK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(check) = slot.as_mut() {
        check.actual = Scene::observe();
        tracing::info!(
            ?check,
            matched = check.matches(),
            "benchmark: observed at timing start"
        );
    }
}
pub(super) fn result() -> Option<Check> {
    CHECK.lock().unwrap_or_else(|e| e.into_inner()).take()
}
impl Check {
    fn matches(self) -> bool {
        // The game clock advances while streaming and settling before timing.
        self.known
            && self.actual.weather.is_some()
            && self.requested.weather == self.actual.weather
            && self
                .requested
                .minutes
                .zip(self.actual.minutes)
                .is_some_and(|(a, b)| (1440 + b - a) % 1440 <= 30)
    }
    pub fn write(self, entry: &mut String) {
        entry.push_str(&format!(",\"conditionsMatch\":{}", self.matches()));
        for (key, value) in [
            ("requestedMinute", self.requested.minutes),
            ("requestedWeather", self.requested.weather),
            ("observedMinute", self.actual.minutes),
            ("observedWeather", self.actual.weather),
        ] {
            if let Some(v) = value {
                entry.push_str(&format!(",\"{key}\":{v}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_legacy_and_overrides() {
        let scene = Scene {
            minutes: Some(1439),
            weather: Some(CLEAR),
        };
        let mut data = String::from("stretch City\npoint 0 0 0 0 0 0\npoint 10 10 0 0 0 0\n");
        scene.append(&mut data, 1);
        let loaded = parse(&data);
        assert_eq!(route::read(&data).unwrap().len(), 1);
        assert_eq!(loaded[1].requested(false, false), scene);
        assert_eq!(loaded[0].requested(false, false).minutes, Some(720));
        assert_eq!(
            loaded[1].requested(true, true),
            Scene {
                minutes: Some(1380),
                weather: Some(0x54A69840)
            }
        );
        assert_eq!(
            parse("# scene65 0 2000 0\n# scene65 42 1 1\n")[0],
            Scene::default()
        );
    }
    #[test]
    fn missing_and_mismatched_are_not_proof() {
        let expected = Scene {
            minutes: Some(1439),
            weather: Some(CLEAR),
        };
        let mut c = Check {
            requested: expected,
            known: true,
            actual: Scene::default(),
        };
        assert!(!c.matches());
        c.actual = Scene {
            minutes: Some(1),
            ..expected
        };
        assert!(c.matches());
        c.known = false;
        assert!(!c.matches());
        c.known = true;
        c.actual.minutes = Some(500);
        assert!(!c.matches());
        c.actual = expected.requested(false, true);
        assert!(!c.matches());
    }
}
