//! Sharper textures than the engine would load, where the console left some out for the sake of its disk and memory.
//!
//! Split cleanly into two independent switches:
//! - **`SPEED` (`0x4FC_AB68`, default ON; disable via `LARP_FINER_SPEED=0`):** From 28 m/s (~100 km/h) on, the engine holds back every texture
//!   that would get finer (objects < 7 m stay at their coarsest, the rest 2–3 levels coarser). Pointing that comparison at an unreachable threshold
//!   keeps high-speed driving textures sharp at zero steady VRAM overhead (what else goes by speed, such as load ordering, still reads the engine's own).
//! - **`SCALE` (`0xB1_8F8C`, default OFF; opt-in via `LARP_FINER_SCALE=1`):** Replaces the hardcoded `1.0` upscaler streaming
//!   scale (`scales[2]`) with `clamp(output_width / drawn_width, 1.0, scale_max())` (default cap `1.35`, overridable via
//!   `LARP_FINER_SCALE_MAX` in `1.0..=2.0`). Kept OFF until VRAM headroom is confirmed below `5,050 MiB`.
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::*};

/// `vmovss xmm0, [1.0]` in what the engine does once a frame for its scales, the only place that takes this 1 for the textures.
const SCALE: usize = 0xB1_8F8C;
const CODE: [u8; 8] = [0xc5, 0xfa, 0x10, 0x05, 0x44, 0xdf, 0x4a, 0x05];
/// `vucomiss xmm0, [the speed]` in the function that holds back a texture which would get finer.
const SPEED: usize = 0x4FC_AB68;
const SPEED_CODE: [u8; 8] = [0xc5, 0xf8, 0x2e, 0x05, 0xc0, 0xcc, 0x90, 0x04];
/// The engine's own number for it, in metres a second, which it writes at its start.
const ITS_SPEED: usize = 0x98D_7830;
const _: () = assert!(SPEED + 8 + 0x490_ccc0 == ITS_SPEED);
const NOBODY_S: f32 = 1.0e9;
/// One level finer has twice the texels in each direction.
const MOST: f32 = 2.0;
/// Default safe upper clamp for opt-in `LARP_FINER_SCALE=1` on 6 GB VRAM GPUs (`LARP_FINER_SCALE_MAX` overrides in `1.0..=2.0`).
const DEFAULT_SCALE_MAX: f32 = 1.35;

/// The patched scale, as an address. Zero unless `SCALE` was opted into and installed.
static OURS: AtomicUsize = AtomicUsize::new(0);

