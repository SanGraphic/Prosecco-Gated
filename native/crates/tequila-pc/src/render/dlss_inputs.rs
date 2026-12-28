//! What DLSS is handed, made fit for it: numbers that are none, texels that are none, the masks that say where the picture of now counts, and a
//! picture made large without it for the few frames that Ray Reconstruction has no surfaces for.
//!
//! A number that is none in the picture or in how it moved is spread by DLSS over its block and stays in its history: small black squares that take
//! frames to fade. The engine's own textures are never written; DLSS reads copies. From Tequila's `crates/larp-gpu/src/dlss.rs` and its
//! `sanitize.rs`, `bias_mask.rs`, `mask_combine.rs` and `menu.rs`, parts of them after larp-more-better, VODKA and LarpCity (GPL-3.0-or-later).
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::dlss::{held, still_in_use};
use super::passes::{Is, Pass, plain, texture, turn, turn_pair};
use super::textures::Tex;

/// An option that is on unless its variable says otherwise.
pub(super) fn unless_off(value: Option<&str>) -> bool {
    !value.map(str::trim).is_some_and(|v| ["0", "off", "false", "no"].iter().any(|off| v.eq_ignore_ascii_case(off)))
}

pub(super) fn says(name: &str) -> bool {
    unless_off(std::env::var(name).ok().as_deref())
}

// ---- Numbers -------------------------------------------------------------------------------------------------------------------------------

/// The numbers beside a picture. One bad one would stay in the history for good.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Numbers {
    pub(super) jitter: [f32; 2],
    pub(super) vectors_scale: [f32; 2],
    pub(super) milliseconds: f32,
    pub(super) before_exposure: f32,
}

impl Numbers {
    pub(super) fn sound(self) -> Numbers {
        Numbers {
            jitter: self.jitter.map(|j| if j.is_finite() { j } else { 0.0 }),
            vectors_scale: self.vectors_scale.map(|s| if s.is_finite() && s != 0.0 { s } else { 1.0 }),
            milliseconds: if self.milliseconds.is_finite() && self.milliseconds >= 0.0 { self.milliseconds } else { 16.667 },
            before_exposure: if self.before_exposure.is_finite() && self.before_exposure > 0.0 { self.before_exposure } else { 1.0 },
        }
    }
}

// ---- Which mask ----------------------------------------------------------------------------------------------------------------------------

/// `LARP_DLSS_BIAS_MASK`: whose mask DLSS goes by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Masks {
    /// The engine's; for Ray Reconstruction one by how bright the picture is where the engine has none.
    Auto,
    None,
    /// Only the engine's first one, as it is.
    Engine,
    /// Only the one by how bright the picture is, for Ray Reconstruction.
    Bright,
}

impl Masks {
    fn of(value: &str) -> Masks {
        match value.trim().to_ascii_lowercase().as_str() {
            "0" | "off" | "false" => Masks::None,
            "title" => Masks::Engine,
            "fallback" => Masks::Bright,
            _ => Masks::Auto,
        }
    }

    pub(super) fn now() -> Masks {
        static MASKS: OnceLock<Masks> = OnceLock::new();
        *MASKS.get_or_init(|| Masks::of(&std::env::var("LARP_DLSS_BIAS_MASK").unwrap_or_default()))
    }

    /// Whether the engine's two masks are wanted: where light of its own is, and what is seen through.
    pub(super) fn wants(self) -> [bool; 2] {
        static BOTH: OnceLock<bool> = OnceLock::new();
        let both = *BOTH.get_or_init(|| says("LARP_DLSS_MASK_COMBINE"));
        [matches!(self, Masks::Auto | Masks::Engine), self == Masks::Auto && both]
    }

    /// Whether Ray Reconstruction's mask is made though the engine has none.
    pub(super) fn by_brightness(self) -> bool {
        matches!(self, Masks::Auto | Masks::Bright)
    }
}

