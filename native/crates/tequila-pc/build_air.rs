// Compile after checking which classes actually have a local replacement.
// Also keep a reference binary. Only a byte-identical input can be substituted.
use std::{env, fs, path::PathBuf, process::Command, fmt::Write};

pub fn compile() {
    let root = PathBuf::from("../../../shaders/native-base");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let dxc = env::var_os("DXC").unwrap_or_else(|| "dxc".into());
    println!("cargo:rerun-if-env-changed=DXC");
    println!("cargo:rerun-if-changed=build_air.rs");
    println!("cargo:rerun-if-changed={}",root.display());
    let mut programs = Vec::new();
    for entry in fs::read_dir(&root).unwrap().flatten() {
        let path = entry.path();
        let name = path.file_name().unwrap().to_string_lossy();
        let Some(hash) = name.strip_suffix(".compute.hlsl") else { continue };
        if fs::read_to_string(&path).unwrap().lines().any(|s| s.starts_with("#define GATHER_CLASS ")) {
            assert_eq!(hash.len(),16);
            programs.push((hash.to_owned(),path));
        }
    }
    programs.sort();
    assert_eq!(programs.len(), 27);
    let mut table = String::from("pub(super) static AIR: &[(u64,&[u8],&[u8])] = &[\n");
    for (hash,path) in programs {
        let mut files = Vec::new();
        for variant in ["base","air"] {
            let file = out.join(format!("{hash}.{variant}.dxil"));
            let mut c = Command::new(&dxc);
            c.args(["-nologo","-T","cs_6_6","-E","main","-HV","2021","-O3","-Qstrip_reflect","-D","LARP_SUN_BLOCK=1"]);
            if variant == "air" { c.args(["-D","PROSECCO_AIR_709=1"]); }
            let result = c.arg("-I").arg(&root).arg(&path).arg("-Fo").arg(&file).output().expect("DXC for atmosphere");
            assert!(result.status.success(), "{hash}: {}",String::from_utf8_lossy(&result.stderr));
            files.push(file);
        }
        assert_ne!(fs::read(&files[0]).unwrap(), fs::read(&files[1]).unwrap(), "inactive air shader {hash}");
        writeln!(table,"(0x{hash}, include_bytes!({:?}), include_bytes!({:?})),",files[0],files[1]).unwrap();
    }
    table.push_str("];\n");
    fs::write(out.join("air709.rs"),table).unwrap();
}
