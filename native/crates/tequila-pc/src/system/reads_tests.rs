use super::super::files::tests::{Folder, bytes, stream, threads};
use super::*;

fn read_from(from: Source, stored: usize, packing: Packing, out: &mut [u8]) -> Read {
    Read { from, stored: stored as u32, packing, to: out.as_mut_ptr() as usize, bytes: out.len() as u32 }
}

/// What is urgent goes first, and nothing waits for ever.
#[test]
fn every_kind_gets_its_share() {
    let mut lanes = Lanes::default();
    let mut there = [0; 64];
    let left = Arc::new(Left::default());
    let mut add = |lanes: &mut Lanes, lane: usize, n: usize| {
        let read = read_from(Source::Memory(lane + 1), 64, Packing::None, &mut there);
        lanes.add(lane, (0..n).map(|_| Underway::new(read, left.clone())));
    };
    for lane in [SOMETIME, SOON, URGENT] {
        add(&mut lanes, lane, 100);
    }
    let next = |lanes: &mut Lanes| match lanes.next()?.read.from {
        Source::Memory(at) => Some(at - 1),
        Source::File(..) => None,
    };
    assert_eq!(next(&mut lanes), Some(URGENT));
    let mut taken = [1, 0, 0];
    for _ in 1..42 {
        taken[next(&mut lanes).unwrap()] += 1;
    }
    assert!((30..=33).contains(&taken[URGENT]) && (7..=9).contains(&taken[SOON]) && (2..=3).contains(&taken[SOMETIME]), "{taken:?}");
    // Whoever comes back after a while has not saved up for it.
    while next(&mut lanes).is_some() {}
    add(&mut lanes, SOMETIME, 50);
    for _ in 0..40 {
        next(&mut lanes);
    }
    add(&mut lanes, URGENT, 50);
    let first: Vec<_> = (0..12).filter_map(|_| next(&mut lanes)).collect();
    assert!(first.iter().filter(|&&lane| lane == URGENT).count() >= 10 && first.contains(&SOMETIME) || first.iter().all(|&lane| lane == URGENT), "{first:?}");
}

/// What the engine waits for goes before the oldest, but not for ever; without that, all of it goes in the order it came in.
#[test]
fn what_is_waited_for_goes_first() {
    let mut there = [0; 64];
    let read = read_from(Source::Memory(1), 64, Packing::None, &mut there);
    let lefts: Vec<_> = (0..4).map(|_| Arc::new(Left::default())).collect();
    let fill = |lanes: &mut Lanes| {
        for (n, left) in lefts.iter().enumerate() {
            left.add(3);
            lanes.add(URGENT, (0..3).map(|k| Underway { number: (10 * n + k) as u64, ..Underway::new(read, left.clone()) }));
        }
    };
    let next = |lanes: &mut Lanes| {
        let next = lanes.next()?;
        next.left.one_less(true);
        Some(next.number)
    };
    let mut lanes = Lanes::default();
    fill(&mut lanes);
    assert_eq!(next(&mut lanes), Some(0));
    // (The oldest is asked for as well: that is no reason.)
    [3, 0, 1].iter().for_each(|&n| lefts[n].ask());
    let order: Vec<_> = std::iter::from_fn(|| next(&mut lanes)).collect();
    assert_eq!(order, [30, 31, 32, 1, 10, 11, 12, 2, 20, 21, 22]);
    assert!(lefts.iter().all(|left| left.none() && left.asked.load(SeqCst) == 0));
    // Who asks when all of it is there does not wait.
    lefts[0].ask();
    assert_eq!(lefts[0].asked.load(SeqCst), 0);
    let mut lanes = Lanes { before: ordered(Some(" OFF ")), ..Default::default() };
    fill(&mut lanes);
    lefts[3].ask();
    assert!((0..12).all(|n| next(&mut lanes) == Some(n / 3 * 10 + n % 3)));
    assert!(ordered(None) == Some(0) && ordered(Some("1")) == Some(0));
}

