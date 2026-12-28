// Beer / larp-more-better v0.8.0 (b72e757), adapted for Prosecco. GPL-3.0-or-later.
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::HostList;

use super::super::distance::depth_view;
use super::super::energy::{
    ComputePass, OutputState, Prepared, ReadView, WriteView, cached_pass, check_extent,
    check_texture, groups, texture_desc,
};
use super::super::hit::Camera;
use super::{Target, glass::REFLECTOR_FORMAT};

const FORMAT: DXGI_FORMAT = DXGI_FORMAT_R32G32_FLOAT;
const NORMALS: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;
const ROOT: &str =
    "RootConstants(num32BitConstants=40, b0), DescriptorTable(SRV(t0, numDescriptors=5), UAV(u0))";
static PASS: OnceLock<Result<ComputePass, &'static str>> = OnceLock::new();
static MOTION: Target = Target::new();

type Matrix = [[f32; 4]; 4];

#[derive(Clone, Copy, Default)]
pub(crate) enum HitBinding {
    #[default]
    Keep,
    Null,
}

pub(crate) struct Inputs<'a> {
    pub scene_depth: &'a ID3D12Resource,
    pub reflector: Option<&'a ID3D12Resource>,
    pub primary_motion: &'a ID3D12Resource,
    pub hit_distance: &'a ID3D12Resource,
    pub normals: &'a ID3D12Resource,
}

pub(crate) struct Params<'a> {
    pub current: &'a Camera,
    pub previous: &'a Camera,
    pub motion_scale_uv: [f32; 2],
    pub hit_binding: HitBinding,
}

pub(crate) struct Bindings<'a> {
    pub motion: ID3D12Resource,
    pub hit_distance: Option<&'a ID3D12Resource>,
}

pub(crate) fn prepare() -> Result<(), &'static str> {
    pass().map(|_| ())
}

fn pass() -> Result<&'static ComputePass, &'static str> {
    cached_pass(&PASS, ROOT, "#define finite(x) ((asuint(x) & 0x7f800000u) != 0x7f800000u)", SOURCE)
}

pub(super) fn clear() {
    MOTION.clear();
}

/// Records camera reprojection and selects which hit guide the RR evaluation binds alongside it.
pub(crate) fn record<'a>(
    list: &HostList,
    inputs: Inputs<'a>,
    render: [u32; 2],
    params: Params<'_>,
) -> Result<Bindings<'a>, &'static str> {
    let hit_distance =
        matches!(params.hit_binding, HitBinding::Keep).then_some(inputs.hit_distance);
    let (reads, words) = bindings(inputs, render, params)?;
    let motion = output(render)?;
    plan_bindings(reads, words, render, &motion)?.record(list);
    Ok(Bindings {
        motion,
        hit_distance,
    })
}

pub(crate) fn output(render: [u32; 2]) -> Result<ID3D12Resource, &'static str> {
    MOTION.acquire(render, FORMAT)
}

pub(crate) fn plan_into<'a>(
    inputs: Inputs<'a>,
    render: [u32; 2],
    params: Params<'_>,
    motion: &'a ID3D12Resource,
) -> Result<Prepared<'a, 5, 1, 40>, &'static str> {
    let (reads, words) = bindings(inputs, render, params)?;
    plan_bindings(reads, words, render, motion)
}

