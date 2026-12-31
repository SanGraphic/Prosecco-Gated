//! Wave D3.5-Capture / D3.6 Pre-Work: Live RAGE `0x6F8` `CSettings` struct,
//! `SettingsManager`, `parMember` reflection, and host hardware capture probe.
//!
//! Runs read-only, one-shot on boot `apply()` (plus lightweight byte diffs on
//! subsequent `apply()` calls) on a background thread so gameplay adds `0.0 ms`
//! frame-time overhead. Writes `<logs>/rage_cvar_capture.txt` and
//! `<logs>/rage_cvar_capture.json`.
//!
//! Opt-in diagnostic capture: `LARP_DUMP_RAGE_CVARS=1` (or `on`/`true`/`yes`) enables
//! capture; Wave V4.1 defaults this OFF so normal play pays strictly `0.00 ms` main-thread
//! work and `0 B` capture disk I/O on boot and every live F10 edit.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::fmt::Write as _;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use larp_game::settings::{BLOCK_SIZE, Kind, SETTINGS, Target, When, size_of};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO,
    IDXGIAdapter3, IDXGIFactory1,
};
use windows::core::Interface;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
    PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    PAGE_WRITECOPY, VirtualQuery,
};

const ENV_VAR: &str = "LARP_DUMP_RAGE_CVARS";
const MAX_DIFF_EVENTS: u32 = 64;

/// Retail 1.0.2.1 PE section RVA boundaries (verified against Prosecco-Native-V7.exe).
const TEXT_RVA_START: usize = 0x0000_1000;
const TEXT_RVA_END: usize = 0x05F4_1000;
const RDATA_RVA_START: usize = 0x05F4_1000;
const RDATA_RVA_END: usize = 0x067E_2000;
const DATA_RVA_START: usize = 0x067E_2000;
const DATA_RVA_END: usize = 0x0ABC_F000;

/// Exact `SettingsManager` listener linked-list offset reversed from `frame_settings_mgr_apply` (`0x1D70C40`)
/// and `notify_listeners` (`0x5BF9DA0`): 24-byte nodes `{ ctx: +0x00, callback: +0x08, next: +0x10 }`.
const LISTENER_LIST_OFFSET: usize = 0x2450;

/// Wave D3.7 Capture V2.1: Retail 1.0.2.1 live float tunable table (`0x501AD40`):
/// `*(const *const TunableEntry)(base + 0x09AA_53C0)` sorted by `u32 hash`,
/// entry count `*(const u16)(base + 0x09AA_53C8)`.
const TUNABLE_TABLE_PTR_RVA: usize = 0x09AA_53C0;
const TUNABLE_TABLE_COUNT_RVA: usize = 0x09AA_53C8;
const MAX_TUNABLE_ENTRIES: usize = 8192;

/// One 8-byte entry from the live RAGE float tunable table (`bss+0x9AA53C0`).
#[derive(Clone, Debug, PartialEq)]
struct TunableEntry {
    hash: u32,
    value: f32,
    name: Option<String>,
}

/// Direct subsystem applier RVAs invoked by `apply_system_settings (0x22434A0)` on retail 1.0.2.1.
const APPLY_SYSTEM_CALLEES: &[usize] = &[
    0x2243_4A0, 0x554D_7D0, 0x5EA7_450, 0x5A7C_3D0, 0x2478_130, 0x0D8C_3A0,
    0x5A38_690, 0x5C92_E70, 0x58AA_CB0, 0x58DD_9D0, 0x5EB7_7A0, 0x2481_E80,
    0x2241_FD0, 0x599C_810, 0x5EDE_BC0, 0x5A82_130, 0x21F9_650, 0x5ED7_BA0,
    0x5ED7_BB0, 0x5EBB_980, 0x58CB_810, 0x5EB7_870, 0x5EB7_8D0, 0x5EBB_990,
    0x5EEF_340, 0x58A5_900, 0x2607_A00, 0x5AD0_9F0, 0x5ED8_050, 0x3289_530,
    0x59D8_FC0, 0x5EDE_B90,
];

/// Verified `.text` reader sites for key `CSettings` fields (`manager + 0x848 + field_off`) used to
/// locate per-pass quality lookup tables (sun shadow res 1280/1536/2048/4096, GI resolution/update rate,
/// cloud shadows, reflections, glitter/club lamps, glass blur, reflected textures, wake distance, denoiser, pop variety).
const CSETTINGS_READER_SITES: &[(&str, usize)] = &[
    ("dir_shadow_0x4a0", 0x0161_07F),
    ("dir_shadow_0x4a0", 0x04AA_5A4),
    ("dir_shadow_0x4a0", 0x0523_ADB),
    ("dir_shadow_0x4a0", 0x0765_19C),
    ("dir_shadow_0x4a0", 0x0E0C_FF3),
    ("gi_0x4a8", 0x0155_B39),
    ("gi_0x4a8", 0x04AA_5AB),
    ("gi_0x4a8", 0x0523_AE4),
    ("gi_0x4a8", 0x0C9F_562),
    ("reflection_0x4c4", 0x04FB_0C8),
    ("reflection_0x4c4", 0x08EF_3C6),
    ("reflection_0x4c4", 0x0CF4_DC4),
    ("reflection_0x4c4", 0x0F97_CDB),
    ("reflection_0x4c4", 0x112B_4BD),
    ("reflection_0x4c4", 0x1256_FDA),
    ("reflection_0x4c4", 0x13E8_902),
    ("volumetrics_0x4d8", 0x04AA_7CF),
    ("volumetrics_0x4d8", 0x0610_AE0),
    ("volumetrics_0x4d8", 0x06FB_E7D),
    ("volumetrics_0x4d8", 0x07B8_B3D),
    ("volumetrics_0x4d8", 0x08DC_CB9),
    ("water_0x4dc", 0x00B2_4C7),
    ("water_0x4dc", 0x04AA_611),
    ("water_0x4dc", 0x04AA_F8A),
    ("bvh_0x4fc", 0x003E_1B8),
    ("bvh_0x4fc", 0x0492_087),
    ("bvh_0x4fc", 0x068F_805),
    ("bvh_0x4fc", 0x0CD2_D21),
    ("ssro_0x5b8", 0x022D_17C),
    ("ssro_0x5b8", 0x07B8_BA6),
    ("ssro_0x5b8", 0x0F99_0CB),
    ("ssro_0x5b8", 0x160B_266),
    ("ped_pop_0x6d0", 0x0070_56E),
    ("ped_pop_0x6d0", 0x0143_DA4),
    ("ped_pop_0x6d0", 0x04FC_A5A),
    ("ped_pop_0x6d0", 0x055B_05A),
];

/// One entry from `SETTINGS` captured alongside its live runtime state.
#[derive(Clone, Debug)]
pub(super) struct CatalogRow {
    pub(super) key: &'static str,
    pub(super) label: &'static str,
    pub(super) target: Target,
    pub(super) when: When,
    pub(super) env: Option<&'static str>,
    pub(super) at_launch: bool,
    pub(super) own: Option<String>,
    pub(super) running: Option<String>,
    pub(super) env_active: bool,
    pub(super) choices: Vec<&'static str>,
}

struct CaptureState {
    out_txt: PathBuf,
    mirror_txt: Option<PathBuf>,
    first_before: [u8; BLOCK_SIZE],
    last_after: [u8; BLOCK_SIZE],
    watched_globals: Vec<usize>,
    last_globals: BTreeMap<usize, u32>,
}

/// Captured live `SettingsManager` listener node from `manager + 0x2450`.
#[derive(Clone, Debug)]
struct ListenerEntry {
    index: usize,
    ctx_addr: usize,
    ctx_rva: Option<usize>,
    ctx_vtable_rva: Option<usize>,
    callback_rva: usize,
    csettings_offsets: Vec<usize>,
    data_globals: Vec<usize>,
    rdata_tables: Vec<usize>,
}

/// Captured live subsystem applier or reader site analysis.
#[derive(Clone, Debug)]
struct CodeSiteEntry {
    tag: String,
    rva: usize,
    csettings_offsets: Vec<usize>,
    data_globals: Vec<usize>,
    rdata_tables: Vec<usize>,
}

/// Live pre-`original()` snapshot passed into `finish_post_apply()`.
pub(super) struct PreApplySnapshot {
    listeners: Vec<ListenerEntry>,
    appliers: Vec<CodeSiteEntry>,
    readers: Vec<CodeSiteEntry>,
    watched_globals: Vec<usize>,
    pre_values: BTreeMap<usize, u32>,
    rdata_tables: BTreeMap<usize, Vec<u32>>,
}

static ENABLED: OnceLock<bool> = OnceLock::new();
static CAPTURED: Mutex<Option<CaptureState>> = Mutex::new(None);
static APPLY_SEQ: AtomicU32 = AtomicU32::new(0);

/// Whether live RAGE cvar/struct capture is enabled (Wave V4.1 opt-in OFF by default; `1`/`on`/`true`/`yes` enables).
pub(super) fn enabled() -> bool {
    *ENABLED.get_or_init(|| parse_enabled(std::env::var(ENV_VAR).ok().as_deref()))
}

