// Beer / larp-more-better v0.8.0 (b72e757), adapted for Prosecco. GPL-3.0-or-later.
pub(crate) mod distance;
pub(crate) mod energy;
pub(crate) mod guides;
pub(crate) mod hit;
pub(crate) mod indirect;
pub(crate) mod layers;
pub mod state;

pub use state::{ArmReport, TitleMode, arm, armed, frame_token, issue_token, requested, wanted};

use crate::descriptor::View;
use crate::host::HostList;
use crate::object::This;
use crate::resource::HostTexture;
use guides::surfaces;
use state::{BootFrame, Fault, HostPass, PerToken, Producer, Role, Sight, Taint, Token};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

pub(crate) type Lookup<'a> = &'a dyn Fn(usize, u64) -> Option<View>;

type Slot = (usize, u64);

const FRAME: Slot = (0, 1032);
const FRAME_BYTES: usize = 0x194;
const FRAME_VALUE: usize = 0x180;
const SCALES: Slot = (0, 176);
const EXPOSURE: Slot = (0, 688);
const DEPTH: Slot = (0, 752);
const RAYS: Slot = (1, 136);
const SAMPLES: Slot = (1, 48);
const MATERIAL: Slot = (1, 96);
const OUTPUTS: [Slot; 2] = [(1, 120), (1, 136)];
const LAYER_SAMPLES: Slot = (1, 72);
const LAYER_OWNERS: Slot = (1, 40);
// The layer shaders select separate linear and packed store paths (320 and
// 352 bits into table 1). A route may leave its unused UAV unset.
const LAYER_OUTPUTS: [Slot; 2] = [(1, 80), (1, 88)];
const OUTPUT_REFUSALS: [&str; 4] = [
    "the first opaque output is not bound", "the second opaque output is not bound",
    "the first layer output is not bound", "the second layer output is not bound",
];
const COMPUTE_TRACE: [Slot; 3] = [(1, 16), (1, 32), (1, 88)];
const DRAWN_TRACE: [Slot; 3] = [(1, 8), (1, 32), (1, 96)];
const TRACE_VERTEX: u64 = 0x66d4_8483_2187_660b;
const TRACE_PIXEL: [u64; 2] = [0xb0b1_3939_3368_8a5a, 0x791a_92af_b55b_daf6];
const TRACES_KEPT: usize = 8;
const READBACKS_KEPT: usize = 8;

pub(crate) const SIBLING_ABSENT: &str = "sibling_absent";
const FRAME_UNREADABLE: &str = "the frame constants are unreadable";

struct Traced {
    frame: u64,
    distance: Arc<HostTexture>,
    owners: Arc<HostTexture>,
}

struct BootView {
    generation: u64,
    depth: ID3D12Resource,
    render: [u32; 2],
    grid: [u32; 2],
    distance: ID3D12Resource,
    owners: ID3D12Resource,
    stamp: ID3D12Resource,
    clock: ID3D12Resource,
    captures: Vec<BootCapture>,
}

struct BootCapture {
    frame: BootFrame,
    consumed: bool,
    pair: [Arc<HostTexture>; 2],
    camera: Option<hit::Camera>,
}

impl BootView {
    fn reserve(&mut self, frame: BootFrame, pair: [Arc<HostTexture>; 2]) -> bool {
        if let Some(capture) = self.captures.iter().find(|capture| capture.frame == frame) {
            return !capture.consumed && Arc::ptr_eq(&capture.pair[0], &pair[0]) && Arc::ptr_eq(&capture.pair[1], &pair[1]);
        }
        self.captures.retain(|capture| capture.frame.sequence.saturating_add(8) >= frame.sequence);
        self.captures.push(BootCapture { frame, pair, camera: None, consumed: false });
        true
    }
}

struct Seen {
    rays: PerToken<Arc<HostTexture>>,
    boot_rays: Option<(u64, [u32; 2], ID3D12Resource)>,
    boot_views: Vec<BootView>,
    traces: Vec<Traced>,
    readbacks: Vec<energy::WordReadback>,
}

static SEEN: Mutex<Seen> = Mutex::new(Seen { rays: PerToken::new(), boot_rays: None, boot_views: Vec::new(), traces: Vec::new(), readbacks: Vec::new() });
static PREPARED: AtomicBool = AtomicBool::new(false);
static EVAL_RAW: AtomicBool = AtomicBool::new(false);
static OTHER_VIEWS: AtomicU64 = AtomicU64::new(0);
static BLOCKS: AtomicU64 = AtomicU64::new(0);

fn seen() -> MutexGuard<'static, Seen> {
    SEEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn said(n: u64) -> bool {
    n <= 8 || n.is_power_of_two()
}

fn blocked(why: &'static str) {
    let n = BLOCKS.fetch_add(1, Relaxed) + 1;
    if said(n) {
        tracing::warn!("LARP_RR_RAW_BLOCKED n={n} why=\"{why}\"");
    }
}

fn blocked_output(why: &'static str, (table, dword): Slot, detail: &'static str) {
    // Throttle the same reason independently from failures at other stages.
    static OUTPUT_BLOCKS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
    let index = [OUTPUTS, LAYER_OUTPUTS].into_iter().flatten()
        .position(|slot| slot == (table, dword)).unwrap();
    let count = OUTPUT_BLOCKS[index].fetch_add(1, Relaxed) + 1;
    let n = BLOCKS.fetch_add(1, Relaxed) + 1;
    if said(count) {
        tracing::warn!("LARP_RR_RAW_BLOCKED n={n} why=\"{why}\" table={table} dword={dword} detail=\"{detail}\"");
    }
}

// The bindings below are adapted from VODKA ed5f9e2 (GPL-3.0).

/// How the title's program a pass of ours runs behind has the first subresource of a texture bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Binding {
    /// It reads it.
    Read,
    /// It writes it.
    Write,
    /// Its bindings do not tell ([`binding_of`]): it was seen in an earlier program, the program does
    /// not use the view, the view is of another part of the texture, or another view of the
    /// program's uses it the other way.
    None,
}

/// What a view says of the first subresource of its texture. `words`: the title's description,
/// none for the view a null description makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// It is the one a shader sees at mip 0, slice 0 and plane 0.
    First,
    /// It is not in the view.
    Other,
    /// It may be.
    Unknown,
}

fn part(unordered: bool, words: Option<&[u32; 10]>) -> Part {
    let Some(words) = words else { return Part::First };
    let of = |[mip, slice, plane]: [u32; 3], empty: bool| match (mip, slice, plane) {
        _ if empty => Part::Unknown,
        (0, 0, 0) => Part::First,
        _ => Part::Other,
    };
    if unordered {
        // SAFETY: the words are the title's description of such a view, which is no longer than they are.
        let desc = unsafe { std::ptr::from_ref(words).cast::<D3D12_UNORDERED_ACCESS_VIEW_DESC>().read_unaligned() };
        // SAFETY: the dimension tells which it is.
        return match desc.ViewDimension {
            D3D12_UAV_DIMENSION_TEXTURE2D => {
                let t = unsafe { desc.Anonymous.Texture2D };
                of([t.MipSlice, 0, t.PlaneSlice], false)
            }
            D3D12_UAV_DIMENSION_TEXTURE2DARRAY => {
                let t = unsafe { desc.Anonymous.Texture2DArray };
                of([t.MipSlice, t.FirstArraySlice, t.PlaneSlice], t.ArraySize == 0)
            }
            _ => Part::Unknown,
        };
    }
    // SAFETY: as above.
    let desc = unsafe { std::ptr::from_ref(words).cast::<D3D12_SHADER_RESOURCE_VIEW_DESC>().read_unaligned() };
    // SAFETY: as above.
    match desc.ViewDimension {
        D3D12_SRV_DIMENSION_TEXTURE2D => {
            let t = unsafe { desc.Anonymous.Texture2D };
            of([t.MostDetailedMip, 0, t.PlaneSlice], t.MipLevels == 0)
        }
        D3D12_SRV_DIMENSION_TEXTURE2DARRAY => {
            let t = unsafe { desc.Anonymous.Texture2DArray };
            of([t.MostDetailedMip, t.FirstArraySlice, t.PlaneSlice], t.MipLevels == 0 || t.ArraySize == 0)
        }
        _ => Part::Unknown,
    }
}

