//! Constants the card cannot take where they lie, copied once (`docs/PC_RENDER.md`, "Constants").
//!
//! Blocks of constants in the game's files begin on 16 bytes, which was enough for the console; a card of a PC takes them from multiples of
//! 256 only. They lie in memory of the card, which the processor reads a thousand times slower than its own, and change seldom: a copy
//! serves every list until the memory behind it is written again ([`Space::stamp`]).

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};

use super::fast::Map;
use super::space::Space;
use super::views::Mapped;

const SHARDS: usize = 64;
/// Frames without use after which a copy goes. (No list in flight is that old.)
const IDLE: u64 = 600;
/// Memory is taken in pieces of this.
const CHUNK: u64 = 4 << 20;
/// After a failed growth attempt, retry after a short interval of retired frames.
const GROW_BACKOFF: u64 = 8;
/// How much of a copy is compared when one is looked at again.
const LOOK: usize = 1024;

/// `LARP_PC_KEPT_BUDDY=0` disables cross-size buddy coalescing for A/B rollback.
fn buddy_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_PC_KEPT_BUDDY")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

#[derive(Clone, Copy)]
struct Place {
    va: u64,
    short: u64,
    cpu: usize,
    block: Option<Block>,
}

struct Copy {
    at: Place,
    room: u32,
    stamp: u64,
    used: u64,
}

/// A free block stays in its own mapped chunk. Offsets and sizes are measured in bytes.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Block {
    chunk: usize,
    at: u32,
}

/// There are 15 powers of two from 256 bytes through one 4 MiB chunk.
const ORDERS: usize = CHUNK.trailing_zeros() as usize - 8 + 1;

#[derive(Default)]
struct Blocks {
    free: [BTreeSet<Block>; ORDERS],
}

fn order(room: u32) -> Option<usize> {
    (room.is_power_of_two() && (256..=CHUNK as u32).contains(&room)).then(|| room.trailing_zeros() as usize - 8)
}

impl Blocks {
    fn add(&mut self, chunk: usize) {
        let inserted = self.free[ORDERS - 1].insert(Block { chunk, at: 0 });
        debug_assert!(inserted);
    }

    fn take(&mut self, room: u32) -> Option<Block> {
        let want = order(room)?;
        let from = (want..ORDERS).find(|&i| !self.free[i].is_empty())?;
        let block = self.free[from].pop_first()?;
        for i in (want..from).rev() {
            self.free[i].insert(Block { at: block.at + (256 << i), ..block });
        }
        Some(block)
    }

    fn give(&mut self, mut block: Block, room: u32) {
        let mut i = order(room).expect("the order of a kept copy");
        debug_assert!(block.at.is_multiple_of(room) && u64::from(block.at) + u64::from(room) <= CHUNK);
        while i + 1 < ORDERS {
            let buddy = Block { at: block.at ^ (256 << i), ..block };
            if !self.free[i].remove(&buddy) {
                break;
            }
            block.at = block.at.min(buddy.at);
            i += 1;
        }
        let inserted = self.free[i].insert(block);
        debug_assert!(inserted);
    }
}

struct Rooms {
    buddy: bool,
    blocks: Blocks,
    free: HashMap<u32, Vec<Place>>,
    chunks: Vec<Mapped>,
    /// Of the last chunk (legacy non-buddy path only).
    used: u64,
    growing: bool,
    grow_at: u64,
    grow_failed: u64,
    grow_deferred: u64,
}

impl Default for Rooms {
    fn default() -> Self {
        Self {
            buddy: buddy_on(),
            blocks: Blocks::default(),
            free: HashMap::new(),
            chunks: Vec::new(),
            used: 0,
            growing: false,
            grow_at: 0,
            grow_failed: 0,
            grow_deferred: 0,
        }
    }
}

impl Rooms {
    fn place_of(&self, block: Block) -> Place {
        let chunk = &self.chunks[block.chunk];
        let at = u64::from(block.at);
        Place { va: chunk.va + at, short: chunk.short + at, cpu: chunk.cpu + at as usize, block: Some(block) }
    }

    fn push_chunk(&mut self, chunk: Mapped) {
        debug_assert_eq!(chunk.bytes, CHUNK);
        let n = self.chunks.len();
        self.chunks.push(chunk);
        if self.buddy {
            self.blocks.add(n);
        } else {
            self.used = 0;
        }
    }

