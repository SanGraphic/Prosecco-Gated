//! Rewritten programs of LARP Even Better (GPL-3.0-or-later, CREDITS.md) in
//! place of our translations, byte for byte as that project ships them.
//!
//! `PROSECCO_EVEN_BETTER=<n>` (off by default): 1 single programs, 2 pairs of a
//! mesh and a pixel program, 3 both. They lie beside the executable in
//! `even-better/swap/<hash>.<stage>.to` and
//! `even-better/pairs/<mesh>+<pixel>.<stage>.to`, and `even-better/interfaces.txt`
//! says what each reads from where (`crates/larp-shader/examples/eb_interfaces.rs`
//! of that project's source makes it, `tools/even-better`).
//!
//! Such a program was made from another translation than ours and expects
//! that one's root signature: its promoted constants are `b<k> space2`, its
//! promoted views `t<k>`/`u<k> space4`, the lists of some tables constants at
//! `b<table> space3`, and the shift of a raw view is in bits 29 and 30 of a
//! list's word. [`Foreign`] holds what differs; the rest is a [`HostShader`]
//! like any other.
//!
//! Our own translation is always there as well: a pipeline the host refuses
//! with one of these is made again without it (`pipeline::host`). They are
//! never in the shader cache.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use larp_shader::emit::{HostShader, PROMOTED_CBV_BASE, StaticSampler, UserData};
use larp_shader::resource::RootIndexedView;
use larp_shader::{Container, FourCC, HwStage, RootType};

use crate::pipeline::{Shader, Translated};

/// Where the promoted constants, the tables' lists and the promoted views lie.
pub(crate) const CBV_SPACE: u32 = 2;
pub(crate) const FLAT_SPACE: u32 = 3;
pub(crate) const VIEW_SPACE: u32 = 4;
/// The bit of a list's word where a raw view's shift over four begins
/// (`larp_shader::emit::SHIFT_PACK_SHIFT` for our own).
pub(crate) const SHIFT_BIT: u32 = 29;

/// The most bytes such a program reads through one constant buffer.
const MOST_BYTES: u32 = 0x1_0000;
/// The first slots past the title's in a view heap that these programs know
/// ([`rate_slot`] is the last).
pub(crate) const FIXED_SLOTS: u32 = 4;

/// The view-heap slot where five of the full-screen programs look for the other
/// project's map of shading rates, a raw buffer of a dword a tile. We keep no such
/// map: a null view reads as zeros, the full rate everywhere.
pub(crate) fn rate_slot() -> u32 {
    larp_shader::emit::heap_view_slot() + FIXED_SLOTS - 1
}

/// Whether these programs are in use in this run.
pub(crate) fn on() -> bool {
    pack().is_some()
}

const SINGLES: u8 = 1;
const PAIRS: u8 = 2;

/// Programs left as they are: ours to change by hand elsewhere (Ray
/// Reconstruction and BEER, the sun-tile guard, the full-size water resolve,
/// which `draw::water` sends other groups).
const OURS: [u64; 8] = [
    0x7168_dd78_1ca7_efb9,
    0x6338_1c32_50b2_87fa,
    0x7188_3e40_620a_567a,
    0xdce0_85c0_7b94_14b6,
    0xf0c9_1b4d_2578_f5bf,
    0x2f03_a2df_1050_3cef,
    0x9991_e29f_eaa2_6e3e,
    0x9a33_a94e_2820_9a2f,
];

/// What a program of this kind binds that a translation of ours does not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Foreign {
    /// Tables whose list the program reads as constants, `b<slot> space3`:
    /// the root parameter and how many entries it reads at most.
    pub(crate) flat: Vec<(u8, u32)>,
    /// The entries whose bytes it reads as constants, `b<k> space2`: the table's
    /// root parameter, the entry, and where its reads end. An entry may as well be
    /// a shader resource buffer as a constant view, and may be shorter than that
    /// (`State::foreign_constants`).
    pub(crate) constants: Vec<(u8, u32, u32)>,
}

