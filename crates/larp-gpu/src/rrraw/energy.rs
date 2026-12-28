// Beer / larp-more-better v0.8.0 (b72e757), adapted for Prosecco. GPL-3.0-or-later.
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::s;

use crate::host::{HostList, QueueFence};

pub(crate) struct BufferSlice<'a> {
    pub resource: &'a ID3D12Resource,
    pub offset: u64,
    pub size: u32,
}

pub(crate) enum Constants<'a, T> {
    Cpu(T),
    Gpu(BufferSlice<'a>),
}

pub(crate) struct Inputs<'a> {
    pub samples: &'a ID3D12Resource,
    pub rays: &'a ID3D12Resource,
    pub ray_grid: [u32; 2],
    pub material: &'a ID3D12Resource,
    pub material_srv: Option<D3D12_SHADER_RESOURCE_VIEW_DESC>,
    pub exposure: &'a ID3D12Resource,
    pub exposure_srv: Option<D3D12_SHADER_RESOURCE_VIEW_DESC>,
}

pub(crate) struct Params<'a> {
    pub scales: Constants<'a, [f32; 2]>,
    pub frame: Constants<'a, [f32; 3]>,
    pub keep_mask: u16,
    pub force_unit_factor: f32,
    pub tint: f32,
}

#[derive(Clone, Copy)]
pub(crate) struct PackedTarget<'a> {
    pub resource: &'a ID3D12Resource,
    pub format: DXGI_FORMAT,
}

const ROOT: &str = "RootConstants(num32BitConstants=12, b0), DescriptorTable(SRV(t0, numDescriptors=6), UAV(u0, numDescriptors=2))";

const COUNTS_ROOT: &str = "RootConstants(num32BitConstants=12, b0), DescriptorTable(SRV(t0, numDescriptors=6), UAV(u0, numDescriptors=3))";

pub(super) const PACKING: &str = include_str!("../pipeline/raw_reflection/packing.hlsli");

static PASS: OnceLock<Result<ComputePass, &'static str>> = OnceLock::new();

fn pass() -> Result<&'static ComputePass, &'static str> {
    cached_pass(&PASS, ROOT, PACKING, SOURCE)
}

fn counting_pass() -> Result<&'static ComputePass, &'static str> {
    static COUNTING: OnceLock<Result<ComputePass, &'static str>> = OnceLock::new();
    static HELPERS: OnceLock<String> = OnceLock::new();
    let helpers = HELPERS.get_or_init(|| format!("#define RR_COUNT_WORDS 1\n{PACKING}"));
    cached_pass(&COUNTING, COUNTS_ROOT, helpers, SOURCE)
}

fn blended_pass(count_words: bool) -> Result<&'static ComputePass, &'static str> {
    static BLENDED: OnceLock<Result<ComputePass, &'static str>> = OnceLock::new();
    static BLENDED_COUNTS: OnceLock<Result<ComputePass, &'static str>> = OnceLock::new();
    static HELPERS: OnceLock<String> = OnceLock::new();
    static COUNT_HELPERS: OnceLock<String> = OnceLock::new();
    if count_words {
        let helpers = COUNT_HELPERS.get_or_init(|| {
            format!("#define RR_BLEND_UNIT 1\n#define RR_COUNT_WORDS 1\n{PACKING}")
        });
        cached_pass(&BLENDED_COUNTS, COUNTS_ROOT, helpers, SOURCE)
    } else {
        let helpers = HELPERS.get_or_init(|| format!("#define RR_BLEND_UNIT 1\n{PACKING}"));
        cached_pass(&BLENDED, ROOT, helpers, SOURCE)
    }
}

pub(crate) fn prepare_counts() -> Result<(), &'static str> {
    counting_pass().map(|_| ())
}

pub(crate) fn prepare() -> Result<(), &'static str> {
    pass().map(|_| ())
}