thread_local! {
    /// The views of the program at hand that are not of another part of their texture: the texture,
    /// whether to write it, and what they are of. Empty outside [`behind_program`].
    static USED: std::cell::RefCell<Vec<(usize, bool, Part)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Runs `run`, what a pass of ours does behind a title program that uses the views `views` and no
/// other. What it had them for tells the layouts it left ([`binding_of`]).
pub(crate) fn behind_program<T>(views: impl Iterator<Item = View>, run: impl FnOnce() -> T) -> T {
    let used = views.filter_map(|view| {
        let (resource, unordered, words) = match view {
            View::Shader(resource, words) => (resource, false, words),
            View::Unordered(resource, _, words) => (resource, true, words),
            _ => return None,
        };
        let part = part(unordered, words.as_ref());
        (resource != 0 && part != Part::Other).then_some((resource, unordered, part))
    });
    let mut before = USED.replace(used.collect());
    let result = run();
    USED.with_borrow_mut(|now| std::mem::swap(now, &mut before));
    result
}

/// What the binding of a view of title texture `title` tells of its first subresource: only that
/// the program at hand used it so, by a view of its own of that very part, and no view of its that
/// may be of it the other way. A descriptor that merely lies in its tables tells nothing, and of
/// two views that disagree it is not known which one it used.
fn binding_of(title: This, unordered: bool, words: Option<&[u32; 10]>) -> Binding {
    let title = title as usize;
    let told = part(unordered, words) == Part::First && USED.with_borrow(|used| {
        used.contains(&(title, unordered, Part::First))
            && !used.iter().any(|&(resource, other, _)| resource == title && other != unordered)
    });
    match (told, unordered) {
        (false, _) => Binding::None,
        (true, true) => Binding::Write,
        (true, false) => Binding::Read,
    }
}

#[derive(Clone)]
struct Bound {
    copy: Arc<HostTexture>,
    words: Option<Arc<[u32; 10]>>,
    alias: bool,
    title: This,
    binding: Binding,
}

impl Bound {
    fn resource(&self) -> &ID3D12Resource {
        &self.copy.texture
    }

    fn format(&self) -> DXGI_FORMAT {
        self.words.as_ref()
            .map(|words| DXGI_FORMAT(crate::resource::pc_format(words[0]) as i32))
            .filter(|&format| format != DXGI_FORMAT_UNKNOWN)
            .unwrap_or_else(|| unsafe { self.copy.texture.GetDesc() }.Format)
    }

    fn srv(&self) -> Option<D3D12_SHADER_RESOURCE_VIEW_DESC> {
        self.words.as_deref().map(|words| {
            let mut words = *words;
            words[0] = crate::resource::pc_format(words[0]);
            unsafe { std::ptr::from_ref(&words).cast::<D3D12_SHADER_RESOURCE_VIEW_DESC>().read_unaligned() }
        })
    }

    fn target(&self) -> energy::PackedTarget<'_> {
        energy::PackedTarget { resource: self.resource(), format: self.format() }
    }

    fn read(&self) -> (&Arc<HostTexture>, bool, Binding) {
        (&self.copy, self.alias, self.binding)
    }
}

fn bound(lookup: Lookup<'_>, slot: Slot) -> Option<Bound> {
    texture(lookup(slot.0, slot.1)?)
}

fn texture(view: View) -> Option<Bound> {
    let (resource, words, unordered) = match view {
        View::Shader(resource, words) => (resource, words, false),
        View::Unordered(resource, _, words) => (resource, words, true),
        _ => return None,
    };
    let title = resource as This;
    let copy = crate::resource::host_copy(title)?;
    let binding = binding_of(title, unordered, words.as_ref());
    Some(Bound { copy, words: words.map(Arc::new), alias: crate::resource::alias_of(title).is_some(), title, binding })
}

fn output(list: &HostList, lookup: Lookup<'_>, slot: Slot, transition: bool) -> Result<(Bound, u32), &'static str> {
    lookup(slot.0, slot.1)
        .ok_or("descriptor missing")
        .and_then(|view| output_view(list, view, texture, transition))
}

fn opaque_output(list: &HostList, lookup: Lookup<'_>, index: usize) -> Result<Bound, &'static str> {
    let slot = OUTPUTS[index];
    let why = OUTPUT_REFUSALS[index];
    output(list, lookup, slot, false).map(|(target, _)| target).map_err(|detail| {
        blocked_output(why, slot, detail);
        why
    })
}

fn output_view(
    list: &HostList,
    view: View,
    resolve: impl FnOnce(View) -> Option<Bound>,
    transition: bool,
) -> Result<(Bound, u32), &'static str> {
    match &view {
        View::Unordered(0, _, _) => return Err("null UAV"),
        View::Unordered(_, counter, _) if *counter != 0 => return Err("UAV has a counter"),
        View::Unordered(_, _, _) => {}
        View::Placed(true, _, _) => return Err("placed UAV has no native texture binding"),
        View::Shader(..) | View::Placed(false, ..) => return Err("descriptor is an SRV"),
        _ => return Err("descriptor is not a texture UAV"),
    }
    let target = resolve(view).ok_or("UAV has no host texture")?;
    if target.alias {
        return Err("UAV resolves to a separate alias copy");
    }
    let desc = unsafe { target.resource().GetDesc() };
    if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || desc.DepthOrArraySize != 1
        || desc.SampleDesc.Count != 1
    {
        return Err("UAV is not a single-sampled non-array 2D texture");
    }
    if !desc.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS) {
        return Err("host texture lacks ALLOW_UNORDERED_ACCESS");
    }
    if let Some(words) = target.words.as_deref() {
        let view = unsafe { std::ptr::from_ref(words).cast::<D3D12_UNORDERED_ACCESS_VIEW_DESC>().read_unaligned() };
        if view.ViewDimension != D3D12_UAV_DIMENSION_TEXTURE2D {
            return Err("UAV dimension is not Texture2D");
        }
        let part = unsafe { view.Anonymous.Texture2D };
        if part.MipSlice != 0 || part.PlaneSlice != 0 {
            return Err("UAV does not select mip and plane zero");
        }
    }
    let layout = if transition {
        list.layout_behind(&target.copy, target.binding)
            .or_else(|| surfaces::ordered_layout0(list, &target.copy))
            .ok_or("UAV layout has no local or ordered prefix transition, and its binding does not tell")?
    } else {
        list.layout_of_now(&target.copy, 0).ok_or("UAV layout is untracked")?
    };
    if layout == crate::barriers::LAYOUT_UNDEFINED {
        return Err("UAV layout is UNDEFINED");
    }
    if !transition && !crate::barriers::holds(layout, crate::barriers::ACCESS_UNORDERED_ACCESS) {
        return Err("UAV layout does not allow unordered access");
    }
    Ok((target, layout))
}

fn constant_range(view: &View) -> Option<(u64, u64)> {
    match view {
        View::Constant(address, size) => Some((*address, u64::from(*size))),
        view => crate::descriptor::host::buffer_range(view),
    }
}

fn read_constants<const N: usize>(address: u64, size: u64) -> Option<[u8; N]> {
    let address = usize::try_from(address).ok()?;
    address.checked_add(N)?;
    if address == 0 || size < N as u64 || crate::regions::touches_taken(address, N) {
        return None;
    }
    let mut bytes = [0; N];
    crate::host::read_into(address as *const u8, &mut bytes).then_some(bytes)
}

fn constants<const N: usize>(view: Option<View>) -> Option<[u8; N]> {
    let (address, size) = constant_range(&view?)?;
    read_constants(address, size)
}

pub(crate) enum ConstantSlice<const N: usize> {
    Cpu([u8; N]),
    Gpu { buffer: ID3D12Resource, offset: u64 },
}

impl<const N: usize> ConstantSlice<N> {
    pub(crate) fn gpu(&self) -> Option<energy::BufferSlice<'_>> {
        match self {
            Self::Gpu { buffer, offset } => Some(energy::BufferSlice { resource: buffer, offset: *offset, size: N as u32 }),
            Self::Cpu(_) => None,
        }
    }

    fn energy<const M: usize>(&self, offsets: [usize; M]) -> energy::Constants<'_, [f32; M]> {
        match self {
            Self::Cpu(bytes) => energy::Constants::Cpu(offsets.map(|at| float(bytes, at))),
            Self::Gpu { buffer, offset } => energy::Constants::Gpu(energy::BufferSlice {
                resource: buffer, offset: *offset, size: N as u32,
            }),
        }
    }
}

