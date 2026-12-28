//! Archive reads that lie one behind the other, done with one read of the
//! drive (Darner e4e587eb, `reads.rs`, GPL-3.0-or-later).
//!
//! The title asks for most things in pieces of 64 KiB unpacked, one behind
//! the other in the same archive. A drive that is behind answers so many
//! requests a second, and hardly fewer if each asks for more. So when more
//! reads wait than there are workers, the worker that starts one also takes
//! those behind it ([`super::Lanes::behind`]). The first of them that needs
//! its bytes from the drive reads the rest of the stretch as well; each is
//! then unpacked, landed and reported by itself, in its order. If the read
//! for all of them fails, or a piece does not unpack, it is read by itself.
//!
//! `PROSECCO_JOINED_READS=0` reads every piece by itself, as before.

use std::cell::RefCell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::{HRESULT, MEMORY_SOURCE, Request, Served};
use larp_gpu::mips::Destination;

/// One thread unpacks all of them, so they are not too many.
pub(super) const TOGETHER: u64 = 256 << 10;
/// Nor too long to unpack: an urgent read may come meanwhile.
pub(super) const PIECES: usize = 8;
pub(super) const UNPACKED: u64 = 512 << 10;
/// What lies between two of them is read, too.
pub(super) const GAP: u64 = 4 << 10;

pub(super) fn wanted(value: Option<&str>) -> bool {
    !value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

pub(super) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| wanted(std::env::var("PROSECCO_JOINED_READS").ok().as_deref()))
}

/// Bytes of an archive: which file object, from where, to where.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Stretch {
    file: usize,
    from: u64,
    end: u64,
}

impl Stretch {
    /// What `request` reads from the drive.
    pub(super) fn of(request: &Request) -> Option<Self> {
        if request.options & MEMORY_SOURCE != 0 || request.source_size == 0 {
            return None;
        }
        let file = request.file_source()? as usize;
        let end = request.offset.checked_add(u64::from(request.source_size))?;
        Some(Self { file, from: request.offset, end })
    }

    /// This one with `next` behind it, if that lies right behind it.
    pub(super) fn with(self, next: Self) -> Option<Self> {
        let near = next.file == self.file && next.from >= self.end && next.from - self.end <= GAP;
        (near && next.end - self.from <= TOGETHER).then_some(Self { end: next.end, ..self })
    }
}

/// The stretch this worker's reads lie in, and what is read of it.
struct Joint {
    stretch: Option<Stretch>,
    /// Where `bytes` begin in the file, once they are read.
    from: Option<u64>,
    bytes: Vec<u8>,
    /// The request under way took its bytes from here.
    served: bool,
}

thread_local! {
    static JOINT: RefCell<Joint> =
        const { RefCell::new(Joint { stretch: None, from: None, bytes: Vec::new(), served: false }) };
}

/// The next requests of this worker lie in `stretch` (`None`: each is by itself).
pub(super) fn begin(stretch: Option<Stretch>) {
    JOINT.with_borrow_mut(|joint| {
        joint.stretch = stretch;
        joint.from = None;
    });
}

/// Fills `out` with what `request` reads, if it lies in this worker's
/// stretch. `read` reads the drive. `false`: the request reads it itself.
pub(super) fn fill(request: &Request, out: &mut [u8], read: impl FnOnce(&mut [u8], u64) -> bool) -> bool {
    JOINT.with_borrow_mut(|joint| {
        let (Some(stretch), Some(mine)) = (joint.stretch, Stretch::of(request)) else { return false };
        if mine.file != stretch.file || mine.end > stretch.end || (mine.end - mine.from) as usize != out.len() {
            return false;
        }
        let from = match joint.from {
            Some(from) => from,
            // Nothing is behind the last one.
            None if mine.end == stretch.end => return false,
            None => {
                let size = (stretch.end - mine.from) as usize;
                if joint.bytes.len() < size {
                    joint.bytes.resize(size, 0);
                }
                if !read(&mut joint.bytes[..size], mine.from) {
                    joint.stretch = None;
                    return false;
                }
                joint.from = Some(mine.from);
                mine.from
            }
        };
        let Some(at) = mine.from.checked_sub(from).map(|at| at as usize) else { return false };
        out.copy_from_slice(&joint.bytes[at..at + out.len()]);
        if mine.from != from {
            count();
        }
        joint.served = true;
        true
    })
}

/// Runs a request; once more with a read of its own if it failed with bytes
/// that were read for several.
pub(super) fn run(
    request: &Request,
    into: Option<&Destination>,
    execute: impl Fn(&Request, Option<&Destination>) -> Result<Served, HRESULT>,
) -> Result<Served, HRESULT> {
    JOINT.with_borrow_mut(|joint| joint.served = false);
    let result = execute(request, into);
    if result.is_err() && JOINT.with_borrow(|joint| joint.served) {
        begin(None);
        return execute(request, into);
    }
    result
}