fn params<'a, const N: usize>(
    value: Constants<'a, [f32; N]>,
    required: u32,
) -> Result<([u32; N], ReadView<'a>), &'static str> {
    match value {
        Constants::Cpu(values) => Ok((values.map(f32::to_bits), ReadView::Raw(None))),
        Constants::Gpu(slice) => {
            validate_slice(&slice, required)?;
            Ok(([0; N], ReadView::Raw(Some(slice))))
        }
    }
}

/// Inputs must be compute-readable and both output bindings must be in unordered-access state.
pub(crate) fn record(
    list: &HostList,
    inputs: Inputs<'_>,
    targets: [PackedTarget<'_>; 2],
    extent: [u32; 2],
    params: Params<'_>,
    count_words: Option<u64>,
) -> Result<Option<WordReadback>, &'static str> {
    Ok(plan(inputs, targets, extent, params, count_words)?.record(list))
}

pub(crate) struct Plan<'a> {
    pass: &'static ComputePass,
    slot: DescriptorSlot,
    reads: [ReadView<'a>; 6],
    writes: [WriteView<'a>; 2],
    words: [u32; 12],
    groups: [u32; 2],
    counts: Option<(u64, WordBuffers)>,
}

pub(crate) fn plan<'a>(
    inputs: Inputs<'a>,
    targets: [PackedTarget<'a>; 2],
    extent: [u32; 2],
    params: Params<'a>,
    count_words: Option<u64>,
) -> Result<Plan<'a>, &'static str> {
    let blend = intermediate_blend(params.force_unit_factor);
    let (reads, writes, words) = bindings(inputs, targets, extent, params)?;
    let groups = groups(extent, 16);
    let pass = match (blend, count_words.is_some()) {
        (true, counts) => blended_pass(counts)?,
        (false, true) => counting_pass()?,
        (false, false) => pass()?,
    };
    let counts = count_words
        .map(|serial| WordBuffers::new(&pass.device, groups).map(|buffers| (serial, buffers)))
        .transpose()?;
    let slot = pass.reserve(&reads, &writes)?;
    Ok(Plan {
        pass,
        slot,
        reads,
        writes,
        words,
        groups,
        counts,
    })
}

impl Plan<'_> {
    pub(crate) fn record(self, list: &HostList) -> Option<WordReadback> {
        let Self {
            pass,
            slot,
            reads,
            writes,
            words,
            groups,
            counts,
        } = self;
        if let Some((serial, buffers)) = counts {
            let [first, second] = writes;
            pass.record_reserved(
                list,
                slot,
                &reads,
                &[first, second, buffers.view()],
                &words,
                groups,
                OutputState::Uav,
            );
            Some(buffers.finish(list, serial))
        } else {
            pass.record_reserved(
                list,
                slot,
                &reads,
                &writes,
                &words,
                groups,
                OutputState::Uav,
            );
            None
        }
    }
}

fn opaque_inverse_rate(code: u16) -> f32 {
    match code {
        1..=3 => 4.0 / f32::from(code),
        _ => 1.0,
    }
}

fn intermediate_blend(blend: f32) -> bool {
    blend > 0.0 && blend < 1.0
}

pub(super) fn tint_flags(scale: f32, enabled_bit: u32) -> Result<u32, &'static str> {
    if !(1.0..=1.3).contains(&scale) {
        return Err("raw reflection tint must be finite and in 1.0..=1.3");
    }
    let mantissa = scale.to_bits() & 0x007f_ffff;
    Ok((mantissa << 8) | (u32::from(mantissa != 0) << enabled_bit))
}

// Opaque energy only. Bits 8 and above hold tint, bits 0..=6 are native.
fn lite_flag(value: Option<&std::ffi::OsStr>) -> u32 {
    u32::from(value == Some(std::ffi::OsStr::new("1"))) << 7
}

// The blended variant uses this slot for a float.
fn radius_word(bit: u32) -> u32 {
    if bit != 0 { 2 } else { 4 }
}

fn energy_word6(blend: f32, radius: u32) -> u32 {
    if intermediate_blend(blend) { blend.to_bits() } else if blend == 0.0 { radius } else { 4 }
}

static LITE_SETTINGS: std::sync::LazyLock<(u32, u32)> = std::sync::LazyLock::new(|| {
    let bit = lite_flag(std::env::var_os("PROSECCO_T7_LITE").as_deref());
    let radius = radius_word(bit);
    if bit != 0 {
        tracing::info!("BEER Lite: opaque energy radius {}", radius.min(3));
    }
    (bit, radius)
});

