//! The pipelines of the engine's pipeline objects ([`super::pipelines`] has them by description).
//!
//! The engine draws with an object of its device's; what it described when it created the object was written down then
//! ([`super::device::described`]). An object's address is used again when it is gone, so the description decides: another one at the same address
//! is another pipeline.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::{AcqRel, Acquire, Relaxed, Release}};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN;

use super::ahead::{Drawn, SPAWN_CRITICAL_CAP, SpawnCriticalSync, Wanted, may_fade, pso_boot_sync_on};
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
/// Wave V4.2: caps speculative boot pre-load at `4,800` for `KEPT_SMALL_VRAM` (`6,144`) so boot time & VRAM stay
/// strictly zero-bloat while live draws & `pc-met` fill `4,800 -> 6,144` on demand with zero eviction storms.
fn ahead_ceiling(most: usize) -> usize {
    let raw = warm_ceiling(most).saturating_sub(256.min(most / 8));
    if most == super::pipelines::KEPT_SMALL_VRAM {
        raw.min(4800)
    } else {
        raw
    }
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
    /// Whether it is of the world and may fade in and out ([`may_fade`]).
    fades: bool,
    /// A draw waited for the form that leaves out pixels, and it was not there in time.
    in_vain: AtomicBool,
    pub(crate) samples: u32,
    pub(crate) sample_mask: u32,
    /// Which of the passes a player can leave out it is of ([`light::part_of`]).
    light: u8,
    /// What of ours follows it while rays find nothing.
    pub(crate) role: Option<super::recorder::estimate::Role>,
}

/// So long a draw of something that fades waits for the form it fades with. (One that is kept on disk takes some milliseconds, a compile hundreds.)
const A_MOMENT: Duration = Duration::from_millis(50);

/// What decides how long a draw waits for its pipeline ([`Patience::of`]).
struct Patience {
    /// It wants the form that leaves out pixels, of something that fades.
    fades: bool,
    /// The form that is drawn whole is there.
    whole: bool,
    /// Somebody waited for it already.
    in_vain: bool,
}

impl Patience {
    /// What fades is drawn whole meanwhile: it comes a little early or goes a little late, but the picture does not stand for it.
    /// Everything else waits up to `most`: what is left out is a hole in the picture, and may never come again.
    fn of(&self, most: Duration) -> Duration {
        match (self.fades && self.whole, self.in_vain) {
            (false, _) => most,
            (true, false) => most.min(A_MOMENT),
            (true, true) => Duration::ZERO,
        }
    }
}

/// Whether what fades is drawn whole while the form for it is compiled.
/// `LARP_QUAD_VARIANT_WAIT=1` or `PROSECCO_PIPELINE_PATIENCE=0`: draws wait for that too.
fn whole_meanwhile() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_QUAD_VARIANT_WAIT").map_or(true, |v| v.trim() != "1")
            && super::dlss_inputs::says("PROSECCO_PIPELINE_PATIENCE")
    })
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

// Keep the eight-way MRU search bounded. With one set a loop over nine
// programs takes the shared index lock on every switch. Split that index too,
// so misses on unrelated objects need not contend on the same reader count.
const SET_BITS: u32 = 3;
// Keep the shared index at eight shards. A recorder can cycle through more
// than 64 programs across lists. Split each local set four ways so these
// switches don't repeatedly take the shard lock and clone both shared Arcs.
const RECENT_BITS: u32 = SET_BITS + 2;

fn object_sets<T: Default>(count: usize) -> Box<[T]> {
    std::iter::repeat_with(T::default).take(count).collect()
}

#[inline]
fn object_set(object: usize, count: usize) -> usize {
    // High bits of a product spread even regularly spaced, aligned addresses.
    let bits = if count == 1 << RECENT_BITS { RECENT_BITS } else { SET_BITS };
    (object.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (usize::BITS - bits)) & (count - 1)
}

#[derive(Default)]
#[repr(align(64))]
struct Shard(RwLock<Map<usize, Known>>);

