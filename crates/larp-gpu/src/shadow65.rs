//! Optional daylight diagnostics. Track submitted sun, cascade and filter work,
//! with bounded fingerprints of the selected bindings and viewport. A fence
//! sample shows progress, not pixel motion or an exact execution timestamp.
use std::sync::{Mutex, OnceLock};

pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("PROSECCO_SHADOW_TRACE").is_some_and(|x| x == "1"))
}

// This is the validated game clock, never a substitute for a solar angle.
// Publish seconds and the observing title frame together. The clock is
// unavailable if the weather hook was not installed or no sample arrived.
static CLOCK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub fn note_sun_clock(seconds: u32, paused: bool) {
    if enabled() && seconds < 86400 {
        let value =
            (crate::frame::current() << 32) | ((paused as u64) << 31) | u64::from(seconds + 1);
        CLOCK.store(value, std::sync::atomic::Ordering::Relaxed);
    }
}
fn clock_sample(value: u64) -> Option<(u32, bool, u32)> {
    let seconds = (value as u32 & 0x7fff_ffff).checked_sub(1)?;
    (seconds < 86400).then_some((seconds, value & (1 << 31) != 0, (value >> 32) as u32))
}
const SUN: u16 = 1;
const CASCADE: u16 = 2;
const SOFT: u16 = 4;
const FILTER: u16 = 8;
const RESOLVE: u16 = 16;
const RAY: u16 = 32;
const CULL: u16 = 64;
const SHADOW: u16 = 128;

fn classify(name: &str, hash: &str) -> u16 {
    let n = name.to_ascii_lowercase();
    let pinned = matches!(
        hash,
        "9991e29feaa26e3e" | "2f03a2df10503cef" | "191ecaed66eea3b1"
    );
    if !pinned
        && [
            "tree",
            "foliage",
            "impostor",
            "contact",
            "headlight",
            "vehicle",
            "spotlight",
            "particle",
            "pointlight",
        ]
        .iter()
        .any(|s| n.contains(s))
    {
        return 0;
    }
    let cascade = n.contains("cascade") || n.contains("csm_") || n.contains("_csm");
    let sun = pinned
        || ((n.contains("sun") || n.contains("directional"))
            && (n.contains("shadow") || n.contains("tile")));
    if !sun && !cascade && !n.contains("shadow") {
        return 0;
    }
    let mut flags = SHADOW;
    if sun {
        flags |= SUN;
    }
    if cascade {
        flags |= CASCADE;
    }
    if n.contains("soft") {
        flags |= SOFT;
    }
    if n.contains("filter") || n.contains("blur") || n.contains("pcf") {
        flags |= FILTER;
    }
    if n.contains("resolve") || n.contains("combine") {
        flags |= RESOLVE;
    }
    if n.contains("raytrac") || n.contains("rtshadow") {
        flags |= RAY;
    }
    if n.contains("cull") {
        flags |= CULL;
    }
    flags
}

