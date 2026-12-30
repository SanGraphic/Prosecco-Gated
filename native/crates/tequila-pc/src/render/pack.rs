//! `native.pack`: the finished PC programs of the whole game in one file.
//!
//! `LARP_PC_NATIVE_SHADERS=0` disables only the embedded programs. Explicit requests for the title's own programs still apply.
//! `LARP_PC_MESH_2EE0=1` opts back into the embedded `2ee026ab4e20bbd5` mesh override (off by default).
//! `PROSECCO_ROAD_TILES=0` disables the Wave32-safe projected-decal road tile compute override (`0e90505eff274aa4`).
//!
//! The file, all numbers little endian: `HUSTLER2`, the number of programs (u32), nought (u32); for each program 56 bytes, by rising key:
//! hash (u64), stage (u8, the order of [`Stage`]), form (u8), nought (u16), length of the code (u32), place in the file (u64), 24 bytes
//! that mark what it was made from, length of the binding data (u32), nought (u32); then for each its binding data and its code, a DXIL
//! container.
//!
//! It is mapped, not read: 800 MB of which a place of the game needs a few dozen, and the driver takes the code from where it lies.
//! A program's binding data is read when it is first asked for and kept.
//!
//! Of the forms two are of use here. [`USUAL`] is the program as it is. [`JOINED`] is one half of a pair of a mesh and a pixel program
//! whose values between them would not fit a mesh program's output if the mesh program handed on all it can: there the usual mesh program
//! hands on its positions alone (what the depth passes want), and the joined one the values the pixel program reads. A joined program
//! reads the same bindings as its usual form, so the file has none beside it. [`super::joined`] says which are whose.
//! Forms 80 to 95 are whole programs with bindings of their own, for a setting that wants a program otherwise ([`Pack::second`]).
use std::cmp::Ordering;
use std::fs::File;
use std::ops::Deref;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READONLY, PrefetchVirtualMemory, UnmapViewOfFile,
    WIN32_MEMORY_RANGE_ENTRY,
};
use windows::Win32::System::Threading::GetCurrentProcess;

use super::bindings::Bindings;
use super::desc::Stage;
use super::theirs;

const TAG: &[u8; 8] = b"HUSTLER2";
const HEAD: usize = 16;
const ENTRY: usize = 56;
const STAGES: [Stage; 5] = [Stage::Quad, Stage::Vertex, Stage::Pixel, Stage::Compute, Stage::Mesh];

/// A program as it is.
const USUAL: u8 = 0;
/// One half of a mesh and pixel pair joined with each other.
const JOINED: u8 = 2;
/// One half of a mesh and pixel pair that hands its 16-bit values on two to a dword.
const PACKED: u8 = 3;
/// The forms a setting puts in the place of the usual one. `native/docs/MAKING_THE_PACK.md` has which program has which.
const SECOND: std::ops::RangeInclusive<u8> = 80..=95;
/// Hands Ray Reconstruction the reflection rays raw: for Max Ray Tracing.
pub const REFLECTIONS: u8 = 80;
/// BEER Lite's rotating 2/3 opaque mask. Never substitute the full form here.
pub const LITE_CULL: u8 = 86;
/// Hands Ray Reconstruction the shadow rays raw: for `LARP_RAW_SHADOWS`.
pub const RAW_SHADOWS: u8 = 81;
/// The title's own program where the usual form is one of ours.
pub const TITLES: u8 = 82;
/// Ours in the terms of the title's own, which has the usual form ([`theirs::instead`]), and the same for the packed form.
pub const NATIVE: u8 = 83;
const NATIVE_PACKED: u8 = 84;
const SHADE: u8 = 85;
const SHADE_PROGRAMS: [u64; 2] = [0x2dc3_64df_5d32_78b8, 0x940c_2635_dc13_12f4];

/// The file in memory, for as long as anything of it is in use.
struct Map {
    at: *const u8,
    len: usize,
}
// SAFETY: a read-only view of a file, unmapped by the last owner.
unsafe impl Send for Map {}
// SAFETY: as above, nobody writes it.
unsafe impl Sync for Map {}

impl Map {
    fn of(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let len = file.metadata().map_err(|e| format!("{}: {e}", path.display()))?.len();
        // (An empty file cannot be mapped.)
        if len < HEAD as u64 {
            return Err(format!("{}: {len} bytes are no pack of programs", path.display()));
        }
        // SAFETY: a read-only mapping of the whole open file. The view keeps the mapping and the file alive by itself, so both handles
        // may go. Opened as `File` opens it, others may still replace the file by renaming another over it, but not shorten it while it
        // is mapped.
        let at = unsafe {
            let mapping = CreateFileMappingW(HANDLE(file.as_raw_handle()), None, PAGE_READONLY, 0, 0, None).map_err(|e| format!("{}: {e}", path.display()))?;
            let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
            let why = windows::core::Error::from_thread();
            let _ = CloseHandle(mapping);
            if view.Value.is_null() {
                return Err(format!("{}: {why}", path.display()));
            }
            view.Value
        };
        Ok(Self { at: at.cast::<u8>(), len: len as usize })
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: the view is `len` bytes and lives as long as this.
        unsafe { std::slice::from_raw_parts(self.at, self.len) }
    }
}

impl Drop for Map {
    fn drop(&mut self) {
        // SAFETY: the view made in `of`, unmapped once.
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.at.cast_mut().cast() });
        }
    }
}

struct Entry {
    hash: u64,
    stage: Stage,
    form: u8,
    at: usize,
    bindings: usize,
    code: usize,
    read: OnceLock<Result<Arc<Bindings>, String>>,
}

impl Entry {
    fn key(&self) -> (u64, Stage, u8) {
        (self.hash, self.stage, self.form)
    }
}

/// The code of a program: a DXIL container in the mapped file.
#[derive(Clone)]
pub struct Code {
    road: Option<&'static [u8]>,
    pub(super) atmosphere: Option<&'static [u8]>,
    pub(super) reflected: Option<&'static [u8]>,
    embedded: Option<&'static [u8]>,
    map: Arc<Map>,
    at: usize,
    len: usize,
}

impl Deref for Code {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.road.or(self.reflected).or(self.atmosphere).or(self.embedded).unwrap_or_else(|| &self.map.bytes()[self.at..self.at + self.len])
    }
}