impl Foreign {
    /// Where the reads of entry `entry` of table `slot` end, the `at`th the stage binds.
    pub(crate) fn reach(&self, at: usize, slot: u8, entry: u32) -> u32 {
        let is = |c: &&(u8, u32, u32)| (c.0, c.1) == (slot, entry);
        self.constants.get(at).filter(is).or_else(|| self.constants.iter().find(is)).map_or(MOST_BYTES, |c| c.2)
    }
}

struct Interface {
    host: HostShader,
    foreign: Foreign,
}

pub(crate) type Name = (u64, &'static str);

struct Pack {
    dir: PathBuf,
    asked: u8,
    interfaces: HashMap<Name, Interface>,
    singles: HashSet<Name>,
    pairs: HashSet<(u64, u64)>,
    identity: [u8; 32],
}

fn asked(value: Option<&std::ffi::OsStr>) -> u8 {
    value.and_then(|v| v.to_str()).and_then(|v| v.trim().parse().ok()).filter(|n| *n <= SINGLES | PAIRS).unwrap_or(0)
}

/// The programs in use, read once. None: switched off, not there, or not a card they were made for.
fn pack() -> Option<&'static Pack> {
    static PACK: OnceLock<Option<Pack>> = OnceLock::new();
    PACK.get_or_init(|| {
        let asked = asked(std::env::var_os("PROSECCO_EVEN_BETTER").as_deref());
        if asked == 0 {
            return None;
        }
        if !fits_host() {
            tracing::warn!("rewritten shaders: made for NVIDIA cards on Windows, left out here");
            return None;
        }
        let dir = std::env::current_exe().ok()?.with_file_name("even-better");
        #[cfg(test)]
        let dir = std::env::var_os("LARP_TEST_EVEN_BETTER").map_or(dir, PathBuf::from);
        match read(&dir, asked) {
            Ok(pack) => {
                tracing::info!(
                    singles = pack.singles.len(), pairs = pack.pairs.len(), "rewritten shaders: LARP Even Better's are in use"
                );
                Some(pack)
            }
            Err(why) => {
                tracing::warn!(dir = %dir.display(), %why, "rewritten shaders: not used");
                None
            }
        }
    })
    .as_ref()
}

/// They hold the view heap's constants and the wave size of such a host.
fn fits_host() -> bool {
    use larp_shader::emit;
    // (sets the two limits)
    crate::descriptor::host::probe_view_limit();
    // (some of them trace rays, which a card without ray queries cannot: `emit::sites::missed`)
    emit::host_nvidia()
        && !emit::sites::missed()
        && !crate::host::on_wine()
        && emit::host_max_wave() == 32
        && emit::view_heap_limit() == 999_999
        && emit::heap_view_slot() == 606_783
}

fn stage_of(short: &str) -> Option<(&'static str, HwStage)> {
    Some(match short {
        "cs" => ("compute", HwStage::Cs),
        "ps" => ("pixel", HwStage::Ps),
        "ms" => ("mesh", HwStage::Ms),
        _ => return None,
    })
}

fn short_of(stage: &str) -> Option<&'static str> {
    Some(match stage {
        "compute" => "cs",
        "pixel" => "ps",
        "mesh" => "ms",
        _ => return None,
    })
}

fn hash_of(name: &str) -> Option<u64> {
    (name.len() == 16).then(|| u64::from_str_radix(name, 16).ok()).flatten()
}

