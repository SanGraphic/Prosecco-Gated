// Beer / larp-more-better v0.8.0 (b72e757), adapted for Prosecco. GPL-3.0-or-later.
use std::sync::Mutex;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::energy::{GUIDES_READ, ReadView, WriteView, check_extent, check_texture};
use super::hit::Camera;

pub(crate) mod glass;
pub(crate) mod specular_motion;
pub(crate) mod surfaces;
pub(crate) mod water;

#[derive(Clone, Copy)]
pub(crate) struct Targets<'a> {
    pub specular: &'a ID3D12Resource,
    pub normals: &'a ID3D12Resource,
    pub hit: &'a ID3D12Resource,
}

impl<'a> Targets<'a> {
    fn views(self, render: [u32; 2]) -> Result<[WriteView<'a>; 3], &'static str> {
        Ok([
            WriteView::texture(self.specular, render, DXGI_FORMAT_R16G16B16A16_FLOAT)?,
            WriteView::texture(self.normals, render, DXGI_FORMAT_R16G16B16A16_FLOAT)?,
            WriteView::texture(self.hit, render, DXGI_FORMAT_R16_FLOAT)?,
        ])
    }
}

pub(crate) struct Chain<'a> {
    pub trace: &'a super::hit::Matched,
    pub depth: &'a ID3D12Resource,
    pub targets: Targets<'a>,
    pub render: [u32; 2],
    pub jitter: [f32; 2],
    pub serial: u16,
    pub water: Option<water::Inputs<'a>>,
    pub glass: Option<glass::Inputs<'a>>,
    pub motion: Option<ChainMotion<'a>>,
}

pub(crate) struct ChainMotion<'a> {
    pub primary_motion: &'a ID3D12Resource,
    pub previous: &'a Camera,
    pub motion_scale_uv: [f32; 2],
    pub hit_binding: specular_motion::HitBinding,
}

pub(crate) struct ChainOutput<'a> {
    pub reflector: Option<ID3D12Resource>,
    pub motion: Option<specular_motion::Bindings<'a>>,
}

/// Validates and reserves the complete guide stack before recording its first command.
pub(crate) fn record_chain<'a>(
    list: &crate::host::HostList,
    chain: Chain<'a>,
) -> Result<ChainOutput<'a>, &'static str> {
    let Chain {
        trace,
        depth,
        targets,
        render,
        jitter,
        serial,
        water,
        glass,
        motion,
    } = chain;
    let camera = &trace.camera;
    if water.as_ref().is_some_and(|w| w.scene_depth != depth)
        || glass.as_ref().is_some_and(|g| g.scene_depth != depth)
    {
        return Err("raw reflection guide layers do not share the scene depth");
    }
    let distance = super::distance::plan(
        trace,
        depth,
        targets.normals,
        targets.hit,
        render,
        jitter,
        serial,
    )?;
    let water = water
        .map(|water| water::plan(water, targets, render, camera))
        .transpose()?;
    let reflector = glass.as_ref().map(|_| glass::output(render)).transpose()?;
    let glass = glass
        .zip(reflector.as_ref())
        .map(|(glass, output)| glass::plan_into(glass, targets, render, camera, output))
        .transpose()?;
    let fallback = |why| {
        static WARN: std::sync::Once = std::sync::Once::new();
        WARN.call_once(|| tracing::warn!(?why, "BEER+ motion unavailable, keeping BEER guides"));
    };
    let motion_out = motion
        .as_ref()
        .map(|_| specular_motion::output(render))
        .transpose().map_err(fallback).unwrap_or(None);
    let hit_distance = motion.as_ref().and_then(|params| {
        matches!(params.hit_binding, specular_motion::HitBinding::Keep).then_some(targets.hit)
    });
    let motion = motion
        .zip(motion_out.as_ref())
        .map(|(motion, output)| {
            let inputs = specular_motion::Inputs {
                scene_depth: depth,
                reflector: reflector.as_ref(),
                primary_motion: motion.primary_motion,
                hit_distance: targets.hit,
                normals: targets.normals,
            };
            let params = specular_motion::Params {
                current: camera,
                previous: motion.previous,
                motion_scale_uv: motion.motion_scale_uv,
                hit_binding: motion.hit_binding,
            };
            specular_motion::plan_into(inputs, render, params, output)
        })
        .transpose().map_err(fallback).unwrap_or(None);
    let prepared = motion.is_some();

    distance.record(list);
    record_layers(list, water, glass);
    if let Some(motion) = motion {
        motion.record(list);
    }
    let motion = motion_out.filter(|_| prepared).map(|motion| specular_motion::Bindings {
        motion,
        hit_distance,
    });
    Ok(ChainOutput { reflector, motion })
}

fn record_layers(
    list: &crate::host::HostList,
    water: Option<super::energy::Prepared<'_, 6, 3, 18>>,
    glass: Option<glass::Plan<'_>>,
) {
    if let Some(water) = water {
        water.record(list);
    }
    if let Some(glass) = glass {
        glass.record(list);
    }
}

pub(crate) fn clear() {
    glass::clear();
    specular_motion::clear();
}

fn view_words(camera: &Camera) -> [u32; 12] {
    let [right, up, back, _] = camera.view_to_world;
    [
        right[0],
        right[1],
        right[2],
        camera.projection[0][0],
        up[0],
        up[1],
        up[2],
        camera.projection[1][1],
        back[0],
        back[1],
        back[2],
        camera.projection[3][2],
    ]
    .map(f32::to_bits)
}

fn ray_views<'a>(
    hits: &'a ID3D12Resource,
    owners: Option<&'a ID3D12Resource>,
    render: [u32; 2],
    grid: [u32; 2],
) -> Result<[ReadView<'a>; 2], &'static str> {
    if grid != render && grid != render.map(|n| n.div_ceil(2)) {
        return Err("raw reflection guide ray grid is neither full nor half size");
    }
    check_texture(hits, grid, DXGI_FORMAT_R16G16_FLOAT)?;
    if let Some(owners) = owners {
        check_texture(owners, grid, DXGI_FORMAT_R32_UINT)?;
    }
    Ok([
        ReadView::texture(hits, DXGI_FORMAT_R16G16_FLOAT),
        ReadView::optional_texture(owners, DXGI_FORMAT_R32_UINT),
    ])
}

struct Target(Mutex<Option<([u32; 2], ID3D12Resource)>>);

impl Target {
    const fn new() -> Self {
        Self(Mutex::new(None))
    }

    fn clear(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    fn acquire(
        &self,
        render: [u32; 2],
        format: DXGI_FORMAT,
    ) -> Result<ID3D12Resource, &'static str> {
        check_extent(render)?;
        let mut target = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((size, resource)) = &*target
            && *size == render
        {
            return Ok(resource.clone());
        }
        let host = crate::host::host().ok_or("raw reflection guide target has no device")?;
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(render[0]),
            Height: render[1],
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let mut resource = None;
        unsafe {
            host.device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                GUIDES_READ,
                None,
                &mut resource,
            )
        }
        .map_err(|_| "raw reflection guide target creation failed")?;
        let resource =
            resource.ok_or("raw reflection guide target creation returned no resource")?;
        crate::hostmem::committed(crate::hostmem::Pool::Sharpen, &heap, &resource);

        *target = Some((render, resource.clone()));
        Ok(resource)
    }
}

const SURFACE: &str = include_str!("../../pipeline/raw_reflection/surface.hlsli");