/// Reads a bound constant range where the title's shader reads it. The GPU resource
/// and refresh belong to the consuming list, including on deferred-list boots.
pub(crate) fn resolve_gpu_constant_slice<const N: usize>(
    list: &HostList,
    view: Option<View>,
) -> Option<ConstantSlice<N>> {
    let view = view?;
    let (address, size) = constant_range(&view)?;
    let len = u64::from(u32::try_from(N).ok()?);
    if address == 0 || len == 0 || size < len || !len.is_multiple_of(4) {
        return None;
    }
    let end = address.checked_add(len)?;
    let taken = crate::regions::touches_taken(usize::try_from(address).ok()?, N);
    let shadow = match view {
        View::Constant(..) if taken => crate::shadow::try_find(address, len).ok()?,
        View::Constant(..) => crate::shadow::try_find(address, len).ok()?,
        _ => crate::descriptor::host::try_buffer_copy(&view).ok().flatten()
            .filter(|(_, base, bytes)| *base == address && *bytes >= len)
            .map(|(copy, _, _)| copy.shared()),
    };
    let card_written = crate::host::late() && crate::host::flights_write(address as usize, end as usize);
    if let Some(shadow) = shadow
        && (!taken || shadow.only_held())
        && (taken || shadow.only_held() || card_written || !matches!(view, View::Constant(..)))
    {
        use crate::askwhy::{Ask, Who};
        let offset = shadow.offset_in(address)?;
        if !offset.is_multiple_of(4) || shadow.left(address) < len {
            return None;
        }
        shadow.refresh(list, address, len, Ask::sized(Who::TableCbv, len));
        // The host constants scratch path orders preceding in-flight GPU writes.
        let desc = unsafe { shadow.buffer.GetDesc() };
        let (buffer, offset) = if (card_written && !shadow.writes_stay())
            || desc.Flags.contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE)
        {
            list.card_constants_at(&shadow, address, len)?
        } else {
            (shadow.buffer.clone(), offset)
        };
        list.keep(&buffer);
        return Some(ConstantSlice::Gpu { buffer, offset });
    }
    if taken || card_written {
        return None;
    }
    read_constants(address, size).map(ConstantSlice::Cpu)
}

fn snapshot_water_bias(list: &HostList, source: energy::BufferSlice<'_>) -> Option<ID3D12Resource> {
    let size = surfaces::BIAS_BYTES as u64;
    energy::validate_slice(&source, size as u32).ok()?;
    let host = crate::host::host()?;
    let buffer = hit::make_buffer(
        &host.device, size, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_COMMON,
    ).ok()?;
    list.flush_pending_barriers();
    crate::barriers::card_copy_before(list, Some(source.resource), &buffer, false);
    // SAFETY: the validated source range and the dedicated destination are kept by the list.
    unsafe { list.list.CopyBufferRegion(&buffer, 0, source.resource, source.offset, size) };
    crate::barriers::card_copy_after(list, Some(source.resource), &buffer);
    list.note_gpu_work();
    list.keep(source.resource);
    list.keep(&buffer);
    Some(buffer)
}

fn stable_texture(extent: [u32; 2], format: DXGI_FORMAT) -> Result<ID3D12Resource, &'static str> {
    energy::check_extent(extent)?;
    let host = crate::host::host().ok_or("no host device for raw reflections")?;
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(extent[0]),
        Height: extent[1],
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..Default::default()
    };
    let mut resource = None;
    // SAFETY: the descriptor describes a single-sampled texture with a typed format.
    unsafe {
        host.device.CreateCommittedResource(
            &heap, D3D12_HEAP_FLAG_NONE, &desc, energy::GUIDES_READ, None, &mut resource,
        )
    }
    .map_err(|_| "creating a raw reflection texture failed")?;
    resource.ok_or("creating a raw reflection texture returned no resource")
}

/// Leaves the reserved texture in its read state between submitted lists.
fn copy_to_stable(
    list: &HostList,
    source: &Bound,
    target: &ID3D12Resource,
    extent: [u32; 2],
    format: DXGI_FORMAT,
) -> Result<(), &'static str> {
    // A placed view may denote the bytes of the live producing target.
    let copy = if let Some(alias) = crate::resource::alias_of(source.title) {
        crate::resource::host_copy(alias).ok_or("raw reflection alias has no live source")?
    } else {
        source.copy.clone()
    };
    let resource = &copy.texture;
    energy::check_texture(resource, extent, format)?;
    list.flush_pending_barriers();
    let layout = list.layout_of_now(&copy, 0)
        .filter(|layout| *layout != crate::barriers::LAYOUT_UNDEFINED)
        .ok_or("raw reflection copy source layout is unknown")?;
    let bracket = (!crate::barriers::holds(layout, crate::barriers::ACCESS_COPY_SOURCE))
        .then(|| crate::barriers::around(resource, [0; 6], layout, crate::barriers::ACCESS_COPY_SOURCE));
    if let Some([enter, _]) = bracket.as_ref() {
        crate::barriers::record_textures7(&list.list7, std::slice::from_ref(enter));
    }
    let location = |resource: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: borrowed interface is retained by the list before returning.
        pResource: std::mem::ManuallyDrop::new(Some(unsafe { std::mem::transmute_copy(resource) })),
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
    };
    let region = D3D12_BOX { left: 0, top: 0, front: 0, right: extent[0], bottom: extent[1], back: 1 };
    let read = energy::GUIDES_READ;
    let copy_dest = D3D12_RESOURCE_STATE_COPY_DEST;
    // SAFETY: both textures cover the same region, with copy-compatible formats.
    unsafe {
        list.list.ResourceBarrier(&[crate::host::transition(target, read, copy_dest)]);
        list.list.CopyTextureRegion(&location(target), 0, 0, 0, &location(resource), Some(&region));
        list.list.ResourceBarrier(&[crate::host::transition(target, copy_dest, read)]);
    }
    if let Some([_, back]) = bracket.as_ref() {
        crate::barriers::record_textures7(&list.list7, std::slice::from_ref(back));
    }
    list.note_gpu_work();
    list.hold(Box::new(copy));
    list.keep(target);
    Ok(())
}

fn boot_rays(frame: BootFrame, extent: [u32; 2]) -> Result<ID3D12Resource, &'static str> {
    let mut seen = seen();
    if frame.generation != state::boot_generation() {
        return Err("the ray words belong to a retired render generation");
    }
    if let Some((generation, size, rays)) = &seen.boot_rays
        && *generation == frame.generation && *size == extent
    {
        return Ok(rays.clone());
    }
    let rays = stable_texture(extent, DXGI_FORMAT_R32_UINT)?;
    seen.boot_rays = Some((frame.generation, extent, rays.clone()));
    Ok(rays)
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn float(bytes: &[u8], at: usize) -> f32 {
    f32::from_bits(word(bytes, at))
}

fn frame_constants(lookup: Lookup<'_>) -> Option<[u8; FRAME_BYTES]> {
    constants(lookup(FRAME.0, FRAME.1))
}

fn frame_value(lookup: Lookup<'_>) -> Option<u32> {
    frame_constants(lookup).map(|bytes| word(&bytes, FRAME_VALUE))
}

fn live_render() -> Result<[u32; 2], &'static str> {
    crate::dlss::dispatch_sizes().map(|[w,h,_,_]| [w,h])
        .or_else(|| crate::rr::gbuffer::latest().map(|b| b.size))
        .ok_or("no live render size")
}

/// BEER Lite (`PROSECCO_T7_LITE=1`): fewer steps in the clean-up filter and
/// the title's medium reflections in place of its ultra ones.
pub fn lite() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switched(std::env::var_os("PROSECCO_T7_LITE").as_deref()))
}

fn switched(value: Option<&std::ffi::OsStr>) -> bool {
    value == Some(std::ffi::OsStr::new("1"))
}