fn read(dir: &Path, asked: u8) -> Result<Pack, String> {
    let text = std::fs::read_to_string(dir.join("interfaces.txt")).map_err(|e| format!("interfaces.txt: {e}"))?;
    let interfaces = interfaces(&text)?;
    let mut identity = blake3::Hasher::new();
    // An old list may have been built using incompatible dispatch or view contracts.
    // Only the experimental list has this identity. Normal translated shaders keep theirs.
    identity.update(b"prosecco-622-checked-compute-v1");
    identity.update(&[asked]);
    identity.update(text.as_bytes());
    let mut names = Vec::new();
    for (folder, bit) in [("swap", SINGLES), ("pairs", PAIRS)] {
        if asked & bit == 0 {
            continue;
        }
        // (a folder taken away switches its programs off)
        let files = match std::fs::read_dir(dir.join(folder)) {
            Ok(files) => files,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{folder}: {e}")),
        };
        for file in files {
            let file = file.map_err(|e| format!("{folder}: {e}"))?;
            let len = file.metadata().map_err(|e| format!("{folder}: {e}"))?.len();
            if let Some(name) = file.file_name().to_str().and_then(|n| n.strip_suffix(".to")) {
                names.push((folder, name.to_owned(), len));
            }
        }
    }
    names.sort_unstable();
    let (mut singles, mut parts) = (HashSet::new(), HashMap::<(u64, u64), u8>::new());
    for (folder, name, len) in &names {
        identity.update(format!("{folder}/{name} {len}\n").as_bytes());
        // (a third part is another kind of program, `quad`)
        let Some((name, (stage, _))) = name.split_once('.').and_then(|(name, stage)| Some((name, stage_of(stage)?))) else {
            continue;
        };
        let known = |hash: u64, stage| !OURS.contains(&hash) && interfaces.contains_key(&(hash, stage));
        match name.split_once('+') {
            None => {
                if let Some(hash) = hash_of(name).filter(|&h| known(h, stage)) {
                    singles.insert((hash, stage));
                }
            }
            Some((mesh, pixel)) => {
                if let (Some(ms), Some(ps)) = (hash_of(mesh), hash_of(pixel))
                    && known(ms, "mesh")
                    && known(ps, "pixel")
                {
                    *parts.entry((ms, ps)).or_default() |= if stage == "mesh" { 1 } else { 2 };
                }
            }
        }
    }
    let pairs = parts.into_iter().filter(|(_, both)| *both == 3).map(|(pair, _)| pair).collect();
    Ok(Pack { dir: dir.to_owned(), asked, interfaces, singles, pairs, identity: *identity.finalize().as_bytes() })
}

/// What the pipelines made in this run depend on, for the list of those to
/// make at a start (`crate::shader_replace::identity`). None: no such programs.
pub(crate) fn identity() -> Option<[u8; 32]> {
    pack().map(|p| p.identity)
}

/// The programs `interfaces.txt` describes. One it says anything unknown of is
/// left out, a line that cannot be read refuses the file.
fn interfaces(text: &str) -> Result<HashMap<Name, Interface>, String> {
    let mut all = HashMap::new();
    let mut lines = text.lines().enumerate().filter(|(_, l)| !l.is_empty() && !l.starts_with('#'));
    while let Some((at, line)) = lines.next() {
        let bad = |at: usize| format!("interfaces.txt: line {}", at + 1);
        let (hash, (stage, kind)) = line
            .strip_prefix("program ")
            .and_then(|name| name.split_once('.'))
            .and_then(|(hash, stage)| Some((hash_of(hash)?, stage_of(stage)?)))
            .ok_or_else(|| bad(at))?;
        let mut body = Vec::new();
        loop {
            let (at, line) = lines.next().ok_or_else(|| bad(at))?;
            if line == "end" {
                break;
            }
            let mut words = line.split_ascii_whitespace();
            let key = words.next().ok_or_else(|| bad(at))?;
            let numbers = words.map(str::parse).collect::<Result<Vec<u32>, _>>().map_err(|_| bad(at))?;
            body.push((key, numbers));
        }
        if let Some(interface) = interface(kind, &body) {
            all.insert((hash, stage), interface);
        }
    }
    Ok(all)
}

