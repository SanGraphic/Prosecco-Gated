//! V7 optional, local weather variation. Only the output blend is borrowed.
//! Protect authored calendar, time, scripts and saves. No forced-weather API.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sky {
    Clear,
    Cloud,
    Mist,
    Fog,
    Rain,
    Heavy,
    Storm,
}
fn sky(kind: u32) -> Option<Sky> {
    Some(match kind {
        0xf5a87b65 | 0x614a1f91 | 0x36a83d84 => Sky::Clear,
        0x30fdaf5c | 0xbb898d2d | 0x19d4f1d9 | 0x27c5e0d7 | 0xcd489a71 => Sky::Cloud,
        0x5974e8e5 => Sky::Mist,
        0xd61bde01 => Sky::Fog,
        0x995c7f44 | 0xe72679d5 | 0x031e5073 | 0x54a69840 => Sky::Rain,
        0xe7cb5783 | 0x7d710bf6 => Sky::Heavy,
        0x7c1c4a13 | 0x606dfa69 => Sky::Storm,
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Output(i32, i32, f32);
impl Output {
    fn stable(self) -> Option<i32> {
        let Self(a, b, k) = self;
        if !(0.0..=1.0).contains(&k) || a < 0 || b < -1 {
            return None;
        }
        if a == b || b == -1 || k == 0.0 {
            Some(a)
        } else if k == 1.0 {
            Some(b)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Plan {
    start: i32,
    length: i32,
    peak: Sky,
    strength: f32,
    path: [i32; 5],
}
const START_WINDOW: i32 = 30 * 60;
const BOUNDARY_BUFFER: i32 = 10 * 60;

fn plan(day: i32, rank: i32, slots: &[(i32, Sky, u16)]) -> Option<Plan> {
    if day < 0 || !(0..8).contains(&rank) || slots.is_empty() {
        return None;
    }
    let mut seed = 1 ^ (day as u32 + 1).wrapping_mul(0x9e3779b1) ^ ((rank as u32) << 24);
    let mut rand = || {
        seed = seed.wrapping_add(0x6d2b79f5);
        let mut z = (seed ^ (seed >> 15)).wrapping_mul(1 | seed);
        z ^= z.wrapping_add((z ^ (z >> 7)).wrapping_mul(61 | z));
        ((z ^ (z >> 14)) as f64) / 4294967296.0
    };
    let weight = |s: Sky| match s {
        Sky::Clear | Sky::Cloud => 0.0,
        Sky::Mist | Sky::Rain => 1.0,
        Sky::Fog => 0.65,
        Sky::Heavy => 0.85,
        Sky::Storm => 0.45,
    };
    let total: f64 = slots.iter().map(|r| r.2 as f64).sum();
    let wet: f64 = slots
        .iter()
        .filter(|r| weight(r.1) > 0.)
        .map(|r| r.2 as f64)
        .sum();
    // Within the seasonal ceiling, reserve a chance of shallow morning
    // mist or evening haze on days that would have had no additional event.
    // Never substitute an out-of-season fog preset to meet this target.
    let chance = (1.25 * wet / total.max(1.)).min(0.42);
    let roll = rand();
    let light_air = roll >= chance;
    if light_air
        && (roll >= (chance + 0.14).min(0.42)
            || !slots
                .iter()
                .any(|&(_, kind, n)| n > 0 && matches!(kind, Sky::Mist | Sky::Fog)))
    {
        return None;
    }
    let pick = |draw: f64, only: Option<Sky>| {
        let w = |s| only.map_or_else(|| weight(s), |kind| if kind == s { 1.0 } else { 0.0 });
        let mut residual = draw * slots.iter().map(|r| r.2 as f64 * w(r.1)).sum::<f64>();
        slots
            .iter()
            .find(|r| {
                residual -= r.2 as f64 * w(r.1);
                residual < 0.0
            })
            .copied()
    };
    let (id, peak, _) = if light_air {
        let draw = rand();
        pick(draw, Some(Sky::Mist)).or_else(|| pick(draw, Some(Sky::Fog)))?
    } else {
        pick(rand(), None)?
    };
    let haze = matches!(peak, Sky::Mist | Sky::Fog);
    let start = if haze {
        if rand() < 0.62 { 300 } else { 1060 }
    } else {
        670
    };
    let start = start + (rand() * if haze { 80.0 } else { 305.0 }) as i32;
    let strength = if light_air {
        0.12 + rand() as f32 * 0.16
    } else if haze {
        0.25 + rand() as f32 * if peak == Sky::Mist { 0.4 } else { 0.24 }
    } else {
        1.0
    };
    let path = if haze {
        [id; 5]
    } else {
        let cloud = pick(rand(), Some(Sky::Cloud))?.0;
        let rain = pick(rand(), Some(Sky::Rain))?.0;
        [cloud, rain, id, rain, cloud]
    };
    Some(Plan {
        start: start * 60,
        length: if light_air {
            45 + (rand() * 31.) as i32
        } else {
            75 + (rand() * 51.) as i32
        } * 60,
        peak,
        strength,
        path,
    })
}
impl Plan {
    fn mist(self) -> bool {
        matches!(self.peak, Sky::Mist | Sky::Fog)
    }

    // The original candidate can wait briefly for a scripted hold or a
    // scheduled transition to finish.
    fn can_start(self, second: i32) -> bool {
        (0..START_WINDOW).contains(&(second - self.start))
    }

    fn fit(self, second: i32, room: i32) -> Option<Self> {
        if !self.can_start(second) || room < BOUNDARY_BUFFER {
            return None;
        }
        if !self.mist() {
            // Slide the entire rain event, including buildup and clearing,
            // only when it still fits before the authored boundary.
            return (room >= self.length + BOUNDARY_BUFFER).then_some(Self {
                start: second,
                ..self
            });
        }
        let length = self.length.min(room - BOUNDARY_BUFFER).min(self.start + self.length - second);
        (length >= 30 * 60).then_some(Self { start: second, length, ..self })
    }

    fn sample(self, base: i32, second: i32) -> Output {
        let u = ((second - self.start) as f32 / self.length as f32).clamp(0., 1.);
        let v = (u / 0.75).min(0.5) + ((u - 0.625) / 0.75).max(0.);
        let smooth = |a: f32| a * a * (3. - 2. * a);
        if self.mist() {
            // The engine still owns scattering and colour. Vary only the
            // blend into its seasonal type. Use elapsed game time, never
            // render rate. The envelope and its slope vanish at both ends.
            let fade = smooth((u * 3.).min(1.)) * smooth(((1. - u) * 3.).min(1.));
            let elapsed = (second - self.start) as f32;
            let phase = self.start.rem_euclid(1380) as f32;
            let drift = 0.84 + 0.10 * (elapsed * (std::f32::consts::TAU / 1380.)).sin()
                + 0.06 * ((elapsed + phase) * (std::f32::consts::TAU / 2220.)).sin();
            return Output(base, self.path[0], self.strength * fade * drift.clamp(0., 1.));
        }
        let keys = [
            base,
            self.path[0],
            self.path[1],
            self.path[2],
            self.path[3],
            self.path[4],
            base,
        ];
        let x = v * 6.;
        let i = (x as usize).min(5);
        Output(keys[i], keys[i + 1], smooth(x - i as f32))
    }
}
#[derive(Default)]
struct Forecast {
    key: Option<(i32, i32, usize, i32, u32)>,
    proposal: Option<Plan>,
    last_tick: Option<i64>,
    rain_armed: bool,
    active: Option<i32>,
    fitted: Option<Plan>,
    last_day: Option<i32>,
    next_start: i64,
    previous: Option<(Output, Output, usize)>,
    last_log: Option<(i32, i32, i32, i32, bool)>,
    horizon: Option<(i32, i32, i32, i32, u32, Option<i32>)>,
}
impl Forecast {
    fn advance(
        &mut self,
        day: i32,
        second: i32,
        base: Option<i32>,
        room: Option<i32>,
    ) -> Option<Output> {
        let now = i64::from(day) * 86400 + i64::from(second);
        let previous = self.last_tick.replace(now);
        let continuous = previous.is_some_and(|old| (0..=120).contains(&(now - old)));
        if !continuous {
            self.rain_armed = false;
        } else if let Some(p) = self.proposal.filter(|p| !p.mist()) {
            let scheduled = i64::from(day) * 86400 + i64::from(p.start);
            // Observe the scheduled time on a continuous clock before retrying.
            // A load or trainer jump into the retry window cannot arm it.
            self.rain_armed |= previous.is_some_and(|old| old < scheduled && now >= scheduled);
        }
        let Some(base) = base.filter(|_| continuous) else {
            self.active = None;
            self.fitted = None;
            return None;
        };
        let p = if let Some(active) = self.active {
            let Some(p) = self.fitted.filter(|p| {
                active == base && second >= p.start && second < p.start + p.length
                    && room.is_some_and(|r| r >= p.start + p.length - second + BOUNDARY_BUFFER)
            }) else {
                self.active = None;
                self.fitted = None;
                return None;
            };
            p
        } else {
            if now < self.next_start || self.last_day.is_some_and(|d| d >= day) {
                return None;
            }
            let proposed = self.proposal?;
            if !proposed.mist() && !self.rain_armed {
                return None;
            }
            let p = proposed.fit(second, room?)?;
            self.fitted = Some(p);
            self.last_day = Some(day);
            self.next_start = now + i64::from(p.length) + 43200;
            self.active = Some(base);
            tracing::info!(
                "V7_FORECAST begin day={day} sky={:?} seconds={} delay_s={}",
                p.peak,
                p.length,
                p.start - proposed.start
            );
            p
        };
        Some(p.sample(base, second))
    }
}
static STATE: OnceLock<Mutex<Forecast>> = OnceLock::new();
fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("PROSECCO_FORECAST").as_deref() == Ok("1"))
}
fn state() -> std::sync::MutexGuard<'static, Forecast> {
    STATE
        .get_or_init(|| Mutex::new(Forecast::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

// Use the same validated weather globals and owning update thread as the normal cycle.
// Never change a force, override, clock, schedule entry, mission flag or season.
unsafe fn output(t: &At) -> Output {
    let g = &t.w.globals;
    unsafe {
        Output(
            get(t.g(g.prev_type_idx)),
            get(t.g(g.next_type_idx)),
            get(t.g(g.type_interp)),
        )
    }
}
unsafe fn apply(t: &At, out: Output) {
    let g = &t.w.globals;
    unsafe {
        put(t.g(g.prev_type_idx), out.0);
        put(t.g(g.next_type_idx), out.1);
        put(t.g(g.type_interp), out.2);
    }
}
pub(super) unsafe fn restore(t: &At, interrupt: bool) {
    if !enabled() {
        return;
    }
    let mut s = state();
    if interrupt {
        s.active = None;
        s.fitted = None;
        s.last_tick = None;
        s.rain_armed = false;
        s.key = None;
        s.horizon = None;
    }
    if let Some((before, mine, table)) = s.previous.take() {
        // Only restore the complete, unchanged triple in the same table generation.
        unsafe {
            if get::<usize>(t.g(t.w.globals.types_ptr)) == table && output(t) == mine {
                apply(t, before)
            } else {
                s.active = None;
                s.fitted = None;
                s.last_tick = None;
                s.rain_armed = false;
            }
        }
    }
}
/// Find a boundary in the shifted daily pattern, stopping at midnight even if the next day is clear.
unsafe fn boundary(t: &At, clk: DateTime, ci: usize, si: usize) -> Option<i32> {
    let g = &t.w.globals;
    let offset = unsafe { get::<f32>(t.g(g.time_offset)) };
    if !offset.is_finite() || offset.abs() > 2.0 {
        return None;
    }
    unsafe {
        let mut shifted = clk;
        let days = get::<i32>(t.g(g.day_offset));
        if !(-3650..=3650).contains(&days) {
            return None;
        }
        t.add_days(&mut shifted, days);
        t.add_seconds(&mut shifted, (offset * 86400.) as i32);
        if !clock_is_valid(&shifted) {
            return None;
        }
        let cyc = *(*get::<*const SetEntry>(t.g(g.weather_sets_ptr)).add(ci))
            .cycles
            .add(si);
        let day = usize::try_from(t.days_since_year(&shifted, 1970)).ok()? % usize::from(cyc.count);
        let pat = *cyc.days.add(day) as usize;
        if pat >= usize::from(get::<u16>(t.g(g.day_patterns_count))) {
            return None;
        }
        let p = *get::<*const DayPattern>(t.g(g.day_patterns_ptr)).add(pat);
        if p.cum_times.is_null() || p.count_t == 0 || p.count_t > 256 || p.count_t > p._cap_t {
            return None;
        }
        let current = shifted.hour * 3600 + shifted.minute * 60 + shifted.second;
        let mut next = 86400;
        for i in 0..usize::from(p.count_t) {
            let frac = *p.cum_times.add(i);
            if !(0.0..=1.0).contains(&frac) {
                return None;
            }
            let at = (frac * 86400.).round() as i32;
            if at > current {
                next = next.min(at)
            }
        }
        Some(next - current)
    }
}
/// Caller validated the active tables, clock, ranked indices and current ownership.
pub(super) unsafe fn tick(t: &At, clk: DateTime, ci: u32, si: u32, allowed: bool) {
    if ci >= 4 || si >= 2 {
        unsafe { restore(t, true) };
        return;
    }
    let g = &t.w.globals;
    let rank = (2 * ci + si) as i32;
    let second = clk.hour * 3600 + clk.minute * 60 + clk.second;
    // When disabled only collect minute statistics.
    if !enabled() && second % 60 != 0 {
        return;
    }
    let table = unsafe { get::<usize>(t.g(g.types_ptr)) };
    let day = unsafe { t.days_since_year(&clk, 1970) };
    if day < 0 || table == 0 {
        return;
    }
    let original = unsafe { output(t) };
    let off = unsafe { get::<i32>(t.g(g.day_offset)) };
    let shift = unsafe { get::<f32>(t.g(g.time_offset)) }.to_bits();
    let mut s = state();
    let room = match s.horizon {
        Some((d, r, start, o, f, at))
            if d == day
                && r == rank
                && off == o
                && f == shift
                && (0..30).contains(&(second - start))
                && at.is_none_or(|at| at > second) =>
        {
            at.map(|a| a - second)
        }
        _ => {
            let gap = unsafe { boundary(t, clk, ci as usize, si as usize) };
            s.horizon = Some((day, rank, second, off, shift, gap.map(|d| d + second)));
            gap
        }
    };
    let key = (day, second / 60, original.0, original.1, allowed);
    let new_minute = s.last_log != Some(key);
    if new_minute {
        s.last_log = Some(key);
        tracing::info!(
            "V7_WEATHER_SAMPLE day={day} second={second} rank={rank} free={allowed} prev={} next={} blend={:.3} boundary_s={} trial={}",
            original.0,
            original.1,
            original.2,
            room.unwrap_or(-1),
            enabled()
        );
    }
    if !enabled() {
        return;
    }
    let schedule_key = (day, rank, table, off, shift);
    if s.key != Some(schedule_key) {
        s.key = Some(schedule_key);
        s.active = None;
        s.fitted = None;
        s.last_tick = None;
        s.rain_armed = false;
        let slots = unsafe { ensure_season_map(t) }.calendar[rank as usize]
            .iter()
            .enumerate()
            .skip(17)
            .filter(|(_, n)| **n > 0)
            .filter_map(|(i, n)| Some((i as i32, sky(unsafe { type_kind(t, i as i32) }?)?, *n)))
            .collect::<Vec<_>>();
        s.proposal = plan(day, rank, &slots);
        tracing::info!(
            "V7_FORECAST day={day} rank={rank} choices={} plan={:?}",
            slots.len(),
            s.proposal
        );
    }
    if new_minute && s.active.is_none() {
        if let Some(p) = s.proposal.filter(|p| p.can_start(second)) {
            if p.mist() {
                tracing::info!("V708_MIST window day={day} second={second} free={allowed} stable={:?} boundary_s={} already_used={}", original.stable(), room.unwrap_or(-1), s.last_day == Some(day));
            } else {
                tracing::info!(
                    "V7_FORECAST rain_window day={day} second={second} armed={} free={allowed} stable={:?} boundary_s={} need_s={} cooldown={}",
                    s.rain_armed,
                    original.stable(),
                    room.unwrap_or(-1),
                    p.length + BOUNDARY_BUFFER,
                    s.last_day.is_some_and(|d| d >= day)
                        || i64::from(day) * 86400 + i64::from(second) < s.next_start
                );
            }
        }
    }
    let base = original.stable().filter(|_| allowed);
    let base = if s.active.is_some() {
        base
    } else {
        base.filter(|&i| {
            s.proposal
                .is_some_and(|p| p.can_start(second) && s.last_day != Some(day))
                && matches!(
                    unsafe { type_kind(t, i) }.and_then(sky),
                    Some(Sky::Clear | Sky::Cloud)
                )
        })
    };
    let was = s.active.is_some();
    if let Some(out) = s.advance(day, second, base, room) {
        let count = unsafe { get::<u32>(t.g(g.type_count)) };
        if [out.0, out.1]
            .iter()
            .all(|&i| i >= 0 && i < (count.min(MAX_WEATHER_TYPES as u32) as i32))
            && unsafe { output(t) } == original
        {
            unsafe { apply(t, out) };
            s.previous = Some((original, out, table));
            if (new_minute || !was) && s.fitted.is_some_and(Plan::mist) {
                tracing::info!("V708_MIST day={day} second={second} from={} to={} weather_blend={:.4} boundary_s={}", out.0, out.1, out.2, room.unwrap_or(-1));
            }
        } else {
            s.active = None;
            s.fitted = None;
        }
    }
    if was && s.active.is_none() {
        tracing::info!("V7_FORECAST end day={day} second={second} eligible={allowed}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn mist() -> Plan {
        Plan { start: 19200, length: 3600, peak: Sky::Mist, strength: 0.28, path: [27; 5] }
    }
    #[test]
    fn v708_late_mist_fades_from_clear_and_keeps_original_end() {
        let p = mist();
        let mut s = Forecast { proposal: Some(p), ..Default::default() };
        let resume = p.start + 600;
        assert!(s.advance(1, resume - 1, None, Some(3600)).is_none());
        assert_eq!(s.advance(1, resume, Some(21), Some(3600)), Some(Output(21, 27, 0.)));
        let mut last = 0.0;
        for dt in 1..3000 {
            let Output(a, b, k) = s.advance(1, resume + dt, Some(21), Some(3600 - dt)).unwrap();
            assert_eq!((a, b), (21, 27));
            assert!((0.0..=p.strength).contains(&k) && (k - last).abs() < 0.002);
            last = k;
        }
        assert!(last < 0.0001);
        assert!(s.advance(1, resume + 3000, Some(21), Some(600)).is_none());
    }
    #[test]
    fn v708_mist_respects_buffer_script_changes_and_no_reentry() {
        let p = mist();
        assert_eq!(p.fit(p.start, 2400).unwrap().length, 1800);
        assert!(p.fit(p.start, 2399).is_none());
        assert!(p.fit(p.start + 1800, 7200).is_none());
        for (base, room, delta) in [(None,Some(4800),1),(Some(22),Some(4800),1),
                                    (Some(21),None,1),(Some(21),Some(4800),121)] {
            let mut s = Forecast { proposal: Some(p), ..Default::default() };
            s.advance(1, p.start - 1, Some(21), Some(4800));
            assert!(s.advance(1, p.start, Some(21), Some(4800)).is_some());
            assert!(s.advance(1, p.start + delta, base, room).is_none());
            assert!(s.advance(1, p.start + delta + 1, Some(21), Some(4800)).is_none());
        }
    }
    #[test]
    fn v708_mist_changes_slowly_even_at_peak_without_touching_storms() {
        let p = mist();
        let a = p.sample(21, p.start + 1400);
        assert_ne!(a, p.sample(21, p.start + 1850));
        assert_eq!(a, p.sample(21, p.start + 1400));
        assert_eq!(p.sample(21, p.start), Output(21, 27, 0.));
    }
    fn example() -> Plan {
        Plan {
            start: 30000,
            length: 5400,
            peak: Sky::Storm,
            strength: 1.,
            path: [22, 23, 24, 23, 22],
        }
    }
    #[test]
    fn v7_rain_retry_preserves_the_full_event_and_boundary_buffer() {
        let p = example();
        let resume = p.start + 1261;
        let room = p.length + BOUNDARY_BUFFER;
        let mut f = Forecast { proposal: Some(p), ..Default::default() };
        for second in ((p.start - 1)..resume).step_by(60) {
            assert!(f.advance(1, second, None, Some(15000)).is_none());
        }
        assert!(f.advance(1, resume - 1, Some(21), Some(room - 1)).is_none());
        assert_eq!(f.advance(1, resume, Some(21), Some(room)), Some(Output(21, 22, 0.)));
        for elapsed in (0..p.length).step_by(60) {
            assert_eq!(
                f.advance(1, resume + elapsed, Some(21), Some(room - elapsed)),
                Some(p.sample(21, p.start + elapsed))
            );
        }
        assert!(f.advance(1, resume + p.length, Some(21), Some(BOUNDARY_BUFFER)).is_none());
    }

    #[test]
    fn v7_rain_retry_expires_and_clock_jumps_disarm_it() {
        let p = example();
        let mut f = Forecast { proposal: Some(p), ..Default::default() };
        let room = Some(10000);
        assert!(f.advance(1, p.start - 1, None, room).is_none());
        assert!(f.advance(1, p.start, None, room).is_none());
        assert!(f.rain_armed);
        assert!(f.advance(1, p.start + 121, Some(21), room).is_none());
        assert!(f.advance(1, p.start + 122, Some(21), room).is_none());
        assert!(!f.rain_armed);
        assert!(f.advance(1, p.start, Some(21), room).is_none());
        assert!(f.advance(1, p.start + 1, Some(21), room).is_none());
        assert!(p.fit(p.start + START_WINDOW - 1, room.unwrap()).is_some());
        assert!(p.fit(p.start + START_WINDOW, room.unwrap()).is_none());
    }

    #[test]
    fn v7_weather_no_special_or_missing_seasonal_types() {
        assert_eq!(sky(0x320d0951), None);
        let mut picked = 0;
        for d in 0..10000 {
            let slots = [
                (21, Sky::Clear, 2),
                (22, Sky::Cloud, 2),
                (23, Sky::Rain, 1),
                (24, Sky::Storm, 1),
                (25, Sky::Fog, 1),
            ];
            assert!(plan(d, 0, &slots[..2]).is_none());
            if let Some(p) = plan(d, 0, &slots) {
                picked += 1;
                assert!(p.path.iter().all(|id| (22..=25).contains(id)));
                assert_eq!(p.path, plan(d, 0, &slots).unwrap().path);
                assert!(p.start + p.length < 86400);
            }
        }
        assert!((3500..4600).contains(&picked));
    }
    #[test]
    fn v7_atmosphere_preserves_clear_days_and_seasonal_boundaries() {
        let slots = [(21, Sky::Clear, 95), (22, Sky::Mist, 5)];
        let (mut dawn, mut dusk, mut clear) = (0, 0, 0);
        for d in 0..10000 {
            let Some(p) = plan(d, 0, &slots) else {
                clear += 1;
                continue;
            };
            assert!(p.path.iter().all(|id| *id == 22));
            assert!(p.strength > 0.0 && p.strength < 0.66);
            assert_eq!(p.sample(21, p.start).2, 0.);
            assert_eq!(p.sample(21, p.start + p.length).2, 0.);
            assert!(p.sample(21, p.start + p.length / 2).2 > 0.);
            if (300..380).contains(&(p.start / 60)) {
                dawn += 1;
            } else {
                assert!((1060..1140).contains(&(p.start / 60)));
                dusk += 1;
            }
        }
        assert!(clear > 7500 && dawn > 600 && dusk > 350);
    }

    #[test]
    fn v7_storm_blends_and_yields_to_the_game() {
        let p = example();
        let mut f = Forecast {
            proposal: Some(p),
            ..Default::default()
        };
        assert!(f.advance(8, 29999, Some(21), Some(7200)).is_none());
        assert_eq!(
            f.advance(8, 30000, Some(21), Some(7200)),
            Some(Output(21, 22, 0.))
        );
        assert!(f.advance(8, 30002, None, Some(7200)).is_none());
        assert!(f.advance(8, 30003, Some(21), Some(7200)).is_none());
        assert_eq!(p.sample(21, 32700).0, 24);
        assert_eq!(p.sample(21, 35400), Output(22, 21, 1.));
        assert!(Output(4, 5, 0.5).stable().is_none());
        assert!(Output(4, 5, f32::NAN).stable().is_none());
    }
    #[test]
    fn v7_schedule_must_fit_and_no_mid_event_restart() {
        for room in [None, Some(5999)] {
            let mut f = Forecast {
                proposal: Some(example()),
                ..Default::default()
            };
            f.advance(1, 29999, Some(21), room);
            assert_eq!(f.advance(1, 30000, Some(21), room), None);
            assert_eq!(f.advance(1, 30500, Some(21), Some(9000)), None);
        }
    }
}