#[test]
fn it_knows_what_is_being_read_into() {
    let mut places = Places::default();
    places.add(0x10_0000, 1, 0x1000);
    places.add(0x10_0000, 2, 0x100);
    places.add(0x100_0000, 3, 5 << 20);
    let any = |places: &Places, at: usize, bytes: usize| places.any_in(at, bytes);
    assert!(any(&places, 0x10_0FFF, 1) && any(&places, 0xF_FFFF, 2) && any(&places, 0, 0x200_0000));
    assert!(!any(&places, 0x10_1000, 0x1000) && !any(&places, 0xF_0000, 0x1_0000));
    assert!(any(&places, 0x14F_FFFF, 1) && !any(&places, 0x150_0000, 0x1000));
    places.remove(0x10_0000, 1);
    assert!(any(&places, 0x10_00FF, 1) && !any(&places, 0x10_0100, 0xF00));
    places.remove(0x10_0000, 2);
    places.remove(0x100_0000, 3);
    assert!(!any(&places, 0, usize::MAX));
}

/// Bytes come from files and from memory, packed or not, and what is behind the end of a stream is nought.
#[test]
fn reads_end_up_in_their_places() {
    threads();
    let folder = Folder::new("reads");
    let says = bytes(50_000, 11);
    let mut all = bytes(333, 12);
    all.extend(stream(&says));
    let n = all.len() - 333;
    let file = folder.file("a.bin", &all).file();
    let (mut a, mut b, mut c, mut d) = (vec![1; 50_000], vec![1; 60_000], vec![1; 50_000], vec![1; 333]);
    let packed = stream(&says);
    let good = now(vec![
        read_from(Source::File(file, 333), n, Packing::Stream, &mut a),
        read_from(Source::File(file, 333), n, Packing::Stream, &mut b),
        read_from(Source::Memory(packed.as_ptr() as usize), packed.len(), Packing::Stream, &mut c),
        read_from(Source::File(file, 0), 333, Packing::None, &mut d),
    ]);
    assert!(good && a == says && c == says && d == all[..333]);
    assert!(b[..50_000] == says && b[50_000..].iter().all(|&byte| byte == 0));
    // One or two are read by whoever asks.
    a.fill(0);
    assert!(now(vec![read_from(Source::File(file, 333), n, Packing::Stream, &mut a)]) && a == says);
}

/// What cannot be read is nought, whoever waits goes on, and it is counted.
#[test]
fn a_read_that_fails_ends_too() {
    threads();
    let folder = Folder::new("fails");
    let mut all = stream(&bytes(5000, 13));
    all[2000] ^= 0x40;
    let file = folder.file("a.bin", &all).file();
    for ask in [1, 5] {
        let mut out = vec![vec![1; 5000]; ask];
        assert!(!now(out.iter_mut().map(|out| read_from(Source::File(file, 0), all.len(), Packing::Stream, out)).collect()));
        assert!(out.iter().flatten().all(|&byte| byte == 0));
    }
    let mut out = vec![1; 100];
    assert!(!now(vec![read_from(Source::File(file, all.len() as u64 - 50), 100, Packing::None, &mut out)]));
    assert!(out.iter().all(|&byte| byte == 0));
}

/// What cannot be read for a moment is read a moment later.
#[test]
fn a_file_that_is_out_of_reach_for_a_moment_is_read_all_the_same() {
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Storage::FileSystem::{LOCKFILE_EXCLUSIVE_LOCK, LockFileEx, UnlockFile};
    threads();
    let folder = Folder::new("moment");
    let all = bytes(20_000, 14);
    let file = folder.file("a.bin", &all).file();
    // Another one's lock on some of it: reads of that fail, others do not.
    let other = std::fs::File::open(folder.0.join("a.bin")).unwrap();
    let locked = std::thread::scope(|s| {
        // SAFETY: a file that is open, and a structure of numbers.
        unsafe {
            let mut place = std::mem::zeroed();
            assert!(LockFileEx(other.as_raw_handle(), LOCKFILE_EXCLUSIVE_LOCK, 0, 10_000, 0, &mut place) != 0);
        }
        let before = crate::system::files::AGAIN.load(Relaxed);
        let mut out = vec![1; 1000];
        assert!(now(vec![read_from(Source::File(file, 15_000), 1000, Packing::None, &mut out)]) && out == all[15_000..16_000]);
        let (tells, begins) = std::sync::mpsc::channel();
        let reader = s.spawn(move || {
            let began = Instant::now();
            tells.send(()).unwrap();
            let mut out = vec![1; 20_000];
            let ok = now(vec![read_from(Source::File(file, 0), 20_000, Packing::None, &mut out)]);
            (ok, out, began.elapsed())
        });
        begins.recv().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(60));
        // SAFETY: as above.
        assert!(unsafe { UnlockFile(other.as_raw_handle(), 0, 0, 10_000, 0) } != 0);
        let (ok, out, took) = reader.join().unwrap();
        assert!(ok && out == all, "it was given up");
        assert!(crate::system::files::AGAIN.load(Relaxed) >= before + 2);
        took
    });
    assert!(locked >= std::time::Duration::from_millis(60), "{locked:?}");
}