/// None: it binds something the host side here does not know.
fn interface(stage: HwStage, body: &[(&str, Vec<u32>)]) -> Option<Interface> {
    use larp_shader::emit::{USER_GROUP_BASE, USER_MEMORY_BASE, USER_VIEW_ADDRESS, USER_VIEW_BIAS, USER_ZERO, sites};
    // The other project's kinds of user data: the rows a promoted buffer begins
    // behind a 256-byte line, which ours never does (`State::promoted_cbv_gpu_tracked`).
    const DELTAS: [u32; 2] = [0x10b, 0x10c];
    let byte = |n: u32| u8::try_from(n).ok();
    let mut host = HostShader {
        stage,
        dxil: Vec::new(),
        user_data: Vec::new(),
        samplers: Vec::new(),
        static_samplers: Vec::new(),
        root_cbvs: Vec::new(),
        root_srvs: Vec::new(),
        root_uavs: Vec::new(),
        root_indexed_views: Vec::new(),
        half_views: Vec::new(),
        half_accesses: 0,
        lds_meetings: [0; 2],
        constant_reads: Vec::new(),
        slot_views: Vec::new(),
        promoted_cbvs: Vec::new(),
        promoted_srvs: Vec::new(),
        promoted_table_srvs: Vec::new(),
        promoted_bundle: 0,
        promoted_samplers: Vec::new(),
        promoted_table_uavs: Vec::new(),
        raw_uav_shift_base: 0,
        packed_shifts: true,
    };
    let mut foreign = Foreign::default();
    for (key, n) in body {
        match (*key, n.as_slice()) {
            ("user", &[index, slot, root, dword]) => {
                let root = match root {
                    0 => RootType::Constants,
                    1 => RootType::Descriptor,
                    3 => RootType::Table,
                    n if DELTAS.contains(&n) => RootType::Other(USER_ZERO),
                    USER_MEMORY_BASE | USER_VIEW_ADDRESS | USER_VIEW_BIAS | USER_GROUP_BASE | USER_ZERO => RootType::Other(root),
                    n if (sites::USER_RTAS..sites::USER_RTAS + u32::from(sites::RTAS_VIEWS)).contains(&n) => RootType::Other(n),
                    _ => return None,
                };
                host.user_data.push(UserData { index, slot: byte(slot)?, root, dword });
            }
            ("sampler", &[register, filter, u, v, w, bias, max_anisotropy, comparison, border, min, max]) => {
                // The host counts them from s0 on.
                if register as usize != host.static_samplers.len() {
                    return None;
                }
                host.static_samplers.push(StaticSampler {
                    filter,
                    address: [u, v, w],
                    mip_lod_bias: f32::from_bits(bias),
                    max_anisotropy,
                    comparison,
                    border,
                    min_lod: f32::from_bits(min),
                    max_lod: f32::from_bits(max),
                });
            }
            ("cbv", &[slot]) => host.root_cbvs.push(byte(slot).filter(|s| *s < PROMOTED_CBV_BASE)?),
            ("srv", &[slot]) => host.root_srvs.push(byte(slot)?),
            ("uav", &[slot]) => host.root_uavs.push(byte(slot)?),
            ("indexed", &[table_slot, constant_slot, constant_dword, byte_offset, shift]) => {
                host.root_indexed_views.push(RootIndexedView {
                    table_slot: byte(table_slot)?,
                    constant_slot: byte(constant_slot)?,
                    constant_dword,
                    byte_offset,
                    shift: byte(shift)?,
                });
            }
            ("half", &[slot, dword]) => host.half_views.push((byte(slot)?, dword)),
            ("constant", &[slot, dword, end, computed]) => host.constant_reads.push((byte(slot)?, dword, end, computed)),
            ("slot", &[slot, entry]) => host.slot_views.push((byte(slot)?, entry)),
            ("flat", &[slot, entries]) => foreign.flat.push((byte(slot)?, entries.max(1))),
            ("promo", &[register, slot, entry, bytes, _]) => {
                let register = PROMOTED_CBV_BASE + byte(register).filter(|r| *r < 64)?;
                let bytes = Some(bytes).filter(|b| (1..=MOST_BYTES).contains(b))?;
                foreign.constants.push((byte(slot)?, entry, bytes));
                host.root_cbvs.push(register);
                host.promoted_cbvs.push((register, byte(slot)?, entry));
            }
            ("view", &[register, slot, entry, uav, shape, component, _]) => {
                // DXIL's resource kinds; the bit says integers, for the view of nothing.
                let shape = byte(shape).filter(|s| matches!(s, 1 | 2 | 4..=7 | 9..=11))?;
                let integer = if matches!(component, 4 | 5) { 0x80 } else { 0 };
                let view = (byte(register)?, byte(slot)?, entry, shape | integer);
                if uav == 1 { &mut host.promoted_table_uavs } else { &mut host.promoted_table_srvs }.push(view);
            }
            _ => return None,
        }
    }
    host.promoted_table_srvs.sort_unstable();
    host.promoted_table_uavs.sort_unstable();
    // One root table for all of them, as in the other project.
    host.promoted_bundle = match host.promoted_table_srvs.len() {
        0 | 1 => 0,
        n => byte(n as u32)?,
    };
    Some(Interface { host, foreign })
}

