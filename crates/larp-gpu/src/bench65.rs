//! Benchmark-only observations. Frame samples are overlapping intervals,
//! never additive wall-time components. No worker lock is waited on here.
use std::{sync::{OnceLock, atomic::{AtomicU64, Ordering::Relaxed}}, time::Duration};

#[path = "sharpen/replay/telemetry.rs"]
mod telemetry;

pub(crate) fn requested() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| matches!(std::env::var("PROSECCO_FLIGHT").as_deref(), Ok("drive"|"fly"|"record")))
}

static SEGMENT: AtomicU64 = AtomicU64::new(0);
static CALLER: [AtomicU64; 4] = [const {AtomicU64::new(0)};4];

pub(crate) fn start() {
    SEGMENT.fetch_add(1, Relaxed);
}

pub(crate) fn translation(close:u64,inline:u64,sleep:u64,total:u64) {
    for (c,n) in CALLER.iter().zip([close,inline,sleep,total]) {
        if n != 0 { c.fetch_add(n, Relaxed); }
    }
}

#[derive(Default)]
pub(crate) struct Sampler {
    segment:u64, frames:u64, workers:Option<(usize,u64)>, faults:Option<u32>,
    meter_ticks:u32,
}

fn worker_delta(before: Option<(usize,u64)>, after: Option<(usize,u64)>) -> Option<u64> {
    let ((n,a),(m,b))=(before?,after?);
    if n == m { b.checked_sub(a) } else { None }
}

fn memory() -> Option<(u32,usize,usize,usize)> {
    use windows_sys::Win32::System::{ProcessStatus::{K32GetProcessMemoryInfo,PROCESS_MEMORY_COUNTERS_EX},Threading::GetCurrentProcess};
    let mut c=PROCESS_MEMORY_COUNTERS_EX {cb:size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,..Default::default()};
    // SAFETY: the current process and a sized, writable EX structure.
    let ok=unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut c).cast(), c.cb) };
    (ok != 0).then_some((c.PageFaultCount,c.WorkingSetSize,c.PeakWorkingSetSize,c.PrivateUsage))
}

impl Sampler {
    pub(crate) fn frame(&mut self, elapsed:Duration,thin_us:u64,cap_us:u64,smoothing_us:u64) {
        if !crate::bench_frames::active() {return;}
        let id=SEGMENT.load(Relaxed);
        let [close_us,inline_us,sleep_us,caller_us]=CALLER.each_ref().map(|n|n.swap(0,Relaxed));
        let workers=crate::list::translator_time();
        let mem=memory();
        let faults=mem.map(|m|m.0);
        if id!=self.segment {
            self.segment=id;
            self.frames=0;
            self.meter_ticks=0;
        } else {
            self.frames+=1;
            if elapsed>Duration::from_millis(65) {
                let cpu_us=worker_delta(self.workers,workers);
                let process_faults=self.faults.zip(faults).and_then(|(a,b)|b.checked_sub(a));
                let workers=workers.map(|p|p.0);
                tracing::info!(segment=id,interval=self.frames,dt_us=elapsed.as_micros() as u64,
                    ?workers,?cpu_us,?process_faults,thin_us,cap_us,smoothing_us,
                    caller_us,close_us,inline_us,sleep_us,
                    other_us=caller_us.saturating_sub(close_us+inline_us+sleep_us),
                    "benchmark stall: summed translator CPU, process page faults (soft and hard), overlapping caller times");
            }
        }
        self.workers=workers;
        self.faults=faults;
    }

    pub(crate) fn meter(&mut self, percent:f64) {
        self.meter_ticks+=1;
        if self.meter_ticks%5!=1 {return;}
        let queued_percent=percent.is_finite().then_some(percent);
        let process_mib=memory().map(|(_,ws,peak,bytes)|[ws>>20,peak>>20,bytes>>20]);
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx,MEMORYSTATUSEX};
        let mut info=MEMORYSTATUSEX{dwLength:size_of::<MEMORYSTATUSEX>() as u32,..Default::default()};
        // SAFETY: sized, writable output on the calling thread.
        let free_mib=(unsafe{GlobalMemoryStatusEx(&mut info)}!=0).then_some([info.ullAvailPhys>>20,info.ullAvailPageFile>>20]);
        tracing::info!(segment=self.segment,?queued_percent,?process_mib,?free_mib,
            "benchmark pressure: queue occupancy estimate, working set/peak/private commit, available RAM/commit");
    }
}

// System32 NVML on an unambiguous adapter only. No calls into the driver
// from the measured presentation path, even on unsupported systems.
pub(crate) fn sensors(device:&windows::Win32::Graphics::Direct3D12::ID3D12Device) {
    static START:std::sync::Once=std::sync::Once::new();
    START.call_once(|| {
        let device=device.clone();
        let _=std::thread::Builder::new().name("benchmark-sensors".into()).spawn(move|| {
            let clock=telemetry::Clock::new(&device);
            drop(device);
            let Some(clock)=clock else {return;};
            loop {
                if crate::bench_frames::active() {
                    let segment=SEGMENT.load(Relaxed);
                    let (gpu_percent,clock_events)=clock.activity();
                    let (temp_c,power_mw)=clock.sensors();
                    let mhz=clock.mhz();
                    if crate::bench_frames::active() && segment==SEGMENT.load(Relaxed) {
                        tracing::info!(segment,?gpu_percent,?mhz,?power_mw,?temp_c,?clock_events,"benchmark device: NVML whole adapter");
                    }
                }
                std::thread::sleep(Duration::from_secs(5));
            }
        });
    });
}

#[test]
fn bench65_incomplete_worker_samples_are_unknown() {
    assert_eq!(worker_delta(Some((8,300)),Some((8,1800))),Some(1500));
    for new in [Some((7,1800)),Some((8,90)),None] {
        assert_eq!(worker_delta(Some((8,300)),new),None);
    }
}
