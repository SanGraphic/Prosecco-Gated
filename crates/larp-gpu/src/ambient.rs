//! A stand-in for the indirect light the title traces rays for, on cards that
//! cannot run its ray queries (`crate::rt::rays_found`).
//!
//! From Darner (GPL-3.0-or-later), which has it for ray tracing switched off,
//! and after PascalVODKA and AURA, which found that a stand-in can be put
//! there and in which of the program's images. Nothing here runs, and no
//! program is looked for, on a card with ray queries.
//!
//! On such a card every ray of the title's finds nothing. Its program that
//! resolves the diffuse light of its screen probes ([`Role::Resolve`]) then
//! leaves the sky's light outdoors, nothing indoors (walls are black where no
//! lamp or sun reaches) and, in blocks of the picture's tiles, what the
//! probes' memory held. Right after that program the light is raised to an
//! estimate and bounded by a multiple of it.
//!
//! The estimate is worked out from the frame, so it follows the hour, the
//! room and its lamps by itself: the light the visible surfaces send out (the
//! title keeps it for its own screen traces: [`Role::Radiance`], the frame
//! before) is averaged in 64x36 cells, and every point gets the mean of the
//! cells weighted by the share of its surroundings they cover, as a
//! directional value (first-order harmonics at 160x90 points, taken between
//! them by depth).
//!
//! What it assumes: what is not on screen sends out what is (with a slow
//! mean of the last seconds, so that turning into a dark corner is not black
//! at once). No occlusion but the creases'. It is an estimate, not traced
//! light: nothing here makes a traced shadow or reflection.
//!
//! `LARP_AMBIENT`:
//! - unset: 0.8, Darner's default.
//! - `0`/`off`: the title's own output.
//! - a number: that share of the estimate (1: all of it).
//! - `constant:<level>`: a constant instead.
//!
//! `LARP_AMBIENT_SHADE=<strength>,<radius in metres>` sets the creases.
//!
//! The air of a room is lit by the same probes: without rays they hold the
//! sky's light indoors too, a brown veil at sunset. `LARP_AMBIENT_AIR` (unset:
//! 1, `0`: none) bounds what the air scatters by a multiple of the light
//! around, and `LARP_AMBIENT_ALPHA` the same for the light transparent
//! surfaces and particles get.
//!
//! The reflections' miss program ([`Role::Miss`]) gives each ray that found
//! nothing the sky's light. Without rays that is nearly all of them, so it is
//! left out and its image cleared (`crate::draw::lighting`).

use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::s;

use crate::host::{HostList, host};
use crate::program_text::Text;

/// Programs of the title the stand-in follows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Role {
    /// Resolves the diffuse light.
    Resolve,
    /// Keeps the light visible surfaces send out.
    Radiance,
    /// Adds the lamps' light to what the air scatters (the last program
    /// that writes that volume before it is summed up along the view).
    Air,
    /// Filters the light transparent surfaces and particles get, a volume
    /// before the eye (its spatial filter, the last program that writes it).
    Alpha,
    /// Gives the reflection rays that found nothing the sky's light
    /// (the reflections' miss program, not the volumetrics' one nor the
    /// screen probes').
    Miss,
}

/// The texts of the title's program names [`role`] looks for, one per role
/// ([`crate::program_text`]).
struct RoleTexts {
    resolve: Text,
    radiance: Text,
    air: Text,
    alpha: Text,
    /// Followed by the eight hex digits of a variant's hash and `_`.
    miss: Text,
}

const ROLES: RoleTexts = RoleTexts {
    resolve: Text::new(31, 0xF917_60D0_9E1B_E54D),
    radiance: Text::new(27, 0xBA1F_7BE3_9D9E_F11E),
    air: Text::new(41, 0x679A_F7A2_C0C9_AF57),
    alpha: Text::new(21, 0x7CB4_4D95_99AE_83ED),
    miss: Text::new(11, 0x3342_8CD1_26A0_2D00),
};

/// A program's parts in the stand-ins, found once when its container is first
/// seen (`crate::pipeline` keeps them with the shader).
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Parts {
    /// A compute program's role here.
    pub(crate) ambient: Option<Role>,
    /// Whether it is the compute program that stores the light at places
    /// (`crate::light_records`).
    pub(crate) records: bool,
}

impl Parts {
    /// Nothing on a card with ray queries: no container is searched there.
    pub(crate) fn of(stage: &str, container: &[u8]) -> Self {
        if stage != "compute" || crate::rt::rays_found() {
            return Self::default();
        }
        Self {
            ambient: role_in(container, &ROLES),
            records: crate::light_records::is_program(container),
        }
    }
}

/// The program's part in this, by its name in the container.
fn role_in(container: &[u8], t: &RoleTexts) -> Option<Role> {
    if t.resolve.is_in(container) {
        Some(Role::Resolve)
    } else if t.radiance.is_in(container) {
        Some(Role::Radiance)
    } else if t.air.is_in(container) {
        Some(Role::Air)
    } else if t.alpha.is_in(container) {
        Some(Role::Alpha)
    } else if is_miss(container, t.miss) {
        Some(Role::Miss)
    } else {
        None
    }
}

/// The miss program's text, then the eight hex digits of a variant's hash and `_`.
fn is_miss(container: &[u8], miss: Text) -> bool {
    let n = miss.len();
    miss.any_at(container, |at| {
        container.get(at + n..at + n + 9).is_some_and(|w| w[..8].iter().all(u8::is_ascii_hexdigit) && w[8] == b'_')
    })
}

/// Where the resolve writes the diffuse light (R9G9B9E5 as 32-bit integers)
/// and reads the scene's depth, and where the other writes the light of
/// visible surfaces: root parameter and place in its table, in dwords.
pub(crate) const LIGHT: (u8, u32) = (1, 176);
pub(crate) const DEPTH: (u8, u32) = (0, 464);
pub(crate) const RADIANCE: (u8, u32) = (1, 16);
/// Where the light the air scatters is.
pub(crate) const AIR: (u8, u32) = (1, 32);
/// Where the alpha layer's spatial filter writes the light of transparent
/// surfaces and particles (a volume of R11G11B10).
pub(crate) const ALPHA: (u8, u32) = (1, 24);
/// Where the miss program writes the reflected light (R11G11B10, half the
/// picture's size).
pub(crate) const MISS_LIGHT: (u8, u32) = (1, 104);
/// The miss program's first root constant: which surfaces its rays are of.
pub(crate) const MISS_OPAQUE: u32 = 0;
pub(crate) const MISS_ALPHA: u32 = 1;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Set {
    Off,
    Estimate(f32),
    Constant(f32),
}

fn parse(set: &str) -> Set {
    let set = set.trim();
    let number = |t: &str| t.trim().parse::<f32>().ok().filter(|v| v.is_finite() && *v > 0.0);
    match set.strip_prefix("constant:") {
        Some(level) => number(level).map_or(Set::Off, Set::Constant),
        None => number(set).map_or(Set::Off, Set::Estimate),
    }
}

/// The share of the estimate when `LARP_AMBIENT` is unset.
const DEFAULT_SHARE: &str = "0.8";

fn set() -> Set {
    static SET: OnceLock<Set> = OnceLock::new();
    *SET.get_or_init(|| parse(std::env::var("LARP_AMBIENT").as_deref().unwrap_or(DEFAULT_SHARE)))
}

/// Whether the stand-ins run: the title's rays find nothing and one is set.
pub(crate) fn on() -> bool {
    !crate::rt::rays_found() && set() != Set::Off
}

/// How much of a point's light comes from the room's slow mean instead of what
/// is on screen now, with the mean falling four times slower than it rises
/// (`LARP_AMBIENT_HOLD=<share>`, 0 to 0.9). With the title's leftover light
/// held to the estimate ([`MOST_WITHOUT_RAYS`]) the estimate alone lights the
/// outdoors, and it follows what is on screen: without the slow mean's larger
/// share the picture's brightness jumps as lamps, sky or walls come into view
/// (Darner #1155).
const HOLD_WITHOUT_RAYS: f32 = 0.5;