fn parse_enabled(val: Option<&str>) -> bool {
    val.is_some_and(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
}

/// Resolves the output directory for `rage_cvar_capture.{txt,json}`:
/// prefers the directory of `LARP_LOG_FILE`, else `<settings_dir>/logs` if present, else `<settings_dir>`.
fn resolve_output_dir(settings_path: &Path) -> PathBuf {
    if let Some(log_file) = std::env::var_os("LARP_LOG_FILE").filter(|v| !v.is_empty())
        && let Some(parent) = PathBuf::from(log_file).parent()
        && !parent.as_os_str().is_empty()
    {
        return parent.to_path_buf();
    }
    if let Some(parent) = settings_path.parent()
        && !parent.as_os_str().is_empty()
    {
        let logs = parent.join("logs");
        if logs.is_dir() {
            return logs;
        }
        return parent.to_path_buf();
    }
    PathBuf::from(".")
}

/// Known byte ownership map across `0x000..BLOCK_SIZE` (`0x6F8`).
fn known_offset_map() -> BTreeMap<usize, (&'static str, &'static str, usize)> {
    let mut map = BTreeMap::new();
    for s in SETTINGS {
        match s.target {
            Target::Field { at, kind } => {
                let (kname, sz) = match kind {
                    Kind::Bool => ("Bool", 1),
                    Kind::U32 => ("U32", 4),
                    Kind::I32 => ("I32", 4),
                    Kind::F32 => ("F32", 4),
                };
                map.insert(at, (s.key, kname, sz));
            }
            Target::OutputSize { width_at, height_at } => {
                map.insert(width_at, ("resolution.width", "U32", 4));
                map.insert(height_at, ("resolution.height", "U32", 4));
            }
            _ => {}
        }
    }
    // Hardcoded UI plane offsets in settings/mod.rs::interface()
    map.entry(0x638).or_insert(("(interface.own)", "Bool", 1));
    map.entry(0x63C).or_insert(("(interface.width)", "U32", 4));
    map.entry(0x640).or_insert(("(interface.height)", "U32", 4));
    map
}

fn covered_bytes(map: &BTreeMap<usize, (&'static str, &'static str, usize)>) -> [Option<&'static str>; BLOCK_SIZE] {
    let mut cov = [None; BLOCK_SIZE];
    for (&off, &(key, _, sz)) in map {
        for b in off..off.saturating_add(sz).min(BLOCK_SIZE) {
            cov[b] = Some(key);
        }
    }
    cov
}

/// Rockstar RAGE JOAAT-32 (case-folded lowercase ASCII).
pub(super) fn joaat32(name: &str) -> u32 {
    let mut h: u32 = 0;
    for &b in name.as_bytes() {
        h = h.wrapping_add(u32::from(b.to_ascii_lowercase()));
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h = h.wrapping_add(h << 15);
    h
}

fn rage_hash_dictionary() -> BTreeMap<u32, String> {
    const NAMES: &[&str] = &[
        // Known 0x6F8 settings (camelCase)
        "desiredFps", "directionalShadowQuality", "globalIlluminationQuality",
        "graphicsQualityPreset", "lightingQuality", "localShadowQuality",
        "mirrorQuality", "particleQuality", "reflectionQuality",
        "subsurfaceScatterQuality", "tessellation", "textureQuality",
        "volumetricsQuality", "waterQuality", "asyncComputeEnabled",
        "alphaTransmission", "bvhQuality", "damageModelsEnabled",
        "decalQuality", "decorationResolutionShift", "deepsurfaceQuality",
        "directionalScreenSpaceShadowQuality", "furDisplayQuality", "grassLod",
        "hairGpuMemoryBudget", "hairSimulationQuality", "lodScale",
        "texLodScaleGlobal", "texLodScaleMatHigh", "texLodScaleMatMed",
        "texLodScaleMatLow", "texLodScaleBuildings", "texLodScaleObjects",
        "texLodScaleHd", "texLodScaleOrphanHd", "texLodScaleLod",
        "texLodScaleSlod1", "texLodScaleSlod2", "texLodScaleSlod3",
        "texLodScaleSlod4", "smallCullThreshold", "maxTexUpgradesPerFrame",
        "textureStreamingQuality", "lensFlaresScreenResDivExponent",
        "pedMaxTextureQuality", "pedPropMaxTextureQuality", "pomQuality",
        "rtDirectionalShadows", "rtLocalShadows", "rtLodLightShadows",
        "rtDynamicShadows", "shadowAlphaShadowQuality", "shadowAlphaTintedShadows",
        "shadowGrassShadows", "shadowLongShadows", "shadowParticleShadows",
        "shadowSoftShadows", "sharpenIntensity", "ssroSampleCount",
        "transferQueuesEnabled", "treeQuality", "treeTessellationEnabled",
        "imposterQuality", "vehicleLodBias", "vehicleMaxTextureQuality",
        "vehicleHdCount", "volumetricsLightingQuality",
        "volumetricsRaymarchResolutionUnclamped", "waterLightingQuality",
        "waterReflectionResX", "waterReflectionResY", "waterReflectionSsr",
        "waterSimulationQuality", "waterSurfaceWaveSimQuality",
        "waterTessellationQuality", "weaponMaxTextureQuality",
        "worldHeightShadowQuality", "mapMsaa", "vrsEnabled",
        "timecycleQuality", "manualMipBias", "scalingMode", "taa",
        "motionBlur", "motionBlurLimit", "motionBlurScale", "gamma",
        "vSync", "syncInterval", "screenWidth", "screenHeight",
        // Missing Bucket B & Partial candidates
        "bouncedLightDetail", "bounced_light_detail", "giResolution", "giQuality",
        "giUpdateRate", "rtGiUpdateRate", "rtGiQuality", "rtGiResolution",
        "ambientLighting", "ambientOcclusion", "ambientQuality", "ssaoQuality",
        "cloudShadows", "cloudShadowQuality", "cloudQuality", "volumetricFogQuality",
        "contactShadows", "contactShadowQuality", "screenSpaceShadows",
        "particleLighting", "particleLightingQuality", "glitterQuality",
        "glitterUnderLamps", "lampRange", "clubLampRange", "interiorLightRange",
        "fullResReflections", "halfResReflections", "reflectionResolution",
        "reflectionHighlights", "highlightsInReflections", "rtReflectionQuality",
        "rtReflections", "rtDenoiserQuality", "denoiserQuality", "rtBvhRange",
        "bvhRange", "glassQuality", "glassBlur", "glassRefraction",
        "refractionQuality", "hairQuality", "impactMarkDistance", "decalDistance",
        "terrainTextureQuality", "terrainQuality", "reflectedTextureDetail",
        "reflectionTextureDetail", "wakeDistance", "waterWakeDistance",
        "waterRipples", "snowTracks", "mudTracks", "populationVariety",
        "pedVariety", "vehicleVariety", "extendedDrawDistance",
        "extendedShadowDistance", "shadowDistance", "shadowResolution",
        "sunShadowResolution", "highResShadows", "highResolutionShadows",
        "lensDistortion", "filmGrain", "chromaticAberration", "depthOfField",
        "dofQuality", "anisotropicFiltering", "maxAnisotropy", "fov", "fieldOfView",
        "consolePreset", "preset", "CSettings", "CGraphicsSettings",
        "CAdvancedGraphicsSettings", "CVideoSettings",
        // Wave D3.7 Capture V2.1: Tunable candidates for club lamps, glints, pop variety & reflected textures
        "clubLightRange", "clubLampRange", "clubLightDistance", "clubLightRadius",
        "clubLightFadeDistance", "interiorLightRange", "interiorLightFadeDistance",
        "localLightRange", "localLightDistance", "localLightFadeDistance",
        "pointLightRange", "spotLightRange", "lightRangeScale", "lightFadeScale",
        "lightFadeDistance", "maxClubLights", "maxInteriorLights", "nightclubLightRange",
        "glintIntensity", "glintQuality", "glintScale", "glintDistance", "glintRange",
        "glintsEnabled", "globalGlints", "tiledLightingGlobalGlints", "specularGlints",
        "microSpecular", "asphaltGlint", "roadGlint", "glitterDistance", "glitterIntensity",
        "glitterScale", "glitterStrength", "lampGlitter", "streetLampGlitter",
        "maxPedModels", "maxVehicleModels", "pedBudget", "vehicleBudget",
        "pedMemoryBudget", "vehicleMemoryBudget", "ambientPedVariety", "ambientVehicleVariety",
        "pedVarietyMultiplier", "vehicleVarietyMultiplier", "populationVarietyScale",
        "reflectionMipBias", "reflectionTextureMipBias", "rtTextureMipBias", "rtAlbedoMipBias",
        "bouncedLightDetail", "giProbeSpacing", "giUpdateRate", "cloudShadowResolution",
    ];
    let mut dict = BTreeMap::new();
    for &n in NAMES {
        dict.entry(joaat32(n)).or_insert_with(|| n.to_owned());
        let prefixed = format!("m_{n}");
        dict.entry(joaat32(&prefixed)).or_insert(prefixed);
    }
    dict
}

/// Safely reads `len` bytes from `addr` ONLY if `VirtualQuery` confirms the entire
/// `[addr, addr + len)` range lies inside committed, readable, non-guard memory.
fn safe_read_bytes(addr: usize, len: usize) -> Option<Vec<u8>> {
    if addr < 0x10000 || len == 0 {
        return None;
    }
    let end = addr.checked_add(len)?;
    let mut cur = addr;
    while cur < end {
        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: `VirtualQuery` only inspects page metadata; never dereferences `cur`.
        let got = unsafe { VirtualQuery(cur as *const c_void, &mut mbi, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) };
        if got == 0 || mbi.State != MEM_COMMIT {
            return None;
        }
        let prot = mbi.Protect;
        if (prot & (PAGE_GUARD | PAGE_NOACCESS)) != 0 {
            return None;
        }
        let readable = matches!(
            prot & 0xFF,
            PAGE_READONLY
                | PAGE_READWRITE
                | PAGE_WRITECOPY
                | PAGE_EXECUTE_READ
                | PAGE_EXECUTE_READWRITE
                | PAGE_EXECUTE_WRITECOPY
        );
        if !readable {
            return None;
        }
        let reg_end = (mbi.BaseAddress as usize).checked_add(mbi.RegionSize)?;
        if reg_end <= cur {
            return None;
        }
        cur = reg_end;
    }
    let mut out = vec![0u8; len];
    // SAFETY: `VirtualQuery` verified the full range `[addr, addr + len)` is committed and readable.
    unsafe { std::ptr::copy_nonoverlapping(addr as *const u8, out.as_mut_ptr(), len) };
    Some(out)
}

#[derive(Clone, Debug)]
struct ManagerSibling {
    offset_in_manager: usize,
    diffs_vs_current: Vec<(usize, u32, u32)>,
}

/// Safe single `u16` read via `VirtualQuery`.
fn safe_read_u16(addr: usize) -> Option<u16> {
    let b = safe_read_bytes(addr, 2)?;
    Some(u16::from_le_bytes(b.try_into().ok()?))
}

/// Safe single `u32` read via `VirtualQuery`.
fn safe_read_u32(addr: usize) -> Option<u32> {
    let b = safe_read_bytes(addr, 4)?;
    Some(u32::from_le_bytes(b.try_into().ok()?))
}

/// Parses raw 8-byte `{ hash: u32, value: f32 }` tunable table entries and resolves known JOAAT names.
fn parse_tunable_entries(bytes: &[u8], dict: &BTreeMap<u32, String>) -> Vec<TunableEntry> {
    let mut out = Vec::with_capacity(bytes.len() / 8);
    for chunk in bytes.chunks_exact(8) {
        let hash = u32::from_le_bytes(chunk[0..4].try_into().unwrap());
        let value = f32::from_bits(u32::from_le_bytes(chunk[4..8].try_into().unwrap()));
        out.push(TunableEntry { hash, value, name: dict.get(&hash).cloned() });
    }
    out
}

/// Safely reads the live sorted RAGE float tunable table at `base + 0x09AA_53C0` (`u16` count at `+0x09AA_53C8`).
fn capture_tunable_table(base: usize, dict: &BTreeMap<u32, String>) -> (usize, u16, Vec<TunableEntry>) {
    if base == 0 {
        return (0, 0, Vec::new());
    }
    let ptr = safe_read_usize(base + TUNABLE_TABLE_PTR_RVA).unwrap_or(0);
    let count = safe_read_u16(base + TUNABLE_TABLE_COUNT_RVA).unwrap_or(0);
    if ptr < 0x10000 || count == 0 {
        return (ptr, count, Vec::new());
    }
    let n = usize::from(count).min(MAX_TUNABLE_ENTRIES);
    let Some(raw) = safe_read_bytes(ptr, n * 8) else {
        return (ptr, count, Vec::new());
    };
    (ptr, count, parse_tunable_entries(&raw, dict))
}

/// Captures Section 14 live snapshot of the RT/GI/SR 4-row table (`0x06B4_D760`),
/// live RT/GI/SR globals, `vol_lighting_table` (`bss+0x0842_0D80`), and club/glint lighting globals.
fn capture_subpass_and_lighting_snapshot(base: usize) -> Vec<String> {
    let mut lines = Vec::new();
    if base == 0 {
        lines.push("  (base == 0; skipped)".into());
        return lines;
    }

    // 1. RT/GI/SR 4-row quality table (0x06B4_D760, stride 0x100)
    lines.push("  [RT/GI/SR Quality Table @ +0x06B4_D760 (Q0..Q3)]".into());
    for q in 0..4usize {
        let row = 0x06B4_D760 + q * 0x100;
        let sp = safe_read_u32(base + row).unwrap_or(0) as i32;
        let mult = safe_read_u32(base + row + 0x04).unwrap_or(0) as i32;
        let scale = f32::from_bits(safe_read_u32(base + row + 0x0C).unwrap_or(0));
        let sh0 = safe_read_u32(base + row + 0x20).unwrap_or(0) as i32;
        let sh1 = safe_read_u32(base + row + 0x24).unwrap_or(0) as i32;
        let sh2 = safe_read_u32(base + row + 0x28).unwrap_or(0) as i32;
        let cap1 = safe_read_u32(base + row + 0x2C).unwrap_or(0) as i32;
        let cap2 = safe_read_u32(base + row + 0x30).unwrap_or(0) as i32;
        let spat = safe_read_u32(base + row + 0x38).unwrap_or(0) as i32;
        let ssr = safe_read_u32(base + row + 0x40).unwrap_or(0) as i32;
        let hi = safe_read_bytes(base + row + 0xC2, 1).map_or(0, |b| b[0]);
        let atlas = safe_read_u32(base + row + 0xF0).unwrap_or(0) as i32;
        let clips = safe_read_u32(base + row + 0xF8).unwrap_or(0) as i32;
        lines.push(format!(
            "    Q{q} (+{row:#09x}): probes=({sp},{mult},{scale:.2}f) shifts=[{sh0},{sh1},{sh2}] caps=[{cap1},{cap2},{spat}] ssr={ssr} highlights={hi} atlas={atlas} clipmaps={clips}"
        ));
    }

    // 2. Live RT/GI/SR runtime globals
    lines.push("  [Live RT/GI/SR Globals]".into());
    let gi_tier = safe_read_u32(base + 0x06B4_DEF4).unwrap_or(0) as i32;
    let probe_clamp = safe_read_u32(base + 0x06B4_DC88).unwrap_or(0) as i32;
    let gi_iters = safe_read_u32(base + 0x06B4_DE20).unwrap_or(0) as i32;
    let gi_batch = safe_read_u32(base + 0x06B4_DE24).unwrap_or(0);
    let gi_rad_budget = safe_read_u32(base + 0x06B4_DD98).unwrap_or(0);
    let sr_upscale = safe_read_bytes(base + 0x06B4_DF58, 1).map_or(0, |b| b[0]);
    let sr_denoise = safe_read_bytes(base + 0x06B4_DF28, 1).map_or(0, |b| b[0]);
    let sr_spatial = safe_read_u32(base + 0x06B4_E030).unwrap_or(0) as i32;
    let sr_cap1 = safe_read_u32(base + 0x06B4_DF18).unwrap_or(0) as i32;
    let sr_cap2 = safe_read_u32(base + 0x06B4_DF1C).unwrap_or(0) as i32;
    let sr_ramp = f32::from_bits(safe_read_u32(base + 0x06B4_DF48).unwrap_or(0));
    let sr_min_blend = f32::from_bits(safe_read_u32(base + 0x06B4_DF40).unwrap_or(0));
    lines.push(format!(
        "    GI: tier={gi_tier} probe_clamp={probe_clamp} iters={gi_iters} batch={gi_batch} rad_budget={gi_rad_budget}"
    ));
    lines.push(format!(
        "    SR: upscale={sr_upscale} denoise={sr_denoise} spatial={sr_spatial} caps=[{sr_cap1},{sr_cap2}] ramp={sr_ramp:.3} min_blend={sr_min_blend:.4}"
    ));

    // 3. vol_lighting_table (bss+0x0842_0D80, 4 rows, stride 0x28)
    lines.push("  [vol_lighting_table @ bss+0x0842_0D80 (cloud shadows +0x00)]".into());
    for q in 0..4usize {
        let row = 0x0842_0D80 + q * 0x28;
        let w0 = safe_read_u32(base + row).unwrap_or(0);
        let w1 = safe_read_u32(base + row + 4).unwrap_or(0);
        let w2 = safe_read_u32(base + row + 8).unwrap_or(0);
        let w3 = safe_read_u32(base + row + 12).unwrap_or(0);
        lines.push(format!("    Tier{q} (+{row:#09x}): [{w0}, {w1}, {w2}, {w3}]"));
    }

    // 4. Club lighting / tiled glints / 0x57849f0 candidate lighting windows
    lines.push("  [Lighting / Glints / Club Lamp Candidate Windows]".into());
    for (label, start_rva, dwords) in [
        ("lighting_0x8fcfbf8", 0x08FC_FBF8usize, 8usize),
        ("lighting_0x6ba7c84", 0x06BA_7C84usize, 19usize),
        ("amb_table_0x87674b0", 0x0876_74B0usize, 16usize),
        ("light_tier_0x6ade5b8", 0x06AD_E5B8usize, 4usize),
        ("rt_0x6b4d720", 0x06B4_D720usize, 6usize),
        ("glints_ptrs_0x8d41dc0", 0x08D4_1DC0usize, 12usize),
        ("glints_flags_0x8d41ea0", 0x08D4_1EA0usize, 4usize),
        ("glints_bss_0x8769bd0", 0x0876_9BD0usize, 6usize),
    ] {
        let mut vals = Vec::with_capacity(dwords);
        for k in 0..dwords {
            let rva = start_rva + k * 4;
            let u = safe_read_u32(base + rva).unwrap_or(0);
            let f = f32::from_bits(u);
            if u != 0 && f.is_finite() && f.abs() >= 1e-4 && f.abs() <= 1e6 {
                vals.push(format!("+{:#x}={u:#x}({f:.3})", k * 4));
            } else {
                vals.push(format!("+{:#x}={u:#x}", k * 4));
            }
        }
        lines.push(format!("    {label:24} (+{start_rva:#09x}): {}", vals.join(" ")));
    }
    lines
}

fn format_tunables_txt(header: &str, ptr: usize, count: u16, entries: &[TunableEntry]) -> String {
    let mut out = String::with_capacity(entries.len() * 48 + 256);
    let named_cnt = entries.iter().filter(|e| e.name.is_some()).count();
    let _ = writeln!(
        out,
        "\n=== {header} (ptr={ptr:#x}, count={count}, captured={}, named={named_cnt}) ===",
        entries.len()
    );
    if entries.is_empty() {
        let _ = writeln!(out, "  (table empty at capture instant; deferred post-load capture armed)");
        return out;
    }
    for (idx, e) in entries.iter().enumerate() {
        let name = e.name.as_deref().unwrap_or("-");
        let bits = e.value.to_bits();
        let f_str = if e.value.is_finite() { format!("{:.6}", e.value) } else { format!("bits:{bits:#010x}") };
        let _ = writeln!(out, "  [{idx:4}] hash={:#010x} f32={f_str:>14} bits={bits:#010x} name={name}", e.hash);
    }
    out
}

fn format_tunables_json(ptr: usize, count: u16, entries: &[TunableEntry]) -> String {
    let mut json = String::with_capacity(entries.len() * 64 + 128);
    let _ = writeln!(json, "{{");
    let _ = writeln!(json, "  \"table_ptr\": \"{ptr:#x}\",");
    let _ = writeln!(json, "  \"table_count\": {count},");
    let _ = writeln!(json, "  \"captured_count\": {},", entries.len());
    let _ = writeln!(json, "  \"entries\": [");
    for (idx, e) in entries.iter().enumerate() {
        let comma = if idx + 1 < entries.len() { "," } else { "" };
        let f_json = if e.value.is_finite() { format!("{:.6}", e.value) } else { "null".into() };
        let name_j = e.name.as_deref().map_or_else(|| "null".into(), json_escape);
        let _ = writeln!(
            json,
            "    {{\"hash\": \"{:#010x}\", \"hash_u32\": {}, \"f32\": {f_json}, \"bits\": {}, \"name\": {name_j}}}{comma}",
            e.hash,
            e.hash,
            e.value.to_bits()
        );
    }
    let _ = writeln!(json, "  ]");
    let _ = writeln!(json, "}}");
    json
}

/// Safe single `usize` read via `VirtualQuery`.
fn safe_read_usize(addr: usize) -> Option<usize> {
    let b = safe_read_bytes(addr, 8)?;
    Some(u64::from_le_bytes(b.try_into().ok()?) as usize)
}

/// Rockstar RAGE `0x9E` XOR string decoder (`plain[i] = enc[i] ^ (((i + 1) * 0x9E) & 0xFF)`).
pub(super) fn decode_0x9e(enc: &[u8]) -> String {
    let mut out = Vec::with_capacity(enc.len().min(96));
    for (i, &b) in enc.iter().take(96).enumerate() {
        let key = ((i + 1).wrapping_mul(0x9E) & 0xFF) as u8;
        let ch = b ^ key;
        if ch == 0 {
            break;
        }
        if (0x20..=0x7E).contains(&ch) {
            out.push(ch);
        } else {
            return String::new();
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

/// Scans x86-64 code bytes starting at `code_rva` for RIP-relative targets (`[rip + disp32]`)
/// pointing into `.data`/`.bss` (`DATA_RVA_START..DATA_RVA_END`) or `.rdata` (`RDATA_RVA_START..RDATA_RVA_END`),
/// plus immediate 32-bit offsets matching `CSettings` fields (`0x450..0x6F8` or `0x000..0x2A8`).
fn scan_code_references(code: &[u8], code_rva: usize) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
    let mut data_globals = BTreeSet::new();
    let mut rdata_tables = BTreeSet::new();
    let mut csettings_offs = BTreeSet::new();

    if code.len() < 7 {
        return (Vec::new(), Vec::new(), Vec::new());
    }
    for i in 0..code.len() - 6 {
        let b0 = code[i];
        let b1 = code[i + 1];
        let b2 = code[i + 2];
        // Common 7-byte RIP-relative encodings: REX(40..4F) + op(8B/89/8D/8A/88/3B/39/0F/C7/80/83) + ModRM(mod=00, rm=101 -> (m & 0xC7) == 0x05)
        let is_rex_rip = (b0 & 0xF0) == 0x40
            && matches!(b1, 0x8B | 0x89 | 0x8D | 0x8A | 0x88 | 0x3B | 0x39 | 0x03 | 0x2B | 0x63)
            && (b2 & 0xC7) == 0x05;
        // SSE/AVX scalar float RIP-relative: F3/F2 0F 10/11 ModRM(rm=101) or C5 F8/FA/FB 10/11 ModRM(rm=101)
        let is_fp_rip = (matches!(b0, 0xF2 | 0xF3) && b1 == 0x0F && matches!(b2, 0x10 | 0x11 | 0x2E | 0x2F | 0x58..=0x5F) && i + 7 < code.len() && (code[i + 3] & 0xC7) == 0x05)
            || (b0 == 0xC5 && matches!(b2, 0x10 | 0x11 | 0x2E | 0x2F | 0x58..=0x5F) && i + 7 < code.len() && (code[i + 3] & 0xC7) == 0x05);
        // Non-REX 6-byte RIP-relative: 8B/89/8A/88/3B/39 + ModRM(rm=101)
        let is_plain_rip = !is_rex_rip
            && matches!(b0, 0x8B | 0x89 | 0x8A | 0x88 | 0x3B | 0x39)
            && (b1 & 0xC7) == 0x05
            && (i == 0 || (code[i - 1] & 0xF0) != 0x40);

        let target_rva = if is_rex_rip {
            let disp = i32::from_le_bytes(code[i + 3..i + 7].try_into().unwrap()) as isize;
            (code_rva + i + 7).checked_add_signed(disp)
        } else if is_fp_rip {
            let disp = i32::from_le_bytes(code[i + 4..i + 8].try_into().unwrap()) as isize;
            (code_rva + i + 8).checked_add_signed(disp)
        } else if is_plain_rip {
            let disp = i32::from_le_bytes(code[i + 2..i + 6].try_into().unwrap()) as isize;
            (code_rva + i + 6).checked_add_signed(disp)
        } else {
            None
        };

        if let Some(t) = target_rva {
            if (DATA_RVA_START..DATA_RVA_END).contains(&t) {
                data_globals.insert(t);
            } else if (RDATA_RVA_START..RDATA_RVA_END).contains(&t) {
                rdata_tables.insert(t);
            }
        }

        // Detect `[reg + disp32]` referencing `CSettings` fields (`0x450..0x6F8`) or `manager + 0x848 + field` (`0xC98..0xF40`)
        if matches!(b0, 0x8B | 0x89 | 0x8A | 0x88 | 0x80 | 0x83 | 0x3B | 0x39) && (0x80..=0xBF).contains(&b1) {
            let disp = u32::from_le_bytes(code[i + 2..i + 6].try_into().unwrap()) as usize;
            if (0x450..BLOCK_SIZE).contains(&disp) {
                csettings_offs.insert(disp);
            } else if (0x848 + 0x450..0x848 + BLOCK_SIZE).contains(&disp) {
                csettings_offs.insert(disp - 0x848);
            }
        }
    }
    (
        csettings_offs.into_iter().collect(),
        data_globals.into_iter().collect(),
        rdata_tables.into_iter().collect(),
    )
}

/// Walks the live 24-byte `SettingsManager` listener linked list at `manager + 0x2450`
/// (verified from `notify_listeners` @ `0x5BF9DA0`: `{ ctx: +0x00, fn: +0x08, next: +0x10 }`).
fn walk_settings_listeners(manager: usize, base: usize) -> Vec<ListenerEntry> {
    let mut out = Vec::new();
    if manager < 0x10000 || base == 0 {
        return out;
    }
    let Some(mut node) = safe_read_usize(manager + LISTENER_LIST_OFFSET) else {
        return out;
    };
    let mut seen = BTreeSet::new();
    let mut idx = 0usize;
    while node >= 0x10000 && idx < 256 && seen.insert(node) {
        let Some(bytes) = safe_read_bytes(node, 24) else { break };
        let ctx_addr = u64::from_le_bytes(bytes[0..8].try_into().unwrap()) as usize;
        let cb_addr = u64::from_le_bytes(bytes[8..16].try_into().unwrap()) as usize;
        let next = u64::from_le_bytes(bytes[16..24].try_into().unwrap()) as usize;

        let cb_rva = cb_addr.checked_sub(base).filter(|&r| (TEXT_RVA_START..TEXT_RVA_END).contains(&r));
        if let Some(callback_rva) = cb_rva {
            let ctx_rva = ctx_addr.checked_sub(base).filter(|&r| r < DATA_RVA_END);
            let ctx_vtable_rva = if ctx_addr >= 0x10000 {
                safe_read_usize(ctx_addr)
                    .and_then(|vt| vt.checked_sub(base))
                    .filter(|&r| (RDATA_RVA_START..DATA_RVA_END).contains(&r))
            } else {
                None
            };
            let (offs, dglob, rtabs) = safe_read_bytes(base + callback_rva, 0x380)
                .map(|c| scan_code_references(&c, callback_rva))
                .unwrap_or_default();
            out.push(ListenerEntry {
                index: idx,
                ctx_addr,
                ctx_rva,
                ctx_vtable_rva,
                callback_rva,
                csettings_offsets: offs,
                data_globals: dglob,
                rdata_tables: rtabs,
            });
        }
        node = next;
        idx += 1;
    }
    out
}

/// Scans `apply_system_settings (0x22434A0)` callees and known `CSettings` reader sites for `.data`/`.bss`
/// globals and `.rdata` lookup tables.
fn scan_appliers_and_readers(base: usize) -> (Vec<CodeSiteEntry>, Vec<CodeSiteEntry>) {
    if base == 0 {
        return (Vec::new(), Vec::new());
    }
    let mut appliers = Vec::new();
    for &rva in APPLY_SYSTEM_CALLEES {
        if let Some(code) = safe_read_bytes(base + rva, 0x380) {
            let (offs, dglob, rtabs) = scan_code_references(&code, rva);
            if !dglob.is_empty() || !rtabs.is_empty() || !offs.is_empty() {
                appliers.push(CodeSiteEntry {
                    tag: format!("apply_sys_{rva:#x}"),
                    rva,
                    csettings_offsets: offs,
                    data_globals: dglob,
                    rdata_tables: rtabs,
                });
            }
        }
    }
    let mut readers = Vec::new();
    for &(tag, rva) in CSETTINGS_READER_SITES {
        let start = rva.saturating_sub(0x40);
        if let Some(code) = safe_read_bytes(base + start, 0x240) {
            let (offs, dglob, rtabs) = scan_code_references(&code, start);
            if !dglob.is_empty() || !rtabs.is_empty() {
                readers.push(CodeSiteEntry {
                    tag: tag.to_owned(),
                    rva,
                    csettings_offsets: offs,
                    data_globals: dglob,
                    rdata_tables: rtabs,
                });
            }
        }
    }
    (appliers, readers)
}

/// Walks ALL live runtime sub-struct vtables inside `0x000..0x6F8` (`vt[1]` -> `LEA RAX, [RIP+disp32]`
/// -> `parStructureStaticData`), decoding live `0x9E`-encoded names (including `.bss`-initialized sub-structs!).
fn capture_live_parstructures(block: &[u8; BLOCK_SIZE], base: usize) -> Vec<String> {
    let mut lines = Vec::new();
    if base == 0 {
        return lines;
    }
    for off in (0..BLOCK_SIZE).step_by(8) {
        let ptr = u64::from_le_bytes(block[off..off + 8].try_into().unwrap()) as usize;
        let Some(vt_rva) = ptr.checked_sub(base).filter(|&r| (RDATA_RVA_START..DATA_RVA_END).contains(&r)) else {
            continue;
        };
        let Some(get_struct_fn) = safe_read_usize(base + vt_rva + 8) else { continue };
        let Some(fn_rva) = get_struct_fn.checked_sub(base).filter(|&r| (TEXT_RVA_START..TEXT_RVA_END).contains(&r)) else {
            continue;
        };
        // Inspect first 24 bytes of `parser_GetStructure()` for `48 8D 05 <disp32>` (`LEA RAX, [RIP+disp32]`)
        // or `48 8B 05 <disp32>` (`MOV RAX, [RIP+disp32]`).
        let Some(fn_bytes) = safe_read_bytes(base + fn_rva, 24) else { continue };
        let mut struct_ptr: Option<usize> = None;
        for i in 0..fn_bytes.len().saturating_sub(7) {
            if fn_bytes[i] == 0x48 && matches!(fn_bytes[i + 1], 0x8D | 0x8B) && fn_bytes[i + 2] == 0x05 {
                let disp = i32::from_le_bytes(fn_bytes[i + 3..i + 7].try_into().unwrap()) as isize;
                if let Some(target_rva) = (fn_rva + i + 7).checked_add_signed(disp) {
                    struct_ptr = if fn_bytes[i + 1] == 0x8B {
                        safe_read_usize(base + target_rva)
                    } else {
                        Some(base + target_rva)
                    };
                    break;
                }
            }
        }
        let Some(sp) = struct_ptr else { continue };
        let Some(sdata) = safe_read_bytes(sp, 64) else { continue };
        let name_ptr = u64::from_le_bytes(sdata[0..8].try_into().unwrap()) as usize;
        let name = safe_read_bytes(name_ptr, 64).map(|b| decode_0x9e(&b)).unwrap_or_default();
        let name_disp = if name.is_empty() { format!("@rva+{:#x}", sp.saturating_sub(base)) } else { name };
        lines.push(format!(
            "  substruct +0x{off:03x}: vt=+{vt_rva:#x} getStruct=+{fn_rva:#x} parStructure=+{:#x} name=\"{name_disp}\"",
            sp.saturating_sub(base)
        ));
    }
    lines
}

/// Captures pre-`original()` state of all live `SettingsManager` listeners, subsystem appliers,
/// and their referenced `.data`/`.bss` globals before `original(manager, block, flag)` runs.
pub(super) fn prepare_pre_apply(manager: usize, base: usize) -> PreApplySnapshot {
    let first_time = CAPTURED.lock().unwrap_or_else(|e| e.into_inner()).is_none();
    if !first_time {
        // Lightweight live diff: re-read the already discovered global watchlist (~microseconds).
        let watched = CAPTURED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|s| s.watched_globals.clone())
            .unwrap_or_default();
        let mut pre_values = BTreeMap::new();
        if base != 0 {
            for &rva in &watched {
                if let Some(v) = safe_read_u32(base + rva) {
                    pre_values.insert(rva, v);
                }
            }
        }
        return PreApplySnapshot {
            listeners: Vec::new(),
            appliers: Vec::new(),
            readers: Vec::new(),
            watched_globals: watched,
            pre_values,
            rdata_tables: BTreeMap::new(),
        };
    }

    let listeners = walk_settings_listeners(manager, base);
    let (appliers, readers) = scan_appliers_and_readers(base);
    let mut gset = BTreeSet::new();
    let mut rset = BTreeSet::new();
    for l in &listeners {
        gset.extend(&l.data_globals);
        rset.extend(&l.rdata_tables);
    }
    for a in &appliers {
        gset.extend(&a.data_globals);
        rset.extend(&a.rdata_tables);
    }
    for r in &readers {
        gset.extend(&r.data_globals);
        rset.extend(&r.rdata_tables);
    }
    let watched_globals: Vec<usize> = gset.into_iter().take(1024).collect();
    let mut pre_values = BTreeMap::new();
    let mut rdata_tables = BTreeMap::new();
    if base != 0 {
        for &rva in &watched_globals {
            if let Some(v) = safe_read_u32(base + rva) {
                pre_values.insert(rva, v);
            }
        }
        for rva in rset.into_iter().take(256) {
            if let Some(bytes) = safe_read_bytes(base + rva, 32) {
                let words: Vec<u32> = bytes.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
                // Keep tables that look like resolution/quality/float tables (avoid all-zero noise).
                if words.iter().any(|&w| w != 0) {
                    rdata_tables.insert(rva, words);
                }
            }
        }
    }
    PreApplySnapshot {
        listeners,
        appliers,
        readers,
        watched_globals,
        pre_values,
        rdata_tables,
    }
}

/// Optional mirror log path beside the running executable (`<exe_dir>/logs/rage_cvar_capture.txt`)
/// so the capture file is always easy to find alongside `launcher.log`.
fn resolve_mirror_dir(primary_dir: &Path) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe_dir = exe.parent()?;
    // If exe lives in `<root>/native/`, prefer `<root>/logs/`, else `<exe_dir>/logs/`.
    let root = if exe_dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("native")) {
        exe_dir.parent().unwrap_or(exe_dir)
    } else {
        exe_dir
    };
    let mirror = root.join("logs");
    (mirror != primary_dir).then_some(mirror)
}

/// Scans `manager + 0x000..0x2400` safely for sibling `0x6F8`-byte settings blocks
/// (e.g., default / pending / restart / preset copies) and records dword diffs vs `current`.
fn scan_manager_siblings(manager: usize, current_at: usize, current: &[u8; BLOCK_SIZE]) -> Vec<ManagerSibling> {
    let mut out = Vec::new();
    let Some(buf) = safe_read_bytes(manager, 0x2400) else { return out };
    let cur_w = u32::from_le_bytes(current[0x654..0x658].try_into().unwrap_or([0; 4]));
    let cur_h = u32::from_le_bytes(current[0x658..0x65C].try_into().unwrap_or([0; 4]));
    let cur_fps = u32::from_le_bytes(current[0x49C..0x4A0].try_into().unwrap_or([0; 4]));

    let mut off = 0usize;
    while off + BLOCK_SIZE <= buf.len() {
        if off != current_at {
            let cand = &buf[off..off + BLOCK_SIZE];
            let w = u32::from_le_bytes(cand[0x654..0x658].try_into().unwrap_or([0; 4]));
            let h = u32::from_le_bytes(cand[0x658..0x65C].try_into().unwrap_or([0; 4]));
            let fps = u32::from_le_bytes(cand[0x49C..0x4A0].try_into().unwrap_or([0; 4]));
            let looks_like_block = (w == cur_w && h == cur_h && w >= 640 && w <= 7680)
                || (fps == cur_fps && (fps == 30 || fps == 40 || fps == 60 || fps == 120));
            if looks_like_block {
                let mut diffs = Vec::new();
                for i in (0..BLOCK_SIZE).step_by(4) {
                    let a = u32::from_le_bytes(current[i..i + 4].try_into().unwrap());
                    let b = u32::from_le_bytes(cand[i..i + 4].try_into().unwrap());
                    if a != b {
                        diffs.push((i, a, b));
                    }
                }
                out.push(ManagerSibling { offset_in_manager: off, diffs_vs_current: diffs });
                off += BLOCK_SIZE;
                continue;
            }
        }
        off += 8;
    }
    out
}

/// Dumps live RAGE `parMember` reflection windows around `CGraphicsSettings` (`+0x6c358ac`)
/// and `CAdvancedGraphicsSettings` (`+0x6c58a00`) from the mapped title image `base`.
fn capture_parmember_windows(base: usize, dict: &BTreeMap<u32, String>) -> Vec<String> {
    let mut lines = Vec::new();
    if base == 0 {
        return lines;
    }
    // Live RVA windows corresponding to file offsets 0x6c358ac..0x6c35d00 and 0x6c58a00..0x6c58e00
    // (PE `.data`: RVA = file_off + 0x1400 on retail 1.0.2.1; scan safely with VirtualQuery)
    for (label, rva, len) in [
        ("CGraphicsSettings_parMember_window", 0x6c36c00usize, 0x600usize),
        ("CAdvancedGraphics_parMember_window", 0x6c59e00usize, 0x500usize),
    ] {
        let Some(bytes) = safe_read_bytes(base + rva, len) else {
            lines.push(format!("  [{label}] base+{rva:#x} unreadable"));
            continue;
        };
        lines.push(format!("  [{label}] base+{rva:#x} ({len} B):"));
        for off in (0..bytes.len()).step_by(4) {
            let v = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
            if let Some(name) = dict.get(&v) {
                let next: Vec<String> = (1..=6)
                    .filter_map(|k| bytes.get(off + k * 4..off + (k + 1) * 4))
                    .map(|sl| format!("{:#010x}", u32::from_le_bytes(sl.try_into().unwrap())))
                    .collect();
                lines.push(format!(
                    "    +{:#09x}: MATCH {:38} (hash={:#010x}) next=[{}]",
                    rva + off,
                    name,
                    v,
                    next.join(", ")
                ));
            }
        }
        // Also dump raw non-zero 16-byte rows of the CAdvancedGraphics hash table for offline JOAAT cracking
        if label.starts_with("CAdvanced") {
            lines.push("    --- raw u32 table (CAdvancedGraphics region) ---".into());
            for off in (0..bytes.len()).step_by(16) {
                let w0 = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
                let w1 = u32::from_le_bytes(bytes[off + 4..off + 8].try_into().unwrap());
                let w2 = u32::from_le_bytes(bytes[off + 8..off + 12].try_into().unwrap());
                let w3 = u32::from_le_bytes(bytes[off + 12..off + 16].try_into().unwrap());
                if (w0 | w1 | w2 | w3) != 0 {
                    lines.push(format!(
                        "    +{:#09x}: {w0:08x} {w1:08x} {w2:08x} {w3:08x}",
                        rva + off
                    ));
                }
            }
        }
    }
    lines
}

/// Enumerates DXGI adapters, connected monitors (`IDXGIOutput::GetDesc`), and local VRAM budget.
fn capture_dxgi_inventory() -> Vec<String> {
    let mut lines = Vec::new();
    // SAFETY: Standard DXGI factory creation and read-only adapter/output enumeration.
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        lines.push("  DXGI: CreateDXGIFactory1 failed".into());
        return lines;
    };
    let mut ai = 0u32;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(ai) } {
        if let Ok(desc) = unsafe { adapter.GetDesc1() } {
            let name_len = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
            let name = String::from_utf16_lossy(&desc.Description[..name_len]);
            let vram_mib = desc.DedicatedVideoMemory >> 20;
            let mut mem_str = String::new();
            if let Ok(a3) = adapter.cast::<IDXGIAdapter3>() {
                let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                if unsafe { a3.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info) }.is_ok() {
                    let _ = write!(
                        mem_str,
                        " local_used={}MiB local_budget={}MiB",
                        info.CurrentUsage >> 20,
                        info.Budget >> 20
                    );
                }
            }
            lines.push(format!("  Adapter[{ai}]: \"{name}\" dedicated={vram_mib}MiB{mem_str}"));
        }
        let mut oi = 0u32;
        while let Ok(output) = unsafe { adapter.EnumOutputs(oi) } {
            if let Ok(odesc) = unsafe { output.GetDesc() } {
                let dlen = odesc.DeviceName.iter().position(|&c| c == 0).unwrap_or(odesc.DeviceName.len());
                let dname = String::from_utf16_lossy(&odesc.DeviceName[..dlen]);
                let r = odesc.DesktopCoordinates;
                lines.push(format!(
                    "    Output[{oi}]: \"{dname}\" rect=({},{})..({},{}) size={}x{} attached={}",
                    r.left,
                    r.top,
                    r.right,
                    r.bottom,
                    r.right - r.left,
                    r.bottom - r.top,
                    odesc.AttachedToDesktop.as_bool()
                ));
            }
            oi += 1;
        }
        ai += 1;
    }
    lines
}