/// The format a mask of the engine's is read in, if it is one.
pub(super) fn mask_format(tex: &Tex, render: [u32; 2]) -> Option<DXGI_FORMAT> {
    let large = tex.title.width >= u64::from(render[0]) && tex.title.height >= render[1] && !tex.title.volume();
    let format = plain(DXGI_FORMAT(tex.format as i32));
    (large && matches!(format, DXGI_FORMAT_R8_UNORM | DXGI_FORMAT_R16_UNORM | DXGI_FORMAT_R16_FLOAT | DXGI_FORMAT_R32_FLOAT)).then_some(format)
}

// ---- Our programs and textures -------------------------------------------------------------------------------------------------------------

/// A format that can hold a number that is none, as it is read and written.
fn of_numbers(format: u32) -> Option<DXGI_FORMAT> {
    let format = plain(DXGI_FORMAT(format as i32));
    let can = matches!(
        format,
        DXGI_FORMAT_R11G11B10_FLOAT
            | DXGI_FORMAT_R16G16B16A16_FLOAT
            | DXGI_FORMAT_R32G32B32A32_FLOAT
            | DXGI_FORMAT_R16G16_FLOAT
            | DXGI_FORMAT_R32G32_FLOAT
            | DXGI_FORMAT_R16_FLOAT
            | DXGI_FORMAT_R32_FLOAT
    );
    can.then_some(format)
}

type Kind = ([u32; 2], DXGI_FORMAT);

#[derive(Default)]
struct Made {
    clean: Option<Pass>,
    clean_pair: Option<Pass>,
    mask: Option<Pass>,
    large: Option<Pass>,
    /// The picture, how it moved, the mask.
    textures: [Option<(Kind, ID3D12Resource)>; 3],
    /// Those that lists on their way may still use.
    left: Vec<(Instant, ID3D12Resource)>,
}

// SAFETY: D3D12's objects are free-threaded.
unsafe impl Send for Made {}

static MADE: Mutex<Option<Made>> = Mutex::new(None);

const PROGRAMS: [&[u8]; 4] = [
    include_bytes!("../../shaders/clean.dxil"),
    include_bytes!("../../shaders/clean_pair.dxil"),
    include_bytes!("../../shaders/mask.dxil"),
    include_bytes!("../../shaders/plain.dxil"),
];

impl Made {
    /// One of the textures, of this kind; it lies at home. (One is enough: the queue runs a frame's lists behind those of the frame before.)
    fn texture(&mut self, device: &ID3D12Device, which: usize, kind: Kind) -> Result<ID3D12Resource, String> {
        self.left.retain(|(since, _)| still_in_use(*since));
        if let Some((_, there)) = self.textures[which].as_ref().filter(|(of, _)| *of == kind) {
            return Ok(there.clone());
        }
        let made = texture(device, kind.0, kind.1)?;
        self.left.extend(self.textures[which].replace((kind, made.clone())).map(|(_, old)| (Instant::now(), old)));
        Ok(made)
    }
}

fn once<T>(what: &str, done: Result<T, String>) -> Option<T> {
    static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
    done.inspect_err(|why| {
        let (mut said, line) = (held(&SAID), format!("{what}: {why}"));
        if said.len() < 10 && !said.contains(&line) {
            tracing::warn!("upscaler: {line}");
            said.push(line);
        }
    })
    .ok()
}

/// Makes the programs before a picture needs them.
pub(super) fn ahead(device: &ID3D12Device) {
    static READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if READY.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let mut made = held(&MADE);
    let made = made.get_or_insert_default();
    let [clean, clean_pair, mask, large] = PROGRAMS;
    let all = [
        (&mut made.clean, clean, 3, 1, 1),
        (&mut made.clean_pair, clean_pair, 3, 2, 2),
        (&mut made.mask, mask, 7, 2, 1),
        (&mut made.large, large, 4, 1, 1),
    ];
    for (pass, code, constants, reads, writes) in all {
        if pass.is_none() {
            *pass = once("a program of ours", Pass::new(device, code, constants, reads, writes));
        }
    }
    if made.clean.is_some() && made.clean_pair.is_some() && made.mask.is_some() && made.large.is_some() {
        READY.store(true, std::sync::atomic::Ordering::Release);
    }
}