fn hold() -> f32 {
    hold_of(std::env::var("LARP_AMBIENT_HOLD").ok().as_deref())
}

fn hold_of(set: Option<&str>) -> f32 {
    let share = set.map_or(Some(HOLD_WITHOUT_RAYS), |v| v.trim().parse::<f32>().ok()).unwrap_or(0.0);
    if share.is_finite() { share.clamp(0.0, 0.9) } else { 0.0 }
}

/// How many times the estimate the title's own resolve may keep
/// (`LARP_AMBIENT_MOST=<multiple>`, 1 or more). Without rays the probes' memory
/// is not renewed in blocks of tiles, and those keep the light of frames
/// before: where a person or car stood a moment ago. Kept up to four times the
/// estimate, at dusk outdoors, they showed as dark or bright shapes that trail
/// what moves (Darner #1086).
const MOST_WITHOUT_RAYS: f32 = 1.0;

fn most() -> f32 {
    static MOST: OnceLock<f32> = OnceLock::new();
    *MOST.get_or_init(|| most_of(std::env::var("LARP_AMBIENT_MOST").ok().as_deref()))
}

fn most_of(set: Option<&str>) -> f32 {
    set.and_then(|v| v.trim().parse::<f32>().ok()).filter(|m| m.is_finite()).map_or(MOST_WITHOUT_RAYS, |m| m.max(1.0))
}

/// A multiple of the light around: 1 unset, 0 (off) for anything that is none.
fn multiple_of(set: Option<&str>) -> f32 {
    set.map_or(1.0, |v| v.trim().parse::<f32>().ok().filter(|v| v.is_finite() && *v > 0.0).unwrap_or(0.0))
}

/// The most the air scatters, as a multiple of the light around.
fn air() -> f32 {
    static SET: OnceLock<f32> = OnceLock::new();
    *SET.get_or_init(|| multiple_of(std::env::var("LARP_AMBIENT_AIR").ok().as_deref()))
}

/// The most light transparent surfaces and particles get from their volume, as
/// a multiple of the light around ([`Role::Alpha`]).
fn alpha() -> f32 {
    static SET: OnceLock<f32> = OnceLock::new();
    *SET.get_or_init(|| multiple_of(std::env::var("LARP_AMBIENT_ALPHA").ok().as_deref()))
}

/// Strength and radius of the creases' shade.
fn shade() -> [f32; 2] {
    static SET: OnceLock<[f32; 2]> = OnceLock::new();
    *SET.get_or_init(|| {
        let mut shade = [1.0, 0.6];
        let set = std::env::var("LARP_AMBIENT_SHADE").unwrap_or_default();
        for (to, v) in shade.iter_mut().zip(set.split(',')) {
            if let Some(v) = v.trim().parse().ok().filter(|v: &f32| v.is_finite() && *v >= 0.0) {
                *to = v;
            }
        }
        shade
    })
}

pub(crate) const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=12, b0), DescriptorTable(SRV(t0, flags=DESCRIPTORS_VOLATILE)), DescriptorTable(UAV(u0)), UAV(u1), UAV(u2)"
#define CX 64
#define CY 36
#define CELLS (CX * CY)
#define PX 160
#define PY 90
cbuffer Set : register(b0) {
    float level; float constant; float strength; float radius;
    float near; float tan_y; uint width; uint height;
    float follow; float most; float air; uint estimate_only;
};
Texture2D<float> depth : register(t0);
// Cells: the light they send out (then, at CELLS, the slow mean), from
// CELLS + 1 on where they are. From WHERE on, one a cell: the light-weighted
// sums its place is made of. From DEPTHS on, 75 elements a cell: 1/z at 15x15
// spots of it, three in an element, as `place` saw them in the frame whose
// light the next keep reads.
#define WHERE (2 * CELLS + 1)
#define DEPTHS (WHERE + CELLS)
// The slow mean of the light before `keep` held the lamps down (and, in w, the luminance of the
// last frame's own mean), then from WHOLE + 1 on that light, one a cell.
#define WHOLE (DEPTHS + 75 * CELLS)
RWStructuredBuffer<float4> cells : register(u1);
// Three a point: red, green and blue, each a mean and a direction.
#ifdef GATHER
// Written as bytes there, for the count of the list at MORE.
RWByteAddressBuffer points : register(u2);
void put(uint at, float4 v) { points.Store4(at * 16, asuint(v)); }
#else
RWStructuredBuffer<float4> points : register(u2);
#endif
#define POINTS_READY (PX * PY * 3)
// From OTHERS on, three a point three times more: the light at the nearest, at the farthest
// and at a surface between them in the point's tile, where they are not the point's own; from
// OTHER_Z on, one a point: how far its own surface and those three are (0: none).
#define OTHERS (POINTS_READY + 1)
#define OTHER_Z (OTHERS + PX * PY * 9)
// The list of those surfaces, for `gather_more`: how many, then for each where it is and
// where its light goes.
#define MORE (OTHER_Z + PX * PY)
static const float3 LUMA = float3(0.2126, 0.7152, 0.0722);
// The keep's share of the new frame in a cell's light (the rest is the frame before).
static const float KEEP_NEW = 0.5;
// A texel counts for no more than this many times the room's slow mean. The title lights what is
// beside a lamp itself; the lamp's light from the cells, coarse as they are, moved over the ground
// and the trees beside it with the view. What this takes is given back evenly (`evenly`).
static const float LAMP_MOST = 3.0;
// `LARP_AMBIENT_HOLD`: the slow mean's share of a point's light (0:
// the old 0.2), and the mean falls four times slower than it rises, so a lamp
// leaving the view no longer darkens the room at once.
#ifndef HOLD
#define HOLD 0.0
#endif
static const float MEAN_SHARE = HOLD > 0.0 ? HOLD : 0.2;

// The point seen at a texel, in metres from the eye (x right, y up, z away).
float3 seen(int2 p, float2 size) {
    float d = depth.Load(int3(clamp(p, int2(0, 0), int2(size) - 1), 0));
    float z = min(near / max(d, 1e-7), 1000.0);
    float2 ndc = (float2(p) + 0.5) / size * 2.0 - 1.0;
    return float3(ndc.x * tan_y * size.x / size.y * z, -ndc.y * tan_y * z, z);
}

#ifdef RAISE
// The light the lamps were held down by, the same everywhere.
float3 evenly() {
    return max(cells[WHOLE].rgb - cells[CELLS].rgb, 0.0);
}
#endif