fn bindings<'a>(
    inputs: Inputs<'a>,
    render: [u32; 2],
    params: Params<'_>,
) -> Result<([ReadView<'a>; 5], [u32; 40]), &'static str> {
    check_extent(render)?;
    let scene_depth = depth_view(inputs.scene_depth, render)?;
    let reflector = if let Some(reflector) = inputs.reflector {
        check_texture(reflector, render, REFLECTOR_FORMAT)?;
        ReadView::texture(reflector, REFLECTOR_FORMAT)
    } else {
        depth_view(inputs.scene_depth, render)?
    };
    let primary_format = texture_desc(inputs.primary_motion, render)?.Format;
    if !matches!(
        primary_format,
        DXGI_FORMAT_R16G16_FLOAT | DXGI_FORMAT_R32G32_FLOAT
    ) {
        return Err("raw reflection primary motion format is invalid");
    }
    check_texture(inputs.hit_distance, render, DXGI_FORMAT_R16_FLOAT)?;
    check_texture(inputs.normals, render, NORMALS)?;
    let words = constants(
        render,
        params.current,
        params.previous,
        params.motion_scale_uv,
    )?;
    let reads = [
        reflector,
        ReadView::texture(inputs.primary_motion, primary_format),
        ReadView::texture(inputs.hit_distance, DXGI_FORMAT_R16_FLOAT),
        ReadView::texture(inputs.normals, NORMALS),
        scene_depth,
    ];
    Ok((reads, words))
}

fn plan_bindings<'a>(
    reads: [ReadView<'a>; 5],
    words: [u32; 40],
    render: [u32; 2],
    motion: &'a ID3D12Resource,
) -> Result<Prepared<'a, 5, 1, 40>, &'static str> {
    let writes = [WriteView::texture(motion, render, FORMAT)?];
    pass()?.plan(reads, writes, words, groups(render, 8), OutputState::Read)
}

fn constants(
    render: [u32; 2],
    current: &Camera,
    previous: &Camera,
    motion_scale_uv: [f32; 2],
) -> Result<[u32; 40], &'static str> {
    let clip_to_previous =
        reprojection(current, previous).ok_or("raw reflection camera reprojection is invalid")?;
    let scale = [current.projection[0][0], current.projection[1][1]];
    let bias = current.projection[2][2];
    let depth_scale = current.projection[3][2];
    if !motion_scale_uv.iter().all(|x| x.is_finite() && *x != 0.0)
        || !scale.iter().all(|x| x.is_finite() && *x > 0.0)
        || !current.jitter.iter().all(|x| x.is_finite())
        || !bias.is_finite()
        || !depth_scale.is_finite()
        || depth_scale <= 0.0
    {
        return Err("raw reflection motion camera scale or jitter is invalid");
    }
    let mut words = [0; 40];
    words[..2].copy_from_slice(&render);
    words[2..4].copy_from_slice(&motion_scale_uv.map(f32::to_bits));
    words[4..6].copy_from_slice(&current.jitter.map(f32::to_bits));
    words[6..12]
        .copy_from_slice(&[bias, depth_scale, scale[0], scale[1], 0.45, 0.65].map(f32::to_bits));
    for (out, value) in words[12..28]
        .iter_mut()
        .zip(clip_to_previous.iter().flatten())
    {
        *out = value.to_bits();
    }
    for (out, value) in words[28..40]
        .iter_mut()
        .zip(current.world_to_view[..3].iter().flatten())
    {
        *out = value.to_bits();
    }
    Ok(words)
}

fn reprojection(current: &Camera, previous: &Camera) -> Option<Matrix> {
    let multiply = |a: &Matrix, b: &Matrix| -> Matrix {
        std::array::from_fn(|r| std::array::from_fn(|c| (0..4).map(|k| a[r][k] * b[k][c]).sum()))
    };
    let mut relative = multiply(&current.view_to_world, &previous.world_to_view);
    let eye_delta: [f32; 3] = std::array::from_fn(|i| previous.position[i] - current.position[i]);
    for (axis, out) in relative[3][..3].iter_mut().enumerate() {
        *out = (0..3)
            .map(|i| eye_delta[i] * previous.world_to_view[i][axis])
            .sum();
    }
    let inverse = invert(current.projection)?;
    let clip = multiply(&multiply(&inverse, &relative), &previous.projection);
    clip.iter().flatten().all(|x| x.is_finite()).then_some(clip)
}

fn invert(matrix: Matrix) -> Option<Matrix> {
    let mut rows: [[f64; 8]; 4] = std::array::from_fn(|r| {
        std::array::from_fn(|c| {
            if c < 4 {
                f64::from(matrix[r][c])
            } else {
                f64::from(u8::from(c - 4 == r))
            }
        })
    });
    for column in 0..4 {
        let pivot =
            (column..4).max_by(|&a, &b| rows[a][column].abs().total_cmp(&rows[b][column].abs()))?;
        rows.swap(column, pivot);
        let divisor = rows[column][column];
        if !divisor.is_finite() || divisor.abs() <= f64::EPSILON {
            return None;
        }
        for value in &mut rows[column] {
            *value /= divisor;
        }
        let pivot = rows[column];
        for (r, row) in rows.iter_mut().enumerate() {
            if r != column {
                let scale = row[column];
                for (value, pivot) in row.iter_mut().zip(pivot) {
                    *value -= scale * pivot;
                }
            }
        }
    }
    Some(std::array::from_fn(|r| {
        std::array::from_fn(|c| rows[r][c + 4] as f32)
    }))
}

const SOURCE: &str = include_str!("../../pipeline/raw_reflection/specular_motion.hlsl");

#[test]
fn beer_motion_rejects_invalid_history_projection_scale_and_jitter() {
    let identity = std::array::from_fn(|r| std::array::from_fn(|c| if r == c { 1.0 } else { 0.0 }));
    let camera = Camera {
        world_to_view: identity, view_to_world: identity, position: [0.0; 3], jitter: [0.0; 2],
        projection: [[1.0,0.0,0.0,0.0], [0.0,1.0,0.0,0.0], [0.0,0.0,0.0,-1.0], [0.0,0.0,0.1,0.0]],
    };
    assert_eq!(reprojection(&camera, &camera), Some(identity));
    let pack = |current: Camera, previous: Camera, scale| constants([1920,1080], &current, &previous, scale);
    assert!(pack(camera, camera, [-1.0,1.0]).is_ok());
    assert!(pack(camera, camera, [0.0,1.0]).is_err());
    assert!(pack(camera, camera, [f32::INFINITY,1.0]).is_err());
    assert!(pack(Camera { projection: [[0.0;4];4], ..camera }, camera, [1.0;2]).is_err());
    assert!(pack(Camera { jitter: [f32::NAN;2], ..camera }, camera, [1.0;2]).is_err());
    assert!(pack(camera, Camera { position: [f32::NAN;3], ..camera }, [1.0;2]).is_err());
}