/// The title's `reflection_quality` while the raw reflections run, whatever
/// was picked; nothing without them.
pub fn reflection_quality() -> Option<f64> {
    armed().then(|| quality_of(lite()))
}

fn quality_of(lite: bool) -> f64 {
    if lite { 1.0 } else { 3.0 }
}

fn trace_grid(render: [u32; 2]) -> [u32; 2] {
    render
}

#[test]
fn lite_is_off_unless_asked() {
    for off in [None, Some(""), Some("0"), Some("true"), Some("1 ")] {
        assert!(!switched(off.map(std::ffi::OsStr::new)));
    }
    assert!(switched(Some(std::ffi::OsStr::new("1"))));
    assert_eq!((quality_of(false), quality_of(true)), (3.0, 1.0));
}

fn asked() -> bool {
    state::decision().0
}

fn sighted(observed: Option<u32>, sight: Sight) -> Token {
    if observed.is_some() {
        return state::note_sight(observed, sight);
    }
    blocked(FRAME_UNREADABLE);
    state::note_sight(None, Sight::Blocked);
    Token::STOCK
}

fn token_at(observed: Option<u32>) -> Token {
    let token = state::token_of(observed);
    if token.issued && observed == Some(token.title_frame) { token } else { Token::STOCK }
}

fn refuse(token: Token, why: &'static str) {
    if token.raw {
        state::taint(Taint::Refused(why));
    } else {
        if !OUTPUT_REFUSALS.contains(&why) {
            blocked(why);
        }
        state::note_sight(Some(token.title_frame), Sight::Blocked);
    }
}

/// The token one of the five programs binds under: found by the frame value in its own scene constants, stock, counted and tainting a raw frame when that value is missing or unexplained. The dither declares no frame constants: it is bound by the value its table holds when a token explains it, else by the newest two tokens.
pub(crate) fn bind_token(program: u64, lookup: Lookup<'_>) -> Token {
    if let Some(frame) = state::boot_frame() {
        return frame.token;
    }
    if program == state::MATERIAL {
        return state::bind_dither(frame_value(lookup));
    }
    let value = frame_value(lookup);
    if value.is_none() {
        blocked(FRAME_UNREADABLE);
    }
    state::bind(program, value)
}

fn surface_capture_frame(boot: Option<BootFrame>, lookup: Lookup<'_>) -> Option<surfaces::FrameKey> {
    let token = boot.map_or_else(|| token_at(frame_value(lookup)), |frame| frame.token);
    if !token.raw || !token.knobs.guides {
        return None;
    }
    match boot {
        Some(_) => surfaces::capture_key(),
        None => Some(surfaces::FrameKey::Legacy(state::frame_of(token))),
    }
}

/// Runs what the raw chain owes after a title compute dispatch of `program`; true when a host pass was recorded and the title's state must be set again.
pub(crate) fn dispatched(list: &HostList, program: u64, lookup: Lookup<'_>, boot: Option<BootFrame>) -> bool {
    let Some(role) = state::role_of(program) else {
        return false;
    };
    if surfaces::captures(program)
        && let Some(key) = surface_capture_frame(boot, lookup)
    {
        if indirect::condition().is_some() {
            // A zero-count indirect dispatch does not produce readable guides.
            surfaces::note_predicated_capture();
        } else {
            surfaces::note(list, key, program, lookup, || {
                let (slot, dwords) = surfaces::FRAME;
                match resolve_gpu_constant_slice::<{ surfaces::BIAS_BYTES }>(list, lookup(slot, dwords))? {
                    ConstantSlice::Cpu(bytes) => surfaces::Bias::of_bytes(&bytes),
                    gpu => {
                        let backing = gpu.gpu()?;
                        let buffer = snapshot_water_bias(list, backing)?;
                        surfaces::Bias::of_slice(energy::BufferSlice {
                            resource: &buffer, offset: 0, size: surfaces::BIAS_BYTES as u32,
                        })
                    }
                }
            });
        }
    }
    if let Some(frame) = boot {
        return boot_dispatched(list, frame, role, lookup);
    }
    match role {
        Role::Sibling => false,
        Role::Prepass => {
            rays_seen(lookup);
            false
        }
        Role::Resolve => resolved(list, lookup),
        Role::Water => layered(list, layers::Layer::Water, lookup),
        Role::Alpha => layered(list, layers::Layer::Alpha, lookup),
        Role::StockOnly => {
            sighted(frame_value(lookup), Sight::StockOnly);
            false
        }
        Role::SsrVariant => {
            sighted(frame_value(lookup), Sight::SsrVariant);
            false
        }
        Role::ComputeForm => {
            sighted(frame_value(lookup), Sight::ComputeForm);
            false
        }
        Role::ComputeTrace => {
            let token = sighted(frame_value(lookup), Sight::ComputeForm);
            if token.raw || (token.issued && asked()) {
                capture(list, lookup, COMPUTE_TRACE, None, token);
            }
            false
        }
    }
}

fn boot_dispatched(list: &HostList, frame: BootFrame, role: Role, lookup: Lookup<'_>) -> bool {
    let token = frame.token;
    let recorded = match role {
        Role::Prepass => {
            let save = || {
                let grid = trace_grid(live_render()?);
                let rays = bound(lookup, RAYS).ok_or("the opaque ray words are unavailable")?;
                let target = boot_rays(frame, grid)?;
                hit::list2(list)?;
                copy_to_stable(list, &rays, &target, grid, DXGI_FORMAT_R32_UINT)
            };
            match save() {
                Ok(()) => state::boot_producer(list, frame, Producer::Rays),
                Err(why) => {
                    blocked(why);
                    state::boot_refused(frame, why);
                }
            }
            return false;
        }
        Role::Resolve => opaque(list, lookup, token, Some(frame))
            .and_then(|bindings| record_energy(list, token, &bindings, Some(frame))),
        Role::Water | Role::Alpha => {
            let layer = if role == Role::Water { layers::Layer::Water } else { layers::Layer::Alpha };
            layer_bindings(list, lookup).and_then(|bindings| record_layer(list, layer, token, &bindings, Some(frame)))
        }
        Role::ComputeTrace => {
            boot_trace(list, frame, lookup, COMPUTE_TRACE, None);
            return false;
        }
        Role::Sibling | Role::ComputeForm => return false,
        Role::StockOnly | Role::SsrVariant => {
            // Some stock programs run for secondary views. The primary energy/hit stamps
            // determine whether this evaluate consumed a complete raw view.
            return false;
        }
    };
    if let Err(why) = recorded {
        if !OUTPUT_REFUSALS.contains(&why) {
            blocked(why);
        }
        if role == Role::Resolve {
            state::boot_refused(frame, why);
        }
        return false;
    }
    true
}

fn rays_seen(lookup: Lookup<'_>) {
    let token = token_at(frame_value(lookup));
    if !token.issued || !(token.raw || asked()) {
        return;
    }
    if let Some(rays) = bound(lookup, RAYS) {
        seen().rays.put(token, rays.copy);
    }
}

struct Opaque {
    samples: Bound,
    rays: ID3D12Resource,
    title_rays: Option<Arc<HostTexture>>,
    material: Bound,
    exposure: Bound,
    outputs: [Bound; 2],
    scales: ConstantSlice<8>,
    frame: ConstantSlice<FRAME_BYTES>,
    extent: [u32; 2],
}

fn opaque(list: &HostList, lookup: Lookup<'_>, token: Token, boot: Option<BootFrame>) -> Result<Opaque, &'static str> {
    let scales = resolve_gpu_constant_slice(list, lookup(SCALES.0, SCALES.1))
        .ok_or("the energy scale constants have no usable backing")?;
    let frame = resolve_gpu_constant_slice(list, lookup(FRAME.0, FRAME.1))
        .ok_or("the frame constants have no usable backing")?;
    let extent = live_render()?;
    let (rays, title_rays) = if let Some(boot) = boot {
        hit::list2(list)?;
        (boot_rays(boot, trace_grid(extent))?, None)
    } else {
        let rays = seen().rays.get(token).cloned().ok_or("the ray words of this frame were not seen")?;
        (rays.texture.clone(), Some(rays))
    };
    Ok(Opaque {
        samples: bound(lookup, SAMPLES).ok_or("the opaque samples are not bound")?,
        rays,
        title_rays,
        material: bound(lookup, MATERIAL).ok_or("the material guide is not bound")?,
        exposure: bound(lookup, EXPOSURE).ok_or("the exposure is not bound")?,
        outputs: [
            opaque_output(list, lookup, 0)?,
            opaque_output(list, lookup, 1)?,
        ],
        scales,
        frame,
        extent,
    })
}

struct Readable<'a> {
    list: &'a HostList,
    back: Vec<crate::barriers::Texture>,
}

