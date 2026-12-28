// Beer / larp-more-better v0.8.0 (b72e757), adapted for Prosecco. GPL-3.0-or-later.
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::HostList;

use super::super::distance::depth_view;
use super::super::energy::{
    ComputePass, Constants, OutputState, Prepared, ReadView, cached_pass, check_extent, groups,
    texture_desc, validate_slice,
};
use super::super::hit::Camera;
use super::{SURFACE, Targets, ray_views, view_words};

pub(crate) const BIAS_AT: u32 = 0x264;
const ROOT: &str = "RootConstants(num32BitConstants=18, b0), DescriptorTable(SRV(t0, numDescriptors=6), UAV(u0, numDescriptors=3))";
static PASS: OnceLock<Result<ComputePass, &'static str>> = OnceLock::new();

pub(crate) struct Inputs<'a> {
    pub surface: &'a ID3D12Resource,
    pub surface_depth: &'a ID3D12Resource,
    pub scene_depth: &'a ID3D12Resource,
    pub distance: &'a ID3D12Resource,
    pub owners: Option<&'a ID3D12Resource>,
    pub grid: [u32; 2],
    pub roughness_bias: Constants<'a, f32>,
}

fn pass() -> Result<&'static ComputePass, &'static str> {
    cached_pass(&PASS, ROOT, SURFACE, SOURCE)
}

pub(crate) fn prepare() -> Result<(), &'static str> {
    pass().map(|_| ())
}

/// Guide targets stay in their decode read state outside the dispatch.
pub(crate) fn record(
    list: &HostList,
    inputs: Inputs<'_>,
    targets: Targets<'_>,
    render: [u32; 2],
    camera: &Camera,
) -> Result<(), &'static str> {
    plan(inputs, targets, render, camera)?.record(list);
    Ok(())
}

pub(crate) fn plan<'a>(
    inputs: Inputs<'a>,
    targets: Targets<'a>,
    render: [u32; 2],
    camera: &Camera,
) -> Result<Prepared<'a, 6, 3, 18>, &'static str> {
    check_extent(render)?;
    let surface = texture_desc(inputs.surface, render)?;
    if !matches!(
        surface.Format,
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_TYPELESS
    ) {
        return Err("raw reflection water surface format is invalid");
    }
    let [distance, owners] = ray_views(inputs.distance, inputs.owners, render, inputs.grid)?;
    let (frame, bias_bits, gpu_bias) = match inputs.roughness_bias {
        Constants::Cpu(value) => (ReadView::Raw(None), value.to_bits(), 0),
        Constants::Gpu(slice) => {
            validate_slice(&slice, BIAS_AT + 4)?;
            (ReadView::Raw(Some(slice)), BIAS_AT, 1)
        }
    };
    let words = words(
        camera,
        render,
        inputs.grid,
        bias_bits,
        gpu_bias | (u32::from(inputs.owners.is_some()) << 1),
    );
    let reads = [
        ReadView::texture(inputs.surface, DXGI_FORMAT_R8G8B8A8_UNORM),
        depth_view(inputs.surface_depth, render)?,
        depth_view(inputs.scene_depth, render)?,
        distance,
        owners,
        frame,
    ];
    pass()?.plan(
        reads,
        targets.views(render)?,
        words,
        groups(render, 8),
        OutputState::Read,
    )
}

fn words(
    camera: &Camera,
    render: [u32; 2],
    grid: [u32; 2],
    bias_bits: u32,
    flags: u32,
) -> [u32; 18] {
    let mut words = [0; 18];
    words[..4].copy_from_slice(&[render[0], render[1], 0, bias_bits]);
    words[4..16].copy_from_slice(&view_words(camera));
    words[15] = flags;
    words[16..].copy_from_slice(&grid);
    words
}

const SOURCE: &str = include_str!("../../pipeline/raw_reflection/water.hlsl");