fn input_barriers(list: &ID3D12GraphicsCommandList7, inputs: [Option<&ID3D12Resource>; 2], writing: bool) {
    static BATCH: OnceLock<bool> = OnceLock::new();
    let batch = *BATCH.get_or_init(|| says("LARP_PC_DLSS_SANITIZE_BATCH"));
    let home = if batch { Is::Input } else { Is::Home };
    let (from, to) = if writing { (home, Is::Written) } else { (Is::Written, home) };
    if batch {
        turn_pair(list, inputs, from, to);
    } else {
        inputs.into_iter().flatten().for_each(|t| turn(list, t, from, to));
    }
}

/// Whether DLSS reads copies without what is no number (`LARP_DLSS_SANITIZE`), and whether a broken colour takes those around it and not black
/// (`LARP_DLSS_SANITIZE_FILL`).
fn cleans() -> (bool, bool) {
    static ON: OnceLock<(bool, bool)> = OnceLock::new();
    *ON.get_or_init(|| (says("LARP_DLSS_SANITIZE"), says("LARP_DLSS_SANITIZE_FILL")))
}

/// The same for FSR and XeSS (`LARP_UPSCALER_SANITIZE`).
pub(super) fn cleans_for_others() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| says("LARP_UPSCALER_SANITIZE"))
}

/// Records copies of the picture and of how it moved without what is no number, of these corners of them. None: it is read as it is. The textures
/// are at home, and so are the copies.
pub(super) fn clean(device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, of: [(&Arc<Tex>, [u32; 2]); 2], holds: &mut Vec<super::recorder::Retained>) -> [Option<ID3D12Resource>; 2] {
    let (on, fill) = cleans();
    if !on {
        return [None, None];
    }
    clean_with(device, list, of, fill, holds)
}

fn clean_with(device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, of: [(&Arc<Tex>, [u32; 2]); 2], fill: bool, holds: &mut Vec<super::recorder::Retained>) -> [Option<ID3D12Resource>; 2] {
    static PAIR: OnceLock<bool> = OnceLock::new();
    ahead(device);
    let mut made = held(&MADE);
    let Some(made) = made.as_mut() else { return [None, None] };
    let mut copies = [0, 1].map(|i| {
        let (tex, _) = of[i];
        let format = of_numbers(tex.format)?;
        let size = [tex.title.width as u32, tex.title.height];
        Some((once("a clean copy", made.texture(device, i, (size, format)))?, format))
    });
    let areas = of.map(|(t, a)| [a[0].min(t.title.width as u32), a[1].min(t.title.height)]);
    let flags = 1 | if fill { 2 } else { 0 };
    if let ([Some((color, cf)), Some((vectors, vf))], Some(pass)) = (&copies, &mut made.clean_pair)
        && areas[0] == areas[1]
        && *PAIR.get_or_init(|| says("LARP_DLSS_CLEAN_PAIR"))
    {
        let area = areas[0];
        let reads = [Some((&of[0].0.resource, *cf)), Some((&of[1].0.resource, *vf))];
        let writes = [(color, *cf), (vectors, *vf)];
        if pass.pin(holds, &reads, &writes).is_ok() {
            let inputs = [Some(color), Some(vectors)];
            input_barriers(list, inputs, true);
            pass.run(device, list, &[area[0], area[1], flags], &reads, &writes, area.map(|s| s.div_ceil(8)));
            input_barriers(list, inputs, false);
            return copies.map(|c| c.map(|c| c.0));
        }
    }
    let Some(pass) = &mut made.clean else { return [None, None] };
    let mut pinned = [false; 2];
    for (i, entry) in copies.iter_mut().enumerate() {
        let Some((copy, format)) = entry.as_ref() else { continue };
        let reads = [Some((&of[i].0.resource, *format))];
        let writes = [(copy, *format)];
        if pass.pin(holds, &reads, &writes).is_err() {
            *entry = None;
            continue;
        }
        pinned[i] = true;
    }
    let inputs = copies.each_ref().map(|c| c.as_ref().map(|(t, _)| t));
    input_barriers(list, inputs, true);
    for (i, entry) in copies.iter().enumerate() {
        let Some((copy, format)) = entry.as_ref() else { continue };
        if !pinned[i] {
            continue;
        }
        let area = areas[i];
        let words = [area[0], area[1], if i == 0 { flags } else { 0 }];
        let reads = [Some((&of[i].0.resource, *format))];
        let writes = [(copy, *format)];
        pass.run(device, list, &words, &reads, &writes, area.map(|s| s.div_ceil(8)));
    }
    input_barriers(list, inputs, false);
    copies.map(|c| c.map(|c| c.0))
}

