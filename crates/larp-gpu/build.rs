//! Compiles D3D12 Memory Allocator and the layer's two C functions over it (`d3d12ma/`), for
//! `src/texheap.rs`. Only a Windows target has D3D12.

fn main() {
    println!("cargo:rerun-if-changed=d3d12ma");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    host_passes();
    println!("cargo:rustc-check-cfg=cfg(prosecco_probe)");
    println!("cargo:rerun-if-env-changed=PROSECCO_INTEL_LIB");
    if let Some(dir) = std::env::var_os("PROSECCO_INTEL_LIB") {
        let dir = std::path::PathBuf::from(dir);
        let lib = dir.join("prosecco_tsnc.lib");
        assert!(dir.is_absolute() && lib.is_file(), "Missing Prosecco Intel library");
        println!("cargo:rerun-if-changed={}", lib.display());
        println!("cargo:rustc-link-search=native={}", dir.display());
        println!("cargo:rustc-link-lib=static=prosecco_tsnc");
        for dep in ["d3d12", "dxgi", "dxguid", "bcrypt"] {
            println!("cargo:rustc-link-lib={dep}");
        }
        println!("cargo:rustc-cfg=prosecco_probe");
    }
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        // Avoid MSVC 17.10+ constexpr std::mutex ABI break (0xc0000005 in MSVCP140.dll!_Mtx_lock
        // on machines with Visual C++ Redistributable < 14.40).
        .define("_DISABLE_CONSTEXPR_MUTEX_CONSTRUCTOR", None)
        .include("d3d12ma")
        .file("d3d12ma/D3D12MemAlloc.cpp")
        .file("d3d12ma/shim.cpp")
        .warnings(false);
    // The shim catches what its counts throw (`d3d12ma/shim.cpp`); without
    // `/EHsc` MSVC catches it but runs no destructor on the way, so a lock
    // taken by a guard stays taken. GCC and Clang unwind by default.
    // (LarpCity PR #5691.)
    if build.get_compiler().is_like_msvc() {
        build.flag("/EHsc");
    }
    build.compile("larp_d3d12ma");
    // Keep MSVC's SEH in plain C, separate from the C++ shim's /EHsc.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        && std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64")
    {
        cc::Build::new().file("d3d12ma/seh_guard.c").compile("larp_seh_guard");
    }
    // MinGW needs libuuid.a for D3D12MA's IID_IUnknown (PR #356).
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        println!("cargo:rustc-link-lib=uuid");
    }
}

// Exact runtime text and root signatures are the lookup keys. Never reuse a
// standalone shader compiled with different descriptor counts or defines.
fn host_passes() {
    use std::{env, fs, path::PathBuf, process::Command};
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let dxc = env::var_os("DXC").unwrap_or_else(|| "dxc".into());
    println!("cargo:rerun-if-env-changed=DXC");
    println!("cargo:rerun-if-changed=src/pipeline/raw_reflection");
    println!("cargo:rerun-if-changed=src/dlss/nr/shader.hlsl");
    let compile = |name:&str, text:&str| {
        let src=out.join(format!("{name}.hlsl"));
        let dst=out.join(format!("{name}.dxil"));
        fs::write(&src,text).unwrap();
        let result=Command::new(&dxc).args(["-T","cs_6_0","-E","main","-HV","2016","-O3","-Fo"])
            .arg(&dst).arg(&src).output().expect("DXC required for Windows host passes");
        assert!(result.status.success(),"{name}: {}",String::from_utf8_lossy(&result.stderr));
        let code=fs::read(dst).unwrap();
        assert!(code.starts_with(b"DXBC") && code.windows(4).any(|x|x==b"DXIL"));
    };
    compile_post_process(&out, &compile);
    compile("nr",&fs::read_to_string("src/dlss/nr/shader.hlsl").unwrap());
    let read=|name:&str| fs::read_to_string(format!("src/pipeline/raw_reflection/{name}")).unwrap();
    let packing=read("packing.hlsli");
    let surface=read("surface.hlsli");
    let mut table=String::from("&[\n");
    for (i,(name,words,srvs,uavs,defs,inc)) in [
        ("energy",12,6,2,"",packing.as_str()),
        ("energy",12,6,3,"#define RR_COUNT_WORDS 1\n",&packing),
        ("energy",12,6,2,"#define RR_BLEND_UNIT 1\n",&packing),
        ("energy",12,6,3,"#define RR_BLEND_UNIT 1\n#define RR_COUNT_WORDS 1\n",&packing),
        ("layers",4,2,2,"",&packing),
        ("distance",20,6,2,"",""),
        ("water",18,6,3,"",&surface),
        ("glass",20,4,4,"",&surface),
        ("glass",20,4,5,"#define GLASS_ALBEDO\n",&surface),
        ("specular_motion",40,5,1,"","#define finite(x) ((asuint(x) & 0x7f800000u) != 0x7f800000u)"),
    ].into_iter().enumerate() {
        let uav=if uavs==1 {"UAV(u0)".into()} else {format!("UAV(u0, numDescriptors={uavs})")};
        let root=format!("RootConstants(num32BitConstants={words}, b0), DescriptorTable(SRV(t0, numDescriptors={srvs}), {uav})");
        let hlsl=read(&format!("{name}.hlsl"));
        let body=hlsl.split_once("// LMB body").unwrap().1;
        let text=format!("#define RS \"{root}\"\n{defs}{inc}\n{body}");
        compile(&format!("beer{i}"), &text);
        table.push_str(&format!("(include_str!(\"beer{i}.hlsl\"),include_bytes!(\"beer{i}.dxil\") as &[u8]),\n"));
    }
    table.push(']');
    fs::write(out.join("beer_table.rs"),table).unwrap();
}

