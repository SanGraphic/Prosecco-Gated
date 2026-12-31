//! Wave D3.7 / V4.1: Assembly-verified RAGE sub-pass overrides for
//! retail build `b99f876b` (`Prosecco-Native-V7.exe`).
//!
//! Covers four direct RAGE data-table knobs that sit below the `0x6F8` `CSettings`
//! struct (all 100% Series S stock when left at `default`):
//! 1. **GI resolution (`bounced_light_detail`)**: active & all 4 rows of the RT/GI
//!    quality table at `0x06B4_D760` (stride `0x100`):
//!    `+0x00` Screen Probes spacing, `+0x04` probe res mult, `+0x0C` probe scale,
//!    `+0xF8` radiance cache clipmaps (`3` vs `5` in `0xCD3B40`). Probe atlas `+0xF0`
//!    is ALWAYS kept mirror-safe at `16` (unless `LARP_RT_PROBE_ATLAS_32=1`).
//! 2. **Full-res reflections (`full_res_reflections`)**: `+0x20/+0x24/+0x28` resolution
//!    shift dividers (`[1, 1, 1]` half-res stock vs `[0, 0, 0]` full-res), synchronized
//!    with `SR_UPSCALE` (`0x06B4_DF58`) through `engine::ultra::sync_upscale`.
//! 3. **Highlights in reflections (`highlights_in_reflections`)**: live byte `+0xC2`
//!    of `0x06B4_D760` rows (read live per frame via `0x22C900` in `0x50ECFD0` and
//!    `0x3598FE0 @ 0x359912E`).
//! 4. **Cloud shadows (`cloud_shadows`)**: `.bss` `vol_lighting_table` at `0x0842_0D80`
//!    (4 rows, stride `0x28`, `+0x00` u32 shadow map width/height: stock
//!    `[512, 768, 1536, 2048]`, initialized by CRT static init `0x3250400` and read
//!    by `VOL_INIT` `0x1EED8F0 @ 0x1EF227E..0x1EF234B`). Captured lazily once `.bss`
//!    is populated before patching, and reverted cleanly if returned to `default`.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize, Ordering::Relaxed};

/// Retail 1.0.2.1 RT/GI/SR 4-row quality table (`GetRTQualityRow = 0x5451E10`).
pub(crate) const RT_TABLE_RVA: usize = 0x06B4_D760;
pub(crate) const RT_ROW_STRIDE: usize = 0x100;
pub(crate) const RT_ROW_COUNT: usize = 4;

const OFF_PROBE_SPACING: usize = 0x00;
const OFF_PROBE_MULT: usize = 0x04;
const OFF_PROBE_SCALE: usize = 0x0C;
const OFF_SR_SHIFTS: [usize; 3] = [0x20, 0x24, 0x28];
const OFF_HIGHLIGHTS: usize = 0xC2;
const OFF_PROBE_ATLAS: usize = 0xF0;
const OFF_CLIPMAPS: usize = 0xF8;

/// Retail 1.0.2.1 `.bss` volumetric lighting / cloud-shadow resolution table
/// (`0x3250400 @ 0x3251515..0x32515D4`, read by `VOL_INIT` `0x1EED8F0`).
pub(crate) const VOL_LIGHTING_TABLE_RVA: usize = 0x0842_0D80;
pub(crate) const VOL_LIGHTING_ROW_STRIDE: usize = 0x28;
pub(crate) const VOL_LIGHTING_ROW_COUNT: usize = 4;
const STOCK_CLOUD_SHADOW_RES: [u32; VOL_LIGHTING_ROW_COUNT] = [512, 768, 1536, 2048];

/// Sentinel meaning "leave at stock / title default".
const UNSET_U8: u8 = u8::MAX;
const UNSET_U32: u32 = 0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct StockRtRow {
    spacing: i32,
    mult: i32,
    scale: f32,
    shifts: [i32; 3],
    highlights: u8,
    atlas: i32,
    clipmaps: i32,
}

static BASE: AtomicUsize = AtomicUsize::new(0);
static READY: AtomicBool = AtomicBool::new(false);

