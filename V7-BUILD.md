# Building Prosecco V7

I use a Windows x64 MSVC developer shell with Rust, DXC, Node, pnpm, Python 3 and Git. Extract the matching source ZIP into a new folder, keep the original ZIP one directory above it, and run these PowerShell commands from the source root. Use the base commit recorded in SOURCE.txt and a fresh build ID. The V7 updater uses version 7.0.18. For a modified source tree, create your own matching source archive and commit record.

I include a compressed, portable list of 103,518 pipeline descriptions, including 2,682 compute entries. These describe what the game should prepare before play. Each player supplies their own game files and generates the shaders and driver cache locally. The preparation script validates the list structure, size and SHA-256 digest. Keep TEQUILA_NATIVE_LIST set through the host build.

~~~powershell
$ErrorActionPreference = 'Stop'
$base = (Select-String -LiteralPath SOURCE.txt -Pattern '^Commit ([0-9a-f]{40})$').Matches[0].Groups[1].Value
$env:TEQUILA_BUILD_ID = $base.Substring(0,12) + '-' + [DateTime]::UtcNow.ToString('yyyyMMddHHmmss')
$env:LARP_OPUS_SRC = '../../third-party/opus-1.5.2'
python scripts/prepare-v7-catalog.py ../v7-starter.bin
if ($LASTEXITCODE) { throw 'Invalid pipeline list' }
$env:TEQUILA_NATIVE_LIST = (Resolve-Path ../v7-starter.bin).Path
$env:TEQUILA_NATIVE_DIR = Join-Path $PWD 'native/target/x86_64-pc-windows-msvc/release'
$env:CARGO_TARGET_DIR = Join-Path $PWD 'native/target'
$env:CARGO_ENCODED_RUSTFLAGS = @('-C','target-cpu=x86-64-v3',"--remap-path-prefix=$env:USERPROFILE=C:\Build","--remap-path-prefix=$PWD=C:\Prosecco",'-C','link-arg=/PDBALTPATH:prosecco-native.pdb') -join [char]31
Push-Location native
try {
    cargo build --locked --release --target x86_64-pc-windows-msvc -p tequila-game --lib
    if ($LASTEXITCODE) { throw 'Native library failed' }
    cargo build --locked --release --target x86_64-pc-windows-msvc -p tequila-game --bin tequila-native
    if ($LASTEXITCODE) { throw 'Native helper failed' }
} finally {
    Pop-Location
    Remove-Item Env:CARGO_TARGET_DIR,Env:CARGO_ENCODED_RUSTFLAGS -ErrorAction SilentlyContinue
}
./scripts/build-release.ps1 -OldShaderTable -Source ../Prosecco-V7-source.zip
~~~

The optional -LocalUI switch uses existing launcher dependencies installed from the frozen lock file. The engine embeds both Native components and their BLAKE3 digests. I use -OldShaderTable to separate the historical translation key check from Native shader preparation. Verify the embedded payloads, source identity and ZIP contents before testing.

The standalone sun-shaft reference shader in crates/larp-gpu/src/shafts_v7 is excluded from gameplay. See its README for the inputs still required.

## Optional NRD adapter for V7

I built the extension independently from the base package using NVIDIA-RTX/NRD v4.18.0 at 8f12a22fc90e6a3c7f5da4c9c3103633c842963a. Read NVIDIA's SDK terms and the dependencies' notices before building or distributing the optional component. The Prosecco source archive contains the bridge and the two Prosecco conversion shaders. It omits the SDK, its libraries, and the adapter binary.

For a local source build, use an x64 Visual Studio developer prompt with C++17, CMake, Ninja and a Windows SDK with DXC. Create a clean build directory outside the Prosecco sources. Clone https://github.com/NVIDIA-RTX/NRD into its upstream subdirectory and check out the commit above. From the clean directory run native/reblur/build-adapter.cmd from the Prosecco source tree by its full path. The script builds the optional dependency and adapter in the clean directory. It does not install anything. Its DXC path uses Windows SDK 10.0.26100.0.

Check the resulting Prosecco-Reblur.dll SHA-256. The two executable checks in launcher/src-tauri/src/main.rs and native/crates/tequila-pc/src/render/raw/reblur.rs accept only the exact adapter for this build. A locally rebuilt DLL may differ. Review your sources, update both digests to the new lower-case SHA-256 for your own paired build and rebuild the launcher and runtime. Keep the file beside the Native executable in native/. Never disable the checks. Avoid mixing versioned adapters.

If changing the conversion shaders, compile each reblur_input.hlsl and reblur_output.hlsl in native/crates/tequila-pc/shaders using dxc -T cs_6_0 -E main -HV 2021 and the matching .dxil output. The bridge requires R10G10B10A2 normal packing, linear roughness, three queued frames and the pinned NRD and NRI APIs. I use GPU timing stage 46 for the full pack, denoise and merge pass. Queue intervals include waits and can overlap other work.