    fn give(&mut self, room: u32, place: Place) {
        if self.buddy
            && let Some(block) = place.block
        {
            self.blocks.give(block, room);
        } else {
            self.free.entry(room).or_default().push(place);
        }
    }

    fn try_place(&mut self, room: u32) -> Option<Place> {
        if let Some(place) = self.free.get_mut(&room).and_then(Vec::pop) {
            return Some(place);
        }
        if self.buddy {
            let block = self.blocks.take(room)?;
            return Some(self.place_of(block));
        }
        if u64::from(room) > CHUNK {
            return None;
        }
        if self.chunks.last().is_none_or(|chunk| self.used + u64::from(room) > chunk.bytes) {
            return None;
        }
        let (at, chunk) = (self.used, self.chunks.last()?);
        let place = Place { va: chunk.va + at, short: chunk.short + at, cpu: chunk.cpu + at as usize, block: None };
        self.used += u64::from(room);
        Some(place)
    }

    #[cfg(test)]
    fn place(&mut self, room: u32, now: u64, grow: impl FnOnce() -> Option<Mapped>) -> Option<Place> {
        if let Some(place) = self.try_place(room) {
            return Some(place);
        }
        if order(room).is_none() {
            return None;
        }
        if now < self.grow_at {
            self.grow_deferred += 1;
            return None;
        }
        let Some(chunk) = grow() else {
            self.grow_failed += 1;
            self.grow_at = now.saturating_add(GROW_BACKOFF);
            return None;
        };
        self.push_chunk(chunk);
        self.try_place(room)
    }
}

type Shard = Map<(u64, u32), Copy>;

pub(crate) struct Kept {
    space: Arc<Space>,
    shards: [Mutex<Shard>; SHARDS],
    rooms: Mutex<Rooms>,
    grow_ready: Condvar,
    frame: AtomicU64,
    /// Copies made, those made again because their memory was written, and those that went; asked for; looked at again, and those of them that
    /// were not the same although nobody wrote them.
    made: AtomicU64,
    again: AtomicU64,
    gone: AtomicU64,
    asked: AtomicU64,
    looked: AtomicU64,
    stale: AtomicU64,
}

// SAFETY: the places are addresses in memory that is mapped for good; everything else is behind locks or atomic.
unsafe impl Send for Kept {}
// SAFETY: as above.
unsafe impl Sync for Kept {}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The room a copy of `size` bytes takes.
fn room(size: u32) -> u32 {
    size.max(1).next_multiple_of(256).next_power_of_two()
}

impl Kept {
    pub(crate) fn new(space: Arc<Space>) -> Kept {
        let n = || AtomicU64::new(0);
        Kept {
            space,
            shards: std::array::from_fn(|_| Mutex::default()),
            rooms: Mutex::default(),
            grow_ready: Condvar::new(),
            frame: n(),
            made: n(),
            again: n(),
            gone: n(),
            asked: n(),
            looked: n(),
            stale: n(),
        }
    }

    fn shard(&self, address: u64) -> usize {
        ((address >> 4).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58) as usize % SHARDS
    }

