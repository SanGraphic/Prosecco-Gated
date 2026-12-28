//! The pipelines of the engine's pipeline objects ([`super::pipelines`] has them by description).
//!
//! The engine draws with an object of its device's; what it described when it created the object was written down then
//! ([`super::device::described`]). An object's address is used again when it is gone, so the description decides: another one at the same address
//! is another pipeline.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::{Acquire, Relaxed, Release}};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN;

use super::ahead::{Drawn, Wanted, may_fade};
use super::created;
use super::desc::Pipeline;
use super::fast::Map;
use super::light;
use super::objects;
use super::pipelines::{KEPT, Made, Missing, Pipelines};
use super::slow::{self, On};

/// After so many turns what was drawn with in them is written down ([`Drawn::lately`]).
const LATELY: u32 = 120;

/// Opt-in background pre-warm of `quad=true` LOD-fade variants on `<= 4096` PSO caps
/// (`LARP_PSO_PREWARM_FADE=1` enables; defaults OFF on 6 GB to prevent speculative eviction churn).
fn prewarm_fade_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_PSO_PREWARM_FADE")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
    })
}

/// Eviction-free background disk warm-loading of known previously-drawn pipelines as the engine creates them
/// (`LARP_PSO_DISK_WARM=0` disables).
pub(super) fn disk_warm_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_PSO_DISK_WARM")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

fn fade_prewarm_eligible(most: usize, enabled: bool) -> bool {
    most >= 2 * KEPT || (enabled && most >= 2048)
}

/// Target residency ceiling for background disk warm-loading (leaves headroom so warm-loading never evicts active PSOs).
fn warm_ceiling(most: usize) -> usize {
    most.saturating_sub(64.min(most / 8))
}

/// Startup `pc-ahead` pre-load ceiling: leaves 256 dedicated eviction-free headroom slots (up to `most / 8`) below
/// `warm_ceiling(most)` so `pc-met` dynamic warm-loading (`warm_if_known`) is not 100% starved by startup pre-load.
fn ahead_ceiling(most: usize) -> usize {
    warm_ceiling(most).saturating_sub(256.min(most / 8))
}

/// Maximum `Drawn::has` pipelines buffered by `pc-met` while waiting for startup `pc-ahead` to finish.
const PENDING_WARM_CAP: usize = 4096;

/// What the engine's object stands for.
pub(crate) struct Program {
    of: Pipeline,
    /// The engine's words for it.
    words: Arc<[u8]>,
    /// As drawn as a rule, and the form that leaves out pixels of each four ([`super::engine::quad_pixels`]).
    whole: Arc<Made>,
    quad: OnceLock<Arc<Made>>,
    no_depth: OnceLock<Box<Program>>,
    pub(crate) samples: u32,
    pub(crate) sample_mask: u32,
    /// Which of the passes a player can leave out it is of ([`light::part_of`]).
    light: u8,
    /// What of ours follows it while rays find nothing.
    pub(crate) role: Option<super::recorder::estimate::Role>,
}

/// The form for draws while no depth buffer is bound ([`Programs::for_targets`]). None: it has no other than its own.
pub(super) fn without_depth(of: &Pipeline) -> Option<Pipeline> {
    let mut g = of.graphics.clone().filter(|g| g.depth_format != DXGI_FORMAT_UNKNOWN)?;
    g.depth_format = DXGI_FORMAT_UNKNOWN;
    g.depth.DepthEnable = false.into();
    g.depth.StencilEnable = false.into();
    g.depth.DepthBoundsTestEnable = false.into();
    Some(Pipeline { graphics: Some(g), ..of.clone() })
}

/// The words the engine described an object with.
pub(crate) type Describe = Box<dyn Fn(usize) -> Option<Arc<[u8]>> + Send + Sync>;

type Known = (Arc<[u8]>, Option<Arc<Program>>);

/// A recorder never outlives its renderer. API addresses are recycled, so a hit
/// counts only while no object was freed since its description was looked at
/// ([`objects::freed`]). Otherwise look again. The description comes as another
/// count of an Arc all recording threads share, too much for each draw.
#[derive(Default)]
pub(super) struct Recent([Option<Seen>; 8]);

struct Seen {
    object: usize,
    /// What [`objects::freed`] said before the description was looked at.
    freed: u64,
    program: Arc<Program>,
}