#[test]
fn test8_lite_radius_only_changes_normal_lite_dispatch() {
    assert_eq!((radius_word(0), radius_word(128)), (4, 2));
    assert_eq!(energy_word6(0.0, radius_word(128)), 2);
    assert_eq!(energy_word6(1.0, radius_word(128)), 4);
    assert_eq!(energy_word6(1.0, radius_word(0)), 4);
    assert!(SOURCE.contains("int wr = int(min(win_radius, 4u));"));
}

#[test]
fn test8_lite_radius_preserves_intermediate_blend_bits() {
    for blend in [f32::MIN_POSITIVE, 0.25, 0.5, f32::from_bits(1.0f32.to_bits() - 1)] {
        for radius in [2, 4] {
            assert_eq!(energy_word6(blend, radius), blend.to_bits());
        }
    }
}

#[test]
fn test7_lite_opaque_radius_and_flag_isolation() {
    for value in [None, Some("0"), Some("1 "), Some("true"), Some("1")] {
        let bit = lite_flag(value.map(std::ffi::OsStr::new));
        let enabled = value == Some("1");
        assert_eq!(bit, if enabled { 128 } else { 0 });
        let flags = tint_flags(1.25, 4).unwrap() | 0x7f;
        assert_eq!((flags | bit) & !128, flags);
        let radius = if bit != 0 { 3i32 } else { 4 };
        assert_eq!((2 * radius + 1).pow(2), if enabled { 49 } else { 81 });
    }
    assert!(SOURCE.contains("if ((flags & 128u) != 0u) wr = min(wr, 3);"));
}

fn bindings<'a>(
    inputs: Inputs<'a>,
    targets: [PackedTarget<'a>; 2],
    extent: [u32; 2],
    settings: Params<'a>,
) -> Result<([ReadView<'a>; 6], [WriteView<'a>; 2], [u32; 12]), &'static str> {
    let blend = settings.force_unit_factor;
    if !(0.0..=1.0).contains(&blend) {
        return Err("raw reflection unit-factor blend must be finite and in 0.0..=1.0");
    }
    let tint = tint_flags(settings.tint, 4)?;
    check_extent(extent)?;
    check_texture(inputs.samples, extent, DXGI_FORMAT_R11G11B10_FLOAT)?;
    let half = inputs.ray_grid != extent;
    if half && inputs.ray_grid != extent.map(|n| n.div_ceil(2)) {
        return Err("raw energy ray grid is neither full nor half size");
    }
    check_texture(inputs.rays, inputs.ray_grid, DXGI_FORMAT_R32_UINT)?;
    let material = title_view(inputs.material, extent, inputs.material_srv)?;
    let exposure = title_view(inputs.exposure, [1, 1], inputs.exposure_srv)?;
    let outputs = packed_outputs(targets, extent)?;
    let gpu_scales = matches!(&settings.scales, Constants::Gpu(_));
    let gpu_frame = matches!(&settings.frame, Constants::Gpu(_));
    let opaque_code = settings.keep_mask & 7;
    let (lite, radius) = *LITE_SETTINGS;
    let flags = u32::from(gpu_scales)
        | (u32::from(gpu_frame) << 1)
        | (u32::from(matches!(opaque_code, 5 | 6)) << 2)
        | (u32::from(opaque_code == 7) << 3)
        | tint
        | (u32::from(targets[0].resource != targets[1].resource) << 5)
        | (u32::from(blend == 1.0) << 6)
        | lite;
    let ([in_scale, out_scale], scales) = params(settings.scales, 8)?;
    let ([s1, s2, taps], frame) = params(settings.frame, 0x194)?;
    let reads = [
        ReadView::texture(inputs.samples, DXGI_FORMAT_R11G11B10_FLOAT),
        ReadView::texture(inputs.rays, DXGI_FORMAT_R32_UINT),
        material,
        exposure,
        scales,
        frame,
    ];
    let words = [
        flags,
        in_scale,
        out_scale,
        s1,
        s2,
        taps,
        energy_word6(blend, radius),
        0.1f32.to_bits(),
        opaque_inverse_rate(opaque_code).to_bits(),
        extent[0],
        extent[1],
        u32::from(half),
    ];
    Ok((reads, outputs, words))
}

const SLOTS: usize = 256;
const STRIDE: usize = 12;
pub(super) const GUIDES_READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATES(
    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0 | D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0,
);