    /// Allocates a slot from `self.rooms`, dropping the `rooms` lock (and never holding any shard lock) across
    /// `Space::near_kept(CHUNK)` (`CreateHeap`) so WDDM stalls never block concurrent recording threads.
    fn take_place(&self, room: u32, now: u64) -> Option<Place> {
        order(room)?;
        let mut r = locked(&self.rooms);
        loop {
            if let Some(place) = r.try_place(room) {
                return Some(place);
            }
            if r.growing {
                r = self.grow_ready.wait(r).unwrap_or_else(|e| e.into_inner());
                continue;
            }
            if now < r.grow_at {
                r.grow_deferred += 1;
                return None;
            }
            r.growing = true;
            drop(r);
            struct GrowGuard<'a>(&'a Kept, bool);
            impl Drop for GrowGuard<'_> {
                fn drop(&mut self) {
                    if !self.1 {
                        let mut r = locked(&self.0.rooms);
                        r.growing = false;
                        self.0.grow_ready.notify_all();
                    }
                }
            }
            let mut guard = GrowGuard(self, false);
            let chunk = self.space.near_kept(CHUNK).ok();
            r = locked(&self.rooms);
            r.growing = false;
            guard.1 = true;
            match chunk {
                Some(chunk) => {
                    r.push_chunk(chunk);
                    self.grow_ready.notify_all();
                }
                None => {
                    r.grow_failed += 1;
                    r.grow_at = now.saturating_add(GROW_BACKOFF);
                    self.grow_ready.notify_all();
                    return None;
                }
            }
        }
    }

    /// The card's address of a copy of the constants at a title address, a multiple of 256, and its short one. `None`: nobody sees when their
    /// memory is written, or there is none.
    ///
    /// # Safety
    /// Nobody writes the bytes meanwhile: they are constants a draw is about to use.
    pub(crate) unsafe fn get(&self, address: u64, size: u32) -> Option<(u64, u64)> {
        // (Asked before the bytes are read: what is written meanwhile makes the copy one to be made again.)
        let stamp = self.space.stamp(address, u64::from(size))?;
        let now = self.frame.load(Relaxed);
        self.asked.fetch_add(1, Relaxed);
        let shard_idx = self.shard(address);
        {
            let mut shard = locked(&self.shards[shard_idx]);
            if let Some(c) = shard.get_mut(&(address, size)) {
                c.used = now;
                if c.stamp != stamp {
                    // The engine does not write what a list in flight reads: so none reads the copy of it either.
                    // SAFETY: the caller's; the room is as long.
                    if !unsafe { self.space.read(address, c.at.cpu as *mut u8, u64::from(size)) } {
                        return None;
                    }
                    c.stamp = stamp;
                    self.again.fetch_add(1, Relaxed);
                }
                return Some((c.at.va, c.at.short));
            }
        }
        // Shard lock released before allocating or growing a 4 MiB chunk and reading source bytes.
        let room = room(size);
        let at = self.take_place(room, now)?;
        // SAFETY: as above.
        if !unsafe { self.space.read(address, at.cpu as *mut u8, u64::from(size)) } {
            locked(&self.rooms).give(room, at);
            return None;
        }
        let mut shard = locked(&self.shards[shard_idx]);
        if let Some(c) = shard.get_mut(&(address, size)) {
            c.used = now;
            if c.stamp != stamp {
                // SAFETY: caller guarantees bytes are immutable; `at` holds fresh bytes for `stamp`.
                unsafe { std::ptr::copy_nonoverlapping(at.cpu as *const u8, c.at.cpu as *mut u8, size as usize) };
                c.stamp = stamp;
                self.again.fetch_add(1, Relaxed);
            }
            let existing = (c.at.va, c.at.short);
            drop(shard);
            locked(&self.rooms).give(room, at);
            return Some(existing);
        }
        shard.insert((address, size), Copy { at, room, stamp, used: now });
        self.made.fetch_add(1, Relaxed);
        Some((at.va, at.short))
    }

    /// A frame ended: some copies nobody uses any more go, and one is looked at again.
    pub(crate) fn frame(&self) {
        let now = self.frame.fetch_add(1, Relaxed) + 1;
        let mut shard = locked(&self.shards[now as usize % SHARDS]);
        let mut gone = Vec::new();
        shard.retain(|_, c| {
            let stays = c.used + IDLE > now;
            if !stays {
                gone.push((c.room, c.at));
            }
            stays
        });
        if !shard.is_empty() {
            let which = now as usize / SHARDS % shard.len();
            if let Some((&(address, size), c)) = shard.iter_mut().nth(which) {
                self.look(address, size, c);
            }
        }
        drop(shard);
        if !gone.is_empty() {
            self.gone.fetch_add(gone.len() as u64, Relaxed);
            let mut r = locked(&self.rooms);
            for (room, at) in gone {
                r.give(room, at);
            }
        }
    }

    fn look(&self, address: u64, size: u32, c: &mut Copy) {
        let (mut there, mut here) = ([0u8; LOOK], [0u8; LOOK]);
        let n = LOOK.min(size as usize);
        // SAFETY: the memory behind the address is mapped while it has a stamp; the copy's is for good.
        unsafe {
            if self.space.stamp(address, u64::from(size)) != Some(c.stamp) || !self.space.read(address, there.as_mut_ptr(), n as u64) {
                return;
            }
            std::ptr::copy_nonoverlapping(c.at.cpu as *const u8, here.as_mut_ptr(), n);
        }
        self.looked.fetch_add(1, Relaxed);
        if there[..n] != here[..n] && self.space.stamp(address, u64::from(size)) == Some(c.stamp) {
            if self.stale.fetch_add(1, Relaxed) < 24 {
                let i = (0..n / 4).find(|i| there[4 * i..4 * i + 4] != here[4 * i..4 * i + 4]).unwrap_or(0);
                let word = |of: &[u8]| u32::from_le_bytes([of[4 * i], of[4 * i + 1], of[4 * i + 2], of[4 * i + 3]]);
                tracing::info!(
                    "PC renderer: kept constants are old: {size} bytes at {address:#x}, word {i}: {:08x} was {:08x}",
                    word(&there),
                    word(&here)
                );
            }
            // (Made again at its next use.)
            c.stamp = u64::MAX;
        }
    }

    /// Made, made again, and stale.
    #[cfg(test)]
    pub(crate) fn numbers(&self) -> (u64, u64, u64) {
        (self.made.load(Relaxed), self.again.load(Relaxed), self.stale.load(Relaxed))
    }

    pub(crate) fn line(&self) -> String {
        let n = |v: &AtomicU64| v.load(Relaxed);
        let r = locked(&self.rooms);
        format!(
            "constants off 256 bytes: {} copies made, {} made again, {} gone, asked for {} times; {} MiB; {} looked at again, {} not the same though nobody wrote them; {} growth attempts denied, {} deferred",
            n(&self.made),
            n(&self.again),
            n(&self.gone),
            n(&self.asked),
            r.chunks.len() as u64 * CHUNK >> 20,
            n(&self.looked),
            n(&self.stale),
            r.grow_failed,
            r.grow_deferred,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::testgpu::Gpu;

    #[test]
    fn failed_growth_is_rate_limited_but_free_rooms_are_immediate() {
        let mut rooms = Rooms::default();
        let mut attempts = 0;
        let mut deny = || {
            attempts += 1;
            None
        };
        assert!(rooms.place(256, 12, &mut deny).is_none());
        for now in 12..12 + GROW_BACKOFF {
            assert!(rooms.place(256, now, &mut deny).is_none());
        }
        rooms.give(256, Place { va: 1, short: 2, cpu: 3, block: None });
        assert_eq!(rooms.place(256, 13, &mut deny).map(|place| place.short), Some(2));
        assert!(rooms.place(256, 12 + GROW_BACKOFF, &mut deny).is_none());
        assert_eq!(attempts, 2);
        assert_eq!((rooms.grow_failed, rooms.grow_deferred), (2, GROW_BACKOFF));
    }

    #[test]
    fn free_blocks_split_and_join_without_crossing_chunks() {
        let mut pool = Blocks::default();
        pool.add(0);
        pool.add(1);
        let mut places = Vec::new();
        for _ in 0..2 * CHUNK / 1024 {
            let block = pool.take(1024).expect("a block");
            assert_eq!(block.at % 1024, 0);
            places.push(block);
        }
        assert_eq!(pool.take(256), None);

        // The boundary between two backing allocations must not be merged.
        let n = (CHUNK / 1024) as usize;
        let last = places[n - 1];
        let first = places[n];
        assert_eq!((last.chunk, first.chunk), (0, 1));
        pool.give(last, 1024);
        pool.give(first, 1024);
        assert_eq!(pool.take(2048), None);
        assert_eq!(pool.take(1024), Some(last));
        assert_eq!(pool.take(1024), Some(first));

        // Leave every other 1 KiB block live; no pair is free.
        for &block in places.iter().step_by(2) {
            pool.give(block, 1024);
        }
        assert_eq!(pool.take(2048), None);
        // Now both buddies can be merged, even across many size classes.
        for &block in places.iter().skip(1).step_by(2) {
            pool.give(block, 1024);
        }
        let all0 = pool.take(CHUNK as u32).expect("the first chunk");
        let all1 = pool.take(CHUNK as u32).expect("the second chunk");
        assert_eq!((all0, all1), (Block { chunk: 0, at: 0 }, Block { chunk: 1, at: 0 }));

        // The same return path is used when a new copy cannot be read.
        pool.give(all0, CHUNK as u32);
        let failed = pool.take(256).expect("a tiny block");
        pool.give(failed, 256);
        assert_eq!(pool.take(CHUNK as u32), Some(all0));
        assert_eq!(pool.take(0), None);
        assert_eq!(pool.take(384), None);
        assert_eq!(pool.take((CHUNK as u32) * 2), None);
    }

    #[test]
    fn expired_constant_copies_make_room_for_different_sizes() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("the space"));
        let kept = Kept::new(space.clone());
        locked(&kept.rooms).buddy = true;
        let base = 7u64 << 30;
        let large = 64 << 10;
        let small = large / 2;
        space.hold(base, CHUNK).expect("held");
        let first_data = vec![0x5au8; large as usize];
        let other_data = vec![0xa5u8; large as usize];
        // SAFETY: all memory is held; nobody else writes or reads it concurrently.
        for i in 0..CHUNK / u64::from(large) {
            let address = base + i * u64::from(large);
            let data = if i == 0 { &first_data } else { &other_data };
            unsafe {
                space.write(address, data.as_ptr(), u64::from(large)).expect("written");
                kept.get(address, large).expect("a large copy");
            }
        }
        assert_eq!(locked(&kept.rooms).chunks.len(), 1);
        let first = unsafe { kept.get(base, large).expect("the first copy") };
        for _ in 0..IDLE / 2 {
            kept.frame();
        }
        // Keep the first copy alive. All its neighbors are allowed to expire.
        assert_eq!(unsafe { kept.get(base, large) }, Some(first));
        for _ in 0..IDLE / 2 + SHARDS as u64 {
            kept.frame();
        }
        let mut addresses = std::collections::BTreeSet::new();
        assert!(addresses.insert(first.0));
        // Half-size copies fit in the expired neighboring blocks.
        for i in 2..CHUNK / u64::from(small) {
            let address = base + i * u64::from(small);
            let found = unsafe { kept.get(address, small).expect("a small copy") };
            assert!(addresses.insert(found.0), "live copies overlap");
            assert!(found.0 + u64::from(small) <= first.0 || found.0 >= first.0 + u64::from(large), "overlaps the first live copy");
            assert_eq!((found.0 % 256, found.1 % 256), (0, 0));
            let shard = locked(&kept.shards[kept.shard(address)]);
            let copy = &shard[&(address, small)];
            let rooms = locked(&kept.rooms);
            let chunk = rooms.chunks.iter().find(|c| (c.va..c.va + c.bytes).contains(&found.0)).expect("a chunk");
            let offset = found.0 - chunk.va;
            assert_eq!(offset % u64::from(small), 0);
            assert_eq!((found.1, copy.at.cpu), (chunk.short + offset, chunk.cpu + offset as usize));
            if i == 2 {
                assert_eq!(gpu.read_buffer(&chunk.resource, offset, u64::from(small)), &other_data[..small as usize]);
            }
        }
        assert_eq!(locked(&kept.rooms).chunks.len(), 1, "expired copies can serve a different room size");
        assert_eq!(unsafe { kept.get(base, large) }, Some(first));
        {
            let rooms = locked(&kept.rooms);
            let chunk = &rooms.chunks[0];
            let read = gpu.read_buffer(&chunk.resource, first.0 - chunk.va, u64::from(large));
            assert_eq!(read, first_data);
        }

        // Free neighboring halves, then request large copies again. This requires merging the halves.
        for _ in 0..IDLE + SHARDS as u64 {
            kept.frame();
        }
        let mut merged = std::collections::BTreeSet::new();
        for i in 0..CHUNK / u64::from(large) {
            let address = base + i * u64::from(large);
            let found = unsafe { kept.get(address, large).expect("a merged large copy") };
            let rooms = locked(&kept.rooms);
            let chunk = rooms.chunks.iter().find(|c| (c.va..c.va + c.bytes).contains(&found.0)).expect("a chunk");
            assert_eq!((found.0 - chunk.va) % u64::from(large), 0);
            assert!(merged.insert(found.0), "large copies overlap");
        }
        assert_eq!(locked(&kept.rooms).chunks.len(), 1);
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    /// In a long game all second addresses are given to somebody. The constants that get none are copied, and the copies need low addresses too:
    /// without any they were read back from the card for every draw.
    #[test]
    fn there_is_room_for_copies_when_no_second_address_is_left() {
        let Some(gpu) = Gpu::get() else { return };
        let mut space = Space::new(&gpu.device).expect("the space");
        space.test_no_more_aliases();
        let space = Arc::new(space);
        let kept = Kept::new(space.clone());
        let (from, each, count) = (7u64 << 30, 65536u64, 150u32);
        space.hold(from, each * u64::from(count)).expect("held");
        let bytes: Vec<u32> = (0..count).flat_map(|n| vec![n; each as usize / 4]).collect();
        // SAFETY: our own words.
        unsafe { space.write(from, bytes.as_ptr().cast(), each * u64::from(count)) }.expect("written");
        for _ in 0..3 {
            for n in 1..count {
                let at = from + each * u64::from(n);
                assert_eq!(space.short(at, 65536), None);
                // SAFETY: nobody else writes here.
                let copy = unsafe { kept.get(at, 65536) }.expect("a copy");
                assert!(copy.1 != 0 && copy.1 < super::super::space::SHORT);
            }
            kept.frame();
        }
        // Each once, however often it is asked for.
        assert_eq!((kept.numbers(), locked(&kept.rooms).chunks.len()), ((u64::from(count) - 1, 0, 0), 3));
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn a_copy_serves_until_its_memory_is_written_again() {
        let Some(gpu) = Gpu::get() else { return };
        let space = Arc::new(Space::new(&gpu.device).expect("the space"));
        let kept = Kept::new(space.clone());
        let address = (7u64 << 30) + 65536 - 32;
        space.hold(address, 4096).expect("held");
        let write = |to: u64, value: u32, words: usize| {
            let bytes = vec![value; words];
            // SAFETY: our own words.
            unsafe { space.write(to, bytes.as_ptr().cast(), 4 * words as u64) }.expect("written");
        };
        // (Over the end of a piece of 64 KiB.)
        write(address, 5, 48);
        // SAFETY: nobody else writes here.
        let get = |size: u32| unsafe { kept.get(address, size) };
        let first = get(192).expect("a copy");
        assert!(first.0 % 256 == 0 && first.1 % 256 == 0 && first.1 < super::super::space::SHORT);
        let chunk = |at: u64| {
            let r = locked(&kept.rooms);
            let c = r.chunks.iter().find(|c| (c.va..c.va + c.bytes).contains(&at)).expect("a chunk");
            (c.resource.clone(), at - c.va)
        };
        let words = |at: u64| {
            let (buffer, place) = chunk(at);
            let bytes = gpu.read_buffer(&buffer, place, 192);
            (u32::from_le_bytes(bytes[..4].try_into().unwrap()), u32::from_le_bytes(bytes[188..].try_into().unwrap()))
        };
        assert_eq!(words(first.0), (5, 5));
        for _ in 0..3 {
            assert_eq!(get(192), Some(first));
        }
        assert_eq!(kept.numbers(), (1, 0, 0));
        // Written in the second piece alone: the copy is made again, in its place. Another length is another copy.
        write(address + 188, 6, 1);
        assert_eq!((get(192), words(first.0), kept.numbers()), (Some(first), (5, 6), (1, 1, 0)));
        assert!(get(64).is_some_and(|c| c.0 != first.0) && kept.numbers() == (2, 1, 0));
        // What changes behind the engine's back is found by looking, and put right.
        // SAFETY: mapped memory of the card's.
        unsafe { space.pointer(address).unwrap().cast::<u32>().write_unaligned(9) };
        for _ in 0..8 * SHARDS {
            kept.frame();
            assert!(get(192).is_some());
        }
        assert_eq!((words(first.0), kept.numbers().2 >= 1), ((9, 6), true));
        // Unused for long it goes, and its room serves the next.
        for _ in 0..IDLE as usize + SHARDS {
            kept.frame();
        }
        assert_eq!(locked(&kept.shards[kept.shard(address)]).len(), 0);
        assert!(get(192).is_some() && locked(&kept.rooms).chunks.len() == 1);
        // No memory, or memory nobody sees written: no copy.
        // SAFETY: as above.
        unsafe { assert!(kept.get(9 << 30, 64).is_none() && kept.get(address, 0).is_none()) };
        println!("{}", kept.line());
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }
}
