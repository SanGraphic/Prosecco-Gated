//! Camera-derived specular motion for Ray Reconstruction (`LARP_RR_MOTION=0` disables).
//! Based on Darner 759c473d, by trustno1-coder (GPL-3.0-or-later).
//! Gate 0 VRAM/overlap guard: `RR_OBJECTS` rigid-body pools are intentionally omitted on 6 GB GPUs
//! so frame overlap remains active and VRAM overhead stays minimal (3× R32G32F slots only when RR is ON).
use super::*;
use crate::render::passes::Seen;
use crate::render::recorder::Retained;

const PROGRAM: &[u8] = include_bytes!("../../../shaders/rr_motion.dxil");
const WORDS: usize = 40;
const FORMAT: DXGI_FORMAT = DXGI_FORMAT_R32G32_FLOAT;
const OUTPUT_SLOTS: usize = 3;
const ROUGH: [f32; 2] = [0.45, 0.65];

#[derive(Default)]
struct Made {
    pass: Option<Pass>,
    // Each output belongs to the descriptor lease retained through NGX's read.
    output: Vec<Option<([u32; 2], ID3D12Resource)>>,
    /// Retired outputs kept alive until in-flight GPU work finishes (`still_in_use`).
    left: Vec<(Instant, ID3D12Resource)>,
}

// SAFETY: D3D12's objects are free-threaded; the mutex serializes reservations.
unsafe impl Send for Made {}

static MADE: Mutex<Option<Made>> = Mutex::new(None);

/// Releases all `R32G32_FLOAT` specular motion textures once RR is turned off, retiring them safely via `still_in_use`.
pub(super) fn forget() {
    if let Some(made) = held(&MADE).as_mut() {
        made.left.retain(|(since, _)| still_in_use(*since));
        for slot in &mut made.output {
            if let Some((_, tex)) = slot.take() {
                made.left.push((Instant::now(), tex));
            }
        }
    }
}

#[cfg(test)]
pub(super) fn has_outputs() -> bool {
    held(&MADE).as_ref().is_some_and(|m| m.output.iter().any(Option::is_some))
}

/// Resolve the selected camera against the actual guide surfaces. A camera merely
/// selected from the freshness window is insufficient for reprojection.
pub(in crate::render) fn exact(found: &Found, render: [u32; 2], jitter: [f32; 2], frame: u64) -> Option<(u64, View)> {
    // The late material guides pair distance with their own surface, not opaque depth.
    if found.water.is_some() || found.glass.is_some() {
        return None;
    }
    let view = found.view.filter(|v| v.moved(jitter, render))?;
    let told = held(&TOLD);
    let surfaces = told.surfaces.iter().find(|s| s.depth == found.depth.id && s.size == render)?;
    if frame.abs_diff(surfaces.frame) > 1 {
        return None;
    }
    told.cameras
        .iter()
        .rev()
        .find(|c| c.frame == surfaces.frame && c.depth == found.depth.id && c.size == render && c.view == view)
        .map(|c| (c.frame, c.view))
}

fn times(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..4).map(|k| a[r][k] * b[k][c]).sum()))
}

fn to_before(now: &View, before: &View) -> Matrix {
    let p = &now.projection;
    let (near, bias) = (p[3][2], p[2][2]);
    let back = [[1.0 / p[0][0], 0.0, 0.0, 0.0], [0.0, 1.0 / p[1][1], 0.0, 0.0], [0.0, 0.0, 0.0, 1.0 / near], [0.0, 0.0, -1.0, bias / near]];
    let mut turned = times(&now.back, &before.turned);
    for (axis, to) in turned[3][..3].iter_mut().enumerate() {
        *to = (0..3).map(|i| (now.eye[i] - before.eye[i]) * before.turned[i][axis]).sum();
    }
    times(&times(&back, &turned), &before.projection)
}

fn words(render: [u32; 2], now: &View, before: &View, scale: [f32; 2]) -> Result<[u32; WORDS], String> {
    let p = &now.projection;
    let scaled = [0, 1].map(|i| scale[i] / render[i].max(1) as f32);
    let moved = to_before(now, before);
    if render.contains(&0) || scaled.iter().any(|s| !s.is_finite() || *s == 0.0) || moved.iter().flatten().any(|v| !v.is_finite()) {
        return Err("invalid RR motion projection or scale".into());
    }
    let mut w = [0; WORDS];
    w[..2].copy_from_slice(&render);
    let numbers = scaled.into_iter().chain(now.jitter).chain([p[2][2], p[3][2], p[0][0], p[1][1]]).chain(ROUGH);
    let numbers = numbers.chain(moved.into_iter().flatten()).chain(now.turned[..3].iter().flatten().copied());
    w[2..].iter_mut().zip(numbers).for_each(|(w, n)| *w = n.to_bits());
    Ok(w)
}

