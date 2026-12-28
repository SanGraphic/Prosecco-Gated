//! Reads the title's shader file with LARP Even Better's own translator and writes, for each program its
//! shader pack replaces, what the host must bind for it (numbers only, no shader code).
//!
//!     cargo run --release -p larp-shader --example eb_interfaces -- <shaders.rpf> <eb-shaders> <out.txt>
//!
//! A program is written only if this translation of it is the very code the pack was made from
//! (`originals.txt`: BLAKE3 and length).
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use larp_shader::emit::{self, HostShader};
use larp_shader::{Container, HwStage, RootType};

const STANDARD: &[(&str, &str)] = &[
    ("LARP_X_FINITE", "1"),
    ("LARP_X_PROMO_SRV", "1"),
    ("LARP_X_PROMO_MS", "1"),
    ("LARP_X_CLAMP", "3"),
    ("LARP_X_EXACT", "2"),
    ("LARP_X_EXACT_PS", "2"),
    ("LARP_X_EXACT_ANY", "1"),
    ("LARP_X_PACK", "1"),
    ("LARP_X_LEAN_RAYS", "1"),
    ("LARP_X_RAW_TABLE", "2"),
    ("LARP_X_PS_PULL", "1"),
    ("LARP_X_VRS", "15"),
    ("LARP_X_VRS_MAP", "7"),
    ("LARP_X_VRS_PEAK", "12"),
    ("LARP_X_VRCS", "2"),
];

fn find(data: &[u8], what: &[u8; 4]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut at = 0;
    while at + 4 <= data.len() {
        match data[at..data.len() - 3].iter().position(|b| *b == what[0]) {
            None => break,
            Some(p) => {
                at += p;
                if &data[at..at + 4] == what {
                    out.push(at);
                }
                at += 1;
            }
        }
    }
    out
}

fn unpack(packed: &[u8], size: usize) -> Option<Vec<u8>> {
    let mut state = zlib_rs::Inflate::new(false, 15);
    let mut out = vec![0u8; size + 1];
    let (mut i, mut o) = (0usize, 0usize);
    loop {
        let status = state.decompress(&packed[i..], &mut out[o..], zlib_rs::InflateFlush::NoFlush).ok()?;
        let (ni, no) = (state.total_in() as usize, state.total_out() as usize);
        match status {
            zlib_rs::Status::StreamEnd => {
                out.truncate(no);
                return (no == size).then_some(out);
            }
            zlib_rs::Status::Ok if ni != i || no != o => (i, o) = (ni, no),
            _ => return None,
        }
    }
}

fn root(r: RootType) -> u32 {
    match r {
        RootType::Constants => 0,
        RootType::Descriptor => 1,
        RootType::Table => 3,
        RootType::ImmediateSampler => 4,
        RootType::ResourceHeap => 5,
        RootType::SamplerHeap => 6,
        RootType::Other(n) => n,
    }
}

fn describe(name: &str, s: &HostShader) -> String {
    let mut t = String::new();
    let _ = writeln!(t, "program {name}");
    for u in &s.user_data {
        let _ = writeln!(t, "user {} {} {} {}", u.index, u.slot, root(u.root), u.dword);
    }
    for (register, v) in s.declared_samplers() {
        let _ = writeln!(
            t,
            "sampler {register} {} {} {} {} {} {} {} {} {} {}",
            v.filter, v.address[0], v.address[1], v.address[2], v.mip_lod_bias.to_bits(), v.max_anisotropy, v.comparison,
            v.border, v.min_lod.to_bits(), v.max_lod.to_bits()
        );
    }
    let list = |t: &mut String, key: &str, v: &[u8]| {
        for s in v {
            let _ = writeln!(t, "{key} {s}");
        }
    };
    list(&mut t, "cbv", &s.root_cbvs);
    list(&mut t, "srv", &s.root_srvs);
    list(&mut t, "uav", &s.root_uavs);
    for v in &s.root_indexed_views {
        let _ = writeln!(t, "indexed {} {} {} {} {}", v.table_slot, v.constant_slot, v.constant_dword, v.byte_offset, v.shift);
    }
    for (a, b) in &s.half_views {
        let _ = writeln!(t, "half {a} {b}");
    }
    for (a, b, c, d) in &s.constant_reads {
        let _ = writeln!(t, "constant {a} {b} {c} {d}");
    }
    for (a, b) in &s.slot_views {
        let _ = writeln!(t, "slot {a} {b}");
    }
    for (a, b) in &s.flat_tables {
        let _ = writeln!(t, "flat {a} {b}");
    }
    for c in &s.promo_cbvs {
        let _ = writeln!(t, "promo {} {} {} {} {}", c.reg, c.table_slot, c.entry_idx, c.max_bytes, u8::from(c.exact));
    }
    for v in &s.static_views {
        let _ = writeln!(
            t,
            "view {} {} {} {} {} {} {}",
            v.reg, v.table_slot, v.entry_idx, u8::from(v.uav), v.shape, v.comp_ty, v.comp_count
        );
    }
    let _ = writeln!(t, "end");
    t
}