impl Drop for Readable<'_> {
    fn drop(&mut self) {
        crate::barriers::record_textures7(&self.list.list7, &self.back);
    }
}

fn readable<'a>(list: &'a HostList, reads: &[(&Arc<HostTexture>, bool, Binding)]) -> Result<Readable<'a>, &'static str> {
    list.flush_pending_barriers();
    let mut done = Vec::with_capacity(reads.len());
    let (mut to, mut back) = (Vec::new(), Vec::new());
    for (copy, alias, binding) in reads {
        if *alias || done.contains(&Arc::as_ptr(copy)) {
            continue;
        }
        done.push(Arc::as_ptr(copy));
        match list.layout_behind(copy, *binding).or_else(|| list.layout_of_now(copy, 0)) {
            None => {}
            Some(crate::barriers::LAYOUT_UNDEFINED) => return Err("a raw reflection input has no defined layout"),
            Some(layout) if crate::barriers::holds(layout, crate::barriers::ACCESS_SHADER_RESOURCE) => {}
            Some(layout) => {
                let [enter, leave] =
                    crate::barriers::around(&copy.texture, [0; 6], layout, crate::barriers::ACCESS_SHADER_RESOURCE);
                to.push(enter);
                back.push(leave);
            }
        }
    }
    if !to.is_empty() {
        list.note_gpu_work();
        crate::barriers::record_textures7(&list.list7, &to);
    }
    Ok(Readable { list, back })
}

fn record_energy(list: &HostList, token: Token, opaque: &Opaque, boot: Option<BootFrame>) -> Result<(), &'static str> {
    let _title_rays = opaque.title_rays.as_ref()
        .map(|rays| readable(list, &[(rays, false, Binding::None)]))
        .transpose()?;
    let _readable = readable(list, &[opaque.samples.read(), opaque.material.read(), opaque.exposure.read()])?;
    let fault = state::fault();
    let ray_grid = trace_grid(opaque.extent);
    let readback = energy::record(
        list,
        energy::Inputs {
            samples: opaque.samples.resource(),
            rays: &opaque.rays,
            ray_grid,
            material: opaque.material.resource(),
            material_srv: opaque.material.srv(),
            exposure: opaque.exposure.resource(),
            exposure_srv: opaque.exposure.srv(),
        },
        [opaque.outputs[0].target(), opaque.outputs[1].target()],
        opaque.extent,
        energy::Params {
            scales: opaque.scales.energy([0, 4]),
            frame: opaque.frame.energy([0x190, 0x90, 0x74]),
            keep_mask: token.knobs.keep,
            force_unit_factor: unit_factor(fault),
            tint: tint(fault),
        },
        state::words_asked().then(|| u64::from(token.serial)),
    )?;
    if let Some(frame) = boot {
        state::boot_producer(list, frame, Producer::Energy);
    } else {
        state::note_energy();
    }
    if let Some(readback) = readback {
        let mut seen = seen();
        if seen.readbacks.len() >= READBACKS_KEPT {
            seen.readbacks.remove(0);
        }
        seen.readbacks.push(readback);
    }
    Ok(())
}

fn resolved(list: &HostList, lookup: Lookup<'_>) -> bool {
    let Some(value) = frame_value(lookup) else {
        state::forget_resolve();
        sighted(None, Sight::Resolve);
        return false;
    };
    let token = token_at(Some(value));
    if !token.issued || !(token.raw || asked()) {
        state::resolved(value, true);
        return false;
    }
    let result = opaque(list, lookup, token, None).and_then(|bindings| {
        if token.raw {
            record_energy(list, token, &bindings, None)?;
        }
        Ok(())
    });
    match result {
        Ok(()) => {
            state::resolved(value, true);
            token.raw
        }
        Err(why) => {
            if !OUTPUT_REFUSALS.contains(&why) {
                blocked(why);
            }
            state::resolved(value, false);
            false
        }
    }
}

struct Layered {
    samples: Bound,
    owners: Bound,
    outputs: [(Bound, u32); 2],
    extent: [u32; 2],
}

fn layer_outputs(
    results: [Result<(Bound, u32), &'static str>; 2],
) -> Result<[(Bound, u32); 2], &'static str> {
    match results {
        [Ok(first), Ok(second)] => Ok([first, second]),
        [Ok(only), Err(_)] | [Err(_), Ok(only)] => Ok([only.clone(), only]),
        [Err(first), Err(second)] => {
            blocked_output(OUTPUT_REFUSALS[2], LAYER_OUTPUTS[0], first);
            blocked_output(OUTPUT_REFUSALS[3], LAYER_OUTPUTS[1], second);
            Err(OUTPUT_REFUSALS[2])
        }
    }
}

fn layer_bindings(list: &HostList, lookup: Lookup<'_>) -> Result<Layered, &'static str> {
    list.flush_pending_barriers();
    let outputs = LAYER_OUTPUTS.map(|slot| {
        let (target, layout) = output(list, lookup, slot, true)?;
        if target.format() != DXGI_FORMAT_R32_UINT {
            return Err("UAV does not hold packed R32_UINT reflection color");
        }
        Ok((target, layout))
    });
    Ok(Layered {
        samples: bound(lookup, LAYER_SAMPLES).ok_or("the layer samples are not bound")?,
        owners: bound(lookup, LAYER_OWNERS).ok_or("the layer owners are not bound")?,
        outputs: layer_outputs(outputs)?,
        extent: live_render()?,
    })
}

fn record_layer(list: &HostList, layer: layers::Layer, token: Token, layered: &Layered, boot: Option<BootFrame>) -> Result<(), &'static str> {
    let [(first, _), (second, _)] = &layered.outputs;
    if [first, second].iter().any(|output| {
        output.resource() == layered.samples.resource() || output.resource() == layered.owners.resource()
    }) {
        return Err("a layer output aliases a layer input");
    }
    let pass = layers::plan(
        layer,
        layers::Inputs {
            samples: layered.samples.resource(),
            sample_format: layered.samples.format(),
            owners: layered.owners.resource(),
        },
        [first.target(), second.target()],
        layered.extent,
        token.knobs.keep,
        tint(state::fault()),
    )?;
    let _readable = readable(list, &[layered.samples.read(), layered.owners.read()])?;
    let (to, back): (Vec<_>, Vec<_>) = layered.outputs.iter().enumerate().filter_map(|(i, (target, layout))| {
        let same = i == 1 && first.resource() == second.resource();
        (!same && !crate::barriers::holds(*layout, crate::barriers::ACCESS_UNORDERED_ACCESS))
            .then(|| surfaces::bracket(target.resource(), surfaces::Use::Write, *layout))
    }).map(|[enter, leave]| (enter, leave)).unzip();
    crate::barriers::record_textures7(&list.list7, &to);
    pass.record(list);
    crate::barriers::record_textures7(&list.list7, &back);
    if let Some(frame) = boot {
        state::boot_producer(list, frame, Producer::Layer);
    } else {
        state::note_layer();
    }
    Ok(())
}

fn layered(list: &HostList, layer: layers::Layer, lookup: Lookup<'_>) -> bool {
    let token = sighted(frame_value(lookup), Sight::Sibling);
    if !token.issued || !(token.raw || asked()) {
        return false;
    }
    let bindings = match layer_bindings(list, lookup) {
        Ok(bindings) => bindings,
        Err(why) => {
            refuse(token, why);
            return false;
        }
    };
    if !token.raw {
        return false;
    }
    if let Err(why) = record_layer(list, layer, token, &bindings, None) {
        state::taint(Taint::Refused(why));
    }
    true
}

