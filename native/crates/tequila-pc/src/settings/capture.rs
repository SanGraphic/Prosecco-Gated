//! Wave D3.5-Capture / D3.6 Pre-Work: Live RAGE `0x6F8` `CSettings` struct,
//! `SettingsManager`, `parMember` reflection, and host hardware capture probe.
//!
//! Runs read-only, one-shot on boot `apply()` (plus lightweight byte diffs on
//! subsequent `apply()` calls) on a background thread so gameplay adds `0.0 ms`
//! frame-time overhead. Writes `<logs>/rage_cvar_capture.txt` and
//! `<logs>/rage_cvar_capture.json`.
//!
//! Kill-switch: `LARP_DUMP_RAGE_CVARS=0` (or `off`/`false`/`no`) disables all
//! capture work completely.

use std::collections::BTreeMap;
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
const MAX_DIFF_EVENTS: u32 = 32;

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
    first_before: [u8; BLOCK_SIZE],
    last_after: [u8; BLOCK_SIZE],
}

static ENABLED: OnceLock<bool> = OnceLock::new();
static CAPTURED: Mutex<Option<CaptureState>> = Mutex::new(None);
static APPLY_SEQ: AtomicU32 = AtomicU32::new(0);

/// Whether live RAGE cvar/struct capture is enabled (default ON; `0`/`off`/`false`/`no` disables).
pub(super) fn enabled() -> bool {
    *ENABLED.get_or_init(|| parse_enabled(std::env::var(ENV_VAR).ok().as_deref()))
}

fn parse_enabled(val: Option<&str>) -> bool {
    match val.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off" | "false" | "no") => false,
        _ => true,
    }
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
            let _ = writeln!(txt, "  Sibling at manager+{:#x}: {} dword diffs vs current:", sib.offset_in_manager, sib.diffs_vs_current.len());
            for &(off, a, b) in sib.diffs_vs_current.iter().take(64) {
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

/// Called from `settings/mod.rs::apply()` with stack copies of the `0x6F8` block
/// BEFORE and AFTER `applying()`. Never blocks gameplay; writes on a background thread.
pub(super) fn on_apply(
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
    let seq = APPLY_SEQ.fetch_add(1, Relaxed) + 1;
    let mut guard = CAPTURED.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        let out_dir = resolve_output_dir(settings_path);
        let out_txt = out_dir.join("rage_cvar_capture.txt");
        let out_json = out_dir.join("rage_cvar_capture.json");
        *guard = Some(CaptureState {
            out_txt: out_txt.clone(),
            first_before: *before,
            last_after: *after,
        });
        drop(guard);

        // Snapshot manager siblings & parMember memory synchronously (microseconds, safe while manager lives),
        // then offload all formatting, DXGI/WinMM queries, and file writes to a 1-shot background thread.
        let siblings = scan_manager_siblings(manager, current_at, before);
        let dict = rage_hash_dictionary();
        let par_lines = capture_parmember_windows(base, &dict);
        let before_copy = *before;
        let after_copy = *after;
        let sp = settings_path.to_path_buf();
        let _ = std::thread::Builder::new().name("rage-cvar-capture".into()).spawn(move || {
            let dxgi = capture_dxgi_inventory();
            let audio = capture_audio_inventory();
            let (txt, json, unmapped_cnt) =
                build_reports(&before_copy, &after_copy, flag, &sp, &catalog, &siblings, &par_lines, &dxgi, &audio);
            let _ = std::fs::create_dir_all(out_txt.parent().unwrap_or_else(|| Path::new(".")));
            match (std::fs::write(&out_txt, &txt), std::fs::write(&out_json, &json)) {
                (Ok(()), Ok(())) => tracing::info!(
                    "RAGE_CVAR_CAPTURE wrote {} and {} (block={}B unmapped_nonzero={} siblings={} catalog={})",
                    out_txt.display(),
                    out_json.display(),
                    BLOCK_SIZE,
                    unmapped_cnt,
                    siblings.len(),
                    catalog.len()
                ),
                (a, b) => tracing::warn!("RAGE_CVAR_CAPTURE write failed: txt={a:?} json={b:?}"),
            }
        });
        return;
    }

    if seq > MAX_DIFF_EVENTS {
        return;
    }
    let st = guard.as_mut().unwrap();
    let diffs_last = diff_blocks(&st.last_after, after);
    if diffs_last.is_empty() {
        return;
    }
    let diffs_boot = diff_blocks(&st.first_before, after);
    st.last_after = *after;
    let out_txt = st.out_txt.clone();
    drop(guard);

    let map = known_offset_map();
    let mut entry = format!("\n=== LIVE APPLY #{seq} DIFF (flag={flag:#x}, changed_vs_prev={}, changed_vs_boot={}) ===\n", diffs_last.len(), diffs_boot.len());
    let mut summary = Vec::new();
    for (off, a, b) in diffs_last {
        let who = map.get(&off).map_or("UNMAPPED", |v| v.0);
        let _ = writeln!(
            entry,
            "  0x{off:03x} ({who:38}): {a:#010x} (f={:.3}) -> {b:#010x} (f={:.3})",
            f32::from_bits(a),
            f32::from_bits(b)
        );
        summary.push(format!("0x{off:03x}({who}):{a:#x}->{b:#x}"));
    }
    tracing::info!("RAGE_CVAR_DIFF apply#{seq}: {}", summary.join(", "));
    let _ = std::thread::Builder::new().name("rage-cvar-diff".into()).spawn(move || {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&out_txt) {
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
        assert!(parse_enabled(None));
        assert!(parse_enabled(Some("")));
        assert!(parse_enabled(Some("1")));
        assert!(parse_enabled(Some("on")));
        assert!(!parse_enabled(Some("0")));
        assert!(!parse_enabled(Some("off")));
        assert!(!parse_enabled(Some("FALSE")));
        assert!(!parse_enabled(Some("no")));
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
        // Known mapped fields: directional_shadow_quality (0x4a0) = 2, resolution (0x654/0x658) = 1920x1080
        before[0x4a0..0x4a4].copy_from_slice(&2i32.to_le_bytes());
        before[0x654..0x658].copy_from_slice(&1920u32.to_le_bytes());
        before[0x658..0x65c].copy_from_slice(&1080u32.to_le_bytes());
        // Unmapped gap fields: 0x4a4 = 2 (GI res candidate), 0x598 = 1.5f, 0x5fc = 3
        before[0x4a4..0x4a8].copy_from_slice(&2u32.to_le_bytes());
        before[0x598..0x59c].copy_from_slice(&1.5f32.to_bits().to_le_bytes());
        before[0x5fc..0x600].copy_from_slice(&3u32.to_le_bytes());

        let mut after = before;
        after[0x4a0..0x4a4].copy_from_slice(&1i32.to_le_bytes());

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
        );
        assert_eq!(unmapped_cnt, 3);
        assert!(txt.contains("0x4a4: hex=0x00000002"));
        assert!(txt.contains("0x598:"));
        assert!(txt.contains("1.5000"));
        assert!(txt.contains("0x5fc: hex=0x00000003"));
        assert!(txt.contains("MAPPED(directional_shadow_quality, I32+4)"));
        assert!(txt.contains("AFTER=0x00000001"));
        assert!(json.contains("\"unmapped_nonzero_count\": 3"));
        assert!(json.contains("\"offset\": \"0x4a4\""));

        let diffs = diff_blocks(&before, &after);
        assert_eq!(diffs, vec![(0x4a0, 2, 1)]);
    }
}