struct DescriptorRing {
    heap: ID3D12DescriptorHeap,
    free: Mutex<(usize, [bool; SLOTS])>,
}

impl DescriptorRing {
    fn new(device: &ID3D12Device) -> windows::core::Result<Arc<Self>> {
        let heap = unsafe {
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: (SLOTS * STRIDE) as u32,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })?
        };
        Ok(Arc::new(Self {
            heap,
            free: Mutex::new((0, [true; SLOTS])),
        }))
    }

    fn take(self: &Arc<Self>) -> Result<DescriptorSlot, &'static str> {
        let mut free = self.free.lock().unwrap_or_else(|e| e.into_inner());
        let index = (0..SLOTS)
            .map(|i| (free.0 + i) % SLOTS)
            .find(|&i| free.1[i])
            .ok_or("raw reflection descriptor ring is full")?;
        free.0 = (index + 1) % SLOTS;
        free.1[index] = false;
        Ok(DescriptorSlot {
            ring: self.clone(),
            index,
        })
    }
}

struct DescriptorSlot {
    ring: Arc<DescriptorRing>,
    index: usize,
}

impl Drop for DescriptorSlot {
    fn drop(&mut self) {
        self.ring.free.lock().unwrap_or_else(|e| e.into_inner()).1[self.index] = true;
    }
}

pub(super) struct ComputePass {
    device: ID3D12Device,
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    ring: Arc<DescriptorRing>,
}

pub(super) fn cached_pass(
    pass: &'static OnceLock<Result<ComputePass, &'static str>>,
    root: &str,
    helpers: &str,
    source: &str,
) -> Result<&'static ComputePass, &'static str> {
    static RING: OnceLock<Result<Arc<DescriptorRing>, &'static str>> = OnceLock::new();

    if let Some(pass) = pass.get() {
        return pass.as_ref().map_err(|&why| why);
    }
    let host = crate::host::host().ok_or("no host device for raw reflections")?;
    let ring = RING.get_or_init(|| {
        DescriptorRing::new(&host.device)
            .map_err(|_| "raw reflection descriptor ring creation failed")
    });
    let ring = ring.as_ref().map_err(|&why| why)?;
    pass.get_or_init(|| ComputePass::new(&host.device, ring.clone(), root, helpers, source))
        .as_ref()
        .map_err(|&why| why)
}

#[derive(Clone, Copy)]
pub(super) enum OutputState {
    Uav,
    Read,
}

pub(crate) struct Prepared<'a, const I: usize, const O: usize, const C: usize> {
    pass: &'static ComputePass,
    slot: DescriptorSlot,
    reads: [ReadView<'a>; I],
    writes: [WriteView<'a>; O],
    words: [u32; C],
    groups: [u32; 2],
    state: OutputState,
}

impl<const I: usize, const O: usize, const C: usize> Prepared<'_, I, O, C> {
    pub(crate) fn record(self, list: &HostList) {
        self.pass.record_reserved(
            list,
            self.slot,
            &self.reads,
            &self.writes,
            &self.words,
            self.groups,
            self.state,
        );
    }
}