#ifdef KEEP
RWTexture2D<float3> radiance : register(u0);
// One group a cell, one thread for each of its 25 places: a thread for the whole cell waited
// for some 900 texels one after the other.
groupshared float3 part_light[25];
groupshared float4 part_place[25];
groupshared float3 part_whole[25];
[RootSignature(RS)]
[numthreads(5, 5, 1)]
void keep(uint3 at : SV_GroupID, uint3 part : SV_GroupThreadID, uint one : SV_GroupIndex) {
    uint w, h;
    radiance.GetDimensions(w, h);
    uint cell = at.y * CX + at.x;
    float4 place_sum = 0;
    float2 spots = float2(CX, CY) * 15.0 / float2(w, h);
    uint x = part.x, y = part.y;
    // Every texel of the place, not one: a lamp of a texel or two, which the
    // frame's jitter moves by part of a texel, stays in the sum. A single
    // sample found it in one frame and missed it in the next, and at night
    // the cell's light, and the light the estimate gives the street around
    // it, jumped by ten times and more (`place_span`).
    uint2 a = (uint2(at.x * 5 + x, at.y * 5 + y) * uint2(w, h)) / uint2(CX * 5, CY * 5);
    uint2 b = max((uint2(at.x * 5 + x + 1, at.y * 5 + y + 1) * uint2(w, h)) / uint2(CX * 5, CY * 5), a + 1);
    float2 first = float2(at.x * 5 + x, at.y * 5 + y) * 3.0;
    uint from = DEPTHS + cell * 75 + (y * 5 + x) * 3;
    float3x3 away = float3x3(cells[from].xyz, cells[from + 1].xyz, cells[from + 2].xyz);
    float3 place = 0, whole = 0;
    // By the last frame's own mean where that is more: a dark picture that turns bright at once
    // is not held down until the slow mean has followed.
    float room = max(dot(cells[CELLS].rgb, LUMA), cells[WHOLE].w);
    float held = cells[CELLS].a > 0.0 ? clamp(LAMP_MOST * room, 1e-3, 20.0) : 20.0;
    for (uint ty = a.y; ty < b.y; ty++) {
        float down = (float(ty) + 0.5) * spots.y - first.y;
        float3 row = down < 1.0 ? away[0] : down < 2.0 ? away[1] : away[2];
        for (uint tx = a.x; tx < b.x; tx++) {
            float3 t = max(radiance[uint2(tx, ty)], 0.0);
            t = any(isnan(t)) || any(isinf(t)) ? 0.0 : t;
            // Lamps and glints count, but not for everything.
            t /= max(1.0, dot(t, LUMA) / 20.0);
            whole += t;
            t /= max(1.0, dot(t, LUMA) / held);
            place += t;
            // Where this light is: by the depth of its own texel and its own frame.
            // Each texel counts by its light, and by 1/z, so that the sky behind a
            // lamp does not pull it away. The small part is for a cell without light.
            float across = (float(tx) + 0.5) * spots.x - first.x;
            float lit = dot(t, LUMA) + 1e-6;
            place_sum += lit * float4(tx, ty, 1.0, across < 1.0 ? row.x : across < 2.0 ? row.y : row.z);
        }
    }
    float own = 1.0 / float((b.x - a.x) * (b.y - a.y));
    part_light[one] = place * own;
    part_whole[one] = whole * own;
    part_place[one] = place_sum;
    GroupMemoryBarrierWithGroupSync();
    if (one != 0) return;
    float3 sum = 0, whole_sum = 0;
    place_sum = 0;
    for (uint i = 0; i < 25; i++) {
        sum += part_light[i];
        whole_sum += part_whole[i];
        place_sum += part_place[i];
    }
    cells[WHOLE + 1 + cell] = float4(whole_sum / 25.0, 1.0);
    // Half of the frame before: a lamp so small that the jitter shows it in one
    // frame's radiance and not in the next still pumps a little otherwise.
    float4 was = cells[at.y * CX + at.x];
    float3 now = sum / 25.0;
    cells[at.y * CX + at.x] = float4(was.a > 0.0 && all(isfinite(was.rgb)) ? lerp(was.rgb, now, KEEP_NEW) : now, 1.0);
    // From the texels' sums to the directions'.
    float2 ndc = (place_sum.xy + 0.5 * place_sum.z) * 2.0 / float2(w, h) - place_sum.z;
    place_sum.xy = float2(ndc.x * tan_y * float(w) / float(h), -ndc.y * tan_y);
    // The place follows at the same rate as the light.
    float4 before = cells[WHERE + cell];
    if (was.a > 0.0 && before.w > 0.0 && all(isfinite(before))) place_sum = lerp(before, place_sum, KEEP_NEW);
    cells[WHERE + cell] = place_sum;
    float3 p = place_sum.xyz / max(place_sum.w, 1e-12);
    cells[CELLS + 1 + cell] = float4(p, p.z * p.z);
}
// One thread a column of the cells: one thread for them all waited for each in turn.
groupshared float3 column[CX];
groupshared float3 column_whole[CX];
[RootSignature(RS)]
[numthreads(CX, 1, 1)]
void mean(uint one : SV_GroupIndex) {
    float3 sum = 0, whole = 0;
    for (uint i = one; i < CELLS; i += CX) {
        sum += cells[i].rgb;
        whole += cells[WHOLE + 1 + i].rgb;
    }
    column[one] = sum;
    column_whole[one] = whole;
    GroupMemoryBarrierWithGroupSync();
    if (one != 0) return;
    for (uint c = 1; c < CX; c++) {
        sum += column[c];
        whole += column_whole[c];
    }
    float4 was = cells[CELLS];
    float3 now = sum / CELLS;
    float rate = HOLD > 0.0 && dot(now, LUMA) < dot(was.rgb, LUMA) ? follow * 0.25 : follow;
    cells[CELLS] = float4(was.a > 0.0 ? lerp(was.rgb, now, rate) : now, 1.0);
    // At the same rate, so that their difference is only what the lamps were held down by.
    cells[WHOLE] = float4(was.a > 0.0 ? lerp(cells[WHOLE].rgb, whole / CELLS, rate) : whole / CELLS, dot(now, LUMA));
}
#endif

#ifdef PLACE
[RootSignature(RS)]
[numthreads(8, 4, 1)]
void place(uint3 at : SV_DispatchThreadID) {
    // The gather that follows starts its list anew.
    if (all(at.xy == 0)) points[MORE] = 0;
    float2 size = float2(width, height);
    // The depth now, for the keep that comes later in the frame: it reads the light of
    // this frame, which the gather only uses in the next. Put at the next frame's depth,
    // a lamp's light was on the tree, the grass or the sky that had come to its texel
    // as the camera turned, and jumped between them.
    uint cell = at.y * CX + at.x;
    for (uint i = 0; i < 75; i++) {
        // Three spots in a row of one of the 5x5 places the keep goes through.
        uint2 first = uint2(i / 3 % 5 * 3, i / 15 * 3 + i % 3);
        float3 d;
        for (uint j = 0; j < 3; j++) {
            float2 in_cell = (float2(first.x + j, first.y) + 0.5) / 15.0;
            int2 q = int2((float2(at.xy) + in_cell) * size / float2(CX, CY));
            d[j] = depth.Load(int3(clamp(q, int2(0, 0), int2(size) - 1), 0));
        }
        // As 1/z, which is what the keep adds up.
        cells[DEPTHS + cell * 75 + i] = float4(max(max(d, 1e-7) / near, 0.001), 0.0);
    }
}
#endif

