//! Measured original present intervals and an independent status channel.
use super::{Measured, line, quoted, write_down};
use std::path::PathBuf;
use std::sync::{
    Mutex, OnceLock,
    mpsc::{SyncSender, sync_channel},
};
use std::time::{Duration, Instant};

static ROUTE: Mutex<String> = Mutex::new(String::new());
static LAST: Mutex<Option<(Instant, &'static str, usize, u32)>> = Mutex::new(None);
static PROGRESS: OnceLock<Option<SyncSender<String>>> = OnceLock::new();

pub(super) fn identify(text: &str) {
    *ROUTE.lock().unwrap_or_else(|e| e.into_inner()) =
        blake3::hash(text.as_bytes()).to_hex().to_string();
}

pub(super) fn identity(file: &std::path::Path) -> String {
    let route = ROUTE.lock().unwrap_or_else(|e| e.into_inner());
    let id = file
        .parent()
        .and_then(|f| f.file_name())
        .and_then(|p| p.to_str())
        .unwrap_or("");
    let mode = std::env::var("PROSECCO_FLIGHT").unwrap_or_default();
    format!(
        "\"mode\":{},\"runId\":{},\"routeId\":{}",
        quoted(&mode),
        quoted(id),
        quoted(&route)
    )
}

pub(super) fn snapshot(
    file: Option<&PathBuf>,
    scores: &[Measured],
    lap: u32,
    partial: bool,
    why: Option<&str>,
) {
    let rows = scores.iter().map(line).collect::<Vec<_>>().join(",");
    let err = why.map_or_else(String::new, |s| format!(",\"error\":{}", quoted(s)));
    write_down(
        file,
        &format!("\"laps\":{lap},\"partial\":{partial},\"stretches\":[{rows}]{err}"),
    );
}

// Never wait for file IO while timing a frame. Drop stale progress if the writer is busy.
pub(super) fn progress(
    phase: &'static str,
    name: &str,
    index: usize,
    count: usize,
    elapsed: f32,
    duration: f32,
    lap: u32,
    laps: u32,
) {
    let now = Instant::now();
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|(t, p, i, l)| {
            p == phase && i == index && l == lap && now.duration_since(t) < Duration::from_secs(1)
        }) {
            return;
        }
        *last = Some((now, phase, index, lap));
    }
    let Some(tx) = PROGRESS.get_or_init(|| {
        let path = PathBuf::from(std::env::var_os("PROSECCO_FLIGHT_PROGRESS")?);
        let (tx, rx) = sync_channel::<String>(2);
        std::thread::Builder::new()
            .name("benchmark-progress".into())
            .spawn(move || {
                use std::io::Write;
                let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
                for row in rx {
                    if let Ok(mut f) = std::fs::File::create_new(&tmp) {
                        let good = f.write_all(row.as_bytes()).is_ok();
                        drop(f);
                        if !good || std::fs::rename(&tmp, &path).is_err() {
                            let _ = std::fs::remove_file(&tmp);
                        }
                    }
                }
            })
            .ok()?;
        Some(tx)
    }) else {
        return;
    };
    let mode = std::env::var("PROSECCO_FLIGHT").unwrap_or_default();
    let _=tx.try_send(format!("{{\"mode\":{},\"section\":{},\"phase\":{},\"index\":{},\"count\":{count},\"elapsed\":{elapsed:.1},\"duration\":{duration:.1},\"lap\":{lap},\"laps\":{laps}}}",quoted(&mode),quoted(name),quoted(phase),index+1));
}

// Exactly 30 seconds ending at a present, prorating the oldest boundary frame.
pub(super) fn slow30(frames: &[f32]) -> Option<f32> {
    slow_window(frames, 30000.)
}

pub(super) fn slow_window(frames: &[f32], window:f64) -> Option<f32> {
    let (mut first, mut sum, mut worst) = (0, 0.0_f64, f64::INFINITY);
    for (i, &dt) in frames.iter().enumerate() {
        sum += dt as f64;
        while first < i && sum - frames[first] as f64 >= window {
            sum -= frames[first] as f64;
            first += 1;
        }
        if sum >= window {
            let partial = (sum - window) / frames[first] as f64;
            worst = worst.min(((i + 1 - first) as f64 - partial) / (window/1000.));
        }
    }
    worst.is_finite().then_some(worst as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_contiguous_full_windows_count() {
        assert_eq!(slow_window(&[40.;124],5000.),None);
        assert_eq!(slow_window(&[40.;125],5000.),Some(25.));
        let m=super::super::measured("limits",&[40.,40.1,65.,65.1]);
        assert_eq!((m.over40,m.over65),(3,1));
        assert_eq!(slow30(&[20.; 1499]), None);
        assert_eq!(slow30(&[20.; 1500]), Some(50.));
        let mut ms = vec![20.; 1600];
        ms.extend([50.; 600]);
        ms.extend([10.; 3200]);
        assert_eq!(slow30(&ms), Some(20.));
    }
}
