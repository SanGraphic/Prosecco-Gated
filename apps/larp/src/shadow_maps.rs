//! The title makes its shadow maps smaller by drawing instead of by compute (`PROSECCO_DRAWN_SHADOWS=1`), as it
//! does itself on a card that does not write depth from compute. The shadow maps are then plain depth targets,
//! without the second copy a compute write to depth needs here and without the copies back.
//!
//! From LARP Even Better (`LARP_X_SHADOW_RASTER`, GPL-3.0-or-later, CREDITS.md), build 1.0.2.1 only. Its authors
//! give 350 MB of card memory saved; not measured here.

const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

struct Edit {
    rva: usize,
    old: &'static [u8],
    new: &'static [u8],
}

/// The range on the shadow map's view names the whole texture for any kind but 3, as the compute way writes it, and
/// the one store of the title's switch byte stores 0. The view first: without it the other must not be made.
const EDITS: [Edit; 2] = [
    Edit {
        rva: 0x0106_534f,
        old: &[
            0xb8, 0xc1, 0x00, 0x00, 0x00, 0xb9, 0x21, 0x00, 0x00, 0x00, 0x0f, 0x45, 0xc8, 0x66, 0x41, 0xc7, 0x47, 0x12,
            0x00, 0x00, 0x66, 0x41, 0x89, 0x4f, 0x14, 0x66, 0x41, 0xc7, 0x47, 0x16, 0x00, 0x10,
        ],
        new: &[
            0x75, 0x11, 0x41, 0xc7, 0x47, 0x12, 0x00, 0x00, 0x21, 0x00, 0x66, 0x41, 0xc7, 0x47, 0x16, 0x00, 0x10, 0xeb,
            0x0d, 0x41, 0x83, 0x4f, 0x12, 0xff, 0x66, 0x41, 0x83, 0x4f, 0x16, 0xff, 0x66, 0x90,
        ],
    },
    Edit {
        rva: 0x00cb_fe81,
        old: &[0x40, 0x88, 0x2d, 0xf8, 0xfc, 0x7d, 0x07],
        new: &[0xc6, 0x05, 0xf8, 0xfc, 0x7d, 0x07, 0x00],
    },
];

/// Before any title code runs.
pub fn install(hash: &str, base: usize) {
    if hash != BUILD || std::env::var_os("PROSECCO_DRAWN_SHADOWS").is_none_or(|v| v != "1") {
        return;
    }
    // SAFETY: the image of this build is mapped at `base`, both places lie in its code.
    let has = |e: &Edit| unsafe { std::slice::from_raw_parts((base + e.rva) as *const u8, e.old.len()) } == e.old;
    if !EDITS.iter().all(has) {
        tracing::warn!("shadow maps: made smaller by compute as before, the title's code is not as this build ships it");
        return;
    }
    for e in &EDITS {
        // SAFETY: as above; the bytes were compared, and no title code runs yet.
        if let Err(why) = unsafe { larp_loader::patch(base + e.rva, e.old, e.new) } {
            tracing::warn!(%why, "shadow maps: made smaller by compute as before");
            return;
        }
    }
    tracing::info!("shadow maps: made smaller by drawing, without a second copy");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_edit_keeps_the_length_of_the_code() {
        assert!(EDITS.iter().all(|e| e.old.len() == e.new.len() && e.old != e.new));
    }
}