/// Many at once from many threads: all of them right, and nothing is left on the way.
#[test]
fn many_threads_ask_at_once() {
    threads();
    let folder = Folder::new("crowd");
    let says = bytes(1 << 20, 14);
    let file = folder.file("a.bin", &says).file();
    std::thread::scope(|scope| {
        for t in 0..6u32 {
            let says = &says;
            scope.spawn(move || {
                let mut out = vec![0u8; 64 * 3000];
                for round in 0..20u32 {
                    out.fill(0);
                    let from = |i: usize| (bytes(4, t * 1000 + round * 70 + i as u32)[1] as usize * 3989 + i * 7) % ((1 << 20) - 3000);
                    let left = Arc::new(Left::default());
                    let reads: Vec<_> = out.chunks_mut(3000).enumerate().map(|(i, out)| read_from(Source::File(file, from(i) as u64), 3000, Packing::None, out)).collect();
                    left.add(reads.len());
                    let first = reads[0].to;
                    start((t % 3) as usize, reads.into_iter().map(|read| Underway::new(read, left.clone())).collect());
                    left.wait();
                    assert!(!into(first, 64 * 3000), "round {round}");
                    for (i, out) in out.chunks(3000).enumerate() {
                        assert!(out == &says[from(i)..from(i) + 3000], "thread {t}, round {round}, read {i}");
                    }
                }
            });
        }
    });
}

/// More than any PC has: what can be done without goes, once, and the read fails; the game does not.
#[test]
fn a_buffer_there_is_no_memory_for_ends_nothing() {
    let (mut buffer, mut freed) = (vec![1u8; 100], 0);
    assert!(part(&mut buffer, usize::MAX / 2, || freed += 1).is_none());
    assert_eq!((buffer.len(), freed), (0, 1));
    assert_eq!(part(&mut buffer, 64, || freed += 1).map(|part| part.len()), Some(64));
    assert_eq!(part(&mut buffer, 10, || freed += 1).map(|part| part.len()), Some(10));
    assert_eq!((buffer.len(), freed), (64, 1));
}

#[test]
fn lanes_group_coalesces_adjacent_pieces_within_one_request() {
    let folder = Folder::new("group");
    let says = bytes(300_000, 77);
    let file = folder.file("g.bin", &says).file();
    let mut bufs = [vec![0u8; 4096], vec![0u8; 4096], vec![0u8; 4096], vec![0u8; 4096], vec![0u8; 4096]];
    let left_a = Arc::new(Left::default());
    let left_b = Arc::new(Left::default());
    let mut lanes = Lanes::default();
    lanes.add(
        URGENT,
        [
            Underway::new(read_from(Source::File(file, 0), 4096, Packing::None, &mut bufs[0]), left_a.clone()),
            // 1 KiB gap (<= 4 KiB) in same Left -> coalesced.
            Underway::new(read_from(Source::File(file, 5120), 4096, Packing::None, &mut bufs[1]), left_a.clone()),
            // Adjacent in same Left -> coalesced.
            Underway::new(read_from(Source::File(file, 9216), 4096, Packing::None, &mut bufs[2]), left_a.clone()),
            // Different Left -> must not cross completion boundary.
            Underway::new(read_from(Source::File(file, 13312), 4096, Packing::None, &mut bufs[3]), left_b.clone()),
            // Gap > 4 KiB -> not grouped if behind left_b.
            Underway::new(read_from(Source::File(file, 25000), 4096, Packing::None, &mut bufs[4]), left_b.clone()),
        ]
        .into_iter(),
    );
    let first = lanes.next().unwrap();
    let group = lanes.group(&first, |_| false);
    assert_eq!(group.len(), 2);
    assert_eq!(lanes.waiting(), 2);

    let next = lanes.next().unwrap();
    assert!(lanes.group(&next, |_| false).is_empty(), "gap > 4 KiB stops coalescing");
    assert_eq!(lanes.waiting(), 1);
}