fn with_boot_view<T>(
    frame: BootFrame,
    depth: &ID3D12Resource,
    render: [u32; 2],
    f: impl FnOnce(&mut BootView) -> T,
) -> Result<T, &'static str> {
    let mut seen = seen();
    let grid = trace_grid(render);
    if frame.generation != state::boot_generation() {
        return Err("the trace belongs to a retired render generation");
    }
    seen.boot_views.retain(|view| view.generation == frame.generation);
    let index = match seen.boot_views.iter().position(|view| {
        view.depth == *depth && view.render == render && view.grid == grid
    }) {
        Some(index) => index,
        None => {
            if seen.boot_views.len() >= 4 {
                return Err("too many raw reflection depth routes");
            }
            let host = crate::host::host().ok_or("no host device for raw reflection trace")?;
            seen.boot_views.push(BootView {
                generation: frame.generation, depth: depth.clone(), render, grid,
                distance: stable_texture(grid, DXGI_FORMAT_R16G16_FLOAT)?,
                owners: stable_texture(grid, DXGI_FORMAT_R32_UINT)?,
                stamp: hit::boot_stamp(&host.device)?,
                clock: hit::clock()?,
                captures: Vec::with_capacity(9),
            });
            seen.boot_views.len() - 1
        }
    };
    Ok(f(&mut seen.boot_views[index]))
}

fn matches_viewport(render: [u32; 2], viewport: [f32; 4]) -> bool {
    let [x, y, w, h] = viewport;
    x == 0.0 && y == 0.0 && w.is_finite() && h.is_finite()
        && [w, h].map(|v| v.round() as u32) == render
}

fn boot_trace(
    list: &HostList,
    frame: BootFrame,
    lookup: Lookup<'_>,
    slots: [Slot; 3],
    viewport: Option<[f32; 4]>,
) {
    let capture = || {
        let render = live_render()?;
        if viewport.is_some_and(|viewport| !matches_viewport(render, viewport)) {
            return Ok(());
        }
        let grid = trace_grid(render);
        let depth = bound(lookup, DEPTH).ok_or("the trace depth is not bound")?;
        distance::depth_view(depth.resource(), render)?;
        let distance = bound(lookup, slots[0]).ok_or("the trace distance is not bound")?;
        let owners = bound(lookup, slots[1]).ok_or("the trace owners are not bound")?;
        energy::check_texture(distance.resource(), grid, DXGI_FORMAT_R16G16_FLOAT)?;
        energy::check_texture(owners.resource(), grid, DXGI_FORMAT_R32_UINT)?;
        let camera = constants::<480>(lookup(slots[2].0, slots[2].1))
            .and_then(|bytes| hit::Camera::of_bytes(&bytes))
            .ok_or("the raw trace camera is unavailable")?;
        let pair = [distance.copy.clone(), owners.copy.clone()];
        let reserved = with_boot_view(frame, depth.resource(), render, |view| {
            view.reserve(frame, pair).then(|| {
                (view.distance.clone(), view.owners.clone(), view.stamp.clone(), view.clock.clone())
            })
        })?;
        let Some((hit, words, stamp, clock)) = reserved else {
            return Ok(());
        };
        // The GPU may execute this producer before an evaluate that recorded first.
        let view = hit::View { frame: frame.sequence, depth_serial: depth.resource().as_raw() as u64, render };
        let written = (|| {
            // Both copies use this same direct list. Validate once before either.
            let native = hit::list2(list)?;
            copy_to_stable(list, &distance, &hit, grid, DXGI_FORMAT_R16G16_FLOAT)?;
            copy_to_stable(list, &owners, &words, grid, DXGI_FORMAT_R32_UINT)?;
            hit::mark_boot(list, native, &stamp, &clock, camera, view, state::fault() == Some(Fault::Stamp));
            list.hold(Box::new(depth.copy.clone()));
            Ok::<(), &'static str>(())
        })();
        with_boot_view(frame, depth.resource(), render, |view| {
            if written.is_ok() {
                if let Some(capture) = view.captures.iter_mut().find(|capture| capture.frame == frame) {
                    capture.camera = Some(camera);
                }
            } else {
                view.captures.retain(|capture| capture.frame != frame || capture.camera.is_some());
            }
        })?;
        written?;
        Ok::<(), &'static str>(())
    };
    if let Err(why) = capture() {
        // A secondary draw with a missing descriptor cannot revoke a valid primary capture.
        blocked(why);
    }
}

/// The camera the title traced this frame's reflections with. One evaluation
/// claims it under the same lock that found it: a second one, or another
/// trace of the frame, never gets it again.
pub(crate) fn boot_trace_camera(
    frame: BootFrame,
    depth: &ID3D12Resource,
    render: [u32; 2],
    jitter: [f32; 2],
) -> Option<hit::Camera> {
    let mut seen = seen();
    let view = seen.boot_views.iter_mut()
        .find(|view| view.generation == frame.generation && view.depth == *depth && view.render == render)?;
    let capture = view.captures.iter_mut().find(|capture| capture.frame == frame && !capture.consumed)?;
    let camera = capture.camera.filter(|camera| hit::jitter_matches(camera.jitter_pixels(render), jitter))?;
    capture.consumed = true;
    Some(camera)
}

pub(crate) fn boot_hit_trace(
    frame: BootFrame,
    depth: &ID3D12Resource,
    render: [u32; 2],
    camera: hit::Camera,
) -> Result<hit::Matched, &'static str> {
    distance::depth_view(depth, render)?;
    with_boot_view(frame, depth, render, |view| hit::Matched {
        distance: view.distance.clone(), owners: view.owners.clone(),
        grid: view.grid, camera,
        view: hit::View { frame: frame.sequence, depth_serial: depth.as_raw() as u64, render },
        stamp: view.stamp.clone(), clock: view.clock.clone(),
    })
}

fn traced(
    list: &HostList,
    lookup: Lookup<'_>,
    slots: [Slot; 3],
    viewport: Option<[f32; 2]>,
    token: Token,
) -> Result<(), &'static str> {
    let render = live_render()?;
    if let Some(drawn) = viewport.map(|size| size.map(|n| n.round() as u32))
        && drawn != render
    {
        let n = OTHER_VIEWS.fetch_add(1, Relaxed) + 1;
        if said(n) {
            tracing::info!(
                "LARP_RR_RAW_TRACE_OTHER_VIEW n={n} viewport={}x{} render={}x{}",
                drawn[0],
                drawn[1],
                render[0],
                render[1]
            );
        }
        return Ok(());
    }
    let distance = bound(lookup, slots[0]).ok_or("the trace distance is not bound")?;
    let owners = bound(lookup, slots[1]).ok_or("the trace owners are not bound")?;
    let camera = constants::<480>(lookup(slots[2].0, slots[2].1)).ok_or("the trace view constants are unreadable")?;
    let depth = bound(lookup, DEPTH).ok_or("the trace depth is not bound")?;
    let frame = state::frame_of(token);
    let depth_serial = depth.resource().as_raw() as u64;
    let view = match viewport {
        Some(viewport) => hit::View::from_drawn_viewport(frame, depth_serial, viewport)?,
        None => hit::View { frame, depth_serial, render },
    };
    if !token.raw {
        return Ok(());
    }
    hit::note(
        list,
        view,
        trace_grid(render),
        distance.resource(),
        owners.resource(),
        &camera,
        state::fault() == Some(Fault::Stamp),
    )?;
    let mut seen = seen();
    if seen.traces.len() >= TRACES_KEPT {
        seen.traces.remove(0);
    }
    seen.traces.push(Traced { frame, distance: distance.copy, owners: owners.copy });
    Ok(())
}

fn capture(list: &HostList, lookup: Lookup<'_>, slots: [Slot; 3], viewport: Option<[f32; 2]>, token: Token) {
    if let Err(why) = traced(list, lookup, slots, viewport, token) {
        blocked(why);
    }
}

/// Whether a pipeline with these stage programs is the drawn form of the reflection trace.
pub(crate) fn trace_stages(mut programs: impl Iterator<Item = u64> + Clone) -> bool {
    programs.clone().any(|program| program == TRACE_VERTEX) && programs.any(|program| TRACE_PIXEL.contains(&program))
}