/// This pack was made for a different dispatcher. Three kernels fold two guest
/// groups into one DXIL group with a fixed extent of 450 or 1024 groups. Reusing
/// them for arbitrary direct *or indirect* dispatches would execute extra work.
/// The fourth uses the same slot as both raw memory and promoted constants.
/// With a raw descriptor our original supplies zero constants, the rewrite does not.
/// Select the original before building the pipeline, never after dispatch.
pub(crate) fn incompatible_compute(hash: u64) -> bool {
    matches!(hash, 0x51b2_cf55_e244_b3f5 | 0xb2ef_a9e5_3e9a_a087 | 0xd3c3_3084_7c59_7f3c | 0x9d1d_228b_02e5_6a96)
}

#[cfg(test)]
thread_local! {
    static DIAGNOSTIC: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Compare the original candidate on synthetic buffers only. This hook does not
/// exist in a release build. Selection is checked independently, before this call.
#[cfg(test)]
pub(crate) fn inspect_raw<T>(hash: u64, f: impl FnOnce() -> T) -> T {
    struct Reset(Option<u64>);
    impl Drop for Reset {
        fn drop(&mut self) { DIAGNOSTIC.set(self.0); }
    }
    let _reset = Reset(DIAGNOSTIC.replace(Some(hash)));
    f()
}

/// The programs that take the place of the translations of a pipeline's
/// `stages` (the first a mesh, vertex or compute program, the second a pixel
/// program), None at those that keep theirs. Empty: none does.
pub(crate) fn of(stages: &[&Shader]) -> Vec<Option<&'static Translated>> {
    let Some(pack) = pack() else { return Vec::new() };
    let named = |s: &Shader| hash_of(&s.hash);
    if pack.asked & PAIRS != 0
        && let &[ms, ps] = stages
        && ms.stage == "mesh"
        && ps.stage == "pixel"
        && let (Some(m), Some(p)) = (named(ms), named(ps))
        && pack.pairs.contains(&(m, p))
    {
        let stem = format!("{}+{}", ms.hash, ps.hash);
        if let (Some(mesh), Some(pixel)) = (made(pack, ms, "pairs", &stem, false), made(pack, ps, "pairs", &stem, false)) {
            return vec![Some(mesh), Some(pixel)];
        }
    }
    if pack.asked & SINGLES == 0 {
        return Vec::new();
    }
    let graphics = stages.first().is_some_and(|s| s.stage != "compute");
    let chosen: Vec<_> = stages
        .iter()
        .map(|&s| {
            let name = (named(s)?, STAGES.into_iter().find(|n| *n == s.stage)?);
            if name.1 == "compute" && incompatible_compute(name.0) {
                #[cfg(test)]
                let inspect = DIAGNOSTIC.get() == Some(name.0);
                #[cfg(not(test))]
                let inspect = false;
                if !inspect {
                    return None;
                }
            }
            pack.singles.contains(&name).then(|| made(pack, s, "swap", &s.hash, graphics)).flatten()
        })
        .collect();
    if chosen.iter().any(Option::is_some) { chosen } else { Vec::new() }
}

const STAGES: [&str; 3] = ["compute", "pixel", "mesh"];