impl Recent {
    pub(super) fn get(&mut self, programs: &Programs, object: usize) -> Option<&Arc<Program>> {
        self.get_at(programs, object, objects::freed())
    }

    fn get_at(&mut self, programs: &Programs, object: usize, freed: u64) -> Option<&Arc<Program>> {
        let index = self.0.iter().position(|entry| entry.as_ref().is_some_and(|s| s.object == object));
        let i = index.unwrap_or(self.0.len() - 1);
        let seen = index.and_then(|i| self.0[i].as_mut());
        if seen.as_ref().is_none_or(|s| s.freed != freed) {
            let words = (programs.describe)(object)?;
            match seen {
                Some(s) if Arc::ptr_eq(&s.program.words, &words) => s.freed = freed,
                _ => self.0[i] = Some(Seen { object, freed, program: programs.described(object, words)? }),
            }
        }
        if i != 0 {
            self.0[..=i].rotate_right(1);
        }
        self.0[0].as_ref().map(|s| &s.program)
    }
}

pub(crate) struct Programs {
    pub(crate) pipelines: Pipelines,
    describe: Describe,
    by_object: RwLock<Map<usize, Known>>,
    /// Compute programs in another form than the engine's own, by hash and form ([`super::raw`], [`super::raw_shadows`]).
    seconds: Map<(u64, u8), (Pipeline, Arc<Made>)>,
    /// Draws wait this long for a pipeline that is not made yet; then they are left out.
    wait: Duration,
    /// The list of what is drawn with, for the next start.
    drawn: Option<Drawn>,
    /// True once startup `pc-ahead` has queued the highest-recency `drawn.bin` / `OFTEN` pipelines in order.
    ahead_ready: AtomicBool,
    /// `Seen::Known` pipelines observed by `pc-met` during boot before `mark_ahead_ready()`, drained right after `pc-ahead` finishes.
    pending_warm: Mutex<Vec<Pipeline>>,
    pub(crate) counts: Counts,
    failed: Mutex<Vec<String>>,
}

#[derive(Default)]
pub(crate) struct Counts {
    objects: AtomicU64,
    /// Objects nobody described, or whose description says something new.
    unknown: AtomicU64,
    /// Draws and dispatches left out because their pipeline was not there yet, and because there never will be one.
    pub(crate) late: AtomicU64,
    pub(crate) without: AtomicU64,
    waited_us: AtomicU64,
    /// Threads whose draw waits now.
    standing: AtomicU64,
    /// Previously-drawn disk-cached pipelines asynchronously warm-loaded by `pc-met` when residency had headroom.
    disk_warmed: AtomicU64,
}

impl Program {
    /// Its programs' hashes: compute, vertex, pixel.
    pub(super) fn hashes(&self) -> [Option<u64>; 3] {
        [self.of.compute, self.of.vertex, self.of.pixel]
    }

    /// Its mesh program's hash.
    pub(super) fn mesh(&self) -> Option<u64> {
        self.of.mesh
    }

    /// Whether that is its pipeline as it is drawn as a rule.
    pub(super) fn is_usual(&self, made: &Made) -> bool {
        std::ptr::eq(&*self.whole, made)
    }

    /// Its programs' hashes, for people.
    pub(crate) fn names(&self) -> String {
        let of = &self.of;
        let mut names: Vec<String> = Vec::new();
        for (stage, hash) in [("cs", of.compute), ("ms", of.mesh), ("vs", of.vertex), ("ps", of.pixel)] {
            names.extend(hash.map(|h| format!("{stage}={h:016x}")));
        }
        names.join(" ")
    }
}

impl Programs {
    pub(crate) fn new(pipelines: Pipelines, describe: Describe, wait: Duration) -> Programs {
        Programs {
            pipelines,
            describe,
            by_object: RwLock::default(),
            seconds: Map::default(),
            wait,
            drawn: None,
            ahead_ready: AtomicBool::new(false),
            pending_warm: Mutex::new(Vec::new()),
            counts: Counts::default(),
            failed: Mutex::default(),
        }
    }

    /// Writes down from now on what is drawn with.
    pub(crate) fn noted_in(self, drawn: Option<Drawn>) -> Programs {
        Programs { drawn, ..self }
    }