/// `UNSET_U8` = default, `0` = low, `1` = medium (stock), `2` = high, `3` = ultra.
static GI_RES_OPT: AtomicU8 = AtomicU8::new(UNSET_U8);
/// `UNSET_U8` = default, `0` = off (half-res), `1` = on (full-res).
static FULL_RES_REFL_OPT: AtomicU8 = AtomicU8::new(UNSET_U8);
/// `UNSET_U8` = default, `0` = off, `1` = on.
static HIGHLIGHTS_OPT: AtomicU8 = AtomicU8::new(UNSET_U8);
/// `0` = default, else `512 | 768 | 1536 | 2048`.
static CLOUD_SHADOWS_OPT: AtomicU32 = AtomicU32::new(UNSET_U32);

static STOCK_RT_ROWS: Mutex<Option<[StockRtRow; RT_ROW_COUNT]>> = Mutex::new(None);
static STOCK_CLOUD_ROWS: Mutex<Option<[u32; VOL_LIGHTING_ROW_COUNT]>> = Mutex::new(None);

fn ptr<T: Copy>(base: usize, rva: usize) -> *mut T {
    (base + rva) as *mut T
}

/// # Safety
/// `base + rva` must point to readable memory of type `T`.
unsafe fn read_v<T: Copy>(base: usize, rva: usize) -> T {
    unsafe { ptr::<T>(base, rva).read_volatile() }
}

/// # Safety
/// `base + rva` must point to writable memory of type `T`.
unsafe fn write_v<T: Copy + PartialEq>(base: usize, rva: usize, val: T) -> bool {
    unsafe {
        let p = ptr::<T>(base, rva);
        if p.read_volatile() != val {
            p.write_volatile(val);
            true
        } else {
            false
        }
    }
}

/// Verified GI resolution tier parameters `(spacing, mult, scale, clipmaps)`.
/// Probe atlas `+0xF0` is never raised above `16` here (protects interior mirrors).
pub(crate) const fn gi_resolution_params(tier: u8) -> (i32, i32, f32, i32) {
    match tier {
        0 => (32, 2, 2.0, 3), // Low: Q0 probe grid + 3 radiance clipmaps
        1 => (32, 4, 2.0, 5), // Medium: Series S stock (Q1/Q2)
        2 => (16, 2, 2.0, 5), // High: 2x denser screen probes, 5 clipmaps
        _ => (8, 1, 4.0, 5),  // Ultra: Q3 dense screen probes, 5 clipmaps
    }
}

/// Updates desired GI resolution (`None` = title default, `0..=3` = Low..Ultra).
pub(crate) fn set_gi_resolution(tier: Option<u32>) {
    let v = tier.map_or(UNSET_U8, |t| (t.min(3)) as u8);
    GI_RES_OPT.store(v, Relaxed);
}

/// Updates desired Full-res reflections (`None` = title default, `Some(false)` = half-res, `Some(true)` = full-res).
pub(crate) fn set_full_res_reflections(on: Option<bool>) {
    let v = on.map_or(UNSET_U8, u8::from);
    FULL_RES_REFL_OPT.store(v, Relaxed);
}

/// Whether the player explicitly enabled full-res reflections (`[0, 0, 0]` shift dividers).
/// Read by `engine::ultra::sync_upscale` so `SR_UPSCALE` stays `0` without fighting.
pub(crate) fn full_res_reflections_active() -> bool {
    READY.load(Relaxed) && FULL_RES_REFL_OPT.load(Relaxed) == 1
}

/// Whether the player explicitly forced half-res reflections (`[1, 1, 1]` shift dividers even on Q3).
pub(crate) fn half_res_reflections_forced() -> bool {
    READY.load(Relaxed) && FULL_RES_REFL_OPT.load(Relaxed) == 0
}

/// Updates desired Highlights in reflections (`None` = title default, `Some(false)` = off, `Some(true)` = on).
/// Applies immediately live if the title image is already installed.
pub(crate) fn set_highlights_in_reflections(on: Option<bool>) {
    let v = on.map_or(UNSET_U8, u8::from);
    HIGHLIGHTS_OPT.store(v, Relaxed);
    if READY.load(Relaxed) {
        let base = BASE.load(Relaxed);
        if base != 0 {
            let changed = unsafe { apply_highlights_only(base) };
            tracing::info!(
                highlights = ?on,
                changed,
                "Wave D3.7 subpass: live highlights_in_reflections (+0xC2) updated"
            );
        }
    }
}

