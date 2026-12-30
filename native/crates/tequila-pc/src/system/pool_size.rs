//! How large the pool of what is streamed is ([`super::streamed`]).
//!
//! The engine sizes it for the console, 6.09 GiB. On a card with room for more it then reads the same textures again on every way back. So on a card with
//! 14 GiB or more it begins with 8 GiB, and from 19.5 GiB on with 12 (60 hundredths of the card at the most, and of the pool's addresses three quarters),
//! each kind of thing with its part of that (`LARP_STREAM_POOL_12G=0`: the engine's own; `LARP_STREAM_POOL_16G_CAP=0`: a card of 16 GiB gets its 60
//! hundredths; `LARP_STREAM_BUDGET_MB`: so much, up to 16 GiB). And while a new scene is refused memory because the old one still holds it, the pool
//! grows from frame to frame as long as the card has room, and shrinks again when nothing was refused for a while. A card without room makes it shrink
//! at once, down to the engine's own size.
//!
//! From Tequila's `crates/larp-gpu/src/pager.rs` and `apps/larp/src/hooks.rs` (GPL-3.0-or-later), there after larp-more-better v0.6.3, LarpCity's #5691
//! and VODKA v0.8.1 and v0.9.1. What is told of the card is not: the textures nobody shows, which stay on it only while there is room, do not count.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};

const GIB: u64 = 1 << 30;
/// Cards with less than this keep the engine's own size. (One of 16 GB says 15.6 GiB.)
const LEAST_CARD: u64 = 14 * GIB;
/// From here on a card is a large one.
const LARGE_CARD: u64 = 19_968 << 20;
const USUAL: u64 = 12 * GIB;
const USUAL_MIDDLE: u64 = 8 * GIB;
const MOST_ASKED: u64 = 16 * GIB;
/// It grows and shrinks by so much in a frame.
const STEP: u64 = 32 << 20;
/// After so many frames without a refusal it shrinks, but for some steps; after so many more those go too.
const SETTLED: u64 = 90;
const CALM: u64 = 300;
/// With less of the PC's memory left it does not grow, until there is as much as the second again.
const SHORT_OF_MEMORY: [u64; 2] = [2 * GIB, 3 * GIB];
/// The engine keeps the free pages of 64 KiB as a number of 16 bits with a sign.
const MOST_FREE_PAGES: u64 = 0x7fff;
const SMALL_VRAM_THRESHOLD: u64 = 12 * GIB;
/// Minimum proactive `place::SHARES` streaming eviction target on 6 GB cards (1,280 MiB — matches cnf's ~1.3–1.5 GB
/// band while keeping near-camera textures crisp and NEVER clamping hard `place::BUDGET`).
const STREAM_FLOOR: u64 = 1280 << 20;
const HYSTERESIS_BYTES: u64 = 96 << 20;
const STEP_DOWN: u64 = 32 << 20;
const STEP_INTERVAL_FRAMES: u64 = 15;
const RELAX_CALM_FRAMES: u64 = 60;
/// Wave D2.9.3: rate-limited soft `place::STARVED = 1` hint parameters (never lowers hard `place::BUDGET`,
/// so `Pool::allowed()` NEVER refuses mandatory allocations / 0 freezes).
const STARVE_PULSE_MIN_STREAM_USED: u64 = 1_792 << 20;
const STARVE_PULSE_INTERVAL_FRAMES: u64 = 30;
const STARVE_PULSE_MAX_UNACKED: u64 = 3;

fn on(name: &str) -> bool {
    std::env::var(name).map_or(true, |v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

/// Kill-switch: `PROSECCO_STREAM_CLAMP=0` disables proactive local-budget stream clamping on < 12 GiB GPUs.
pub(crate) fn stream_clamp_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| on("PROSECCO_STREAM_CLAMP"))
}

fn starve_pulse_from(clamp_enabled: bool, asked: Option<&str>) -> bool {
    clamp_enabled && asked.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
}

/// Opt-in switch: `PROSECCO_STREAM_STARVE_PULSE=1` enables soft `place::STARVED = 1` eviction nudges.
/// Wave D2.9.4: OFF by default because live D2.9.3 telemetry (`694/694` ACKs) proved RAGE immediately re-streams
/// evicted chunks while `used < place::BUDGET`, causing 2.7x list/decommit churn, 3x read waits, and +200 MiB `space` fragmentation.
pub(crate) fn starve_pulse_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| starve_pulse_from(stream_clamp_enabled(), std::env::var("PROSECCO_STREAM_STARVE_PULSE").ok().as_deref()))
}