/// Reads of the drive saved, said at every doubling from 1,024.
fn count() {
    static SAVED: AtomicU64 = AtomicU64::new(0);
    let saved = SAVED.fetch_add(1, Relaxed) + 1;
    if saved >= 1024 && saved.is_power_of_two() {
        tracing::info!(saved, "dstorage: pieces that came with the read of the piece before them");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn piece(file: usize, offset: u64, size: u32) -> Request {
        Request {
            options: 0,
            destination: std::ptr::null_mut(),
            _page_offset: 0,
            destination_size: size,
            source: file as *const _,
            offset,
            source_size: size,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        }
    }

    fn stretch(file: usize, offset: u64, size: u32) -> Stretch {
        Stretch::of(&piece(file, offset, size)).unwrap()
    }

    #[test]
    fn only_near_pieces_of_the_same_file_go_together() {
        let first = stretch(8, 1000, 500);
        assert_eq!(first.with(stretch(8, 1500, 100)), Some(Stretch { file: 8, from: 1000, end: 1600 }));
        assert!(first.with(stretch(8, 1500 + GAP, 100)).is_some());
        assert!(first.with(stretch(8, 1501 + GAP, 100)).is_none());
        assert!(first.with(stretch(8, 1499, 100)).is_none(), "overlapping");
        assert!(first.with(stretch(16, 1500, 100)).is_none(), "another file");
        assert!(first.with(stretch(8, 1500, TOGETHER as u32 - 500)).is_some());
        assert!(first.with(stretch(8, 1500, TOGETHER as u32 - 499)).is_none(), "too much");
        assert!(Stretch::of(&piece(8, u64::MAX, 2)).is_none());
        assert!(Stretch::of(&piece(8, 0, 0)).is_none());
        assert!(Stretch::of(&piece(0, 0, 8)).is_none());
        assert!(Stretch::of(&Request { options: MEMORY_SOURCE, ..piece(8, 0, 8) }).is_none());
    }

    #[test]
    fn the_first_that_needs_the_drive_reads_for_those_behind_it() {
        let file: Vec<u8> = (0..=255).collect();
        let reads = Cell::new(0);
        let drive = |out: &mut [u8], at: u64| {
            reads.set(reads.get() + 1);
            out.copy_from_slice(&file[at as usize..at as usize + out.len()]);
            true
        };
        let whole = stretch(8, 10, 10).with(stretch(8, 20, 20)).unwrap().with(stretch(8, 44, 6)).unwrap();
        begin(Some(whole));
        let mut out = [0; 20];
        // The one at 10 had its bytes from a cache.
        assert!(fill(&piece(8, 20, 20), &mut out, drive));
        assert_eq!(out, file[20..40]);
        assert!(fill(&piece(8, 44, 6), &mut out[..6], drive));
        assert_eq!(out[..6], file[44..50]);
        assert_eq!(reads.get(), 1);
        // What was not read, or is not of the stretch, is not served.
        assert!(!fill(&piece(8, 10, 10), &mut out[..10], drive));
        assert!(!fill(&piece(16, 44, 6), &mut out[..6], drive));
        assert!(!fill(&piece(8, 44, 7), &mut out[..7], drive));
        assert_eq!(reads.get(), 1);
        // The last one has nothing behind it to read for.
        begin(Some(whole));
        assert!(!fill(&piece(8, 44, 6), &mut out[..6], drive));
        // A read that fails leaves each to itself.
        assert!(!fill(&piece(8, 10, 10), &mut out[..10], |_, _| false));
        assert!(!fill(&piece(8, 20, 20), &mut out, drive));
        begin(None);
        assert!(!fill(&piece(8, 20, 20), &mut out, drive));
        assert_eq!(reads.get(), 1);
    }

    #[test]
    fn a_request_that_fails_with_joined_bytes_is_run_again_by_itself() {
        let first = piece(8, 0, 4);
        let whole = stretch(8, 0, 4).with(stretch(8, 4, 4)).unwrap();
        let runs = Cell::new(0);
        let execute = |request: &Request, _: Option<&Destination>| {
            runs.set(runs.get() + 1);
            if fill(request, &mut [0; 4], |_, _| true) { Err(-1) } else { Ok(Served::Plain) }
        };
        begin(Some(whole));
        assert!(matches!(run(&first, None, execute), Ok(Served::Plain)));
        assert_eq!(runs.get(), 2);
        // One that fails with its own bytes has failed.
        runs.set(0);
        let fails = |_: &Request, _: Option<&Destination>| {
            runs.set(runs.get() + 1);
            Err(-1)
        };
        assert!(run(&first, None, fails).is_err());
        assert_eq!(runs.get(), 1);
    }

    #[test]
    fn the_switch_turns_it_off() {
        assert!(wanted(None) && wanted(Some("1")) && wanted(Some("")));
        assert!(!wanted(Some("0")) && !wanted(Some(" off ")) && !wanted(Some("No")));
    }
}