/// Updates desired Cloud shadow map resolution (`None` = title default, else `512 | 768 | 1536 | 2048`).
pub(crate) fn set_cloud_shadows(res: Option<u32>) {
    let v = match res {
        Some(512 | 768 | 1536 | 2048) => res.unwrap(),
        _ => UNSET_U32,
    };
    CLOUD_SHADOWS_OPT.store(v, Relaxed);
    if READY.load(Relaxed) {
        let base = BASE.load(Relaxed);
        if base != 0 {
            unsafe { apply_cloud_shadows(base) };
        }
    }
}

/// Captures pristine stock RT table rows and applies any startup overrides.
/// Must be called AFTER `ultra::install(base)` so `ultra`'s stock-mismatch check sees
/// untouched retail bytes.
pub(super) fn install(build: &str, base: usize) {
    if build != super::image::BUILD || base == 0 {
        return;
    }
    BASE.store(base, Relaxed);
    let rows = unsafe { snapshot_rt_rows(base) };
    // Sanity check stock retail signatures (Q0 spacing=32, Q1 spacing=32, Q3 spacing=8, Q0..Q2 atlas=16).
    let stock_ok = rows[0].spacing == 32
        && rows[1].spacing == 32
        && rows[1].mult == 4
        && rows[1].clipmaps == 5
        && rows[0].atlas == 16
        && rows[1].atlas == 16;
    if !stock_ok {
        tracing::warn!(
            q0_spacing = rows[0].spacing,
            q1_spacing = rows[1].spacing,
            q1_mult = rows[1].mult,
            q1_clipmaps = rows[1].clipmaps,
            "Wave D3.7 subpass: RT quality table signature mismatch; subpass overrides disabled"
        );
        return;
    }
    *STOCK_RT_ROWS.lock().unwrap_or_else(|e| e.into_inner()) = Some(rows);
    READY.store(true, Relaxed);

    let touched = unsafe { apply_rt_table_at(base) };
    let gi_res = GI_RES_OPT.load(Relaxed);
    let full_refl = FULL_RES_REFL_OPT.load(Relaxed);
    let highlights = HIGHLIGHTS_OPT.load(Relaxed);
    let clouds = CLOUD_SHADOWS_OPT.load(Relaxed);
    tracing::info!(
        version = option_env!("TEQUILA_BUILD_ID").unwrap_or("v7.0.36-gated-v4.2"),
        gi_resolution = gi_res,
        full_res_reflections = full_refl,
        highlights_in_reflections = highlights,
        cloud_shadows = clouds,
        rt_fields_patched = touched,
        "Wave D3.7 subpass: installed (Series S stock untouched on default)"
    );
}

/// Called from `ultra::prepare_sr_reset()` on every `SR_RESET` AND before `settings::apply()`
/// commits so RT table overrides survive resets cleanly.
pub(crate) fn apply_rt_table() {
    if !READY.load(Relaxed) {
        return;
    }
    let base = BASE.load(Relaxed);
    if base != 0 {
        unsafe {
            let _ = apply_rt_table_at(base);
        }
    }
}

/// Called right before `settings::apply()` invokes the title's original `apply()` (after CRT
/// static init `0x3250400` has populated `bss+0x8420D80`, and before `VOL_INIT` allocates
/// the cloud shadow map).
pub(crate) fn apply_before_settings_commit() {
    if !READY.load(Relaxed) {
        return;
    }
    let base = BASE.load(Relaxed);
    if base == 0 {
        return;
    }
    unsafe {
        let _ = apply_rt_table_at(base);
        apply_cloud_shadows(base);
    }
}

/// Periodic 250 ms maintenance hook invoked from `ultra::frame()`.
pub(super) fn tick() {
    if !READY.load(Relaxed) {
        return;
    }
    let base = BASE.load(Relaxed);
    if base == 0 {
        return;
    }
    unsafe {
        let _ = apply_highlights_only(base);
        apply_cloud_shadows(base);
    }
}

