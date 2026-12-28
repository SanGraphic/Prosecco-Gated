//! The dispatches' share of the stand-ins for traced light, on cards without
//! ray queries (`crate::ambient`, `crate::light_records`): the views of its
//! tables the stand-in's passes read and write, and the reflections' miss
//! program left out. From Darner's `draw/lighting.rs` (GPL-3.0-or-later).
//!
//! The views are found by the program's own tables only: a pass of ours uses
//! only what the title's program has just used, so every texture is in a
//! layout the title's own barriers made for that use. Each gets a slot of the
//! list's own ([`State::single`]), as the images of a table may be bound at the
//! root and then have none.

use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_D24_UNORM_S8_UINT, DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_D32_FLOAT_S8X24_UINT, DXGI_FORMAT_R11G11B10_FLOAT,
    DXGI_FORMAT_R24G8_TYPELESS, DXGI_FORMAT_R32_TYPELESS, DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R32G8X24_TYPELESS,
};

use super::*;
use crate::ambient::{AIR, ALPHA, DEPTH, LIGHT, MISS_ALPHA, MISS_LIGHT, MISS_OPAQUE, RADIANCE, Role, RoleNote, Views};

macro_rules! once {
    ($($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::info!($($arg)*));
    }};
}

/// Whether `format` is a depth texture's.
fn depth_format(format: DXGI_FORMAT) -> bool {
    matches!(
        format,
        DXGI_FORMAT_R32_TYPELESS
            | DXGI_FORMAT_D32_FLOAT
            | DXGI_FORMAT_R32G8X24_TYPELESS
            | DXGI_FORMAT_D32_FLOAT_S8X24_UINT
            | DXGI_FORMAT_R24G8_TYPELESS
            | DXGI_FORMAT_D24_UNORM_S8_UINT
    )
}

/// Whether a shader view shows a depth texture's stencil plane, which is no
/// depth: the estimate made of it puts every point far away. (The words are
/// `D3D12_SHADER_RESOURCE_VIEW_DESC`'s: a 2D view's plane is word 6.)
fn stencil_words(words: &[u32; 10]) -> bool {
    matches!(crate::resource::pc_format(words[0]), 22 | 47) || (words[1] == D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32 && words[6] == 1)
}

/// Whether the miss program is left out for rays of `layer`: opaque and alpha
/// surfaces, not water.
fn layer_left_out(layer: u32) -> bool {
    matches!(layer, MISS_OPAQUE | MISS_ALPHA)
}

/// A view of a title texture a program declares, and the texture's description.
struct Entry {
    view: View,
    resource: usize,
    desc: D3D12_RESOURCE_DESC,
}

