use super::super::super::{Made, boxed};
use super::super::{CLOSE, TABLE, VertexView};
use super::*;
use crate::draw::IndexView;

/// A context with everything a draw can take, and a stand-in for the
/// engine's flush that calls the list's own methods.
struct Engine {
    ctx: Vec<u64>,
    list: Box<List>,
    _record: Box<[u64; 32]>,
    _buffers: Box<[[u64; 8]; 3]>,
    /// A fault of the stand-in, for a test to see it found.
    fault: Fault,
    /// Times the stand-in ran.
    ran: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    Table,
    OtherViewport,
    Remembers,
    ListHeader,
    TwoDraws,
}

const CONSTANT_BIT: u64 = 1 << 36;
const VIEW_BIT: u64 = 1 << 37;
const INDEX_BIT: u64 = 1 << 24;
const VERTEX_BIT: u64 = 1 << 25;
const FIXED_BIT: u64 = 1 << 26;

impl Engine {
    fn new(salt: u8) -> Engine {
        let mut list = boxed(0, std::ptr::null(), Made::Front);
        list.thin.get_mut().unwrap().begin(0, std::ptr::null());
        let mut e = Engine {
            ctx: vec![0; 0x48000 / 8],
            list,
            _record: Box::new([0; 32]),
            _buffers: Box::new([[0; 8]; 3]),
            fault: Fault::None,
            ran: 0,
        };
        let c = e.at();
        let record = (&raw mut *e._record) as usize;
        // SAFETY: all inside the vectors and boxes above, which stay.
        unsafe {
            // Constants at 1 (5 of them), shader views at 2 and 3, one
            // unordered at 4; `salt` keeps the tests' kinds apart.
            put(record + ROOTS, [1u8, 5, 2, 2, 4, 1]);
            put(record, salt);
            put(c + at::LAYOUT, record);
            put(c + at::LIST, &raw const *e.list as usize);
            for (i, b) in e._buffers.iter_mut().enumerate() {
                let b = (&raw mut *b) as usize;
                put(b + 0x38, 0x1000_0000u64 * (i as u64 + 1));
                put(b + 8, 300u32);
                // (The upper bits of the word are not the stride's.)
                put(b + 0xc, 0xa000u16 | [2, 16, 24][i]);
                match i {
                    0 => put(c + at::INDEX, b),
                    // The place between them is empty.
                    _ => put(c + at::VERTEX + 16 * (i - 1), b),
                }
            }
            put(c + at::VERTEX_COUNT, 3u32);
            put(c + at::VERTEX_PLACE, 32u64 << 32 | 16);
            put(c + at::VERTEX_PLACE + 16, 24u64);
            put(c + at::VIEWPORT, [0f32, 0., 1920., 1080., 0., 1.]);
            put(c + at::SCISSOR, [100i32, 50, 4000, 600]);
            put(c + at::BLEND_FACTOR, [0.25f32, 0.5, 0.75, 1.]);
            put(c + at::STENCIL, 0x1234u32);
            put(c + at::QUAD_MASK, u64::MAX);
            put(c + at::TOPOLOGY, 4u8);
            for i in 0..5 {
                put(c + at::CONSTANTS + 4 * i, 0xaa00 + i as u32);
            }
            put(c + at::SHADER, [0x2000u64, 0x3000]);
            put(c + at::UNORDERED, 0x4000u64);
        }
        e
    }

    fn at(&mut self) -> usize {
        self.ctx.as_mut_ptr() as usize
    }

    fn this(&self) -> This {
        (&raw const *self.list).cast()
    }

    fn raise(&mut self, bits: u64) {
        let c = self.at();
        // SAFETY: inside the context.
        unsafe { put(c + at::PENDING, get::<u64>(c + at::PENDING) | bits) };
    }