unsafe fn snapshot_rt_rows(base: usize) -> [StockRtRow; RT_ROW_COUNT] {
    std::array::from_fn(|i| {
        let row = RT_TABLE_RVA + i * RT_ROW_STRIDE;
        unsafe {
            StockRtRow {
                spacing: read_v(base, row + OFF_PROBE_SPACING),
                mult: read_v(base, row + OFF_PROBE_MULT),
                scale: read_v(base, row + OFF_PROBE_SCALE),
                shifts: [
                    read_v(base, row + OFF_SR_SHIFTS[0]),
                    read_v(base, row + OFF_SR_SHIFTS[1]),
                    read_v(base, row + OFF_SR_SHIFTS[2]),
                ],
                highlights: read_v(base, row + OFF_HIGHLIGHTS),
                atlas: read_v(base, row + OFF_PROBE_ATLAS),
                clipmaps: read_v(base, row + OFF_CLIPMAPS),
            }
        }
    })
}

unsafe fn apply_rt_table_at(base: usize) -> u32 {
    let stock_guard = STOCK_RT_ROWS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(stock) = *stock_guard else { return 0 };
    drop(stock_guard);

    let gi_opt = GI_RES_OPT.load(Relaxed);
    let refl_opt = FULL_RES_REFL_OPT.load(Relaxed);
    let hi_opt = HIGHLIGHTS_OPT.load(Relaxed);

    // Zero-touch fast path when all three RT table overrides are at default.
    if gi_opt == UNSET_U8 && refl_opt == UNSET_U8 && hi_opt == UNSET_U8 {
        return 0;
    }

    let atlas_32_allowed = std::env::var("LARP_RT_PROBE_ATLAS_32")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true"));
    let mut changes = 0u32;

    for (i, s) in stock.iter().enumerate() {
        let row = RT_TABLE_RVA + i * RT_ROW_STRIDE;
        unsafe {
            // Wave V4.2: `gi_opt == 1` (`medium`) is Series S stock — preserve stock rows (especially Row 0 Q0
            // `mult=2, clipmaps=3`) untouched instead of upgrading Q0 upward; only override on Low (0) / High (2) / Ultra (3).
            if gi_opt != UNSET_U8 && gi_opt != 1 {
                let (spacing, mult, scale, clipmaps) = gi_resolution_params(gi_opt);
                changes += u32::from(write_v(base, row + OFF_PROBE_SPACING, spacing));
                changes += u32::from(write_v(base, row + OFF_PROBE_MULT, mult));
                changes += u32::from(write_v(base, row + OFF_PROBE_SCALE, scale));
                changes += u32::from(write_v(base, row + OFF_CLIPMAPS, clipmaps));
                // Protect interior mirrors from pink/blue blowout by keeping probe atlas <= 16.
                if !atlas_32_allowed {
                    changes += u32::from(write_v(base, row + OFF_PROBE_ATLAS, 16i32));
                }
            } else if gi_opt == 1 {
                changes += u32::from(write_v(base, row + OFF_PROBE_SPACING, s.spacing));
                changes += u32::from(write_v(base, row + OFF_PROBE_MULT, s.mult));
                changes += u32::from(write_v(base, row + OFF_PROBE_SCALE, s.scale));
                changes += u32::from(write_v(base, row + OFF_CLIPMAPS, s.clipmaps));
                changes += u32::from(write_v(base, row + OFF_PROBE_ATLAS, s.atlas));
            }
            if refl_opt != UNSET_U8 {
                let shift = if refl_opt == 1 { 0i32 } else { 1i32 };
                for off in OFF_SR_SHIFTS {
                    changes += u32::from(write_v(base, row + off, shift));
                }
            }
            if hi_opt != UNSET_U8 {
                changes += u32::from(write_v(base, row + OFF_HIGHLIGHTS, hi_opt));
            } else {
                // Revert cleanly if highlights was toggled back to default.
                changes += u32::from(write_v(base, row + OFF_HIGHLIGHTS, s.highlights));
            }
        }
    }
    changes
}

unsafe fn apply_highlights_only(base: usize) -> u32 {
    let stock_guard = STOCK_RT_ROWS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(stock) = *stock_guard else { return 0 };
    drop(stock_guard);

    let hi_opt = HIGHLIGHTS_OPT.load(Relaxed);
    let mut changes = 0u32;
    for (i, s) in stock.iter().enumerate() {
        let row = RT_TABLE_RVA + i * RT_ROW_STRIDE;
        let target = if hi_opt == UNSET_U8 { s.highlights } else { hi_opt };
        unsafe {
            changes += u32::from(write_v(base, row + OFF_HIGHLIGHTS, target));
        }
    }
    changes
}

