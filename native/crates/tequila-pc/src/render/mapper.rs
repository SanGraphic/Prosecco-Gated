//! The queue that puts memory behind the card's addresses ([`Mapper`]).
//!
//! `UpdateTileMappings` is work of a queue, done some 0.1 ms after it was asked for. Nobody waits for it here: the processor writes through a
//! heap's own address, and what the card does at the new place stands in lists that are submitted later. So whoever submits lists lets their
//! queue wait on the card for what was mapped until then ([`Mapper::before`]), which as a rule is done long before.
//!
//! To ask the queue takes 20 to 40 microseconds, for one tile or for a hundred, and to be told when it is done as long again. When a street comes into sight
//! a thousand buffers do, all at once. So what is asked for is only written down ([`Mapper::map`]), and goes to the queue in one go: a moment later, by a
//! thread that does nothing else ([`Mapper::work`]), or at the latest when lists are submitted.
//!
//! With `ASYNC_MAPPING` (`LARP_ASYNC_MAPPING=0` disables), submission threads issue D3D12 wait-before-signal on the worker's reserved fence value
//! without blocking behind `UpdateTileMappings`, while preserving deferred empty-heap unmaps, zero-alloc scratch buffers, per-queue wait deduplication,
//! cached fence completion, and GPU-side compaction (`copy_and_map`) on a single sticky-failure [`Timeline`].
use std::cmp::Reverse;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use crate::d3d::err;

/// Enables deferred unmap bypass, per-queue `Wait` deduplication, cached fence completion, and zero-alloc `UpdateTileMappings` scratch (`LARP_MAPPER_OPT=0` disables).
fn mapper_opt_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_MAPPER_OPT")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// Enables wait-before-signal off-thread mapping (`LARP_ASYNC_MAPPING=0` disables).
fn async_mapping_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_ASYNC_MAPPING")
            .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
    })
}

/// Reusable scratch buffers held under `Mapper::telling` to avoid millions of per-flush heap allocations.
#[derive(Default)]
struct Scratch {
    rows: Vec<(usize, usize, Row)>,
    tiles: Vec<(usize, u32, Reverse<usize>, u32)>,
    batches: Vec<(usize, usize, usize)>,
    batch_rows: Vec<Row>,
    starts: Vec<D3D12_TILED_RESOURCE_COORDINATE>,
    sizes: Vec<D3D12_TILE_REGION_SIZE>,
    from: Vec<u32>,
    tile_counts: Vec<u32>,
}

const QUEUE_CACHE: usize = 16;

/// Tiles in a row: where they lie in the buffer, which of the heap's they are, and how many.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Row {
    pub(super) to: u32,
    pub(super) from: u32,
    pub(super) tiles: u32,
}

/// So long others may come with the first, before the thread goes to the queue with them.
const GATHER: Duration = Duration::from_micros(200);

/// A row as it was asked for.
struct Asked {
    buffer: ID3D12Resource,
    heap: Option<ID3D12Heap>,
    row: Row,
}

/// What the queue has not been told yet.
struct Pending {
    rows: Vec<Asked>,
    /// Whether any pending row requires upcoming queue submissions to flush/wake and wait (backing/remaps or explicit unmaps; false for deferred empty-heap unmaps).
    has_urgent: bool,
    /// The fence is given this behind them.
    value: u64,
    /// Highest fence value (reserved, in-flight inside `telling`, or published) containing an urgent mapping or compaction.
    urgent_target: u64,
    /// The thread that goes to the queue sleeps until somebody wakes it.
    asleep: bool,
    /// A submission thread is already waiting for the pending batch's reserved fence value.
    wanted: bool,
}

/// The mapping worker and submission threads share one monotonically increasing timeline.
/// A drained batch cannot be retried as an empty success after its signal failed.
#[derive(Default)]
struct Timeline {
    told: AtomicU64,
    failed: OnceLock<(u32, String)>,
}

impl Timeline {
    fn check(&self) -> Result<(), String> {
        match self.failed.get() {
            None => Ok(()),
            Some((_, why)) => Err(why.clone()),
        }
    }

    #[cold]
    fn fail(&self, op: &str, target: u64, completed: u64, hr: u32) -> String {
        self.failed
            .get_or_init(|| {
                let last = self.told.load(Acquire);
                (hr, format!("mapping {op} failed: target={target} last_signalled={last} observed={completed} HRESULT={hr:#010x}"))
            })
            .1
            .clone()
    }

    fn publish(&self, value: u64, signal: windows::core::Result<()>, completed: impl FnOnce() -> u64) -> Result<(), String> {
        signal.map_err(|why| self.fail("signal", value, completed(), why.code().0 as u32))?;
        self.check()?;
        self.told.store(value, Release);
        Ok(())
    }

    fn progress(&self, raw: u64) -> Result<u64, String> {
        self.check()?;
        if raw == u64::MAX {
            return Err(self.fail("completion", self.told.load(Acquire), raw, 0x887A0005));
        }
        Ok(raw)
    }

    fn wait_for(&self, n: u64, raw: u64, wait: impl FnOnce() -> windows::core::Result<()>) -> Result<u64, String> {
        let done = self.progress(raw)?;
        if done < n {
            wait().map_err(|why| self.fail("consumer wait", n, done, why.code().0 as u32))?;
        }
        self.check()?;
        Ok(done)
    }
}

/// A GPU-side 64 KiB tile copy executed strictly ahead of tile remappings on [`Mapper`]'s COPY queue.
pub(super) struct CopyOp {
    pub(super) dst: ID3D12Resource,
    pub(super) dst_offset: u64,
    pub(super) src: ID3D12Resource,
    pub(super) src_offset: u64,
    pub(super) bytes: u64,
}

struct CopyFlight {
    value: u64,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    _held: Vec<ID3D12Resource>,
}

struct CopyPool {
    flights: VecDeque<CopyFlight>,
    idle: Vec<(ID3D12CommandAllocator, ID3D12GraphicsCommandList)>,
}

/// See the module.
pub(crate) struct Mapper {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    pending: Mutex<Pending>,
    /// There is something for the thread.
    some: Condvar,
    /// (One batch after the other, and the fence's values go up; owns reusable scratch buffers.)
    telling: Mutex<Scratch>,
    timeline: Timeline,
    copies: Mutex<CopyPool>,
    /// Whether `pending.rows` currently has an urgent mapping that synchronous `before()` must flush.
    urgent_pending: AtomicBool,
    /// Whether the background `work()` thread is active (when false, e.g. unit tests, deferred unmaps flush synchronously).
    worker_live: AtomicBool,
    /// Whether wait-before-signal off-thread mapping is active (`work()` running with `LARP_ASYNC_MAPPING` enabled).
    working: AtomicBool,
    /// Retain the resources of a batch whose signal was rejected until teardown.
    stranded: OnceLock<Vec<Asked>>,
    /// The last fence value containing an urgent mapping/relocation that synchronous execution queues must wait for.
    needed: AtomicU64,
    /// Monotonic highest reserved/in-flight/published urgent fence target (closes `!working && opt` race while `tell()` is in flight).
    urgent_target: AtomicU64,
    /// Monotonically cached highest valid completed fence value (never poisoned by `u64::MAX` device removal).
    completed_cached: AtomicU64,
    /// Lock-free per-queue cache of the highest urgent fence value each `ID3D12CommandQueue` has already waited on.
    waited_queues: [(AtomicUsize, AtomicU64); QUEUE_CACHE],
    /// Retains strong COM references to queues stored in `waited_queues` so raw pointers can never be freed and ABA-reused.
    pinned_queues: Mutex<Vec<ID3D12CommandQueue>>,
    calls: AtomicU64,
    asked: AtomicU64,
    waits: AtomicU64,
    waits_skipped: AtomicU64,
    polls_avoided: AtomicU64,
    compaction_yields: AtomicU64,
}

