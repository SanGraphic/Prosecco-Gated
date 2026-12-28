//! Renewed compute program overrides that apply without rebuilding `render.pack` (adapted from tequila-v0.8.1 / Darner, GPL-3.0-or-later).
//!
//! Includes ONLY the Wave-32 8x8 decal classifier fix (`0x0e90_505e_ff27_4aa4`):
//! - Verified 100% PSV0 `declared()` binding parity against Prosecco's deployed `render.pack` (`tg=(64,1,1)`, `9` bindings).
//! - Deliberately excludes `0x34fb_51b8_a031_2e82` Steady Indirect Light (off by default & conflicts with `trim_34fb`).
//! - Kill-switch: `LARP_PC_RENEWED_DECAL=0`.
use std::sync::OnceLock;

use super::desc::Stage;

const DECAL_CLASSIFIER: u64 = 0x0e90_505e_ff27_4aa4;

static RENEWED: [(u64, &[&[u8]]); 1] = [
    (DECAL_CLASSIFIER, &[include_bytes!("../../shaders/programs/0e90505eff274aa4.dxil")]),
];

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| super::dlss_inputs::says("LARP_PC_RENEWED_DECAL"))
}

/// Digest folded into `prepare.rs` Ready stamp so stale disk PSOs recompile cleanly when renewed overrides toggle.
pub(super) fn named() -> super::compiled::Name {
    named_with(enabled())
}

fn named_with(on: bool) -> super::compiled::Name {
    use super::compiled::{NAMELESS, name};
    if !on {
        return NAMELESS;
    }
    RENEWED.iter().fold(NAMELESS, |of, (hash, forms)| {
        forms.iter().fold(name(of, &hash.to_le_bytes()), |of, code| name(of, blake3::hash(code).as_bytes()))
    })
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn part<'a>(code: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    let parts = word(code, 28)?.min(64) as usize;
    let part = (0..parts).filter_map(|i| word(code, 32 + 4 * i)).map(|at| at as usize).find(|&at| code.get(at..at + 4) == Some(name))?;
    code.get(part + 8..part + 8 + word(code, part + 4)? as usize)
}

fn traces(code: &[u8]) -> bool {
    part(code, b"SFI0").and_then(|wants| word(wants, 0)).is_some_and(|wants| wants & 0x10_0000 != 0)
}

/// Complete PSV0 `PSVResourceBindInfo1` binding signature `[ResType, Space, LowerBound, UpperBound, ResKind, ResFlags]`.
fn declared(code: &[u8]) -> Option<Vec<[u32; 6]>> {
    let data = part(code, b"PSV0")?;
    let list = 4 + word(data, 0)? as usize;
    let count = word(data, list)? as usize;
    if count == 0 {
        return Some(Vec::new());
    }
    let size = word(data, list + 4)? as usize;
    if size < 16 || count > data.len().saturating_sub(list + 8) / size {
        return None;
    }
    let mut all = (0..count)
        .map(|n| {
            let at = list + 8 + n * size;
            let kind = if size >= 20 { word(data, at + 16)? } else { 0 };
            let flags = if size >= 24 { word(data, at + 20)? } else { 0 };
            Some([word(data, at)?, word(data, at + 4)?, word(data, at + 8)?, word(data, at + 12)?, kind, flags])
        })
        .collect::<Option<Vec<_>>>()?;
    all.sort_unstable();
    Some(all)
}

pub(super) fn of(hash: u64, stage: Stage, code: &[u8]) -> Option<&'static [u8]> {
    if !enabled() {
        return None;
    }
    of_with(hash, stage, code)
}

fn of_with(hash: u64, stage: Stage, code: &[u8]) -> Option<&'static [u8]> {
    if stage != Stage::Compute {
        return None;
    }
    let forms = RENEWED.iter().find(|r| r.0 == hash)?.1;
    let there = declared(code)?;
    forms.iter().copied().find(|new| declared(new).as_ref() == Some(&there) && (traces(code) || !traces(new)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decal_override_matches_exact_psv0_bindings_and_rejects_mismatches() {
        let (hash, forms) = RENEWED[0];
        let code = forms[0];
        assert!(code.starts_with(b"DXBC") && u32::from_le_bytes(code[24..28].try_into().unwrap()) as usize == code.len());
        assert!(!declared(code).unwrap().is_empty());
        assert_eq!(of_with(hash, Stage::Compute, code).unwrap().as_ptr(), code.as_ptr());
        assert!(of_with(hash, Stage::Pixel, code).is_none());
        assert!(of_with(hash ^ 1, Stage::Compute, code).is_none());
        assert_ne!(named_with(true), named_with(false));
        let mut altered = code.to_vec();
        let psv = altered.windows(4).position(|w| w == b"PSV0").unwrap() + 8;
        let list = psv + 4 + u32::from_le_bytes(altered[psv..psv + 4].try_into().unwrap()) as usize;
        altered[list + 8 + 16] ^= 1;
        assert!(of_with(hash, Stage::Compute, &altered).is_none());
    }
}
