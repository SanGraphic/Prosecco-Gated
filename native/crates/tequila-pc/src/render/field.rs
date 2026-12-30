//! A stretch of the card's addresses that is dealt out in pieces, with memory behind those that are used ([`Field`]): the structures rays
//! are traced through, and what is kept beside them.
//!
//! A buffer takes addresses only. Memory of the card comes behind it by the block, each with a heap of its own, when a piece lies there, and
//! goes again some seconds after the last piece did. So the span can be as long as anybody ever wants, and a program that reads past a piece
//! reads nothing or something else of the same buffer, but never an address that is nobody's. Pieces are dealt out from the front, where
//! there is memory already if they fit, so what is used stays together and the blocks behind it run empty.
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::w;

use super::card;
use super::mapper::{Mapper, Row};
use super::space::buffer_desc;
use crate::d3d::err;

const TILE: u64 = 64 << 10;
/// What has memory or has none: a heap. (Small, as pieces scatter: one keeps all of its block. A heap only the card sees takes 0.2 ms.)
const BLOCK: u64 = 2 << 20;
const TILES: u32 = (BLOCK / TILE) as u32;
/// Pieces begin on multiples of this, as structures have to.
pub(super) const ALIGN: u64 = 256;
/// Frames after which no list uses what was given back any more.
pub(super) const FRAMES: u64 = 6;
/// Frames a block keeps its memory with nothing in it, if that is not too long ([`card::is_done_with`]). (Whoever drives through a town comes for it
/// again at once.)
const KEPT: u64 = 300;
/// Under short VRAM pressure (`card::short()`), reclaim empty 2 MiB BVH/triangle blocks after 45 frames (~1.5 s) instead of 300 frames (10 s);
/// when actively over DXGI budget (`card::over_budget_bytes() > 0`), reclaim after 15 frames (~0.5 s)
/// (`LARP_FIELD_RECLAIM=0` disables fast reclaim and deferred unmaps).
const KEPT_SHORT: u64 = 45;
const KEPT_OVER: u64 = 15;

fn field_reclaim_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_FIELD_RECLAIM")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// `LARP_FIELD_LOW_BLOCK=0`: reverts `Field` allocation to global best-fit across all backed blocks.
/// Default ON minimizes the highest touched 2 MiB block first (`blocks_of(at, bytes).end`), then tightest-fit
/// within that block, so high-address tail blocks drain to `pieces == 0` and unmap back to Windows cleanly.
fn low_block_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_FIELD_LOW_BLOCK")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

fn keep_frames_for(short: bool, over_budget: bool, reclaim: bool) -> u64 {
    if !reclaim {
        KEPT
    } else if over_budget {
        KEPT_OVER
    } else if short {
        KEPT_SHORT
    } else {
        KEPT
    }
}

#[cfg(test)]
fn keep_frames(short: bool, reclaim: bool) -> u64 {
    keep_frames_for(short, false, reclaim)
}

/// See the module. Places are counted from its beginning.
pub(super) struct Field {
    device: ID3D12Device,
    mapper: Arc<Mapper>,
    resource: ID3D12Resource,
    pub(super) va: u64,
    books: Mutex<Books>,
}

#[derive(Default)]
struct Block {
    heap: Option<ID3D12Heap>,
    /// How many pieces with memory lie in it, wholly or in part.
    pieces: u32,
}

/// What of a piece is given back.
#[derive(Clone, Copy, PartialEq)]
struct Of {
    addresses: bool,
    memory: bool,
}

struct Books {
    /// Addresses nobody has: where they begin and how many.
    free: BTreeMap<u64, u64>,
    /// Given back in which frame: where, how much, and what of it.
    leaving: VecDeque<(u64, u64, u64, Of)>,
    blocks: Box<[Block]>,
    /// Blocks whose last piece went, in which frame and when.
    empty: VecDeque<(u64, u32, Instant)>,
    /// Memory nothing leads to any more once the mapper has come so far.
    gone: VecDeque<(u64, ID3D12Heap)>,
    /// Bytes of addresses dealt out, and blocks with memory.
    taken: u64,
    backed: u64,
}

// SAFETY: D3D12 objects are free-threaded; the rest is a mutex.
unsafe impl Send for Field {}
// SAFETY: as above.
unsafe impl Sync for Field {}

impl Drop for Field {
    fn drop(&mut self) {
        self.mapper.settle();
    }
}