pub(crate) fn programs(stages: &[crate::pipeline::host::Stage]) -> u16 {
    if !enabled() {
        return 0;
    }
    let mut flags = 0;
    for stage in stages {
        let s = &stage.shader;
        let name = crate::cullfirst::program_name(&s.container).unwrap_or("");
        let mask = classify(name, &s.hash);
        flags |= mask;
        if mask != 0 {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 128 {
                tracing::info!(stage=s.stage,program=%s.hash,name,mask,"shadow65 program candidate (creation only)");
            }
        }
    }
    flags
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Sample {
    counts: [u32; 8],
    bindings: [u64; 4],
    targets: u64,
}
impl Sample {
    fn add(&mut self, rhs: &Self) {
        for (a, b) in self.counts.iter_mut().zip(rhs.counts) {
            *a = a.saturating_add(b);
        }
        for (a, b) in self.bindings.iter_mut().zip(rhs.bindings) {
            *a = a.wrapping_add(b);
        }
        self.targets = self.targets.wrapping_add(rhs.targets);
    }
    fn note(&mut self, flags: u16, depth: bool, binding: u64, target: u64) {
        let depth = depth && flags & CULL == 0;
        for (v, on) in self.counts.iter_mut().zip([
            flags & SUN != 0,
            flags & CASCADE != 0,
            flags & SOFT != 0,
            flags & FILTER != 0,
            flags & RESOLVE != 0,
            flags & RAY != 0,
            depth,
            flags & CULL != 0,
        ]) {
            *v = v.saturating_add(u32::from(on));
        }
        for (i, on) in [
            flags & SUN != 0,
            flags & CASCADE != 0,
            flags & (FILTER | SOFT) != 0,
            depth,
        ]
        .into_iter()
        .enumerate()
        {
            if on {
                self.bindings[i] = self.bindings[i].wrapping_add(binding);
            }
        }
        if depth {
            self.targets = self.targets.wrapping_add(target);
        }
    }
}

#[derive(Default)]
pub(crate) struct Trace(OnceLock<Box<Mutex<Sample>>>);
impl Trace {
    pub(crate) fn note(&self, flags: u16, depth: bool, binding: u64, target: u64) {
        self.0
            .get_or_init(|| Box::default())
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .note(flags, depth, binding, target);
    }
    pub(crate) fn clear(&self) {
        if let Some(v) = self.0.get() {
            *v.lock().unwrap_or_else(|e| e.into_inner()) = Sample::default();
        }
    }
    pub(crate) fn collect(&self, batch: &mut Option<Sample>) {
        if let Some(v) = self.0.get() {
            let s = v.lock().unwrap_or_else(|e| e.into_inner());
            if s.counts.iter().any(|&n| n != 0) {
                batch.get_or_insert_default().add(&s);
            }
        }
    }
}

#[derive(Default)]
struct Interval {
    sample: Sample,
    signals: [u64; 2],
}
static INTERVAL: OnceLock<Mutex<Interval>> = OnceLock::new();
pub(crate) fn submitted(sample: Sample, queue: usize, fence: u64) {
    if queue >= 2 || fence == u64::MAX || fence == 0 {
        return;
    }
    let mut i = INTERVAL
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    i.sample.add(&sample);
    i.signals[queue] = i.signals[queue].max(fence);
}

pub(crate) fn presented(done: [u64; 2], ok: bool) {
    let Some(slot) = INTERVAL.get() else { return };
    let Interval { sample: s, signals } =
        std::mem::take(&mut *slot.lock().unwrap_or_else(|e| e.into_inner()));
    static PRESENT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let ordinal = PRESENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Sample consecutive bursts. Bound log traffic on long drives.
    if ordinal % 300 >= 60 {
        return;
    }
    let clock = clock_sample(CLOCK.load(std::sync::atomic::Ordering::Relaxed));
    tracing::info!(ordinal,title=crate::frame::current(),clock_seconds_paused_frame=?clock,ok,?signals,?done,counts=?s.counts,
        bindings=?s.bindings,targets=s.targets,
        "shadow65 submitted candidates: sun/cascade/soft/filter/resolve/ray/depth/cull. Bindings: sun/cascade/filter/depth");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shadow65_clock_distinguishes_midnight_pause_and_no_sample() {
        assert_eq!(clock_sample(0), None);
        assert_eq!(
            clock_sample((42 << 32) | (1 << 31) | 1),
            Some((0, true, 42))
        );
        assert_eq!(clock_sample(86400), Some((86399, false, 0)));
    }
    #[test]
    fn shadow65_sun_filter_and_cascade_are_separate() {
        for name in [
            "VS_Tree_Shadow",
            "PS_ContactShadow",
            "VehicleHeadlightShadow",
            "SunGlare",
        ] {
            assert_eq!(classify(name, ""), 0);
        }
        assert_eq!(classify("", "9991e29feaa26e3e"), SUN | SHADOW);
        let mut sample = Sample::default();
        sample.note(classify("CS_SoftShadowFilter", ""), false, 2, 3);
        sample.note(classify("CS_SunShadowCascadeCull", ""), true, 7, 9);
        assert_eq!(sample.counts, [1, 1, 1, 1, 0, 0, 0, 1]);
        assert_eq!(sample.targets, 0);
    }
    #[test]
    fn shadow65_resubmission_and_reset() {
        let trace = Trace::default();
        trace.note(CASCADE, true, 1, 3);
        let mut batch = None;
        trace.collect(&mut batch);
        trace.collect(&mut batch);
        assert_eq!(batch.unwrap().counts[1], 2);
        trace.clear();
        batch = None;
        trace.collect(&mut batch);
        assert!(batch.is_none());
    }
}