    /// Has these compute programs in these forms besides, by hash and form: they are made from here on.
    pub(crate) fn with_seconds(mut self, all: &[(u64, u8)]) -> Programs {
        self.seconds = all
            .iter()
            .map(|&(hash, form)| {
                let of = Pipeline::compute(hash, form);
                let made = self.pipelines.prepare(&of, false);
                ((hash, form), (of, made))
            })
            .collect();
        self
    }

    /// The pipeline of one of those, if it is there now. (Nobody waits for it: there is the usual form.)
    pub(super) fn second(&self, hash: u64, form: u8) -> Option<&Arc<Made>> {
        let (of, made) = self.seconds.get(&(hash, form))?;
        if self.pipelines.want(made) {
            return Some(made);
        }
        match made.failed() {
            Some(why) => self.say(why),
            // (It may have gone because nobody wanted it for long.)
            None => drop(self.pipelines.get(of, false)),
        }
        None
    }

    /// The pipeline of a draw with the title's own programs where the usual ones are ours, if it is there now ([`super::recorder::prove`]).
    pub(super) fn titles(&self, p: &Program) -> Option<Arc<Made>> {
        let made = self.pipelines.get(&Pipeline { form: super::pack::TITLES, ..p.of.clone() }, false);
        if let Some(why) = made.failed() {
            self.say(why);
        }
        self.pipelines.want(&made).then_some(made)
    }

    /// Makes what was drawn with in earlier runs, the first of `before` first, and leaves room for what is new
    /// (plus dedicated dynamic warm-load headroom below [`warm_ceiling`]).
    /// `there`: so many were asked for this way already. Returned: how many are now.
    pub(crate) fn ahead(&self, before: &[Wanted], there: usize) -> usize {
        let room = ahead_ceiling(self.pipelines.most()).saturating_sub(there);
        before.iter().take(room).for_each(|(of, quad)| drop(self.pipelines.prepare(of, *quad)));
        there + before.len().min(room)
    }

    /// Marks startup `pc-ahead` recency-ordered queueing complete so `pc-met` may warm-load additional known disk-cached pipelines during play.
    pub(crate) fn mark_ahead_ready(&self) {
        self.ahead_ready.store(true, Release);
    }

    /// Buffers `Drawn::has(of)` candidates seen by `pc-met` during boot (before `pc-ahead` completes) so they are
    /// not dropped forever, and warm-loads immediately once `ahead_ready` is true.
    pub(crate) fn queue_or_warm_known(&self, of: &Pipeline) -> bool {
        if !disk_warm_on() {
            return false;
        }
        if self.ahead_ready.load(Acquire) {
            return self.warm_if_known(of);
        }
        let Some(drawn) = &self.drawn else { return false };
        if !drawn.has(of) {
            return false;
        }
        let mut pending = self.pending_warm.lock().unwrap_or_else(|e| e.into_inner());
        if self.ahead_ready.load(Acquire) {
            drop(pending);
            return self.warm_if_known(of);
        }
        if pending.len() < PENDING_WARM_CAP {
            pending.push(of.clone());
        }
        false
    }

    /// Drains boot-buffered `Seen::Known` candidates after `mark_ahead_ready()` into `warm_if_known()`, stopping cleanly
    /// at `warm_ceiling(most)` so zero active PSOs are evicted. Returns how many were asynchronously disk-warmed.
    pub(crate) fn drain_pending_warm(&self) -> usize {
        if !disk_warm_on() || !self.ahead_ready.load(Acquire) {
            return 0;
        }
        let pending = std::mem::take(&mut *self.pending_warm.lock().unwrap_or_else(|e| e.into_inner()));
        let mut warmed = 0usize;
        let ceiling = warm_ceiling(self.pipelines.most());
        for of in pending {
            if self.pipelines.resident_count() >= ceiling {
                break;
            }
            if self.warm_if_known(&of) {
                warmed += 1;
            }
        }
        warmed
    }