/// Promote only verified usual-form DXIL here (`include_bytes!`). Never discover work in progress in `shaders/native`.
/// Check the shader interface and wave requirements before promotion, as for `larp-pack`'s form 83.
const BUILTIN_NATIVE: &[BuiltinNative] = &[
    BuiltinNative { hash: 0x0c02_8454_b585_43f0, stage: Stage::Compute, expected_binds: "92a48d1eeb3d5a39", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/0c028454b58543f0.compute.dxil") },
    BuiltinNative { hash: 0x191e_caed_66ee_a3b1, stage: Stage::Compute, expected_binds: "6866917a4b866c6d", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/191ecaed66eea3b1.compute.dxil") },
    BuiltinNative { hash: 0x3711_fdad_4565_38a1, stage: Stage::Pixel, expected_binds: "29de5d2dc6a5a9cc", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/3711fdad456538a1.pixel.dxil") },
    BuiltinNative { hash: 0x3711_fdad_4565_38a1, stage: Stage::Quad, expected_binds: "2b5a498b7e774c44", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/3711fdad456538a1.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x422b_8982_321f_5205, stage: Stage::Compute, expected_binds: "1de968086fdc61b2", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/422b8982321f5205.compute.dxil") },
    BuiltinNative { hash: 0x488b_335d_556e_f168, stage: Stage::Pixel, expected_binds: "da0336e6bc753d99", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/488b335d556ef168.pixel.dxil") },
    BuiltinNative { hash: 0x488b_335d_556e_f168, stage: Stage::Quad, expected_binds: "8b0a24977a5f5db1", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/488b335d556ef168.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x4e65_e428_0be4_7b4b, stage: Stage::Compute, expected_binds: "20c79870cda5e15e", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/4e65e4280be47b4b.compute.dxil") },
    BuiltinNative { hash: 0x565c_c0b3_8920_b229, stage: Stage::Compute, expected_binds: "f32b219eb8071872", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/565cc0b38920b229.compute.dxil") },
    BuiltinNative { hash: 0x64ea_0f34_28db_6a24, stage: Stage::Pixel, expected_binds: "2c31cb2df531d714", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/64ea0f3428db6a24.pixel.dxil") },
    BuiltinNative { hash: 0x64ea_0f34_28db_6a24, stage: Stage::Quad, expected_binds: "420737f8a32d2ece", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/64ea0f3428db6a24.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x6539_386a_badf_88c7, stage: Stage::Pixel, expected_binds: "fe1dde6629a58531", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/6539386abadf88c7.pixel.dxil") },
    BuiltinNative { hash: 0x6539_386a_badf_88c7, stage: Stage::Quad, expected_binds: "d7b4eda29c838200", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/6539386abadf88c7.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x84ca_b312_955c_0693, stage: Stage::Compute, expected_binds: "abc0ab29a968e087", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/84cab312955c0693.compute.dxil") },
    BuiltinNative { hash: 0x84fa_3f0e_36ec_63f4, stage: Stage::Pixel, expected_binds: "452d6c98eec1dfd0", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/84fa3f0e36ec63f4.pixel.dxil") },
    BuiltinNative { hash: 0x84fa_3f0e_36ec_63f4, stage: Stage::Quad, expected_binds: "0a57d7f7de663c1c", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/84fa3f0e36ec63f4.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x93cb_d0fb_e56c_13e3, stage: Stage::Compute, expected_binds: "9abbfed6490d9af0", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/93cbd0fbe56c13e3.compute.dxil") },
    BuiltinNative { hash: 0xadb3_ace5_98f9_5ee2, stage: Stage::Mesh, expected_binds: "f70a7a1b8bf530f5", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/adb3ace598f95ee2.mesh.dxil") },
    BuiltinNative { hash: 0xb0e2_93b1_b8fa_5a77, stage: Stage::Pixel, expected_binds: "a937d07d0dd4171d", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/b0e293b1b8fa5a77.pixel.dxil") },
    BuiltinNative { hash: 0xb0e2_93b1_b8fa_5a77, stage: Stage::Quad, expected_binds: "690d85ca459f05a4", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/b0e293b1b8fa5a77.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0xb7a8_1f5b_96f4_ca93, stage: Stage::Mesh, expected_binds: "efd5dfb6620129fb", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/b7a81f5b96f4ca93.mesh.dxil") },
    BuiltinNative { hash: 0xbad0_1f53_f532_48e5, stage: Stage::Compute, expected_binds: "90df2d24e640da1e", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/bad01f53f53248e5.compute.dxil") },
    BuiltinNative { hash: 0xc7fe_ccae_4e01_e454, stage: Stage::Compute, expected_binds: "2ee5fe0806bc1171", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/c7feccae4e01e454.compute.dxil") },
    BuiltinNative { hash: 0xc962_201c_ddbd_d7dd, stage: Stage::Mesh, expected_binds: "04bbb28c82742bd2", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/c962201cddbdd7dd.mesh.dxil") },
    BuiltinNative { hash: 0xcb6a_dcc6_da26_13ff, stage: Stage::Compute, expected_binds: "d566036a86e08a74", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/cb6adcc6da2613ff.compute.dxil") },
    BuiltinNative { hash: 0xda22_b2ad_fd4f_76d3, stage: Stage::Mesh, expected_binds: "61c30b48f019d267", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/da22b2adfd4f76d3.mesh.dxil") },
    BuiltinNative { hash: 0xe535_cfd7_baac_93b8, stage: Stage::Compute, expected_binds: "fb593a8f3ae485e7", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/e535cfd7baac93b8.compute.dxil") },
    BuiltinNative { hash: 0xe5e9_af2b_bd2c_006a, stage: Stage::Pixel, expected_binds: "98e705dc77e77434", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/e5e9af2bbd2c006a.pixel.dxil") },
    BuiltinNative { hash: 0xe5e9_af2b_bd2c_006a, stage: Stage::Quad, expected_binds: "9b1b8957a1868ca4", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/e5e9af2bbd2c006a.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0xe6d8_226a_6870_f577, stage: Stage::Compute, expected_binds: "7a24bd7ee69b7b4a", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/e6d8226a6870f577.compute.dxil") },
    BuiltinNative { hash: 0xea2e_adde_5509_0b27, stage: Stage::Mesh, expected_binds: "57c21e5923ad785c", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/ea2eadde55090b27.mesh.dxil") },
    BuiltinNative { hash: 0x60aa_3af5_24b8_e3d4, stage: Stage::Pixel, expected_binds: "8ae30cb0c62db5f3", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/60aa3af524b8e3d4.pixel.dxil") },
    BuiltinNative { hash: 0x60aa_3af5_24b8_e3d4, stage: Stage::Quad, expected_binds: "410568fb87aa797b", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/60aa3af524b8e3d4.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x3e28_ebd6_128b_d351, stage: Stage::Compute, expected_binds: "d4d08c5482fc8bc2", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/3e28ebd6128bd351.compute.dxil") },
    BuiltinNative { hash: 0x8f9e_b68d_0c6d_d5cf, stage: Stage::Compute, expected_binds: "777c2c08cbe46f6c", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/8f9eb68d0c6dd5cf.compute.dxil") },
    BuiltinNative { hash: 0x983a_4ff5_b7f5_e8b6, stage: Stage::Pixel, expected_binds: "901e7579600f1d27", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/983a4ff5b7f5e8b6.pixel.dxil") },
    BuiltinNative { hash: 0x983a_4ff5_b7f5_e8b6, stage: Stage::Quad, expected_binds: "f194a2880e21e106", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/983a4ff5b7f5e8b6.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x9c4c_292a_e0e2_57c9, stage: Stage::Pixel, expected_binds: "5d0047155bd35ac8", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/9c4c292ae0e257c9.pixel.dxil") },
    BuiltinNative { hash: 0x9c4c_292a_e0e2_57c9, stage: Stage::Quad, expected_binds: "06a36192e6f188fe", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/9c4c292ae0e257c9.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x1171_43a2_78e9_a631, stage: Stage::Compute, expected_binds: "d71e40b2de2bb58e", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/117143a278e9a631.compute.dxil") },
    BuiltinNative { hash: 0x982f_3ccc_d5c0_4294, stage: Stage::Compute, expected_binds: "f7d06c11442b0b9f", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/982f3cccd5c04294.compute.dxil") },
    BuiltinNative { hash: 0xdf11_dcd0_12cd_7382, stage: Stage::Compute, expected_binds: "9772f888c069e84f", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/df11dcd012cd7382.compute.dxil") },
    BuiltinNative { hash: 0x8bbc_bda6_008e_aa37, stage: Stage::Compute, expected_binds: "830e17076b798c16", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/8bbcbda6008eaa37.compute.dxil") },
    BuiltinNative { hash: 0x8cb2_7ccf_2d50_c606, stage: Stage::Compute, expected_binds: "2c0323276486eb40", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/8cb27ccf2d50c606.compute.dxil") },
    BuiltinNative { hash: 0xb2b1_ea29_bc39_87db, stage: Stage::Compute, expected_binds: "fa5a6bc03b9325fb", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/b2b1ea29bc3987db.compute.dxil") },
    BuiltinNative { hash: 0x18bb_b989_c875_c8fb, stage: Stage::Mesh, expected_binds: "1ba8627acbc9b0ea", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/18bbb989c875c8fb.mesh.dxil") },
    BuiltinNative { hash: 0x6578_e645_5aa7_bedc, stage: Stage::Pixel, expected_binds: "a8809bcb3b243728", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/6578e6455aa7bedc.pixel.dxil") },
    BuiltinNative { hash: 0x6578_e645_5aa7_bedc, stage: Stage::Quad, expected_binds: "0f6ebaef4838ba9c", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/6578e6455aa7bedc.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x6800_ca45_31a4_15e8, stage: Stage::Pixel, expected_binds: "802c373505807087", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/6800ca4531a415e8.pixel.dxil") },
    BuiltinNative { hash: 0x6800_ca45_31a4_15e8, stage: Stage::Quad, expected_binds: "a00ff4bc84da1c5b", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/6800ca4531a415e8.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x6e3d_d0a7_22db_7fbd, stage: Stage::Pixel, expected_binds: "c46ed00c8333c195", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/6e3dd0a722db7fbd.pixel.dxil") },
    BuiltinNative { hash: 0x6e3d_d0a7_22db_7fbd, stage: Stage::Quad, expected_binds: "b5b74876f8672744", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/6e3dd0a722db7fbd.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x7923_14ea_e4f7_da77, stage: Stage::Mesh, expected_binds: "57c21e5923ad785c", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/792314eae4f7da77.mesh.dxil") },
    BuiltinNative { hash: 0x7bde_fdfd_e461_f6e3, stage: Stage::Pixel, expected_binds: "424d2e3960730684", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/7bdefdfde461f6e3.pixel.dxil") },
    BuiltinNative { hash: 0x7bde_fdfd_e461_f6e3, stage: Stage::Quad, expected_binds: "06273df02bf5ba90", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/7bdefdfde461f6e3.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x3b47_1c12_2be7_9b3e, stage: Stage::Compute, expected_binds: "2b5799969c905409", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/3b471c122be79b3e.compute.dxil") },
    BuiltinNative { hash: 0x6bb4_93a3_9685_ddcc, stage: Stage::Compute, expected_binds: "f531441bff707250", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/6bb493a39685ddcc.compute.dxil") },
    BuiltinNative { hash: 0x2f03_a2df_1050_3cef, stage: Stage::Compute, expected_binds: "262d988e35347c52", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/2f03a2df10503cef.compute.dxil") },
    BuiltinNative { hash: 0x7188_3e40_620a_567a, stage: Stage::Compute, expected_binds: "94e130c7c81d1449", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/71883e40620a567a.compute.dxil") },
    BuiltinNative { hash: 0x731a_3917_1b56_8298, stage: Stage::Compute, expected_binds: "4ec1b60230b04c14", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/731a39171b568298.compute.dxil") },
    BuiltinNative { hash: 0xd9fc_b8a4_425f_c59b, stage: Stage::Pixel, expected_binds: "6ff7a4ff3230dc13", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/d9fcb8a4425fc59b.pixel.dxil") },
    BuiltinNative { hash: 0xd9fc_b8a4_425f_c59b, stage: Stage::Quad, expected_binds: "18a7f39701bc0114", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/d9fcb8a4425fc59b.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x0a5e_cfee_6b79_e13b, stage: Stage::Compute, expected_binds: "c75631e35cc7a611", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/0a5ecfee6b79e13b.compute.dxil") },
    BuiltinNative { hash: 0x5a51_983c_7d66_607b, stage: Stage::Compute, expected_binds: "6b90a23f876ee2f5", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/5a51983c7d66607b.compute.dxil") },
    BuiltinNative { hash: 0x5cf0_0dc3_9042_edaf, stage: Stage::Compute, expected_binds: "f30d50412d8d8f93", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/5cf00dc39042edaf.compute.dxil") },
    BuiltinNative { hash: 0x9146_291b_38ea_9ce1, stage: Stage::Compute, expected_binds: "0e5f8ae5df1a1bca", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/9146291b38ea9ce1.compute.dxil") },
    BuiltinNative { hash: 0x2dc3_64df_5d32_78b8, stage: Stage::Compute, expected_binds: "ef24d1d76677f6a5", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/2dc364df5d3278b8.compute.dxil") },
    BuiltinNative { hash: 0xf0c9_1b4d_2578_f5bf, stage: Stage::Compute, expected_binds: "9ae29088f7ee485c", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/f0c91b4d2578f5bf.compute.dxil") },
    BuiltinNative { hash: 0x940c_2635_dc13_12f4, stage: Stage::Compute, expected_binds: "75a5d4d05edec7b7", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/940c2635dc1312f4.compute.dxil") },
    BuiltinNative { hash: 0x41b1_fbed_3ee9_b8ff, stage: Stage::Mesh, expected_binds: "6ff622d7dfe76b91", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/41b1fbed3ee9b8ff.mesh.dxil") },
    BuiltinNative { hash: 0xb36c_288f_ccc7_67b0, stage: Stage::Pixel, expected_binds: "e8a59a624a5e5615", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/b36c288fccc767b0.pixel.dxil") },
    BuiltinNative { hash: 0xb36c_288f_ccc7_67b0, stage: Stage::Quad, expected_binds: "d689bb90d49978ec", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/b36c288fccc767b0.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0xd4f7_cbbb_f181_e452, stage: Stage::Pixel, expected_binds: "f2ed702b30a30473", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/d4f7cbbbf181e452.pixel.dxil") },
    BuiltinNative { hash: 0xd4f7_cbbb_f181_e452, stage: Stage::Quad, expected_binds: "f8e43aa648f034b1", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/d4f7cbbbf181e452.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x4ee6_e34d_8e00_8c63, stage: Stage::Mesh, expected_binds: "6ff622d7dfe76b91", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/4ee6e34d8e008c63.mesh.dxil") },
    BuiltinNative { hash: 0x488b_12f5_81b3_7bfc, stage: Stage::Compute, expected_binds: "c421ea068c211d30", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/488b12f581b37bfc.compute.dxil") },
    BuiltinNative { hash: 0x48e7_4d16_cbfa_45e3, stage: Stage::Pixel, expected_binds: "42fdd800ffe05c54", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/48e74d16cbfa45e3.pixel.dxil") },
    BuiltinNative { hash: 0x48e7_4d16_cbfa_45e3, stage: Stage::Quad, expected_binds: "734ee5d5ecc0cbad", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/48e74d16cbfa45e3.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x5b6e_ed17_c131_f881, stage: Stage::Compute, expected_binds: "99f67003c4a64cfc", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/5b6eed17c131f881.compute.dxil") },
    BuiltinNative { hash: 0x59b1_ba49_4f18_c894, stage: Stage::Pixel, expected_binds: "48147ecfac45a228", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/59b1ba494f18c894.pixel.dxil") },
    BuiltinNative { hash: 0x59b1_ba49_4f18_c894, stage: Stage::Quad, expected_binds: "7e6f96ca65c68795", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/59b1ba494f18c894.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0xb8ca_32a6_899b_87fb, stage: Stage::Pixel, expected_binds: "1dfd52153e507035", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/b8ca32a6899b87fb.pixel.dxil") },
    BuiltinNative { hash: 0xb8ca_32a6_899b_87fb, stage: Stage::Quad, expected_binds: "529db6e87b8570ad", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/b8ca32a6899b87fb.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x36f0_4a4e_d0ad_1d9b, stage: Stage::Compute, expected_binds: "2791dba4c01ecdd3", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/36f04a4ed0ad1d9b.compute.dxil") },
    BuiltinNative { hash: 0x6697_dff1_5287_e544, stage: Stage::Compute, expected_binds: "980e2c557a80231a", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/6697dff15287e544.compute.dxil") },
    BuiltinNative { hash: 0x9037_76ba_469c_8bac, stage: Stage::Mesh, expected_binds: "6dcbfb955968451d", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/903776ba469c8bac.mesh.dxil") },
    BuiltinNative { hash: 0x9b75_e0fb_dd13_c3aa, stage: Stage::Pixel, expected_binds: "c156ded8e9844d5e", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/9b75e0fbdd13c3aa.pixel.dxil") },
    BuiltinNative { hash: 0x9b75_e0fb_dd13_c3aa, stage: Stage::Quad, expected_binds: "53c680083aabbd19", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/9b75e0fbdd13c3aa.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0xf22a_76fc_b967_ee59, stage: Stage::Compute, expected_binds: "85660be026024c58", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/f22a76fcb967ee59.compute.dxil") },
    BuiltinNative { hash: 0xa53a_7977_fe76_2268, stage: Stage::Compute, expected_binds: "450b4f6d387f2093", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/a53a7977fe762268.compute.dxil") },
    BuiltinNative { hash: 0x39f0_e9ae_b156_a61c, stage: Stage::Compute, expected_binds: "358419ff40c52b2e", nvidia_only: true, dxil: include_bytes!("../../shaders/native_overrides/39f0e9aeb156a61c.compute.dxil") },
    BuiltinNative { hash: 0x3e69_92c0_64c7_2c10, stage: Stage::Mesh, expected_binds: "57c21e5923ad785c", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/3e6992c064c72c10.mesh.dxil") },
    BuiltinNative { hash: 0x15c3_4c90_6ac8_b908, stage: Stage::Pixel, expected_binds: "2d59a54e2c6fd7f7", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/15c34c906ac8b908.pixel.dxil") },
    BuiltinNative { hash: 0x15c3_4c90_6ac8_b908, stage: Stage::Quad, expected_binds: "c4a714c739ed6113", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/15c34c906ac8b908.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x1702_071f_810b_ed34, stage: Stage::Pixel, expected_binds: "8ae1c9f9b46b7775", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/1702071f810bed34.pixel.dxil") },
    BuiltinNative { hash: 0x1702_071f_810b_ed34, stage: Stage::Quad, expected_binds: "b042e4a383356aa8", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/1702071f810bed34.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x612d_f297_5f09_11b8, stage: Stage::Pixel, expected_binds: "163559cc203d0dea", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/612df2975f0911b8.pixel.dxil") },
    BuiltinNative { hash: 0x612d_f297_5f09_11b8, stage: Stage::Quad, expected_binds: "a1ab0962dc21d6de", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/612df2975f0911b8.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x6495_2657_564a_c80b, stage: Stage::Pixel, expected_binds: "54cdbeb7fb4d735a", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/64952657564ac80b.pixel.dxil") },
    BuiltinNative { hash: 0x6495_2657_564a_c80b, stage: Stage::Quad, expected_binds: "ef9a96d2905aed7a", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/64952657564ac80b.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x0d9d_1c59_733d_6340, stage: Stage::Mesh, expected_binds: "70d04ed6ba0cf474", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/0d9d1c59733d6340.mesh.dxil") },
    BuiltinNative { hash: 0x0e67_2d60_a143_115e, stage: Stage::Pixel, expected_binds: "73bba4ee9baf1eb2", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/0e672d60a143115e.pixel.dxil") },
    BuiltinNative { hash: 0x0e67_2d60_a143_115e, stage: Stage::Quad, expected_binds: "68f77d3562399819", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/0e672d60a143115e.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x2ee0_26ab_4e20_bbd5, stage: Stage::Mesh, expected_binds: "8e7ba5cea4cf663d", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/2ee026ab4e20bbd5.mesh.dxil") },
    BuiltinNative { hash: 0x321d_411b_20a3_5ef9, stage: Stage::Mesh, expected_binds: "6243898db34608ec", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/321d411b20a35ef9.mesh.dxil") },
    BuiltinNative { hash: 0x573d_1857_e903_fab5, stage: Stage::Pixel, expected_binds: "bc2092d74ff1fcac", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/573d1857e903fab5.pixel.dxil") },
    BuiltinNative { hash: 0x573d_1857_e903_fab5, stage: Stage::Quad, expected_binds: "f42cabc3002da2bd", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/573d1857e903fab5.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0x5c62_24a6_bc3a_4066, stage: Stage::Compute, expected_binds: "26d9d6d93414a1d9", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/5c6224a6bc3a4066.compute.dxil") },
    BuiltinNative { hash: 0x5cde_73a5_84c9_955a, stage: Stage::Mesh, expected_binds: "796bde05973fe1f7", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/5cde73a584c9955a.mesh.dxil") },
    BuiltinNative { hash: 0x6802_9c67_dca0_1425, stage: Stage::Compute, expected_binds: "b5db60922ed8f5ae", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/68029c67dca01425.compute.dxil") },
    BuiltinNative { hash: 0x9e67_b86c_ed35_7358, stage: Stage::Pixel, expected_binds: "c7de3aec975cb4c8", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/9e67b86ced357358.pixel.dxil") },
    BuiltinNative { hash: 0x9e67_b86c_ed35_7358, stage: Stage::Quad, expected_binds: "341fdd456031a0d9", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/9e67b86ced357358.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0xbfad_8c67_43ac_5977, stage: Stage::Compute, expected_binds: "3847137fa5548efd", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/bfad8c6743ac5977.compute.dxil") },
    BuiltinNative { hash: 0xc944_3dc5_23f5_1e29, stage: Stage::Pixel, expected_binds: "0dab370b0cb23469", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/c9443dc523f51e29.pixel.dxil") },
    BuiltinNative { hash: 0xc944_3dc5_23f5_1e29, stage: Stage::Quad, expected_binds: "308f379835fde5ee", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/c9443dc523f51e29.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0xc94c_4c7b_5775_cc2b, stage: Stage::Pixel, expected_binds: "cef1ee4c8b4bb564", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/c94c4c7b5775cc2b.pixel.dxil") },
    BuiltinNative { hash: 0xc94c_4c7b_5775_cc2b, stage: Stage::Quad, expected_binds: "cf9fd3ef6ca52bf6", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/c94c4c7b5775cc2b.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0xca2e_b17e_bc82_d5bf, stage: Stage::Mesh, expected_binds: "1f074af35dc199ca", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/ca2eb17ebc82d5bf.mesh.dxil") },
    BuiltinNative { hash: 0xe5a6_ec76_5799_0b89, stage: Stage::Pixel, expected_binds: "a5d7b90b4626ae78", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/e5a6ec7657990b89.pixel.dxil") },
    BuiltinNative { hash: 0xe5a6_ec76_5799_0b89, stage: Stage::Quad, expected_binds: "7e298cd268871ac2", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/e5a6ec7657990b89.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0xe819_d0b3_1c21_3166, stage: Stage::Pixel, expected_binds: "5ffd2b5aba98ac49", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/e819d0b31c213166.pixel.dxil") },
    BuiltinNative { hash: 0xe819_d0b3_1c21_3166, stage: Stage::Quad, expected_binds: "c5e2251f43c92423", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/e819d0b31c213166.quad-mask-pixel.dxil") },
    BuiltinNative { hash: 0xa3d1_a26a_d0c8_c2cd, stage: Stage::Compute, expected_binds: "25f52bc05b2cda15", nvidia_only: false, dxil: include_bytes!("../../shaders/native_overrides/a3d1a26ad0c8c2cd.compute.dxil") },
];

struct BuiltinNative {
    hash: u64,
    stage: Stage,
    /// The source's `// BINDS:` digest of the complete serialized usual-form bindings.
    expected_binds: &'static str,
    nvidia_only: bool,
    dxil: &'static [u8],
}

const ROAD: u64 = 0xd4f7_cbbb_f181_e452;
const MESH_2EE0: u64 = 0x2ee0_26ab_4e20_bbd5;

struct Builtins {
    enabled: bool,
    shaders: &'static [BuiltinNative],
    nvidia: bool,
    road_normals: bool,
    mesh_2ee0: bool,
}

fn opt_in(setting: Option<&str>) -> bool {
    setting.is_some_and(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
}

impl Builtins {
    fn new(shaders: &'static [BuiltinNative], setting: Option<&str>, nvidia: bool) -> Self {
        let off = setting.is_some_and(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"));
        let road_normals = !std::env::var("LARP_PC_ROAD_NORMALS").is_ok_and(|v| v.trim() == "0");
        let mesh_2ee0 = opt_in(std::env::var("LARP_PC_MESH_2EE0").ok().as_deref());
        Self { enabled: !off, shaders: if off { &[] } else { shaders }, nvidia, road_normals, mesh_2ee0 }
    }

    fn builtin_native(&self, hash: u64, stage: Stage, bindings_bytes: &[u8]) -> Option<&'static [u8]> {
        if (hash == ROAD && !self.road_normals) || (hash == MESH_2EE0 && !self.mesh_2ee0) {
            return None;
        }
        let shader = self.shaders.iter().find(|s| s.hash == hash && s.stage == stage && (!s.nvidia_only || self.nvidia))?;
        if theirs::wanted(hash) || (stage == Stage::Mesh && !theirs::instead(hash)) {
            return None;
        }
        let digest = blake3::hash(bindings_bytes).to_hex();
        (shader.expected_binds == &digest[..16]).then_some(shader.dxil)
    }
}

/// Digest of embedded native shader overrides + meshtrim version, folded into `prepare.rs` Ready stamp.
pub(super) fn ours() -> super::compiled::Name {
    let off = std::env::var("LARP_PC_NATIVE_SHADERS").ok();
    let builtins = Builtins::new(BUILTIN_NATIVE, off.as_deref(), super::is_nvidia());
    named_by(builtins.shaders, builtins.road_normals, builtins.mesh_2ee0)
}

fn named_by(shaders: &[BuiltinNative], road_normals: bool, mesh_2ee0: bool) -> super::compiled::Name {
    use super::compiled::{NAMELESS, name};
    shaders
        .iter()
        .filter(|s| (road_normals || s.hash != ROAD) && (mesh_2ee0 || s.hash != MESH_2EE0))
        .fold(name(NAMELESS, super::meshtrim::version()), |of, s| {
            let of = name(name(of, &s.hash.to_le_bytes()), &[s.stage as u8, u8::from(s.nvidia_only)]);
            name(name(of, s.expected_binds.as_bytes()), blake3::hash(s.dxil).as_bytes())
        })
}


/// A finished program.
#[derive(Clone)]
pub struct Program {
    pub code: Code,
    pub bindings: Arc<Bindings>,
}

pub struct Pack {
    map: Arc<Map>,
    /// The programs of the two forms, by rising key.
    programs: Vec<Entry>,
    /// See [`Self::with_others`].
    others: Option<PathBuf>,
    builtins: Builtins,
}

impl Pack {
    /// Has Windows read all of the file, in order, while others go on. For whoever is about to look into every program: one by one, a hard disk
    /// takes ten times as long.
    pub fn read_ahead(&self) {
        let map = self.map.clone();
        let read = move || {
            let all = WIN32_MEMORY_RANGE_ENTRY { VirtualAddress: map.at.cast_mut().cast(), NumberOfBytes: map.len };
            // SAFETY: the view is there as long as this.
            if let Err(e) = unsafe { PrefetchVirtualMemory(GetCurrentProcess(), &[all], 0) } {
                tracing::debug!("the programs are read as they are needed: {e}");
            }
        };
        let _ = std::thread::Builder::new().name("pc-pack".into()).spawn(read);
    }

    pub fn open(path: &Path) -> Result<Self, String> {
        let map = Map::of(path)?;
        let programs = index(map.bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
        let builtins = Builtins::new(BUILTIN_NATIVE, std::env::var("LARP_PC_NATIVE_SHADERS").ok().as_deref(), super::is_nvidia());
        Ok(Self { map: Arc::new(map), programs, others: None, builtins })
    }

    /// Programs of a folder run in the place of the pack's, for tests: the code of `<hash>.<stage>.dxil`, with the bindings of the one it
    /// stands in for.
    pub(crate) fn with_others(self, folder: Option<PathBuf>) -> Self {
        Self { others: folder, ..self }
    }

    fn other(&self, hash: u64, stage: Stage, form: &str) -> Option<Code> {
        let file = self.others.as_ref()?.join(format!("{hash:016x}.{}{form}.dxil", name(stage).replace(' ', "-")));
        let map = Map::of(&file).ok()?;
        tracing::warn!(file = %file.display(), "PC renderer: a program of a folder runs in the place of the pack's");
        Some(Code { road: None, reflected: None, atmosphere: None, embedded: None, at: 0, len: map.len, map: Arc::new(map) })
    }

    /// Whether it has a finished program `hash` of `stage`.
    pub(super) fn has(&self, hash: u64, stage: Stage) -> bool {
        self.entry((hash, stage, USUAL)).is_some()
    }

    fn entry(&self, key: (u64, Stage, u8)) -> Option<&Entry> {
        self.programs.binary_search_by(|e| e.key().cmp(&key)).ok().map(|i| &self.programs[i])
    }

    /// Program `hash` of `stage`; none where the pack does not have it or its binding data does not read ([`Self::program`] says which).
    pub fn find(&self, hash: u64, stage: Stage) -> Option<Program> {
        self.program(hash, stage).ok()
    }

    /// [`Self::find`] with the reason.
    pub fn program(&self, hash: u64, stage: Stage) -> Result<Program, String> {
        if theirs::wanted(hash) && let Some(own) = self.second(hash, stage, TITLES) {
            return own;
        }
        let entry = self.entry((hash, stage, USUAL)).ok_or_else(|| format!("no finished {} program {hash:016x} in the pack", name(stage)))?;
        let bindings = self.bindings(entry)?;
        let code = if let Some(other) = self.other(hash, stage, "") {
            other
        } else {
            let mut base = self.code(entry);
            let mut handled = false;
            if stage == Stage::Compute {
                base.atmosphere = super::shafts::variant(hash, &base);
                if hash == ROAD_HASH && road_enabled() {
                    let original = &self.map.bytes()[entry.at..entry.at + entry.bindings + entry.code];
                    if base.at == entry.at + entry.bindings && road_matches(original, entry.bindings) {
                        base.road = Some(ROAD_TILES);
                    }
                    static LOG: std::sync::Once = std::sync::Once::new();
                    LOG.call_once(|| tracing::info!("V722_ROAD_TILES matched={}", base.road.is_some()));
                }
                if hash == super::rr_hit::RESOLVE && reflected_enabled() {
                    base.reflected = reflected_variant(hash, &base, true);
                    static LOG: std::sync::Once = std::sync::Once::new();
                    LOG.call_once(|| tracing::info!("V717_REFLECTED_SHADOWS opaque resolve matched={}", base.reflected.is_some()));
                }
                handled = base.atmosphere.is_some() || base.reflected.is_some() || base.road.is_some();
            }
            if handled {
                base
            } else if let Some(dxil) = self.builtins.builtin_native(hash, stage, &self.map.bytes()[entry.at..entry.at + entry.bindings]) {
                base.embedded = Some(dxil);
                base
            } else if let Some(native) = self.native(hash, stage, NATIVE) {
                native
            } else {
                if self.builtins.enabled && stage == Stage::Compute && !theirs::wanted(hash)
                    && let Some(new) = super::renewed::of(hash, stage, &base)
                {
                    base.embedded = Some(new);
                }
                base
            }
        };
        Ok(Program { code, bindings })
    }

    /// Ours for the place of the usual or the packed form, which binds and hands on what that does.
    fn native(&self, hash: u64, stage: Stage, form: u8) -> Option<Code> {
        self.entry((hash, stage, form)).filter(|_| theirs::instead(hash)).map(|e| self.code(e))
    }

    /// Program `hash` of `stage` in second form `form` ([`REFLECTIONS`] and on), with what that one binds, which may be other than what the usual
    /// form does. None where the pack has no such form, `Err` where its binding data does not read.
    pub fn second(&self, hash: u64, stage: Stage, form: u8) -> Option<Result<Program, String>> {
        let entry = self.entry((hash, stage, form)).filter(|_| SECOND.contains(&form))?;
        if form == LITE_CULL {
            let full = self.entry((hash, stage, REFLECTIONS))?;
            if stage != Stage::Compute || entry.code == 0 || entry.bindings == 0 || *self.code(entry) == *self.code(full)
            {
                return Some(Err("BEER Lite needs separate compute code and its own bindings".into()));
            }
        }
        Some(self.bindings(entry).map(|bindings| Program { code: self.code(entry), bindings }))
    }

    fn shade_form(&self, hash: u64, requested: bool, title_override: bool) -> Option<u8> {
        (requested
            && !title_override
            && self.others.is_none()
            && SHADE_PROGRAMS.contains(&hash)
            && SHADE_PROGRAMS.iter().all(|&h| self.second(h, Stage::Compute, SHADE).is_some_and(|p| p.is_ok())))
        .then_some(SHADE)
    }

    /// Both GI tile passes use the experiment together, or both use the usual
    /// form. Debug shader overrides and ordinary rayless estimates take priority.
    pub(super) fn shade_v7(&self, hash: u64) -> Option<u8> {
        static WANTED: OnceLock<bool> = OnceLock::new();
        let wanted = *WANTED.get_or_init(|| std::env::var("PROSECCO_SHADE_V7").is_ok_and(|v| v == "1"));
        if !wanted || !SHADE_PROGRAMS.contains(&hash) {
            return None;
        }
        let form = self.shade_form(hash, super::light::rays(), SHADE_PROGRAMS.iter().copied().any(theirs::wanted));
        static SAID: OnceLock<()> = OnceLock::new();
        SAID.get_or_init(|| match form {
            Some(_) => tracing::info!("Prosecco Shade V7: selected both diffuse GI variants"),
            None => tracing::warn!("Prosecco Shade V7: using ordinary shaders; RT GI variants unavailable or shader override active"),
        });
        form
    }

    fn bindings(&self, entry: &Entry) -> Result<Arc<Bindings>, String> {
        let (hash, stage) = (entry.hash, entry.stage);
        let bindings = entry.read.get_or_init(|| {
            let read = Bindings::read(&self.map.bytes()[entry.at..entry.at + entry.bindings])?;
            let of = if stage == Stage::Quad { Stage::Pixel } else { stage };
            if read.stage == of { Ok(Arc::new(read)) } else { Err(format!("its binding data is that of a {} program", name(read.stage))) }
        });
        bindings.clone().map_err(|e| format!("{} program {hash:016x}: {e}", name(stage)))
    }

    /// The code of a joined program: of `stage` `Mesh` under a key of [`super::joined`], of `Pixel` or `Quad` under the program's hash.
    /// What it reads stands with the usual form.
    pub fn joined(&self, key: u64, stage: Stage) -> Option<Code> {
        self.entry((key, stage, JOINED)).map(|e| self.code(e))
    }

    /// The code of program `hash` with its 16-bit values packed, where the pack has it so; what it reads stands with the usual form. (Of a folder:
    /// `<hash>.<stage>-packed.dxil`.) None where the title's own runs in the place of one of ours: only ours is there packed.
    pub fn packed(&self, hash: u64, stage: Stage) -> Option<Code> {
        if theirs::wanted(hash) && self.entry((hash, stage, TITLES)).is_some() {
            return None;
        }
        let ready = || self.native(hash, stage, NATIVE_PACKED).or_else(|| self.entry((hash, stage, PACKED)).map(|e| self.code(e)));
        self.other(hash, stage, "-packed").or_else(ready)
    }

    fn code(&self, entry: &Entry) -> Code {
        Code { road: None, reflected: None, atmosphere: None, embedded: None, map: self.map.clone(), at: entry.at + entry.bindings, len: entry.code }
    }

    /// The keys of its joined programs of `stage`, rising.
    #[cfg(test)]
    pub(crate) fn joined_keys(&self, stage: Stage) -> impl Iterator<Item = u64> + '_ {
        self.programs.iter().filter(move |e| e.form == JOINED && e.stage == stage).map(|e| e.hash)
    }

    /// Its second forms.
    pub(crate) fn seconds(&self) -> impl Iterator<Item = (u64, Stage, u8)> + '_ {
        self.programs.iter().filter(|e| SECOND.contains(&e.form)).map(|e| (e.hash, e.stage, e.form))
    }

    /// The programs it has in second form `form`.
    pub(super) fn of_form(&self, form: u8) -> impl Iterator<Item = (u64, Stage)> + '_ {
        self.programs.iter().filter(move |e| e.form == form).map(|e| (e.hash, e.stage))
    }

    /// The programs it has as they are.
    pub fn programs(&self) -> impl Iterator<Item = (u64, Stage)> + '_ {
        self.programs.iter().filter(|e| e.form == USUAL).map(|e| (e.hash, e.stage))
    }
}

const ROAD_HASH: u64 = 0x0e90_505e_ff27_4aa4;
const ROAD_TILES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/road_tiles.dxil"));

fn road_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("PROSECCO_ROAD_TILES").as_deref() != Ok("0"))
}

// Only the verified Native pack's USUAL form. FNV-1a covers all VSH5 bindings
// and DXIL together, so different raw-view shift layouts keep their own code.
fn road_matches(original: &[u8], bindings: usize) -> bool {
    bindings == 301
        && original.len() == 301 + 4740
        && original.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
            == 0x7afd_110d_9b9e_89a4
}

pub(super) fn road_stamp() -> &'static [u8] {
    if road_enabled() { &ROAD_TILES[4..20] } else { &[] }
}

#[cfg(test)]
#[path = "road_tiles_tests.rs"]
mod road_tiles_tests;

const REFLECTION_BASE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/v717-base.dxil"));
const REFLECTION_FILTERED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/v717-filtered.dxil"));

fn reflected_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("PROSECCO_REFLECTED_SHADOWS").as_deref() == Ok("1"))
}

fn reflected_variant(hash: u64, input: &[u8], enabled: bool) -> Option<&'static [u8]> {
    (enabled && hash == super::rr_hit::RESOLVE && input == REFLECTION_BASE).then_some(REFLECTION_FILTERED)
}

// Pipeline blobs already include the DXIL digest. Also distinguish the
// all-pipelines-ready shortcut before it can bypass driver preparation.
pub(super) fn reflection_stamp() -> &'static [u8] {
    if reflected_enabled() { &REFLECTION_FILTERED[4..20] } else { &[] }
}

#[test]
fn v717_reflected_shadows_requires_exact_opaque_program() {
    let id = super::rr_hit::RESOLVE;
    assert_ne!(&REFLECTION_BASE[4..20], &REFLECTION_FILTERED[4..20]);
    assert_eq!(reflected_variant(id, REFLECTION_BASE, true), Some(REFLECTION_FILTERED));
    assert!(reflected_variant(id, REFLECTION_BASE, false).is_none());
    assert!(reflected_variant(id ^ 1, REFLECTION_BASE, true).is_none());
    assert!(reflected_variant(id, &REFLECTION_BASE[1..], true).is_none());
}

/// The stage's name in a message.
pub(super) fn name(stage: Stage) -> &'static str {
    match stage {
        Stage::Quad => "quad mask pixel",
        Stage::Vertex => "vertex",
        Stage::Pixel => "pixel",
        Stage::Compute => "compute",
        Stage::Mesh => "mesh",
    }
}

/// The entries of the forms we use, sorted, every one inside the file and every code a container of its length.
fn index(file: &[u8]) -> Result<Vec<Entry>, String> {
    let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().expect("four bytes"));
    let u64_at = |at: usize| u64::from_le_bytes(file[at..at + 8].try_into().expect("eight bytes"));
    if file.len() < HEAD || !file.starts_with(TAG) {
        return Err("not a pack of programs".to_owned());
    }
    let count = u32_at(8) as usize;
    let data = HEAD + count * ENTRY;
    if data > file.len() {
        return Err(format!("a list of {count} programs in {} bytes", file.len()));
    }
    let mut out = Vec::with_capacity(count);
    for e in (HEAD..data).step_by(ENTRY) {
        let (hash, stage, form) = (u64_at(e), file[e + 8], file[e + 9]);
        let (code, at, bindings) = (u32_at(e + 12) as usize, u64_at(e + 16), u32_at(e + 48) as usize);
        let end = at.checked_add((bindings + code) as u64);
        if at < data as u64 || end.is_none_or(|end| end > file.len() as u64) {
            return Err(format!("program {hash:016x} lies outside the file"));
        }
        let Some(&stage) = STAGES.get(usize::from(stage)) else {
            return Err(format!("program {hash:016x} of stage number {stage}"));
        };
        // A damaged optional form must leave the usual and full forms usable.
        if form == LITE_CULL && blake3::hash(&file[at as usize..at as usize + bindings + code]).as_bytes()[..24] != file[e + 24..e + 48] {
            continue;
        }
        if form == USUAL || form == JOINED || form == PACKED || SECOND.contains(&form) {
            out.push(Entry { hash, stage, form, at: at as usize, bindings, code, read: OnceLock::new() });
        }
    }
    // (Written in this order; what a search depends on is not taken on trust.)
    out.sort_by_key(Entry::key);
    match out.windows(2).find(|p| p[0].key().cmp(&p[1].key()) == Ordering::Equal) {
        Some(twice) => Err(format!("program {:016x} stands in it twice", twice[0].hash)),
        None => Ok(out),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::bindings::tests::{COMPUTE, Data, MESH, PIXEL, VERTEX};
    use super::*;

    /// The pack of this PC, for the tests that go through all of it (another one: `TEQUILA_TEST_PACK=<file>`).
    pub(crate) fn real() -> PathBuf {
        std::env::var_os("TEQUILA_TEST_PACK").map_or_else(|| PathBuf::from(r"WORK\Larp\bin-htest\shader-replace\native.pack"), PathBuf::from)
    }

    /// A pack to write: hash, stage, form, binding data, code.
    pub(crate) fn written(programs: &[(u64, u8, u8, Vec<u8>, Vec<u8>)]) -> Vec<u8> {
        let mut at = (HEAD + ENTRY * programs.len()) as u64;
        let mut out = TAG.to_vec();
        out.extend((programs.len() as u32).to_le_bytes());
        out.extend([0; 4]);
        for (hash, stage, form, bindings, code) in programs {
            out.extend(hash.to_le_bytes());
            out.extend([*stage, *form, 0, 0]);
            out.extend((code.len() as u32).to_le_bytes());
            out.extend(at.to_le_bytes());
            out.extend([0xee; 24]);
            out.extend((bindings.len() as u32).to_le_bytes());
            out.extend([0; 4]);
            at += (bindings.len() + code.len()) as u64;
        }
        for (.., bindings, code) in programs {
            out.extend(bindings);
            out.extend(code);
        }
        out
    }

    /// A pack of these programs from a file of its own.
    pub(crate) fn pack(name: &str, programs: &[(u64, u8, u8, Vec<u8>, Vec<u8>)]) -> Pack {
        let dir = std::env::temp_dir().join("tequila_pc_render_test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{name}-{}.pack", std::process::id()));
        std::fs::write(&path, written(programs)).unwrap();
        let pack = Pack::open(&path).unwrap();
        // (Mapped, it cannot go: the next run of the test writes over it.)
        let _ = std::fs::remove_file(&path);
        pack
    }

    #[test]
    fn a_program_is_found_by_hash_and_stage_with_its_bindings() {
        let pixel = Data::of(PIXEL).with_words(3).written();
        let pack = pack(
            "found",
            &[
                (7, 0, 0, Data::of(PIXEL).with_words(6).written(), b"the quad one".to_vec()),
                (7, 2, 0, pixel, b"the pixel one".to_vec()),
                (7, 2, 1, vec![1], b"another form".to_vec()),
                (7, 2, 2, vec![], b"joined".to_vec()),
                (3, 4, 0, Data::of(MESH).written(), b"a mesh".to_vec()),
                (4, 1, 0, Data::of(PIXEL).written(), b"says pixel".to_vec()),
                (5, 1, 0, b"VSH5 and nonsense".to_vec(), b"x".to_vec()),
            ],
        );
        let found = pack.find(7, Stage::Pixel).unwrap();
        assert_eq!((&found.code[..], found.bindings.word_count()), (&b"the pixel one"[..], 4));
        assert_eq!(pack.find(7, Stage::Quad).unwrap().bindings.word_count(), 8);
        assert_eq!(&pack.find(3, Stage::Mesh).unwrap().code[..], b"a mesh");
        assert_eq!(&pack.joined(7, Stage::Pixel).unwrap()[..], b"joined");
        assert!(pack.joined(3, Stage::Mesh).is_none() && pack.find(3, Stage::Vertex).is_none());
        assert_eq!(pack.program(3, Stage::Vertex).err().unwrap(), "no finished vertex program 0000000000000003 in the pack");
        assert!(pack.program(4, Stage::Vertex).err().unwrap().contains("that of a pixel program"));
        assert!(pack.program(5, Stage::Vertex).err().unwrap().contains("digest"));
        assert_eq!(pack.programs().count(), 5);
        // Read once, the binding data is the same one for everybody; the code outlives the pack.
        assert!(Arc::ptr_eq(&found.bindings, &pack.find(7, Stage::Pixel).unwrap().bindings));
        drop(pack);
        assert_eq!(&found.code[..], b"the pixel one");
    }

    #[test]
    fn a_second_form_has_bindings_of_its_own() {
        let words = |n| Data::of(PIXEL).with_words(n).written();
        let programs = [(7, 2, 0, words(3), b"usual".to_vec()), (7, 2, 16, vec![], b"skipped".to_vec()), (7, 2, REFLECTIONS, words(6), b"raw".to_vec())];
        let pack = pack("second", &programs);
        let raw = pack.second(7, Stage::Pixel, REFLECTIONS).unwrap().unwrap();
        assert_eq!((&raw.code[..], raw.bindings.word_count()), (&b"raw"[..], 8));
        assert_eq!((&pack.find(7, Stage::Pixel).unwrap().code[..], pack.programs().count(), pack.seconds().count()), (&b"usual"[..], 1, 1));
        assert!([USUAL, 16, TITLES].iter().all(|&form| pack.second(7, Stage::Pixel, form).is_none()));
    }

    #[test]
    fn v712_bad_lite_digest_does_not_remove_full_beer() {
        // The synthetic writer fills the digest with 0xee.
        let item = |form, code: &[u8]| (7, 3, form, Data::of(COMPUTE).written(), code.to_vec());
        let pack = pack("lite-bad", &[item(REFLECTIONS, b"full"), item(LITE_CULL, b"bad")]);
        assert!(pack.second(7, Stage::Compute, LITE_CULL).is_none());
        assert_eq!(&pack.second(7, Stage::Compute, REFLECTIONS).unwrap().unwrap().code[..], b"full");
    }

    #[test]
    fn v7_shade_requires_both_variants_and_respects_overrides() {
        let [a, b] = SHADE_PROGRAMS;
        let item = |hash, form, code: &[u8]| (hash, 3, form, Data::of(COMPUTE).written(), code.to_vec());
        let entries = [item(a, USUAL, b"original"), item(a, SHADE, b"option"), item(b, USUAL, b"original 2"), item(b, SHADE, b"option 2")];
        let complete = pack("shade-v7-complete", &entries);
        let partial = pack("shade-v7-partial", &entries[..3]);
        assert_eq!(complete.shade_form(a, true, false), Some(SHADE));
        assert_eq!(complete.shade_form(b, true, false), Some(SHADE));
        assert_eq!(&complete.second(a, Stage::Compute, SHADE).unwrap().unwrap().code[..], b"option");
        assert_eq!(&complete.program(a, Stage::Compute).unwrap().code[..], b"original");
        assert_eq!(complete.shade_form(a, false, false), None);
        assert_eq!(complete.shade_form(a, true, true), None);
        assert_eq!(complete.shade_form(7, true, false), None);
        assert_eq!(partial.shade_form(a, true, false), None);
        let overridden = complete.with_others(Some(PathBuf::new()));
        assert_eq!(overridden.shade_form(a, true, false), None);
    }

    #[test]
    fn a_packed_form_stands_beside_the_usual_one() {
        let words = Data::of(PIXEL).with_words(3).written();
        let pack = pack("packed", &[(7, 2, USUAL, words.clone(), b"usual".to_vec()), (7, 2, PACKED, vec![], b"packed".to_vec()), (8, 2, USUAL, words, b"usual".to_vec())]);
        assert_eq!((&pack.find(7, Stage::Pixel).unwrap().code[..], &pack.packed(7, Stage::Pixel).unwrap()[..]), (&b"usual"[..], &b"packed"[..]));
        assert!(pack.packed(8, Stage::Pixel).is_none() && pack.packed(7, Stage::Quad).is_none());
        assert_eq!((pack.programs().count(), pack.seconds().count()), (2, 0));
    }

    #[test]
    fn ours_in_the_terms_of_the_titles_runs_in_its_place() {
        let words = |n| Data::of(MESH).with_words(n).written();
        let of = |form, code: &[u8]| (7, 4, form, if form == PACKED { vec![] } else { words(3) }, code.to_vec());
        let pack = pack("native", &[of(USUAL, b"title's"), of(PACKED, b"title's, packed"), of(NATIVE, b"ours"), of(NATIVE_PACKED, b"ours, packed"), (8, 4, USUAL, words(3), b"title's".to_vec())]);
        // (The switches are unset here: `theirs`.)
        let found = pack.program(7, Stage::Mesh).unwrap();
        assert_eq!((&found.code[..], found.bindings.word_count()), (&b"ours"[..], 4));
        assert_eq!((&pack.packed(7, Stage::Mesh).unwrap()[..], &pack.program(8, Stage::Mesh).unwrap().code[..]), (&b"ours, packed"[..], &b"title's"[..]));
        assert_eq!((pack.programs().count(), pack.seconds().count(), pack.of_form(NATIVE).count()), (2, 2, 1));
    }

    #[test]
    fn a_program_of_a_folder_runs_in_the_place_of_the_packs() {
        let folder = std::env::temp_dir().join(format!("tequila_pc_render_others_{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let code = b"another program of the same bindings";
        std::fs::write(folder.join("0000000000000007.quad-mask-pixel.dxil"), code).unwrap();
        let words = |n| Data::of(PIXEL).with_words(n).written();
        let programs = [(7, 0, 0, words(6), b"the quad one".to_vec()), (7, 2, 0, words(3), b"the pixel one".to_vec())];
        let pack = pack("others", &programs).with_others(Some(folder.clone()));
        let quad = pack.find(7, Stage::Quad).unwrap();
        assert_eq!((&quad.code[..], quad.bindings.word_count()), (&code[..], 8));
        assert_eq!(&pack.find(7, Stage::Pixel).unwrap().code[..], b"the pixel one");
        drop((quad, pack));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_file_that_is_no_pack_is_refused() {
        let good = written(&[(1, 2, 0, vec![1, 2], vec![3])]);
        assert_eq!(index(&good).unwrap().len(), 1);
        for n in 0..good.len() {
            assert!(index(&good[..n]).is_err(), "cut at {n}");
        }
        let mut huge = good.clone();
        huge[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(index(&huge).err().unwrap().contains("4294967295 programs"));
        let mut far = good.clone();
        far[HEAD + 16..HEAD + 24].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(index(&far).err().unwrap().contains("outside"));
        let mut stage = good;
        stage[HEAD + 8] = 5;
        assert!(index(&stage).err().unwrap().contains("stage number 5"));
        assert!(index(&written(&[(1, 2, 0, vec![], vec![]), (1, 2, 0, vec![], vec![])])).err().unwrap().contains("twice"));
        assert!(Pack::open(Path::new(r"C:\there is no such pack")).is_err());
    }

    /// The order the file is written in is not what the search depends on.
    #[test]
    fn a_pack_in_another_order_is_searched_as_well() {
        let programs: Vec<_> = [9u64, 2, 5, 7, 1].iter().map(|&h| (h, 1, 0, Data::of(VERTEX).written(), h.to_le_bytes().to_vec())).collect();
        let pack = pack("order", &programs);
        for h in [9u64, 2, 5, 7, 1] {
            assert_eq!(&pack.find(h, Stage::Vertex).unwrap().code[..], h.to_le_bytes());
        }
    }


    #[test]
    fn wave_d27_builtin_native_validates_blake3_bindings_and_kill_switch() {
        assert_eq!(BUILTIN_NATIVE.len(), 123);
        let sample = &BUILTIN_NATIVE[0];
        assert!(sample.dxil.starts_with(b"DXBC"));
        let on = Builtins::new(BUILTIN_NATIVE, None, true);
        let off = Builtins::new(BUILTIN_NATIVE, Some("0"), true);
        let non_nv = Builtins::new(BUILTIN_NATIVE, None, false);
        assert!(on.enabled && !off.enabled);
        assert_ne!(named_by(on.shaders, on.road_normals, on.mesh_2ee0), named_by(off.shaders, off.road_normals, off.mesh_2ee0));
        assert_ne!(named_by(BUILTIN_NATIVE, true, false), named_by(BUILTIN_NATIVE, false, false));
        // Wrong bindings bytes MUST be rejected by BLAKE3 digest guard.
        assert!(on.builtin_native(sample.hash, sample.stage, b"wrong bindings").is_none());
        // Synthetic shader entry matches exact BLAKE3 prefix and respects nvidia_only & off switch.
        let fake_binds = b"synthetic-binds-for-test";
        let expected: &'static str = Box::leak(blake3::hash(fake_binds).to_hex()[..16].to_owned().into_boxed_str());
        let list: &'static [BuiltinNative] = Box::leak(Box::new([BuiltinNative { hash: 0xDEAD_BEEF, stage: Stage::Compute, expected_binds: expected, nvidia_only: true, dxil: b"DXBCfake" }]));
        assert_eq!(Builtins::new(list, None, true).builtin_native(0xDEAD_BEEF, Stage::Compute, fake_binds), Some(&b"DXBCfake"[..]));
        assert!(Builtins::new(list, Some("0"), true).builtin_native(0xDEAD_BEEF, Stage::Compute, fake_binds).is_none());
        assert!(Builtins::new(list, None, false).builtin_native(0xDEAD_BEEF, Stage::Compute, fake_binds).is_none());
        assert!(non_nv.builtin_native(sample.hash, sample.stage, b"anything").is_none());
    }

    #[test]
    fn mesh_2ee0_override_is_disabled_by_default_and_opt_in() {
        const SYNTH: [BuiltinNative; 1] = [BuiltinNative {
            hash: MESH_2EE0,
            stage: Stage::Mesh,
            expected_binds: "af1349b9f5f9a1a6", // blake3::hash(b"")
            nvidia_only: false,
            dxil: include_bytes!("../../shaders/native_overrides/2ee026ab4e20bbd5.mesh.dxil"),
        }];
        let mut builtins = Builtins::new(&SYNTH, None, false);
        assert!(!builtins.mesh_2ee0);
        assert!(builtins.builtin_native(MESH_2EE0, Stage::Mesh, b"").is_none());
        builtins.mesh_2ee0 = true;
        let code = builtins.builtin_native(MESH_2EE0, Stage::Mesh, b"").expect("2ee0 override should load when opted in");
        assert_eq!(code, SYNTH[0].dxil);
        assert_ne!(named_by(BUILTIN_NATIVE, true, false), named_by(BUILTIN_NATIVE, true, true));
        for yes in ["1", "on", "true", "yes", " TRUE "] {
            assert!(opt_in(Some(yes)), "{yes}");
        }
        for no in [None, Some(""), Some("0"), Some("off"), Some("false"), Some("no")] {
            assert!(!opt_in(no), "{no:?}");
        }
    }

    /// (a) Every program of the real pack reads, as a program of its stage, and its code is one whole container.
    #[test]
    #[ignore = "needs the pack of the game's programs"]
    fn every_finished_program_reads() {
        let began = std::time::Instant::now();
        let pack = Pack::open(&real()).unwrap();
        let opened = began.elapsed();
        let mut count = std::collections::BTreeMap::new();
        let mut refused = Vec::new();
        for (hash, stage) in pack.programs() {
            match pack.program(hash, stage) {
                Ok(p) => {
                    let len = u32::from_le_bytes(p.code[24..28].try_into().unwrap()) as usize;
                    assert!(p.code.starts_with(b"DXBC") && len == p.code.len(), "{hash:016x}");
                    *count.entry(stage).or_insert(0) += 1;
                }
                Err(e) => refused.push(e),
            }
        }
        for (hash, stage, form) in pack.seconds() {
            match pack.second(hash, stage, form).unwrap() {
                Ok(p) => {
                    assert!(super::super::rootsig::build(&[(stage, &p.bindings)], false).is_ok(), "{hash:016x}, form {form}");
                    println!("second form {form}: {hash:016x} {}, {} bytes", name(stage), p.code.len());
                }
                Err(e) => refused.push(format!("form {form}: {e}")),
            }
        }
        println!("opened in {opened:?}, all read after {:?}: {count:?}; refused: {refused:?}", began.elapsed());
        assert!(refused.is_empty());
        assert_eq!(count.values().sum::<usize>(), pack.programs().count());
    }
}