// Resolve all runtime choices at build time. Keep input tables for the tests
// only, so neither source generation nor the legacy compiler is on this path.
fn compile_post_process(out: &std::path::Path, compile: &impl Fn(&str, &str)) {
    use std::fs;
    for file in ["src/rr/convert.hlsl", "src/sharpen.hlsl", "src/plain_upscale.hlsl", "src/nis/NIS_Main.hlsl", "src/nis/NIS_Scaler.h"] {
        println!("cargo:rerun-if-changed={file}");
    }
    compile("plain_upscale", include_str!("src/plain_upscale.hlsl"));
    let conversion = include_str!("src/rr/convert.hlsl");
    let sharpen = include_str!("src/sharpen.hlsl");
    let nis = include_str!("src/nis/NIS_Main.hlsl").replacen(
        "#include \"NIS_Scaler.h\"", include_str!("src/nis/NIS_Scaler.h"), 1,
    );
    let mut rr = String::from("match key {\n");
    for oct in [false, true] {
        for channel in [0, 3] {
            for gloss in [false, true] {
                for spec in 0..3 {
                    let name = format!("rr{}{}{}{}", oct as u8, channel, gloss as u8, spec);
                    let source = format!(
                        "#define OCT24 {}\n#define ROUGH_CHANNEL {channel}\n#define GLOSS {}\n#define SPECULAR {spec}\n#define UNWRITTEN 0.5\n{conversion}",
                        oct as u8, gloss as u8,
                    );
                    compile(&name, &source);
                    rr.push_str(&format!("({oct}, {channel}, {gloss}, {spec}) => Some(include_bytes!(\"{name}.dxil\") as &[u8]),\n"));
                }
            }
        }
    }
    rr.push_str("_ => None,\n}");
    let mut sharp = String::from("match key {\n");
    for (mode, hdr, tile) in [
        ("Rcas", true, true), ("Rcas", false, false), ("Rcas", true, false),
        ("Cas", false, false), ("Cas", true, false), ("Nis", false, false), ("Nis", true, false),
    ] {
        let name = format!("post{mode}{}{}", hdr as u8, tile as u8);
        let source = if mode == "Nis" {
            format!("#define NIS_SCALER 0\n#define NIS_VIEWPORT_SUPPORT 1\n#define NIS_HDR_MODE {}\n#define NIS_CLAMP_OUTPUT {}\n#define NIS_BLOCK_WIDTH 32\n#define NIS_BLOCK_HEIGHT 32\n#define NIS_THREAD_GROUP_SIZE 128\n{nis}", hdr as u8, (!hdr) as u8)
        } else {
            format!("#define SHARPEN_HDR {}\n#define SHARPEN_CAS {}\n#define SHARPEN_RCAS_TILE {}\n{sharpen}", hdr as u8, (mode == "Cas") as u8, tile as u8)
        };
        compile(&name, &source);
        let selector = if tile { "true" } else { "_" };
        sharp.push_str(&format!("(Mode::{mode}, {hdr}, {selector}) => include_bytes!(\"{name}.dxil\") as &[u8],\n"));
    }
    sharp.push('}');
    for (name, table) in [("conversion", rr), ("sharpening", sharp)] {
        let inputs = table.replace("include_bytes!", "include_str!").replace(".dxil", ".hlsl").replace(" as &[u8]", "");
        fs::write(out.join(format!("{name}.rs")), table).unwrap();
        fs::write(out.join(format!("{name}_input.rs")), inputs).unwrap();
    }
}