    /// Asynchronously warm-loads a previously-drawn pipeline from the disk cache when the engine creates it, strictly gated so it:
    /// 1. never runs before startup recency-ordered `pc-ahead` finishes,
    /// 2. only loads pipelines present in `Drawn::known()` (never speculative unseen pipelines),
    /// 3. never overshoots `warm_ceiling(most)` (zero eviction risk),
    /// 4. never triggers a shader compile (only pipelines already cached on disk via `has_on_disk`).
    pub(crate) fn warm_if_known(&self, of: &Pipeline) -> bool {
        if !disk_warm_on() || !self.ahead_ready.load(Acquire) {
            return false;
        }
        let Some(drawn) = &self.drawn else { return false };
        if !drawn.has(of) {
            return false;
        }
        if self.pipelines.resident_count() >= warm_ceiling(self.pipelines.most()) {
            return false;
        }
        if self.pipelines.is_resident_or_asked(of) || !self.pipelines.has_on_disk(of) {
            return false;
        }
        let _ = self.pipelines.prepare(of, false);
        self.counts.disk_warmed.fetch_add(1, Relaxed);
        true
    }

    /// The engine has just created what no list knows ([`super::met`]): made now, not when a draw stands still for it.
    pub(crate) fn soon(&self, of: &Pipeline) {
        drop(self.pipelines.prepare(of, false));
        if fade_prewarm_eligible(self.pipelines.most(), prewarm_fade_on()) && may_fade(of) {
            drop(self.pipelines.prepare(of, true));
        }
        let named = [("compute", of.compute), ("mesh", of.mesh), ("vertex", of.vertex), ("pixel", of.pixel)];
        let named: Vec<_> = named.iter().filter_map(|(stage, hash)| hash.map(|h| format!("{stage} {h:016x}"))).collect();
        tracing::info!("PC renderer: a pipeline no list has is made as soon as it was created: {}", named.join(" with "));
    }

    /// Compiles those of `all` that are not kept on disk yet, on as many threads as there are, and returns when they are there: how many that were. The
    /// engine wants its compute programs one after the other while it enters the world, and stands still for each: with nothing prepared before play
    /// that took minutes, three seconds for each large one, on one thread.
    pub(crate) fn at_once(&self, all: &[Pipeline]) -> usize {
        let missing = |of: &&Pipeline| self.pipelines.missing(of, false).is_ok_and(|m| m != Missing::Nothing);
        let mut some: Vec<&Pipeline> = all.iter().filter(missing).collect();
        if some.is_empty() {
            return 0;
        }
        // (The largest first, or the last of them would keep everybody waiting for one thread.)
        some.sort_by_cached_key(|of| std::cmp::Reverse(self.pipelines.work(of)));
        self.pipelines.hurry(true);
        let made: Vec<_> = some.iter().map(|of| self.pipelines.prepare(of, false)).collect();
        made.iter().for_each(|m| _ = m.wait(Duration::from_secs(600)));
        self.pipelines.hurry(false);
        made.len()
    }

    /// Has the driver compile what is in this PC's own list ([`super::met`]) and not kept yet: some pipelines more after each run. How many that were.
    pub(crate) fn keep(&self, all: &[Pipeline]) -> usize {
        all.iter().filter(|of| self.pipelines.keep(of, false) == Ok(true)).count()
    }

    /// A turn of the pipelines is over ([`Pipelines::turn`]). Now and then it is written down what was drawn with lately.
    ///
    /// # Safety
    /// As there.
    pub(crate) unsafe fn turn(&self, through: &dyn Fn(Instant) -> bool) {
        // SAFETY: the caller's.
        let now = unsafe { self.pipelines.turn(through) };
        if now.is_multiple_of(LATELY)
            && let Some(d) = &self.drawn
        {
            d.lately(&self.pipelines.wanted_since(now - LATELY));
        }
    }

    fn note(&self, of: &Pipeline, quad: bool, words: &[u8]) {
        if let Some(d) = &self.drawn {
            d.note(of, quad, words);
        }
    }

    /// What an API object of the engine's draws with. `None`: nobody knows it.
    pub(crate) fn of(&self, object: usize) -> Option<Arc<Program>> {
        self.described(object, (self.describe)(object)?)
    }