/// Records the engine's two masks as the one of nought and one that DLSS takes. The textures are at home, and so is the mask.
pub(super) fn mask(device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, light: Option<&Arc<Tex>>, through: &Arc<Tex>, render: [u32; 2], holds: &mut Vec<super::recorder::Retained>) -> Option<ID3D12Resource> {
    ahead(device);
    let seen = |tex: &'_ Arc<Tex>| mask_format(tex, render);
    let through_as = seen(through)?;
    let light = match light {
        Some(light) => Some((light, seen(light)?)),
        None => None,
    };
    let mut made = held(&MADE);
    let made = made.as_mut()?;
    let one = once("a mask", made.texture(device, 2, (render, DXGI_FORMAT_R8_UNORM)))?;
    let pass = made.mask.as_mut()?;
    let last = render.map(|s| s - 1);
    let words = [render[0], render[1], last[0], last[1], last[0], last[1], if light.is_none() { 2 } else { 0 }];
    let reads = [light.map(|(tex, format)| (&tex.resource, format)), Some((&through.resource, through_as))];
    pass.pin(holds, &reads, &[(&one, DXGI_FORMAT_R8_UNORM)]).ok()?;
    turn(list, &one, Is::Home, Is::Written);
    pass.run(device, list, &words, &reads, &[(&one, DXGI_FORMAT_R8_UNORM)], render.map(|s| s.div_ceil(8)));
    turn(list, &one, Is::Written, Is::Home);
    Some(one)
}

/// Records the picture, as large as it is wanted, into `out`, which is being written. `false`: it cannot be.
pub(super) fn large(device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, color: &Arc<Tex>, out: (&ID3D12Resource, DXGI_FORMAT), render: [u32; 2], output: [u32; 2], holds: &mut Vec<super::recorder::Retained>) -> bool {
    if &color.resource == out.0 || render.contains(&0) || output.contains(&0) || color.title.volume()
        || u64::from(render[0]) > color.title.width || render[1] > color.title.height {
        return false;
    }
    // SAFETY: both resources and the device are live references held by the recorder.
    let (src, dest) = unsafe { (color.resource.GetDesc(), out.0.GetDesc()) };
    let valid = |d: &D3D12_RESOURCE_DESC, [w, h]: [u32; 2], f| {
        d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D && d.SampleDesc.Count == 1 && d.DepthOrArraySize == 1
            && d.Width >= u64::from(w) && d.Height >= h && plain(d.Format) == f
            && matches!(f, DXGI_FORMAT_R16G16B16A16_FLOAT | DXGI_FORMAT_R11G11B10_FLOAT | DXGI_FORMAT_R32G32B32A32_FLOAT
                | DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R10G10B10A2_UNORM)
    };
    let format = plain(DXGI_FORMAT(color.format as i32));
    if !valid(&src, render, format) || !valid(&dest, output, out.1)
        || src.Flags.contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE)
        || !dest.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS) {
        return false;
    }
    // An actual GPU loss must still reach the device-removal diagnostics.
    if unsafe { device.GetDeviceRemovedReason() }.is_err() { return false; }
    ahead(device);
    let mut made = held(&MADE);
    let Some(pass) = made.as_mut().and_then(|m| m.large.as_mut()) else { return false };
    let seen = (&color.resource, format);
    if pass.pin(holds, &[Some(seen)], &[out]).is_err() { return false; }
    pass.run(device, list, &[output[0], output[1], render[0], render[1]], &[Some(seen)], &[out], output.map(|s| s.div_ceil(8)));
    true
}

#[cfg(test)]
#[path = "dlss_inputs_tests.rs"]
mod tests;