fn main() {
    // SAFETY: before any thread and any read of the environment. (A value from outside stands.)
    for (k, v) in STANDARD {
        if std::env::var_os(k).is_none() {
            unsafe { std::env::set_var(k, v) };
        }
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [title, pack, out] = &args[..] else { panic!("<shaders.rpf> <eb-shaders> <out.txt>") };
    // As the program sets them for an RTX 40 card on Windows (`larp-gpu`, `host.rs`).
    emit::set_host_max_wave(32);
    emit::set_host_native_16bit(true);
    emit::set_host_nvidia(true);
    emit::set_host_nvidia_windows(true);
    // A view heap of 1,000,000 with 2 + 2^17 + 2^18 slots of the host's own at its end (`descriptor/host.rs`).
    emit::set_view_heap_limit(999_999);
    emit::set_view_title_limit(1_000_000 - (2 + (1 << 17) + (1 << 18)));
    // Both switches of bank 0 are on unless turned off (`pipeline/cs_canon.rs`).
    emit::set_cs_bank0(emit::CsBank0::resolve(true, true));

    // name with stage (`<hash>.cs`) -> what its original must be
    let mut wanted: BTreeMap<String, (String, usize)> = BTreeMap::new();
    let mut clash = 0;
    let mut add = |name: String, hash: &str, bytes: usize| {
        if let Some(was) = wanted.insert(name, (hash.to_owned(), bytes))
            && was != (hash.to_owned(), bytes)
        {
            clash += 1;
        }
    };
    let mut pair_names = BTreeSet::new();
    for folder in ["swap", "pairs"] {
        let text = std::fs::read_to_string(format!("{pack}/{folder}/originals.txt")).expect("originals.txt");
        for l in text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
            let w: Vec<&str> = l.split_whitespace().collect();
            let (hash, bytes, name) = (w[0], w[1].parse().unwrap(), w[2]);
            if name.contains("quad") {
                continue;
            }
            let (stem, stage) = name.rsplit_once('.').unwrap();
            let one = match stem.split_once('+') {
                Some((ms, ps)) => {
                    pair_names.insert(stem.to_owned());
                    if stage == "ms" { ms } else { ps }
                }
                None => stem,
            };
            // (a pair's original may be the code a single one was swapped to)
            if folder == "pairs" && let Ok(to) = std::fs::read(format!("{pack}/swap/{one}.{stage}.to"))
                && blake3::hash(&to).to_hex().as_str() == hash
            {
                continue;
            }
            add(format!("{one}.{stage}"), hash, bytes);
        }
    }
    let hashes: HashSet<&str> = wanted.keys().map(|n| n.split('.').next().unwrap()).collect();
    println!("wanted {} programs, {} pairs, {clash} named twice with other code", wanted.len(), pair_names.len());

    let data = std::fs::read(title).expect("the shader file");
    let mut found: HashMap<String, Vec<u8>> = HashMap::new();
    let mut take = |bytes: &[u8]| {
        let Ok(c) = Container::parse(bytes) else { return };
        let Some(bytes) = bytes.get(..c.size) else { return };
        let hex = blake3::hash(bytes).to_hex();
        if hashes.contains(&hex[..16]) {
            found.entry(hex[..16].to_owned()).or_insert_with(|| bytes.to_vec());
        }
    };
    let word = |at: usize| data.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
    let mut records = 0;
    for at in find(&data, &0x000D_DCE7u32.to_le_bytes()) {
        let Some(n) = at.checked_sub(4).and_then(word) else { continue };
        let Some(size) = word(at + 8) else { continue };
        if word(at + 4) != Some(n) || n < 12 || size > 64 << 20 {
            continue;
        }
        if let Some(bytes) = data.get(at + 12..at + n).and_then(|p| unpack(p, size)) {
            records += 1;
            take(&bytes);
        }
    }
    for at in find(&data, b"DXBC") {
        take(&data[at..]);
    }
    println!("records {records}, wanted containers found {} of {}", found.len(), hashes.len());

    // The program chooses among these by the card, and by what fits a root signature: the code made from
    // is known by its hash, so the first that gives that very code is the one.
    use emit::sites::TrianglePositions::{NvapiOp98, Pool, Sm610};
    let shapes: [(&str, Option<bool>, Option<bool>); 3] =
        [("whole", None, None), ("no promoted constants", None, Some(false)), ("no lists either", Some(false), Some(false))];
    let mut made: BTreeMap<String, String> = BTreeMap::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut others: BTreeMap<String, String> = BTreeMap::new();
    for (rt, positions) in [("nvapi", NvapiOp98), ("pool", Pool), ("sm 6.10", Sm610)] {
        emit::sites::set_host_rt_mode(true, positions, false);
        let jobs: Vec<(&String, &(String, usize))> = wanted.iter().filter(|(name, _)| !made.contains_key(*name)).collect();
        let next = AtomicUsize::new(0);
        let done = Mutex::new((&mut made, &mut counts, &mut others));
        std::thread::scope(|s| {
            for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()).min(8) {
                std::thread::Builder::new()
                    .stack_size(64 << 20)
                    .spawn_scoped(s, || {
                        while let Some((name, (hash, bytes))) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                            let (stem, stage) = name.rsplit_once('.').unwrap();
                            let mut why = Vec::new();
                            let mut hit = None;
                            for (shape, flat, promo) in shapes {
                                let Some(c) = found.get(stem) else {
                                    why.push("not in the shader file".to_owned());
                                    break;
                                };
                                let run = || match promo {
                                    Some(on) => emit::with_promo_cbv_uldc(on, || emit::translate(c)),
                                    None => emit::translate(c),
                                };
                                let t = match flat {
                                    Some(on) => emit::with_flat_table_uldc(on, run),
                                    None => run(),
                                };
                                match t {
                                    Err(_) => why.push("does not translate".to_owned()),
                                    Ok(t) => {
                                        let is = match t.stage {
                                            HwStage::Cs => "cs",
                                            HwStage::Ps => "ps",
                                            HwStage::Ms => "ms",
                                            _ => "vs",
                                        };
                                        if is != stage {
                                            why.push(format!("a {is}"));
                                        } else if t.dxil.len() == *bytes && blake3::hash(&t.dxil).to_hex().as_str() == hash.as_str() {
                                            hit = Some((shape, describe(name, &t)));
                                            break;
                                        } else {
                                            why.push(t.dxil.len().to_string());
                                        }
                                    }
                                }
                            }
                            let mut d = done.lock().unwrap();
                            match hit {
                                Some((shape, text)) => {
                                    d.0.insert((*name).clone(), text);
                                    d.2.remove(*name);
                                    *d.1.entry(format!("the same, {rt}, {shape}")).or_default() += 1;
                                }
                                None => {
                                    let was = d.2.entry((*name).clone()).or_insert_with(|| format!("wanted {bytes}:"));
                                    was.push_str(&format!(" {rt} {}", why.join("/")));
                                }
                            }
                        }
                    })
                    .unwrap();
            }
        });
        println!("{rt}: {} of {} so far", made.len(), wanted.len());
    }
    counts.insert("left out".to_owned(), others.len());
    let mut text = String::from("# What the host binds for each program of LARP Even Better's shader pack (GPL-3.0-or-later).\n");
    for t in made.values() {
        text.push_str(t);
    }
    // What the host has to know how to fill, over all of them.
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    for l in text.lines() {
        let w: Vec<&str> = l.split_whitespace().collect();
        let kind = match w[..] {
            ["user", _, _, root, _] => format!("user {root}"),
            [key @ ("srv" | "uav"), slot] if slot.parse::<u32>().unwrap() > 60 => format!("{key} {slot}"),
            ["view", _, _, _, uav, shape, ty, _] => format!("view {uav} {shape} {ty}"),
            [key @ ("half" | "indexed" | "flat" | "promo"), ..] => key.to_owned(),
            _ => continue,
        };
        *kinds.entry(kind).or_default() += 1;
    }
    println!("{kinds:?}");
    std::fs::write(out, text).expect("the list");
    println!("{counts:?}");
    for (name, why) in others {
        println!("  {name}: {why}");
    }
}