fn parse_default_on(said: Option<&str>) -> bool {
    !said.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

fn parse_default_off(said: Option<&str>) -> bool {
    said.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
}

fn speed_enabled() -> bool {
    parse_default_on(std::env::var("LARP_FINER_SPEED").ok().as_deref())
}

fn scale_enabled() -> bool {
    parse_default_off(std::env::var("LARP_FINER_SCALE").ok().as_deref())
}

fn parse_scale_max(said: Option<&str>) -> f32 {
    said.and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .map_or(DEFAULT_SCALE_MAX, |v| v.clamp(1.0, MOST))
}

fn scale_max() -> f32 {
    static MAX: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *MAX.get_or_init(|| parse_scale_max(std::env::var("LARP_FINER_SCALE_MAX").ok().as_deref()))
}

fn scale_with(part: f32, max_scale: f32) -> f32 {
    let cap = if max_scale.is_finite() { max_scale.clamp(1.0, MOST) } else { DEFAULT_SCALE_MAX };
    if part.is_finite() && part > 0.0 { (1.0 / part).clamp(1.0, cap) } else { 1.0 }
}

#[cfg(test)]
fn scale(part: f32) -> f32 {
    scale_with(part, MOST)
}

/// Called when the output-size hook learns the actual drawn width.
pub(crate) fn update_width(drawn: i32, output: i32) {
    let address = OURS.load(Acquire);
    if address == 0 || drawn <= 0 || output <= 0 {
        return;
    }
    // SAFETY: the allocation is 4-byte aligned and stays for this process.
    let number = unsafe { &*(address as *const AtomicU32) };
    let new = scale_with(drawn as f32 / output as f32, scale_max());
    if number.swap(new.to_bits(), Relaxed) != new.to_bits() {
        tracing::info!(scale = new, scale_max = scale_max(), "finer: texture streaming width scale");
    }
}

/// Has the instruction at `at`, eight bytes whose last four say where its number is, read one of ours instead, `first` until it is changed. Where
/// that is.
///
/// # Safety
/// `at` is in the program's code, and nothing of it runs yet.
unsafe fn read_ours(at: usize, code: &[u8; 8], first: f32) -> Result<usize, larp_loader::DetourError> {
    let number = larp_loader::near_data(at, 4)?;
    // SAFETY: four bytes of ours, which nobody else has yet.
    unsafe { (number as *mut f32).write(first) };
    let mut new = *code;
    new[4..].copy_from_slice(&(number.wrapping_sub(at + code.len()) as i32).to_le_bytes());
    // SAFETY: by contract; the bytes are compared, and the instruction reads four bytes as before, near enough for it.
    unsafe { larp_loader::patch(at, code, &new) }?;
    Ok(number)
}

/// Installs the active finer texture streaming overrides (`SPEED` default ON; `SCALE` opt-in).
///
/// # Safety
/// The program of this build is mapped at `base` and nothing of it runs yet.
pub(super) unsafe fn install(base: usize) -> Result<(), String> {
    let want_speed = speed_enabled();
    let want_scale = scale_enabled();
    if !want_speed && !want_scale {
        tracing::info!("finer: texture streaming overrides disabled (speed=false scale=false)");
        return Ok(());
    }
    if crate::title::BUILD != super::image::BUILD {
        tracing::warn!("finer: skipped for an unsupported image");
        return Ok(());
    }
    if want_scale {
        if !super::image::matches(base, SCALE, &CODE) {
            tracing::warn!("finer: width scale skipped for an unsupported image");
        } else {
            // SAFETY: instruction bytes matched and nothing runs yet.
            let one = unsafe { read_ours(base + SCALE, &CODE, 1.0) }.map_err(|e| format!("finer texture streaming scale: {e}"))?;
            OURS.store(one, Release);
        }
    }
    let mut speed_active = false;
    if want_speed {
        if !super::image::matches(base, SPEED, &SPEED_CODE) {
            tracing::warn!("finer: driving-speed unlock skipped for an unsupported image");
        } else {
            // SAFETY: instruction bytes matched and nothing runs yet.
            unsafe { read_ours(base + SPEED, &SPEED_CODE, NOBODY_S) }.map_err(|e| format!("finer texture streaming speed: {e}"))?;
            speed_active = true;
        }
    }
    tracing::info!(
        "finer: texture streaming active (speed={speed_active} scale={} scale_max={:.2})",
        OURS.load(Relaxed) != 0,
        scale_max()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_defaults_on_and_scale_defaults_off() {
        assert!(parse_default_on(None));
        assert!(parse_default_on(Some("1")));
        assert!(!parse_default_on(Some("0")));
        assert!(!parse_default_on(Some("off")));
        assert!(!parse_default_off(None));
        assert!(!parse_default_off(Some("0")));
        assert!(parse_default_off(Some("1")));
        assert!(parse_default_off(Some("true")));
    }

    #[test]
    fn as_much_finer_as_the_screen_is_larger_and_never_more_than_a_level() {
        let near = |a: f32, b: f32| assert!((a - b).abs() < 1e-4, "{a} {b}");
        near(scale(2.0 / 3.0), 1.5);
        near(scale(0.5), 2.0);
        near(scale(1.0 / 3.0), MOST);
        // Wave D2.2: default LARP_FINER_SCALE_MAX clamps opt-in SCALE cleanly to 1.35x on 6 GB VRAM GPUs.
        near(parse_scale_max(None), DEFAULT_SCALE_MAX);
        near(parse_scale_max(Some("1.5")), 1.5);
        near(parse_scale_max(Some("5.0")), MOST);
        near(parse_scale_max(Some("0.5")), 1.0);
        near(parse_scale_max(Some("bad")), DEFAULT_SCALE_MAX);
        near(scale_with(2.0 / 3.0, DEFAULT_SCALE_MAX), DEFAULT_SCALE_MAX);
        near(scale_with(0.8, DEFAULT_SCALE_MAX), 1.25);
        for part in [1.0, 1.5, 0.0, f32::NAN] {
            assert_eq!(scale(part), 1.0, "{part}");
        }
    }

    /// The two instructions as they are in the program, somewhere of our own.
    #[test]
    fn an_instruction_reads_our_number() {
        for code in [CODE, SPEED_CODE] {
            let place = Box::leak(Box::new([0u64; 1]));
            place[0] = u64::from_le_bytes(code);
            let at = place.as_ptr() as usize;
            // SAFETY: eight bytes nobody runs.
            let number = unsafe { read_ours(at, &code, 28.0) }.unwrap();
            // SAFETY: the same, and the number that was made for them.
            let (now, value) = unsafe { ((at as *const [u8; 8]).read_volatile(), (number as *const f32).read_volatile()) };
            assert_eq!(now[..4], code[..4], "the same instruction");
            let away = i32::from_le_bytes(now[4..].try_into().unwrap());
            assert_eq!((at + 8).wrapping_add_signed(away as isize), number);
            assert_eq!((value, number % 4), (28.0, 0));
            // SAFETY: the same.
            assert!(unsafe { read_ours(at, &code, 1.0) }.is_err(), "it is another instruction now");
        }
    }
}