impl ComputePass {
    fn new(
        device: &ID3D12Device,
        ring: Arc<DescriptorRing>,
        root: &str,
        helpers: &str,
        source: &str,
    ) -> Result<Self, &'static str> {
        // The standalone DXC preamble is supplied by the active variant here.
        let source = source.split_once("// LMB body").map_or(source, |(_, body)| body);
        let text = format!("#define RS \"{root}\"\n{helpers}\n{source}");
        let compiled;
        let variants: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/beer_table.rs"));
        let bytecode = if let Some((_, code)) = variants.iter().find(|(src, _)| *src == text) {
            *code
        } else {
            // Retain compatibility with any future dynamic variant.
            compiled = crate::host::compile(&text, s!("main"), s!("cs_5_1"))
                .map_err(|_| "raw reflection shader compilation failed")?;
            &compiled[..]
        };
        let root: ID3D12RootSignature = unsafe { device.CreateRootSignature(0, &bytecode) }
            .map_err(|_| "raw reflection root signature creation failed")?;
        let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
            CS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: bytecode.as_ptr().cast(),
                BytecodeLength: bytecode.len(),
            },
            ..Default::default()
        };
        let mut desc = desc;
        let pso = unsafe { device.CreateComputePipelineState(&desc) };
        unsafe { std::mem::ManuallyDrop::drop(&mut desc.pRootSignature) };
        let pso = pso.map_err(|_| "raw reflection PSO creation failed")?;
        Ok(Self {
            device: device.clone(),
            root,
            pso,
            ring,
        })
    }

    pub(super) fn plan<'a, const I: usize, const O: usize, const C: usize>(
        &'static self,
        reads: [ReadView<'a>; I],
        writes: [WriteView<'a>; O],
        words: [u32; C],
        groups: [u32; 2],
        state: OutputState,
    ) -> Result<Prepared<'a, I, O, C>, &'static str> {
        let slot = self.reserve(&reads, &writes)?;
        Ok(Prepared {
            pass: self,
            slot,
            reads,
            writes,
            words,
            groups,
            state,
        })
    }

    fn reserve(
        &self,
        reads: &[ReadView<'_>],
        writes: &[WriteView<'_>],
    ) -> Result<DescriptorSlot, &'static str> {
        debug_assert!(reads.len() + writes.len() <= STRIDE);
        for (index, write) in writes.iter().enumerate() {
            if let Some(out) = write.resource {
                if reads.iter().any(|read| read.resource() == Some(out)) {
                    return Err("raw reflection input aliases an output");
                }
                if writes[..index]
                    .iter()
                    .any(|prior| prior.resource == Some(out))
                {
                    return Err("raw reflection outputs alias each other");
                }
            }
        }
        self.ring.take()
    }

    fn record_reserved(
        &self,
        list: &HostList,
        slot: DescriptorSlot,
        reads: &[ReadView<'_>],
        writes: &[WriteView<'_>],
        words: &[u32],
        groups: [u32; 2],
        state: OutputState,
    ) {
        self.encode(&list.list, &slot, reads, writes, words, groups, state);
        list.note_gpu_work();
        list.hold(Box::new(slot));
        for resource in reads
            .iter()
            .filter_map(ReadView::resource)
            .chain(writes.iter().filter_map(|view| view.resource))
        {
            list.keep(resource);
        }
    }

    #[cfg(test)]
    fn record_on(
        &self,
        list: &ID3D12GraphicsCommandList,
        reads: &[ReadView<'_>],
        writes: &[WriteView<'_>],
        words: &[u32],
        groups: [u32; 2],
        state: OutputState,
    ) -> Result<DescriptorSlot, &'static str> {
        let slot = self.reserve(reads, writes)?;
        self.encode(list, &slot, reads, writes, words, groups, state);
        Ok(slot)
    }

    fn encode(
        &self,
        list: &ID3D12GraphicsCommandList,
        slot: &DescriptorSlot,
        reads: &[ReadView<'_>],
        writes: &[WriteView<'_>],
        words: &[u32],
        groups: [u32; 2],
        state: OutputState,
    ) {
        let heap = &slot.ring.heap;
        let offset = slot.index * STRIDE;
        let device = &self.device;
        let uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let barrier = |(view, resource): (&WriteView<'_>, _), after| match state {
            _ if view.elements.is_some() => uav_barrier(resource),
            OutputState::Uav => uav_barrier(resource),
            OutputState::Read if after => crate::host::transition(resource, uav, GUIDES_READ),
            OutputState::Read => crate::host::transition(resource, GUIDES_READ, uav),
        };
        let outputs = || {
            writes
                .iter()
                .filter_map(|view| view.resource.map(|r| (view, r)))
        };
        let stamp_barriers = |after| {
            let common = D3D12_RESOURCE_STATE_COMMON;
            let read = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
            reads.iter().filter_map(move |view| {
                let ReadView::Stamp(resource) = view else {
                    return None;
                };
                Some(if after {
                    crate::host::transition(resource, read, common)
                } else {
                    crate::host::transition(resource, common, read)
                })
            })
        };

        unsafe {
            let step =
                device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            let cpu = heap.GetCPUDescriptorHandleForHeapStart().ptr + offset * step as usize;
            let gpu =
                heap.GetGPUDescriptorHandleForHeapStart().ptr + offset as u64 * u64::from(step);
            let at = |index: usize| D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: cpu + index * step as usize,
            };
            for (index, view) in reads.iter().enumerate() {
                view.write(device, at(index));
            }
            for (index, view) in writes.iter().enumerate() {
                view.write(device, at(reads.len() + index));
            }
            let barriers: Vec<_> = outputs()
                .map(|r| barrier(r, false))
                .chain(stamp_barriers(false))
                .collect();
            list.ResourceBarrier(&barriers);
            list.SetDescriptorHeaps(&[Some(heap.clone())]);
            list.SetComputeRootSignature(&self.root);
            list.SetPipelineState(&self.pso);
            list.SetComputeRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
            list.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu });
            list.Dispatch(groups[0], groups[1], 1);
            let barriers: Vec<_> = outputs()
                .map(|r| barrier(r, true))
                .chain(stamp_barriers(true))
                .collect();
            list.ResourceBarrier(&barriers);
        }
    }
}

pub(super) fn groups(extent: [u32; 2], group: u32) -> [u32; 2] {
    extent.map(|n| n.div_ceil(group))
}

pub(super) fn check_extent(extent: [u32; 2]) -> Result<(), &'static str> {
    if extent.contains(&0)
        || extent
            .iter()
            .any(|&n| n > D3D12_REQ_TEXTURE2D_U_OR_V_DIMENSION)
    {
        return Err("raw reflection extent is invalid");
    }
    Ok(())
}

pub(super) fn texture_desc(
    resource: &ID3D12Resource,
    extent: [u32; 2],
) -> Result<D3D12_RESOURCE_DESC, &'static str> {
    let desc = unsafe { resource.GetDesc() };
    if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || desc.DepthOrArraySize != 1
        || desc.SampleDesc.Count != 1
        || desc.Width < u64::from(extent[0])
        || desc.Height < extent[1]
    {
        return Err("raw reflection texture layout or extent is invalid");
    }
    Ok(desc)
}

pub(super) fn check_texture(
    resource: &ID3D12Resource,
    extent: [u32; 2],
    format: DXGI_FORMAT,
) -> Result<(), &'static str> {
    let desc = texture_desc(resource, extent)?;
    if desc.Format != format
        && !(desc.Format == DXGI_FORMAT_R32_TYPELESS && format == DXGI_FORMAT_R32_UINT)
    {
        return Err("raw reflection texture format is invalid");
    }
    Ok(())
}

