//! The camera's constants, which of what was told fits a picture, and the program that makes the guides, on the card.
use super::super::testgpu::{Gpu, committed};
use super::super::textures::Textures;
use super::*;

#[test]
fn v7_rr_requires_user_choice_capability_and_no_actual_failure() {
    for mask in 0..8 {
        assert_eq!(selected(mask & 1 != 0, mask & 2 != 0, mask & 4 != 0), mask == 3);
    }
}

const PITCH: u32 = 256;
const SIZE: [u32; 2] = [32, 16];

/// A camera's constants: turned about the vertical axis, moved by parts of a pixel.
fn constants(angle: f32, jitter: [f32; 2], near: f32) -> [u8; VIEW] {
    let (s, c) = angle.sin_cos();
    let mut words = [0f32; VIEW / 4];
    let turned = [[c, 0.0, s, 0.0], [0.0, 1.0, 0.0, 0.0], [-s, 0.0, c, 0.0], [0.0, 0.0, 0.0, 1.0]];
    for (r, row) in turned.iter().enumerate() {
        for (k, v) in row.iter().enumerate() {
            words[4 * r + k] = *v;
            words[32 + 4 * k + r] = *v;
        }
    }
    (words[16], words[21]) = (1.5, 2.5);
    (words[24], words[25], words[27], words[30]) = (jitter[0], jitter[1], -1.0, near);
    words[48..51].copy_from_slice(&[-10.0, -20.0, -30.0]);
    let mut bytes = [0; VIEW];
    bytes.chunks_exact_mut(4).zip(words).for_each(|(b, w)| b.copy_from_slice(&w.to_le_bytes()));
    bytes
}

#[test]
fn a_camera_is_known_by_its_constants() {
    let view = View::of(&constants(0.5, [0.01, -0.02], 0.1)).unwrap();
    assert_eq!((view.eye, view.jitter), ([10.0, 20.0, 30.0], [0.01, -0.02]));
    assert_eq!((view.projection[2], view.projection[3]), ([0.0, 0.0, 0.0, -1.0], [0.0, 0.0, 0.1, 0.0]));
    // Where it is comes out as nought.
    let m = view.of_world();
    let at: Vec<f32> = (0..3).map(|c| (0..3).map(|r| view.eye[r] * m[r][c]).sum::<f32>() + m[3][c]).collect();
    assert!(at.iter().all(|v| v.abs() < 1e-4), "{at:?}");
    // Its moves, in pixels: x the other way round.
    assert!(view.moved([-0.01 * 0.5 * 200.0, -0.02 * 0.5 * 100.0], [200, 100]) && !view.moved([1.0, 1.0], [200, 100]));
    for broken in [0, 16, 27, 32] {
        let mut bytes = constants(0.5, [0.0; 2], 0.1);
        bytes[4 * broken..4 * broken + 4].copy_from_slice(&7f32.to_le_bytes());
        assert_eq!(View::of(&bytes).is_none(), broken != 16, "word {broken}");
    }
    assert_eq!(View::of(&[0; VIEW]), None);
}

/// Textures as the engine has them; `flags`: a target, depth, written by shaders.
fn made(all: &Textures, object: usize, [width, height]: [u32; 2], format: u32, flags: u32) -> Arc<Tex> {
    all.of(object, &[3, 0, 0, 0, width, 0, height, 1 | 1 << 16, format, 1, 0, 0, flags, 0]).unwrap()
}

fn fill(gpu: &Gpu, tex: &Tex, format: DXGI_FORMAT, bytes: usize, texel: impl Fn(u32, u32) -> u32) {
    let mut rows = vec![0u8; (PITCH * SIZE[1]) as usize];
    for y in 0..SIZE[1] {
        for x in 0..SIZE[0] {
            let at = (y * PITCH) as usize + x as usize * bytes;
            rows[at..at + bytes].copy_from_slice(&texel(x, y).to_le_bytes()[..bytes]);
        }
    }
    let buffer = committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, rows.len() as u64, D3D12_RESOURCE_FLAG_NONE);
    gpu.write_buffer(&buffer, 0, &rows);
    gpu.copy_rows(&tex.resource, &buffer, format, SIZE, PITCH, true);
}