    fn described(&self, object: usize, words: Arc<[u8]>) -> Option<Arc<Program>> {
        if let Some((w, p)) = self.by_object.read().unwrap_or_else(|e| e.into_inner()).get(&object)
            && Arc::ptr_eq(w, &words)
        {
            return p.clone();
        }
        let program = match created::pipeline(&words) {
            Ok(of) => {
                let whole = self.pipelines.get(&of, false);
                // On `>= 8 GB` caps (`most >= 2 * KEPT`) or when explicitly opted in via `LARP_PSO_PREWARM_FADE=1`,
                // pre-warm the `quad=true` LOD-fade variant asynchronously off-thread (defaults OFF on 6 GB RTX 4050
                // to avoid speculative fade bloat; cold-only LRU evicts unused `last == 0` speculative PSOs first).
                if fade_prewarm_eligible(self.pipelines.most(), prewarm_fade_on()) && may_fade(&of) {
                    let _ = self.pipelines.prepare(&of, true);
                }
                self.note(&of, false, &words);
                let (samples, sample_mask) = of.graphics.as_ref().map_or((1, 1), |g| (g.samples.Count.max(1), g.sample_mask));
                self.counts.objects.fetch_add(1, Relaxed);
                let light = light::part_of(&of);
                Some(Arc::new(Program { light, role: super::recorder::estimate::role_of(&of), of, words: words.clone(), whole, quad: OnceLock::new(), no_depth: OnceLock::new(), samples, sample_mask }))
            }
            Err(why) => {
                self.counts.unknown.fetch_add(1, Relaxed);
                self.say(&format!("a pipeline's description: {why}"));
                None
            }
        };
        self.by_object.write().unwrap_or_else(|e| e.into_inner()).insert(object, (words, program.clone()));
        program
    }