fn title_view(
    resource: &ID3D12Resource,
    extent: [u32; 2],
    desc: Option<D3D12_SHADER_RESOURCE_VIEW_DESC>,
) -> Result<ReadView<'_>, &'static str> {
    let resource_desc = texture_desc(resource, extent)?;
    if let Some(desc) = desc {
        if desc.ViewDimension != D3D12_SRV_DIMENSION_TEXTURE2D {
            return Err("raw reflection SRV must be a Texture2D");
        }
        let tex = unsafe { desc.Anonymous.Texture2D };
        if tex.MostDetailedMip != 0 || tex.PlaneSlice != 0 || tex.MipLevels == 0 {
            return Err("raw reflection SRV is not on mip zero and plane zero");
        }
        return Ok(ReadView::Texture(Some(resource), desc));
    }
    Ok(ReadView::texture(resource, resource_desc.Format))
}

pub(super) fn validate_slice(slice: &BufferSlice<'_>, required: u32) -> Result<(), &'static str> {
    let desc = unsafe { slice.resource.GetDesc() };
    let valid = desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER
        && slice.size >= required
        && slice.size.is_multiple_of(4)
        && slice.offset.is_multiple_of(4)
        && slice
            .offset
            .checked_add(u64::from(slice.size))
            .is_some_and(|end| end <= desc.Width);
    if !valid {
        return Err("raw reflection constant buffer range is invalid");
    }
    Ok(())
}

pub(super) enum ReadView<'a> {
    Texture(Option<&'a ID3D12Resource>, D3D12_SHADER_RESOURCE_VIEW_DESC),
    Raw(Option<BufferSlice<'a>>),
    Stamp(&'a ID3D12Resource),
}

impl<'a> ReadView<'a> {
    pub(super) fn texture(resource: &'a ID3D12Resource, format: DXGI_FORMAT) -> Self {
        Self::optional_texture(Some(resource), format)
    }

    pub(super) fn optional_texture(
        resource: Option<&'a ID3D12Resource>,
        format: DXGI_FORMAT,
    ) -> Self {
        Self::Texture(
            resource,
            D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV {
                        MipLevels: 1,
                        ..Default::default()
                    },
                },
            },
        )
    }

    fn resource(&self) -> Option<&'a ID3D12Resource> {
        match self {
            Self::Texture(resource, _) => *resource,
            Self::Raw(slice) => slice.as_ref().map(|slice| slice.resource),
            Self::Stamp(resource) => Some(resource),
        }
    }

    unsafe fn write(&self, device: &ID3D12Device, at: D3D12_CPU_DESCRIPTOR_HANDLE) {
        match self {
            Self::Texture(resource, desc) => unsafe {
                device.CreateShaderResourceView(*resource, Some(desc), at)
            },
            Self::Raw(_) | Self::Stamp(_) => {
                let (first, count) = match self {
                    Self::Raw(Some(s)) => (s.offset / 4, s.size / 4),
                    Self::Stamp(resource) => (0, (unsafe { resource.GetDesc() }.Width / 4) as u32),
                    _ => (0, 1),
                };
                let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R32_TYPELESS,
                    ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Buffer: D3D12_BUFFER_SRV {
                            FirstElement: first,
                            NumElements: count,
                            Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                            ..Default::default()
                        },
                    },
                };
                unsafe { device.CreateShaderResourceView(self.resource(), Some(&desc), at) };
            }
        }
    }
}

