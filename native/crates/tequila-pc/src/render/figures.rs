//! What the renderer knows of itself that the player's panel of figures shows (`crate::panels`, "overlay"). Asked twice a second while that is open.
use std::sync::OnceLock;
use std::sync::atomic::Ordering::Relaxed;

use windows::Win32::Graphics::Dxgi::*;

use super::slow::{self, KINDS};
use super::{card, frames, handles, hdr, hooks, reflex, upscaler};

/// Counted since the start.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Counted {
    pub(crate) frames: u64,
    pub(crate) draws: u64,
    /// Draws left out because their pipeline was not made yet.
    pub(crate) late: u64,
    pub(crate) pipelines: u64,
    /// What may have held a frame up ([`slow::On`]), in nanoseconds of all threads.
    pub(crate) held: [u64; KINDS],
}

pub(crate) fn counted() -> Counted {
    let [draws, late, pipelines] = hooks::drawn().unwrap_or_default();
    Counted { frames: frames::so_far(), draws, late, pipelines, held: slow::sums() }
}

/// What the picture is made with.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Made {
    /// The upscaler in the place of the engine's own and the size the engine draws in for it.
    pub(crate) upscaler: Option<(&'static str, [u32; 2])>,
    pub(crate) hdr: bool,
    /// 0: off, 1: on, 2: with the card at its highest clock.
    pub(crate) reflex: u8,
    pub(crate) rays: bool,
}

/// For a picture of this size.
pub(crate) fn made(size: [u32; 2]) -> Made {
    Made { upscaler: upscaler::draws_for(size), hdr: hdr::on(), reflex: reflex::now(), rays: hooks::rays() }
}

/// Bytes of the card's memory by what they are for (extended in Wave D2.9 `P1` with per-pool slack,
/// stream-pool clamping, RT/DS alias heaps, and ray-tracing compaction/refit accounting).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Kept {
    /// Textures of the game's files, and what is free in the heaps they lie in.
    pub(crate) files: u64,
    pub(crate) free: u64,
    /// Textures the engine makes itself, most of them to draw into.
    pub(crate) drawn: u64,
    /// The title's memory that the card reads: buffers, and the frames' data.
    pub(crate) buffers: u64,
    /// Structures rays are traced through.
    pub(crate) rays: u64,
    /// Free slack bytes inside card-resident `space` heaps (`on_card - backed`).
    pub(crate) space_slack: u64,
    /// Live RAGE stream pool usage, active proactive cap, slack, and clamp trigger count (`P4`).
    pub(crate) stream_used: u64,
    pub(crate) stream_cap: u64,
    pub(crate) stream_slack: u64,
    pub(crate) stream_clamp_hits: u64,
    /// Placed RT/DS pool slack + Phase 5B Alias Heap physical footprint & VRAM saved (`P5`).
    pub(crate) rtds_pool_slack: u64,
    pub(crate) alias_physical: u64,
    pub(crate) alias_saved: u64,
    /// Ray-tracing refits vs full rebuilds, static compaction savings, and live per-recorder `Bench` scratch bytes (`P6` / D3.2).
    pub(crate) rt_refits: u64,
    pub(crate) rt_rebuilds: u64,
    pub(crate) rt_static_saved: u64,
    pub(crate) rt_bench: u64,
}

pub(crate) fn kept() -> Kept {
    let (all, free) = handles::files().map_or((0, 0), |files| files.memory());
    let [drawn, buffers, rays, space_slack] = hooks::kept_ext().unwrap_or_default();
    let stream = crate::system::streamed::stream_pool_stats();
    let alias = super::alias_heap::global_stats();
    let rt = super::recorder::structures::rt_pool_stats();
    Kept {
        files: all.saturating_sub(free),
        free,
        drawn,
        buffers,
        rays,
        space_slack,
        stream_used: stream.used,
        stream_cap: stream.cap,
        stream_slack: stream.slack,
        stream_clamp_hits: stream.clamp_hits,
        rtds_pool_slack: alias.pool_slack_bytes,
        alias_physical: alias.alias_physical_bytes,
        alias_saved: alias.alias_saved_bytes,
        rt_refits: rt.refits,
        rt_rebuilds: rt.full_rebuilds,
        rt_static_saved: rt.static_saved_bytes,
        rt_bench: rt.bench_live_bytes,
    }
}

fn adapter() -> Option<&'static IDXGIAdapter3> {
    static ADAPTER: OnceLock<Option<IDXGIAdapter3>> = OnceLock::new();
    let device = &card::get()?.device;
    let find = || {
        // SAFETY: plain creations and questions.
        unsafe { CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?.EnumAdapterByLuid(device.GetAdapterLuid()).ok() }
    };
    ADAPTER.get_or_init(find).as_ref()
}

/// What the game has, and what Windows gives it: of the card's own memory, and of the PC's that the card reads.
pub(crate) fn memory() -> Option<[[u64; 2]; 2]> {
    let of = |kind| {
        let mut said = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: a plain question, with room for the answer.
        unsafe { adapter()?.QueryVideoMemoryInfo(0, kind, &mut said) }.ok()?;
        Some([said.CurrentUsage, said.Budget])
    };
    Some([of(DXGI_MEMORY_SEGMENT_GROUP_LOCAL)?, of(DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL)?])
}

/// The card's name as Windows has it.
pub(crate) fn card_name() -> Option<String> {
    // SAFETY: a plain question.
    let said = unsafe { adapter()?.GetDesc1() }.ok()?;
    Some(String::from_utf16_lossy(said.Description.split(|&c| c == 0).next()?))
}

/// The card's maker, its number and its board's.
pub(crate) fn card_ids() -> Option<(u32, u32, u32)> {
    // SAFETY: a plain question.
    let said = unsafe { adapter()?.GetDesc1() }.ok()?;
    Some((said.VendorId, said.DeviceId, said.SubSysId))
}

/// [`hooks::kept`] and [`hooks::drawn`] of a renderer.
impl super::recorder::Renderer {
    pub(super) fn drawn(&self) -> [u64; 3] {
        [self.counts.draws.load(Relaxed), self.programs.late(), self.programs.made()]
    }

    pub(super) fn bytes_kept(&self) -> [u64; 3] {
        [self.textures.bytes_there(), self.space.bytes_on_card(), self.rays.bytes_there()]
    }

    pub(super) fn bytes_kept_ext(&self) -> [u64; 4] {
        [self.textures.bytes_there(), self.space.bytes_on_card(), self.rays.bytes_there(), self.space.space_slack_bytes()]
    }
}