/// Notes the drawn form of the trace for the frame whose constants it carries; a draw at another extent than the render size is another view and is left alone.
pub(crate) fn trace_drawn(list: &HostList, viewport: Option<[f32; 4]>, lookup: Lookup<'_>) {
    let Some(viewport) = viewport else { return };
    if let Some(frame) = state::boot_frame() {
        boot_trace(list, frame, lookup, DRAWN_TRACE, Some(viewport));
        return;
    }
    let [x, y, w, h] = viewport;
    if x != 0.0 || y != 0.0 {
        return;
    }
    let viewport = Some([w, h]);
    let token = match frame_value(lookup) {
        Some(value) => token_at(Some(value)),
        None => sighted(None, Sight::Sibling),
    };
    if viewport.is_none() || !token.issued || !(token.raw || asked()) {
        return;
    }
    capture(list, lookup, DRAWN_TRACE, viewport, token);
}

pub fn prepare_beer() -> Result<(), &'static str> {
    energy::prepare()?;
    layers::prepare()?;
    distance::prepare()?;
    hit::prepare()?;
    guides::glass::prepare()?;
    guides::water::prepare()?;
    if state::plus_enabled() && let Err(why) = guides::specular_motion::prepare() {
        tracing::warn!(why, "BEER+ motion prewarm failed, retaining BEER guides");
    }
    prepare();
    Ok(())
}

fn prepare() {
    if PREPARED.load(Relaxed) || !state::preparing() {
        return;
    }
    PREPARED.store(true, Relaxed);
    // Prosecco runs fence callbacks independently of RT compaction.
    let made = |pass: HostPass, result: Result<(), &'static str>| {
        if let Err(why) = result {
            tracing::warn!("LARP_RR_RAW_HOST_PASS pass={} refused=\"{why}\"", pass.name());
        }
        state::note_host_pso(pass, result.is_ok());
    };
    made(HostPass::Energy, energy::prepare());
    made(HostPass::Water, layers::prepare());
    made(HostPass::Alpha, layers::prepare());
    made(HostPass::Distance, distance::prepare().and_then(|()| hit::prepare()));
    if state::words_asked()
        && let Err(why) = energy::prepare_counts()
    {
        tracing::warn!("LARP_RR_RAW_WORDS refused=\"{why}\"");
    }
}

fn poll_words() {
    seen().readbacks.retain(|readback| match readback.poll() {
        Ok(Some(counts)) => {
            state::note_words(state::Words {
                serial: counts.serial as u16,
                sentinel: counts.sentinel,
                canon_nan: counts.canon_nan,
            });
            false
        }
        Ok(None) => true,
        Err(_) => false,
    });
}

fn unit_factor(fault: Option<Fault>) -> f32 {
    if fault == Some(Fault::Energy) { 1.0 } else { 0.0 }
}

fn tint(fault: Option<Fault>) -> f32 {
    if fault == Some(Fault::Tint) { 1.3 } else { 1.0 }
}

const STAMP_POLLS: usize = 16;

fn drain_stamps(
    mut poll: impl FnMut() -> Result<Option<(u64, hit::Stamp)>, (u64, &'static str)>,
    mut report: impl FnMut(u64, bool, Option<&'static str>),
) {
    for _ in 0..STAMP_POLLS {
        match poll() {
            Ok(None) => return,
            Ok(Some((serial, stamp))) => report(serial, stamp == hit::Stamp::Matched, None),
            Err((serial, why)) => report(serial, false, Some(why)),
        }
    }
}

pub(crate) fn poll_stamps() {
    state::poll_boot_reports();
    drain_stamps(hit::poll_stamp, |serial, matched, lost| {
        if let Some(why) = lost {
            blocked(why);
        }
        state::stamped(serial, matched);
    });
}

fn present_armed(list: &HostList) {
    prepare();
    poll_stamps();
    poll_words();
    let present = crate::queue::presented();
    if present.is_multiple_of(120) {
        let counts = surfaces::counts();
        tracing::info!(
            present, water_captured = counts.water_captured, glass_captured = counts.glass_captured,
            water_recorded = counts.water_recorded, glass_recorded = counts.glass_recorded, water_dropped = counts.water_dropped,
            glass_dropped = counts.glass_dropped, owners_dropped = counts.owners_dropped,
            water_no_owners = counts.water_no_owners, glass_no_owners = counts.glass_no_owners,
            water_unused = counts.water_unused, glass_unused = counts.glass_unused,
            water_superseded = counts.water_superseded, glass_superseded = counts.glass_superseded,
            ring_miss = counts.ring_miss, predicated_captures = counts.predicated_captures,
            "LARP_RR_RAW_SURFACES"
        );
    }
    let clock = if state::boot_mode() {
        Some(present + 1)
    } else {
        state::clock()
    };
    if let Some(clock) = clock
        && let Err(why) = hit::present(list, clock)
    {
        blocked(why);
    }
}

fn present_with(armed: bool, run: impl FnOnce()) {
    if armed {
        run();
    }
}

/// The present-time work of an armed boot: host passes are prepared once, late reports are read and the clock of the next frame is written.
pub(crate) fn present(list: &HostList) {
    present_with(armed(), || present_armed(list));
}

/// The token an upscaler evaluate runs under: the one the opaque resolve of this frame ran under.
pub(crate) fn begin_eval(reconstruction_capable: bool) -> state::Eval {
    if !armed() || state::boot_mode() {
        return state::Eval::STOCK;
    }
    let eval = state::begin_eval(reconstruction_capable);
    EVAL_RAW.store(eval.raw, Relaxed);
    eval
}

/// Reports how the evaluate begun last ended; false means the result must not count as an RR fallback.
pub(crate) fn evaluated(reconstructed: Option<bool>) -> bool {
    state::boot_mode() || state::evaluated(reconstructed)
}

/// Whether the resolve snapshot of the stock hit distance has no reader this frame: the frame being recorded and the last evaluate are both raw.
pub(crate) fn replaces_snapshot() -> bool {
    replaces_hit() && frame_token().raw
}

/// Whether the evaluate being recorded takes its hit distance from the raw chain instead of the resolve snapshot.
pub(crate) fn replaces_hit() -> bool {
    armed() && (state::boot_mode() || EVAL_RAW.load(Relaxed))
}

fn hit_chain(
    list: &HostList,
    token: Token,
    depth: &ID3D12Resource,
    diffuse_albedo: &ID3D12Resource,
    targets: guides::Targets<'_>,
    render: [u32; 2],
    jitter: [f32; 2],
) -> Result<(), &'static str> {
    let frame = state::frame_of(token);
    let trace = hit::take(hit::View { frame, depth_serial: depth.as_raw() as u64, render }, jitter)?;
    let copies = seen()
        .traces
        .iter()
        .rev()
        .find(|traced| {
            traced.frame == frame && traced.distance.texture == trace.distance && traced.owners.texture == trace.owners
        })
        .map(|traced| (traced.distance.clone(), traced.owners.clone()))
        .ok_or("the trace of this frame is no longer held")?;
    let _readable = readable(list, &[(&copies.0, false, Binding::None), (&copies.1, false, Binding::None)])?;
    record_surface_chain(list, &trace, depth, diffuse_albedo, targets, jitter, token, Some(surfaces::FrameKey::Legacy(frame)), None).map(|_| ())
}

/// Records the optional layers with the matched trace's frame key and keeps their
/// title-resource transitions active until all guide passes have been recorded.
pub(crate) fn record_surface_chain(
    list: &HostList,
    trace: &hit::Matched,
    depth: &ID3D12Resource,
    diffuse_albedo: &ID3D12Resource,
    targets: guides::Targets<'_>,
    jitter: [f32; 2],
    token: Token,
    key: Option<surfaces::FrameKey>,
    motion: Option<guides::ChainMotion<'_>>,
) -> Result<Option<ID3D12Resource>, &'static str> {
    let render = trace.view.render;
    let surface_guides = token.raw && token.knobs.guides;
    let held = key.filter(|_| surface_guides).map(surfaces::take_for_eval).unwrap_or_default();
    let policy = if surface_guides { surfaces::GuidePolicy::Surfaces } else { surfaces::GuidePolicy::Off };
    let mut layers = held.layers(list, surfaces::Scene { depth, render, grid: trace.grid, diffuse_albedo, policy });
    let inputs = ChainInputs { water: layers.water.take(), glass: layers.glass.take(), motion };
    let (water, glass) = (inputs.water.is_some(), inputs.glass.is_some());
    let result = record_chain(list, trace, depth, targets, render, jitter, token.serial, inputs);
    drop(layers);
    result.map(|out| {
        surfaces::note_recorded(water, glass);
        out.motion.map(|bindings| bindings.motion)
    })
}

