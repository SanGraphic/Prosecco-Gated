// Beer / larp-more-better v0.8.0 (b72e757), adapted for Prosecco. GPL-3.0-or-later.
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::energy::{
    ComputePass, OutputState, PACKING, PackedTarget, Prepared, ReadView, WriteView, cached_pass,
    check_extent, check_texture, groups, packed_outputs, tint_flags,
};

#[derive(Clone, Copy)]
pub(crate) enum Layer {
    Water,
    Alpha,
}

pub(crate) struct Inputs<'a> {
    pub samples: &'a ID3D12Resource,
    pub sample_format: DXGI_FORMAT,
    pub owners: &'a ID3D12Resource,
}

const ROOT: &str = "RootConstants(num32BitConstants=4, b0), DescriptorTable(SRV(t0, numDescriptors=2), UAV(u0, numDescriptors=2))";
static PASS: OnceLock<Result<ComputePass, &'static str>> = OnceLock::new();

fn pass() -> Result<&'static ComputePass, &'static str> {
    cached_pass(&PASS, ROOT, PACKING, SOURCE)
}

pub(crate) fn prepare() -> Result<(), &'static str> {
    pass().map(|_| ())
}

/// Inputs must be compute-readable and both output bindings must be in unordered-access state.
pub(crate) fn plan<'a>(
    layer: Layer,
    inputs: Inputs<'a>,
    targets: [PackedTarget<'a>; 2],
    extent: [u32; 2],
    keep_mask: u16,
    tint: f32,
) -> Result<Prepared<'a, 2, 2, 4>, &'static str> {
    let (reads, writes, words) = bindings(layer, inputs, targets, extent, keep_mask, tint)?;
    pass()?.plan(reads, writes, words, groups(extent, 8), OutputState::Uav)
}

pub(crate) struct ColorPass<'a> {
    pub inputs: Inputs<'a>,
    pub targets: [PackedTarget<'a>; 2],
    pub extent: [u32; 2],
}

pub(crate) struct ColorPlan<'a> {
    pub opaque: super::energy::Plan<'a>,
    pub water: Option<Prepared<'a, 2, 2, 4>>,
    pub alpha: Option<Prepared<'a, 2, 2, 4>>,
}

/// Reserves the available color passes together, so they can record at their respective resolve sites.
pub(crate) fn plan_color<'a>(
    opaque_inputs: super::energy::Inputs<'a>,
    opaque_targets: [PackedTarget<'a>; 2],
    opaque_extent: [u32; 2],
    params: super::energy::Params<'a>,
    count_words: Option<u64>,
    water: Option<ColorPass<'a>>,
    alpha: Option<ColorPass<'a>>,
) -> Result<ColorPlan<'a>, &'static str> {
    let keep_mask = params.keep_mask;
    let tint = params.tint;
    let opaque = super::energy::plan(
        opaque_inputs,
        opaque_targets,
        opaque_extent,
        params,
        count_words,
    )?;
    let layer = |kind, pass: ColorPass<'a>| {
        plan(
            kind,
            pass.inputs,
            pass.targets,
            pass.extent,
            keep_mask,
            tint,
        )
    };
    let water = water.map(|pass| layer(Layer::Water, pass)).transpose()?;
    let alpha = alpha.map(|pass| layer(Layer::Alpha, pass)).transpose()?;
    Ok(ColorPlan {
        opaque,
        water,
        alpha,
    })
}

fn bindings<'a>(
    layer: Layer,
    inputs: Inputs<'a>,
    targets: [PackedTarget<'a>; 2],
    extent: [u32; 2],
    keep_mask: u16,
    tint: f32,
) -> Result<([ReadView<'a>; 2], [WriteView<'a>; 2], [u32; 4]), &'static str> {
    let tint = tint_flags(tint, 1)?;
    check_extent(extent)?;
    if !matches!(
        inputs.sample_format,
        DXGI_FORMAT_R11G11B10_FLOAT
            | DXGI_FORMAT_R16G16B16A16_FLOAT
            | DXGI_FORMAT_R32G32B32A32_FLOAT
    ) {
        return Err("raw reflection layer sample format is invalid");
    }
    check_texture(inputs.samples, extent, inputs.sample_format)?;
    check_texture(inputs.owners, extent, DXGI_FORMAT_R32_UINT)?;
    let shift = match layer {
        Layer::Water => 8,
        Layer::Alpha => 4,
    };
    let flags = u32::from(matches!(layer, Layer::Water))
        | tint
        | (u32::from(targets[0].resource != targets[1].resource) << 2);
    let reads = [
        ReadView::texture(inputs.samples, inputs.sample_format),
        ReadView::texture(inputs.owners, DXGI_FORMAT_R32_UINT),
    ];
    let writes = packed_outputs(targets, extent)?;
    Ok((
        reads,
        writes,
        [
            extent[0],
            extent[1],
            u32::from((keep_mask >> shift) & 7),
            flags,
        ],
    ))
}

const SOURCE: &str = include_str!("../pipeline/raw_reflection/layers.hlsl");