#ifdef GATHER
// The cells' light at a place, put at `at0`.
void light_at(float3 p, uint at0) {
    float r2 = 0.25 + 0.0025 * p.z * p.z;
    float whole = 0;
    float3 toward = 0, light = 0, red = 0, green = 0, blue = 0;
    for (uint i = 0; i < CELLS; i++) {
        float4 c = cells[CELLS + 1 + i];
        float3 L = cells[i].rgb;
        float3 d = c.xyz - p;
        float dd = dot(d, d);
        float w = c.w / (dd + r2);
        float3 dir = d / sqrt(dd + 0.25 * r2);
        whole += w;
        toward += w * dir;
        light += w * L;
        red += w * L.r * dir;
        green += w * L.g * dir;
        blue += w * L.b * dir;
    }
    whole = max(whole, 1e-6);
    light /= whole;
    toward /= whole;
    put(at0, float4(red / whole - light.r * toward, light.r));
    put(at0 + 1, float4(green / whole - light.g * toward, light.g));
    put(at0 + 2, float4(blue / whole - light.b * toward, light.b));
}
[RootSignature(RS)]
[numthreads(32, 1, 1)]
void gather(uint3 at : SV_DispatchThreadID) {
    // The CPU can record a keep ahead of a gather that executes first.
    if (cells[CELLS].a == 0.0) return;
    float2 size = float2(width, height);
    uint point_at = at.y * PX + at.x;
    float3 p = seen(int2((float2(at.xy) + 0.5) * size / float2(PX, PY)), size);
    light_at(p, point_at * 3);
    // A point shows one surface, its tile may hold more: the bar of a door or a trunk and
    // what is behind. Seen by the point in one frame and missed in the next, a bar took the
    // light of the room behind it, beside the lamps, and flashed as the camera moved. The
    // nearest and the farthest surface of the tile get their light too.
    float3 nearest = p, farthest = p;
    float bend = 0.0;
    float before[18];
    float3 tile[36];
    for (uint i = 0; i < 36; i++) {
        float2 in_tile = (float2(i % 6, i / 6) + 0.5) / 6.0;
        float3 o = seen(int2((float2(at.xy) + in_tile) * size / float2(PX, PY)), size);
        tile[i] = o;
        if (o.z < nearest.z) nearest = o;
        if (o.z > farthest.z) farthest = o;
        // 1/z is even across a flat surface however it leans: two spots on opposite sides of
        // the point then make twice the point's. Where they do not, an edge runs through.
        float d = p.z / o.z;
        if (i < 18) before[i] = d;
        else bend = max(bend, abs(before[35 - i] + d - 2.0));
    }
    // With an edge in the tile, a desk close behind a door's bar is a surface of its own too.
    float apart = bend > 0.03 ? 1.02 : 1.1;
    float3 others = float3(nearest.z * apart < p.z ? nearest.z : 0.0, farthest.z > p.z * apart ? farthest.z : 0.0, 0.0);
    // Trunks one behind the other: one between the nearest and the farthest surface took their
    // light wherever no point showed it. Of the surfaces between, the one most apart from the
    // point's own, the nearest and the farthest.
    float3 between = p;
    float most_apart = apart;
    for (uint j = 0; j < 36; j++) {
        float z = tile[j].z;
        float off = min(max(z, p.z) / min(z, p.z), min(z / nearest.z, farthest.z / z));
        if (off > most_apart) {
            most_apart = off;
            between = tile[j];
            others.z = z;
        }
    }
    uint slot;
    if (others.x > 0.0) {
        points.InterlockedAdd(MORE * 16, 1, slot);
        points.Store4((MORE + 1 + slot) * 16, uint4(asuint(nearest), OTHERS + point_at * 3));
    }
    if (others.y > 0.0) {
        points.InterlockedAdd(MORE * 16, 1, slot);
        points.Store4((MORE + 1 + slot) * 16, uint4(asuint(farthest), OTHERS + (PX * PY + point_at) * 3));
    }
    if (others.z > 0.0) {
        points.InterlockedAdd(MORE * 16, 1, slot);
        points.Store4((MORE + 1 + slot) * 16, uint4(asuint(between), OTHERS + (2 * PX * PY + point_at) * 3));
    }
    put(OTHER_Z + point_at, float4(p.z, others));
    // The UAV barrier after this dispatch makes the points and flag visible together.
    if (point_at == 0) put(POINTS_READY, float4(1, 0, 0, 0));
}
// The listed surfaces' light, shared out evenly: done in the gather by the thread that found
// it, one bar made all the threads that run together wait for a second walk over the cells.
[RootSignature(RS)]
[numthreads(32, 1, 1)]
void gather_more(uint3 at : SV_DispatchThreadID) {
    uint count = points.Load(MORE * 16);
    for (uint i = at.x; i < count; i += PX * PY) {
        uint4 one = points.Load4((MORE + 1 + i) * 16);
        light_at(asfloat(one.xyz), one.w);
    }
}
#endif

#ifdef AIR
RWTexture3D<float3> scattered : register(u0);
// No more than a multiple of the light around: of the room as the last
// seconds showed it, and of the surface seen in this direction (towards a
// window the air outside may be as bright as the sky is).
[RootSignature(RS)]
[numthreads(8, 8, 2)]
void clear_air(uint3 at : SV_DispatchThreadID) {
    uint w, h, d;
    scattered.GetDimensions(w, h, d);
    if (at.x >= w || at.y >= h || at.z >= d) return;
    float4 room = cells[CELLS];
    if (room.a == 0.0) return;
    uint2 q = min(uint2((float2(at.xy) + 0.5) / float2(w, h) * float2(PX, PY)), uint2(PX - 1, PY - 1));
    uint at0 = (q.y * PX + q.x) * 3;
    float3 seen_there = room.rgb;
    if (points[POINTS_READY].x > 0.0) {
        seen_there = float3(points[at0].w, points[at0 + 1].w, points[at0 + 2].w);
    }
    float far = float(at.z) / float(d);
    float cap = air * lerp(dot(room.rgb, LUMA), dot(seen_there, LUMA), far);
    float3 c = scattered[at];
    float has = dot(c, LUMA);
    if (has > cap) scattered[at] = c * (cap / has);
}
#endif

#ifdef RAISE
RWTexture2D<uint> light : register(u0);
float3 unpack(uint v) {
    return float3(v & 511, (v >> 9) & 511, (v >> 18) & 511) * exp2(float(v >> 27) - 24.0);
}
uint pack(float3 c) {
    c = clamp(c, 0.0, 65408.0);
    float top = max(c.r, max(c.g, c.b));
    int e = clamp(int(floor(log2(max(top, 1e-9)))) + 16, 0, 31);
    float scale = exp2(float(24 - e));
    if (top * scale >= 511.5) { e = min(e + 1, 31); scale = exp2(float(24 - e)); }
    uint3 m = min(uint3(c * scale + 0.5), 511u);
    return m.r | (m.g << 9) | (m.b << 18) | (uint(e) << 27);
}
// How much a surface counts for a texel by how far off in depth it is: a tenth of the way off
// half of what it would by 1 / off, farther off next to nothing. A thin bar beside a lamp took
// some of the light of the room behind it, and changed as it moved among the points.
float at_depth(float z, float at) {
    float off = abs(z - at) / at;
    return 1.0 / ((0.02 + off) * (1.0 + 100.0 * off * off));
}
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void raise(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    if (at.x >= width || at.y >= height) return;
    int2 p = int2(at.xy);
    float3 c = seen(p, size);
    float3 l = seen(p + int2(-1, 0), size), r = seen(p + int2(1, 0), size);
    float3 u = seen(p + int2(0, -1), size), d = seen(p + int2(0, 1), size);
    float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;
    float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;
    float3 n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
    if (dot(n, c) > 0.0) n = -n;
    // How open it is.
    float open = 1.0;
    float px = min(radius * size.y / (2.0 * tan_y * c.z), 128.0);
    float noise = frac(52.9829189 * frac(dot(float2(p), float2(0.06711056, 0.00583715))));
    if (strength > 0.0 && px >= 1.5 && c.z < 400.0) {
        float sum = 0.0;
        const int N = 12;
        for (int i = 0; i < N; i++) {
            float a = i * 2.399963 + noise * 6.2831853;
            float2 o = float2(cos(a), sin(a)) * (sqrt((i + 0.5) / N) * px);
            float3 v = seen(p + int2(round(o)), size) - c;
            float vv = dot(v, v);
            float over = dot(v, n) - 0.004 * c.z - 0.005;
            sum += max(over, 0.0) / sqrt(vv + 1e-6) * saturate(1.0 - vv / (radius * radius));
        }
        open = saturate(1.0 - strength * 2.0 * sum / N);
    }
    float3 found;
    if (constant > 0.0) {
        found = float3(1.0, 0.98, 0.94) * constant * open;
        light[p] = pack(found);
        return;
    }
    // Preserve the title's light until a keep and gather have executed.
    if (cells[CELLS].a == 0.0 || points[POINTS_READY].x == 0.0) return;
    // Between the four points around, those at its own depth first; which
    // four is dithered a little.
    float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise - 0.5) * 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    float4 sr = 0, sg = 0, sb = 0;
    float sum = 0;
    for (int k = 0; k < 4; k++) {
        int2 q = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        float4 zs = points[OTHER_Z + q.y * PX + q.x];
        float2 b = float2(k & 1 ? f.x : 1 - f.x, k >> 1 ? f.y : 1 - f.y);
        float w = (b.x * b.y + 1e-3) * at_depth(zs.x, c.z);
        uint at0 = (q.y * PX + q.x) * 3;
        sr += w * points[at0];
        sg += w * points[at0 + 1];
        sb += w * points[at0 + 2];
        sum += w;
        // The other surfaces of the point's tile, where it has them.
        float3 others = zs.yzw;
        for (uint j = 0; j < 3; j++) {
            if (others[j] <= 0.0) continue;
            uint at1 = OTHERS + j * PX * PY * 3 + at0;
            w = (b.x * b.y + 1e-3) * at_depth(others[j], c.z);
            sr += w * points[at1];
            sg += w * points[at1 + 1];
            sb += w * points[at1 + 2];
            sum += w;
        }
    }
    float3 all = float3(sr.w, sg.w, sb.w) / sum;
    found = all + 1.2 * float3(dot(sr.xyz, n), dot(sg.xyz, n), dot(sb.xyz, n)) / sum;
    found = clamp(found, 0.2 * all, 2.5 * all);
    found = (lerp(found, cells[CELLS].rgb, MEAN_SHARE) + evenly()) * level * open;
    found = (isnan(found) || isinf(found)) ? 0.0 : max(found, 0.0);
    float3 was = unpack(light[p]);
    was = (isnan(was) || isinf(was)) ? 0.0 : max(was, 0.0);
    // Magenta/violet garbage the probes' memory held (green far under red and
    // blue): dropped. Seen on an RTX 5080 as a purple-blue glow on a lit
    // sheet of paper in the prison cell; not an AMD-only fault.
    if (was.g < 0.5 * min(was.r, was.b) && max(was.r, was.b) > 0.02) was = 0.0;
    // And the bluer kind of it (blue over 2.5x green and over red): left as
    // a faint violet by the line above. The sky's light keeps green above
    // 0.4x blue, sunsets keep blue low, so neither is touched.
    if (was.b > 2.5 * was.g && was.b > was.r && was.b > 0.02) was = 0.0;
    // What the program left counts as far as it can be true: the sky's light
    // outdoors, not the blocks of other memory.
    float top = max(dot(found, LUMA) * most, 1e-6);
    float has = dot(was, LUMA);
    // A luminance limit followed by a per-channel floor would still keep old chroma.
    was *= estimate_only != 0 ? 0.0 : min(1.0, top / max(has, 1e-6));
    light[p] = pack(max(was, found));
}
#endif
"#;