/// The blocks some bytes lie in.
fn blocks_of(at: u64, bytes: u64) -> std::ops::Range<usize> {
    (at / BLOCK) as usize..((at + bytes.max(1) - 1) / BLOCK) as usize + 1
}

impl Books {
    /// Addresses for a piece: under Wave D3.5 (`LARP_FIELD_LOW_BLOCK=1`, default) minimizes the highest backed
    /// 2 MiB block touched (`blocks_of(at, bytes).end`) and tie-breaks by tightest fit within that block so tail
    /// blocks drain to `pieces == 0` instead of staying pinned by scattered small holes; else legacy global best-fit.
    fn addresses(&mut self, bytes: u64) -> Option<u64> {
        self.addresses_with(bytes, low_block_on())
    }

    fn addresses_with(&mut self, bytes: u64, low_block: bool) -> Option<u64> {
        let fits = |(_, len): &(&u64, &u64)| **len >= bytes;
        let ready = |(at, _): &(&u64, &u64)| self.blocks.get(blocks_of(**at, bytes)).is_some_and(|b| b.iter().all(|b| b.heap.is_some()));
        // (Some thousands at the most, and few are taken in a frame.)
        let mut first = None;
        let found = if low_block {
            self.free
                .iter()
                .filter(fits)
                .inspect(|&place| _ = first.get_or_insert(place))
                .filter(ready)
                .min_by_key(|(at, len)| (blocks_of(**at, bytes).end, **len, **at))
        } else {
            self.free
                .iter()
                .filter(fits)
                .inspect(|&place| _ = first.get_or_insert(place))
                .filter(ready)
                .min_by_key(|(at, len)| (**len, **at))
        };
        let (&at, &len) = found.or(first)?;
        self.free.remove(&at);
        if len > bytes {
            self.free.insert(at + bytes, len - bytes);
        }
        self.taken += bytes;
        Some(at)
    }

    fn join(&mut self, at: u64, bytes: u64) {
        self.taken -= bytes;
        let (mut at, mut len) = (at, bytes);
        if let Some((&before, &its)) = self.free.range(..at).next_back()
            && before + its == at
        {
            self.free.remove(&before);
            (at, len) = (before, its + len);
        }
        if let Some(its) = self.free.remove(&(at + len)) {
            len += its;
        }
        self.free.insert(at, len);
    }
}

