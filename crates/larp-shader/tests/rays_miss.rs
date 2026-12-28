//! The console's ray-tracing node test on a host without ray queries
//! (`emit::sites::set_host_rays_miss`): the translation reads no node, so
//! every walk ends at once with nothing hit.
//!
//! A test file of its own: the setting is the process's.

use larp_shader::dxbc::Container;
use larp_shader::native::{ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource};
use larp_shader::{emit, io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;

fn s_load_dwordx4(dst: u32, base: u32, offset: u32) -> [u32; 2] {
    [0x3D << 26 | 0x02 << 18 | dst << 6 | (base >> 1), 125 << 25 | offset]
}

fn v_mov(dst: u32, src: u32) -> u32 {
    0x7E00_0200 | dst << 17 | src
}

/// `image_bvh_intersect_ray v[16:19], v[0:10], s[srsrc:srsrc+3]`.
fn image_bvh_intersect_ray(srsrc: u32) -> [u32; 2] {
    const OPCODE: u32 = 0xE6;
    [0x3C << 26 | (OPCODE & 0x7F) << 18 | 1 << 15 | 0xF << 8 | OPCODE >> 7, (srsrc >> 2) << 16 | 16 << 8]
}

/// One node test of a pointer from a root constant (box or triangle, unknown to
/// the translator), its four results stored.
fn translated() -> Vec<u8> {
    // The table's address: its high half as the title's code sets it.
    let mut words = vec![0xBE80_0000 | 5 << 16 | 0x03 << 8 | 0x80];
    words.extend(s_load_dwordx4(8, 4, 0));
    words.extend(s_load_dwordx4(12, 4, 16));
    // The node pointer, then the ray.
    words.extend((0..11).map(|v| v_mov(v, v % 4)));
    words.extend(image_bvh_intersect_ray(8));
    // buffer_store_dwordx4 v[16:19], off, s[12:15], 0
    words.extend([0x38 << 26 | 0x1E << 18, 0x80 << 24 | (12 >> 2) << 16 | 16 << 8]);
    words.push(S_ENDPGM);

    let param = |root, slot, sgprs, user_data| RootParam { root, table_offset_dwords: 0, sgprs, base_register: 0, user_data, slot };
    let used = |kind, table_offset_dwords| UsedResource {
        kind,
        root: RootType::Table,
        table_offset_dwords,
        lower_bound: 0,
        stride: 0,
        dwords: 4,
        user_data: 4,
        slot: 1,
    };
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 20,
        layout: vec![param(RootType::Constants, 0, 4, 0), param(RootType::Table, 1, 1, 4)],
        used: vec![used(ResourceType::Srv, 0), used(ResourceType::Uav, 4)],
        io: StageIo::Cs(ComputeIo { rsrc2: 5 << 1, threads: [1, 1, 1] }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    assert_eq!(res.bvh.len(), 1, "the program tests one node");
    let io = io::raise(&p, &native).expect("io::raise");
    let c = Container { digest: [0; 16], version: (0, 0), size: 0, parts: Vec::new(), raw: &[] };
    let shader = emit::emit(&c, &native, &p, &st, &io, &res).expect("emit");
    if let Ok(mut v) = emit::validator::Validator::load(emit::validator::Validator::default_path().as_deref()) {
        v.validate(&mut shader.dxil.clone()).expect("DXIL validation");
    }
    shader.dxil
}

#[test]
fn a_missed_node_test_reads_no_node() {
    let walks = translated();
    emit::sites::set_host_rays_miss(true);
    let misses = translated();
    emit::sites::set_host_rays_miss(false);
    if let Some(dir) = std::env::var_os("RAYS_MISS_OUT") {
        std::fs::write(std::path::Path::new(&dir).join("walks.dxil"), &walks).unwrap();
        std::fs::write(std::path::Path::new(&dir).join("misses.dxil"), &misses).unwrap();
    }
    // The tests of four boxes and of a triangle are most of the program.
    assert!(misses.len() * 2 < walks.len(), "{} bytes with misses, {} with walks", misses.len(), walks.len());
    assert_eq!(translated(), walks, "a host with ray queries gets what it had");
}