/// The passes' root constants (the `Set` cbuffer of [`SOURCE`]).
const WORDS: usize = 12;

const CELLS: u64 = 64 * 36;
/// Bytes of the cells' buffer: the light and the slow mean, where they are, what
/// that is made of, the depths it is found by, and the light before the lamps
/// were held down (WHERE, DEPTHS and WHOLE in the shaders).
const CELL_BYTES: u64 = (2 * CELLS + 1 + CELLS + 75 * CELLS + 1 + CELLS) * 16;
/// Bytes of the points' buffer: the points, the readiness element at
/// POINTS_READY in the shaders, then each point's other surfaces (OTHERS and
/// OTHER_Z there) and the list of them (MORE).
const POINT_BYTES: u64 = (160 * 90 * 3 + 1 + 160 * 90 * 10 + 1 + 160 * 90 * 3) * 16;

struct Pass {
    root: ID3D12RootSignature,
    keep: ID3D12PipelineState,
    mean: ID3D12PipelineState,
    place: ID3D12PipelineState,
    gather: ID3D12PipelineState,
    gather_more: ID3D12PipelineState,
    raise: ID3D12PipelineState,
    air: ID3D12PipelineState,
    cells: ID3D12Resource,
    points: ID3D12Resource,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

fn make(device: &ID3D12Device, buffer: impl Fn(u64) -> Option<ID3D12Resource>) -> windows::core::Result<Pass> {
    let mut root: Option<ID3D12RootSignature> = None;
    let hold = hold();
    let mut pipeline = |part: &str, entry| -> windows::core::Result<ID3D12PipelineState> {
        let code = crate::host::compile(&format!("#define {part}\n#define HOLD {hold:?}\n{SOURCE}"), entry, s!("cs_5_1"))?;
        // SAFETY: plain creations.
        unsafe {
            if root.is_none() {
                root = Some(device.CreateRootSignature(0, &code)?);
            }
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            };
            device.CreateComputePipelineState(&desc)
        }
    };
    let keep = pipeline("KEEP", s!("keep"))?;
    let mean = pipeline("KEEP", s!("mean"))?;
    let place = pipeline("PLACE", s!("place"))?;
    let gather = pipeline("GATHER", s!("gather"))?;
    let gather_more = pipeline("GATHER", s!("gather_more"))?;
    let raise = pipeline("RAISE", s!("raise"))?;
    let air = pipeline("AIR", s!("clear_air"))?;
    let made = |bytes| buffer(bytes).ok_or_else(windows::core::Error::empty);
    Ok(Pass {
        root: root.ok_or_else(windows::core::Error::empty)?,
        keep,
        mean,
        place,
        gather,
        gather_more,
        raise,
        air,
        cells: made(CELL_BYTES)?,
        points: made(POINT_BYTES)?,
    })
}

fn build() -> Option<Pass> {
    let host = host()?;
    // Readiness starts at zero in fresh committed buffers.
    make(&host.device, |bytes| host.uav_buffer(crate::hostmem::Pool::Bind, bytes))
        .inspect_err(|e| tracing::warn!(error = %e, "no stand-in for the indirect light"))
        .ok()
}

/// The passes, made by a thread of ours and left out until they are: made by
/// the list thread that first wants them, the creations can take the driver
/// tens of seconds while it has the title's own pipelines to make, and the
/// present behind that list waits past the title's 30 s watchdog.
fn pass() -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    static ASKED: std::sync::Once = std::sync::Once::new();
    ASKED.call_once(|| {
        let made = std::thread::Builder::new().name("larp-ambient".into()).spawn(|| {
            let began = std::time::Instant::now();
            let made = PASS.get_or_init(build).is_some();
            tracing::info!(
                made,
                ms = began.elapsed().as_millis() as u64,
                "this card has no ray queries: the passes that stand in for the indirect light"
            );
        });
        if let Err(e) = made {
            tracing::warn!(error = %e, "no thread to make the stand-in for the indirect light");
            let _ = PASS.set(None);
        }
    });
    PASS.get()?.as_ref()
}

/// For [`crate::light_records`]: the cells (among them the slow mean of the
/// light the picture sends out), in the unordered access state, the share of the
/// estimate and the constant. `None` while the stand-in is off or its passes
/// are unavailable.
pub(crate) fn around() -> Option<(&'static ID3D12Resource, f32, f32)> {
    let (level, constant) = match set() {
        Set::Off => return None,
        Set::Estimate(level) => (level, 0.0),
        Set::Constant(level) => (0.0, level),
    };
    Some((&pass()?.cells, level, constant))
}

fn uav_barrier(list: &ID3D12GraphicsCommandList) {
    let barrier = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
    // SAFETY: an open list; the barrier names no resource.
    unsafe { list.ResourceBarrier(&[barrier]) };
}

/// Slots of the two heaps [`clear_float`] writes its views into, used in turn.
const CLEAR_SLOTS: u32 = 64;

/// A heap pair for `ClearUnorderedAccessViewFloat`, which needs a view in a shader-visible heap
/// (the GPU handle) and the same view in a heap that is not (the CPU handle).
struct Clearer {
    visible: ID3D12DescriptorHeap,
    hidden: ID3D12DescriptorHeap,
    step: usize,
    next: AtomicU64,
}

fn clearer() -> Option<&'static Clearer> {
    static CLEARER: OnceLock<Option<Clearer>> = OnceLock::new();
    CLEARER
        .get_or_init(|| {
            let host = host()?;
            let make = |flags| {
                let desc = D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: CLEAR_SLOTS,
                    Flags: flags,
                    NodeMask: 0,
                };
                // SAFETY: a plain creation.
                unsafe { host.device.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&desc) }
            };
            let made = || -> windows::core::Result<Clearer> {
                Ok(Clearer {
                    visible: make(D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE)?,
                    hidden: make(D3D12_DESCRIPTOR_HEAP_FLAG_NONE)?,
                    // SAFETY: a plain query.
                    step: unsafe { host.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) } as usize,
                    next: AtomicU64::new(0),
                })
            };
            made().inspect_err(|error| tracing::warn!(%error, "no clear for the miss program's image")).ok()
        })
        .as_ref()
}