    /// D3D12 requires UNKNOWN when no DSV is bound. With no depth/stencil storage
    /// the title's tests and writes are inactive. Keep the original PSO for draws
    /// that bind the view again, including the read-only case.
    pub(super) fn for_targets<'a>(&self, p: &'a Program, depth: bool) -> &'a Program {
        if depth || p.of.graphics.as_ref().is_none_or(|g| g.depth_format == DXGI_FORMAT_UNKNOWN) {
            return p;
        }
        p.no_depth.get_or_init(|| {
            let of = without_depth(&p.of).unwrap_or_else(|| p.of.clone());
            Box::new(Program {
                whole: self.pipelines.get(&of, false), of, words: p.words.clone(), quad: OnceLock::new(),
                no_depth: OnceLock::new(), samples: p.samples, sample_mask: p.sample_mask, light: p.light, role: p.role,
            })
        })
    }

    /// The first use on a list always goes through want(), including after eviction.
    /// A PSO already used by this very list is protected by the same lifetime as
    /// that first use. Recheck the published state once, without changing its age.
    pub(super) fn on_list<'a>(&self, p: &'a Program, quad: bool, previous: usize) -> Option<(&'a Arc<Made>, Option<usize>)> {
        use windows::core::Interface;
        if previous != 0 && super::hooks::opt2()
            && let Some(made) = if quad { p.quad.get() } else { Some(&p.whole) }
            && Arc::as_ptr(made) as usize == previous
            && !light::left_out(p.light)
            && let Some(state) = made.state()
        {
            return Some((made, Some(state.as_raw() as usize)));
        }
        self.ready(p, quad).map(|made| (made, None))
    }

    /// The pipeline to draw with now. `None`: not yet, or never (counted), or the player wants none of it.
    pub(crate) fn ready<'a>(&self, p: &'a Program, quad: bool) -> Option<&'a Arc<Made>> {
        if light::left_out(p.light) {
            return None;
        }
        let with_mask = || {
            self.note(&p.of, true, &p.words);
            self.pipelines.get(&p.of, true)
        };
        let made = if quad { p.quad.get_or_init(with_mask) } else { &p.whole };
        if self.pipelines.want(made) {
            return Some(made);
        }
        if let Some(why) = made.failed() {
            self.counts.without.fetch_add(1, Relaxed);
            self.say(why);
            return None;
        }
        // (It may only have been asked for ahead of its time, or its state went because nobody wanted it for long: now it is wanted.)
        let _ = self.pipelines.get(&p.of, quad);
        let began = Instant::now();
        self.counts.standing.fetch_add(1, Relaxed);
        let there = !self.wait.is_zero() && made.comes(self.wait);
        self.counts.standing.fetch_sub(1, Relaxed);
        self.counts.waited_us.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        slow::spent(On::Programs, began.elapsed());
        if !there {
            if let Some(of) = made.stuck() {
                self.say(&format!("{of}: the driver has been compiling it for more than half a minute; what it draws is left out until it is there"));
            } else if let Some(why) = made.failed() {
                self.say(why);
            }
            self.counts.late.fetch_add(1, Relaxed);
        }
        there.then_some(made)
    }

    fn say(&self, why: &str) {
        let mut f = self.failed.lock().unwrap_or_else(|e| e.into_inner());
        if f.len() < 40 && !f.iter().any(|w| w == why) {
            tracing::warn!(why, "PC renderer: a pipeline that will not draw");
            f.push(why.to_owned());
        }
    }

    pub(crate) fn waiting(&self) -> u64 {
        self.pipelines.stats().waiting
    }

    /// F9 subtracts those being made from the outstanding count to get the queue.
    pub(super) fn pipelines_are(&self) -> [u64; 3] {
        self.pipelines.stats().for_panel()
    }

    /// How draws wait, for the player ([`crate::panels::building`]).
    pub(super) fn waits(&self) -> crate::panels::building::Counts {
        let s = self.pipelines.stats();
        let [standing, waited] = [&self.counts.standing, &self.counts.waited_us].map(|n| n.load(Relaxed));
        crate::panels::building::Counts { standing, waited, compiled: s.made.saturating_sub(s.from_disk), loaded: s.from_disk }
    }

    /// Draws left out until their pipeline was there, and pipelines made.
    pub(super) fn late(&self) -> u64 {
        self.counts.late.load(Relaxed)
    }

    pub(super) fn made(&self) -> u64 {
        self.pipelines.stats().made
    }

    pub(crate) fn line(&self) -> String {
        let (c, s) = (&self.counts, self.pipelines.stats());
        let n = |v: &AtomicU64| v.load(Relaxed);
        format!(
            "pipelines: {} objects of the engine's ({} not understood), {} made in {:.0} ms of threads (longest {:.0} ms), {} of them from disk in {:.0} ms, {} gone again ({} \
             may stay), {} waiting, {} failed; \
             {} draws left out until theirs is there, {} for good; waited {} ms; {} root signatures; {}; {} drawn with so far, in all runs; {} begun ahead and then waited for, {} disk warmed; {}",
            n(&c.objects),
            n(&c.unknown),
            s.made,
            s.milliseconds,
            s.longest_milliseconds,
            s.from_disk,
            s.from_disk_milliseconds,
            s.gone,
            self.pipelines.most(),
            s.waiting,
            s.failed,
            n(&c.late),
            n(&c.without),
            n(&c.waited_us) / 1000,
            s.signatures,
            self.pipelines.kept(),
            self.drawn.as_ref().map_or(0, Drawn::len),
            s.raised,
            n(&c.disk_warmed),
            super::meshtrim::line(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fade_prewarm_defaults_off_on_6gb_and_warm_ceiling_leaves_headroom() {
        // Explicit opt-in (`enabled = true`): 6 GB caps (2048..5120) allow opt-in fade pre-warming; tiny caps (<2048) stay conservative.
        assert!(!fade_prewarm_eligible(1024, true));
        assert!(fade_prewarm_eligible(2048, true));
        assert!(fade_prewarm_eligible(5120, true));
        assert!(fade_prewarm_eligible(2 * KEPT, true));
        // Default (`enabled = false` unless LARP_PSO_PREWARM_FADE=1): strictly requires `most >= 2 * KEPT (8192)` so 6 GB (4608) avoids speculative fade bloat.
        assert!(!fade_prewarm_eligible(2048, false));
        assert!(!fade_prewarm_eligible(3584, false));
        assert!(!fade_prewarm_eligible(KEPT, false));
        assert!(!fade_prewarm_eligible(4608, false));
        assert!(!fade_prewarm_eligible(5120, false));
        assert!(fade_prewarm_eligible(2 * KEPT, false));
        // Warm ceiling leaves 64 slots below `most`; startup `ahead_ceiling` reserves 256 additional slots for `pc-met` warm-loading.
        assert_eq!(warm_ceiling(5120), 5056);
        assert_eq!(ahead_ceiling(5120), 4800);
        assert_eq!(warm_ceiling(4352), 4288);
        assert_eq!(ahead_ceiling(4352), 4032);
        assert_eq!(warm_ceiling(4608), 4544);
        assert_eq!(ahead_ceiling(4608), 4288);
        assert_eq!(warm_ceiling(3584), 3520);
        assert_eq!(warm_ceiling(4096), 4032);
        assert_eq!(warm_ceiling(16), 14);
        assert_eq!(ahead_ceiling(16), 12);
    }
}
