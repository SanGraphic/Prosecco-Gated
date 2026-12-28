//! Private driving benchmark control over the title's always-present logical pad.

use std::sync::{
    LazyLock, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use super::PadState;

const LEASE: Duration = Duration::from_millis(400);
static MODE: LazyLock<bool> = LazyLock::new(|| {
    std::env::var_os("PROSECCO_FLIGHT").is_some_and(|value| value == "drive")
});
static COMMAND: Mutex<Option<Drive>> = Mutex::new(None);
static ACTIVE: AtomicBool = AtomicBool::new(false);

pub(super) fn enabled() -> bool {
    *MODE
}

#[derive(Clone, Copy)]
struct Drive {
    steer: f32,
    throttle: f32,
    brake: f32,
    written: Instant,
}

impl Drive {
    fn new(steer: f32, throttle: f32, brake: f32, written: Instant) -> Option<Self> {
        [steer, throttle, brake].into_iter().all(f32::is_finite).then(|| Self {
            steer: steer.clamp(-1.0, 1.0),
            throttle: throttle.clamp(0.0, 1.0),
            brake: brake.clamp(0.0, 1.0),
            written,
        })
    }

    fn fresh(self, now: Instant) -> bool {
        now.saturating_duration_since(self.written) < LEASE
    }

    fn apply(self, pad: &mut PadState) {
        pad.left_x = self.steer;
        pad.left_y = 0.0;
        pad.right_trigger = self.throttle;
        pad.left_trigger = self.brake;
    }
}

/// Renew the driving lease. Positive steering is right, with RT for throttle
/// and LT for brake. The input poll must confirm it is safe to apply.
pub fn drive_controls(steer: f32, throttle: f32, brake: f32) {
    if enabled() {
        let mut command = super::lock(&COMMAND);
        *command = Drive::new(steer, throttle, brake, Instant::now());
        if command.is_none() {
            ACTIVE.store(false, Ordering::Release);
        }
    }
}

/// Drop the lease and return driving axes to normal GameInput on the next poll.
pub fn drive_release() {
    if enabled() {
        let mut command = super::lock(&COMMAND);
        *command = None;
        ACTIVE.store(false, Ordering::Release);
    }
}

/// Whether the last GameInput poll applied the lease.
pub fn drive_active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

pub(super) fn apply(pad: &mut PadState, allowed: bool) {
    if !enabled() {
        return;
    }
    let mut command = super::lock(&COMMAND);
    let Some(drive) = *command else {
        return;
    };
    if allowed
        && drive.fresh(Instant::now())
        && super::host::focused()
        && !super::f10_open()
        && crate::mouselook::pad_gameplay()
        && crate::vehicle::seat() == crate::vehicle::Seat::Driver
    {
        drive.apply(pad);
        ACTIVE.store(true, Ordering::Release);
    } else {
        *command = None;
        ACTIVE.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_clamps_inputs_and_preserves_camera_and_buttons() {
        let mut pad = PadState {
            left_x: -0.5,
            left_y: 0.5,
            right_x: 0.25,
            right_y: -0.25,
            left_trigger: 0.8,
            right_trigger: 0.1,
            buttons: super::super::MENU,
        };
        let now = Instant::now();
        Drive::new(3.0, 2.0, -1.0, now).unwrap().apply(&mut pad);
        assert_eq!((pad.left_x, pad.left_y), (1.0, 0.0));
        assert_eq!((pad.right_trigger, pad.left_trigger), (1.0, 0.0));
        assert_eq!((pad.right_x, pad.right_y), (0.25, -0.25));
        assert_eq!(pad.buttons, super::super::MENU);
        assert!(Drive::new(f32::NAN, 0.0, 0.0, now).is_none());
    }

    #[test]
    fn drive_lease_expires_at_boundary() {
        let now = Instant::now();
        let drive = Drive::new(0.0, 0.8, 0.0, now).unwrap();
        assert!(drive.fresh(now + Duration::from_millis(399)));
        assert!(!drive.fresh(now + LEASE));
    }
}