    /// The flush and the draw, as the engine makes them.
    fn flush(c: usize, this: This, call: Call, fault: Fault) -> u64 {
        // SAFETY: the context of a test.
        unsafe {
            let [pending, draw, dispatch] = [at::PENDING, at::DRAW_BITS, at::DISPATCH_BITS].map(|p| get::<u64>(c + p));
            let bits = draw | pending & DRAW_MASK;
            put(c + at::DISPATCH_BITS, dispatch | pending & DISPATCH_MASK | if bits & SHARED != 0 { SHARED } else { 0 });
            put(c + at::PENDING, 0u64);
            put(c + at::DRAW_BITS, 0u64);
            put(c + at::WORKED, 1u8);
            if bits & FIXED_BIT != 0 {
                super::super::topology(this, 4);
                super::super::stencil_ref(this, 0x34);
                super::super::depth_bounds(this, 0., 1.);
                super::super::quad_mask(this, u64::MAX);
                super::super::blend_factor(this, &[0.25, 0.5, 0.75, 1.]);
                let mut view = get::<windows::Win32::Graphics::Direct3D12::D3D12_VIEWPORT>(c + at::VIEWPORT);
                view.Width -= if fault == Fault::OtherViewport { 1. } else { 0. };
                super::super::viewports(this, 1, &view);
                let rect = windows::Win32::Foundation::RECT { left: 100, top: 50, right: 1920, bottom: 650 };
                super::super::scissors(this, 1, &rect);
            }
            if bits & VERTEX_BIT != 0 {
                let views: [[u64; 2]; 2] =
                    [[0x2000_0020, (300 * 16 - 32) | 16 << 32], [0x3000_0000, 300 * 24 | 24 << 32]];
                super::super::vertex_buffers(this, 0, 2, views.as_ptr().cast::<VertexView>());
            }
            if bits & INDEX_BIT != 0 {
                let view: [u64; 2] = [0x1000_0000, 600 | 57 << 32];
                super::super::index_buffer(this, view.as_ptr().cast::<IndexView>());
            }
            if bits & CONSTANT_BIT != 0 {
                super::super::graphics_constants(this, 1, 5, (c + at::CONSTANTS) as *const u32, 0);
            }
            if bits & VIEW_BIT != 0 {
                super::super::graphics_srv(this, 2, get(c + at::SHADER));
                super::super::graphics_srv(this, 3, get(c + at::SHADER + 8));
                super::super::graphics_uav(this, 4, get(c + at::UNORDERED));
            }
            match fault {
                Fault::Table => super::super::graphics_table(this, 0, 0x99),
                Fault::Remembers => put(c + 0x9000, get::<u64>(c + 0x9000) + 1),
                Fault::ListHeader => put(this as usize + 0x100, get::<u32>(this as usize + 0x100) + 1),
                Fault::TwoDraws => super::super::draw_indexed(this, 3, 1, 0, 0, 0),
                _ => {}
            }
            let instances = if call.one { 1 } else { call.instances };
            super::super::draw_indexed(this, call.count, instances, call.first, call.base, 0);
            7
        }
    }

    fn draw(&mut self, mode: Mode, call: Call) -> u64 {
        let (c, this, fault) = (self.at(), self.this(), self.fault);
        let ran = &mut self.ran;
        // SAFETY: a context and a list of this thread's.
        unsafe {
            draw_as(mode, c, call, || {
                *ran += 1;
                Self::flush(c, this, call, fault)
            })
        }
    }

    /// The words not handed over yet are taken; the list is as after a
    /// dispatch, so nothing repeats what is before it.
    fn words(&mut self) -> Vec<u64> {
        let f = self.list.thin.get_mut().unwrap();
        f.last_command = 0;
        std::mem::take(&mut f.words)
    }

    fn state(&mut self) -> [u64; 4] {
        let c = self.at();
        // SAFETY: inside the context.
        unsafe { [at::PENDING, at::DRAW_BITS, at::DISPATCH_BITS, at::WORKED & !7].map(|p| get::<u64>(c + p)) }
    }

    fn kind(&mut self, one: bool) -> &'static Kind {
        let c = self.at();
        // SAFETY: as above.
        kind(unsafe { Key::of(c, one) }.unwrap()).unwrap()
    }
}

const CALL: Call = Call { one: false, count: 36, instances: 9, first: 12, base: -5 };
const ALL: u64 = CONSTANT_BIT | VIEW_BIT | INDEX_BIT | VERTEX_BIT | FIXED_BIT;