fn half(h: u16) -> f32 {
    let (e, m) = (i32::from(h >> 10 & 31), f32::from(h & 0x3ff));
    let v = if e == 0 { m * 2f32.powi(-24) } else { (1024.0 + m) * 2f32.powi(e - 25) };
    if h >> 15 != 0 { -v } else { v }
}

#[test]
fn what_was_told_becomes_the_guides_of_the_picture_it_fits() {
    let Some(gpu) = Gpu::get() else { return };
    let all = Textures::new(&gpu.device).unwrap();
    let [colour, facing, head_on] = [0x100usize, 0x200, 0x300].map(|o| made(&all, o, SIZE, 28, 5));
    let (depth, vectors) = (made(&all, 0x400, SIZE, 20, 2), made(&all, 0x500, SIZE, 34, 5));
    let half_size = SIZE.map(|s| s / 2);
    let far = made(&all, 0x600, half_size, 10, 5);
    let (light, through) = (made(&all, 0x700, SIZE, 61, 5), made(&all, 0x800, SIZE, 61, 5));
    let view = View::of(&constants(0.0, [0.0; 2], 0.1)).unwrap();
    let wanted = Wanted { render: SIZE, jitter: [0.0; 2], depth: &depth, vectors: &vectors, hdr: true, vectors_at_output: false };

    // The more is told, the later it fails.
    let mut told = Told::default();
    let why = |told: &Told, w: &Wanted, now| look(told, w, now).err().map(|m| m.why).unwrap_or_default();
    assert!(why(&told, &wanted, 100).contains("surfaces are not found"));
    let weak = |t: &Arc<Tex>| Arc::downgrade(t);
    told.surfaces.push_back(Surfaces { frame: 100, depth: depth.id, size: SIZE, textures: [weak(&colour), weak(&facing), weak(&head_on)] });
    // (Without a camera it goes on.)
    assert!(look(&told, &wanted, 100).is_ok_and(|f| f.view.is_none() && f.mirrored.is_none()));
    let other = View { jitter: [0.5, 0.5], ..view };
    for (frame, view) in [(99, view), (100, other)] {
        told.cameras.push_back(Camera { frame, depth: depth.id, size: SIZE, drawn: true, view });
    }
    crate::render::rr_hit::tests::keep(Some((&far.resource, DXGI_FORMAT_R16G16B16A16_FLOAT, half_size)), depth.id, 100);
    let late = look(&told, &wanted, 100 + FRESH + 1).err().unwrap();
    assert!(late.why.contains("no surfaces") && late.since == Some(FRESH + 1));
    assert!(why(&told, &Wanted { hdr: false, ..wanted }, 100).contains("light"));
    // (Of a frame long ago it does not count.)
    assert!(look(&told, &wanted, 105).is_ok_and(|f| f.mirrored.is_none()));
    let found = look(&told, &wanted, 100).unwrap();
    // The camera that moved the picture so, not the last one.
    assert!(found.view == Some(view) && found.textures().count() == 3 && found.mirrored.is_some());

    // Along (1, 0, 0): the lower twelve bits are x. (Red: how smooth.) A sky in the first row; a surface of its own kind in the last.
    fill(&gpu, &colour, DXGI_FORMAT_R8G8B8A8_UNORM, 4, |_, y| match y {
        0 => 0,
        15 => 0x1300_00ff,
        _ => 0xff00_00ff,
    });
    fill(&gpu, &facing, DXGI_FORMAT_R8G8B8A8_UNORM, 4, |x, y| match (x, y) {
        (_, 0) => 0,
        (16.., _) => (0x800 << 12 | 0xfff) << 8 | 0x40,
        _ => (0x800 << 12 | 0xfff) << 8 | 0xc0,
    });
    fill(&gpu, &head_on, DXGI_FORMAT_R8G8B8A8_UNORM, 4, |_, y| if y == 0 { 0 } else { 0xff40_4080 });
    // Ten metres everywhere, thirty beyond a step in depth; one that is no number.
    let distance = |x: u32, y: u32| if x >= 6 { 30.0 } else if (x, y) == (1, 4) { f32::NAN } else { -10.0 };
    let rows: Vec<u8> = (0..half_size[1])
        .flat_map(|y| {
            let mut row: Vec<u8> = (0..half_size[0]).flat_map(|x| [number(distance(x, y)), 0, 0, 0]).flat_map(u16::to_le_bytes).collect();
            row.resize(PITCH as usize, 0);
            row
        })
        .collect();
    let buffer = committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, rows.len() as u64, D3D12_RESOURCE_FLAG_NONE);
    gpu.write_buffer(&buffer, 0, &rows);
    gpu.copy_rows(&far.resource, &buffer, DXGI_FORMAT_R16G16B16A16_FLOAT, half_size, PITCH, true);
    fill(&gpu, &depth, DXGI_FORMAT_R32_TYPELESS, 4, |x, _| if x < 12 { 0.01f32 } else { 0.001 }.to_bits());
    fill(&gpu, &light, DXGI_FORMAT_R8_UNORM, 1, |x, _| if x < 4 { 51 } else { 0 });
    fill(&gpu, &through, DXGI_FORMAT_R8_UNORM, 1, |_, y| if y < 4 { 102 } else { 0 });
    let color = made(&all, 0x900, SIZE, 26, 5);
    let beside = Beside { color: &color, masks: [Some(&light), Some(&through)], planes: [1000.0, 0.1], inverted: true };
    let mut guides = None;
    let mut pins = Vec::new();
    gpu.run(|l| guides = Some(super::guides(&gpu.device, l, &found, SIZE, &beside, &mut pins).unwrap()));
    assert_eq!(pins.len(), 1);
    let read = |t: &ID3D12Resource, format: DXGI_FORMAT, bytes: u32| {
        let buffer = committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, (PITCH * SIZE[1]).into(), D3D12_RESOURCE_FLAG_NONE);
        gpu.copy_rows(t, &buffer, format, SIZE, PITCH, false);
        let rows = gpu.read_buffer(&buffer, 0, (PITCH * SIZE[1]).into());
        move |x: u32, y: u32| -> Vec<f32> {
            let at = (y * PITCH + x * bytes) as usize;
            rows[at..at + bytes as usize].chunks_exact(2).map(|b| half(u16::from_le_bytes([b[0], b[1]]))).collect()
        }
    };
    let near = |a: &[f32], b: &[f32]| a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 2e-3);
    let Guides { surfaces: [colours, mirrors, faces, hits], mask } = guides.unwrap();
    let (colours, mirrors, faces) = (read(&colours, FORMATS[0], 8), read(&mirrors, FORMATS[1], 8), read(&faces, FORMATS[2], 8));
    let hits = read(&hits, FORMATS[3], 2);
    assert!(near(&colours(5, 0), &[0.5, 0.5, 0.5, 1.0]) && near(&mirrors(5, 0), &[0.0, 0.0, 0.0, 1.0]) && near(&faces(5, 0), &[0.0; 4]) && hits(5, 0)[0] == 64.0);
    assert!(near(&colours(5, 5), &[1.0, 0.0, 0.0, 1.0]), "{:?}", colours(5, 5));
    assert!(near(&faces(5, 5), &[1.0, 0.0, 0.0, 1.0 - 192.0 / 255.0]), "{:?}", faces(5, 5));
    // Coloured as the engine has it, but grey for what has no colour of its own there.
    let (m, grey) = (mirrors(5, 5), mirrors(5, 15));
    assert!(m[0] > m[1] && m[1] == m[2] && m[1] > 0.0 && m[0] < 1.0, "{m:?}");
    assert!(grey[0] == grey[1] && grey[1] == grey[2] && (grey[0] - m[0]).abs() < 0.1, "{grey:?} {m:?}");
    // What lies around it of the same surface, not what is behind the step, nor the one that is no number; nothing where it is rough.
    let all = [hits(5, 5)[0], hits(3, 9)[0], hits(11, 9)[0], hits(13, 9)[0], hits(20, 9)[0]];
    assert!(all.iter().zip([10.0, 10.0, 10.0, 30.0, 64.0]).all(|(a, b)| (a - b).abs() < 0.05), "{all:?}");
    let buffer = committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, (PITCH * SIZE[1]).into(), D3D12_RESOURCE_FLAG_NONE);
    gpu.copy_rows(&mask.unwrap(), &buffer, DXGI_FORMAT_R8_UNORM, SIZE, PITCH, false);
    let mask = gpu.read_buffer(&buffer, 0, (PITCH * SIZE[1]).into());
    assert_eq!([(0, 0), (0, 8), (8, 0), (8, 8)].map(|(x, y)| mask[(y * PITCH + x) as usize]), [102, 51, 102, 0]);
    crate::render::rr_hit::tests::keep(None, 0, 0);
    assert!(gpu.complaints().is_empty(), "{:?}", gpu.complaints());
}