/// Enumerates Windows audio playback endpoints via `winmm.dll` (`waveOutGetNumDevs`/`waveOutGetDevCapsW`).
fn capture_audio_inventory() -> Vec<String> {
    #[repr(C)]
    struct WaveOutCapsW {
        mid: u16,
        pid: u16,
        driver_version: u32,
        pname: [u16; 32],
        formats: u32,
        channels: u16,
        reserved1: u16,
        support: u32,
    }
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn waveOutGetNumDevs() -> u32;
        fn waveOutGetDevCapsW(device_id: usize, caps: *mut WaveOutCapsW, cb_caps: u32) -> u32;
    }
    let mut lines = Vec::new();
    // SAFETY: Standard WinMM read-only enumeration of audio output devices.
    let count = unsafe { waveOutGetNumDevs() };
    lines.push(format!("  AudioOutputs (waveOut count={count}):"));
    for i in 0..count {
        let mut caps = WaveOutCapsW {
            mid: 0,
            pid: 0,
            driver_version: 0,
            pname: [0u16; 32],
            formats: 0,
            channels: 0,
            reserved1: 0,
            support: 0,
        };
        // SAFETY: `caps` is properly sized and aligned for `waveOutGetDevCapsW`.
        if unsafe { waveOutGetDevCapsW(i as usize, &mut caps, std::mem::size_of::<WaveOutCapsW>() as u32) } == 0 {
            let nlen = caps.pname.iter().position(|&c| c == 0).unwrap_or(caps.pname.len());
            let name = String::from_utf16_lossy(&caps.pname[..nlen]);
            lines.push(format!("    Audio[{i}]: \"{name}\" channels={}", caps.channels));
        }
    }
    lines
}

