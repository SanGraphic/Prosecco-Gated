//! Playtest 5. Hints only. Never change required uploads, LOD or fence rules.
use std::sync::{OnceLock, atomic::{AtomicU32, Ordering::Relaxed}};
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("PROSECCO_VICE").as_deref() == Ok("1"))
}

// Eight recent present intervals, sustained load only. Cool down gradually
// after pressure to avoid re-acquiring spare VRAM immediately after eviction.
static LATE: AtomicU32 = AtomicU32::new(0);
static COOL: AtomicU32 = AtomicU32::new(0);
pub(crate) fn tick(us: u32) {
    if !enabled() { return; }
    let history = (LATE.load(Relaxed) << 1 | u32::from(us > 35_714)) & 255;
    LATE.store(history, Relaxed);
    COOL.store(if crate::cardmem::pressure_level() > 0 { 90 }
        else { COOL.load(Relaxed).saturating_sub(1) }, Relaxed);
}
pub(crate) fn late() -> bool { enabled() && LATE.load(Relaxed).count_ones() >= 5 }
fn guard(spare: u64, cool: u32, raw: bool, plus: bool) -> u64 {
    let margin = if plus { 48 } else if raw { 32 } else { 16 };
    spare.saturating_sub((margin + u64::from(cool.min(90)) * 2) << 20)
}
pub(crate) fn available(spare: u64) -> u64 {
    if !enabled() { return spare; }
    static MODE: OnceLock<(bool,bool)> = OnceLock::new();
    let &(raw,plus) = MODE.get_or_init(|| (std::env::var("LARP_RR_RAW").as_deref()==Ok("1"),
        std::env::var("PROSECCO_BEER_PLUS").as_deref()==Ok("1")));
    guard(spare, COOL.load(Relaxed),raw,plus)
}
fn ahead(bound:u64, pressure:u32, late:bool) -> u64 {
    match pressure {
        0 => bound,
        1 if !late => bound * 3 / 4,
        1 | 2 => bound / 2,
        _ => bound / 4,
    }
}
pub(crate) fn upload(bound:u64) -> u64 {
    if !enabled() { return bound; }
    ahead(bound, crate::cardmem::pressure_level(),late())
}
#[test]
fn vice5_limits_only_speculative_memory() {
    assert_eq!(guard(0,90,true,true),0);
    assert_eq!(guard(256<<20,0,true,true),208<<20);
    assert!(guard(256<<20,90,false,false)<guard(256<<20,0,false,false));
    assert_eq!(ahead(256,0,true),256);
    assert_eq!(ahead(256,1,false),192);
    assert_eq!(ahead(256,1,true),128);
    assert_eq!(ahead(256,3,true),64);
}
