//! What Windows can still promise of memory (its "commit"): the PC's own and the page file, for all programs together. At its end every request for memory
//! fails, and the game with it.
//!
//! What lies on the card counts there as well: Windows keeps a place for it, in case it has to go. So textures nobody shows, which are only kept for the next
//! one who wants them ([`super::files`]), can take the last of a PC's memory while a large card has plenty. Here is how much of them may stay.
//!
//! The idea and the sum are from Darner's `promise.rs` (commit 707fd8ea, GPL-3.0-or-later). Changed here: what is left free is a share of what the PC has, no
//! guess how far a page file may grow, and nobody waits for memory that was refused: the game would stand still for as long.
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

/// This share of all that can be promised is left to what cannot wait, between these bounds.
const SHARE: u64 = 16;
const LEAST: u64 = 1 << 30;
const MOST: u64 = 4 << 30;
/// Time between two lines of the log.
const EVERY: Duration = Duration::from_secs(60);

/// `PROSECCO_PROMISE_LIMIT=0`: only the card's own room counts, as before.
fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !std::env::var("PROSECCO_PROMISE_LIMIT").is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")))
}

/// What can still be promised, and all that can be.
fn promise() -> Option<(u64, u64)> {
    // SAFETY: a plain question with a structure that says how large it is.
    unsafe {
        let mut all: MEMORYSTATUSEX = std::mem::zeroed();
        all.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        (GlobalMemoryStatusEx(&mut all) != 0).then_some((all.ullAvailPageFile, all.ullTotalPageFile))
    }
}

fn floor(all: u64) -> u64 {
    (all / SHARE).clamp(LEAST, MOST)
}

fn stays(kept: u64, spare: u64, left: u64, all: u64) -> u64 {
    kept.saturating_add(spare).saturating_add(left).saturating_sub(floor(all))
}

/// How many bytes of textures nobody shows may stay, of `kept` that there are. `spare`: what is free already in heaps that have not gone back yet.
pub(super) fn may_stay(kept: u64, spare: u64) -> u64 {
    static SAID: Mutex<Option<Instant>> = Mutex::new(None);
    if !on() || kept == 0 {
        return u64::MAX;
    }
    let Some((left, all)) = promise() else { return u64::MAX };
    let stays = stays(kept, spare, left, all);
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    // (The first time it says that it looks, and after that only when something has to go.)
    if said.is_none_or(|at| stays < kept && at.elapsed() >= EVERY) {
        *said = Some(Instant::now());
        let [left, all, floor, kept, go] = [left, all, floor(all), kept, kept.saturating_sub(stays)].map(|bytes| bytes >> 20);
        tracing::info!("PC renderer: PROMISE_LIMIT Windows can promise {left} MiB more of {all}, {floor} stay free; of {kept} MiB of textures nobody shows {go} go for that");
    }
    stays
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    #[test]
    fn textures_nobody_shows_go_before_windows_has_nothing_left() {
        // Plenty: all may stay.
        assert!(stays(GIB, 0, 20 * GIB, 41 * GIB) >= GIB);
        // Hardly any: as many go as are missing, and no more than there are.
        assert_eq!(stays(3 * GIB, 0, GIB, 32 * GIB), 2 * GIB);
        assert_eq!(stays(GIB / 2, 0, GIB, 32 * GIB), 0);
        // What is free in heaps already is on its way back: not twice.
        assert_eq!(stays(3 * GIB, GIB, GIB, 32 * GIB), 3 * GIB);
    }

    #[test]
    fn what_stays_free_is_a_share_of_the_pc() {
        assert_eq!([8, 16, 32, 64, 256].map(|gib| floor(gib * GIB)), [GIB, GIB, 2 * GIB, 4 * GIB, 4 * GIB]);
        assert!(promise().is_some_and(|(left, all)| left <= all));
        assert_eq!(may_stay(0, 0), u64::MAX, "nothing is kept: nobody is asked");
    }
}