fn dir_size_summary(path: &Path) -> (usize, u64) {
    let mut files = 0usize;
    let mut bytes = 0u64;
    if let Ok(rd) = std::fs::read_dir(path) {
        for e in rd.flatten() {
            if let Ok(meta) = e.metadata() {
                if meta.is_file() {
                    files += 1;
                    bytes += meta.len();
                } else if meta.is_dir() {
                    let (sf, sb) = dir_size_summary(&e.path());
                    files += sf;
                    bytes += sb;
                }
            }
        }
    }
    (files, bytes)
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn format_target(t: Target) -> String {
    match t {
        Target::Field { at, kind } => format!("Field({at:#05x}, {kind:?})"),
        Target::OutputSize { width_at, height_at } => format!("OutputSize({width_at:#05x}, {height_at:#05x})"),
        other => format!("{other:?}"),
    }
}

fn format_when(w: When) -> &'static str {
    match w {
        When::Now => "Now",
        When::Reset => "Reset",
        When::Start(_) => "Start",
    }
}

/// Renders both the human-readable `.txt` report and structured `.json` payload.
#[allow(clippy::too_many_arguments)]
fn build_reports(
    before: &[u8; BLOCK_SIZE],
    after: &[u8; BLOCK_SIZE],
    flag: u32,
    settings_path: &Path,
    catalog: &[CatalogRow],
    siblings: &[ManagerSibling],
    par_lines: &[String],
    dxgi_lines: &[String],
    audio_lines: &[String],
    listeners: &[ListenerEntry],
    appliers: &[CodeSiteEntry],
    readers: &[CodeSiteEntry],
    live_par_lines: &[String],
    pre_globals: &BTreeMap<usize, u32>,
    post_globals: &BTreeMap<usize, u32>,
    rdata_tables: &BTreeMap<usize, Vec<u32>>,
    tunable_ptr: usize,
    tunable_count: u16,
    tunables: &[TunableEntry],
    subpass_lines: &[String],
) -> (String, String, usize) {
    let map = known_offset_map();
    let cov = covered_bytes(&map);
    let mut txt = String::with_capacity(64 * 1024);
    let mut json = String::with_capacity(64 * 1024);

    let mut unmapped_nonzero_slots = Vec::new();
    for off in (0..BLOCK_SIZE).step_by(4) {
        let u = u32::from_le_bytes(before[off..off + 4].try_into().unwrap());
        let any_unmapped = (off..off + 4).any(|b| cov[b].is_none());
        if any_unmapped && u != 0 {
            unmapped_nonzero_slots.push((off, u));
        }
    }

    let _ = writeln!(txt, "================================================================================");
    let _ = writeln!(txt, "PROSECCO V7 LIVE RAGE CVAR & 0x6F8 CSettings STRUCT CAPTURE");
    let _ = writeln!(txt, "================================================================================");
    let _ = writeln!(txt, "settings_ini          : {}", settings_path.display());
    let _ = writeln!(txt, "apply_flag            : {flag:#x}");
    let _ = writeln!(txt, "block_size            : {BLOCK_SIZE} ({BLOCK_SIZE:#x}) bytes");
    let _ = writeln!(txt, "known_mapped_fields   : {}", map.len());
    let _ = writeln!(txt, "unmapped_nonzero_4b   : {}", unmapped_nonzero_slots.len());
    let _ = writeln!(txt, "manager_sibling_blks  : {}", siblings.len());
    let _ = writeln!(txt, "catalog_entries       : {}", catalog.len());

    let _ = writeln!(txt, "\n=== 1. UNMAPPED NON-ZERO SLOTS IN RAGE 0x6F8 BLOCK (PRIME BUCKET-B TARGETS) ===");
    for &(off, u) in &unmapped_nonzero_slots {
        let i = u as i32;
        let f = f32::from_bits(u);
        let bs = &before[off..off + 4];
        let u_after = u32::from_le_bytes(after[off..off + 4].try_into().unwrap());
        let f_str = if f.is_finite() && (f == 0.0 || (f.abs() >= 1e-4 && f.abs() <= 1e6)) {
            format!("{f:.4}")
        } else {
            "-".into()
        };
        let mut partial = Vec::new();
        for b in 0..4 {
            if let Some(k) = cov[off + b] {
                partial.push(format!("+{b}:{k}"));
            }
        }
        let pnote = if partial.is_empty() { String::new() } else { format!(" [partial: {}]", partial.join(",")) };
        let anote = if u_after != u { format!(" -> after={u_after:#010x}") } else { String::new() };
        let _ = writeln!(
            txt,
            "  0x{off:03x}: hex={u:#010x} u32={u:10} i32={i:11} f32={f_str:>10} bytes=[{:02x},{:02x},{:02x},{:02x}]{anote}{pnote}",
            bs[0], bs[1], bs[2], bs[3]
        );
    }

    let _ = writeln!(txt, "\n=== 2. FULL 0x6F8 CSettings BLOCK (ALL 446 DWORDS, BEFORE & AFTER OVERRIDES) ===");
    for off in (0..BLOCK_SIZE).step_by(4) {
        let u = u32::from_le_bytes(before[off..off + 4].try_into().unwrap());
        let ua = u32::from_le_bytes(after[off..off + 4].try_into().unwrap());
        let tag = if let Some(&(key, kname, sz)) = map.get(&off) {
            format!("MAPPED({key}, {kname}+{sz})")
        } else if (off..off + 4).any(|b| cov[b].is_some()) {
            let ks: Vec<&str> = (off..off + 4).filter_map(|b| cov[b]).collect();
            format!("SUBBYTE({})", ks.join(","))
        } else if u != 0 || ua != 0 {
            "UNMAPPED_NONZERO".into()
        } else {
            "UNMAPPED_ZERO".into()
        };
        if tag == "UNMAPPED_ZERO" {
            continue;
        }
        let f = f32::from_bits(u);
        let f_str = if f.is_finite() && (f == 0.0 || (f.abs() >= 1e-4 && f.abs() <= 1e6)) {
            format!("{f:.4}")
        } else {
            "-".into()
        };
        let delta = if ua != u { format!("  AFTER={ua:#010x} (f32={:.4})", f32::from_bits(ua)) } else { String::new() };
        let _ = writeln!(txt, "  0x{off:03x}: {u:#010x} (i32={:11}, f32={f_str:>10}) | {tag}{delta}", u as i32);
    }

    let _ = writeln!(txt, "\n=== 3. SETTINGS MANAGER ADJACENT 0x6F8 BLOCKS ===");
    if siblings.is_empty() {
        let _ = writeln!(txt, "  (none detected in manager+0x000..0x2400)");
    } else {
        for sib in siblings {
            let _ = writeln!(txt, "  Sibling at manager+{:#x}: {} dword diffs vs current (UNTRUNCATED):", sib.offset_in_manager, sib.diffs_vs_current.len());
            for &(off, a, b) in &sib.diffs_vs_current {
                let who = map.get(&off).map_or("UNMAPPED", |v| v.0);
                let _ = writeln!(
                    txt,
                    "    0x{off:03x} ({who:38}): cur={a:#010x} (f={:.3}) vs sib={b:#010x} (f={:.3})",
                    f32::from_bits(a),
                    f32::from_bits(b)
                );
            }
        }
    }

    let _ = writeln!(txt, "\n=== 4. COMPLETE LIVE 168-ENTRY SETTINGS CATALOG & TITLE DEFAULTS ===");
    for (idx, r) in catalog.iter().enumerate() {
        let _ = writeln!(
            txt,
            "  {:3} | {:42} | {:24} | {:5} | f10={} | own={:<14} | run={:<14} | env={:<24} | {} | choices=[{}]",
            idx + 1,
            r.key,
            format_target(r.target),
            format_when(r.when),
            if r.at_launch { "HIDDEN_LAUNCH" } else { "YES          " },
            r.own.as_deref().unwrap_or("-"),
            r.running.as_deref().unwrap_or("default"),
            r.env.unwrap_or("-"),
            r.label,
            r.choices.join("/")
        );
    }

    let _ = writeln!(txt, "\n=== 5. LIVE RAGE parMember REFLECTION WINDOWS ===");
    for l in par_lines {
        let _ = writeln!(txt, "{l}");
    }

    let _ = writeln!(txt, "\n=== 6. LIVE HOST DISPLAY / AUDIO / CACHE / RUNTIME INVENTORY (BUCKET C) ===");
    for l in dxgi_lines {
        let _ = writeln!(txt, "{l}");
    }
    for l in audio_lines {
        let _ = writeln!(txt, "{l}");
    }
    let cpu_count = std::thread::available_parallelism().map_or(0, usize::from);
    let _ = writeln!(txt, "  LogicalCPUs : {cpu_count}");
    if let Some(root) = settings_path.parent() {
        let cache = root.join("cache").join("pipelines").join("pc");
        let (fc, fb) = dir_size_summary(&cache);
        let _ = writeln!(txt, "  PipelineCache: {} ({fc} files, {:.1} MiB)", cache.display(), fb as f64 / (1024.0 * 1024.0));
    }
    for k in [
        "STREAM_BUDGET_MB", "LARP_ZEN4_PLACEMENT", "LARP_ANISO", "LARP_ANISO_16",
        "LARP_ANISO_SCOPE", "LARP_D3D_BG_WORK", "LARP_GAME_LANGUAGE",
        "LARP_FIELD_LOW_BLOCK", "PROSECCO_HF29_FAST_TRACE", "PROSECCO_HF29_REFIT_PERIOD",
    ] {
        let val = std::env::var(k).unwrap_or_else(|_| "(unset)".into());
        let _ = writeln!(txt, "  ENV {k:28} = {val}");
    }

    let _ = writeln!(txt, "\n=== 7. LIVE SETTINGS_MANAGER LISTENERS (manager+0x2450, count={}) ===", listeners.len());
    for l in listeners {
        let offs: Vec<String> = l.csettings_offsets.iter().map(|o| format!("{o:#x}")).collect();
        let dglobs: Vec<String> = l.data_globals.iter().take(16).map(|g| format!("{g:#x}")).collect();
        let _ = writeln!(
            txt,
            "  Listener[{:2}]: cb=+{:#09x} ctx={:#x} (rva={:?}, vt={:?}) csettings=[{}] globals=[{}]",
            l.index,
            l.callback_rva,
            l.ctx_addr,
            l.ctx_rva.map(|v| format!("+{v:#x}")),
            l.ctx_vtable_rva.map(|v| format!("+{v:#x}")),
            offs.join(","),
            dglobs.join(",")
        );
    }

    let _ = writeln!(txt, "\n=== 8. APPLY_SYSTEM_SETTINGS (0x22434A0) APPLIERS ({}) & CSETTINGS READER SITES ({}) ===", appliers.len(), readers.len());
    for site in appliers.iter().chain(readers.iter()) {
        let offs: Vec<String> = site.csettings_offsets.iter().map(|o| format!("{o:#x}")).collect();
        let dglobs: Vec<String> = site.data_globals.iter().take(16).map(|g| format!("{g:#x}")).collect();
        let rtabs: Vec<String> = site.rdata_tables.iter().take(8).map(|r| format!("{r:#x}")).collect();
        let _ = writeln!(
            txt,
            "  {:20} rva=+{:#09x} csettings=[{}] globals=[{}] rdata=[{}]",
            site.tag,
            site.rva,
            offs.join(","),
            dglobs.join(","),
            rtabs.join(",")
        );
    }

    let mut changed_globals = Vec::new();
    for (&rva, &post_v) in post_globals {
        let pre_v = pre_globals.get(&rva).copied().unwrap_or(0);
        if pre_v != post_v {
            changed_globals.push((rva, pre_v, post_v));
        }
    }
    let _ = writeln!(
        txt,
        "\n=== 9. GLOBALS MODIFIED BY BOOT apply() ({} changed of {} watched) — PRIME CNF SUB-PASS TARGETS ===",
        changed_globals.len(),
        post_globals.len()
    );
    for &(rva, pre_v, post_v) in &changed_globals {
        let _ = writeln!(
            txt,
            "  global +{rva:#010x}: {pre_v:#010x} (u32={pre_v}, f32={:.4}) -> {post_v:#010x} (u32={post_v}, f32={:.4})",
            f32::from_bits(pre_v),
            f32::from_bits(post_v)
        );
    }
    let _ = writeln!(txt, "\n=== 10. LIVE NON-ZERO WATCHED SUB-PASS GLOBALS (POST-BOOT) ===");
    for (&rva, &val) in post_globals {
        if val != 0 {
            let f = f32::from_bits(val);
            let f_str = if f.is_finite() && (f.abs() >= 1e-4 && f.abs() <= 1e6) { format!("{f:.4}") } else { "-".into() };
            let _ = writeln!(txt, "  +{rva:#010x}: {val:#010x} (u32={val:10} i32={:11} f32={f_str:>10})", val as i32);
        }
    }

    let _ = writeln!(txt, "\n=== 11. RDATA QUALITY / RESOLUTION LOOKUP TABLES ({}) ===", rdata_tables.len());
    for (&rva, words) in rdata_tables {
        let ints: Vec<String> = words.iter().map(|w| format!("{w}")).collect();
        let floats: Vec<String> = words
            .iter()
            .map(|&w| {
                let f = f32::from_bits(w);
                if f.is_finite() && (f == 0.0 || (f.abs() >= 1e-4 && f.abs() <= 1e5)) {
                    format!("{f:.3}")
                } else {
                    "-".into()
                }
            })
            .collect();
        let _ = writeln!(txt, "  rdata +{rva:#010x}: u32=[{}] | f32=[{}]", ints.join(", "), floats.join(", "));
    }

    let _ = writeln!(txt, "\n=== 12. LIVE RUNTIME parStructure SUB-STRUCTS (ALL 35 INCLUDING .bss) ===");
    for l in live_par_lines {
        let _ = writeln!(txt, "{l}");
    }

    txt.push_str(&format_tunables_txt(
        "13. LIVE RAGE FLOAT TUNABLE TABLE (bss+0x9aa53c0, Capture V2.1)",
        tunable_ptr,
        tunable_count,
        tunables,
    ));

    let _ = writeln!(txt, "\n=== 14. LIVE RT/GI/SR, VOL_LIGHTING & CLUB/GLINT SNAPSHOT (Capture V2.1) ===");
    for l in subpass_lines {
        let _ = writeln!(txt, "{l}");
    }

    // Compact valid JSON payload for automated Wave D3.6 codegen/verification
    let _ = writeln!(json, "{{");
    let _ = writeln!(json, "  \"block_size\": {BLOCK_SIZE},");
    let _ = writeln!(json, "  \"apply_flag\": {flag},");
    let _ = writeln!(json, "  \"settings_ini\": {},", json_escape(&settings_path.display().to_string()));
    let _ = writeln!(json, "  \"unmapped_nonzero_count\": {},", unmapped_nonzero_slots.len());
    let _ = writeln!(json, "  \"unmapped_nonzero\": [");
    for (idx, &(off, u)) in unmapped_nonzero_slots.iter().enumerate() {
        let comma = if idx + 1 < unmapped_nonzero_slots.len() { "," } else { "" };
        let f = f32::from_bits(u);
        let f_json = if f.is_finite() { format!("{f:.6}") } else { "null".into() };
        let _ = writeln!(
            json,
            "    {{\"offset\": \"0x{off:03x}\", \"offset_dec\": {off}, \"u32\": {u}, \"i32\": {}, \"f32\": {f_json}, \"bytes\": [{},{},{},{}]}}{comma}",
            u as i32, before[off], before[off + 1], before[off + 2], before[off + 3]
        );
    }
    let _ = writeln!(json, "  ],");
    let _ = writeln!(json, "  \"catalog\": [");
    for (idx, r) in catalog.iter().enumerate() {
        let comma = if idx + 1 < catalog.len() { "," } else { "" };
        let own_j = r.own.as_deref().map_or_else(|| "null".into(), json_escape);
        let run_j = r.running.as_deref().map_or_else(|| "null".into(), json_escape);
        let env_j = r.env.map_or_else(|| "null".into(), json_escape);
        let _ = writeln!(
            json,
            "    {{\"key\": {}, \"label\": {}, \"target\": {}, \"when\": {}, \"at_launch\": {}, \"own\": {own_j}, \"running\": {run_j}, \"env\": {env_j}, \"env_active\": {}}}{comma}",
            json_escape(r.key),
            json_escape(r.label),
            json_escape(&format_target(r.target)),
            json_escape(format_when(r.when)),
            r.at_launch,
            r.env_active
        );
    }
    let _ = writeln!(json, "  ],");
    let _ = writeln!(json, "  \"tunable_table_ptr\": \"{tunable_ptr:#x}\",");
    let _ = writeln!(json, "  \"tunable_table_count\": {tunable_count},");
    let _ = writeln!(json, "  \"tunables\": [");
    for (idx, e) in tunables.iter().enumerate() {
        let comma = if idx + 1 < tunables.len() { "," } else { "" };
        let f_json = if e.value.is_finite() { format!("{:.6}", e.value) } else { "null".into() };
        let name_j = e.name.as_deref().map_or_else(|| "null".into(), json_escape);
        let _ = writeln!(
            json,
            "    {{\"hash\": \"{:#010x}\", \"f32\": {f_json}, \"name\": {name_j}}}{comma}",
            e.hash
        );
    }
    let _ = writeln!(json, "  ],");
    let _ = writeln!(json, "  \"raw_before_hex\": \"{}\",", hex_encode(before));
    let _ = writeln!(json, "  \"raw_after_hex\": \"{}\"", hex_encode(after));
    let _ = writeln!(json, "}}");

    (txt, json, unmapped_nonzero_slots.len())
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xF) as usize] as char);
    }
    out
}