// SAFETY: D3D12 queues and fences are free-threaded.
unsafe impl Send for Mapper {}
// SAFETY: as above.
unsafe impl Sync for Mapper {}

/// The calls that come to the same as `rows` one after the other, each a buffer (by some number), a heap (0: none) and the row: of each place in a buffer
/// only what it shows in the end, and all of one buffer and one heap in one call. With each call the number of one of its rows.
/// Writes results into reusable `batches` (`(asked_index, start, len)`) and `batch_rows` with zero per-call heap allocations after warmup.
fn calls_into(
    rows: &[(usize, usize, Row)],
    tiles: &mut Vec<(usize, u32, Reverse<usize>, u32)>,
    batches: &mut Vec<(usize, usize, usize)>,
    batch_rows: &mut Vec<Row>,
) {
    tiles.clear();
    batches.clear();
    batch_rows.clear();
    // Tile by tile: the buffer, the place in it, which row it is of (the later first), and which of the heap's it is.
    for (n, &(buffer, _, r)) in rows.iter().enumerate() {
        for i in 0..r.tiles {
            tiles.push((buffer, r.to + i, Reverse(n), r.from + i));
        }
    }
    tiles.sort_unstable();
    tiles.dedup_by_key(|t| (t.0, t.1));
    let heap = |t: &(usize, u32, Reverse<usize>, u32)| rows[t.2.0].1;
    // (Places stay in their order.)
    tiles.sort_by_key(|t| (t.0, heap(t)));
    for some in tiles.chunk_by(|a, b| a.0 == b.0 && heap(a) == heap(b)) {
        let nothing = heap(&some[0]) == 0;
        let start = batch_rows.len();
        for r in some.chunk_by(|a, b| a.1 + 1 == b.1 && (nothing || a.3 + 1 == b.3)) {
            batch_rows.push(Row { to: r[0].1, from: if nothing { 0 } else { r[0].3 }, tiles: r.len() as u32 });
        }
        batches.push((some[0].2.0, start, batch_rows.len() - start));
    }
}

#[cfg(test)]
fn calls(rows: &[(usize, usize, Row)]) -> Vec<(usize, Vec<Row>)> {
    let (mut tiles, mut batches, mut batch_rows) = (Vec::new(), Vec::new(), Vec::new());
    calls_into(rows, &mut tiles, &mut batches, &mut batch_rows);
    batches.into_iter().map(|(n, start, len)| (n, batch_rows[start..start + len].to_vec())).collect()
}

