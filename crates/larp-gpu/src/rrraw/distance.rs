// Beer / larp-more-better v0.8.0 (b72e757), adapted for Prosecco. GPL-3.0-or-later.
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::HostList;

use super::energy::{
    ComputePass, OutputState, Prepared, ReadView, WriteView, cached_pass, check_extent,
    check_texture, groups, texture_desc,
};
use super::hit::{Matched, MismatchSlot, mismatch_ring};

const ROOT: &str = "RootConstants(num32BitConstants=20, b0), DescriptorTable(SRV(t0, numDescriptors=6), UAV(u0, numDescriptors=2))";
static PASS: OnceLock<Result<ComputePass, &'static str>> = OnceLock::new();

fn pass() -> Result<&'static ComputePass, &'static str> {
    cached_pass(&PASS, ROOT, "", SOURCE)
}

pub(crate) fn prepare() -> Result<(), &'static str> {
    pass()?;
    mismatch_ring().map(|_| ())
}

/// The inputs must be compute-readable. The R16_FLOAT output goes from its read state to UAV and back.
pub(crate) fn record(
    list: &HostList,
    trace: &Matched,
    depth: &ID3D12Resource,
    normals: &ID3D12Resource,
    output: &ID3D12Resource,
    render: [u32; 2],
    jitter: [f32; 2],
    serial: u16,
) -> Result<(), &'static str> {
    plan(trace, depth, normals, output, render, jitter, serial)?.record(list);
    Ok(())
}

pub(crate) struct Plan<'a> {
    pass: Prepared<'a, 6, 2, 20>,
    mismatch: MismatchSlot<'static>,
    serial: u64,
}

pub(crate) fn plan<'a>(
    trace: &'a Matched,
    depth: &'a ID3D12Resource,
    normals: &'a ID3D12Resource,
    output: &'a ID3D12Resource,
    render: [u32; 2],
    jitter: [f32; 2],
    serial: u16,
) -> Result<Plan<'a>, &'static str> {
    let (reads, [output], words) = bindings(trace, depth, normals, output, render, jitter)?;
    let mismatch = mismatch_ring()?.acquire()?;
    let pass = pass()?.plan(
        reads,
        [output, mismatch.view()],
        words,
        groups(render, 8),
        OutputState::Read,
    )?;
    Ok(Plan {
        pass,
        mismatch,
        serial: super::state::stamp_serial(serial),
    })
}

impl Plan<'_> {
    pub(crate) fn record(self, list: &HostList) {
        self.pass.record(list);
        list.after_signal(self.mismatch.finish(&list.list, self.serial));
    }
}

pub(super) fn depth_view(
    resource: &ID3D12Resource,
    extent: [u32; 2],
) -> Result<ReadView<'_>, &'static str> {
    let desc = texture_desc(resource, extent)?;
    if desc
        .Flags
        .contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE)
    {
        return Err("raw reflection depth texture denies shader access");
    }
    let read = match desc.Format {
        DXGI_FORMAT_R32G8X24_TYPELESS => DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS,
        DXGI_FORMAT_R32_FLOAT | DXGI_FORMAT_R32_TYPELESS => DXGI_FORMAT_R32_FLOAT,
        _ => return Err("raw reflection depth texture format is invalid"),
    };
    Ok(ReadView::texture(resource, read))
}

fn bindings<'a>(
    trace: &'a Matched,
    depth: &'a ID3D12Resource,
    normals: &'a ID3D12Resource,
    output: &'a ID3D12Resource,
    render: [u32; 2],
    jitter: [f32; 2],
) -> Result<([ReadView<'a>; 6], [WriteView<'a>; 1], [u32; 20]), &'static str> {
    check_extent(render)?;
    if trace.view.render != render || !jitter.iter().all(|x| x.is_finite()) {
        return Err("raw reflection distance view does not match the active view");
    }
    check_texture(normals, render, DXGI_FORMAT_R16G16B16A16_FLOAT)?;
    let depth = depth_view(depth, render)?;
    let writes = [WriteView::texture(output, render, DXGI_FORMAT_R16_FLOAT)?];
    let reads = [
        ReadView::texture(normals, DXGI_FORMAT_R16G16B16A16_FLOAT),
        ReadView::texture(&trace.distance, DXGI_FORMAT_R16G16_FLOAT),
        ReadView::texture(&trace.owners, DXGI_FORMAT_R32_UINT),
        depth,
        ReadView::Stamp(&trace.stamp),
        ReadView::Stamp(&trace.clock),
    ];
    let mut words = [0; 20];
    words[..4].copy_from_slice(&[render[0], render[1], trace.grid[0], trace.grid[1]]);
    for (row, axis) in trace.camera.view_to_world[..3].iter().enumerate() {
        words[4 + row * 4..7 + row * 4]
            .copy_from_slice(&[axis[0], axis[1], axis[2]].map(f32::to_bits));
    }
    let projection = trace.camera.projection;
    words[7] = projection[0][0].to_bits();
    words[11] = projection[1][1].to_bits();
    words[15] = projection[3][2].to_bits();
    words[16] = projection[2][2].to_bits();
    words[17..19].copy_from_slice(&jitter.map(f32::to_bits));
    words[19] = trace.view.frame as u32;
    if unsafe { trace.stamp.GetDesc() }.Width == super::hit::BOOT_STAMP_BYTES {
        words[2] |= 1 << 31;
    }
    Ok((reads, writes, words))
}

const SOURCE: &str = include_str!("../pipeline/raw_reflection/distance.hlsl");