pub(in crate::render) struct From<'a> {
    pub(in crate::render) depth: Seen<'a>,
    pub(in crate::render) vectors: Seen<'a>,
    pub(in crate::render) guides: &'a Guides,
}

pub(in crate::render) fn record(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList7,
    from: From<'_>,
    (now, before): (&View, &View),
    scale: [f32; 2],
    render: [u32; 2],
    holds: &mut Vec<Retained>,
) -> Result<ID3D12Resource, String> {
    let mut made = held(&MADE);
    let Made { pass, output, left } = made.get_or_insert_default();
    left.retain(|(since, _)| still_in_use(*since));
    if pass.is_none() {
        *pass = Some(Pass::new(device, PROGRAM, WORDS as u32, 4, 1)?);
    }
    let pass = pass.as_mut().ok_or("no RR motion program")?;
    let words = words(render, now, before, scale)?;
    let slot = pass.reserve()?;
    let index = slot.index();
    if index >= OUTPUT_SLOTS {
        return Err("RR motion texture pool is still in flight".into());
    }
    output.resize_with(output.len().max(index + 1), || None);
    if output[index].as_ref().is_none_or(|(size, _)| *size != render) {
        if let Some((_, old)) = output[index].take() {
            left.push((Instant::now(), old));
        }
        output[index] = Some((render, texture(device, render, FORMAT)?));
    }
    let (_, to) = output[index].as_ref().ok_or("no RR motion texture")?;
    let [_, _, facing, far] = from.guides.seen();
    let reads = [Some(from.depth), Some(from.vectors), Some(far), Some(facing)];
    let resources = reads
        .iter()
        .flatten()
        .map(|(r, _)| (*r).clone())
        .chain(from.guides.surfaces[..2].iter().cloned())
        .chain(from.guides.mask.iter().cloned())
        .chain(std::iter::once(to.clone()))
        .collect();
    holds.push(Retained::Reflections { _slot: slot, _resources: resources });
    turn(list, to, Is::Home, Is::Written);
    let groups = render.map(|s| s.div_ceil(8));
    pass.run(device, list, &words, &reads, &[(to, FORMAT)], groups);
    static CAMERA_RECORDED: AtomicBool = AtomicBool::new(false);
    if !CAMERA_RECORDED.swap(true, Relaxed) {
        tracing::info!(render = ?render, "V72_RR specular motion recorded");
    }
    turn(list, to, Is::Written, Is::Home);
    Ok(to.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(eye: [f32; 3]) -> View {
        let identity = std::array::from_fn(|r| std::array::from_fn(|c| if r == c { 1.0 } else { 0.0 }));
        View {
            turned: identity,
            back: identity,
            eye,
            jitter: [0.0; 2],
            projection: [[2.0, 0.0, 0.0, 0.0], [0.0, 3.0, 0.0, 0.0], [0.0, 0.0, 0.0, -1.0], [0.0, 0.0, 0.125, 0.0]],
        }
    }

    #[test]
    fn v726_motion_identity_and_translation() {
        let before = view([0.0; 3]);
        let identity = to_before(&before, &before);
        for (r, row) in identity.iter().enumerate() {
            for (c, value) in row.iter().enumerate() {
                assert!((value - if r == c { 1.0 } else { 0.0 }).abs() < 1e-6);
            }
        }
        let now = view([1.0, 0.0, 0.0]);
        let translated = to_before(&now, &before);
        assert_eq!(0.125 * translated[2][0] + translated[3][0], 2.0);
        assert_eq!(translated[0][0], 1.0);
    }

    #[test]
    fn v726_motion_checks_extent_and_vector_scale() {
        let now = view([0.0; 3]);
        let packed = words([640, 480], &now, &now, [320.0, -240.0]).unwrap();
        assert_eq!(packed[..4], [640, 480, 0.5f32.to_bits(), (-0.5f32).to_bits()]);
        assert!(words([0, 480], &now, &now, [1.0, 1.0]).is_err());
        assert!(words([640, 480], &now, &now, [1.0, 0.0]).is_err());
    }
}