impl Field {
    /// `span` bytes of addresses, of which the last tile is never dealt out. `structures`: rays are traced through what lies in it. Memory is
    /// put behind it through `mapper`, for which queues that run lists wait.
    pub(super) fn new(device: &ID3D12Device, mapper: &Arc<Mapper>, span: u64, structures: bool) -> Result<Field, String> {
        let desc = buffer_desc(span, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        let state = if structures { D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE } else { D3D12_RESOURCE_STATE_COMMON };
        let mut resource: Option<ID3D12Resource> = None;
        // SAFETY: plain creations and a query.
        unsafe {
            device.CreateReservedResource(&desc, state, None, &mut resource).map_err(err("a field's addresses"))?;
            let resource = resource.ok_or("no addresses for a field")?;
            // (For whoever looks at a capture.)
            let _ = resource.SetName(if structures { w!("structures for rays") } else { w!("beside the structures") });
            let books = Books {
                free: BTreeMap::from([(0, span - TILE)]),
                leaving: VecDeque::new(),
                blocks: (0..span.div_ceil(BLOCK)).map(|_| Block::default()).collect(),
                empty: VecDeque::new(),
                gone: VecDeque::new(),
                taken: 0,
                backed: 0,
            };
            Ok(Field { device: device.clone(), mapper: mapper.clone(), va: resource.GetGPUVirtualAddress(), resource, books: Mutex::new(books) })
        }
    }

    fn lock(&self) -> MutexGuard<'_, Books> {
        self.books.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn whole(bytes: u64) -> u64 {
        bytes.max(1).next_multiple_of(ALIGN)
    }

    /// A piece of the addresses, without memory. `None`: there is none that long.
    pub(super) fn take_bare(&self, bytes: u64) -> Option<u64> {
        self.lock().addresses(Self::whole(bytes))
    }

    /// A piece with memory behind it.
    pub(super) fn take(&self, bytes: u64) -> Result<u64, String> {
        let bytes = Self::whole(bytes);
        let mut b = self.lock();
        let at = b.addresses(bytes).ok_or("a field has no piece that long")?;
        self.put_memory(&mut b, at, bytes).inspect_err(|_| b.join(at, bytes))?;
        Ok(at)
    }

    /// Memory stands behind these bytes until it is given back ([`Self::leave_memory`], once for each time).
    pub(super) fn back(&self, at: u64, bytes: u64) -> Result<(), String> {
        self.put_memory(&mut self.lock(), at, bytes)
    }

    /// Immediately unmaps and frees this `Field`'s own idle `pieces == 0` blocks (excluding `keep`) during OOM recovery.
    fn reclaim_empty_now(&self, b: &mut Books, keep: &std::ops::Range<usize>) {
        let mut freed = Vec::new();
        let mut retained = VecDeque::new();
        while let Some((since, n, at)) = b.empty.pop_front() {
            let idx = n as usize;
            if keep.contains(&idx) {
                retained.push_back((since, n, at));
                continue;
            }
            if b.blocks[idx].pieces == 0
                && let Some(heap) = b.blocks[idx].heap.take()
            {
                self.map(idx, None);
                b.backed -= 1;
                freed.push(heap);
            }
        }
        b.empty = retained;
        if !freed.is_empty() || !b.gone.is_empty() {
            self.mapper.settle();
            b.gone.clear();
            drop(freed);
        }
    }

    fn put_memory(&self, b: &mut Books, at: u64, bytes: u64) -> Result<(), String> {
        let blocks = blocks_of(at, bytes);
        if blocks.end > b.blocks.len() {
            return Err("past the end of a field".into());
        }
        for n in blocks.clone() {
            if b.blocks[n].heap.is_some() {
                continue;
            }
            let desc = D3D12_HEAP_DESC {
                SizeInBytes: BLOCK,
                Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | D3D12_HEAP_FLAG_CREATE_NOT_ZEROED,
                ..Default::default()
            };
            let mut heap: Option<ID3D12Heap> = None;
            // SAFETY: a plain creation.
            card::again(
                || unsafe { self.device.CreateHeap(&desc, &mut heap) },
                || {
                    self.reclaim_empty_now(b, &blocks);
                    super::files_card::empties();
                },
            )
            .map_err(err("a field's memory"))?;
            let heap = heap.ok_or("no memory for a field")?;
            card::stays(&self.device, &heap, true);
            self.map(n, Some(&heap));
            b.blocks[n].heap = Some(heap);
            b.backed += 1;
        }
        blocks.for_each(|n| b.blocks[n].pieces += 1);
        Ok(())
    }

    /// Puts a heap behind a block, or nothing: then it reads as noughts, and what is written there is lost.
    fn map(&self, block: usize, heap: Option<&ID3D12Heap>) {
        self.mapper.map(&self.resource, heap, &[Row { to: block as u32 * TILES, from: 0, tiles: TILES }]);
    }

    /// Detaches a retired empty block's heap without forcing Graphics/Compute queues to stall on `before()`.
    fn unmap_deferred(&self, block: usize) {
        self.mapper.unmap_deferred(&self.resource, &[Row { to: block as u32 * TILES, from: 0, tiles: TILES }]);
    }

    /// Nobody asks for a piece any more; it is dealt out again when no list of this frame's (`now`) can use it.
    pub(super) fn leave(&self, at: u64, bytes: u64, now: u64) {
        self.lock().leaving.push_back((now, at, Self::whole(bytes), Of { addresses: true, memory: true }));
    }

    /// The same of a piece without memory ([`Self::take_bare`]).
    pub(super) fn leave_bare(&self, at: u64, bytes: u64, now: u64) {
        self.lock().leaving.push_back((now, at, Self::whole(bytes), Of { addresses: true, memory: false }));
    }

    /// The same of the memory alone ([`Self::back`]).
    pub(super) fn leave_memory(&self, at: u64, bytes: u64, now: u64) {
        self.lock().leaving.push_back((now, at, bytes, Of { addresses: false, memory: true }));
    }

    /// Shrinks a live reservation `[at, at + old_bytes)` down to `[at, at + new_bytes)` after in-place static BLAS
    /// compaction, releasing excess VA tail (`release_addresses`) and decrementing `pieces` strictly on vacated tail blocks
    /// so `given_back` later releases `[at, at + new_bytes)` with 100% exact refcount conservation.
    pub(super) fn shrink_tail(&self, at: u64, old_bytes: u64, new_bytes: u64, now: u64, release_addresses: bool) {
        let old_eff = if release_addresses { Self::whole(old_bytes) } else { old_bytes };
        let new_eff = if release_addresses { Self::whole(new_bytes) } else { new_bytes };
        if new_eff == 0 || new_eff >= old_eff {
            return;
        }
        let old_blocks = blocks_of(at, old_eff);
        let new_blocks = blocks_of(at, new_eff);
        let mut b = self.lock();
        if release_addresses {
            b.leaving.push_back((now, at + new_eff, old_eff - new_eff, Of { addresses: true, memory: false }));
        }
        if new_blocks.end < old_blocks.end {
            let tail_start = new_blocks.end as u64 * BLOCK;
            let tail_bytes = (old_blocks.end - new_blocks.end) as u64 * BLOCK;
            b.leaving.push_back((now, tail_start, tail_bytes, Of { addresses: false, memory: true }));
        }
    }

    pub(super) fn frame(&self, now: u64) {
        self.frame_with_pressure(now, card::short(), card::over_budget_bytes() > 0, field_reclaim_on());
    }

    #[cfg(test)]
    fn frame_with(&self, now: u64, short: bool, reclaim: bool) {
        self.frame_with_pressure(now, short, false, reclaim);
    }

    fn frame_with_pressure(&self, now: u64, short: bool, over_budget: bool, reclaim: bool) {
        let mut b = self.lock();
        while b.leaving.front().is_some_and(|(since, ..)| since + FRAMES <= now) {
            let (_, at, bytes, of) = b.leaving.pop_front().expect("just seen");
            if of.memory {
                for n in blocks_of(at, bytes) {
                    b.blocks[n].pieces -= 1;
                    if b.blocks[n].pieces == 0 {
                        b.empty.push_back((now, n as u32, Instant::now()));
                    }
                }
            }
            if of.addresses {
                b.join(at, bytes);
            }
        }
        let kept = keep_frames_for(short, over_budget, reclaim);
        let mut freed = Vec::new();
        while b.empty.front().is_some_and(|&(since, _, at)| since + kept <= now || card::is_done_with(at)) {
            let (since, n, _) = b.empty.pop_front().expect("just seen");
            // (Used again since: if it ran empty again, that is written down behind this one.)
            let again = b.empty.iter().any(|&(later, m, _)| m == n && later > since);
            if b.blocks[n as usize].pieces == 0
                && !again
                && let Some(heap) = b.blocks[n as usize].heap.take()
            {
                if reclaim {
                    self.unmap_deferred(n as usize);
                } else {
                    self.map(n as usize, None);
                }
                b.backed -= 1;
                freed.push(heap);
            }
        }
        if !freed.is_empty() {
            let sent = self.mapper.sent();
            b.gone.extend(freed.into_iter().map(|h| (sent, h)));
        }
        while b.gone.front().is_some_and(|(sent, _)| *sent <= self.mapper.done()) {
            b.gone.pop_front();
        }
    }

    /// Non-blocking selective empty 2 MiB block trim for `card::SpillGuard` and pre-cliff proactive relief:
    /// detaches blocks with `pieces == 0` aged at least `min_age` via `unmap_deferred()` and drains retired heaps.
    pub(super) fn trim_empties(&self, min_age: std::time::Duration) -> (u32, u64) {
        let Ok(mut b) = self.books.try_lock() else { return (0, 0) };
        let mut freed = Vec::new();
        let mut retained = VecDeque::with_capacity(b.empty.len());
        while let Some((since, n, at)) = b.empty.pop_front() {
            let again = b.empty.iter().any(|&(later, m, _)| m == n && later > since);
            if again || b.blocks[n as usize].pieces != 0 || b.blocks[n as usize].heap.is_none() {
                continue;
            }
            if at.elapsed() < min_age {
                retained.push_back((since, n, at));
                continue;
            }
            if let Some(heap) = b.blocks[n as usize].heap.take() {
                self.unmap_deferred(n as usize);
                b.backed -= 1;
                freed.push(heap);
            }
        }
        b.empty = retained;
        let freed_count = freed.len() as u32;
        let freed_bytes = u64::from(freed_count) * BLOCK;
        if !freed.is_empty() {
            let sent = self.mapper.sent();
            b.gone.extend(freed.into_iter().map(|h| (sent, h)));
        }
        while b.gone.front().is_some_and(|(sent, _)| *sent <= self.mapper.done()) {
            b.gone.pop_front();
        }
        (freed_count, freed_bytes)
    }

    /// Bytes dealt out, and bytes of memory.
    pub(super) fn bytes(&self) -> (u64, u64) {
        let b = self.lock();
        (b.taken, b.backed * BLOCK)
    }

    /// The buffer itself, for copies.
    pub(super) fn resource(&self) -> &ID3D12Resource {
        &self.resource
    }

    /// Where the last piece that anybody has ends.
    pub(super) fn end(&self) -> u64 {
        self.lock().free.last_key_value().map_or(0, |(&at, _)| at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::testgpu::Gpu;

    #[test]
    fn pieces_have_memory_and_are_dealt_out_again_later() {
        let Some(gpu) = Gpu::get() else { return };
        let f = Field::new(&gpu.device, &Mapper::new(&gpu.device).unwrap(), 64 << 20, false).expect("a field");
        let a = f.take(100).unwrap();
        let b = f.take(TILE).unwrap();
        let c = f.take(BLOCK + 5).unwrap();
        assert_eq!((a, b, c), (0, 256, 256 + TILE), "one behind the other");
        assert_eq!(f.bytes(), (256 + TILE + BLOCK + 256, 2 * BLOCK));
        assert_eq!(f.end(), 256 + TILE + BLOCK + 256);
        // (So big a piece begins in the first block and ends in the second.)
        gpu.write_buffer(f.resource(), c + BLOCK - 8, &[1, 2, 3, 4, 5, 6, 7, 8]);
        gpu.write_buffer(f.resource(), b, &[9; 4]);
        assert_eq!(gpu.read_buffer(f.resource(), c + BLOCK - 8, 8), [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(gpu.read_buffer(f.resource(), b, 4), [9; 4]);
        // What is given back stays as it is for the lists of some frames, and joins its neighbours then.
        f.leave(b, TILE, 10);
        f.leave(a, 100, 10);
        f.frame(9 + FRAMES);
        assert_eq!(f.take(8).unwrap(), 512 + TILE + BLOCK);
        f.frame(10 + FRAMES);
        assert_eq!(f.take(256 + TILE).unwrap(), 0);
        // The last tile is nobody's, and what does not fit is refused.
        assert!(f.take(64 << 20).is_err());
        let rest = f.take_bare((31 << 20) - 3 * TILE).expect("addresses alone");
        assert_eq!(f.bytes().1, 2 * BLOCK, "no memory for them yet");
        f.back(rest + (20 << 20), 4096).unwrap();
        gpu.write_buffer(f.resource(), rest + (20 << 20), &[7; 16]);
        assert_eq!(gpu.read_buffer(f.resource(), rest + (20 << 20), 16), [7; 16]);
        let said = gpu.complaints();
        assert!(said.is_empty(), "{said:?}");
    }

    #[test]
    fn memory_goes_some_time_after_the_last_piece() {
        let Some(gpu) = Gpu::get() else { return };
        let f = Field::new(&gpu.device, &Mapper::new(&gpu.device).unwrap(), 64 << 20, false).expect("a field");
        let [low, high, last] = [BLOCK - 256, BLOCK, BLOCK / 2].map(|bytes| f.take(bytes).unwrap());
        assert_eq!((low, high, last, f.bytes().1), (0, BLOCK - 256, 2 * BLOCK - 256, 3 * BLOCK));
        gpu.write_buffer(f.resource(), high + 1024, &[5; 8]);
        f.leave(high, BLOCK, 100);
        f.frame(100 + FRAMES);
        // A smaller one fits in its place, where there is memory, so the first two blocks stay in use and the third does by the last piece.
        let small = f.take(4096).unwrap();
        assert_eq!(small, high);
        f.leave(last, BLOCK / 2, 101);
        f.frame(101 + FRAMES);
        f.frame(100 + FRAMES + KEPT);
        assert_eq!(f.bytes().1, 3 * BLOCK, "a moment too early");
        f.frame(101 + FRAMES + KEPT);
        assert_eq!(f.bytes(), (BLOCK - 256 + 4096, 2 * BLOCK));
        assert_eq!(gpu.read_buffer(f.resource(), 2 * BLOCK + 64, 4), [0; 4], "nothing is behind it");
        f.frame(102 + FRAMES + KEPT);
        assert!(f.lock().gone.is_empty(), "the heap is gone when the queue has come by");
        // What lies there next has memory again. A block that was used in between is not taken for empty since the first time.
        let again = f.take(2 * BLOCK).unwrap();
        gpu.write_buffer(f.resource(), again + BLOCK, &[6; 8]);
        assert_eq!(gpu.read_buffer(f.resource(), again + BLOCK, 8), [6; 8]);
        f.leave(again, 2 * BLOCK, 1000);
        f.frame(1000 + FRAMES);
        let third = f.take(2 * BLOCK).unwrap();
        assert_eq!(third, again);
        f.leave(third, 2 * BLOCK, 1200);
        f.frame(1200 + FRAMES);
        f.frame(1000 + FRAMES + KEPT);
        assert!(f.bytes().1 > 2 * BLOCK);
        f.frame(1200 + FRAMES + KEPT);
        assert_eq!(f.bytes(), (BLOCK - 256 + 4096, 2 * BLOCK));
        // Addresses alone, with memory for a part of them.
        let bare = f.take_bare(20 << 20).unwrap();
        f.back(bare + BLOCK, 100).unwrap();
        f.back(bare + BLOCK + 512, 100).unwrap();
        let with = f.bytes().1;
        f.leave_memory(bare + BLOCK, 100, 2000);
        f.frame(2000 + FRAMES);
        f.frame(2000 + FRAMES + KEPT);
        assert_eq!(f.bytes().1, with, "the other one is still there");
        f.leave_memory(bare + BLOCK + 512, 100, 2500);
        f.leave_bare(bare, 20 << 20, 2500);
        f.frame(2500 + FRAMES);
        f.frame(2500 + FRAMES + KEPT);
        assert_eq!(f.bytes(), (BLOCK - 256 + 4096, 2 * BLOCK));
        let said = gpu.complaints();
        assert!(said.is_empty(), "{said:?}");
    }

    #[test]
    fn short_vram_reclaims_empty_blocks_early_with_deferred_unmap() {
        assert_eq!(keep_frames(false, true), KEPT);
        assert_eq!(keep_frames(true, true), KEPT_SHORT);
        assert_eq!(keep_frames(true, false), KEPT);
        let Some(gpu) = Gpu::get() else { return };
        let f = Field::new(&gpu.device, &Mapper::new(&gpu.device).unwrap(), 64 << 20, false).expect("a field");
        let a = f.take(BLOCK).unwrap();
        let b = f.take(BLOCK).unwrap();
        assert_eq!((a, b, f.bytes().1), (0, BLOCK, 2 * BLOCK));
        gpu.write_buffer(f.resource(), BLOCK + 64, &[0xAB; 4]);
        f.leave(b, BLOCK, 50);
        f.frame_with(50 + FRAMES, true, true);
        // One frame before KEPT_SHORT: block 1 is still backed.
        f.frame_with(50 + FRAMES + KEPT_SHORT - 1, true, true);
        assert_eq!(f.bytes().1, 2 * BLOCK);
        // At KEPT_SHORT: block 1 is reclaimed immediately via deferred unmap (6.67x faster: 45 vs 300 frames).
        f.frame_with(50 + FRAMES + KEPT_SHORT, true, true);
        assert_eq!(f.bytes(), (BLOCK, BLOCK));
        assert_eq!(gpu.read_buffer(f.resource(), BLOCK + 64, 4), [0; 4]);
        f.frame_with(51 + FRAMES + KEPT_SHORT, true, true);
        assert!(f.lock().gone.is_empty());
        let said = gpu.complaints();
        assert!(said.is_empty(), "{said:?}");
    }

    #[test]
    fn wave_d292_over_budget_fast_reclaim_and_trim_empties() {
        assert_eq!(keep_frames_for(true, true, true), KEPT_OVER);
        assert_eq!(keep_frames_for(true, false, true), KEPT_SHORT);
        assert_eq!(keep_frames_for(true, true, false), KEPT);
        let Some(gpu) = Gpu::get() else { return };
        let f = Field::new(&gpu.device, &Mapper::new(&gpu.device).unwrap(), 64 << 20, false).expect("a field");
        let a = f.take(BLOCK).unwrap();
        let b = f.take(BLOCK).unwrap();
        assert_eq!((a, b, f.bytes().1), (0, BLOCK, 2 * BLOCK));
        f.leave(b, BLOCK, 100);
        f.frame_with_pressure(100 + FRAMES, true, true, true);
        // Backdate empty block to test `trim_empties` min_age filtering cleanly.
        let back = Instant::now() - std::time::Duration::from_millis(400);
        for entry in &mut f.lock().empty {
            entry.2 = back;
        }
        assert_eq!(f.trim_empties(std::time::Duration::from_millis(500)), (0, 0));
        assert_eq!(f.trim_empties(std::time::Duration::from_millis(200)), (1, BLOCK));
        assert_eq!(f.bytes(), (BLOCK, BLOCK));
        f.mapper.settle();
        let said = gpu.complaints();
        assert!(said.is_empty(), "{said:?}");
    }

    #[test]
    fn already_backed_ranges_prefer_the_tightest_fit() {
        let Some(gpu) = Gpu::get() else { return };
        let f = Field::new(&gpu.device, &Mapper::new(&gpu.device).unwrap(), 16 << 20, false).expect("a field");
        let a = f.take(65_536).unwrap();
        let _pin1 = f.take(1024).unwrap();
        let b = f.take(16_384).unwrap();
        let _pin2 = f.take(1024).unwrap();
        f.leave(a, 65_536, 1);
        f.leave(b, 16_384, 1);
        f.frame(1 + FRAMES);
        // Both `a` (64 KiB) and `b` (16 KiB) lie inside the backed first block; 8 KiB chooses `b` instead of splitting `a`.
        assert_eq!(f.take(8192).unwrap(), b);
        assert_eq!(f.take(65_536).unwrap(), a);
        assert!(gpu.complaints().is_empty());
    }

    #[test]
    fn wave_d35_low_block_first_packs_front_and_reclaims_tail_blocks() {
        let Some(gpu) = Gpu::get() else { return };
        let f = Field::new(&gpu.device, &Mapper::new(&gpu.device).unwrap(), 16 << 20, false).expect("a field");
        // Occupy block 0 with a 64 KiB chunk + tail fill, then allocate into block 1 with a 16 KiB chunk + tail fill.
        let b0_hole = f.take(65_536).unwrap();
        let _b0_fill = f.take(BLOCK - 65_536).unwrap();
        let b1_hole = f.take(16_384).unwrap();
        let b1_tail = f.take(16_384).unwrap();
        assert_eq!(blocks_of(b0_hole, 65_536), 0..1);
        assert_eq!(blocks_of(b1_hole, 16_384), 1..2);
        assert_eq!(f.bytes().1, 2 * BLOCK);
        // Free the 64 KiB hole in block 0 and the 16 KiB hole in block 1.
        f.leave(b0_hole, 65_536, 1);
        f.leave(b1_hole, 16_384, 1);
        f.frame(1 + FRAMES);

        // Under global best-fit (`low_block = false`), 8 KiB picks the tighter 16 KiB hole in block 1, pinning block 1!
        {
            let mut books = f.lock();
            let legacy_at = books.addresses_with(8192, false).unwrap();
            assert_eq!(legacy_at, b1_hole, "legacy global best-fit picks tighter tail block 1 hole");
            books.join(legacy_at, 8192);
            // Under Wave D3.5 (`low_block = true`), 8 KiB strictly prefers block 0 over block 1 even though block 1 is tighter!
            let low_at = books.addresses_with(8192, true).unwrap();
            assert_eq!(low_at, b0_hole, "low-block-first must pack block 0 ahead of tail block 1");
            books.join(low_at, 8192);
        }

        // Now take 8 KiB via public `take()` under default ON (or respect LARP_FIELD_LOW_BLOCK=0) and free `b1_tail`.
        let chosen = f.take(8192).unwrap();
        f.leave(b1_tail, 16_384, 20);
        // First tick retires `b1_tail` from `leaving` into `empty` (`since = 20 + FRAMES`); second tick ages it past `KEPT_OVER`.
        f.frame_with_pressure(20 + FRAMES, true, true, true);
        f.frame_with_pressure(20 + FRAMES + KEPT_OVER, true, true, true);
        if low_block_on() {
            assert_eq!(chosen, b0_hole, "default ON must keep tail block 1 unpinned");
            assert_eq!(f.bytes().1, BLOCK, "tail block 1 must drain and reclaim back to 1 backed block");
        } else {
            assert_eq!(chosen, b1_hole, "LARP_FIELD_LOW_BLOCK=0 reverts to global best-fit");
            assert_eq!(f.bytes().1, 2 * BLOCK, "global best-fit pins tail block 1");
        }
        f.mapper.settle();
        assert!(gpu.complaints().is_empty());
    }
}
