//! Original-frame feedback chooses a *future* opaque mask. Only the recording
//! stamp chooses a shader. No timing callback changes work already recorded.
use std::time::Duration;
use std::sync::{Mutex, OnceLock};
use super::{CULL, OPAQUE, PICTURE, Relaxed, held};

pub(super) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("PROSECCO_BEER_ADAPTIVE").as_deref() == Ok("1"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Tag {
    pub(super) frame: u64,
    pub(super) lite: bool,
}

impl Tag {
    pub(super) fn matches(self, words: u64, ready: Option<u64>) -> bool {
        self.frame == words && ready == Some(words)
    }
}

#[derive(Clone, Copy)]
struct Entry {
    tag: Tag,
    opaque: bool,
    culled: bool,
    invalid: bool,
    raw: Option<bool>,
}

// A tag can expire, never alias. Late work outside this window leaves the
// engine's resolve in place. We need no extra GPU texture or readback.
#[derive(Default)]
pub(super) struct Control {
    next: bool,
    samples: u32,
    micros: u64,
    windows: u32,
    steady: u32,
    newest: Option<Tag>,
    entries: [Option<Entry>; 16],
}

fn control() -> std::sync::MutexGuard<'static, Control> {
    static STATE: OnceLock<Mutex<Control>> = OnceLock::new();
    held(STATE.get_or_init(|| Mutex::new(Control::default())))
}

impl Control {
    // Require two slow half-seconds at 30 Hz, or six fast windows with
    // headroom for restoring the omitted rays. Never count an idle gap.
    pub(super) fn observe(&mut self, interval: Duration) {
        let us = interval.as_micros();
        if !(1_000..=150_000).contains(&us) {
            (self.samples, self.micros, self.windows, self.steady) = (0, 0, 0, 0);
            return;
        }
        self.micros += us as u64;
        self.samples += 1;
        if self.samples != 15 { return; }
        let mean = self.micros / 15;
        (self.samples, self.micros) = (0, 0);
        let qualifies = if self.next { mean <= 29_000 } else { mean >= 35_000 };
        self.windows = if qualifies { self.windows + 1 } else { 0 };
        // A 30 Hz cap can hide all headroom. After 600 stable frames near
        // that target, try Full again. The two slow-window guard still applies.
        self.steady = if self.next && mean <= 33_800 { self.steady + 1 } else { 0 };
        if self.steady >= 40 || self.windows >= if self.next { 6 } else { 2 } {
            self.next = !self.next;
            self.steady = 0;
            self.windows = 0;
            tracing::info!(mean_us = mean, requested_lite = self.next, "V715_BEER_ADAPTIVE pressure");
        }
    }

    pub(super) fn select(&mut self, frame: u64, hash: u64) -> Option<Tag> {
        let index = frame as usize % self.entries.len();
        let slot = &mut self.entries[index];
        if slot.is_none_or(|e| e.tag.frame != frame) {
            if self.newest.is_some_and(|t| frame <= t.frame) { return None; }
            let tag = Tag { frame, lite: self.next };
            if self.newest.is_none_or(|old| old.lite != tag.lite) {
                tracing::info!(frame, lite = tag.lite, "V715_BEER_ADAPTIVE mask latched");
            }
            self.newest = Some(tag);
            *slot = Some(Entry { tag, opaque: false, culled: false, invalid: false, raw: None });
        }
        let entry = slot.as_mut()?;
        entry.opaque |= hash == OPAQUE;
        entry.culled |= hash == CULL;
        Some(entry.tag)
    }

    pub(super) fn route(&mut self, frame: u64, offer: Option<bool>) -> Option<bool> {
        let index = frame as usize % self.entries.len();
        let e = self.entries[index].as_mut()?;
        if e.tag.frame != frame || e.invalid { return Some(false); }
        if e.raw.is_none() { e.raw = offer; }
        e.raw
    }

    pub(super) fn invalidate(&mut self, frame: u64) {
        let index = frame as usize % self.entries.len();
        if let Some(e) = self.entries[index].as_mut().filter(|e| e.tag.frame == frame) {
            e.invalid = true;
        }
    }

    pub(super) fn pair(&self, frame: u64) -> Option<Tag> {
        let entry = self.entries[frame as usize % self.entries.len()]?;
        (entry.tag.frame == frame && entry.opaque && entry.culled && !entry.invalid).then_some(entry.tag)
    }
}

pub(super) fn observe(interval: Duration) {
    control().observe(interval);
}

pub(super) fn select(frame: u64, hash: u64) -> Option<Tag> {
    control().select(frame, hash)
}

// Never request PSOs with the control lock held. Two concurrent
// recorders which race the first offer must use the same winning route.
pub(super) fn raw_for(frame: u64, offer: impl FnOnce() -> bool) -> bool {
    let frozen = control().route(frame, None);
    frozen.unwrap_or_else(|| {
        let candidate = offer();
        control().route(frame, Some(candidate)).unwrap_or(false)
    })
}

pub(super) fn follows(frame: u64) -> bool {
    control().route(frame, None) == Some(true)
}

pub(super) fn invalidate(frame: u64) {
    control().invalidate(frame);
    PICTURE.store(0, Relaxed);
}

pub(super) fn pair(frame: u64) -> Option<Tag> {
    control().pair(frame)
}

pub(super) fn miss(frame: u64) -> Result<(), String> {
    static MISSED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    invalidate(frame);
    super::super::clock::unpaired();
    let n = MISSED.fetch_add(1, Relaxed) + 1;
    if n.is_power_of_two() {
        tracing::warn!(frame, n, "V715_BEER_ADAPTIVE unpaired opaque resolve, engine output retained");
    }
    Err("Adaptive opaque words and cull did not share a recording frame".into())
}

pub(super) fn recorded(tag: Tag) {
    static LAST: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
    let state = 1 + u8::from(tag.lite);
    if LAST.swap(state, Relaxed) != state {
        PICTURE.store(0, Relaxed);
        tracing::info!(frame = tag.frame, lite = tag.lite, "V715_BEER_ADAPTIVE matched opaque energy recorded, reset RR history");
    }
}
