//! Opt-in GPU clock. Count landed command-list intervals separately from
//! recorded NGX successes and real world-frame intervals. No fence waits.
use super::{Sums, lock, running};
use std::{fmt::Write, time::Duration};

#[derive(Default)]
pub(super) struct Sample {
    frames: u64,
    ns: u128,
    late: u64,
    misses: u64,
    rr: u64,
    sr: u64,
    full: u64,
    lite: u64,
    size: Option<([u32; 2], [u32; 2])>,
    mixed: bool,
}

impl Sample {
    fn frame(&mut self, took: Duration) {
        self.frames += 1;
        self.ns += took.as_nanos();
        self.late += u64::from(took.as_nanos() * 30 > 1_000_000_000);
    }

    fn evaluation(&mut self, rr: bool, render: [u32; 2], output: [u32; 2]) {
        if rr { self.rr += 1; } else { self.sr += 1; }
        let pair = (render, output);
        self.mixed |= self.size.replace(pair).is_some_and(|prev| prev != pair);
    }
}

pub(in crate::render) fn real_frame(took: Duration) {
    if let Some(c) = running() { lock(&c.sums).sample.frame(took); }
}

pub(in crate::render) fn evaluated(rr: bool, render: [u32; 2], output: [u32; 2]) {
    if let Some(c) = running() { lock(&c.sums).sample.evaluation(rr, render, output); }
}

pub(in crate::render) fn unpaired() {
    if let Some(c) = running() { lock(&c.sums).sample.misses += 1; }
}

pub(in crate::render) fn opaque(reduced: bool) {
    if let Some(c) = running() {
        let mut s = lock(&c.sums);
        if reduced { s.sample.lite += 1; } else { s.sample.full += 1; }
    }
}

// Identifiers shared with rrraw/state.rs. Label whole dispatches, never
// attribute every instruction in a mixed pass to intersection testing.
pub(in crate::render) fn classify(hash: u64) -> Option<(u64, &'static str)> {
    Some(match hash {
        0xfd83_93c7_f4e0_e3da => (32, "Opaque reflection trace"),
        0x0494_59e0_c78e_0d50 => (33, "Water trace"),
        0x1127_6d0c_8bbe_180a => (34, "Water SSR"),
        0x03e3_e267_83a5_799b => (35, "Reflection cull"),
        0xf0c9_1b4d_2578_f5bf => (36, "Reflection material"),
        0x4031_c6c0_5fa7_ec48 => (37, "Opaque resolve"),
        0x441c_0b39_40dd_fa2d => (38, "Water resolve"),
        0x1069_ceb5_74bc_92ca => (39, "Glass resolve"),
        0x7168_dd78_1ca7_efb9 => (40, "SSR variant"),
        0x6338_1c32_50b2_87fa => (41, "Reflection compute trace"),
        0xff6f_df23_ce0b_9048 => (42, "Spatial filtering"),
        0x7188_3e40_620a_567a | 0x6547_aeee_f562_cc81 | 0xac0a_990d_1e41_00f9 |
        0x3499_2f2b_65a7_89a5 | 0x6fad_2980_c277_4c90 | 0xdce0_85c0_7b94_14b6 => (43, "Title reflection passes"),
        _ => return super::super::raw_shadows::timing(hash),
    })
}

pub(super) fn report(s: &Sums, rate: f64, overlap: u64) -> String {
    encode(s, rate, overlap, super::super::raw::profile())
}

fn encode(s: &Sums, rate: f64, overlap: u64, mode: &str) -> String {
    let a = &s.sample;
    let ([w,h],[x,y]) = a.size.unwrap_or_default();
    // Totals avoid averaging rounded rates. Stages are never top-N truncated.
    let mut data = format!(
        "V715_RT schema=1 mode={mode} frames={} world={} ns={} late={} rr={} sr={} full={} lite={} size={w}x{h}-{x}x{y} unpaired={} mixed={} missing={} clipped={} invalid={} lists={} hz={:.0} overlap={overlap} stages=",
        s.frames, a.frames, a.ns, a.late, a.rr, a.sr, a.full, a.lite, a.misses, u8::from(a.mixed),
        s.without, s.clipped, s.invalid, s.queues[0].lists + s.queues[1].lists, rate * 1000.0);
    for id in (5..=46).filter(|i| !matches!(i, 6 | 9)) {
        for q in 0..=1 {
            if let Some((ticks, intervals)) = s.kinds.get(&(q,id)) {
                let _ = write!(data, "{id}:{q}:{ticks}:{intervals},");
            }
        }
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v715_real_intervals_include_hitches_and_separate_mixed_upscalers() {
        let mut s = Sums::default();
        s.frames = 2;
        s.sample.frame(Duration::from_millis(25));
        s.sample.frame(Duration::from_millis(175));
        s.sample.evaluation(true,[1120,624],[1920,1080]);
        s.sample.evaluation(false,[1280,720],[1920,1080]);
        s.kinds.insert((0,15), (123456,2));
        s.kinds.insert((1,15), (12,1));
        s.kinds.insert((0,45), (1,1));
        let line = encode(&s,1000.0,9,"beer");
        assert!(line.contains("world=2 ns=200000000 late=1 rr=1 sr=1"));
        assert!(line.contains("mixed=1") && line.contains("hz=1000000 overlap=9"));
        assert!(line.contains("15:0:123456:2,15:1:12:1,45:0:1:1,"));
    }

    #[test]
    fn v715_preserve_unknowns_and_distinct_passes() {
        assert_eq!(classify(0), None);
        assert_eq!(classify(0xffd9_788b_a9fe_c033).unwrap().0, 28);
        assert_eq!(classify(0x96cc_b14e_f981_fd85).unwrap().0, 30);
        assert_eq!(classify(0x441c_0b39_40dd_fa2d).unwrap().0, 38);
        assert_eq!(classify(0x1069_ceb5_74bc_92ca).unwrap().0, 39);
    }
}