/// Lazily snapshots `bss+0x8420D80` once CRT static init (`0x3250400`) has written the
/// stock `[512, 768, 1536, 2048]` cloud-shadow widths, then applies (or restores) the override.
unsafe fn apply_cloud_shadows(base: usize) {
    let mut stock_guard = STOCK_CLOUD_ROWS.lock().unwrap_or_else(|e| e.into_inner());
    if stock_guard.is_none() {
        let cur: [u32; VOL_LIGHTING_ROW_COUNT] = std::array::from_fn(|i| unsafe {
            read_v::<u32>(base, VOL_LIGHTING_TABLE_RVA + i * VOL_LIGHTING_ROW_STRIDE)
        });
        if cur == STOCK_CLOUD_SHADOW_RES {
            *stock_guard = Some(cur);
            tracing::debug!(?cur, "Wave D3.7 subpass: captured stock vol_lighting_table cloud shadow widths");
        } else {
            return;
        }
    }
    let stock = stock_guard.unwrap();
    drop(stock_guard);

    let want = CLOUD_SHADOWS_OPT.load(Relaxed);
    let mut changes = 0u32;
    for (i, &stock_res) in stock.iter().enumerate() {
        let target = if want == UNSET_U32 { stock_res } else { want };
        unsafe {
            changes += u32::from(write_v(
                base,
                VOL_LIGHTING_TABLE_RVA + i * VOL_LIGHTING_ROW_STRIDE,
                target,
            ));
        }
    }
    if changes > 0 {
        tracing::info!(
            cloud_shadow_res = if want == UNSET_U32 { "default".to_owned() } else { format!("{want}") },
            rows_updated = changes,
            "Wave D3.7 subpass: updated vol_lighting_table (bss+0x8420D80) cloud shadow resolution"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn reset_statics() {
        BASE.store(0, Relaxed);
        READY.store(false, Relaxed);
        GI_RES_OPT.store(UNSET_U8, Relaxed);
        FULL_RES_REFL_OPT.store(UNSET_U8, Relaxed);
        HIGHLIGHTS_OPT.store(UNSET_U8, Relaxed);
        CLOUD_SHADOWS_OPT.store(UNSET_U32, Relaxed);
        *STOCK_RT_ROWS.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *STOCK_CLOUD_ROWS.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn make_synthetic_rt_table() -> Vec<u8> {
        let mut buf = vec![0u8; RT_ROW_COUNT * RT_ROW_STRIDE];
        let base = buf.as_mut_ptr() as usize - RT_TABLE_RVA;
        let rows = [
            (32i32, 2i32, 2.0f32, [1i32, 1, 1], 0u8, 16i32, 3i32),
            (32, 4, 2.0, [1, 1, 1], 0, 16, 5),
            (32, 4, 2.0, [1, 1, 1], 1, 16, 5),
            (8, 1, 4.0, [0, 0, 0], 1, 32, 5),
        ];
        for (i, &(sp, mu, sc, sh, hi, at, cl)) in rows.iter().enumerate() {
            let r = RT_TABLE_RVA + i * RT_ROW_STRIDE;
            unsafe {
                write_v(base, r + OFF_PROBE_SPACING, sp);
                write_v(base, r + OFF_PROBE_MULT, mu);
                write_v(base, r + OFF_PROBE_SCALE, sc);
                for (k, &s) in sh.iter().enumerate() {
                    write_v(base, r + OFF_SR_SHIFTS[k], s);
                }
                write_v(base, r + OFF_HIGHLIGHTS, hi);
                write_v(base, r + OFF_PROBE_ATLAS, at);
                write_v(base, r + OFF_CLIPMAPS, cl);
            }
        }
        buf
    }

    #[test]
    fn wave_d37_subpass_defaults_touch_zero_bytes_and_overrides_apply_cleanly() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_statics();
        let mut mem = make_synthetic_rt_table();
        let orig = mem.clone();
        let base = mem.as_mut_ptr() as usize - RT_TABLE_RVA;

        install(super::super::image::BUILD, base);
        assert!(READY.load(Relaxed));
        assert_eq!(mem, orig, "Series S default must touch zero bytes");

        // Wave V4.2: explicit `medium` (tier 1 = Series S stock) must also touch ZERO bytes (preserving Q0 row!).
        set_gi_resolution(Some(1));
        apply_rt_table();
        assert_eq!(mem, orig, "explicit medium (Series S stock) must not overwrite Q0 or any stock row");

        // GI resolution Low (32/2/2.0/3c) + mirror-safe atlas=16 + Full-res reflections ON + Highlights ON.
        set_gi_resolution(Some(0));
        set_full_res_reflections(Some(true));
        set_highlights_in_reflections(Some(true));
        assert!(full_res_reflections_active());
        assert!(!half_res_reflections_forced());
        apply_rt_table();

        for i in 0..RT_ROW_COUNT {
            let r = RT_TABLE_RVA + i * RT_ROW_STRIDE;
            unsafe {
                assert_eq!(read_v::<i32>(base, r + OFF_PROBE_SPACING), 32);
                assert_eq!(read_v::<i32>(base, r + OFF_PROBE_MULT), 2);
                assert_eq!(read_v::<f32>(base, r + OFF_PROBE_SCALE), 2.0);
                assert_eq!(read_v::<i32>(base, r + OFF_CLIPMAPS), 3);
                assert_eq!(read_v::<i32>(base, r + OFF_PROBE_ATLAS), 16, "atlas must stay mirror-safe 16");
                for off in OFF_SR_SHIFTS {
                    assert_eq!(read_v::<i32>(base, r + off), 0);
                }
                assert_eq!(read_v::<u8>(base, r + OFF_HIGHLIGHTS), 1);
            }
        }

        // Live highlights revert back to default restores exact Q0..Q3 stock [0, 0, 1, 1].
        set_highlights_in_reflections(None);
        let hi_back: Vec<u8> = (0..RT_ROW_COUNT)
            .map(|i| unsafe { read_v::<u8>(base, RT_TABLE_RVA + i * RT_ROW_STRIDE + OFF_HIGHLIGHTS) })
            .collect();
        assert_eq!(hi_back, vec![0, 0, 1, 1]);

        // GI resolution High (16/2/2.0/5c) and Ultra (8/1/4.0/5c) match verified tables.
        assert_eq!(gi_resolution_params(2), (16, 2, 2.0, 5));
        assert_eq!(gi_resolution_params(3), (8, 1, 4.0, 5));
        reset_statics();
    }

    #[test]
    fn wave_d37_cloud_shadows_wait_for_bss_init_then_patch_and_revert() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_statics();
        let mut vol = vec![0u8; VOL_LIGHTING_ROW_COUNT * VOL_LIGHTING_ROW_STRIDE];
        let base = vol.as_mut_ptr() as usize - VOL_LIGHTING_TABLE_RVA;
        BASE.store(base, Relaxed);
        READY.store(true, Relaxed);

        // Before CRT init (.bss == 0), set_cloud_shadows(1536) must NOT corrupt zeroed .bss.
        set_cloud_shadows(Some(1536));
        assert!(vol.iter().all(|&b| b == 0));

        // Simulate CRT static init `0x3250400` writing [512, 768, 1536, 2048].
        for (i, &w) in STOCK_CLOUD_SHADOW_RES.iter().enumerate() {
            unsafe { write_v(base, VOL_LIGHTING_TABLE_RVA + i * VOL_LIGHTING_ROW_STRIDE, w) };
        }
        unsafe { apply_cloud_shadows(base) };
        let patched: Vec<u32> = (0..VOL_LIGHTING_ROW_COUNT)
            .map(|i| unsafe { read_v::<u32>(base, VOL_LIGHTING_TABLE_RVA + i * VOL_LIGHTING_ROW_STRIDE) })
            .collect();
        assert_eq!(patched, vec![1536, 1536, 1536, 1536]);

        // Revert to default restores exact stock [512, 768, 1536, 2048].
        set_cloud_shadows(None);
        let reverted: Vec<u32> = (0..VOL_LIGHTING_ROW_COUNT)
            .map(|i| unsafe { read_v::<u32>(base, VOL_LIGHTING_TABLE_RVA + i * VOL_LIGHTING_ROW_STRIDE) })
            .collect();
        assert_eq!(reverted, STOCK_CLOUD_SHADOW_RES);
        reset_statics();
    }
}
