//! Memory of the game's that the card can be shown where it lies ("Memory" in docs/PC_SYSTEM.md).
//!
//! The console's processors see the same memory. Here the card sees of the game's what the renderer opens for it (`render::space`), and
//! Windows opens memory in two ways, each with a catch. By its address: then it reads the first byte of every page and writes it back, and
//! what another thread wrote there in between is lost. (The engine's heap for small blocks keeps its books in just those places. It lost a
//! step of them now and then, and two threads had the same block.) By the handle of a section: then nobody's bytes are touched, but Windows
//! keeps the section for good, whatever is closed and even when the process is gone: each start of the game cost the PC 2 GB until its next.
//!
//! So a piece is opened by its address when it is new. Before anybody has it, there is nothing in it to lose.
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::{OnceLock, PoisonError, RwLock};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Device13, ID3D12Heap, ID3D12Pageable};
use windows::core::Interface;
use windows_sys::Win32::System::Memory::DiscardVirtualMemory;

use super::memory::{PAGE, commit, range};
use crate::d3d::err;
use crate::render::slow::{self, On};

/// Whole pages of 64 KiB, and the heap they are for the card (none: there was no card when they were new). They stay as long as the process does.
#[derive(Clone, Debug)]
pub(crate) struct Piece {
    pub(crate) from: usize,
    pub(crate) to: usize,
    pub(crate) heap: Option<ID3D12Heap>,
}

/// By where they begin.
static PIECES: RwLock<BTreeMap<usize, Piece>> = RwLock::new(BTreeMap::new());
/// Who opens them.
static CARD: OnceLock<ID3D12Device13> = OnceLock::new();

/// What is new from here on is opened with this device.
pub(crate) fn open_with(device: &ID3D12Device) -> Result<(), String> {
    let device = device.cast().map_err(err("a device that opens memory in place"))?;
    CARD.get_or_init(|| device);
    Ok(())
}

/// The piece an address lies in. (None: nothing is there, or it came from somewhere else.)
pub(crate) fn around(address: usize) -> Option<Piece> {
    let pieces = PIECES.read().unwrap_or_else(PoisonError::into_inner);
    pieces.range(..=address).next_back().map(|(_, piece)| piece).filter(|piece| address < piece.to).cloned()
}

// Nerr 7.1 / beef-71 (GPL-3.0-or-later). Only cache successful lookups of process-lifetime memory.
/// The end of the piece containing this byte. Do not take a COM reference just to check an extent.
pub(crate) fn end(address: usize) -> Option<usize> {
    thread_local! {
        static LAST: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    }
    let (from, to) = LAST.get();
    if (from..to).contains(&address) {
        return Some(to);
    }
    let pieces = PIECES.read().unwrap_or_else(PoisonError::into_inner);
    let (_, piece) = pieces.range(..=address).next_back().filter(|(_, p)| address < p.to)?;
    LAST.set((piece.from, piece.to));
    Some(piece.to)
}

/// Adjacent permanent pieces are readable even when no single one covers the entire request.
pub(crate) fn committed(mut from: usize, len: usize) -> bool {
    let Some(to) = from.checked_add(len) else { return false };
    while from < to {
        let Some(next) = end(from) else { return false };
        from = next;
    }
    true
}

/// New memory in one piece, whole pages of 64 KiB. Its addresses begin on `align` (0: on such a page).
pub(crate) fn new(bytes: usize, align: usize) -> Option<usize> {
    let bytes = bytes.next_multiple_of(PAGE);
    range(bytes, align, false).filter(|&at| {
        let filled = fill(at, bytes);
        if filled && bytes >= LARGE {
            unused(at, bytes);
        }
        filled
    })
}

/// From this size on a piece is a whole heap of the engine's, and much of it may stay unused.
const LARGE: usize = 64 << 20;

/// Opening a piece touched every page of it, and from then on each takes room in the PC's memory, whether anybody uses it or not. Nobody has the piece yet
/// and there are only noughts in it: they go, and Windows brings new ones where the engine writes or the card is shown the piece. (A page Windows does
/// not let go of keeps the noughts it has.) `PROSECCO_RAM_UNUSED_HEAPS=0`: they stay.
fn unused(at: usize, bytes: usize) {
    if std::env::var("PROSECCO_RAM_UNUSED_HEAPS").is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")) {
        return;
    }
    let (before, began) = (super::trim::there(at, bytes), Instant::now());
    // SAFETY: whole pages of ours with memory behind them that nobody else knows of yet, and what is in them does not count.
    let said = unsafe { DiscardVirtualMemory(at as *mut c_void, bytes) };
    let took = began.elapsed();
    let after = super::trim::there(at, bytes);
    tracing::info!("memory: RAM_HEAP a new heap of {} MiB took {} MiB of the PC's memory, now {} MiB ({took:?}, Windows says {said})", bytes >> 20, before >> 20, after >> 20);
}

/// Memory in one piece behind whole pages of a range that have none.
pub(super) fn fill(at: usize, bytes: usize) -> bool {
    if !commit(at, bytes) {
        return false;
    }
    let began = Instant::now();
    let heap = CARD.get().and_then(|card| match opened(card, at, bytes) {
        Ok(heap) => Some(heap),
        Err(e) => {
            tracing::error!("memory: the card cannot be shown {bytes:#x} bytes at {at:#x}: {e}");
            None
        }
    });
    slow::spent(On::Memory, began.elapsed());
    PIECES.write().unwrap_or_else(PoisonError::into_inner).insert(at, Piece { from: at, to: at + bytes, heap });
    true
}