/// A recorder never outlives its renderer. API addresses are recycled, so a hit
/// counts only while no object was freed since its description was looked at
/// ([`objects::freed`]). Otherwise look again. The description comes as another
/// count of an Arc all recording threads share, too much for each draw.
pub(super) struct Recent {
    sets: Box<[[Option<Seen>; 8]]>,
}

impl Default for Recent {
    fn default() -> Self {
        static FAST: OnceLock<bool> = OnceLock::new();
        let fast = *FAST.get_or_init(|| super::dlss_inputs::says("LARP_PC_PSO_FAST_OPT"));
        Self::new(super::pipelines::cache_opt(), fast)
    }
}

struct Seen {
    object: usize,
    /// What [`objects::freed`] said before the description was looked at.
    freed: u64,
    program: Arc<Program>,
}

impl Recent {
    fn new(optimized: bool, fast: bool) -> Self {
        let count = match (optimized, fast) {
            (false, _) => 1,
            (true, false) => 1 << SET_BITS,
            (true, true) => 1 << RECENT_BITS,
        };
        Self { sets: object_sets(count) }
    }

    #[inline]
    pub(super) fn get(&mut self, programs: &Programs, object: usize) -> Option<&Arc<Program>> {
        self.get_at(programs, object, objects::freed())
    }

    #[inline]
    fn get_at(&mut self, programs: &Programs, object: usize, freed: u64) -> Option<&Arc<Program>> {
        let bucket = object_set(object, self.sets.len());
        let set = &mut self.sets[bucket];
        let index = set.iter().position(|entry| entry.as_ref().is_some_and(|s| s.object == object));
        let i = index.unwrap_or(set.len() - 1);
        let seen = index.and_then(|i| set[i].as_mut());
        if seen.as_ref().is_none_or(|s| s.freed != freed) {
            let words = (programs.describe)(object)?;
            match seen {
                Some(s) if Arc::ptr_eq(&s.program.words, &words) => s.freed = freed,
                _ => set[i] = Some(Seen { object, freed, program: programs.described(object, words)? }),
            }
        }
        if i != 0 {
            set[..=i].rotate_right(1);
        }
        set[0].as_ref().map(|s| &s.program)
    }
}

