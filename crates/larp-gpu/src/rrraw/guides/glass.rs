// Beer / larp-more-better v0.8.0 (b72e757), adapted for Prosecco. GPL-3.0-or-later.
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::HostList;

use super::super::distance::depth_view;
use super::super::energy::{
    ComputePass, OutputState, Prepared, ReadView, WriteView, cached_pass, check_extent, groups,
    texture_desc,
};
use super::super::hit::Camera;
use super::{SURFACE, Target, Targets, ray_views, view_words};

pub(super) const REFLECTOR_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R32_FLOAT;
const ROOT: &str = "RootConstants(num32BitConstants=20, b0), DescriptorTable(SRV(t0, numDescriptors=4), UAV(u0, numDescriptors=4))";
const ROOT_ALBEDO: &str = "RootConstants(num32BitConstants=20, b0), DescriptorTable(SRV(t0, numDescriptors=4), UAV(u0, numDescriptors=5))";
static PASS: OnceLock<Result<ComputePass, &'static str>> = OnceLock::new();
static PASS_ALBEDO: OnceLock<Result<ComputePass, &'static str>> = OnceLock::new();
static REFLECTOR: Target = Target::new();

pub(crate) struct Inputs<'a> {
    pub layer: &'a ID3D12Resource,
    pub scene_depth: &'a ID3D12Resource,
    pub distance: &'a ID3D12Resource,
    pub owners: Option<&'a ID3D12Resource>,
    pub grid: [u32; 2],
    pub diffuse_albedo: &'a ID3D12Resource,
}

fn albedo_enabled(value: Option<&str>) -> bool {
    !matches!(value.map(str::trim), Some("0" | "off" | "false"))
}

fn darken_albedo() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED
        .get_or_init(|| albedo_enabled(std::env::var("LARP_RR_RAW_GLASS_ALBEDO").ok().as_deref()))
}

fn pass(darken: bool) -> Result<&'static ComputePass, &'static str> {
    if !darken {
        return cached_pass(&PASS, ROOT, SURFACE, SOURCE);
    }
    if let Some(pass) = PASS_ALBEDO.get() {
        return pass.as_ref().map_err(|&why| why);
    }
    let helpers = format!("#define GLASS_ALBEDO\n{SURFACE}");
    cached_pass(&PASS_ALBEDO, ROOT_ALBEDO, &helpers, SOURCE)
}

pub(crate) fn prepare() -> Result<(), &'static str> {
    pass(darken_albedo()).map(|_| ())
}

pub(super) fn clear() {
    REFLECTOR.clear();
}

/// Writes the glass guides in place and returns reflector depth. The enabled RGBA16_FLOAT diffuse albedo enters and leaves in NON_PIXEL_SHADER_RESOURCE | PIXEL_SHADER_RESOURCE.
pub(crate) fn record(
    list: &HostList,
    inputs: Inputs<'_>,
    targets: Targets<'_>,
    render: [u32; 2],
    camera: &Camera,
) -> Result<ID3D12Resource, &'static str> {
    let bindings = bindings(inputs, targets, render, camera, darken_albedo())?;
    let reflector = output(render)?;
    bindings.plan_into(&reflector)?.record(list);
    Ok(reflector)
}

pub(crate) fn output(render: [u32; 2]) -> Result<ID3D12Resource, &'static str> {
    REFLECTOR.acquire(render, REFLECTOR_FORMAT)
}

pub(crate) enum Plan<'a> {
    Plain(Prepared<'a, 4, 4, 20>),
    Albedo(Prepared<'a, 4, 5, 20>),
}

impl Plan<'_> {
    pub(crate) fn record(self, list: &HostList) {
        match self {
            Self::Plain(pass) => pass.record(list),
            Self::Albedo(pass) => pass.record(list),
        }
    }
}

pub(crate) fn plan_into<'a>(
    inputs: Inputs<'a>,
    targets: Targets<'a>,
    render: [u32; 2],
    camera: &Camera,
    reflector: &'a ID3D12Resource,
) -> Result<Plan<'a>, &'static str> {
    bindings(inputs, targets, render, camera, darken_albedo())?.plan_into(reflector)
}

struct Bindings<'a> {
    reads: [ReadView<'a>; 4],
    guides: [WriteView<'a>; 3],
    albedo: Option<WriteView<'a>>,
    words: [u32; 20],
    render: [u32; 2],
}

impl<'a> Bindings<'a> {
    fn plan_into(self, reflector: &'a ID3D12Resource) -> Result<Plan<'a>, &'static str> {
        let reflector = WriteView::texture(reflector, self.render, REFLECTOR_FORMAT)?;
        let [specular, normals, hit] = self.guides;
        let groups = groups(self.render, 8);
        let state = OutputState::Read;
        if let Some(albedo) = self.albedo {
            let writes = [specular, normals, hit, reflector, albedo];
            pass(true)?
                .plan(self.reads, writes, self.words, groups, state)
                .map(Plan::Albedo)
        } else {
            let writes = [specular, normals, hit, reflector];
            pass(false)?
                .plan(self.reads, writes, self.words, groups, state)
                .map(Plan::Plain)
        }
    }
}

fn bindings<'a>(
    inputs: Inputs<'a>,
    targets: Targets<'a>,
    render: [u32; 2],
    camera: &Camera,
    darken: bool,
) -> Result<Bindings<'a>, &'static str> {
    check_extent(render)?;
    let layer = texture_desc(inputs.layer, render)?;
    if !matches!(
        layer.Format,
        DXGI_FORMAT_R32G32_UINT | DXGI_FORMAT_R32G32_TYPELESS
    ) {
        return Err("raw reflection glass layer format is invalid");
    }
    let [distance, owners] = ray_views(inputs.distance, inputs.owners, render, inputs.grid)?;
    let depth = depth_view(inputs.scene_depth, render)?;
    let guides = targets.views(render)?;
    let albedo = darken
        .then(|| {
            WriteView::texture(
                inputs.diffuse_albedo,
                render,
                DXGI_FORMAT_R16G16B16A16_FLOAT,
            )
        })
        .transpose()?;
    let reads = [
        ReadView::texture(inputs.layer, DXGI_FORMAT_R32G32_UINT),
        depth,
        distance,
        owners,
    ];
    let words = words(camera, render, inputs.grid, inputs.owners.is_some());
    Ok(Bindings {
        reads,
        guides,
        albedo,
        words,
        render,
    })
}

fn words(camera: &Camera, render: [u32; 2], grid: [u32; 2], owners: bool) -> [u32; 20] {
    let mut words = [0; 20];
    words[..4].copy_from_slice(&[render[0], render[1], grid[0], grid[1]]);
    words[4..16].copy_from_slice(&view_words(camera));
    words[16] = u32::from(owners);
    words
}

const SOURCE: &str = include_str!("../../pipeline/raw_reflection/glass.hlsl");