/// Computes all 4-byte aligned diffs between two `0x6F8` blocks.
fn diff_blocks(prev: &[u8; BLOCK_SIZE], next: &[u8; BLOCK_SIZE]) -> Vec<(usize, u32, u32)> {
    let mut diffs = Vec::new();
    for off in (0..BLOCK_SIZE).step_by(4) {
        let a = u32::from_le_bytes(prev[off..off + 4].try_into().unwrap());
        let b = u32::from_le_bytes(next[off..off + 4].try_into().unwrap());
        if a != b {
            diffs.push((off, a, b));
        }
    }
    diffs
}

/// Called from `settings/mod.rs::apply()` AFTER `original(manager, block, flag)` completes,
/// paired with `prepare_pre_apply()` so both `0x6F8` diffs AND live `.data`/`.bss` sub-pass global
/// mutations are captured with zero gameplay frame-time cost.
#[allow(clippy::too_many_arguments)]
pub(super) fn finish_post_apply(
    pre: PreApplySnapshot,
    manager: usize,
    current_at: usize,
    flag: u32,
    before: &[u8; BLOCK_SIZE],
    after: &[u8; BLOCK_SIZE],
    settings_path: &Path,
    base: usize,
    catalog: Vec<CatalogRow>,
) {
    if !enabled() {
        return;
    }
    let mut post_globals = BTreeMap::new();
    if base != 0 {
        for &rva in &pre.watched_globals {
            if let Some(v) = safe_read_u32(base + rva) {
                post_globals.insert(rva, v);
            }
        }
    }

    let seq = APPLY_SEQ.fetch_add(1, Relaxed) + 1;
    let mut guard = CAPTURED.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        let out_dir = resolve_output_dir(settings_path);
        let out_txt = out_dir.join("rage_cvar_capture.txt");
        let out_json = out_dir.join("rage_cvar_capture.json");
        let mirror_dir = resolve_mirror_dir(&out_dir);
        let mirror_txt = mirror_dir.as_ref().map(|d| d.join("rage_cvar_capture.txt"));
        let mirror_json = mirror_dir.as_ref().map(|d| d.join("rage_cvar_capture.json"));
        *guard = Some(CaptureState {
            out_txt: out_txt.clone(),
            mirror_txt: mirror_txt.clone(),
            first_before: *before,
            last_after: *after,
            watched_globals: pre.watched_globals.clone(),
            last_globals: post_globals.clone(),
        });
        drop(guard);

        let siblings = scan_manager_siblings(manager, current_at, before);
        let dict = rage_hash_dictionary();
        let par_lines = capture_parmember_windows(base, &dict);
        let live_par_lines = capture_live_parstructures(before, base);
        let (tun_ptr, tun_cnt, tun_entries) = capture_tunable_table(base, &dict);
        let subpass_lines = capture_subpass_and_lighting_snapshot(base);
        let before_copy = *before;
        let after_copy = *after;
        let sp = settings_path.to_path_buf();
        let out_tunables_json = out_dir.join("rage_tunables_capture.json");
        let mirror_tunables_json = mirror_dir.as_ref().map(|d| d.join("rage_tunables_capture.json"));
        let _ = std::thread::Builder::new().name("rage-cvar-capture".into()).spawn(move || {
            let dxgi = capture_dxgi_inventory();
            let audio = capture_audio_inventory();
            let (txt, json, unmapped_cnt) = build_reports(
                &before_copy,
                &after_copy,
                flag,
                &sp,
                &catalog,
                &siblings,
                &par_lines,
                &dxgi,
                &audio,
                &pre.listeners,
                &pre.appliers,
                &pre.readers,
                &live_par_lines,
                &pre.pre_values,
                &post_globals,
                &pre.rdata_tables,
                tun_ptr,
                tun_cnt,
                &tun_entries,
                &subpass_lines,
            );
            let _ = std::fs::create_dir_all(out_txt.parent().unwrap_or_else(|| Path::new(".")));
            let res_primary = (std::fs::write(&out_txt, &txt), std::fs::write(&out_json, &json));
            if let (Some(mt), Some(mj)) = (&mirror_txt, &mirror_json) {
                let _ = std::fs::create_dir_all(mt.parent().unwrap_or_else(|| Path::new(".")));
                let _ = std::fs::write(mt, &txt);
                let _ = std::fs::write(mj, &json);
            }
            if !tun_entries.is_empty() {
                let tjson = format_tunables_json(tun_ptr, tun_cnt, &tun_entries);
                let _ = std::fs::write(&out_tunables_json, &tjson);
                if let Some(mtj) = &mirror_tunables_json {
                    let _ = std::fs::write(mtj, &tjson);
                }
            }
            match res_primary {
                (Ok(()), Ok(())) => tracing::info!(
                    "RAGE_CVAR_CAPTURE_V2_1 wrote {} and {} (block={}B unmapped_nonzero={} siblings={} listeners={} watched_globals={} tunables={} catalog={})",
                    out_txt.display(),
                    out_json.display(),
                    BLOCK_SIZE,
                    unmapped_cnt,
                    siblings.len(),
                    pre.listeners.len(),
                    post_globals.len(),
                    tun_entries.len(),
                    catalog.len()
                ),
                (a, b) => tracing::warn!("RAGE_CVAR_CAPTURE_V2_1 write failed: txt={a:?} json={b:?}"),
            }

            // Deferred post-boot capture: `bss+0x9AA53C0` tunables & `.bss` lighting tables
            // are often populated after archive mount (several seconds after boot apply #1).
            if tun_entries.is_empty() && base != 0 {
                for _ in 0..45 {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                    let count_now = safe_read_u16(base + TUNABLE_TABLE_COUNT_RVA).unwrap_or(0);
                    if count_now > 0 {
                        std::thread::sleep(std::time::Duration::from_secs(1));
                        let (dp, dc, dentries) = capture_tunable_table(base, &dict);
                        if !dentries.is_empty() {
                            let dsub = capture_subpass_and_lighting_snapshot(base);
                            let mut append = format_tunables_txt(
                                "13B. DEFERRED LIVE RAGE FLOAT TUNABLE TABLE (bss+0x9aa53c0, post-mount)",
                                dp,
                                dc,
                                &dentries,
                            );
                            let _ = writeln!(append, "\n=== 14B. POST-MOUNT LIVE RT/GI/SR, VOL_LIGHTING & CLUB/GLINT SNAPSHOT ===");
                            for l in &dsub {
                                let _ = writeln!(append, "{l}");
                            }
                            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&out_txt) {
                                let _ = f.write_all(append.as_bytes());
                            }
                            if let Some(mt) = &mirror_txt
                                && let Ok(mut f) = OpenOptions::new().create(true).append(true).open(mt)
                            {
                                let _ = f.write_all(append.as_bytes());
                            }
                            let tjson = format_tunables_json(dp, dc, &dentries);
                            let _ = std::fs::write(&out_tunables_json, &tjson);
                            if let Some(mtj) = &mirror_tunables_json {
                                let _ = std::fs::write(mtj, &tjson);
                            }
                            let named = dentries.iter().filter(|e| e.name.is_some()).count();
                            tracing::info!(
                                "RAGE_CVAR_CAPTURE_V2_1_TUNABLES captured {} live tunables ({} named) from bss+0x9aa53c0 (ptr={:#x}) -> {}",
                                dentries.len(),
                                named,
                                dp,
                                out_tunables_json.display()
                            );
                            break;
                        }
                    }
                }
            }
        });
        return;
    }

    if seq > MAX_DIFF_EVENTS {
        return;
    }
    let st = guard.as_mut().unwrap();
    let diffs_last = diff_blocks(&st.last_after, after);
    let mut global_diffs = Vec::new();
    for (&rva, &post_v) in &post_globals {
        let prev_v = st.last_globals.get(&rva).copied().unwrap_or(0);
        if prev_v != post_v {
            global_diffs.push((rva, prev_v, post_v));
        }
    }
    if diffs_last.is_empty() && global_diffs.is_empty() {
        return;
    }
    let diffs_boot = diff_blocks(&st.first_before, after);
    st.last_after = *after;
    st.last_globals = post_globals;
    let out_txt = st.out_txt.clone();
    let mirror_txt = st.mirror_txt.clone();
    drop(guard);

    let map = known_offset_map();
    let mut entry = format!(
        "\n=== LIVE APPLY #{seq} DIFF (flag={flag:#x}, block_diffs={}, boot_diffs={}, global_diffs={}) ===\n",
        diffs_last.len(),
        diffs_boot.len(),
        global_diffs.len()
    );
    let mut summary = Vec::new();
    for (off, a, b) in diffs_last {
        let who = map.get(&off).map_or("UNMAPPED", |v| v.0);
        let _ = writeln!(
            entry,
            "  BLOCK  0x{off:03x} ({who:38}): {a:#010x} (f={:.3}) -> {b:#010x} (f={:.3})",
            f32::from_bits(a),
            f32::from_bits(b)
        );
        summary.push(format!("0x{off:03x}({who}):{a:#x}->{b:#x}"));
    }
    for (rva, a, b) in global_diffs {
        let _ = writeln!(
            entry,
            "  GLOBAL +{rva:#010x}: {a:#010x} (u32={a}, f={:.4}) -> {b:#010x} (u32={b}, f={:.4})",
            f32::from_bits(a),
            f32::from_bits(b)
        );
        if summary.len() < 12 {
            summary.push(format!("+{rva:#x}:{a:#x}->{b:#x}"));
        }
    }
    tracing::info!("RAGE_CVAR_DIFF_V2 apply#{seq}: {}", summary.join(", "));
    let _ = std::thread::Builder::new().name("rage-cvar-diff".into()).spawn(move || {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&out_txt) {
            let _ = f.write_all(entry.as_bytes());
        }
        if let Some(mt) = mirror_txt
            && let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&mt)
        {
            let _ = f.write_all(entry.as_bytes());
        }
    });
}