pub(crate) struct Programs {
    pub(crate) pipelines: Pipelines,
    describe: Describe,
    by_object: Box<[Shard]>,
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
    /// One-shot bounded 1.5 s splash spawn-sync for `first_seen_early` PSOs.
    spawn_sync: Arc<SpawnCriticalSync>,
    boot_sync_checked: AtomicBool,
    world_start_frame: OnceLock<u64>,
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
    /// Draws of what fades that were drawn whole meanwhile ([`Patience`]).
    whole: AtomicU64,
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
        Self::with_cache(pipelines, describe, wait, super::pipelines::cache_opt())
    }

    fn with_cache(pipelines: Pipelines, describe: Describe, wait: Duration, optimized: bool) -> Programs {
        let by_object = object_sets(if optimized { 1 << SET_BITS } else { 1 });
        Programs {
            pipelines,
            describe,
            by_object,
            seconds: Map::default(),
            wait,
            drawn: None,
            ahead_ready: AtomicBool::new(false),
            pending_warm: Mutex::new(Vec::new()),
            spawn_sync: Arc::new(SpawnCriticalSync::new(0)),
            boot_sync_checked: AtomicBool::new(false),
            world_start_frame: OnceLock::new(),
            counts: Counts::default(),
            failed: Mutex::default(),
        }
    }

    /// Writes down from now on what is drawn with.
    pub(crate) fn noted_in(self, drawn: Option<Drawn>) -> Programs {
        let target = drawn.as_ref().map_or(0, Drawn::early_count).min(SPAWN_CRITICAL_CAP);
        self.spawn_sync.set_target(target);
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
            None => self.pipelines.request_again(made, of, false),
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
        if there == 0 {
            crate::engine::placement::bias_background_thread(0);
            self.pipelines.refresh_adaptive_cap();
        }
        let room = ahead_ceiling(self.pipelines.most()).saturating_sub(there);
        let queued = before.len().min(room);
        if there == 0 {
            let target = self.spawn_sync.target();
            let critical = target.min(queued);
            if critical < target {
                self.spawn_sync.set_target(critical);
            }
            // Push in reverse with `prepare_critical` (`push_front`) so index 0 stands at the very front of `q.ahead`.
            for (of, quad) in before[..critical].iter().rev() {
                drop(self.pipelines.prepare_critical(of, *quad, &self.spawn_sync));
            }
            self.spawn_sync.mark_queued();
            before[critical..queued].iter().for_each(|(of, quad)| drop(self.pipelines.prepare(of, *quad)));
        } else {
            before[..queued].iter().for_each(|(of, quad)| drop(self.pipelines.prepare(of, *quad)));
        }
        there + queued
    }

    /// One-shot bounded splash spawn-sync (`LARP_PC_PSO_BOOT_SYNC=1`), capped at `min(timeout, 1_500 ms)`.
    /// Executes AT MOST ONCE right before first 3D world draws — never during gameplay and never blocks > 1.5 s.
    pub(crate) fn wait_for_spawn_critical(&self, timeout: Duration) -> Option<(usize, usize, u64)> {
        if self.boot_sync_checked.swap(true, AcqRel) {
            return None;
        }
        if !pso_boot_sync_on() || self.spawn_sync.target() == 0 {
            return None;
        }
        self.pipelines.hurry(true);
        let result = self.spawn_sync.wait_for_spawn_critical(timeout.min(Duration::from_millis(1_500)));
        self.pipelines.hurry(false);
        if let Some((ready, total, ms)) = result {
            tracing::info!("pso_boot_sync: ready {ready}/{total} early PSOs in {ms} ms");
        }
        result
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
        self.pipelines.refresh_adaptive_cap();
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
            d.note_hits(&self.pipelines.wanted_uses_since(now - LATELY));
        }
    }

    fn note(&self, of: &Pipeline, quad: bool, words: &[u8]) {
        if let Some(d) = &self.drawn {
            let frame = super::frames::so_far();
            let early = if frame == 0 {
                false
            } else if super::frames::world_drawn() {
                let world_start = *self.world_start_frame.get_or_init(|| frame);
                frame.saturating_sub(world_start) < 300
            } else {
                frame <= 300
            };
            d.note_with_early(of, quad, words, early);
        }
    }

    /// What an API object of the engine's draws with. `None`: nobody knows it.
    pub(crate) fn of(&self, object: usize) -> Option<Arc<Program>> {
        self.described(object, (self.describe)(object)?)
    }

    fn described(&self, object: usize, words: Arc<[u8]>) -> Option<Arc<Program>> {
        let by_object = &self.by_object[object_set(object, self.by_object.len())].0;
        if let Some((w, p)) = by_object.read().unwrap_or_else(|e| e.into_inner()).get(&object)
            && Arc::ptr_eq(w, &words)
        {
            return p.clone();
        }
        let program = match created::pipeline(&words) {
            Ok(of) => {
                let whole = self.pipelines.get(&of, false);
                let fades = may_fade(&of);
                // On `>= 8 GB` caps (`most >= 2 * KEPT`) or when explicitly opted in via `LARP_PSO_PREWARM_FADE=1`,
                // pre-warm the `quad=true` LOD-fade variant asynchronously off-thread (defaults OFF on 6 GB RTX 4050
                // to avoid speculative fade bloat; cold-only LRU evicts unused `last == 0` speculative PSOs first).
                if fade_prewarm_eligible(self.pipelines.most(), prewarm_fade_on()) && fades {
                    let _ = self.pipelines.prepare(&of, true);
                }
                self.note(&of, false, &words);
                let (samples, sample_mask) = of.graphics.as_ref().map_or((1, 1), |g| (g.samples.Count.max(1), g.sample_mask));
                self.counts.objects.fetch_add(1, Relaxed);
                let light = light::part_of(&of);
                Some(Arc::new(Program {
                    light,
                    role: super::recorder::estimate::role_of(&of),
                    of,
                    words: words.clone(),
                    whole,
                    quad: OnceLock::new(),
                    no_depth: OnceLock::new(),
                    fades,
                    in_vain: AtomicBool::new(false),
                    samples,
                    sample_mask,
                }))
            }
            Err(why) => {
                self.counts.unknown.fetch_add(1, Relaxed);
                self.say(&format!("a pipeline's description: {why}"));
                None
            }
        };
        by_object.write().unwrap_or_else(|e| e.into_inner()).insert(object, (words, program.clone()));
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
                whole: self.pipelines.get(&of, false),
                fades: may_fade(&of),
                of,
                words: p.words.clone(),
                quad: OnceLock::new(),
                no_depth: OnceLock::new(),
                in_vain: AtomicBool::new(false),
                samples: p.samples,
                sample_mask: p.sample_mask,
                light: p.light,
                role: p.role,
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
        if !self.boot_sync_checked.load(Relaxed) {
            let _ = self.wait_for_spawn_critical(Duration::from_millis(1_500));
        }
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
        self.pipelines.request_again(made, &p.of, quad);
        let fades = quad && p.fades && whole_meanwhile();
        let patience = Patience { fades, whole: fades && self.pipelines.want(&p.whole), in_vain: p.in_vain.load(Relaxed) };
        let most = patience.of(self.wait);
        if patience.fades && patience.whole && most.is_zero() {
            self.counts.whole.fetch_add(1, Relaxed);
            return Some(&p.whole);
        }
        let began = Instant::now();
        self.counts.standing.fetch_add(1, Relaxed);
        let there = !most.is_zero() && made.comes(most);
        self.counts.standing.fetch_sub(1, Relaxed);
        let took = if most.is_zero() { Duration::ZERO } else { began.elapsed() };
        self.counts.waited_us.fetch_add(took.as_micros() as u64, Relaxed);
        slow::spent(On::Programs, took);
        if !there && patience.fades && patience.whole {
            p.in_vain.store(true, Relaxed);
            self.counts.whole.fetch_add(1, Relaxed);
            return Some(&p.whole);
        }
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
             {} draws left out until theirs is there, {} for good, {} drawn whole while the form they fade with was made; waited {} ms; {} root signatures; {}; {} drawn with so far, in all runs; {} begun ahead and then waited for, {} disk warmed; {}",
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
            n(&c.whole),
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

    #[test]
    fn what_fades_waits_a_moment_once_and_is_drawn_whole_then() {
        let most = Duration::from_secs(60);
        assert_eq!(Patience { fades: true, whole: true, in_vain: false }.of(most), A_MOMENT, "one from disk is there by then: no pop");
        assert_eq!(Patience { fades: true, whole: true, in_vain: true }.of(most), Duration::ZERO, "each frame would stand otherwise");
        assert_eq!(Patience { fades: true, whole: false, in_vain: true }.of(most), most);
        assert_eq!(Patience { fades: false, whole: true, in_vain: true }.of(most), most);
        assert_eq!(Patience { fades: true, whole: true, in_vain: false }.of(Duration::ZERO), Duration::ZERO);
    }

    #[test]
    fn recorder_sets_preserve_the_shard_mapping_and_rollback() {
        let rc3 = Recent::new(true, false);
        let fast = Recent::new(true, true);
        assert_eq!(Recent::new(false, true).sets.len(), 1);
        assert_eq!(rc3.sets.len(), 8);
        assert_eq!(fast.sets.len(), 32);
        for i in 0..4096 {
            let address = i * 160usize;
            let shard = address.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (usize::BITS - SET_BITS);
            assert_eq!(object_set(address, 1), 0);
            assert_eq!(object_set(address, rc3.sets.len()), shard);
            assert_eq!(object_set(address, fast.sets.len()) >> 2, shard);
        }
        let expected = match (super::super::pipelines::cache_opt(), super::super::dlss_inputs::says("LARP_PC_PSO_FAST_OPT")) {
            (false, _) => 1,
            (true, false) => 8,
            (true, true) => 32,
        };
        assert_eq!(Recent::default().sets.len(), expected);
    }

    #[test]
    fn recent_programs_promote_hits_and_revalidate_recycled_addresses() {
        use super::super::bindings::tests::{COMPUTE, Data};
        use super::super::pack::tests::pack;
        use super::super::pipelines::tests::compiled;

        let (Some(gpu), Some(code)) = (super::super::testgpu::Gpu::get(), compiled("cs_6_0", "[numthreads(1,1,1)] void main() {}")) else {
            return;
        };
        let pack = Arc::new(pack("programs-recent", &[(0x11, 3, 0, Data::of(COMPUTE).written(), code)]));
        let words = || -> Arc<[u8]> { [&[1, 5][..], &0x11u64.to_le_bytes(), &[1]].concat().into() };
        let descriptions = Arc::new(RwLock::new((0..9).map(|_| words()).collect::<Vec<_>>()));
        let asked = Arc::new(AtomicU64::new(0));
        let programs = Programs::new(
            Pipelines::new(&gpu.device, pack, 1).unwrap(),
            Box::new({
                let (descriptions, asked) = (descriptions.clone(), asked.clone());
                move |object| {
                    asked.fetch_add(1, Relaxed);
                    descriptions.read().unwrap().get(object).cloned()
                }
            }),
            Duration::from_secs(20),
        );
        let mut recent = Recent::new(false, true);
        let first = recent.get_at(&programs, 0, 5).unwrap().clone();
        for i in 1..8 {
            recent.get_at(&programs, i, 5).unwrap();
        }
        assert!(Arc::ptr_eq(&first, recent.get_at(&programs, 0, 5).unwrap()));
        recent.get_at(&programs, 8, 5).unwrap();
        assert_eq!(recent.sets[0].each_ref().map(|s| s.as_ref().unwrap().object), [8, 0, 7, 6, 5, 4, 3, 2]);
        assert!(Arc::ptr_eq(&first, recent.get_at(&programs, 0, 5).unwrap()));
        assert_eq!(asked.load(Relaxed), 9);
        for _ in 0..3 {
            assert!(Arc::ptr_eq(&first, recent.get_at(&programs, 0, 6).unwrap()));
        }
        assert_eq!(asked.load(Relaxed), 10);
        let mut wide = Recent::new(true, false);
        for generation in [5, 6] {
            let before = asked.load(Relaxed);
            for _ in 0..3 {
                for i in 0..9 {
                    wide.get_at(&programs, i, generation).unwrap();
                }
            }
            assert_eq!(asked.load(Relaxed) - before, 9);
        }
        descriptions.write().unwrap()[0] = words();
        let replaced = recent.get_at(&programs, 0, 7).unwrap().clone();
        assert!(!Arc::ptr_eq(&first, &replaced));
        assert!(Arc::ptr_eq(&replaced, wide.get_at(&programs, 0, 7).unwrap()));
        assert_eq!(recent.sets[0].each_ref().map(|s| s.as_ref().unwrap().object), [0, 8, 7, 6, 5, 4, 3, 2]);
        assert!(Arc::ptr_eq(&replaced, &programs.of(0).unwrap()));
        descriptions.write().unwrap().truncate(8);
        assert!(recent.get_at(&programs, 8, 8).is_none());
        assert!(wide.get_at(&programs, 8, 8).is_none());
        let mut fast = Recent::new(true, true);
        descriptions.write().unwrap().resize_with(128, words);
        for generation in [10, 11] {
            let before = asked.load(Relaxed);
            for _ in 0..3 {
                for i in 0..128 {
                    fast.get_at(&programs, i, generation).unwrap();
                }
            }
            assert_eq!(asked.load(Relaxed) - before, 128);
        }
        let old = fast.get_at(&programs, 127, 11).unwrap().clone();
        descriptions.write().unwrap()[127] = words();
        let new = fast.get_at(&programs, 127, 12).unwrap();
        assert!(!Arc::ptr_eq(&old, new));
        assert!(Arc::ptr_eq(new, &programs.of(127).unwrap()));
        descriptions.write().unwrap().pop();
        assert!(fast.get_at(&programs, 127, 13).is_none());
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn wave_d29_pso_v2_migration_sort_adaptive_cap_and_sync_timeout() {
        use super::super::ahead::{hit_bucket_of, name_of};
        use super::super::compiled::tests::folder;
        use super::super::pipelines::{KEPT_SMALL_VRAM, KEPT_SMALL_VRAM_LIFTED, adaptive_pso_cap_step};

        let compute_words = |hash: u64| -> Vec<u8> {
            let mut words = vec![1, 5];
            words.extend(hash.to_le_bytes());
            words.push(0);
            words
        };
        // 1. Legacy v1 (`HPCDRAW1`) -> v2 (`HPCDRAW2`) seamless migration + zero data loss.
        let at = folder("d29-pso-v2-mig");
        let _ = std::fs::remove_dir_all(&at);
        std::fs::create_dir_all(&at).unwrap();
        // Build valid v1 records via `Drawn`, then rewrite the 8-byte header to `HPCDRAW1` to exercise v1 -> v2 migration.
        {
            let (d, _) = Drawn::open(&at).unwrap();
            for h in [10u64, 20, 30] {
                let w = compute_words(h);
                d.note_with_early(&created::pipeline(&w).unwrap(), false, &w, false);
            }
            drop(d);
            let mut raw = std::fs::read(at.join("drawn.bin")).unwrap();
            assert_eq!(&raw[..8], b"HPCDRAW2");
            raw[..8].copy_from_slice(b"HPCDRAW1");
            std::fs::write(at.join("drawn.bin"), raw).unwrap();
        }
        let (migrated, before_v1) = Drawn::open(&at).unwrap();
        drop(migrated);
        let migrated_hashes: Vec<u64> = before_v1.iter().map(|(p, _)| p.compute.unwrap()).collect();
        assert_eq!(migrated_hashes, vec![10, 20, 30]);
        assert_eq!(&std::fs::read(at.join("drawn.bin")).unwrap()[..8], b"HPCDRAW2");
        let _ = std::fs::remove_dir_all(&at);

        // 2. Frequency x Recency x `first_seen_early` sort order:
        //    `(first_seen_early DESC, hit_bucket DESC, recency DESC)`.
        let at2 = folder("d29-pso-v2-sort");
        let _ = std::fs::remove_dir_all(&at2);
        {
            let (d, _) = Drawn::open(&at2).unwrap();
            let note = |h: u64, early: bool| {
                let w = compute_words(h);
                let p = created::pipeline(&w).unwrap();
                d.note_with_early(&p, false, &w, early);
                name_of(&p, false)
            };
            let n1 = note(1, false); // late, low hits
            let n2 = note(2, false); // late, high hits
            let n3 = note(3, true);  // early, low hits
            let n4 = note(4, true);  // early, high hits
            let n5 = note(5, true);  // early, low hits, newer than n3
            d.note_hits(&[(n1, hit_bucket_of(1)), (n2, hit_bucket_of(64)), (n3, hit_bucket_of(1)), (n4, hit_bucket_of(128))]);
            d.lately(&[n5, n1]);
        }
        let (d2, sorted) = Drawn::open(&at2).unwrap();
        assert_eq!(d2.early_count(), 3);
        let order: Vec<u64> = sorted.iter().map(|(p, _)| p.compute.unwrap()).collect();
        // Early entries first: 4 (high bucket) -> 5 (lately recency) -> 3; then late entries: 2 (high bucket) -> 1.
        assert_eq!(order, vec![4, 5, 3, 2, 1]);
        drop(d2);
        let _ = std::fs::remove_dir_all(&at2);

        // 3. Wave D2.9.3 zero-churn PSO cap:
        //    - `6 GB` cards (`physical < 7,500 MiB`) stay rock-steady at `5,120` regardless of headroom (0 oscillation).
        //    - `8 GB` cards (`physical >= 7,500 MiB`) stay at `5,120` during loading (`used < 3,500 MiB`), lift to `5,632`
        //      at `>= 900 MiB` free, hold at `600 MiB` free, and revert `< 550 MiB` free.
        let phys_6g = 5_920u64 << 20;
        let phys_8g = 8_000u64 << 20;
        let used_loading = 1_704u64 << 20;
        let used_850_free = phys_8g - (850 << 20);
        let used_900_free = phys_8g - (900 << 20);
        let used_600_free = phys_8g - (600 << 20);
        let used_549_free = phys_8g - (549 << 20);

        // 6 GB GPU never oscillates above 5,120 (even with 2,000+ MiB headroom during loading or calm play).
        assert_eq!(adaptive_pso_cap_step(KEPT_SMALL_VRAM, false, 0, 0, true), (KEPT_SMALL_VRAM, false));
        assert_eq!(adaptive_pso_cap_step(KEPT_SMALL_VRAM, false, phys_6g, 4_000 << 20, true), (KEPT_SMALL_VRAM, false));
        assert_eq!(adaptive_pso_cap_step(KEPT_SMALL_VRAM, true, phys_6g, 4_000 << 20, true), (KEPT_SMALL_VRAM, false));

        // 8 GB GPU: world loading (< 3,500 MiB used) or < 900 MiB free stays at KEPT_SMALL_VRAM (6_144; boot ahead capped 4_800).
        assert_eq!(adaptive_pso_cap_step(KEPT_SMALL_VRAM, false, phys_8g, used_loading, true), (KEPT_SMALL_VRAM, false));
        let (cap, lifted) = adaptive_pso_cap_step(KEPT_SMALL_VRAM, false, phys_8g, used_850_free, true);
        assert_eq!((cap, lifted, warm_ceiling(cap), ahead_ceiling(cap)), (6_144, false, 6_080, 4_800));

        // World loaded (>= 3,500 MiB) + >= 900 MiB free lifts to 6_656 (warm_ceiling = 6_592, ahead_ceiling = 6_336).
        let (cap, lifted) = adaptive_pso_cap_step(KEPT_SMALL_VRAM, false, phys_8g, used_900_free, true);
        assert_eq!((cap, lifted, warm_ceiling(cap), ahead_ceiling(cap)), (KEPT_SMALL_VRAM_LIFTED, true, 6_592, 6_336));

        // Hysteresis: 600 MiB free (>= 550 MiB) stays lifted.
        assert_eq!(adaptive_pso_cap_step(KEPT_SMALL_VRAM, true, phys_8g, used_600_free, true), (KEPT_SMALL_VRAM_LIFTED, true));

        // Drop below 550 MiB reverts smoothly to 5_120.
        assert_eq!(adaptive_pso_cap_step(KEPT_SMALL_VRAM, true, phys_8g, used_549_free, true), (KEPT_SMALL_VRAM, false));

        // Kill-switch (`LARP_PC_PSO_ADAPTIVE_CAP=0`) keeps 5_120 even with abundant headroom.
        assert_eq!(adaptive_pso_cap_step(KEPT_SMALL_VRAM, false, phys_8g, used_900_free, false), (KEPT_SMALL_VRAM, false));

        // 4. Bounded 1.5 s splash spawn-sync: capped at 400, bounded timeout never hangs, one-shot only.
        let sync = SpawnCriticalSync::new(900);
        assert_eq!(sync.target(), 400);
        let began = Instant::now();
        let res = sync.wait_with_enabled(true, Duration::from_millis(25));
        assert!(began.elapsed() < Duration::from_millis(500), "bounded sync hung: {:?}", began.elapsed());
        assert_eq!(res.map(|(d, t, _)| (d, t)), Some((0, 400)));
        // Second call is strictly a no-op (one-shot AtomicBool).
        assert_eq!(sync.wait_with_enabled(true, Duration::from_millis(25)), None);

        // Completion wakeup & kill-switch.
        let sync_done = SpawnCriticalSync::new(2);
        sync_done.note_one_done();
        sync_done.note_one_done();
        assert_eq!(sync_done.wait_with_enabled(true, Duration::from_millis(1_500)).map(|(d, t, _)| (d, t)), Some((2, 2)));
        let sync_off = SpawnCriticalSync::new(10);
        assert_eq!(sync_off.wait_with_enabled(false, Duration::from_millis(1_500)), None);
    }
}