/// The words of one draw with `bits`, by `mode`.
fn one_draw(e: &mut Engine, mode: Mode, bits: u64, call: Call) -> Vec<u64> {
    e.words();
    e.raise(bits);
    e.draw(mode, call);
    e.words()
}

#[test]
fn off_unless_asked_for() {
    for (asked, mode) in [
        (None, Mode::Off),
        (Some(""), Mode::Off),
        (Some("0"), Mode::Off),
        (Some("yes"), Mode::Off),
        (Some("check"), Mode::Check),
        (Some(" 1 "), Mode::On),
        (Some("on"), Mode::On),
    ] {
        assert_eq!(Mode::parse(asked), mode, "{asked:?}");
    }
}

#[test]
fn a_learned_kind_is_written_as_the_engine_writes_it() {
    // Bit 5 is one of the shared: a dispatch needs it raised again.
    for (n, bits) in [ALL | 1 << 5 | 1 << 40 >> 8, CONSTANT_BIT | 3, VIEW_BIT | 3, INDEX_BIT | VERTEX_BIT | 3, 1 << 27].into_iter().enumerate() {
        for call in [CALL, Call { one: true, ..CALL }] {
            let mut e = Engine::new(n as u8);
            for _ in 0..NEEDED {
                one_draw(&mut e, Mode::On, bits, call);
            }
            e.raise(bits);
            let kind = e.kind(call.one);
            assert_eq!(kind.state.load(Relaxed), TRUSTED, "{bits:#x}: {:?}", kind.why.get());
            let ran = e.ran;
            assert_eq!(ran, NEEDED);
            let (mut ours, mut theirs) = (0, 0);
            for i in 0..2000u32 {
                // Other values each time, which the kind does not hang on.
                let c = e.at();
                // SAFETY: inside the context.
                unsafe {
                    put(c + at::CONSTANTS + 8, i);
                    put(c + at::SHADER + 8, u64::from(i) << 8);
                    put(c + at::DISPATCH_BITS, u64::from(i & 1) << 33);
                    put(c + at::WORKED, 0u8);
                }
                let call = Call { count: 3 * i, first: i, ..call };
                let before = e.ran;
                let made = one_draw(&mut e, Mode::On, bits, call);
                let left = e.state();
                if e.ran == before { ours += 1 } else { theirs += 1 }
                // The same draw by the stand-in alone.
                // SAFETY: as above.
                unsafe {
                    put(c + at::DISPATCH_BITS, u64::from(i & 1) << 33);
                    put(c + at::WORKED, 0u8);
                }
                let expected = one_draw(&mut e, Mode::Off, bits, call);
                assert_eq!(made, expected, "{bits:#x} {i}");
                assert_eq!(left, e.state());
                e.ran = before;
            }
            // Compared after 1, 2, 4 .. 256 of ours, then every 256.
            assert!((10..20).contains(&theirs), "{theirs}");
            assert_eq!(ours + theirs, 2000);
            assert_eq!(kind.state.load(Relaxed), TRUSTED);
        }
    }
}

#[test]
fn checking_never_makes_a_draw() {
    let mut e = Engine::new(20);
    for i in 0..NEEDED + 200 {
        one_draw(&mut e, Mode::Check, ALL | 1 << 28, CALL);
        assert_eq!(e.ran, i + 1);
    }
    e.raise(ALL | 1 << 28);
    assert_eq!(e.kind(false).state.load(Relaxed), TRUSTED);
}

#[test]
fn whatever_is_not_understood_stays_the_engines() {
    for (n, fault) in
        [Fault::Table, Fault::OtherViewport, Fault::Remembers, Fault::ListHeader, Fault::TwoDraws].into_iter().enumerate()
    {
        let bits = ALL | 1 << 29 | (n as u64) << 16;
        let mut e = Engine::new(30);
        e.fault = fault;
        for _ in 0..NEEDED + 50 {
            let words = one_draw(&mut e, Mode::On, bits, CALL);
            assert!(!words.is_empty());
        }
        e.raise(bits);
        let kind = e.kind(false);
        assert_eq!(kind.state.load(Relaxed), REFUSED, "fault {n}");
        assert!(kind.why.get().is_some());
        assert_eq!(e.ran, NEEDED + 50);
        // For good, though the fault goes away.
        e.fault = Fault::None;
        for _ in 0..NEEDED + 50 {
            one_draw(&mut e, Mode::On, bits, CALL);
        }
        assert_eq!(e.ran, 2 * (NEEDED + 50));
    }
}