pub(super) struct WriteView<'a> {
    resource: Option<&'a ID3D12Resource>,
    format: DXGI_FORMAT,
    elements: Option<(u64, u32)>,
}

impl<'a> WriteView<'a> {
    pub(super) fn texture(
        resource: &'a ID3D12Resource,
        extent: [u32; 2],
        format: DXGI_FORMAT,
    ) -> Result<Self, &'static str> {
        check_texture(resource, extent, format)?;
        if !unsafe { resource.GetDesc() }
            .Flags
            .contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS)
        {
            return Err("raw reflection texture does not support UAV access");
        }
        Ok(Self {
            resource: Some(resource),
            format,
            elements: None,
        })
    }

    pub(super) fn buffer(resource: &'a ID3D12Resource, first: u64, count: u32) -> Self {
        Self {
            resource: Some(resource),
            format: DXGI_FORMAT_R32_UINT,
            elements: Some((first, count)),
        }
    }

    unsafe fn write(&self, device: &ID3D12Device, at: D3D12_CPU_DESCRIPTOR_HANDLE) {
        let (dimension, view) = match self.elements {
            Some((first, elements)) => (
                D3D12_UAV_DIMENSION_BUFFER,
                D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_UAV {
                        FirstElement: first,
                        NumElements: elements,
                        ..Default::default()
                    },
                },
            ),
            None => (
                D3D12_UAV_DIMENSION_TEXTURE2D,
                D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_UAV::default(),
                },
            ),
        };
        let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: self.format,
            ViewDimension: dimension,
            Anonymous: view,
        };
        unsafe {
            device.CreateUnorderedAccessView(
                self.resource,
                None::<&ID3D12Resource>,
                Some(&desc),
                at,
            )
        };
    }
}

pub(super) fn packed_outputs(
    targets: [PackedTarget<'_>; 2],
    extent: [u32; 2],
) -> Result<[WriteView<'_>; 2], &'static str> {
    if targets
        .iter()
        .any(|target| target.format != DXGI_FORMAT_R32_UINT)
    {
        return Err(
            "raw reflection color output host UAV format is unsupported (expected R32_UINT)",
        );
    }
    let [first, second] = targets;
    let second_view = if first.resource == second.resource {
        WriteView {
            resource: None,
            format: second.format,
            elements: None,
        }
    } else {
        WriteView::texture(second.resource, extent, second.format)?
    };
    Ok([
        WriteView::texture(first.resource, extent, first.format)?,
        second_view,
    ])
}

pub(crate) struct WordReadback {
    serial: u64,
    buffer: ID3D12Resource,
    groups: u32,
    submission: Arc<Mutex<Submission>>,
}

#[derive(Clone, Copy)]
pub(crate) struct WordCounts {
    pub serial: u64,
    pub sentinel: u32,
    pub canon_nan: u32,
}

enum Submission {
    Pending,
    Sent(QueueFence),
    Discarded,
}

struct PendingSubmission(Arc<Mutex<Submission>>);

impl PendingSubmission {
    fn submitted(self, fence: QueueFence) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Submission::Sent(fence);
    }
}

impl Drop for PendingSubmission {
    fn drop(&mut self) {
        let mut submission = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*submission, Submission::Pending) {
            *submission = Submission::Discarded;
        }
    }
}