/// The program of file `<folder>/<stem>.<stage>.to` for `shader`, made at its
/// first use and kept for the run. With `joined` it stands beside a
/// translation of ours, so what the two hand each other must be the same.
fn made(pack: &'static Pack, shader: &Shader, folder: &str, stem: &str, joined: bool) -> Option<&'static Translated> {
    static MADE: Mutex<Option<HashMap<String, Option<&'static Translated>>>> = Mutex::new(None);
    let name = format!("{folder}/{stem}.{}.to", short_of(shader.stage)?);
    // (Its own translation first: that takes long, and other threads come for other programs.)
    let own = shader.translated()?;
    let ours = joined.then(|| shader.dxil_bytes(false, false)).flatten();
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    *made.get_or_insert_with(HashMap::new).entry(name).or_insert_with_key(|name| {
        let result = load(pack, shader, own, name, joined.then_some(ours.as_deref()));
        match result {
            Ok(t) => Some(Box::leak(Box::new(t))),
            Err(why) => {
                tracing::info!(name, why, "rewritten shaders: one left out");
                #[cfg(test)]
                LEFT_OUT.lock().unwrap().push(format!("{name}: {why}"));
                None
            }
        }
    })
}

/// What was left out or refused, for the check on a card.
#[cfg(test)]
pub(crate) static LEFT_OUT: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The programs in use, by console hash and stage, and the pairs.
#[cfg(test)]
pub(crate) fn in_use() -> Option<(Vec<Name>, Vec<(u64, u64)>)> {
    pack().map(|p| (p.singles.iter().copied().collect(), p.pairs.iter().copied().collect()))
}

fn load(
    pack: &Pack,
    shader: &Shader,
    own: &Translated,
    name: &str,
    joined: Option<Option<&[u8]>>,
) -> Result<Translated, &'static str> {
    if own.replaced {
        return Err("Prosecco has one of its own");
    }
    if crate::shader_cache::postfx_strips(&shader.container).any() {
        return Err("a screen effect that is switched off is left out of it");
    }
    let key = (hash_of(&shader.hash).ok_or("a name")?, own_stage(shader.stage).ok_or("a stage")?);
    let interface = pack.interfaces.get(&key).ok_or("nothing says what it reads")?;
    let code = std::fs::read(pack.dir.join(name)).map_err(|_| "its file cannot be read")?;
    if Container::parse(&code).is_err() {
        return Err("its file is damaged");
    }
    if let Some(ours) = joined
        && !same_signatures(ours.ok_or("no translation to hold it against")?, &code)
    {
        return Err("it hands other values on than our translation does");
    }
    let mut host = interface.host.clone();
    host.dxil = code;
    Ok(own.stand_in(host, interface.foreign.clone()))
}

fn own_stage(stage: &str) -> Option<&'static str> {
    STAGES.into_iter().find(|n| *n == stage)
}