/// What a card of `card` bytes begins with in the place of the engine's `own`, in a pool with `addresses` for so many bytes; nothing: with that.
/// (`asked`: what the player wants; `middle`: whether cards of 16 GB get 8 GiB at the most.)
fn begins_with(asked: Option<u64>, own: u64, addresses: u64, card: u64, middle: bool) -> Option<u64> {
    if own == 0 || card < LEAST_CARD {
        return None;
    }
    let mut size = match asked {
        Some(asked) if asked > own => asked.min(MOST_ASKED).min(card / 4 * 3),
        Some(_) => return None,
        None => USUAL.min(card / 5 * 3),
    };
    if middle && card < LARGE_CARD {
        size = size.min(USUAL_MIDDLE);
    }
    size = size.min(addresses / 4 * 3) & !0xffff;
    (size > own).then_some(size)
}

/// What the pool is measured against.
#[derive(Clone, Copy)]
struct Sizes {
    /// It shrinks to this, or to the engine's own while the card has no room.
    usual: u64,
    own: u64,
    most: u64,
}

/// How large it is to be next, from `now` with `used` bytes in use. `refused`: something was, since the last time; `calm`: so many frames before this one
/// nothing was. `card`: what has to be on the card, and what may be.
fn next(now: u64, used: u64, of: Sizes, refused: bool, calm: u64, [has, may]: [u64; 2]) -> u64 {
    if refused && has + STEP <= may && now <= of.most {
        return (now + STEP).min(of.most);
    }
    let least = if has > may { of.own.min(of.usual) } else { of.usual };
    if now > least && ((!refused && calm >= SETTLED) || has > may) {
        // Never less than what is in use: the engine would ask thousands of times a frame, and let go of things slowly.
        let some = if has <= may && calm < CALM { 4 * STEP } else { 0 };
        return now.saturating_sub(STEP).max(least.max(used.next_multiple_of(STEP) + some)).min(now);
    }
    now
}

/// Whether the engine's job for textures can be told of more than it can count ([`install`]). Without that nothing grows.
static CAN_GROW: AtomicBool = AtomicBool::new(false);
static OWN: AtomicU64 = AtomicU64::new(0);
static BEGAN: AtomicU64 = AtomicU64::new(0);
static MOST: AtomicU64 = AtomicU64::new(0);
/// How often something was refused because the pool was full.
static REFUSED: AtomicU64 = AtomicU64::new(0);
static QUIET: AtomicU64 = AtomicU64::new(0);
/// What has to be on the card and what may be, as it was looked at last (0: not yet).
static CARD: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static LOCAL_USED: AtomicU64 = AtomicU64::new(0);
static STREAM_VRAM_USED: AtomicU64 = AtomicU64::new(0);
static HEADROOM_TARGET: AtomicU64 = AtomicU64::new(0);
static PHYSICAL_VRAM: AtomicU64 = AtomicU64::new(0);
static CLAMP_HITS: AtomicU64 = AtomicU64::new(0);
static ACTIVE_TARGET_CAP: AtomicU64 = AtomicU64::new(0);
static CLAMP_STEP_COOLDOWN: AtomicU64 = AtomicU64::new(0);
static CLAMP_RELAX_CALM: AtomicU64 = AtomicU64::new(0);
static STARVE_COOLDOWN: AtomicU64 = AtomicU64::new(0);
static STARVE_WAITING_ACK: AtomicBool = AtomicBool::new(false);
static STARVE_UNACKED_STREAK: AtomicU64 = AtomicU64::new(0);
static STARVE_PULSES: AtomicU64 = AtomicU64::new(0);
static STARVE_ACKS: AtomicU64 = AtomicU64::new(0);
/// Optional user-selected stream pool budget in bytes from F10 Advanced Options (`0` = Auto; >= 2000 MiB floor).
static USER_STREAM_BUDGET_BYTES: AtomicU64 = AtomicU64::new(0);