#[test]
fn helper_unpack_rank_and_proxy_detection_work() {
    assert_eq!(helper_unpack_rank(URGENT, Duration::ZERO), THREAD_PRIORITY_NORMAL);
    assert_eq!(helper_unpack_rank(SOON, LATE - Duration::from_millis(1)), THREAD_PRIORITY_BELOW_NORMAL);
    assert_eq!(helper_unpack_rank(SOON, LATE), THREAD_PRIORITY_NORMAL);
    assert_eq!(helper_unpack_rank(SOMETIME, LATE), THREAD_PRIORITY_NORMAL);
    for proxy in ["version.dll", "dinput8.dll", "winmm.dll"] {
        assert!(local_proxy(|entry| entry == proxy));
    }
    assert!(!local_proxy(|entry| entry == "unrelated.dll"));
}

#[test]
fn grouped_reads_keep_completion_boundaries_and_fall_back_per_piece() {
    let folder = Folder::new("groups-v71");
    let payload = bytes(8192, 3);
    let compressed = stream(&payload);
    let raw = bytes(32, 7);
    let all: Vec<_> = compressed.iter().chain(&raw).copied().collect();
    let file = folder.file("pieces.bin", &all).file();
    let mut stream_out = vec![1; payload.len() + 16];
    let mut raw_out = vec![1; raw.len()];
    let left = Arc::new(Left::default());
    left.add(2);
    let first = Underway::new(read_from(Source::File(file, 0), compressed.len(), Packing::Stream, &mut stream_out), left.clone());
    let second = read_from(Source::File(file, compressed.len() as u64), raw.len(), Packing::None, &mut raw_out);
    let mut lanes = Lanes::default();
    lanes.add(URGENT, [Underway::new(second, Arc::new(Left::default()))].into_iter());
    assert!(lanes.group(&first, |_| false).is_empty());
    lanes = Lanes::default();
    lanes.add(URGENT, [Underway::new(second, left.clone())].into_iter());
    assert!(lanes.group(&first, |_| true).is_empty());
    let group = lanes.group(&first, |_| false);
    assert_eq!(group.len(), 1);
    assert_eq!(lanes.paid[URGENT], group[0].cost());

    let ours = Reads::new(1, None);
    let mut scratch = Vec::new();
    assert_eq!(ours.read_group(&first, &group, &mut scratch), Some(0));
    assert_eq!(scratch, all);
    // Damage just the grouped copy. The buffered file piece is still valid.
    scratch[0] ^= 0x80;
    let mut room = Room::default();
    ours.finish(first, &mut room, Some(&scratch[..compressed.len()]));
    for next in group {
        ours.finish(next, &mut room, Some(&scratch[compressed.len()..]));
    }
    assert!(left.none());
    assert_eq!(left.failed.load(SeqCst), 0);
    assert_eq!(raw_out, raw);
    assert_eq!(&stream_out[..payload.len()], payload.as_slice());
    assert!(stream_out[payload.len()..].iter().all(|&byte| byte == 0));
}

#[test]
fn genuinely_damaged_file_still_fails_with_drive_retry() {
    let folder = Folder::new("drive-failure-v71");
    let payload = bytes(2048, 17);
    let mut packed = stream(&payload);
    packed[0] ^= 0x80;
    let file = folder.file("bad.bin", &packed).file();
    let mut ours = Reads::new(1, None);
    ours.read_retry = true;
    let mut out = vec![1; payload.len()];
    let read = read_from(Source::File(file, 0), packed.len(), Packing::Stream, &mut out);
    assert!(!ours.do_it(&read, &mut Room::default(), None, Instant::now()));
    assert_eq!(ours.counts.recovered.load(Relaxed), 0);
    assert!(out.iter().all(|&byte| byte == 0));
}