/// Clears the 2D `format` texture `image` (a title's, in a layout that allows an unordered-access
/// write) to zero in `list`, and makes the writes visible to what follows. The heaps this sets
/// replace the list's: the caller sets the title's again. False if it could not be recorded.
pub(crate) fn clear_to_zero(list: &HostList, image: &ID3D12Resource, format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT) -> bool {
    let Some(clearer) = clearer() else { return false };
    let Some(host) = host() else { return false };
    let slot = clearer.next.fetch_add(1, AtomicOrdering::Relaxed) % u64::from(CLEAR_SLOTS);
    let view = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } },
    };
    let at = |heap: &ID3D12DescriptorHeap| {
        // SAFETY: a plain query of a live heap.
        unsafe { heap.GetCPUDescriptorHandleForHeapStart() }.ptr + slot as usize * clearer.step
    };
    let (visible, hidden) = (D3D12_CPU_DESCRIPTOR_HANDLE { ptr: at(&clearer.visible) }, D3D12_CPU_DESCRIPTOR_HANDLE { ptr: at(&clearer.hidden) });
    // SAFETY: a plain query of a live heap.
    let gpu = D3D12_GPU_DESCRIPTOR_HANDLE {
        ptr: unsafe { clearer.visible.GetGPUDescriptorHandleForHeapStart() }.ptr + slot * clearer.step as u64,
    };
    let l = &list.list;
    list.keep(image);
    // SAFETY: an open list; a live resource, which the list keeps; our heaps, live for the
    // process, and a slot of each.
    unsafe {
        host.device.CreateUnorderedAccessView(image, None::<&ID3D12Resource>, Some(&view), visible);
        host.device.CreateUnorderedAccessView(image, None::<&ID3D12Resource>, Some(&view), hidden);
        l.SetDescriptorHeaps(&[Some(clearer.visible.clone())]);
        l.ClearUnorderedAccessViewFloat(gpu, hidden, image, &[0.0; 4], &[]);
    }
    uav_barrier(l);
    true
}

/// What the passes read and write, as views in the heap the list has set.
pub(crate) struct Views {
    /// The image the title's program just wrote.
    pub(crate) image: D3D12_GPU_DESCRIPTOR_HANDLE,
    /// The scene's depth, for [`Role::Resolve`]; else the image's view again.
    pub(crate) depth: D3D12_GPU_DESCRIPTOR_HANDLE,
    /// The size of the image, and how many slices it has.
    pub(crate) size: [u32; 2],
    pub(crate) slices: u32,
}

/// What came of a dispatch the stand-ins follow, for the line every ten seconds
/// ([`note_role`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RoleNote {
    /// The stand-in's passes were recorded.
    Ran,
    /// The program's tables held no image or depth the stand-in takes.
    NoViews,
    /// They held another image (format, size or dimension).
    OtherImage,
    /// The stand-in is off for it, or its passes are not made yet.
    Off,
}

/// Per role (Resolve, Radiance, Air, Alpha) and note: dispatches counted.
static ROLE_NOTES: [[AtomicU64; 4]; 4] = [const { [const { AtomicU64::new(0) }; 4] }; 4];

/// Counts what came of a dispatch of `role`; every ten seconds an info line says
/// it per role, so a player's log shows whether the shade is raised and, if not,
/// why.
pub(crate) fn note_role(role: Role, note: RoleNote) {
    use AtomicOrdering::Relaxed;
    let r = match role {
        Role::Resolve => 0,
        Role::Radiance => 1,
        Role::Air => 2,
        Role::Alpha => 3,
        Role::Miss => return,
    };
    let n = match note {
        RoleNote::Ran => 0,
        RoleNote::NoViews => 1,
        RoleNote::OtherImage => 2,
        RoleNote::Off => 3,
    };
    ROLE_NOTES[r][n].fetch_add(1, Relaxed);
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    let since = *last.get_or_insert(now);
    if now.duration_since(since).as_secs_f32() < 10.0 {
        return;
    }
    *last = Some(now);
    let take = |r: usize| ROLE_NOTES[r].each_ref().map(|a| a.swap(0, Relaxed));
    let [resolve, radiance, air, alpha] = [take(0), take(1), take(2), take(3)];
    tracing::info!(
        ?resolve,
        ?radiance,
        ?air,
        ?alpha,
        "stand-ins for the indirect light in the last 10 s, dispatches [ran, no views, other image, off]"
    );
}