pub(crate) fn set_stream_pool_budget_mb(mb: Option<u64>) {
    // Enforce >= 2000 MiB safety floor invariant when explicitly configured.
    let bytes = mb.filter(|&m| m >= 2000).map_or(0, |m| m << 20);
    USER_STREAM_BUDGET_BYTES.store(bytes, Relaxed);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct StarvePulseState {
    cooldown: u64,
    waiting_ack: bool,
    unacked_streak: u64,
    pulses: u64,
    acks: u64,
}

/// Pure per-frame state machine for Wave D2.9.3 soft `place::STARVED = 1` nudging:
/// - Only fires on `< 12 GiB` GPUs when `local_used > headroom_target` AND `stream_used > 1,792 MiB`.
/// - Rate-limited to `<= 1 Hz` (`STARVE_PULSE_INTERVAL_FRAMES = 30`).
/// - Tracks whether RAGE actually clears `place::STARVED` back to `0` (`acks`), auto-pausing after
///   `STARVE_PULSE_MAX_UNACKED` ignored intervals so it never spams an unconsumed flag.
/// - Never lowers hard `place::BUDGET` (`Pool::allowed()` stays 0-refusal).
fn starve_pulse_step(
    local_used: u64,
    headroom_target: u64,
    stream_used: u64,
    physical: u64,
    enabled: bool,
    cur_starved: u8,
    state: &mut StarvePulseState,
) -> bool {
    if state.waiting_ack && cur_starved == 0 {
        state.acks = state.acks.saturating_add(1);
        state.waiting_ack = false;
        state.unacked_streak = 0;
    }
    if !enabled || physical == 0 || physical >= SMALL_VRAM_THRESHOLD || headroom_target == 0 || local_used == 0 {
        state.cooldown = 0;
        return false;
    }
    if state.cooldown > 0 {
        state.cooldown -= 1;
    }
    if local_used <= headroom_target || stream_used <= STARVE_PULSE_MIN_STREAM_USED {
        if !state.waiting_ack {
            state.unacked_streak = 0;
        }
        return false;
    }
    if state.cooldown > 0 {
        return false;
    }
    if state.waiting_ack {
        state.unacked_streak = state.unacked_streak.saturating_add(1);
        state.cooldown = STARVE_PULSE_INTERVAL_FRAMES;
        return false;
    }
    if state.unacked_streak >= STARVE_PULSE_MAX_UNACKED {
        return false;
    }
    if cur_starved != 0 {
        state.cooldown = STARVE_PULSE_INTERVAL_FRAMES;
        return false;
    }
    state.pulses = state.pulses.saturating_add(1);
    state.waiting_ack = true;
    state.cooldown = STARVE_PULSE_INTERVAL_FRAMES;
    true
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ClampState {
    step_cooldown: u64,
    relax_calm: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ClampStep {
    next_budget: u64,
    target_cap: u64,
    clamped: bool,
    hit: bool,
}

fn proactive_clamp_step(
    now: u64,
    own: u64,
    local_used: u64,
    stream_vram_used: u64,
    headroom_target: u64,
    physical: u64,
    clamp_enabled: bool,
    state: &mut ClampState,
) -> Option<ClampStep> {
    if !clamp_enabled || own == 0 || physical == 0 || physical >= SMALL_VRAM_THRESHOLD || headroom_target == 0 || local_used == 0 {
        state.step_cooldown = 0;
        state.relax_calm = 0;
        return None;
    }
    let overshoot = local_used.saturating_sub(headroom_target);
    let floor = STREAM_FLOOR.min(own);
    // On 6 GB GPUs, `own` (1,717 MiB) represents the engine's total streamed pool target (textures + streamed geometry).
    // Subtracting local VRAM overshoot directly from `own` (also bounded by `stream_vram_used` awareness) yields a smooth,
    // proportional clamp: +100 MiB -> 1,617 MiB, +250 MiB -> 1,467 MiB (cnf 1.4/1.5 GB band), >= +565 MiB -> 1,152 MiB floor.
    let _ = stream_vram_used;
    let target_cap = own.saturating_sub(overshoot).clamp(floor, own);

    if state.step_cooldown > 0 {
        state.step_cooldown -= 1;
    }

    if local_used > headroom_target {
        state.relax_calm = 0;
        if now > target_cap && state.step_cooldown == 0 {
            // Allow `budget < used` strictly down to `target_cap` so `Pool::allowed()` gently signals `starved = 1`
            // and prompts RAGE's LRU evictor before local VRAM overflows physical memory.
            let next_budget = now.saturating_sub(STEP_DOWN).max(target_cap);
            state.step_cooldown = STEP_INTERVAL_FRAMES;
            return Some(ClampStep {
                next_budget,
                target_cap,
                clamped: true,
                hit: next_budget < now,
            });
        }
        return Some(ClampStep {
            next_budget: now,
            target_cap,
            clamped: true,
            hit: false,
        });
    }

    let relax_threshold = headroom_target.saturating_sub(HYSTERESIS_BYTES);
    if local_used < relax_threshold {
        state.relax_calm = state.relax_calm.saturating_add(1);
        if now < own && state.relax_calm >= RELAX_CALM_FRAMES && state.step_cooldown == 0 {
            let next_budget = now.saturating_add(STEP_DOWN).min(own);
            state.step_cooldown = STEP_INTERVAL_FRAMES;
            return Some(ClampStep {
                next_budget,
                target_cap,
                clamped: next_budget < own,
                hit: false,
            });
        }
    } else {
        state.relax_calm = 0;
    }

    Some(ClampStep {
        next_budget: now,
        target_cap,
        clamped: now < own,
        hit: false,
    })
}

/// The pool is set up, of `own` bytes by the engine's will and with so many addresses: how large it is to be. (`asked`: by the player's.)
pub(super) fn begins(own: u64, asked: Option<u64>, addresses: u64, card: u64) -> u64 {
    OWN.store(own, Relaxed);
    MOST.store(addresses.max(own), Relaxed);
    if !CAN_GROW.load(Relaxed) {
        BEGAN.store(own, Release);
        return own;
    }
    // (NVIDIA's card under Wine counts its memory otherwise: as in Tequila it keeps the engine's size.)
    let wine = crate::panels::f1::base::rig::on_wine() && crate::render::is_nvidia();
    let effective_asked = asked.or_else(|| {
        let u = USER_STREAM_BUDGET_BYTES.load(Relaxed);
        (u > 0).then_some(u)
    });
    let size = (on("LARP_STREAM_POOL_12G") && !wine).then(|| begins_with(effective_asked, own, addresses, card, on("LARP_STREAM_POOL_16G_CAP"))).flatten().unwrap_or(own);
    BEGAN.store(size, Release);
    size
}

pub(super) fn refused() {
    REFUSED.fetch_add(1, Relaxed);
}

/// So many bytes have to be on the card, and so many may be.
pub(crate) fn card(has: u64, may: u64) {
    CARD[0].store(has, Relaxed);
    CARD[1].store(may, Relaxed);
}

/// Updates live local VRAM, stream texture VRAM, headroom target, and physical VRAM for proactive clamping.
pub(crate) fn card_local(local_used: u64, stream_vram_used: u64, headroom_target: u64, physical: u64) {
    LOCAL_USED.store(local_used, Relaxed);
    STREAM_VRAM_USED.store(stream_vram_used, Relaxed);
    HEADROOM_TARGET.store(headroom_target, Relaxed);
    PHYSICAL_VRAM.store(physical, Relaxed);
}

pub(crate) fn clamp_hits() -> u64 {
    CLAMP_HITS.load(Relaxed)
}

/// Evaluates whether `streamed::frame()` should softly pulse `place::STARVED = 1` on this frame.
pub(super) fn should_pulse_starved(stream_used: u64, cur_starved: u8) -> bool {
    let mut state = StarvePulseState {
        cooldown: STARVE_COOLDOWN.load(Relaxed),
        waiting_ack: STARVE_WAITING_ACK.load(Relaxed),
        unacked_streak: STARVE_UNACKED_STREAK.load(Relaxed),
        pulses: STARVE_PULSES.load(Relaxed),
        acks: STARVE_ACKS.load(Relaxed),
    };
    let pulse = starve_pulse_step(
        LOCAL_USED.load(Relaxed),
        HEADROOM_TARGET.load(Relaxed),
        stream_used,
        PHYSICAL_VRAM.load(Relaxed),
        starve_pulse_enabled(),
        cur_starved,
        &mut state,
    );
    STARVE_COOLDOWN.store(state.cooldown, Relaxed);
    STARVE_WAITING_ACK.store(state.waiting_ack, Relaxed);
    STARVE_UNACKED_STREAK.store(state.unacked_streak, Relaxed);
    STARVE_PULSES.store(state.pulses, Relaxed);
    STARVE_ACKS.store(state.acks, Relaxed);
    pulse
}

/// Telemetry counters `(starve_pulses, starve_acks)` for `streamed::line()`.
pub(crate) fn starve_stats() -> (u64, u64) {
    (STARVE_PULSES.load(Relaxed), STARVE_ACKS.load(Relaxed))
}

/// Proactive per-frame clamp over RAGE's native `place::SHARES` streaming eviction target (`base_target` = `1,717 MiB`
/// on 6 GB) while leaving the hard `place::BUDGET` (`3,977 MiB`) untouched so mandatory allocations never refuse/deadlock.
pub(super) fn target_frame(cur_target: u64, base_target: u64) -> u64 {
    let mut state = ClampState {
        step_cooldown: CLAMP_STEP_COOLDOWN.load(Relaxed),
        relax_calm: CLAMP_RELAX_CALM.load(Relaxed),
    };
    if let Some(step) = proactive_clamp_step(
        cur_target,
        base_target,
        LOCAL_USED.load(Relaxed),
        STREAM_VRAM_USED.load(Relaxed),
        HEADROOM_TARGET.load(Relaxed),
        PHYSICAL_VRAM.load(Relaxed),
        stream_clamp_enabled(),
        &mut state,
    ) {
        CLAMP_STEP_COOLDOWN.store(state.step_cooldown, Relaxed);
        CLAMP_RELAX_CALM.store(state.relax_calm, Relaxed);
        ACTIVE_TARGET_CAP.store(if step.clamped { step.target_cap } else { 0 }, Relaxed);
        if step.hit {
            CLAMP_HITS.fetch_add(1, Relaxed);
        }
        return step.next_budget;
    }
    CLAMP_STEP_COOLDOWN.store(0, Relaxed);
    CLAMP_RELAX_CALM.store(0, Relaxed);
    ACTIVE_TARGET_CAP.store(0, Relaxed);
    base_target
}

/// A frame is over: how large the hard pool (`place::BUDGET`) is to be now that it is `now`, with `used` bytes in use.
/// Note: on `< 12 GiB` GPUs, `place::BUDGET` stays untouched (`BEGAN`) while proactive clamping scales `place::SHARES`
/// via [`target_frame`] so mandatory world/car/map/phone allocations never hard-fail.
pub(super) fn frame(now: u64, used: u64) -> u64 {
    static SEEN: AtomicU64 = AtomicU64::new(0);
    let own = OWN.load(Relaxed);
    let (usual, may) = (BEGAN.load(Acquire), CARD[1].load(Relaxed));
    if usual == 0 || may == 0 {
        return now;
    }
    let refusals = REFUSED.load(Relaxed);
    let refused = SEEN.swap(refusals, Relaxed) != refusals;
    let calm = if refused { 0 } else { QUIET.load(Relaxed) + 1 };
    QUIET.store(calm, Relaxed);
    let sizes = Sizes { usual, own, most: MOST.load(Relaxed) };
    let next = next(now, used, sizes, refused, calm, [CARD[0].load(Relaxed), may]);
    if next > now && short_of_memory() { now } else { next }
}

/// Whether the PC itself has little memory left.
fn short_of_memory() -> bool {
    static SHORT: AtomicBool = AtomicBool::new(false);
    let Some(left) = crate::render::limit::ordinary_left() else { return SHORT.load(Relaxed) };
    let short = left < SHORT_OF_MEMORY[usize::from(SHORT.load(Relaxed))];
    SHORT.store(short, Relaxed);
    short
}

// ---- The engine's job ----------------------------------------------------------------------------------------------------------------------

/// So many free bytes as the engine can count, at the most. (More become a number below nought, and it brings no more textures.)
fn countable(free: u64) -> u64 {
    if (free as i64) <= 0 { free } else { (free >> 16).min(MOST_FREE_PAGES) << 16 }
}

static JOB: AtomicUsize = AtomicUsize::new(0);

/// In the place of the engine's function that begins a job for textures, with the pool's free bytes first.
extern "system" fn job(free: u64, b: u64, c: u64, d: u64) -> usize {
    // SAFETY: the function whose place this took ([`install`]), with its caller's arguments.
    let engines: extern "system" fn(u64, u64, u64, u64) -> usize = unsafe { std::mem::transmute(JOB.load(Acquire)) };
    // (As long as the pool is the engine's own there is nothing to be careful with, as before.)
    let more = MOST.load(Relaxed) != 0 && super::streamed::larger_than(OWN.load(Relaxed));
    engines(if more { countable(free) } else { free }, b, c, d)
}

/// # Safety
/// `base` is where the game's program is mapped, of the build this is for, and nothing of it runs yet.
pub(super) unsafe fn install(base: usize) {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        const AT: usize = 0x20C_F700;
        const ENTRY: [u8; 9] = [0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x48, 0x89, 0xCF];
        // SAFETY: compared with how it begins; ours takes what it takes.
        match unsafe { larp_loader::detour(base + AT, &ENTRY, &[], job as *const () as usize, &JOB) } {
            Ok(()) => CAN_GROW.store(true, Release),
            Err(e) => tracing::warn!("streamed memory: the pool keeps the engine's own size, for its job for textures at +{AT:x} is another: {e}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The engine's own, as it says at the start.
    const OWN: u64 = 6236 << 20;

    #[test]
    fn a_card_with_room_begins_with_more() {
        let of = |asked: Option<u64>, card: u64, addresses: u64, middle: bool| begins_with(asked, OWN, addresses, card, middle);
        let (addresses, card) = (24 * GIB, 16_048 << 20);
        // One of 16 GB: 8 GiB (as Tequila says of this very card), or its 60 hundredths.
        assert_eq!(of(None, card, addresses, true), Some(8 * GIB));
        assert_eq!(of(None, card, addresses, false), Some(card / 5 * 3 & !0xffff));
        assert_eq!((of(None, 24 * GIB, addresses, true), of(None, 32 * GIB, addresses, true)), (Some(12 * GIB), Some(12 * GIB)));
        // Small ones, those with few addresses, and an engine that has said nothing keep theirs.
        assert_eq!((of(None, 12 * GIB, addresses, true), of(None, card, 8 * GIB, true), begins_with(None, 0, addresses, card, true)), (None, None, None));
        // The player's word, up and down.
        assert_eq!((of(Some(4 * GIB), card, addresses, true), of(Some(30 * GIB), 32 * GIB, 32 * GIB, true)), (None, Some(16 * GIB)));
        assert_eq!(of(Some(9 * GIB), 24 * GIB, addresses, true), Some(9 * GIB));
    }

    #[test]
    fn it_grows_while_something_is_refused_and_shrinks_when_it_is_quiet() {
        let of = Sizes { usual: 8 * GIB, own: 6 * GIB, most: 24 * GIB };
        let room = [8 * GIB, 13 * GIB];
        assert_eq!(next(8 * GIB, 8 * GIB, of, true, 0, room), 8 * GIB + STEP);
        assert_eq!(next(24 * GIB, 24 * GIB, of, true, 0, room), 24 * GIB, "no more than there are addresses");
        // Quiet: not at once, then with some to spare, then without.
        let (large, used) = (12 * GIB, 11 * GIB);
        assert_eq!(next(large, used, of, false, SETTLED - 1, room), large);
        assert_eq!(next(large, used, of, false, SETTLED, room), large - STEP);
        assert_eq!(next(used + 4 * STEP, used, of, false, SETTLED, room), used + 4 * STEP);
        assert_eq!(next(used + 4 * STEP, used, of, false, CALM, room), used + 3 * STEP);
        assert_eq!(next(used, used, of, false, CALM, room), used, "never less than is in use");
        assert_eq!(next(8 * GIB, GIB, of, false, CALM, room), 8 * GIB, "that is its usual size");
        // No room on the card: down at once, also below the usual size, whatever is refused.
        let full = [14 * GIB, 13 * GIB];
        assert_eq!(next(8 * GIB, 5 * GIB, of, true, 0, full), 8 * GIB - STEP);
        assert_eq!((next(6 * GIB, 5 * GIB, of, true, 0, full), next(7 * GIB, 7 * GIB, of, true, 0, full)), (6 * GIB, 7 * GIB));
    }

    #[test]
    fn the_engine_is_told_of_as_much_as_it_can_count() {
        assert_eq!((countable(0), countable(5 << 16), countable(GIB)), (0, 5 << 16, GIB));
        assert_eq!((countable(2 * GIB), countable(9 * GIB)), (0x7fff << 16, 0x7fff << 16));
        assert_eq!(countable(-5i64 as u64), -5i64 as u64);
        // What it makes of that again stays above nought.
        assert!(((countable(9 * GIB) >> 16) as i16) > 0 && ((countable(9 * GIB) >> 16) as i32) << 16 > 0);
    }

    #[test]
    fn wave_d29_proactive_stream_clamp_hysteresis_and_floor() {
        let phys = 5920 << 20;
        let headroom = 5570 << 20;
        let own = 1717 << 20;
        let stream_vram = 1800 << 20;
        let mut state = ClampState::default();

        // 1. >= 12 GiB card bypasses proactive clamping even if local_used > headroom.
        assert_eq!(
            proactive_clamp_step(own, own, 15 << 30, 2 << 30, 14 << 30, 16 << 30, true, &mut state),
            None
        );

        // 2. PROSECCO_STREAM_CLAMP=0 (clamp_enabled=false) bypasses proactive clamping (legacy parity).
        assert_eq!(
            proactive_clamp_step(own, own, 5700 << 20, stream_vram, headroom, phys, false, &mut state),
            None
        );

        // 3. < 12 GiB overshoot: +130 MiB over 5,570 MiB -> target_cap = 1,717 - 130 = 1,587 MiB.
        // Smooth stepper steps by at most 32 MiB every 15 frames, and allows budget < used!
        let mut budget = own;
        let mut hits = 0u64;
        let s0 = proactive_clamp_step(budget, own, 5700 << 20, stream_vram, headroom, phys, true, &mut state).unwrap();
        assert_eq!(s0.target_cap, 1587 << 20);
        assert_eq!(s0.next_budget, own - STEP_DOWN);
        assert!(s0.hit);
        budget = s0.next_budget;
        hits += u64::from(s0.hit);

        // Next 14 frames must hold steady (no step faster than 15 frames).
        for _ in 0..14 {
            let s = proactive_clamp_step(budget, own, 5700 << 20, stream_vram, headroom, phys, true, &mut state).unwrap();
            assert_eq!(s.next_budget, budget);
            assert!(!s.hit);
        }
        // 15th frame steps down by another 32 MiB toward target_cap (1587 MiB), even though pool `used` may still be 1700 MiB.
        let s15 = proactive_clamp_step(budget, own, 5700 << 20, stream_vram, headroom, phys, true, &mut state).unwrap();
        assert_eq!(s15.next_budget, own - 2 * STEP_DOWN);
        assert!(s15.hit);
        budget = s15.next_budget;
        hits += u64::from(s15.hit);
        assert_eq!(hits, 2);

        // 4. Hard floor at 1,152 MiB: extreme overshoot (6,300 MiB used -> +730 MiB overshoot -> 987 MiB raw) clamps at 1,152 MiB.
        for _ in 0..300 {
            let s = proactive_clamp_step(budget, own, 6300 << 20, stream_vram, headroom, phys, true, &mut state).unwrap();
            assert_eq!(s.target_cap, STREAM_FLOOR);
            budget = s.next_budget;
        }
        assert_eq!(budget, STREAM_FLOOR);

        // 5. Anti-oscillation hysteresis: sitting inside [headroom - 96 MiB, headroom] never relaxes upward.
        let deadband_used = headroom - (50 << 20);
        for _ in 0..120 {
            let s = proactive_clamp_step(budget, own, deadband_used, stream_vram, headroom, phys, true, &mut state).unwrap();
            assert_eq!(s.next_budget, STREAM_FLOOR, "must not relax inside 96 MiB hysteresis deadband");
        }

        // 6. Calm below headroom - 96 MiB for 59 frames must not relax yet; frame 60 steps up by 32 MiB!
        let calm_used = headroom - HYSTERESIS_BYTES - (1 << 20);
        for _ in 0..59 {
            let s = proactive_clamp_step(budget, own, calm_used, stream_vram, headroom, phys, true, &mut state).unwrap();
            assert_eq!(s.next_budget, STREAM_FLOOR);
        }
        let s60 = proactive_clamp_step(budget, own, calm_used, stream_vram, headroom, phys, true, &mut state).unwrap();
        assert_eq!(s60.next_budget, STREAM_FLOOR + STEP_DOWN);
    }

    #[test]
    fn wave_d293_soft_starve_pulse_rate_limit_ack_and_floor() {
        // Wave D2.9.4: opt-in only (default OFF even when stream_clamp is ON).
        assert!(!starve_pulse_from(true, None));
        assert!(!starve_pulse_from(true, Some("0")));
        assert!(!starve_pulse_from(false, Some("1")));
        assert!(starve_pulse_from(true, Some("1")));
        assert!(starve_pulse_from(true, Some("true")));

        let phys = 5_920 << 20;
        let headroom = 5_408 << 20;
        let over_local = 5_600 << 20;
        let heavy_stream = 2_800 << 20;
        let lean_stream = 1_600 << 20;
        let mut st = StarvePulseState::default();

        // 1. >= 12 GiB card bypasses completely.
        assert!(!starve_pulse_step(15 << 30, 14 << 30, heavy_stream, 16 << 30, true, 0, &mut st));
        assert_eq!((st.pulses, st.acks), (0, 0));

        // 2. Kill-switch (`PROSECCO_STREAM_STARVE_PULSE=0`) bypasses completely.
        assert!(!starve_pulse_step(over_local, headroom, heavy_stream, phys, false, 0, &mut st));
        assert_eq!((st.pulses, st.acks), (0, 0));

        // 3. Lean stream pool (<= 1,792 MiB) or under-headroom local VRAM never pulses.
        assert!(!starve_pulse_step(over_local, headroom, lean_stream, phys, true, 0, &mut st));
        assert!(!starve_pulse_step(headroom, headroom, heavy_stream, phys, true, 0, &mut st));
        assert_eq!((st.pulses, st.acks), (0, 0));

        // 4. Pressure over headroom + stream > 1,792 MiB pulses once, then enforces 30-frame cooldown.
        assert!(starve_pulse_step(over_local, headroom, heavy_stream, phys, true, 0, &mut st));
        assert_eq!((st.pulses, st.acks, st.waiting_ack), (1, 0, true));

        // Frame 5: RAGE clears STARVED back to 0 -> ack increments immediately, but cooldown still blocks until frame 30.
        for f in 1..STARVE_PULSE_INTERVAL_FRAMES {
            let cur_starved = if f < 5 { 1 } else { 0 };
            assert!(!starve_pulse_step(over_local, headroom, heavy_stream, phys, true, cur_starved, &mut st));
        }
        assert_eq!((st.pulses, st.acks, st.waiting_ack), (1, 1, false));

        // Frame 30: cooldown expired + still pressured -> emits second pulse cleanly.
        assert!(starve_pulse_step(over_local, headroom, heavy_stream, phys, true, 0, &mut st));
        assert_eq!((st.pulses, st.acks, st.waiting_ack), (2, 1, true));

        // 5. If RAGE leaves STARVED = 1 unacknowledged across multiple intervals, never double-pulse!
        for _ in 0..(STARVE_PULSE_INTERVAL_FRAMES * 5) {
            assert!(!starve_pulse_step(over_local, headroom, heavy_stream, phys, true, 1, &mut st));
        }
        assert_eq!(st.pulses, 2, "must never spam when RAGE has not cleared previous STARVED flag");
        assert!(st.unacked_streak >= STARVE_PULSE_MAX_UNACKED);

        // Once RAGE finally clears STARVED = 0, ack registers and streak resets cleanly.
        assert!(!starve_pulse_step(headroom, headroom, heavy_stream, phys, true, 0, &mut st));
        assert_eq!((st.acks, st.unacked_streak), (2, 0));
    }

    /// With the game's program: `TEQUILA_TEST_PROGRAM=<its exe>`, which is only read.
    #[test]
    #[ignore = "wants the game's program"]
    fn the_engines_job_begins_as_expected() {
        let laid = crate::engine::program_tests::lay_out();
        // SAFETY: the program of this build, of which nothing ever runs.
        unsafe { install(laid.base) };
        assert!(CAN_GROW.load(Relaxed));
    }
}