#[test]
fn a_trusted_kind_that_turns_out_different_is_given_back() {
    let bits = ALL | 1 << 30;
    let mut e = Engine::new(40);
    for _ in 0..NEEDED + 10 {
        one_draw(&mut e, Mode::On, bits, CALL);
    }
    assert!(e.ran < NEEDED + 10);
    e.fault = Fault::OtherViewport;
    for _ in 0..2 * FURTHEST {
        one_draw(&mut e, Mode::On, bits, CALL);
    }
    let ran = e.ran;
    for _ in 0..100 {
        one_draw(&mut e, Mode::On, bits, CALL);
    }
    assert_eq!(e.ran, ran + 100);
}

#[test]
fn callbacks_barriers_and_other_lists_are_the_engines() {
    let bits = ALL | 1 << 31;
    let mut e = Engine::new(50);
    for _ in 0..NEEDED + 10 {
        one_draw(&mut e, Mode::On, bits, CALL);
    }
    let c = e.at();
    let list = e.this() as usize;
    let left = |e: &mut Engine| {
        let ran = e.ran;
        for _ in 0..5 {
            one_draw(e, Mode::On, bits, CALL);
        }
        assert_eq!(e.ran, ran + 5);
    };
    // SAFETY: inside the context.
    unsafe {
        put(c + at::GROUPS, 1u32);
        left(&mut e);
        put(c + at::GROUPS, 0u32);
        e.raise(CALL_BACK);
        let ran = e.ran;
        one_draw(&mut e, Mode::On, bits, CALL);
        assert_eq!(e.ran, ran + 1);
        // (A closed list takes nothing from either.)
        e.list.thin.get_mut().unwrap().closed = true;
        left(&mut e);
        e.list.thin.get_mut().unwrap().closed = false;
        put(c + at::LIST, list);
        // With no index buffer it is another kind, with nothing to make a
        // view of.
        put(c + at::INDEX, 0usize);
        left(&mut e);
    }
}

#[test]
fn a_command_left_out_as_a_repeat_teaches_nothing() {
    // The first thing the flush sends repeats what the list has last: the
    // words lack it, and the kind must not be learned without it.
    let mut e = Engine::new(60);
    let (c, this) = (e.at(), e.this());
    let bits = 1 << 16 | 1 << 27;
    let key = {
        e.raise(bits);
        // SAFETY: the test's context.
        unsafe { Key::of(c, false) }.unwrap()
    };
    let kind = kind(key).unwrap();
    super::super::stencil_ref(this, 0x34);
    // SAFETY: a context and a list of this thread's.
    unsafe {
        watched(c, this, &CALL, kind, || {
            super::super::stencil_ref(this, 0x34);
            Engine::flush(c, this, CALL, Fault::None)
        });
    }
    assert!(kind.pieces.get().is_none());
    assert_eq!(kind.agreed.load(Relaxed), 0);
}

#[test]
fn a_draw_that_crosses_a_chunk_is_whole() {
    let bits = ALL | 1 << 27 | 1 << 28;
    let mut e = Engine::new(70);
    for _ in 0..NEEDED {
        one_draw(&mut e, Mode::On, bits, CALL);
    }
    // Far more than a chunk, all in order, whoever made them.
    e.words();
    let recording = e.list.thin.get_mut().unwrap().recording.clone().unwrap();
    super::super::held(&recording.inner).scheduled = true;
    for _ in 0..100 {
        e.raise(bits);
        e.draw(Mode::On, CALL);
    }
    let mut all: Vec<u64> = super::super::held(&recording.inner).chunks.concat();
    all.extend(e.words());
    let draws = commands(&all).filter(|(op, _)| *op == Plain::DRAW_INDEXED as u64).count();
    assert_eq!(draws, 100);
    assert!(commands(&all).all(|(op, _)| op != TABLE && op != CLOSE));
    assert_eq!(commands(&all).map(|(_, a)| 1 + a.len()).sum::<usize>(), all.len());
}
