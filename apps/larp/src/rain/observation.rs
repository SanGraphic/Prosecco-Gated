//! A bounded snapshot for flight. Never follow game-owned weather pointers
//! on the script thread. Weather owns their lifetime only during its update.
use super::*;
use std::time::{Duration, Instant};

struct Snapshot {
    at: Instant,
    types: Types,
    names: [u32; MAX_TYPES as usize],
    minutes: Option<u32>,
    active: Option<u32>,
}
static LAST: Mutex<Option<Snapshot>> = Mutex::new(None);

fn stable(b: Blend) -> Option<usize> {
    let index = if b.next < 0 || b.next == b.prev {
        b.prev
    } else if !b.interp.is_finite() {
        return None;
    } else if b.interp <= 0. {
        b.prev
    } else if b.interp >= 1. {
        b.next
    } else {
        return None;
    };
    usize::try_from(index).ok()
}

pub(super) unsafe fn sample(site: &Site) {
    let Ok(mut slot) = LAST.try_lock() else {
        return;
    };
    if slot
        .as_ref()
        .is_some_and(|s| s.at.elapsed() < Duration::from_millis(200))
    {
        return;
    }
    *slot = None;
    let mut cache = MappedCache::new();
    if site.mission_or_cutscene_with(&mut cache) {
        return;
    }
    // SAFETY: checked globals on the supported build. Types validates the
    // entire span. No record address is dereferenced after the update.
    unsafe {
        let Some(types) = Types::checked_with(
            pointer(site.base + WEATHER_TYPES_PTR),
            word(site.base + WEATHER_TYPE_COUNT),
            &mut cache,
        ) else {
            return;
        };
        let mut names = [0; MAX_TYPES as usize];
        for (index, dst) in names[..types.count].iter_mut().enumerate() {
            *dst = word(types.table + index * TYPE_STRIDE);
        }
        let active = stable(site.active_blend())
            .and_then(|i| names[..types.count].get(i).copied())
            .filter(|&x| x != 0);
        let clock = site.base + site.globals.clock;
        // The same DateTime layout as weather::clock_is_valid.
        let minutes = if clock.is_multiple_of(4) && cache.check(clock, 32, false) {
            let [d, m, y, h, min, s] = [4, 8, 12, 16, 20, 24].map(|off| word(clock + off));
            ((1..=31).contains(&d)
                && m < 12
                && (1970..2600).contains(&y)
                && h < 24
                && min < 60
                && s < 60)
                .then(|| h * 60 + min)
        } else {
            None
        };
        *slot = Some(Snapshot {
            at: Instant::now(),
            types,
            names,
            minutes,
            active,
        });
    }
}

/// Only use current, same-install samples. A setter argument must be a
/// nonzero name from the table, never a guessed or unverified route value.
pub(crate) fn scene(want: u32) -> (Option<u32>, Option<u32>, bool) {
    let Some(site) = SITE.get() else {
        return (None, None, false);
    };
    let slot = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = slot.as_ref() else {
        return (None, None, false);
    };
    // SAFETY: these two fixed globals are validated at installation. Never
    // follow a table pointer here, even when it matches the previous tick.
    if s.at.elapsed() > Duration::from_secs(2)
        || unsafe {
            pointer(site.base + WEATHER_TYPES_PTR) != s.types.table
                || word(site.base + WEATHER_TYPE_COUNT) as usize != s.types.count
                || byte(site.base + site.globals.on_mission_flag) != 0
        }
    {
        return (None, None, false);
    }
    (
        s.minutes,
        s.active,
        want != 0 && s.names[..s.types.count].contains(&want),
    )
}

#[test]
fn transitions_are_not_a_verified_weather_match() {
    let at = |interp| {
        stable(Blend {
            prev: 8,
            next: 9,
            interp,
        })
    };
    assert_eq!(at(0.), Some(8));
    assert_eq!(at(1.), Some(9));
    assert_eq!(at(0.5), None);
    assert_eq!(at(f32::NAN), None);
    assert_eq!(
        stable(Blend {
            prev: 8,
            next: -1,
            interp: 0.
        }),
        Some(8)
    );
}