impl WordReadback {
    /// Returns this token's exact counts after the submitting queue completes.
    pub(crate) fn poll(&self) -> Result<Option<WordCounts>, &'static str> {
        let submitted = self.submission.lock().unwrap_or_else(|e| e.into_inner());
        match *submitted {
            Submission::Discarded => Err("raw reflection word-count list was discarded"),
            Submission::Sent(fence) if fence.is_complete() => {
                read_counts(&self.buffer, self.groups, self.serial).map(Some)
            }
            _ => Ok(None),
        }
    }
}

fn read_counts(
    buffer: &ID3D12Resource,
    groups: u32,
    serial: u64,
) -> Result<WordCounts, &'static str> {
    let mut mapped = std::ptr::null_mut();
    let range = D3D12_RANGE {
        Begin: 0,
        End: groups as usize * 4,
    };
    unsafe { buffer.Map(0, Some(&range), Some(&mut mapped)) }
        .map_err(|_| "raw reflection word counts could not be mapped")?;
    if mapped.is_null() {
        unsafe { buffer.Unmap(0, Some(&D3D12_RANGE::default())) };
        return Err("raw reflection word count map returned no data");
    }
    let rows = unsafe { std::slice::from_raw_parts(mapped.cast::<u32>(), groups as usize) };
    let (sentinel, canon_nan) = rows.iter().fold((0, 0), |(sentinel, canon_nan), &row| {
        (sentinel + (row & 0xffff), canon_nan + (row >> 16))
    });
    unsafe { buffer.Unmap(0, Some(&D3D12_RANGE::default())) };
    Ok(WordCounts {
        serial,
        sentinel,
        canon_nan,
    })
}

struct WordBuffers {
    output: ID3D12Resource,
    readback: ID3D12Resource,
    count: u32,
}

impl WordBuffers {
    fn new(device: &ID3D12Device, groups: [u32; 2]) -> Result<Self, &'static str> {
        let count = groups[0] * groups[1];
        let make = |heap, flags, state| {
            let heap = D3D12_HEAP_PROPERTIES {
                Type: heap,
                ..Default::default()
            };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: u64::from(count) * 4,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: flags,
                ..Default::default()
            };
            let mut resource = None;
            unsafe {
                device.CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    state,
                    None,
                    &mut resource,
                )
            }
            .map_err(|_| "raw reflection word-count buffer creation failed")?;
            resource.ok_or("raw reflection word-count buffer creation returned no resource")
        };
        let output = make(
            D3D12_HEAP_TYPE_DEFAULT,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )?;
        let readback = make(
            D3D12_HEAP_TYPE_READBACK,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_COPY_DEST,
        )?;
        Ok(Self {
            output,
            readback,
            count,
        })
    }

    fn view(&self) -> WriteView<'_> {
        WriteView::buffer(&self.output, 0, self.count)
    }

    fn copy(&self, list: &ID3D12GraphicsCommandList) {
        unsafe {
            list.ResourceBarrier(&[crate::host::transition(
                &self.output,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            list.CopyBufferRegion(
                &self.readback,
                0,
                &self.output,
                0,
                u64::from(self.count) * 4,
            );
        }
    }

    fn finish(self, list: &HostList, serial: u64) -> WordReadback {
        self.copy(&list.list);
        list.keep(&self.readback);
        let submission = Arc::new(Mutex::new(Submission::Pending));
        let pending = PendingSubmission(submission.clone());
        list.after_signal(move |fence| pending.submitted(fence));
        WordReadback {
            serial,
            buffer: self.readback,
            groups: self.count,
            submission,
        }
    }
}

fn uav_barrier(resource: &ID3D12Resource) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                pResource: unsafe { std::mem::transmute_copy(resource) },
            }),
        },
    }
}

const SOURCE: &str = include_str!("../pipeline/raw_reflection/energy.hlsl");
