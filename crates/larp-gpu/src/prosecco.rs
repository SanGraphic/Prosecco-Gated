//! Prosecco's own switches, read once.
use std::sync::OnceLock;

// A mode is immutable for this process. Only an explicit "1" opts in.
macro_rules! perf_switch {
    ($getter:ident, $key:literal) => {
        #[inline]
        pub(crate) fn $getter() -> bool {
            static ON: OnceLock<bool> = OnceLock::new();
            *ON.get_or_init(|| requested(std::env::var_os($key).as_deref()))
        }
    };
}

// V5.4 is usable from the normal launcher. A zero is an explicit veto.
// Isolation of user data and driver settings never depends on these switches.
fn automatic(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_none() || requested(value)
}

#[inline]
pub(crate) fn adaptive47() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| automatic(std::env::var_os("PROSECCO_ADAPTIVE_47").as_deref()))
}

#[inline]
pub(crate) fn adaptive_cpu() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| adaptive47() && automatic(std::env::var_os("PROSECCO_AUTO_CPU").as_deref()))
}

#[test]
fn adaptive47_process_policy_respects_vetoes() {
    let default_or_one = |key| matches!(std::env::var(key).as_deref(), Ok("1") | Err(std::env::VarError::NotPresent));
    let enabled = default_or_one("PROSECCO_ADAPTIVE_47");
    assert_eq!(adaptive47(), enabled);
    assert_eq!(adaptive_cpu(), enabled && default_or_one("PROSECCO_AUTO_CPU"));
    assert!(automatic(None));
    assert!(automatic(Some("1".as_ref())));
    for off in ["0", "", "false", "01", "1 "] {
        assert!(!automatic(Some(off.as_ref())));
    }
}

// These two keep state from one use to a later one (a slab's charge, a list's
// writes), so they never change in play.
perf_switch!(upstream_slab, "PROSECCO_UPSTREAM_SLAB");
perf_switch!(upstream_light, "PROSECCO_UPSTREAM_LIGHT");
perf_switch!(upstream_fg, "PROSECCO_UPSTREAM_FG");
perf_switch!(upstream_amd, "PROSECCO_UPSTREAM_AMD");

perf_switch!(prefix31, "LARP_CITY_PREFIX31");
perf_switch!(blob31, "LARP_CITY_BLOB31");
perf_switch!(write30, "LARP_CITY_WRITE30");
perf_switch!(pipe26, "LARP_CITY_PIPE26");
perf_switch!(arc26, "LARP_CITY_ARC26");
perf_switch!(fence26, "LARP_CITY_FENCE26");

#[test]
fn perf31_independent_switches() {
    let on = |key| std::env::var(key).as_deref() == Ok("1");
    assert_eq!(prefix31(), on("LARP_CITY_PREFIX31"));
    assert_eq!(blob31(), on("LARP_CITY_BLOB31"));
}

#[test]
fn perf26_independent_switches() {
    assert_eq!(write30(), std::env::var("LARP_CITY_WRITE30").as_deref() == Ok("1"));
    assert_eq!(pipe26(), std::env::var("LARP_CITY_PIPE26").as_deref() == Ok("1"));
    assert_eq!(arc26(), std::env::var("LARP_CITY_ARC26").as_deref() == Ok("1"));
    assert_eq!(fence26(), std::env::var("LARP_CITY_FENCE26").as_deref() == Ok("1"));
}

fn requested(value: Option<&std::ffi::OsStr>) -> bool {
    value == Some(std::ffi::OsStr::new("1"))
}

pub(crate) fn transfer_reuse42() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| requested(std::env::var_os("PROSECCO_TRANSFER_REUSE").as_deref()))
}

#[test]
fn transfer42_exact_switch() {
    assert!(requested(Some("1".as_ref())));
    assert!(!requested(None));
    for v in ["", "0", "true", "01", "1 ", " 1"] {
        assert!(!requested(Some(v.as_ref())));
    }
}

pub(crate) fn announce() {
    let on: Vec<&str> = [
        ("adaptive", adaptive47()), ("auto processor", adaptive_cpu()), ("transfer reuse", transfer_reuse42()),
        ("slab", upstream_slab()), ("light", upstream_light()), ("frame generation", upstream_fg()), ("amd", upstream_amd()),
        ("pipe", pipe26()), ("arc", arc26()), ("fence", fence26()), ("write", write30()), ("prefix", prefix31()), ("blob", blob31()),
    ].into_iter().filter_map(|(name, on)| on.then_some(name)).collect();
    tracing::info!("Prosecco {}: {}", env!("CARGO_PKG_VERSION"), on.join(", "));
}

#[test]
fn prosecco_switches_take_only_an_exact_one() {
    use std::ffi::OsStr;
    assert!(!requested(None));
    for v in ["", "0", "1 ", "true", "enabled"] {
        assert!(!requested(Some(OsStr::new(v))));
    }
    assert!(requested(Some(OsStr::new("1"))));
}
