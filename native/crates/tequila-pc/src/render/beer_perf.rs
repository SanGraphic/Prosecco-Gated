//! Alternative full-size targets, with the engine still owning history,
//! smoothing and screen-space hits. Never arm the raw RR energy pass here.
use std::sync::{OnceLock, atomic::{AtomicBool, Ordering}};
use super::{light, raw_title, upscaler};

static ACTIVE: AtomicBool = AtomicBool::new(false);
pub(super) fn requested() -> bool {
    static YES: OnceLock<bool> = OnceLock::new();
    *YES.get_or_init(|| std::env::var("PROSECCO_BEER_PERFORMANCE").as_deref() == Ok("1"))
}

pub(super) fn active() -> bool { ACTIVE.load(Ordering::Acquire) }

pub(crate) fn holds(key: &str) -> Option<f64> {
    (active() && key == "reflection_quality").then_some(2.0)
}

/// # Safety
/// Same mapped, stopped title contract as raw_title::change.
pub(super) unsafe fn install(base: usize) -> Result<(), String> {
    if !light::rays() || upscaler::wish() != upscaler::Who::Dlss {
        tracing::warn!("V715_BEER_PERFORMANCE refused reason=missing_rt_or_dlss");
        return Ok(());
    }
    match unsafe { raw_title::performance(base) } {
        Ok(()) => {
            ACTIVE.store(true, Ordering::Release);
            tracing::info!("V715_BEER_PERFORMANCE armed quality=high targets=full filters=game history=game ssr=game rr=off");
            Ok(())
        }
        Err(raw_title::Refused::AsItWas(reason)) => {
            tracing::warn!("V715_BEER_PERFORMANCE refused reason={reason}");
            Ok(())
        }
        Err(raw_title::Refused::InPart(reason)) => Err(format!("Incomplete reflection setup: {reason}")),
    }
}