fn opened(card: &ID3D12Device13, at: usize, bytes: usize) -> windows::core::Result<ID3D12Heap> {
    // SAFETY: memory of ours that nobody else knows of yet.
    unsafe {
        let heap: ID3D12Heap = card.OpenExistingHeapFromAddress1(at as *const c_void, bytes)?;
        // (Much of it the card is never shown: until it is, Windows may do with the pages as with any other. See `render::space`.)
        card.Evict(&[Some(heap.cast::<ID3D12Pageable>()?)])?;
        Ok(heap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_leads_to_its_piece() {
        let at = new(3 * PAGE + 1, 2 << 20).unwrap();
        assert!(at.is_multiple_of(2 << 20) && at >= 1 << 32 && at + 4 * PAGE < 1 << 40);
        let piece = around(at + 4 * PAGE - 1).unwrap();
        assert_eq!((piece.from, piece.to), (at, at + 4 * PAGE));
        assert!(committed(at, 4 * PAGE));
        assert!(committed(at + PAGE, 2 * PAGE));
        assert!(!committed(at, 4 * PAGE + 1));
        assert!(!committed(at - 1, 1));
        assert!(around(at - 1).is_none_or(|p| p.from != at) && around(at + 4 * PAGE).is_none_or(|p| p.from != at));
        // SAFETY: memory of this test's: it is there to its last byte, and empty.
        unsafe {
            let last = (at + 4 * PAGE - 1) as *mut u8;
            assert_eq!(last.read(), 0);
            last.write(5);
        }
    }

    /// (Without the card: every page is touched here as opening it does.)
    #[test]
    fn a_new_heap_takes_no_room_until_somebody_uses_it() {
        const BYTES: usize = 64 << 20;
        let at = range(BYTES, 0, false).unwrap();
        assert!(commit(at, BYTES));
        // SAFETY: memory of this test's.
        (0..BYTES).step_by(4096).for_each(|i| unsafe { ((at + i) as *mut u8).write_volatile(0) });
        assert!(super::super::trim::there(at, BYTES) >= BYTES as u64 / 2);
        unused(at, BYTES);
        if !std::env::var("PROSECCO_RAM_UNUSED_HEAPS").is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")) {
            assert!(super::super::trim::there(at, BYTES) <= BYTES as u64 / 8);
        }
        // SAFETY: as above: it is still there, and empty.
        unsafe {
            assert!((0..BYTES).step_by(4096).all(|i| ((at + i) as *const u8).read_volatile() == 0));
            ((at + BYTES - 1) as *mut u8).write(5);
        }
    }

    /// With the card, as in the game: what was let go of can still be shown to it.
    #[test]
    fn a_heap_let_go_of_can_still_be_shown() {
        const BYTES: usize = 64 << 20;
        let Some(gpu) = crate::render::testgpu::Gpu::get() else { return };
        open_with(&gpu.device).unwrap();
        let at = new(BYTES, 0).unwrap();
        let heap = around(at).unwrap().heap.expect("the card is shown it");
        if !std::env::var("PROSECCO_RAM_UNUSED_HEAPS").is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")) {
            assert!(super::super::trim::there(at, BYTES) <= BYTES as u64 / 8, "opening it and letting go leaves little");
        }
        // SAFETY: a heap of this test's, and its memory.
        unsafe {
            // (Another test may have been the first to say which device opens memory.)
            let mut device: Option<ID3D12Device> = None;
            heap.GetDevice(&mut device).unwrap();
            let device = device.unwrap();
            (at as *mut u8).write(7);
            device.MakeResident(&[Some(heap.cast::<ID3D12Pageable>().unwrap())]).unwrap();
            assert_eq!([(at as *const u8).read(), ((at + BYTES - 1) as *const u8).read()], [7, 0]);
            device.Evict(&[Some(heap.cast::<ID3D12Pageable>().unwrap())]).unwrap();
        }
    }

    #[test]
    fn pieces_fill_a_range_in_any_order() {
        let at = range(16 * PAGE, 0, false).unwrap();
        // From the middle, up to its neighbours, at both ends, and one that is all there is between two others.
        for (first, pages) in [(6, 2), (8, 1), (0, 1), (15, 1), (3, 3), (1, 2)] {
            assert!(around(at + first * PAGE).is_none() && fill(at + first * PAGE, pages * PAGE), "pages {first} to {}", first + pages);
            let piece = around(at + (first + pages) * PAGE - 1).unwrap();
            assert_eq!((piece.from, piece.to), (at + first * PAGE, at + (first + pages) * PAGE));
            // SAFETY: memory of this test's.
            unsafe { ((at + first * PAGE) as *mut usize).write(first) };
        }
        assert!(around(at + 9 * PAGE).is_none() && around(at + 14 * PAGE).is_none());
        // SAFETY: as above.
        assert!([0, 1, 3, 6, 8, 15].iter().all(|&first| unsafe { ((at + first * PAGE) as *const usize).read() } == first));
    }

    #[test]
    fn committed_checks_single_adjacent_and_gaps() {
        let at = range(6 * PAGE, 0, false).unwrap();
        assert!(committed(at, 0));
        assert!(!committed(at, PAGE));
        assert!(fill(at, 2 * PAGE));
        assert!(fill(at + 2 * PAGE, 2 * PAGE));
        assert!(fill(at + 5 * PAGE, PAGE));
        assert!(committed(at, 2 * PAGE));
        assert!(committed(at + PAGE, 3 * PAGE));
        assert!(committed(at + 5 * PAGE, PAGE));
        assert!(!committed(at, 5 * PAGE));
        assert!(!committed(at + 3 * PAGE, 3 * PAGE));
        assert!(!committed(usize::MAX - 8, 16));
    }
}
