//! Low-angle sun coverage. The game still owns the light direction, four
//! cascades, updates, atlas, visibility and filtering. Only redistribute the
//! existing coverage when the title itself computes its sun splits.
//! Retail split function and Win64 signature identified by Peacerabbit,
//! https://github.com/Peacerabbit/lmb-sun-shadow-fix (csm-tuning.patch).
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

const RETAIL: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
const SPLIT: usize = 0x00cc_1690;
const ENTRY: &[u8] = &[
    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0xc8, 0x01, 0, 0,
];
static GAME: AtomicUsize = AtomicUsize::new(0);
static SECOND: AtomicU32 = AtomicU32::new(u32::MAX);
static LAST: AtomicU32 = AtomicU32::new(u32::MAX);

pub fn clock(seconds: u32) {
    if seconds < 86400 && GAME.load(Ordering::Relaxed) != 0 {
        SECOND.store(seconds, Ordering::Relaxed);
    }
}

// Clock is a proxy for sun elevation. Ease rather than abruptly swapping
// quality tiers. Leave night, special views and non-retail inputs alone.
fn weight(stock: f32, second: u32) -> f32 {
    if !(0.899..=0.961).contains(&stock) || second >= 86400 {
        return stock;
    }
    let smooth = |x: f32| {
        let t = x.clamp(0., 1.);
        t * t * (3. - 2. * t)
    };
    let hour = second as f32 / 3600.;
    let distance = (hour - 12.5).abs();
    let daylight = smooth((8.0 - distance) / 2.0);
    let low_sun = smooth((distance - 1.5) / 4.5);
    // Stock logarithmic weighting favours a very small first cascade.
    // Widen that cascade slightly farther along the street at low sun.
    (stock - daylight * (0.025 + 0.035 * low_sun)).max(0.84)
}

extern "system" fn splits(stock: f32) {
    // SAFETY: published by detour before the retail code can call us. The
    // original Win64 function takes the split weight in XMM0 and returns void.
    let original: extern "system" fn(f32) =
        unsafe { std::mem::transmute(GAME.load(Ordering::Acquire)) };
    let sec = SECOND.load(Ordering::Relaxed);
    let now = if larp_hle::settings::dynamic_sun() { weight(stock, sec) } else { stock };
    original(now);
    if now < stock
        && LAST.load(Ordering::Relaxed) != sec / 3600
        && LAST.swap(sec / 3600, Ordering::Relaxed) != sec / 3600
    {
        larp_hle::settings::sun_used();
        tracing::info!(
            sec,
            stock,
            now,
            "sun65: directional cascade distribution applied"
        );
    }
}

fn compatible(hash: &str, len: usize, enabled: bool) -> bool {
    enabled && hash == RETAIL && len >= SPLIT + ENTRY.len()
}

pub fn install(hash: &str, base: usize, size: usize) {
    if !larp_hle::settings::dynamic_sun() {
        return;
    }
    if !compatible(hash, size, true) || !crate::weather::installed() {
        tracing::warn!(
            "sun65: no supported weather clock or retail build, original sun shadows retained"
        );
        return;
    }
    // SAFETY: before title execution, matching image and bounds. Detour checks
    // the five whole, non-relative prologue instructions before modifying code.
    match unsafe {
        larp_loader::detour(
            base + SPLIT,
            ENTRY,
            &[],
            splits as *const () as usize,
            &GAME,
        )
    } {
        Ok(()) => {
            larp_hle::settings::sun_ready();
            tracing::info!("sun65: waiting for daytime directional shadows");
        }
        Err(e) => {
            tracing::warn!(%e, "sun65: unrecognised shadow function, original behaviour retained")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn night_missing_clock_and_special_splits_pass_through() {
        for s in [0, 4 * 3600, 21 * 3600, 86400, u32::MAX] {
            assert_eq!(weight(0.90, s), 0.90);
        }
        for s in [0., 0.78, 0.99, -1., f32::NAN, f32::INFINITY] {
            assert_eq!(weight(s, 43200).to_bits(), s.to_bits());
        }
    }
    #[test]
    fn bounded_continuous_sun_distribution_widens_at_low_angles() {
        for stock in [0.90, 0.96] {
            let noon = weight(stock, 45000);
            let morning = weight(stock, 23400);
            assert!(morning < noon && noon < stock);
            assert_eq!(morning, weight(stock, 66600));
            let mut prev = stock;
            for i in 0..86400 {
                let now = weight(stock, i);
                assert!((0.84..=stock).contains(&now) && stock - now <= 0.060001);
                assert!((now - prev).abs() < 0.00002);
                prev = now;
            }
        }
    }
    #[test]
    fn build_bounds_and_opt_in_are_all_required() {
        let n = SPLIT + ENTRY.len();
        assert!(compatible(RETAIL, n, true));
        assert!(!compatible(RETAIL, n - 1, true));
        assert!(!compatible(RETAIL, n, false));
        assert!(!compatible("unknown", n, true));
    }
}