/// Convenience helper for converting a live `Opt` snapshot into `CatalogRow`.
pub(super) fn row(
    s: &'static larp_game::settings::Setting,
    own: Option<String>,
    running: Option<String>,
    env_active: bool,
    when: When,
) -> CatalogRow {
    CatalogRow {
        key: s.key,
        label: s.label,
        target: s.target,
        when,
        env: s.env,
        at_launch: s.at_launch(),
        own,
        running,
        env_active,
        choices: s.choices.iter().map(|c| c.text).collect(),
    }
}

/// Formats a raw `f64` value read from `Block` using a `Setting`'s choices.
pub(super) fn format_raw_value(s: &'static larp_game::settings::Setting, v: f64) -> String {
    if let Some(c) = s.choices.iter().find(|c| (c.value - v).abs() < 1e-4) {
        return format!("{} ({})", c.text, (v * 1000.0).round() / 1000.0);
    }
    if matches!(s.target, Target::OutputSize { .. }) {
        let (w, h) = size_of(v);
        return format!("{w}x{h}");
    }
    format!("{}", (v * 1000.0).round() / 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave_d35_capture_kill_switch_disables_cleanly() {
        assert!(!parse_enabled(None));
        assert!(!parse_enabled(Some("")));
        assert!(!parse_enabled(Some("0")));
        assert!(!parse_enabled(Some("off")));
        assert!(!parse_enabled(Some("FALSE")));
        assert!(!parse_enabled(Some("no")));
        assert!(parse_enabled(Some("1")));
        assert!(parse_enabled(Some("on")));
        assert!(parse_enabled(Some("TRUE")));
        assert!(parse_enabled(Some("yes")));
    }

    #[test]
    fn wave_d35_capture_joaat32_matches_verified_rage_hashes() {
        // Verified directly against retail 1.0.2.1 parMember tables in Prosecco-Native-V7.exe
        assert_eq!(joaat32("tessellation"), 0x36e5_24db);
        assert_eq!(joaat32("rtDirectionalShadows"), 0x1501_c237);
        assert_eq!(joaat32("rtLocalShadows"), 0x24e6_fd43);
        assert_eq!(joaat32("rtLodLightShadows"), 0x7eb7_28dd);
        assert_eq!(joaat32("rtDynamicShadows"), 0x8ef0_e277);
    }

    #[test]
    fn wave_d35_capture_decodes_known_and_unmapped_nonzero_0x6f8_fields() {
        let mut before = [0u8; BLOCK_SIZE];
        // Known mapped fields: directional_shadow_quality (0x4a0) = 2, resolution (0x654/0x658) = 1920x1080,
        // and Wave D3.6 newly decoded scattering_volume_quality (0x598) = 1, water_reflection_quality (0x5fc) = 2.
        before[0x4a0..0x4a4].copy_from_slice(&2i32.to_le_bytes());
        before[0x598..0x59c].copy_from_slice(&1i32.to_le_bytes());
        before[0x5fc..0x600].copy_from_slice(&2i32.to_le_bytes());
        before[0x654..0x658].copy_from_slice(&1920u32.to_le_bytes());
        before[0x658..0x65c].copy_from_slice(&1080u32.to_le_bytes());
        // Still-unmapped gap fields: 0x4a4 (fsrQuality), 0x510 (fsrSharpen), 0x64c (refreshRate.num)
        before[0x4a4..0x4a8].copy_from_slice(&2u32.to_le_bytes());
        before[0x510..0x514].copy_from_slice(&0.2f32.to_bits().to_le_bytes());
        before[0x64c..0x650].copy_from_slice(&60u32.to_le_bytes());

        let mut after = before;
        after[0x4a0..0x4a4].copy_from_slice(&1i32.to_le_bytes());

        let mut pre_g = BTreeMap::new();
        pre_g.insert(0x0700_1234, 1536u32);
        let mut post_g = BTreeMap::new();
        post_g.insert(0x0700_1234, 2048u32);

        let (txt, json, unmapped_cnt) = build_reports(
            &before,
            &after,
            0x1,
            Path::new("settings.ini"),
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            &pre_g,
            &post_g,
            &BTreeMap::new(),
            0,
            0,
            &[],
            &[],
        );
        assert_eq!(unmapped_cnt, 3);
        assert!(txt.contains("0x4a4: hex=0x00000002"));
        assert!(txt.contains("0x510:"));
        assert!(txt.contains("0.2000"));
        assert!(txt.contains("MAPPED(scattering_volume_quality, I32+4)"));
        assert!(txt.contains("MAPPED(water_reflection_quality, I32+4)"));
        assert!(txt.contains("MAPPED(directional_shadow_quality, I32+4)"));
        assert!(txt.contains("AFTER=0x00000001"));
        assert!(txt.contains("global +0x07001234: 0x00000600 (u32=1536"));
        assert!(txt.contains("-> 0x00000800 (u32=2048"));
        assert!(json.contains("\"unmapped_nonzero_count\": 3"));
        assert!(json.contains("\"offset\": \"0x4a4\""));

        let diffs = diff_blocks(&before, &after);
        assert_eq!(diffs, vec![(0x4a0, 2, 1)]);
    }

    #[test]
    fn wave_d36_capture_v2_decodes_0x9e_strings_and_rip_targets() {
        let plain = b"bounced_light_detail\0";
        let enc: Vec<u8> = plain
            .iter()
            .enumerate()
            .map(|(i, &b)| b ^ (((i + 1) * 0x9E) & 0xFF) as u8)
            .collect();
        assert_eq!(decode_0x9e(&enc), "bounced_light_detail");

        // Synthetic code at 0x1000000:
        //   48 8B 05 <disp>  -> reads .data global at 0x0700_0000 (disp = 0x0700_0000 - 0x0100_0007 = 0x05FF_FFF9)
        //   8B 81 F0 0C 00 00 -> reads manager + 0x848 + 0x4A8 (GI = 0x4A8)
        let mut code = Vec::new();
        code.extend_from_slice(&[0x48, 0x8B, 0x05]);
        code.extend_from_slice(&(0x05FF_FFF9i32).to_le_bytes());
        code.extend_from_slice(&[0x8B, 0x81]);
        code.extend_from_slice(&(0x0000_0CF0u32).to_le_bytes());
        code.extend_from_slice(&[0x90; 8]);
        let (offs, dglob, _rtabs) = scan_code_references(&code, 0x0100_0000);
        assert!(offs.contains(&0x4A8), "expected GI offset 0x4A8 in {offs:?}");
        assert!(dglob.contains(&0x0700_0000), "expected .data global 0x07000000 in {dglob:?}");
    }

    #[test]
    fn wave_d37_capture_v21_parses_live_tunable_table_and_formats_json() {
        let dict = rage_hash_dictionary();
        let h_club = joaat32("clubLightRange");
        let h_glint = joaat32("glintIntensity");
        let h_unknown = 0xDEAD_BEEFu32;
        let mut raw = Vec::new();
        for (h, v) in [(h_club, 24.5f32), (h_glint, 0.75f32), (h_unknown, 1.25f32)] {
            raw.extend_from_slice(&h.to_le_bytes());
            raw.extend_from_slice(&v.to_bits().to_le_bytes());
        }
        let entries = parse_tunable_entries(&raw, &dict);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].name.as_deref(), Some("clubLightRange"));
        assert!((entries[0].value - 24.5).abs() < 1e-6);
        assert_eq!(entries[1].name.as_deref(), Some("glintIntensity"));
        assert_eq!(entries[2].name, None);

        let txt = format_tunables_txt("13. TEST", 0x1234_0000, 3, &entries);
        assert!(txt.contains("captured=3, named=2"));
        assert!(txt.contains("name=clubLightRange"));
        assert!(txt.contains("24.500000"));
        let json = format_tunables_json(0x1234_0000, 3, &entries);
        assert!(json.contains("\"table_count\": 3"));
        assert!(json.contains("\"clubLightRange\""));
        assert!(json.contains("0xdeadbeef"));
    }
}