/// Optional surface plans share the same trace, scene depth and output textures.
struct ChainInputs<'a> {
    pub water: Option<guides::water::Inputs<'a>>,
    pub glass: Option<guides::glass::Inputs<'a>>,
    pub motion: Option<guides::ChainMotion<'a>>,
}

fn record_chain<'a>(
    list: &HostList,
    trace: &'a hit::Matched,
    depth: &'a ID3D12Resource,
    targets: guides::Targets<'a>,
    render: [u32; 2],
    jitter: [f32; 2],
    serial: u16,
    inputs: ChainInputs<'a>,
) -> Result<guides::ChainOutput<'a>, &'static str> {
    guides::record_chain(list, guides::Chain {
        trace, depth, targets, render, jitter, serial,
        water: inputs.water, glass: inputs.glass, motion: inputs.motion,
    })
}

/// Writes the raw hit distance of the evaluated frame into the decode targets; false binds no hit distance and taints the frame.
pub(crate) fn guide_hit(
    list: &HostList,
    depth: Option<&ID3D12Resource>,
    diffuse_albedo: &ID3D12Resource,
    targets: guides::Targets<'_>,
    render: [u32; 2],
    jitter: [f32; 2],
) -> bool {
    let token = state::evaluating();
    let written = match depth {
        Some(depth) if token.raw => hit_chain(list, token, depth, diffuse_albedo, targets, render, jitter),
        Some(_) => Err("the evaluated frame is not raw"),
        None => Err("the evaluate has no depth"),
    };
    if let Err(why) = written {
        state::taint(Taint::Refused(why));
    }
    state::note_hit_bound(written.is_ok());
    written.is_ok()
}

/// Drops what the chain holds of the title's resources, on the teardown of ray reconstruction.
pub(crate) fn clear() {
    surfaces::clear();
    if !armed() {
        return;
    }
    poll_stamps();
    state::reset_boot_generation();
    hit::clear();
    guides::clear();
    let mut seen = seen();
    seen.rays.clear();
    seen.boot_rays = None;
    seen.boot_views.clear();
    seen.traces.clear();
    seen.readbacks.clear();
    EVAL_RAW.store(false, Relaxed);
}

fn camera_view(rotation: [[f32; 4]; 4], position: [f32; 3]) -> Option<[[f32; 4]; 4]> {
        let mut world_to_view_lh = rotation;
        for row in world_to_view_lh.iter_mut().take(3) {
            row[2] = -row[2];
        }
        for j in 0..3 {
            // Match the viewport inverse, which takes the dot product in f64.
            world_to_view_lh[3][j] = -(0..3)
                .map(|i| f64::from(position[i]) * f64::from(world_to_view_lh[i][j]))
                .sum::<f64>() as f32;
        }
        world_to_view_lh[3][3] = 1.0;
        if !world_to_view_lh.iter().flatten().all(|v| v.is_finite()) {
            return None;
        }
    Some(world_to_view_lh)
}

#[cfg(test)]
mod binding_tests {
    use super::*;

    /// The title's description of a view of one mip, slice and plane, as its words.
    fn words(unordered: bool, array: bool, [mip, slice, plane]: [u32; 3]) -> Option<[u32; 10]> {
        let mut words = [0u32; 10];
        // SAFETY: neither description is longer than the words, and all of both is plain numbers.
        unsafe {
            if unordered {
                words.as_mut_ptr().cast::<D3D12_UNORDERED_ACCESS_VIEW_DESC>().write_unaligned(D3D12_UNORDERED_ACCESS_VIEW_DESC {
                    Format: DXGI_FORMAT_R32_UINT,
                    ViewDimension: if array { D3D12_UAV_DIMENSION_TEXTURE2DARRAY } else { D3D12_UAV_DIMENSION_TEXTURE2D },
                    Anonymous: if array {
                        D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                            Texture2DArray: D3D12_TEX2D_ARRAY_UAV { MipSlice: mip, FirstArraySlice: slice, ArraySize: 1, PlaneSlice: plane },
                        }
                    } else {
                        D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: mip, PlaneSlice: plane } }
                    },
                });
            } else {
                words.as_mut_ptr().cast::<D3D12_SHADER_RESOURCE_VIEW_DESC>().write_unaligned(D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R32_UINT,
                    ViewDimension: if array { D3D12_SRV_DIMENSION_TEXTURE2DARRAY } else { D3D12_SRV_DIMENSION_TEXTURE2D },
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: if array {
                        D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                            Texture2DArray: D3D12_TEX2D_ARRAY_SRV {
                                MostDetailedMip: mip, MipLevels: 1, FirstArraySlice: slice, ArraySize: 1, PlaneSlice: plane,
                                ResourceMinLODClamp: 0.0,
                            },
                        }
                    } else {
                        D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: mip, MipLevels: 1, PlaneSlice: plane, ResourceMinLODClamp: 0.0 },
                        }
                    },
                });
            }
        }
        Some(words)
    }

    #[test]
    fn a_binding_tells_only_of_the_first_subresource_and_only_if_no_other_disagrees() {
        const TITLE: usize = 0x1000;
        let title = TITLE as This;
        let told = |unordered: bool| if unordered { Binding::Write } else { Binding::Read };
        let read = |words| View::Shader(TITLE, words);
        let write = |words| View::Unordered(TITLE, 0, words);
        for unordered in [false, true] {
            // Behind a program that uses the very view asked for.
            let of = |words: Option<[u32; 10]>| {
                let view = if unordered { write(words) } else { read(words) };
                behind_program([view].into_iter(), || binding_of(title, unordered, words.as_ref()))
            };
            assert_eq!(of(None), told(unordered), "the view a null description makes");
            for array in [false, true] {
                assert_eq!(of(words(unordered, array, [0; 3])), told(unordered));
                for other in [[1, 0, 0], [0, 0, 1]].into_iter().chain(array.then_some([0, 1, 0])) {
                    assert_eq!(part(unordered, words(unordered, array, other).as_ref()), Part::Other, "{other:?}");
                    assert_eq!(of(words(unordered, array, other)), Binding::None);
                }
            }
            let mut unknown = words(unordered, false, [0; 3]).unwrap();
            unknown[1] = 0;
            assert_eq!(of(Some(unknown)), Binding::None);
            let sure_beside_it = behind_program(
                [if unordered { read(Some(unknown)) } else { write(Some(unknown)) }, if unordered { write(None) } else { read(None) }]
                    .into_iter(),
                || binding_of(title, unordered, None),
            );
            assert_eq!(sure_beside_it, if part(!unordered, Some(&unknown)) == Part::Unknown { Binding::None } else { told(unordered) });
        }

        let both = || [binding_of(title, false, None), binding_of(title, true, None)];
        let (reads, writes, unsure) =
            ([Binding::Read, Binding::None], [Binding::None, Binding::Write], [Binding::None; 2]);
        for (views, expected) in [
            (vec![read(None), write(None)], unsure),
            (vec![write(None), read(None)], unsure),
            (vec![read(None), read(None), View::Shader(TITLE + 1, None), write(words(true, false, [0; 3]))], unsure),
            // Of the view it does not use nothing is known, whatever its tables hold.
            (vec![read(None), read(None), View::Unordered(TITLE + 1, 0, None)], reads),
            (vec![write(None), View::Shader(TITLE + 1, None)], writes),
            (vec![View::Shader(TITLE + 1, None), View::Unordered(TITLE + 2, 0, None)], unsure),
            (vec![], unsure),
            // A mip chain the program writes one level of and reads another.
            (vec![read(words(false, false, [1, 0, 0])), write(None)], writes),
            (vec![read(None), write(words(true, false, [1, 0, 0]))], reads),
            (vec![read(words(false, false, [1, 0, 0])), write(words(true, false, [1, 0, 0]))], unsure),
        ] {
            assert_eq!(behind_program(views.into_iter(), both), expected);
            assert_eq!(both(), unsure, "and nothing of it is left for the next program");
        }
    }
}