/// After the title's program of that role, in `list` with the program's view
/// heap set. Replaces the list's compute root signature and pipeline; false
/// if it recorded nothing.
pub(crate) fn after(list: &HostList, role: Role, views: &Views) -> bool {
    let (level, constant) = match set() {
        Set::Off => return false,
        Set::Estimate(level) => (level, 0.0f32),
        Set::Constant(level) => (0.0, level),
    };
    let cap = match role {
        Role::Miss => return false,
        Role::Air => air(),
        Role::Alpha => alpha(),
        Role::Resolve | Role::Radiance => 0.0,
    };
    if matches!(role, Role::Air | Role::Alpha) && (constant > 0.0 || cap == 0.0) {
        return false;
    }
    let Some(pass) = pass() else {
        return false;
    };
    static SAID: AtomicU64 = AtomicU64::new(0);
    if SAID.fetch_add(1, AtomicOrdering::Relaxed) < 5 {
        tracing::info!(?role, size = ?views.size, level, constant, "a stand-in for the indirect light");
    }
    // Pending barriers first; these passes write an image of the title's.
    list.note_gpu_commands(|| false);
    list.keep(&pass.cells);
    list.keep(&pass.points);
    let [strength, radius] = shade();
    let most = most();
    let words: [u32; WORDS] = [
        level.to_bits(),
        constant.to_bits(),
        strength.to_bits(),
        radius.to_bits(),
        0.1f32.to_bits(),
        0.45f32.to_bits(),
        views.size[0],
        views.size[1],
        0.04f32.to_bits(),
        most.to_bits(),
        cap.to_bits(),
        u32::from(most == 1.0),
    ];
    let l = &list.list;
    // SAFETY: an open list with the heap of the views set; the title's
    // program has just used both views, so their textures are in the states
    // these views need; buffers the list keeps.
    unsafe {
        uav_barrier(l);
        l.SetComputeRootSignature(&pass.root);
        l.SetComputeRoot32BitConstants(0, WORDS as u32, words.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, views.depth);
        l.SetComputeRootDescriptorTable(2, views.image);
        l.SetComputeRootUnorderedAccessView(3, pass.cells.GetGPUVirtualAddress());
        l.SetComputeRootUnorderedAccessView(4, pass.points.GetGPUVirtualAddress());
        let run = |pso: &ID3D12PipelineState, x, y, z| {
            l.SetPipelineState(pso);
            l.Dispatch(x, y, z);
            uav_barrier(l);
        };
        match role {
            Role::Radiance => {
                run(&pass.keep, 64, 36, 1);
                run(&pass.mean, 1, 1, 1);
            }
            Role::Air | Role::Alpha => {
                run(&pass.air, views.size[0].div_ceil(8), views.size[1].div_ceil(8), views.slices.div_ceil(2))
            }
            Role::Resolve => {
                if constant == 0.0 {
                    run(&pass.place, 8, 9, 1);
                    run(&pass.gather, 5, 90, 1);
                    run(&pass.gather_more, 450, 1, 1);
                }
                run(&pass.raise, views.size[0].div_ceil(8), views.size[1].div_ceil(8), 1);
            }
            Role::Miss => {}
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_and_their_defaults() {
        assert_eq!(parse(DEFAULT_SHARE), Set::Estimate(0.8));
        assert_eq!(parse(" 1.5 "), Set::Estimate(1.5));
        assert_eq!(parse("constant: 0.2"), Set::Constant(0.2));
        for off in ["", "0", "off", "-1", "nan", "constant:0", "constant:x"] {
            assert_eq!(parse(off), Set::Off, "{off}");
        }
        assert_eq!(hold_of(None), 0.5);
        assert_eq!(hold_of(Some("0")), 0.0);
        assert_eq!(hold_of(Some("5")), 0.9);
        assert_eq!(hold_of(Some("nan")), 0.0);
        assert_eq!(most_of(None), 1.0);
        assert_eq!(most_of(Some("4")), 4.0);
        assert_eq!(most_of(Some("0.5")), 1.0);
        assert_eq!(multiple_of(None), 1.0);
        assert_eq!(multiple_of(Some("off")), 0.0);
        assert_eq!(multiple_of(Some("2")), 2.0);
    }

    #[test]
    fn roles_by_name() {
        let t = RoleTexts {
            resolve: Text::of(b"ProgramA"),
            radiance: Text::of(b"ProgramB"),
            air: Text::of(b"ProgramC"),
            alpha: Text::of(b"ProgramD"),
            miss: Text::of(b"ProgramE_"),
        };
        assert_eq!(role_in(b"..ProgramA_x", &t), Some(Role::Resolve));
        assert_eq!(role_in(b"..ProgramB", &t), Some(Role::Radiance));
        assert_eq!(role_in(b"ProgramC..", &t), Some(Role::Air));
        assert_eq!(role_in(b"ProgramD..", &t), Some(Role::Alpha));
        assert_eq!(role_in(b"..ProgramE_0a1B2c3d_x", &t), Some(Role::Miss));
        assert_eq!(role_in(b"..ProgramE_0a1b2c3_x", &t), None);
        assert_eq!(role_in(b"..ProgramE_", &t), None);
        assert_eq!(role_in(b"another", &t), None);
    }

    /// The buffers hold every element the shaders name, and the constants
    /// are as many as the source declares.
    #[test]
    fn the_sizes_are_the_shaders() {
        const POINTS: u64 = 160 * 90;
        let whole = (2 * CELLS + 1) + CELLS + 75 * CELLS;
        assert_eq!(CELL_BYTES, (whole + 1 + CELLS) * 16);
        let more = POINTS * 3 + 1 + POINTS * 9 + POINTS;
        // At most three other surfaces a point are listed.
        assert_eq!(POINT_BYTES, (more + 1 + 3 * POINTS) * 16);
        assert!(SOURCE.contains(&format!("num32BitConstants={WORDS}, b0")));
        for line in ["#define CX 64", "#define CY 36", "#define PX 160", "#define PY 90"] {
            assert!(SOURCE.contains(line), "{line}");
        }
    }

    #[test]
    fn the_passes_compile() {
        for (part, entry) in [
            ("KEEP", s!("keep")),
            ("KEEP", s!("mean")),
            ("PLACE", s!("place")),
            ("GATHER", s!("gather")),
            ("GATHER", s!("gather_more")),
            ("RAISE", s!("raise")),
            ("AIR", s!("clear_air")),
        ] {
            let code = crate::host::compile(&format!("#define {part}\n#define HOLD 0.5\n{SOURCE}"), entry, s!("cs_5_1"));
            assert!(code.is_ok(), "{part}: {code:?}");
        }
    }

    /// The passes run on the card over two frames: the first with `depth` and `light`, then one with
    /// `depth_next`. Gives what [`frames`] gives of the second. `None` without a device.
    fn two_frames(size: (u32, u32), depth: &[f32], light: &[[f32; 4]], depth_next: &[f32]) -> Option<([f32; 4], Vec<[f32; 3]>)> {
        frames(size, 2, |i| ((if i == 0 { depth } else { depth_next }).to_vec(), light.to_vec()))?.pop()
    }

    /// The passes run on the card over `count` frames, each in the title's order: the place,
    /// the gathers and the raise with the frame's depth, then the keep and the mean with its light. Gives for each frame, before its keep, where the light of the cell in the
    /// middle is, and the light the raise left at each texel. `None` without a device.
    #[allow(clippy::type_complexity)]
    fn frames(
        (w, h): (u32, u32),
        count: usize,
        frame: impl Fn(usize) -> (Vec<f32>, Vec<[f32; 4]>),
    ) -> Option<Vec<([f32; 4], Vec<[f32; 3]>)>> {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Dxgi::Common::*;
        use windows::core::Interface;
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain device creation on the default adapter.
        if unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.is_err() {
            eprintln!("skipped: no D3D12 device");
            return None;
        }
        let device = device.expect("a device");
        let resource = |heap, dimension, (width, height), format, flags, state| -> ID3D12Resource {
            let buffer = dimension == D3D12_RESOURCE_DIMENSION_BUFFER;
            let desc = D3D12_RESOURCE_DESC {
                Dimension: dimension,
                Width: width,
                Height: height,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: if buffer { D3D12_TEXTURE_LAYOUT_ROW_MAJOR } else { D3D12_TEXTURE_LAYOUT_UNKNOWN },
                Flags: flags,
                ..Default::default()
            };
            let mut made = None;
            // SAFETY: a plain creation.
            unsafe {
                device
                    .CreateCommittedResource(
                        &D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() },
                        D3D12_HEAP_FLAG_NONE,
                        &desc,
                        state,
                        None,
                        &mut made,
                    )
                    .expect("a resource");
            }
            made.expect("a resource")
        };
        let buffer = |heap, bytes, flags, state| {
            resource(heap, D3D12_RESOURCE_DIMENSION_BUFFER, (bytes, 1), DXGI_FORMAT_UNKNOWN, flags, state)
        };
        let uav = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        let common = D3D12_RESOURCE_STATE_COMMON;

        {
            let pass = make(&device, |bytes| Some(buffer(D3D12_HEAP_TYPE_DEFAULT, bytes, uav, common))).expect("the passes");
            let depth_bytes = u64::from(w * h) * 4;
            let light_bytes = u64::from(w * h) * 16;
            let up = buffer(D3D12_HEAP_TYPE_UPLOAD, depth_bytes + light_bytes, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
            let back = buffer(D3D12_HEAP_TYPE_READBACK, 512 + depth_bytes, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
            let texture = |format, flags| {
                resource(D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DIMENSION_TEXTURE2D, (u64::from(w), h), format, flags, D3D12_RESOURCE_STATE_COPY_DEST)
            };
            let depth_image = texture(DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_FLAG_NONE);
            let light_image = texture(DXGI_FORMAT_R32G32B32A32_FLOAT, uav);
            let raised = texture(DXGI_FORMAT_R32_UINT, uav);
            let mut words = [0u32; WORDS];
            for (to, v) in words.iter_mut().zip([0.8f32, 0.0, 0.0, 0.6, 0.1, 0.45]) {
                *to = v.to_bits();
            }
            (words[6], words[7], words[8]) = (w, h, 0.04f32.to_bits());
            (words[9], words[11]) = (1f32.to_bits(), 1);
            let mut all = Vec::new();
            for i in 0..count {
                let (depth, light) = frame(i);
                // SAFETY: everything below lives until the fence says the card is done; the copies
                // stay inside the buffers made above, whose row pitches are multiples of 256.
                unsafe {
                    let mut to = std::ptr::null_mut();
                    up.Map(0, None, Some(&mut to)).expect("mapped");
                    std::ptr::copy_nonoverlapping(light.as_ptr().cast::<u8>(), to.cast::<u8>(), light_bytes as usize);
                    std::ptr::copy_nonoverlapping(depth.as_ptr().cast::<u8>(), to.cast::<u8>().add(light_bytes as usize), depth_bytes as usize);
                    up.Unmap(0, None);

                    let heap: ID3D12DescriptorHeap = device
                        .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                            NumDescriptors: 4,
                            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                            ..Default::default()
                        })
                        .expect("a heap");
                    let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
                    let cpu = heap.GetCPUDescriptorHandleForHeapStart();
                    let gpu = heap.GetGPUDescriptorHandleForHeapStart();
                    device.CreateShaderResourceView(&depth_image, None, cpu);
                    device.CreateUnorderedAccessView(&light_image, None, None, D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + step as usize });
                    device.CreateUnorderedAccessView(&raised, None, None, D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + 2 * step as usize });

                    let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).expect("a queue");
                    let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).expect("an allocator");
                    let list: ID3D12GraphicsCommandList =
                        device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None).expect("a list");
                    let fill = |image: &ID3D12Resource, format, offset, texel: u32| {
                        let mut dst = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: std::mem::ManuallyDrop::new(Some(image.clone())),
                            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                        };
                        let mut src = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: std::mem::ManuallyDrop::new(Some(up.clone())),
                            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                                    Offset: offset,
                                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: w, Height: h, Depth: 1, RowPitch: w * texel },
                                },
                            },
                        };
                        list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
                        std::mem::ManuallyDrop::drop(&mut dst.pResource);
                        std::mem::ManuallyDrop::drop(&mut src.pResource);
                    };
                    fill(&light_image, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 16);
                    fill(&depth_image, DXGI_FORMAT_R32_FLOAT, light_bytes, 4);
                    let turn = |r: &ID3D12Resource, before, after| {
                        let mut barrier = D3D12_RESOURCE_BARRIER {
                            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                                    pResource: std::mem::ManuallyDrop::new(Some(r.clone())),
                                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                                    StateBefore: before,
                                    StateAfter: after,
                                }),
                            },
                            ..Default::default()
                        };
                        list.ResourceBarrier(std::slice::from_ref(&barrier));
                        std::mem::ManuallyDrop::drop(&mut (*barrier.Anonymous.Transition).pResource);
                    };
                    turn(&light_image, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                    turn(&depth_image, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                    turn(&raised, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                    list.SetDescriptorHeaps(&[Some(heap.clone())]);
                    list.SetComputeRootSignature(&pass.root);
                    list.SetComputeRoot32BitConstants(0, WORDS as u32, words.as_ptr().cast(), 0);
                    list.SetComputeRootDescriptorTable(1, gpu);
                    list.SetComputeRootUnorderedAccessView(3, pass.cells.GetGPUVirtualAddress());
                    list.SetComputeRootUnorderedAccessView(4, pass.points.GetGPUVirtualAddress());
                    let run = |pso, x, y| {
                        list.SetPipelineState(pso);
                        list.Dispatch(x, y, 1);
                        uav_barrier(&list);
                    };
                    let write_to = |slot: u64| list.SetComputeRootDescriptorTable(2, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu.ptr + slot * u64::from(step) });
                    write_to(2);
                    run(&pass.place, 8, 9);
                    run(&pass.gather, 5, 90);
                    run(&pass.gather_more, 450, 1);
                    run(&pass.raise, w.div_ceil(8), h.div_ceil(8));
                    turn(&pass.cells, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
                    list.CopyBufferRegion(&back, 0, &pass.cells, (CELLS + 1 + 18 * 64 + 32) * 16, 16);
                    turn(&pass.cells, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                    write_to(1);
                    run(&pass.keep, 64, 36);
                    run(&pass.mean, 1, 1);
                    turn(&raised, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
                    let mut dst = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: std::mem::ManuallyDrop::new(Some(back.clone())),
                        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                            PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                                Offset: 512,
                                Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_R32_UINT, Width: w, Height: h, Depth: 1, RowPitch: w * 4 },
                            },
                        },
                    };
                    let mut src = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: std::mem::ManuallyDrop::new(Some(raised.clone())),
                        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                    };
                    list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
                    std::mem::ManuallyDrop::drop(&mut dst.pResource);
                    std::mem::ManuallyDrop::drop(&mut src.pResource);
                    turn(&raised, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST);
                    turn(&light_image, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_DEST);
                    turn(&depth_image, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_COPY_DEST);
                    list.Close().expect("closed");
                    queue.ExecuteCommandLists(&[Some(list.cast().expect("a list"))]);
                    let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("a fence");
                    queue.Signal(&fence, 1).expect("signalled");
                    // Without an event the call returns when the fence is reached.
                    fence.SetEventOnCompletion(1, windows::Win32::Foundation::HANDLE::default()).expect("done");
                    let mut from = std::ptr::null_mut();
                    back.Map(0, None, Some(&mut from)).expect("mapped");
                    let found = from.cast::<[f32; 4]>().read_unaligned();
                    let texels = std::slice::from_raw_parts(from.cast::<u8>().add(512).cast::<u32>(), (w * h) as usize);
                    let rgb = |v: &u32| [0, 9, 18].map(|at| ((v >> at) & 511) as f32 * ((v >> 27) as f32 - 24.0).exp2());
                    let lit: Vec<[f32; 3]> = texels.iter().map(rgb).collect();
                    back.Unmap(0, None);
                    all.push((found, lit));
                }
            }
            Some(all)
        }
    }

    /// The place and the keep, run on the card in the title's order (the place with the frame's
    /// depth, then the keep with its light): a lamp of one texel 10 m away in front of the sky.
    /// What the next frame's gather takes for the lamp's light is at the lamp, wherever in the
    /// cell it shows, and also when the camera has turned and the lamp's texel shows the sky by
    /// then. Placed by the next frame's depth at the cell's middle it was 1000 m away.
    #[test]
    fn a_lamps_light_is_placed_at_the_lamp() {
        const W: u32 = 320;
        const H: u32 = 180;
        for turned in [0, 1, 12] {
            for lamp in [(2, 2), (1, 2), (4, 4), (0, 0)] {
                let at = ((18 * 5 + lamp.1) * W + 32 * 5 + lamp.0) as usize;
                // The depth is near / z: the sky at 1000 m, the lamp at 10 m.
                let mut depth = vec![1e-4f32; (W * H) as usize];
                let mut depth_next = depth.clone();
                depth[at] = 0.01;
                depth_next[at + turned] = 0.01;
                let mut light = vec![[0.05f32, 0.05, 0.05, 1.0]; (W * H) as usize];
                light[at] = [20.0, 20.0, 20.0, 1.0];
                let Some(([_, _, z, _], _)) = two_frames((W, H), &depth, &light, &depth_next) else { return };
                assert!(
                    (9.0..12.0).contains(&z),
                    "the lamp at texel {lamp:?} of its cell, 10 m away, {turned} texels on in the next frame: its light is put {z} m away"
                );
            }
        }
    }

    /// A dark room with a bright window keeps the light the window gives it. And a dark picture that
    /// turns bright at once is not held down for long.
    #[test]
    fn a_dark_room_keeps_the_light_of_its_window() {
        const SIZE: (u32, u32) = (640, 360);
        let room = |dark: f32, window: f32| {
            let depth = vec![0.1f32 / 6.0; (SIZE.0 * SIZE.1) as usize];
            let light: Vec<_> = (0..SIZE.1)
                .flat_map(|y| (0..SIZE.0).map(move |x| if (100..200).contains(&x) && (100..220).contains(&y) { window } else { dark }))
                .map(|v| [v, v, v, 1.0])
                .collect();
            (depth, light)
        };
        let mean = |lit: &[[f32; 3]]| lit.iter().map(|c| c[1]).sum::<f32>() / lit.len() as f32;
        // `level` is 0.8 in [`frames`].
        let full = |dark: f32, window: f32| 0.8 * room(dark, window).1.iter().map(|c| c[1]).sum::<f32>() / (SIZE.0 * SIZE.1) as f32;
        let Some(all) = frames(SIZE, 400, |_| room(0.02, 4.0)) else { return };
        let share = mean(&all[399].1) / full(0.02, 4.0);
        eprintln!("ground, window: {share}, first frames {:?}", [1, 4, 9, 29, 59, 119, 239].map(|i| mean(&all[i].1) / full(0.02, 4.0)));
        assert!(share > 0.8, "a dark room has {share} of its window's light");
        let Some(all) = frames(SIZE, 120, |i| if i < 80 { room(0.002, 0.002) } else { room(2.0, 2.0) }) else { return };
        eprintln!("ground, turned bright: {:?}", [81, 83, 85, 87, 90, 100, 119].map(|i| mean(&all[i].1) / full(2.0, 2.0)));
        let share = mean(&all[100].1) / full(2.0, 2.0);
        assert!(share > 0.75, "twenty frames after the picture turned bright it has {share} of its light");
    }
}