impl Mapper {
    pub(crate) fn new(device: &ID3D12Device) -> Result<Arc<Mapper>, String> {
        // SAFETY: plain creations.
        let (queue, fence) = unsafe {
            let desc = D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COPY, ..Default::default() };
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&desc).map_err(err("the mapping queue"))?;
            (queue, device.CreateFence(0, D3D12_FENCE_FLAG_NONE).map_err(err("the mapping fence"))?)
        };
        let made = Arc::new(Mapper {
            device: device.clone(),
            queue,
            fence,
            pending: Mutex::new(Pending { rows: Vec::new(), has_urgent: false, value: 1, urgent_target: 0, asleep: false, wanted: false }),
            some: Condvar::new(),
            telling: Mutex::new(Scratch::default()),
            timeline: Timeline::default(),
            copies: Mutex::new(CopyPool { flights: VecDeque::new(), idle: Vec::new() }),
            urgent_pending: AtomicBool::new(false),
            worker_live: AtomicBool::new(false),
            working: AtomicBool::new(false),
            stranded: OnceLock::new(),
            needed: AtomicU64::new(0),
            urgent_target: AtomicU64::new(0),
            completed_cached: AtomicU64::new(0),
            waited_queues: std::array::from_fn(|_| (AtomicUsize::new(0), AtomicU64::new(0))),
            pinned_queues: Mutex::new(Vec::new()),
            calls: AtomicU64::new(0),
            asked: AtomicU64::new(0),
            waits: AtomicU64::new(0),
            waits_skipped: AtomicU64::new(0),
            polls_avoided: AtomicU64::new(0),
            compaction_yields: AtomicU64::new(0),
        });
        #[cfg(test)]
        tests::ALL.lock().unwrap_or_else(|e| e.into_inner()).push((Interface::as_raw(device) as usize, Arc::downgrade(&made)));
        Ok(made)
    }

    fn pending(&self) -> MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Shows tiles of a heap in a reserved buffer, for lists that are submitted from now on. Without a heap nothing is there: it reads as noughts, and what
    /// is written there is lost.
    pub(super) fn map(&self, buffer: &ID3D12Resource, heap: Option<&ID3D12Heap>, rows: &[Row]) {
        self.enqueue(buffer, heap, rows, true);
    }

    /// Resolve and retain the entire multi-group mapping request before taking `pending`.
    /// No queue can observe a prefix if a later window or heap fails to resolve.
    pub(super) fn map_groups<'a, R: Iterator<Item = Row>>(
        &self,
        count: usize,
        groups: impl Iterator<Item = Result<(&'a ID3D12Resource, &'a ID3D12Heap, R), String>>,
    ) -> Result<(), String> {
        let mut asked = Vec::with_capacity(count);
        for group in groups {
            let (buffer, heap, rows) = group?;
            for row in rows {
                asked.push(Asked { buffer: buffer.clone(), heap: Some(heap.clone()), row });
            }
        }
        if asked.is_empty() {
            return Ok(());
        }
        let added = asked.len() as u64;
        let mut p = self.pending();
        p.rows.append(&mut asked);
        p.has_urgent = true;
        p.urgent_target = p.urgent_target.max(p.value);
        self.urgent_target.fetch_max(p.value, Release);
        self.urgent_pending.store(true, Release);
        let asleep = std::mem::take(&mut p.asleep);
        drop(p);
        self.asked.fetch_add(added, Relaxed);
        if asleep {
            self.some.notify_one();
        }
        Ok(())
    }

    /// Queues NULL-unmaps of retired empty heaps without forcing active Graphics/Compute queues to flush or stall on `before()`.
    /// The background `Mapper::work()` thread coalesces them in batches while `space.rs` still waits on `done() >= sent()` before dropping the heap.
    pub(super) fn unmap_deferred(&self, buffer: &ID3D12Resource, rows: &[Row]) {
        let urgent = !mapper_opt_on() || !self.worker_live.load(Acquire);
        self.enqueue(buffer, None, rows, urgent);
    }

    fn enqueue(&self, buffer: &ID3D12Resource, heap: Option<&ID3D12Heap>, rows: &[Row], urgent: bool) {
        if rows.is_empty() {
            return;
        }
        let mut p = self.pending();
        p.rows.extend(rows.iter().map(|&row| Asked { buffer: buffer.clone(), heap: heap.cloned(), row }));
        if urgent || !mapper_opt_on() {
            p.has_urgent = true;
            p.urgent_target = p.urgent_target.max(p.value);
            self.urgent_target.fetch_max(p.value, Release);
            self.urgent_pending.store(true, Release);
        }
        let asleep = std::mem::take(&mut p.asleep);
        drop(p);
        self.asked.fetch_add(rows.len() as u64, Relaxed);
        if asleep {
            self.some.notify_one();
        }
    }

    /// Everything mapped so far is so once the fence has come to this value ([`Self::done`]).
    pub(super) fn sent(&self) -> u64 {
        let p = self.pending();
        p.value - u64::from(p.rows.is_empty())
    }

    /// Tells the queue of what it does not know yet.
    pub(super) fn tell(&self) -> Result<(), String> {
        let mut scratch = self.telling.lock().unwrap_or_else(|e| e.into_inner());
        self.timeline.check()?;
        let (asked, value, urgent) = {
            let mut p = self.pending();
            if p.rows.is_empty() {
                self.urgent_pending.store(false, Release);
                return Ok(());
            }
            p.wanted = false;
            let value = p.value;
            p.value += 1;
            let urgent = std::mem::take(&mut p.has_urgent);
            if urgent || !mapper_opt_on() {
                p.urgent_target = p.urgent_target.max(value);
                self.urgent_target.fetch_max(value, Release);
            }
            self.urgent_pending.store(false, Release);
            (std::mem::take(&mut p.rows), value, urgent)
        };
        let heap = |a: &Asked| a.heap.as_ref().map_or(0, |h| h.as_raw() as usize);
        scratch.rows.clear();
        scratch.rows.extend(asked.iter().map(|a| (a.buffer.as_raw() as usize, heap(a), a.row)));
        {
            let Scratch { rows, tiles, batches, batch_rows, .. } = &mut *scratch;
            calls_into(rows, tiles, batches, batch_rows);
        }
        for i in 0..scratch.batches.len() {
            let (n, start, len) = scratch.batches[i];
            self.call_with_scratch_range(&mut scratch, &asked[n].buffer, asked[n].heap.as_ref(), start, len);
        }
        // SAFETY: our queue and fence.
        let signal = unsafe { self.queue.Signal(&self.fence, value) };
        self.timeline.publish(value, signal, || self.raw()).inspect_err(|_| {
            let _ = self.stranded.set(asked);
        })?;
        if urgent || !mapper_opt_on() {
            self.needed.fetch_max(value, Release);
        }
        Ok(())
    }

    fn call_with_scratch_range(&self, scratch: &mut Scratch, buffer: &ID3D12Resource, heap: Option<&ID3D12Heap>, start: usize, len: usize) {
        let Scratch { batch_rows, starts, sizes, from, tile_counts, .. } = scratch;
        let rows = &batch_rows[start..start + len];
        starts.clear();
        sizes.clear();
        from.clear();
        tile_counts.clear();
        let mut total_tiles = 0u32;
        for r in rows {
            starts.push(D3D12_TILED_RESOURCE_COORDINATE { X: r.to, ..Default::default() });
            sizes.push(D3D12_TILE_REGION_SIZE { NumTiles: r.tiles, ..Default::default() });
            from.push(r.from);
            tile_counts.push(r.tiles);
            total_tiles += r.tiles;
        }
        let nothing = D3D12_TILE_RANGE_FLAG_NULL;
        let (ranges, flags, from_ptr, tiles_ptr) = match heap {
            Some(_) => (rows.len() as u32, None, Some(from.as_ptr()), tile_counts.as_ptr()),
            None => (1, Some(&raw const nothing), None, &raw const total_tiles),
        };
        // SAFETY: tiles inside the caller's buffer and heap; the scratch arrays live for the call and are as long as it is told.
        unsafe {
            self.queue.UpdateTileMappings(
                buffer,
                rows.len() as u32,
                Some(starts.as_ptr()),
                Some(sizes.as_ptr()),
                heap,
                ranges,
                flags,
                from_ptr,
                Some(tiles_ptr),
                D3D12_TILE_MAPPING_FLAG_NONE,
            );
        }
        self.calls.fetch_add(1, Relaxed);
    }

    /// Goes to the queue with what is asked for, a moment after the first, until the process ends. (Where nobody is in here that happens when lists are
    /// submitted.)
    pub(crate) fn work(&self) {
        // A graphics queue may already be waiting for a reserved signal. Never
        // leave the worker absent while the rest of the process keeps running.
        // We stop on unwind and never reuse any partially changed state.
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.serve())).is_err() {
            let target = self.timeline.told.load(Acquire).saturating_add(1);
            let why = self.timeline.fail("worker panic", target, self.raw(), 0x8000_4005);
            self.required::<()>(Err(why), "mapping worker");
        }
    }

    fn serve(&self) {
        let direct = async_mapping_on();
        struct Worker<'a>(&'a AtomicBool, &'a AtomicBool);
        impl Drop for Worker<'_> {
            fn drop(&mut self) {
                // During unwind work() will latch a failed timeline. Until then
                // the submitter must keep waiting on the worker's reservation.
                if !std::thread::panicking() {
                    self.0.store(false, Release);
                    self.1.store(false, Release);
                }
            }
        }
        if direct {
            use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority};
            // SAFETY: only the current dedicated mapping thread is affected.
            let _ = unsafe { SetThreadPriority(GetCurrentThread(), crate::engine::order::above_the_rest()) };
            self.working.store(true, Release);
        }
        self.worker_live.store(true, Release);
        let _active = Worker(&self.working, &self.worker_live);
        loop {
            let mut p = self.pending();
            while p.rows.is_empty() {
                p.asleep = true;
                p = self.some.wait(p).unwrap_or_else(|e| e.into_inner());
            }
            p.asleep = false;
            if direct {
                drop(self.some.wait_timeout_while(p, GATHER, |p| !p.wanted).unwrap_or_else(|e| e.into_inner()));
            } else {
                drop(p);
                std::thread::sleep(GATHER);
            }
            self.required(self.tell(), "mapping worker");
        }
    }

    fn raw(&self) -> u64 {
        // SAFETY: a plain query.
        unsafe { self.fence.GetCompletedValue() }
    }

    /// Never return from a failed prerequisite into submission or heap retirement.
    fn required<T>(&self, result: Result<T, String>, at: &str) -> T {
        result.unwrap_or_else(|why| {
            let hr = self.timeline.failed.get().map_or(0x8000_4005, |f| f.0);
            super::crash::dependency(&self.device, &format!("{at}: {why}"), hr)
        })
    }

    /// How far the card is. Never approves retirement after device removal or a failed timeline.
    pub(super) fn done(&self) -> u64 {
        let v = self.required(self.timeline.progress(self.raw()), "mapping retirement");
        self.completed_cached.fetch_max(v, Release);
        v
    }

    pub(super) fn failed(&self) -> bool {
        self.timeline.failed.get().is_some()
    }

    /// A failed wait must not return to a caller that will still publish a landing.
    pub(super) fn require_before(&self, queue: &ID3D12CommandQueue, which: usize, lists: usize) {
        if let Err(why) = self.before(queue) {
            self.required(Err::<(), _>(why), &format!("queue={which} lists={lists}"));
        }
    }

    /// Executes GPU-to-GPU tile copies on the COPY queue followed strictly in-order by `maps` (`UpdateTileMappings`),
    /// then signals the mapper fence on the shared [`Timeline`] so every subsequent queue submission sees both copies and remaps atomically.
    pub(super) fn copy_and_map(&self, ops: &[CopyOp], maps: &[(ID3D12Resource, Option<ID3D12Heap>, Row)]) -> Result<u64, String> {
        if ops.is_empty() && maps.is_empty() {
            self.timeline.check()?;
            return Ok(self.timeline.told.load(Acquire));
        }
        let scratch = self.telling.lock().unwrap_or_else(|e| e.into_inner());
        self.copy_and_map_with(scratch, ops, maps)
    }

    /// Non-blocking variant of `copy_and_map` for background `space.rs::compact_step()`: if `pc-mapper` currently
    /// holds `self.telling` inside a WDDM-delayed `UpdateTileMappings`, yields `Ok(None)` immediately so compaction
    /// never holds `relocate_lock.write()` + `backing` across a 500 ms WDDM stall.
    pub(super) fn try_copy_and_map(
        &self,
        ops: &[CopyOp],
        maps: &[(ID3D12Resource, Option<ID3D12Heap>, Row)],
    ) -> Result<Option<u64>, String> {
        if ops.is_empty() && maps.is_empty() {
            self.timeline.check()?;
            return Ok(Some(self.timeline.told.load(Acquire)));
        }
        let scratch = match self.telling.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::WouldBlock) => {
                self.compaction_yields.fetch_add(1, Relaxed);
                return Ok(None);
            }
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        };
        self.copy_and_map_with(scratch, ops, maps).map(Some)
    }

    fn copy_and_map_with(
        &self,
        mut scratch: MutexGuard<'_, Scratch>,
        ops: &[CopyOp],
        maps: &[(ID3D12Resource, Option<ID3D12Heap>, Row)],
    ) -> Result<u64, String> {
        self.timeline.check()?;

        // Prepare and close the COPY list BEFORE touching `pending` or bumping `p.value`, so any allocator/list
        // creation/close failure never strands a wait-before-signal consumer on an unsignalled fence target.
        let prepared = if !ops.is_empty() {
            let reached = self.timeline.progress(self.raw())?;
            self.completed_cached.fetch_max(reached, Release);
            let (allocator, list) = {
                let mut pool = self.copies.lock().unwrap_or_else(|e| e.into_inner());
                while pool.flights.front().is_some_and(|f| f.value <= reached) {
                    let f = pool.flights.pop_front().expect("just seen");
                    pool.idle.push((f.allocator, f.list));
                }
                match pool.idle.pop() {
                    Some((a, l)) => {
                        // SAFETY: completed copy allocator & list, reset for reuse.
                        unsafe {
                            a.Reset().map_err(err("compaction copy allocator reset"))?;
                            l.Reset(&a, None).map_err(err("compaction copy list reset"))?;
                        }
                        (a, l)
                    }
                    None => {
                        // SAFETY: plain COPY allocator and command list creation.
                        unsafe {
                            let a: ID3D12CommandAllocator =
                                self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY).map_err(err("compaction copy allocator"))?;
                            let l: ID3D12GraphicsCommandList =
                                self.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &a, None).map_err(err("compaction copy list"))?;
                            (a, l)
                        }
                    }
                }
            };
            let mut held = Vec::with_capacity(ops.len() * 2);
            // SAFETY: valid live whole-heap buffers and in-bounds offsets; held until fence reaches `value`.
            let cmd = unsafe {
                for op in ops {
                    list.CopyBufferRegion(&op.dst, op.dst_offset, &op.src, op.src_offset, op.bytes);
                    held.push(op.dst.clone());
                    held.push(op.src.clone());
                }
                list.Close().map_err(err("compaction copy list close"))?;
                list.cast::<ID3D12CommandList>().map_err(err("compaction copy list cast"))?
            };
            Some((allocator, list, cmd, held))
        } else {
            None
        };

        let (prior, value) = {
            let mut p = self.pending();
            let prior = std::mem::take(&mut p.rows);
            p.has_urgent = false;
            p.wanted = false;
            let value = p.value;
            p.value += 1;
            p.urgent_target = p.urgent_target.max(value);
            self.urgent_target.fetch_max(value, Release);
            self.urgent_pending.store(false, Release);
            (prior, value)
        };
        if !prior.is_empty() {
            let heap = |a: &Asked| a.heap.as_ref().map_or(0, |h| h.as_raw() as usize);
            scratch.rows.clear();
            scratch.rows.extend(prior.iter().map(|a| (a.buffer.as_raw() as usize, heap(a), a.row)));
            {
                let Scratch { rows, tiles, batches, batch_rows, .. } = &mut *scratch;
                calls_into(rows, tiles, batches, batch_rows);
            }
            for i in 0..scratch.batches.len() {
                let (n, start, len) = scratch.batches[i];
                self.call_with_scratch_range(&mut scratch, &prior[n].buffer, prior[n].heap.as_ref(), start, len);
            }
        }
        let flight = if let Some((allocator, list, cmd, held)) = prepared {
            // SAFETY: closed COPY list whose buffers are retained in `flight`.
            unsafe { self.queue.ExecuteCommandLists(&[Some(cmd)]) };
            Some(CopyFlight { value, allocator, list, _held: held })
        } else {
            None
        };
        if !maps.is_empty() {
            let heap = |m: &(ID3D12Resource, Option<ID3D12Heap>, Row)| m.1.as_ref().map_or(0, |h| h.as_raw() as usize);
            scratch.rows.clear();
            scratch.rows.extend(maps.iter().map(|m| (m.0.as_raw() as usize, heap(m), m.2)));
            {
                let Scratch { rows, tiles, batches, batch_rows, .. } = &mut *scratch;
                calls_into(rows, tiles, batches, batch_rows);
            }
            for i in 0..scratch.batches.len() {
                let (n, start, len) = scratch.batches[i];
                self.call_with_scratch_range(&mut scratch, &maps[n].0, maps[n].1.as_ref(), start, len);
            }
            self.asked.fetch_add(maps.len() as u64, Relaxed);
        }
        // SAFETY: our queue and fence.
        let signal = unsafe { self.queue.Signal(&self.fence, value) };
        if let Some(f) = flight {
            self.copies.lock().unwrap_or_else(|e| e.into_inner()).flights.push_back(f);
        }
        self.timeline.publish(value, signal, || self.raw()).inspect_err(|_| {
            if !prior.is_empty() {
                let _ = self.stranded.set(prior);
            }
        })?;
        self.needed.fetch_max(value, Release);
        Ok(value)
    }

    /// Blocks only if the mapper queue has not yet completed `value`.
    pub(super) fn wait_value(&self, value: u64) {
        if self.done() < value {
            // SAFETY: our fence; synchronous wait until `value` completes.
            let wait = unsafe { self.fence.SetEventOnCompletion(value, Default::default()) };
            self.required(wait.map_err(|e| self.timeline.fail("wait_value", value, self.raw(), e.code().0 as u32)), "mapping wait");
            let done = self.done();
            if done < value {
                self.required(Err::<(), _>(self.timeline.fail("incomplete wait", value, done, 0x8000_4005)), "mapping wait");
            }
        }
    }

    /// Waits until everything asked for so far is done: before a buffer or a heap of it goes.
    pub(super) fn settle(&self) {
        self.required(self.tell(), "mapping teardown");
        let n = self.timeline.told.load(Acquire);
        if self.done() < n {
            // SAFETY: our fence; without an event the call returns when it has come so far.
            let wait = unsafe { self.fence.SetEventOnCompletion(n, Default::default()) };
            self.required(wait.map_err(|e| self.timeline.fail("settle", n, self.raw(), e.code().0 as u32)), "mapping teardown");
            let done = self.done();
            if done < n {
                self.required(Err::<(), _>(self.timeline.fail("incomplete settle", n, done, 0x8000_4005)), "mapping teardown");
            }
        }
        let mut pool = self.copies.lock().unwrap_or_else(|e| e.into_inner());
        pool.flights.clear();
    }

    /// Returns whether `queue` has already issued a GPU `Wait` for `>= n`, and if not, reserves `n` after waiting.
    /// Pins a COM clone of each cached queue in `pinned_queues` on first registration so its raw address cannot be ABA-reused.
    fn queue_waited_slot(&self, queue: &ID3D12CommandQueue) -> Option<&AtomicU64> {
        let q_raw = queue.as_raw() as usize;
        for (key, val) in &self.waited_queues {
            let k = key.load(Acquire);
            if k == q_raw {
                return Some(val);
            }
            if k == 0 {
                // Pin COM ref BEFORE publishing `q_raw` so no concurrent drop can free & reuse `q_raw`.
                let mut pinned = self.pinned_queues.lock().unwrap_or_else(|e| e.into_inner());
                if key.compare_exchange(0, q_raw, Release, Acquire).is_ok() {
                    pinned.push(queue.clone());
                    return Some(val);
                }
            }
            if key.load(Acquire) == q_raw {
                return Some(val);
            }
        }
        None
    }

    /// Lists sent to `queue` from now on find all memory that was asked for before.
    pub(crate) fn before(&self, queue: &ID3D12CommandQueue) -> Result<(), String> {
        self.timeline.check()?;
        let opt = mapper_opt_on();
        let n = if self.working.load(Acquire) {
            // A drained batch may still be inside UpdateTileMappings. Wait on
            // its reserved fence value, never the previous published value.
            let mut pending = self.pending();
            if !opt {
                if pending.rows.is_empty() {
                    pending.value - 1
                } else {
                    let wake = !std::mem::replace(&mut pending.wanted, true);
                    pending.asleep = false;
                    let target = pending.value;
                    drop(pending);
                    if wake {
                        self.some.notify_one();
                    }
                    target
                }
            } else if pending.has_urgent {
                let wake = !std::mem::replace(&mut pending.wanted, true);
                pending.asleep = false;
                let target = pending.value;
                drop(pending);
                if wake {
                    self.some.notify_one();
                }
                target
            } else {
                pending.urgent_target
            }
        } else if !opt {
            self.tell()?;
            self.timeline.told.load(Acquire)
        } else {
            // Reverse-order Release-Acquire reads (`urgent_pending` -> `urgent_target` -> `needed`, opposite to
            // `tell()`'s `urgent_target` -> `urgent_pending` -> `Signal(V)` -> `needed`): if `pc-mapper` cleared
            // `urgent_pending` and is mid-flight inside `UpdateTileMappings`/`Signal(V)` before bumping `needed`,
            // `target > n` is guaranteed visible and forces us to synchronize through `self.tell()?` (`telling` lock)!
            let pending = self.urgent_pending.load(Acquire);
            let target = self.urgent_target.load(Acquire);
            let mut n = self.needed.load(Acquire);
            if pending || target > n {
                self.tell()?;
                n = self.needed.load(Acquire).max(target);
            }
            n
        };
        if opt {
            if n == 0 {
                return Ok(());
            }
            if self.completed_cached.load(Acquire) >= n {
                self.polls_avoided.fetch_add(1, Relaxed);
                return Ok(());
            }
        }
        let slot = opt.then(|| self.queue_waited_slot(queue)).flatten();
        if let Some(last) = slot
            && last.load(Acquire) >= n
        {
            self.waits_skipped.fetch_add(1, Relaxed);
            self.polls_avoided.fetch_add(1, Relaxed);
            return Ok(());
        }
        let done = self.timeline.wait_for(n, self.raw(), || {
            self.waits.fetch_add(1, Relaxed);
            // SAFETY: queues share the device. Only the mapping worker (or synchronous flush) can publish the reserved signal; its failure stops submission.
            unsafe { queue.Wait(&self.fence, n) }
        })?;
        self.completed_cached.fetch_max(done, Release);
        if let Some(last) = slot
            && done < n
        {
            last.fetch_max(n, Release);
        }
        Ok(())
    }

    pub(crate) fn line(&self) -> String {
        let n = |v: &AtomicU64| v.load(Relaxed);
        format!(
            "mappings: {} rows in {} calls behind {} signals; a queue waited for them {} times ({} redundant waits skipped, {} fence polls avoided, {} compaction yields)",
            n(&self.asked),
            n(&self.calls),
            n(&self.timeline.told),
            n(&self.waits),
            n(&self.waits_skipped),
            n(&self.polls_avoided),
            n(&self.compaction_yields),
        )
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::Weak;

    use super::super::space::buffer_desc;
    use super::super::testgpu::Gpu;
    use super::*;

    /// Every mapper there is, with its device.
    pub(super) static ALL: Mutex<Vec<(usize, Weak<Mapper>)>> = Mutex::new(Vec::new());

    /// The tests' lists run on queues of their own. Those wait for the mappers of their device, as the renderer's do for theirs.
    pub(in super::super) fn before(device: &ID3D12Device, queue: &ID3D12CommandQueue) {
        let mut all = ALL.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|(_, m)| m.strong_count() > 0);
        for m in all.iter().filter(|(d, _)| *d == device.as_raw() as usize).filter_map(|(_, m)| m.upgrade()) {
            m.before(queue).expect("a wait");
        }
    }

    fn failure() -> windows::core::Error {
        windows::core::Error::from_hresult(windows::core::HRESULT(0x8000_4005u32 as i32))
    }

    #[test]
    fn v721_failed_mapping_signal_is_sticky_even_with_no_pending_rows() {
        let t = Timeline::default();
        t.publish(7, Ok(()), || unreachable!()).unwrap();
        let first = t.publish(8, Err(failure()), || 6).unwrap_err();
        assert!(first.contains("target=8 last_signalled=7 observed=6"));
        assert_eq!(t.told.load(Acquire), 7);
        assert_eq!(t.check().unwrap_err(), first);
        assert_eq!(t.wait_for(7, 7, || unreachable!()).unwrap_err(), first);
        assert_eq!(t.progress(u64::MAX).unwrap_err(), first);
        assert!(t.publish(9, Ok(()), || unreachable!()).is_err());
        assert_eq!(t.told.load(Acquire), 7);
    }

    #[test]
    fn try_copy_and_map_yields_immediately_when_telling_is_contended() {
        let Some(gpu) = Gpu::get() else { return };
        let m = Mapper::new(&gpu.device).expect("mapper");
        let desc = buffer_desc(64 << 10, D3D12_RESOURCE_FLAG_NONE);
        let props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let (mut src, mut dst): (Option<ID3D12Resource>, Option<ID3D12Resource>) = (None, None);
        // SAFETY: plain committed default buffers for CopyOp test.
        unsafe {
            gpu.device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut src).expect("src");
            gpu.device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut dst).expect("dst");
        }
        let op = CopyOp { dst: dst.unwrap(), dst_offset: 0, src: src.unwrap(), src_offset: 0, bytes: 64 << 10 };
        // Hold `telling` on the same thread: `try_copy_and_map` MUST yield `Ok(None)` immediately instead of deadlocking/blocking.
        let guard = m.telling.lock().unwrap();
        assert_eq!(m.try_copy_and_map(std::slice::from_ref(&op), &[]).expect("yields"), None);
        assert_eq!(m.compaction_yields.load(Relaxed), 1);
        drop(guard);
        // Once uncontended, `try_copy_and_map` executes and advances the fence cleanly.
        let v = m.try_copy_and_map(std::slice::from_ref(&op), &[]).expect("runs").expect("fence");
        assert!(v >= 1);
        m.wait_value(v);
        assert_eq!(gpu.complaints(), Vec::<String>::new());
    }

    #[test]
    fn v721_wait_and_removal_never_approve_work_or_retirement() {
        for removed in [false, true] {
            let t = Timeline::default();
            t.publish(4, Ok(()), || unreachable!()).unwrap();
            let result = t.wait_for(4, if removed { u64::MAX } else { 3 }, || {
                assert!(!removed);
                Err(failure())
            });
            assert!(result.is_err());
            assert!(t.progress(4).is_err());
            assert!(t.wait_for(4, 5, || unreachable!()).is_err());
        }
        let t = Timeline::default();
        assert!(t.wait_for(0, u64::MAX, || unreachable!()).is_err());
    }

    #[test]
    fn v721_valid_mapping_waits_only_for_outstanding_work() {
        let t = Timeline::default();
        t.publish(4, Ok(()), || unreachable!()).unwrap();
        for value in [4, 5] {
            t.wait_for(4, value, || unreachable!()).unwrap();
        }
        let mut count = 0;
        t.wait_for(4, 3, || {
            count += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(count, 1);
        assert_eq!(t.progress(4), Ok(4));
    }

    #[test]
    fn v721_real_mapper_refuses_an_empty_flush_after_an_injected_failure() {
        let Some(gpu) = Gpu::get() else {
            eprintln!("V721 hardware mapping test unavailable");
            return;
        };
        let m = Mapper::new(&gpu.device).unwrap();
        m.before(&gpu.queue).unwrap();
        let why = m.timeline.publish(1, Err(failure()), || m.raw()).unwrap_err();
        assert_eq!(m.tell().unwrap_err(), why);
        assert_eq!(m.before(&gpu.queue).unwrap_err(), why);
        assert_eq!(m.timeline.told.load(Acquire), 0);
        assert_eq!(m.waits.load(Relaxed), 0);
        eprintln!("V721 D3D12 mapper created and failed dependency rejected without a wait");
    }

    #[test]
    fn many_rows_become_few_calls() {
        let row = |to, from, tiles| Row { to, from, tiles };
        // Two buffers, three heaps. Neighbours become one row, however they were asked for.
        let asked = [(1, 7, row(5, 30, 1)), (1, 8, row(9, 0, 1)), (2, 7, row(5, 1, 1)), (1, 7, row(4, 29, 1)), (1, 7, row(6, 31, 2)), (1, 7, row(20, 3, 1))];
        assert_eq!(calls(&asked), [(3, vec![row(4, 29, 4), row(20, 3, 1)]), (1, vec![row(9, 0, 1)]), (2, vec![row(5, 1, 1)])]);
        // The last word on a place counts, also where it is in the middle of a row, and that nothing is there.
        let asked = [(1, 7, row(10, 0, 8)), (1, 0, row(12, 0, 3)), (1, 9, row(13, 5, 1)), (1, 0, row(17, 0, 1)), (1, 0, row(18, 0, 1))];
        let told = [(1, vec![row(12, 0, 1), row(14, 0, 1), row(17, 0, 2)]), (0, vec![row(10, 0, 2), row(15, 5, 2)]), (2, vec![row(13, 5, 1)])];
        assert_eq!(calls(&asked), told);
        assert!(calls(&[]).is_empty());
    }

    #[test]
    fn many_rows_at_once_lie_where_they_should_and_go_again() {
        const TILE: u64 = 65536;
        let Some(gpu) = Gpu::get() else { return };
        let m = Mapper::new(&gpu.device).expect("a mapper");
        // SAFETY: plain creations.
        let (buffer, heap) = unsafe {
            let mut buffer: Option<ID3D12Resource> = None;
            gpu.device.CreateReservedResource(&buffer_desc(64 * TILE, D3D12_RESOURCE_FLAG_NONE), D3D12_RESOURCE_STATE_COMMON, None, &mut buffer).unwrap();
            let desc = D3D12_HEAP_DESC {
                SizeInBytes: 16 * TILE,
                Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
                ..Default::default()
            };
            let mut heap: Option<ID3D12Heap> = None;
            gpu.device.CreateHeap(&desc, &mut heap).unwrap();
            (buffer.unwrap(), heap.unwrap())
        };
        assert_eq!((m.sent(), m.done()), (0, 0), "nothing was mapped so far");
        // Tiles 0..3 at 40, 8 and 9 at 2, and tile 1 a second time at 63.
        let row = |to, from, tiles| Row { to, from, tiles };
        m.map(&buffer, Some(&heap), &[row(40, 0, 3), row(2, 8, 2), row(63, 1, 1)]);
        let n = m.sent();
        assert_eq!((n, m.done(), m.timeline.told.load(Relaxed)), (1, 0, 0), "it is only written down");
        for (tile, byte) in [(40u64, 1u8), (41, 2), (42, 3), (2, 4), (3, 5)] {
            gpu.write_buffer(&buffer, tile * TILE + 100, &[byte; 4]);
        }
        assert!(m.done() >= n && m.sent() == n, "lists have run since");
        let seen = |tile: u64| gpu.read_buffer(&buffer, tile * TILE + 100, 4)[0];
        assert_eq!([40, 41, 42, 2, 3, 63, 0].map(seen), [1, 2, 3, 4, 5, 2, 0]);
        m.map(&buffer, None, &[row(41, 0, 2), row(2, 0, 1)]);
        assert!(m.sent() > n);
        assert_eq!([40, 41, 42, 2, 3, 63].map(seen), [1, 0, 0, 0, 5, 2]);
        // In one go what counts is what was asked for last: 41 shows the fourth tile and 40 nothing. And `settle` goes to the queue itself.
        m.map(&buffer, Some(&heap), &[row(41, 1, 1), row(40, 1, 1)]);
        m.map(&buffer, None, &[row(40, 0, 2)]);
        m.map(&buffer, Some(&heap), &[row(41, 9, 1)]);
        let (n, before) = (m.sent(), m.calls.load(Relaxed));
        m.settle();
        assert_eq!((m.done(), m.sent(), m.calls.load(Relaxed) - before), (n, n, 2));
        assert_eq!([40, 41, 3].map(seen), [0, 5, 5]);
        // A thread that does nothing else takes it there soon.
        let worker = m.clone();
        std::thread::spawn(move || worker.work());
        for tile in 0..20 {
            m.map(&buffer, Some(&heap), &[row(10, tile % 4, 1)]);
            let (n, since) = (m.sent(), std::time::Instant::now());
            while m.done() < n {
                assert!(since.elapsed() < Duration::from_secs(5), "nobody went");
                std::thread::yield_now();
            }
        }
        if async_mapping_on() {
            // While it goes, lists are submitted without standing behind it, and find what they should. (All of it, whether it was told already or not.)
            assert!(m.working.load(Relaxed));
            for turn in 0..50u32 {
                let telling = m.telling.lock().unwrap();
                m.map(&buffer, Some(&heap), &[row(10, turn % 4, 1)]);
                let n = m.sent();
                m.before(&gpu.queue).expect("a wait");
                assert!(m.sent() == n && m.done() < n, "nobody could go to the queue");
                drop(telling);
                gpu.write_buffer(&buffer, 10 * TILE + 200, &[turn as u8 + 1; 4]);
                assert!(m.done() >= n);
                m.map(&buffer, Some(&heap), &[row(11, turn % 4, 1)]);
                assert_eq!(gpu.read_buffer(&buffer, 11 * TILE + 200, 4)[0], turn as u8 + 1);
            }
        }
        println!("{}", m.line());
        let said = gpu.complaints();
        assert!(said.is_empty(), "{said:?}");
    }

    /// Deferred empty-heap unmaps do not flush/stall execution queues, and repeated `before(queue)` calls for the same fence value
    /// deduplicate redundant `queue.Wait`s while a second queue still waits independently.
    #[test]
    fn deferred_unmaps_and_per_queue_wait_dedup_cut_redundant_waits() {
        const TILE: u64 = 65536;
        let Some(gpu) = Gpu::get() else { return };
        let m = Mapper::new(&gpu.device).expect("a mapper");
        let (buffer, heap, q2, hold) = unsafe {
            let mut buffer: Option<ID3D12Resource> = None;
            gpu.device.CreateReservedResource(&buffer_desc(16 * TILE, D3D12_RESOURCE_FLAG_NONE), D3D12_RESOURCE_STATE_COMMON, None, &mut buffer).unwrap();
            let desc = D3D12_HEAP_DESC {
                SizeInBytes: 4 * TILE,
                Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
                ..Default::default()
            };
            let mut heap: Option<ID3D12Heap> = None;
            gpu.device.CreateHeap(&desc, &mut heap).unwrap();
            let qdesc = D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COMPUTE, ..Default::default() };
            let q2: ID3D12CommandQueue = gpu.device.CreateCommandQueue(&qdesc).unwrap();
            let hold: ID3D12Fence = gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            (buffer.unwrap(), heap.unwrap(), q2, hold)
        };
        let row = |to, from, tiles| Row { to, from, tiles };
        // Simulate worker_live=true without spawning background flush yet so deferred unmap stays queued.
        m.worker_live.store(true, Release);
        m.unmap_deferred(&buffer, &[row(0, 0, 2)]);
        assert_eq!(m.urgent_pending.load(Acquire), !mapper_opt_on());
        m.before(&gpu.queue).unwrap();
        if mapper_opt_on() {
            assert_eq!(m.timeline.told.load(Acquire), 0, "deferred unmap must not trigger immediate flush in before()");
            assert_eq!(m.waits.load(Relaxed), 0);
        }
        let base_waits = m.waits.load(Relaxed);
        // Hold mapper COPY queue behind `hold` fence so `done() < needed` while we test per-queue Wait dedup!
        unsafe { m.queue.Wait(&hold, 1).unwrap() };
        m.map(&buffer, Some(&heap), &[row(2, 0, 2)]);
        assert!(m.urgent_pending.load(Acquire));
        m.before(&gpu.queue).unwrap();
        assert_eq!(m.waits.load(Relaxed), base_waits + 1);
        // Second before() on the SAME queue for the exact same `needed` value must be deduplicated!
        m.before(&gpu.queue).unwrap();
        if mapper_opt_on() {
            assert_eq!(m.waits.load(Relaxed), base_waits + 1, "same queue must skip redundant Wait for same fence value");
            assert_eq!(m.waits_skipped.load(Relaxed), 1);
        }
        // A DIFFERENT queue (`q2`) has not waited yet, so it MUST still issue its own Wait!
        m.before(&q2).unwrap();
        assert_eq!(m.waits.load(Relaxed), base_waits + if mapper_opt_on() { 2 } else { 3 });
        // Release `hold` and settle cleanly.
        unsafe { hold.Signal(1).unwrap() };
        m.settle();
        assert!(m.done() >= m.needed.load(Acquire));
        // Now that `completed_cached >= needed`, another `before()` on a fresh or existing queue must avoid the COM poll.
        let polls_before = m.polls_avoided.load(Relaxed);
        m.before(&gpu.queue).unwrap();
        if mapper_opt_on() {
            assert_eq!(m.polls_avoided.load(Relaxed), polls_before + 1);
        }
        let said = gpu.complaints();
        assert!(said.is_empty(), "{said:?}");
    }

    /// Verifies Gate 4 composition: async wait-before-signal (`working=true`) composes cleanly with deferred unmaps
    /// (which do not stall `before()`) AND with `copy_and_map()` sharing the same `Timeline` and `urgent_target`.
    #[test]
    fn async_mapping_composes_with_deferred_unmaps_and_copy_and_map() {
        const TILE: u64 = 65536;
        let Some(gpu) = Gpu::get() else { return };
        let m = Mapper::new(&gpu.device).expect("a mapper");
        let (buffer, heap_a, heap_b, buf_a, buf_b) = unsafe {
            let mut buffer: Option<ID3D12Resource> = None;
            gpu.device.CreateReservedResource(&buffer_desc(8 * TILE, D3D12_RESOURCE_FLAG_NONE), D3D12_RESOURCE_STATE_COMMON, None, &mut buffer).unwrap();
            let make_heap = || {
                let desc = D3D12_HEAP_DESC {
                    SizeInBytes: 2 * TILE,
                    Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                    Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
                    ..Default::default()
                };
                let mut h: Option<ID3D12Heap> = None;
                gpu.device.CreateHeap(&desc, &mut h).unwrap();
                let h = h.unwrap();
                let mut whole: Option<ID3D12Resource> = None;
                gpu.device.CreatePlacedResource(&h, 0, &buffer_desc(2 * TILE, D3D12_RESOURCE_FLAG_NONE), D3D12_RESOURCE_STATE_COMMON, None, &mut whole).unwrap();
                (h, whole.unwrap())
            };
            let (ha, ba) = make_heap();
            let (hb, bb) = make_heap();
            (buffer.unwrap(), ha, hb, ba, bb)
        };
        let worker = m.clone();
        std::thread::spawn(move || worker.work());
        let since = std::time::Instant::now();
        while !m.worker_live.load(Acquire) {
            assert!(since.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
        let row = |to, from, tiles| Row { to, from, tiles };
        // 1. Urgent map tile 0 -> heap_a[0], write 0x5A via GPU.
        m.map(&buffer, Some(&heap_a), &[row(0, 0, 1)]);
        gpu.write_buffer(&buffer, 0, &[0x5A; 16]);
        assert_eq!(gpu.read_buffer(&buffer, 0, 16), [0x5A; 16]);
        // 2. While holding `telling`, queue a deferred unmap on unused tile 3; `before()` must NOT wait on it when `mapper_opt_on()`.
        // When both `async_mapping_on()` and `mapper_opt_on()` are disabled, `before()` flushes synchronously under `telling`, so only hold `telling`
        // when `before()` is expected to avoid synchronous `tell()`.
        if async_mapping_on() || mapper_opt_on() {
            let _hold = m.telling.lock().unwrap();
            let waits_before = m.waits.load(Relaxed);
            m.unmap_deferred(&buffer, &[row(3, 0, 1)]);
            m.before(&gpu.queue).unwrap();
            if mapper_opt_on() {
                assert_eq!(m.waits.load(Relaxed), waits_before, "deferred unmap must not trigger wait-before-signal");
            }
        } else {
            m.unmap_deferred(&buffer, &[row(3, 0, 1)]);
            m.before(&gpu.queue).unwrap();
        }
        // 3. Relocate heap_a[0] -> heap_b[1] and remap tile 0 atomically via `copy_and_map` on the shared `Timeline`.
        let val = m
            .copy_and_map(
                &[CopyOp { dst: buf_b.clone(), dst_offset: TILE, src: buf_a.clone(), src_offset: 0, bytes: TILE }],
                &[(buffer.clone(), Some(heap_b.clone()), row(0, 1, 1))],
            )
            .unwrap();
        assert_eq!(m.timeline.told.load(Acquire), val);
        assert_eq!(gpu.read_buffer(&buffer, 0, 16), [0x5A; 16]);
        assert!(m.done() >= val);
        let said = gpu.complaints();
        assert!(said.is_empty(), "{said:?}");
    }

    /// Wave D2.4 (`P0-4`): under `LARP_ASYNC_MAPPING=0` (`working=false`, `worker_live=true`) with `LARP_MAPPER_OPT=1`,
    /// if `pc-mapper` has drained `urgent_pending` (`false`), recorded `urgent_target = V`, and is still mid-flight
    /// inside `telling` before publishing `Signal(V)` / bumping `needed`, a concurrent `before(queue)` MUST block on
    /// `telling` until `Signal(V)` is published and NEVER race past stale `needed`.
    #[test]
    fn wave_d24_sync_before_closes_mid_flight_tell_race_under_async_off() {
        let Some(gpu) = Gpu::get() else { return };
        let m = Mapper::new(&gpu.device).expect("a mapper");
        m.working.store(false, Release);
        m.worker_live.store(true, Release);
        // Simulate `pc-mapper` mid-flight inside `tell()`: holds `telling`, cleared `urgent_pending`, set `urgent_target = 1`,
        // has NOT yet signalled the COPY queue or updated `needed` (still 0).
        let telling = m.telling.lock().unwrap();
        m.urgent_target.store(1, Release);
        m.urgent_pending.store(false, Release);
        assert_eq!(m.needed.load(Acquire), 0);

        let done = Arc::new(AtomicBool::new(false));
        let m2 = m.clone();
        let q2 = gpu.queue.clone();
        let done2 = done.clone();
        let handle = std::thread::spawn(move || {
            m2.before(&q2).expect("before succeeds once telling publishes");
            done2.store(true, Release);
        });
        std::thread::sleep(Duration::from_millis(30));
        assert!(!done.load(Acquire), "before() raced past mid-flight tell() while urgent_target(1) > needed(0)!");

        // Complete the simulated mid-flight `tell()`: publish Signal(1), bump `needed`, and drop `telling`.
        let sig = unsafe { m.queue.Signal(&m.fence, 1) };
        m.timeline.publish(1, sig, || m.raw()).expect("publish 1");
        m.needed.fetch_max(1, Release);
        drop(telling);

        handle.join().expect("before thread finished");
        assert!(done.load(Acquire));
        assert!(m.needed.load(Acquire) >= 1);
        m.settle();
        let said = gpu.complaints();
        assert!(said.is_empty(), "{said:?}");
    }

    #[test]
    fn map_groups_batches_multi_group_requests_and_preserves_order_and_errors() {
        const TILE: u64 = 65536;
        let Some(gpu) = Gpu::get() else { return };
        let m = Mapper::new(&gpu.device).expect("a mapper");
        // SAFETY: plain creations.
        let (buffer, heap) = unsafe {
            let mut buffer: Option<ID3D12Resource> = None;
            gpu.device.CreateReservedResource(&buffer_desc(32 * TILE, D3D12_RESOURCE_FLAG_NONE), D3D12_RESOURCE_STATE_COMMON, None, &mut buffer).unwrap();
            let desc = D3D12_HEAP_DESC {
                SizeInBytes: 16 * TILE,
                Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
                ..Default::default()
            };
            let mut heap: Option<ID3D12Heap> = None;
            gpu.device.CreateHeap(&desc, &mut heap).unwrap();
            (buffer.unwrap(), heap.unwrap())
        };
        let row = |to, from, tiles| Row { to, from, tiles };
        // Populate heap tiles 0, 1, 8, 9 with distinct bytes via buffer.
        m.map(&buffer, Some(&heap), &[row(0, 0, 2), row(8, 8, 2)]);
        for (tile, byte) in [(0u64, 1u8), (1, 2), (8, 4), (9, 5)] {
            gpu.write_buffer(&buffer, tile * TILE + 64, &[byte; 4]);
        }
        m.settle();
        let sent_before = m.sent();
        // A failing later group must enqueue zero rows from earlier groups.
        let failing = [Ok((&buffer, &heap, [row(24, 0, 1)].into_iter())), Err("window failed".to_owned())];
        assert!(m.map_groups(2, failing.into_iter()).is_err());
        assert_eq!(m.sent(), sent_before);
        assert!(m.pending().rows.is_empty());
        // Multi-group request after a pending null mapping: later groups win over earlier rows.
        m.map(&buffer, None, &[row(24, 0, 2)]);
        let groups = [[row(24, 0, 1), row(25, 1, 1)], [row(24, 9, 1), row(26, 8, 1)]];
        m.map_groups(4, groups.into_iter().map(|rows| Ok((&buffer, &heap, rows.into_iter())))).unwrap();
        assert_eq!(m.pending().rows.len(), 5);
        m.settle();
        let seen = |tile: u64| gpu.read_buffer(&buffer, tile * TILE + 64, 4)[0];
        assert_eq!([24, 25, 26].map(seen), [5, 2, 4]);
        let said = gpu.complaints();
        assert!(said.is_empty(), "{said:?}");
    }
}