impl State {
    /// The texture view the bound compute tables hold at a place of `t`'s tables, as
    /// the title placed it.
    fn table_texture(&self, u: &UsedResource) -> Option<Entry> {
        let &Root::Table(table) = self.roots_ref(true).get(usize::from(u.slot))? else { return None };
        let view = crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4)?;
        // A view of a texture the title placed in its memory is a placed record;
        // its host texture is the one `placed_texture` names.
        let view = crate::descriptor::host::placed_texture(&view).unwrap_or(view);
        let resource = match view {
            View::Shader(r, _) | View::Unordered(r, ..) => r,
            _ => return None,
        };
        let host = crate::resource::host_resource(resource as This)?;
        // SAFETY: a live resource.
        let desc = unsafe { host.GetDesc() };
        (desc.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER).then_some(Entry { view, resource, desc })
    }

    /// The entries of `kind` in the program's tables, the one at `usual` first:
    /// variants of a program may bind their views at other places.
    fn table_textures<'a>(&'a self, used: &'a [UsedResource], kind: ResourceType, usual: Option<(u8, u32)>) -> impl Iterator<Item = Entry> + 'a {
        let of_kind = move || used.iter().filter(move |u| u.kind == kind && u.root == RootType::Table);
        let is_usual = move |u: &&UsedResource| Some((u.slot, u.table_offset_dwords)) == usual;
        of_kind().filter(is_usual).chain(of_kind().filter(move |u| !is_usual(u))).filter_map(|u| self.table_texture(u))
    }

    /// Which surfaces a dispatch of the reflections' miss program is of: its
    /// first root constant ([`MISS_OPAQUE`], [`MISS_ALPHA`], then water's);
    /// `u32::MAX` if unknown.
    fn miss_layer(&self, p: &HostPipeline) -> u32 {
        p.stages
            .first()
            .and_then(|s| s.translated().used.iter().find(|u| u.root == RootType::Constants))
            .and_then(|u| match self.roots_ref(true).get(usize::from(u.slot)) {
                Some(Root::Constants(c)) => c.first().copied(),
                _ => None,
            })
            .unwrap_or(u32::MAX)
    }

    /// Whether this dispatch of `p` is the reflections' miss program for opaque or
    /// alpha surfaces on a card without ray queries. Nearly every ray the
    /// screen-space march does not resolve reaches it there, and it gives each
    /// the sky's light, indoors too: blown-out white reflections on floors, glass
    /// and paint. Left out, those rays keep what the screen-space passes found.
    pub(super) fn sky_miss_left_out(&self, p: &HostPipeline) -> bool {
        p.stages.first().is_some_and(|s| s.shader.lighting.ambient == Some(Role::Miss))
            && crate::ambient::on()
            && layer_left_out(self.miss_layer(p))
    }

    /// In place of a left-out dispatch of the miss program: its image is cleared to
    /// zero, so the rays that found nothing reflect nothing, not earlier frames'
    /// bytes (only that program writes those tiles). Not done where the texture is
    /// known to be in a layout that does not allow it.
    pub(super) fn clear_miss_image(&mut self, list: &HostList, p: &HostPipeline) {
        let found = p.stages.first().and_then(|s| {
            self.table_textures(&s.translated().used, ResourceType::Uav, Some(MISS_LIGHT))
                .find(|e| e.desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D && e.desc.Format == DXGI_FORMAT_R11G11B10_FLOAT)
        });
        let Some(entry) = found else {
            once!("reflections' miss program left out, its image not found");
            return;
        };
        let Some(copy) = crate::resource::host_copy(entry.resource as This) else { return };
        let writable = list
            .layout_of_now(&copy, 0)
            .is_none_or(|l| l == crate::barriers::LAYOUT_UNDEFINED || crate::barriers::holds(l, crate::barriers::ACCESS_UNORDERED_ACCESS));
        if !writable {
            once!("reflections' miss program left out, its image is in another layout and not cleared");
            return;
        }
        // Pending barriers first; the clear writes an image of the title's.
        list.note_gpu_commands(|| false);
        if crate::ambient::clear_to_zero(list, &copy.texture, DXGI_FORMAT_R11G11B10_FLOAT) {
            once!("reflections' miss program left out and its image cleared: this card has no ray queries");
            self.after_foreign(list);
        }
    }

    /// After a dispatch of `p`: the stand-ins that follow it. The next dispatch sets
    /// the title's root signature and pipeline again.
    pub(super) fn after_lighting(&mut self, list: &HostList, p: &HostPipeline) {
        let Some(parts) = p.stages.first().map(|s| s.shader.lighting) else { return };
        if let Some(role) = parts.ambient.filter(|&r| r != Role::Miss) {
            let note = if crate::ambient::on() { self.ambient(list, p, role) } else { RoleNote::Off };
            crate::ambient::note_role(role, note);
            if note == RoleNote::Ran {
                self.host_compute_lost();
            }
        }
        if parts.records && self.light_records(list) {
            self.host_compute_lost();
        }
    }

    /// The floor under the light the title's program has just stored
    /// (`crate::light_records`). Whether it recorded anything.
    fn light_records(&self, list: &HostList) -> bool {
        use crate::light_records::{COUNT, RECORDS, after};
        let roots = self.roots_ref(true);
        let (Some(Root::Table(table)), Some(Root::Constants(constants))) = (roots.get(RECORDS.0), roots.get(COUNT)) else {
            once!("light records: not raised, other root parameters");
            return false;
        };
        let Some(view) = crate::descriptor::view(table + RECORDS.1 * 4) else {
            once!("light records: not raised, no view");
            return false;
        };
        after(list, &view, constants.first().copied().unwrap_or(0))
    }

    /// A slot of the list's own that shows `view`, in the heap the list has set.
    fn own_view(&mut self, heap_key: usize, host: &crate::descriptor::host::HostHeap, view: &View) -> Option<D3D12_GPU_DESCRIPTOR_HANDLE> {
        let index = self.single(heap_key, host)?;
        let kind = self.finish_held_view(heap_key, index, host.make_held(index, view)).ok()?;
        (kind == HeldViewKind::Made).then(|| host.gpu_handle(index))
    }

    /// The stand-in for the indirect light after a dispatch of `p` of `role`.
    fn ambient(&mut self, list: &HostList, p: &HostPipeline, role: Role) -> RoleNote {
        let Some(t) = p.stages.first().map(|s| s.translated()) else { return RoleNote::NoViews };
        if self.heaps[0] == 0 {
            return RoleNote::NoViews;
        }
        let heap = crate::descriptor::heap(self.heaps[0] as This);
        let Some(host) = heap.host() else { return RoleNote::NoViews };
        let (at, format, volume) = match role {
            // (R32_UINT holding R9G9B9E5.)
            Role::Resolve => (LIGHT, DXGI_FORMAT_R32_UINT, false),
            Role::Radiance => (RADIANCE, DXGI_FORMAT_R11G11B10_FLOAT, false),
            Role::Air => (AIR, DXGI_FORMAT_R11G11B10_FLOAT, true),
            Role::Alpha => (ALPHA, DXGI_FORMAT_R11G11B10_FLOAT, true),
            Role::Miss => return RoleNote::Off,
        };
        // Its image only at its usual place: the program has others like it.
        let image = t
            .used
            .iter()
            .find(|u| u.kind == ResourceType::Uav && u.root == RootType::Table && (u.slot, u.table_offset_dwords) == at)
            .and_then(|u| self.table_texture(u));
        let Some(image) = image else {
            once!(?role, "no stand-in for the indirect light: other tables");
            return RoleNote::NoViews;
        };
        let of = image.desc;
        let dimension = if volume { D3D12_RESOURCE_DIMENSION_TEXTURE3D } else { D3D12_RESOURCE_DIMENSION_TEXTURE2D };
        if of.Format != format || of.Dimension != dimension {
            once!(?role, format = of.Format.0, "no stand-in for the indirect light: another image");
            return RoleNote::OtherImage;
        }
        // The scene's depth, of the light's size.
        let depth = if role == Role::Resolve {
            let found = self.table_textures(&t.used, ResourceType::Srv, Some(DEPTH)).find(|e| {
                depth_format(e.desc.Format)
                    && e.desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
                    && (e.desc.Width, e.desc.Height) == (of.Width, of.Height)
                    && !matches!(&e.view, View::Shader(_, Some(words)) if stencil_words(words))
            });
            let Some(found) = found else {
                once!("no stand-in for the indirect light: no depth of the picture's size");
                return RoleNote::NoViews;
            };
            Some(found.view)
        } else {
            None
        };
        let heap_key = std::ptr::from_ref(heap) as usize;
        let Some(image) = self.own_view(heap_key, host, &image.view) else { return RoleNote::NoViews };
        let depth = match depth {
            Some(view) => match self.own_view(heap_key, host, &view) {
                Some(depth) => depth,
                None => return RoleNote::NoViews,
            },
            // (Not read by the other roles' passes.)
            None => image,
        };
        let views = Views { image, depth, size: [of.Width as u32, of.Height], slices: u32::from(of.DepthOrArraySize) };
        if crate::ambient::after(list, role, &views) { RoleNote::Ran } else { RoleNote::Off }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn water_keeps_its_sky() {
        assert!(layer_left_out(MISS_OPAQUE) && layer_left_out(MISS_ALPHA));
        assert!(!layer_left_out(2) && !layer_left_out(u32::MAX));
    }

    #[test]
    fn a_stencil_view_is_no_depth() {
        let mut words = [0u32; 10];
        words[0] = 41; // R32_FLOAT
        words[1] = D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32;
        assert!(!stencil_words(&words));
        words[6] = 1;
        assert!(stencil_words(&words));
        assert!(depth_format(DXGI_FORMAT_R32G8X24_TYPELESS) && !depth_format(DXGI_FORMAT_R32_UINT));
    }
}