/// Whether two programs take and give the very same values.
fn same_signatures(a: &[u8], b: &[u8]) -> bool {
    let (Ok(a), Ok(b)) = (Container::parse(a), Container::parse(b)) else { return false };
    [FourCC::ISG1, FourCC::OSG1, FourCC::PSG1]
        .into_iter()
        .all(|part| a.part(part).map(|p| p.data) == b.part(part).map(|p| p.data))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "# made by a tool\n\
        program 00000000000000aa.cs\n\
        user 0 4 3 0\nuser 1 0 267 0\nuser 2 0 266 0\n\
        sampler 0 21 1 1 1 0 1 1 0 0 2139095039\n\
        cbv 3\nsrv 252\nslot 4 7\nflat 4 9\nflat 5 0\npromo 1 4 2 64 1\n\
        view 0 4 7 0 2 9 4\nview 1 4 8 0 11 0 0\nview 0 4 6 1 2 5 1\nend\n\
        program 00000000000000bb.ps\nuser 0 0 269 0\nend\n";

    #[test]
    fn unsafe_compute_contracts_stay_native() {
        for h in [0x51b2_cf55_e244_b3f5, 0xb2ef_a9e5_3e9a_a087, 0xd3c3_3084_7c59_7f3c, 0x9d1d_228b_02e5_6a96] {
            assert!(incompatible_compute(h));
        }
        assert!(!incompatible_compute(0x2809_db6c_31de_483d));
        assert!(!incompatible_compute(0x5ee3_4f7a_7bda_e85b));
    }

    #[test]
    fn the_switch_takes_only_what_it_knows() {
        let read = |v: &str| asked(Some(std::ffi::OsStr::new(v)));
        assert_eq!(asked(None), 0);
        assert_eq!(["0", "1", " 2 ", "3", "4", "on", ""].map(read), [0, 1, 2, 3, 0, 0, 0]);
    }

    #[test]
    fn an_interface_is_read_in_our_terms() {
        let all = interfaces(TEXT).unwrap();
        assert!(!all.contains_key(&(0xbb, "pixel")), "packed groups change what is dispatched");
        let i = &all[&(0xaa, "compute")];
        let kinds: Vec<_> = i.host.user_data.iter().map(|u| u.root).collect();
        let zero = RootType::Other(larp_shader::emit::USER_ZERO);
        assert_eq!(kinds, [RootType::Table, zero, zero]);
        assert_eq!(i.host.root_cbvs, [3, PROMOTED_CBV_BASE + 1]);
        assert_eq!(i.host.promoted_cbvs, [(PROMOTED_CBV_BASE + 1, 4, 2)]);
        assert_eq!(i.host.promoted_table_srvs, [(0, 4, 7, 2), (1, 4, 8, 11)]);
        assert_eq!(i.host.bundle_range(), Some((0, 2)));
        assert_eq!(i.host.promoted_table_uavs, [(0, 4, 6, 0x82)]);
        assert_eq!(i.host.static_samplers[0].max_lod, f32::MAX);
        assert_eq!(i.foreign.flat, [(4, 9), (5, 1)]);
        assert_eq!(i.foreign.constants, [(4, 2, 64)]);
        // (found wherever the stage binds it; all of a buffer where nothing says how much)
        assert_eq!([i.foreign.reach(0, 4, 2), i.foreign.reach(3, 4, 2), i.foreign.reach(0, 4, 3)], [64, 64, 0x1_0000]);
        assert!(i.host.packed_shifts);
    }

    #[test]
    fn a_program_that_reads_more_than_a_constant_buffer_is_left_out() {
        for bytes in ["0", "65537"] {
            let text = format!("program 00000000000000aa.cs\npromo 0 4 2 {bytes} 1\nend\n");
            assert!(interfaces(&text).unwrap().is_empty(), "{bytes}");
        }
    }

    #[test]
    fn a_damaged_list_is_refused_whole() {
        for bad in ["program 0.cs\nend\n", "program 00000000000000aa.cs\nuser x\nend\n", "program 00000000000000aa.cs\nsrv 1\n", "srv 1\n"] {
            assert!(interfaces(bad).is_err(), "{bad:?}");
        }
        assert!(interfaces("").unwrap().is_empty());
        // Samplers with a gap cannot be placed.
        let gap = "program 00000000000000aa.cs\nsampler 1 21 1 1 1 0 1 1 0 0 0\nend\n";
        assert!(interfaces(gap).unwrap().is_empty());
    }

    #[test]
    fn the_folder_gives_whole_pairs_and_known_singles_only() {
        let dir = std::env::temp_dir().join(format!("prosecco-even-better-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let text = "program 00000000000000aa.cs\nend\nprogram 00000000000000aa.ps\nend\nprogram 00000000000000cc.ms\nend\n\
                    program 9a33a94e28209a2f.cs\nend\n";
        for folder in ["swap", "pairs"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        std::fs::write(dir.join("interfaces.txt"), text).unwrap();
        let (cc, aa, dd) = ("00000000000000cc", "00000000000000aa", "00000000000000dd");
        for file in [
            format!("swap/{aa}.cs.to"), format!("swap/{dd}.cs.to"), "swap/9a33a94e28209a2f.cs.to".to_owned(),
            format!("pairs/{cc}+{aa}.ms.to"), format!("pairs/{cc}+{aa}.ps.to"), format!("pairs/{cc}+{dd}.ms.to"),
            format!("pairs/{cc}+{aa}.quad.ms.to"),
        ] {
            std::fs::write(dir.join(file), b"x").unwrap();
        }
        let both = read(&dir, 3).unwrap();
        assert_eq!(both.singles, HashSet::from([(0xaa, "compute")]));
        assert_eq!(both.pairs, HashSet::from([(0xcc, 0xaa)]));
        let singles = read(&dir, 1).unwrap();
        assert!(singles.pairs.is_empty());
        assert_ne!(singles.identity, both.identity);
        assert_eq!(read(&dir, 3).unwrap().identity, both.identity);
        std::fs::remove_dir_all(dir.join("pairs")).unwrap();
        let rest = read(&dir, 3).unwrap();
        assert!(rest.pairs.is_empty() && rest.singles == both.singles && rest.identity != both.identity);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(read(&dir, 3).is_err());
    }
}