/// A number of sixteen bits (those that are ordinary, and none).
fn number(v: f32) -> u16 {
    if v.is_nan() {
        return 0x7e00;
    }
    let bits = v.to_bits();
    (bits >> 16 & 0x8000) as u16 | (((bits >> 23 & 0xff) as i32 - 112) as u16) << 10 | (bits >> 13 & 0x3ff) as u16
}

#[test]
fn the_engine_s_filters_stay_unless_the_variable_leaves_them_out() {
    assert_eq!(["", "1", "0", " Reflections "].map(left_out), [[false; 2], [false; 2], [true; 2], [true, false]]);
    assert_eq!([near_and_far([1000.0, 0.1]), near_and_far([0.0, 1.0]), near_and_far([0.1, f32::INFINITY])], [Some([0.1, 1000.0]), None, None]);
}

#[test]
fn wave_d2_rr_water_glass_motion_and_sparkle_pass_live_gpu_debug() {
    let Some(gpu) = Gpu::get() else { return };
    let all = Textures::new(&gpu.device).unwrap();
    let [colour, facing, head_on] = [0x2100usize, 0x2200, 0x2300].map(|o| made(&all, o, SIZE, 28, 5));
    let depth = made(&all, 0x2400, SIZE, 40, 2);
    let vectors = made(&all, 0x2500, SIZE, 34, 5);
    let color = made(&all, 0x2600, SIZE, 26, 5);
    let water_surf = made(&all, 0x2700, SIZE, 28, 5);
    let water_deep = made(&all, 0x2800, SIZE, 41, 5);
    let water_far = made(&all, 0x2900, SIZE, 34, 5);
    let water_owner = made(&all, 0x2A00, SIZE, 42, 5);
    let glass_layer = made(&all, 0x2B00, SIZE, 17, 5);
    let glass_far = made(&all, 0x2C00, SIZE, 34, 5);
    let glass_owner = made(&all, 0x2D00, SIZE, 42, 5);

    fill(&gpu, &colour, DXGI_FORMAT_R8G8B8A8_UNORM, 4, |_, _| 0x0080_8080);
    // Alternating tilted normals on right half (`0x980`/`0x680` -> dot ~0.90 > 0.6) to exercise guides.hlsl sparkle_roughness!
    fill(&gpu, &facing, DXGI_FORMAT_R8G8B8A8_UNORM, 4, |x, y| {
        let oct = if x < 16 {
            0x800 << 12 | 0x800
        } else if (x + y) % 2 == 0 {
            0x800 << 12 | 0x980
        } else {
            0x800 << 12 | 0x680
        };
        (oct << 8) | 0xe0
    });
    fill(&gpu, &head_on, DXGI_FORMAT_R8G8B8A8_UNORM, 4, |_, _| 0xff40_4040);
    // Put a sharp depth discontinuity at (24, 8) (d ~167 m vs surrounding 9.9 m) to verify guides.hlsl depth-edge guard!
    fill(&gpu, &depth, DXGI_FORMAT_R32_TYPELESS, 4, |x, y| {
        if (x, y) == (24, 8) { 0.0005f32.to_bits() } else { 0.01f32.to_bits() }
    });
    // Water in front of opaque depth on top rows.
    fill(&gpu, &water_surf, DXGI_FORMAT_R8G8B8A8_UNORM, 4, |_, y| if y < 6 { (20u32 << 24) | (0x800 << 12) | 0x800 } else { 0 });
    fill(&gpu, &water_deep, DXGI_FORMAT_R32_FLOAT, 4, |_, y| if y < 6 { 0.05f32.to_bits() } else { 0 });
    fill(&gpu, &water_far, DXGI_FORMAT_R16G16_FLOAT, 4, |_, _| 0x4800u32); // 8.0m
    fill(&gpu, &water_owner, DXGI_FORMAT_R32_UINT, 4, |_, _| 1u32);
    // Glass in front of opaque depth on bottom rows (R32G32_UINT = 8 bytes/texel).
    {
        let mut rows = vec![0u8; (PITCH * SIZE[1]) as usize];
        let gdepth = 0.08f32.to_bits();
        let gnorm = (8u32 << 24) | (0x800 << 12) | 0x800;
        for y in 10..SIZE[1] {
            for x in 0..SIZE[0] {
                let at = (y * PITCH + x * 8) as usize;
                rows[at..at + 4].copy_from_slice(&gnorm.to_le_bytes());
                rows[at..at + 8][4..8].copy_from_slice(&gdepth.to_le_bytes());
            }
        }
        let buf = committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, rows.len() as u64, D3D12_RESOURCE_FLAG_NONE);
        gpu.write_buffer(&buf, 0, &rows);
        gpu.copy_rows(&glass_layer.resource, &buf, DXGI_FORMAT_R32G32_UINT, SIZE, PITCH, true);
    }
    fill(&gpu, &glass_far, DXGI_FORMAT_R16G16_FLOAT, 4, |_, _| 0x4400u32); // 4.0m
    fill(&gpu, &glass_owner, DXGI_FORMAT_R32_UINT, 4, |_, _| 0x8000_0001u32);

    let now_view = View::of(&constants(0.0, [0.0; 2], 0.1)).unwrap();
    let prev_view = View::of(&constants(0.02, [0.0; 2], 0.1)).unwrap();
    let found = Found {
        view: Some(now_view),
        surfaces: [colour, facing, head_on],
        mirrored: None,
        depth: depth.clone(),
        water: Some(water::Sea { textures: [water_surf, water_deep, water_far], whose: Some(water_owner), rougher: 0.0 }),
        glass: Some(glass::Pane { layer: glass_layer, far: glass_far, whose: Some(glass_owner) }),
    };
    let beside = Beside { color: &color, masks: [None, None], planes: [1000.0, 0.1], inverted: true };
    let mut pins = Vec::new();
    let mut guides_out = None;
    let mut motion_res = None;
    gpu.run(|list| {
        let guides = super::guides(&gpu.device, list, &found, SIZE, &beside, &mut pins).expect("guides");
        let depth_seen = (&depth.resource, DXGI_FORMAT(depth.view_format(0, false, 0).expect("depth format") as i32));
        super::material_guides(&gpu.device, list, &found, depth_seen, &guides, SIZE, true, &mut pins);
        let from = motion::From { depth: depth_seen, vectors: (&vectors.resource, DXGI_FORMAT_R16G16_FLOAT), guides: &guides };
        motion_res = Some(
            motion::record(&gpu.device, list, from, (&now_view, &prev_view), [16.0, -8.0], SIZE, &mut pins).expect("rr motion"),
        );
        guides_out = Some(guides);
    });
    let guides = guides_out.expect("guides");
    let motion_tex = motion_res.expect("motion");
    assert!(pins.len() >= 4, "expected guides + water + glass + motion descriptor pins, got {}", pins.len());

    // Read back guides.surfaces[2] (normals+roughness R16G16B16A16F), guides.surfaces[3] (hit R16F), and motion (R32G32F).
    let read_f16 = |t: &ID3D12Resource, format: DXGI_FORMAT, bytes: u32| {
        let buf = committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, (PITCH * SIZE[1]).into(), D3D12_RESOURCE_FLAG_NONE);
        gpu.copy_rows(t, &buf, format, SIZE, PITCH, false);
        let rows = gpu.read_buffer(&buf, 0, (PITCH * SIZE[1]).into());
        move |x: u32, y: u32| -> Vec<f32> {
            let at = (y * PITCH + x * bytes) as usize;
            rows[at..at + bytes as usize].chunks_exact(2).map(|b| half(u16::from_le_bytes([b[0], b[1]]))).collect()
        }
    };
    let faces = read_f16(&guides.surfaces[2], FORMATS[2], 8);
    let hits = read_f16(&guides.surfaces[3], FORMATS[3], 2);
    let flat_r = faces(8, 8)[3];
    let bumpy_r = faces(20, 8)[3];
    let edge_r = faces(24, 8)[3];
    if sparkle_level() > 0 {
        assert!(bumpy_r > flat_r + 0.05, "expected sparkle_roughness bump on bumpy wet road: flat={flat_r} bumpy={bumpy_r}");
    }
    // Depth discontinuity guard: (24, 8) must NOT bleed roughness from surrounding nearer neighbors!
    assert!((edge_r - flat_r).abs() < 0.01, "depth discontinuity guard failed: flat={flat_r} edge={edge_r}");
    // Water (y < 6 -> 8.0 m) and glass (y >= 10 -> 4.0 m) wrote real hit distances into guides.surfaces[3].
    assert!((hits(8, 3)[0] - 8.0).abs() < 0.1, "expected water hit ~8.0m, got {}", hits(8, 3)[0]);
    assert!((hits(8, 12)[0] - 4.0).abs() < 0.1, "expected glass hit ~4.0m, got {}", hits(8, 12)[0]);
    // Specular motion output contains finite non-zero camera-rotated vectors on glossy water/glass rows.
    let mbuf = committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, (PITCH * SIZE[1]).into(), D3D12_RESOURCE_FLAG_NONE);
    gpu.copy_rows(&motion_tex, &mbuf, DXGI_FORMAT_R32G32_FLOAT, SIZE, PITCH, false);
    let mrows = gpu.read_buffer(&mbuf, 0, (PITCH * SIZE[1]).into());
    let mv_at = |x: u32, y: u32| -> [f32; 2] {
        let at = (y * PITCH + x * 8) as usize;
        [
            f32::from_le_bytes(mrows[at..at + 4].try_into().unwrap()),
            f32::from_le_bytes(mrows[at + 4..at + 8].try_into().unwrap()),
        ]
    };
    let mv_water = mv_at(8, 3);
    let mv_glass = mv_at(8, 12);
    assert!(mv_water[0].is_finite() && mv_water[1].is_finite() && (mv_water[0].abs() + mv_water[1].abs()) > 1e-4, "water mv={mv_water:?}");
    assert!(mv_glass[0].is_finite() && mv_glass[1].is_finite() && (mv_glass[0].abs() + mv_glass[1].abs()) > 1e-4, "glass mv={mv_glass:?}");

    // Wave D2.4 (`P1-9`): `forget_guides()` must also release RR specular motion outputs cleanly.
    assert!(motion::has_outputs());
    super::forget_guides();
    assert!(!motion::has_outputs(), "forget_guides() must clear RR motion output textures");
    assert!(gpu.complaints().is_empty(), "{:?}", gpu.complaints());
}
