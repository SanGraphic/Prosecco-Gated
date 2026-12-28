//! Opt-in process-bound evidence for Full and Play. This stream is separate
//! from tracing (filtered, asynchronous and potentially lossy).
mod inventory;
mod settings;
mod windows;

use anyhow::{Context, Result, bail, ensure};
use settings::Settings;
use std::{
    env,
    fmt::Write as _,
    io::{self, Write},
    path::Path,
    sync::{Mutex, OnceLock},
};
use windows::{Clock, sha256};

type Device = (String, String, u64, u32);
type Observer = fn(&str, &[(&str, u64)]);
struct Bridge {
    install: fn(Observer, bool),
    device: fn(Option<u32>) -> Option<Device>,
    prepare: fn() -> (bool, u64),
}

fn gpu_bridge() -> Result<Bridge> {
    use larp_gpu::pipeline::{evidence_device, evidence_prepare, install_evidence};
    Ok(Bridge {
        install: install_evidence,
        device: evidence_device,
        prepare: evidence_prepare,
    })
}

fn quote(value: &str) -> String {
    let mut text = String::with_capacity(value.len() + 2);
    text.push('"');
    for c in value.chars() {
        match c {
            '"' => text.push_str("\\\""),
            '\\' => text.push_str("\\\\"),
            '\n' => text.push_str("\\n"),
            '\r' => text.push_str("\\r"),
            '\t' => text.push_str("\\t"),
            '\x08' => text.push_str("\\b"),
            '\x0c' => text.push_str("\\f"),
            c if c < ' ' => write!(text, "\\u{:04x}", c as u32).unwrap(),
            _ => text.push(c),
        }
    }
    text.push('"');
    text
}

struct Stream {
    clock: Clock,
    payload: String,
    digest: String,
}

impl Stream {
    fn emit(&mut self, out: &mut impl Write, event: &str, fields: &str) -> Result<()> {
        let (qpc, utc) = self.clock.stamp()?;
        let line = format!(
            "VODKA_EVIDENCE {{\"event\":{},\"pid\":{},\"processStartUtc\":\"{}\",\"utc\":\"{utc}\",\"qpcNs\":{qpc}{fields}}}\n",
            quote(event),
            std::process::id(),
            self.clock.start
        );
        out.write_all(line.as_bytes())?;
        out.flush()?;
        Ok(())
    }

    fn effective(
        &mut self,
        out: &mut impl Write,
        settings: &str,
        hit: bool,
        fallback: bool,
        reuse: &str,
    ) -> Result<()> {
        self.digest = sha256(settings.as_bytes())?;
        let fields = format!(
            ",\"settings\":{settings},\"settingsSha256\":\"{}\",\"payloadSha256\":\"{}\",\"profileHit\":{hit},\"sourceFallbackTested\":{fallback}{reuse}",
            self.digest, self.payload
        );
        self.emit(out, "effective", &fields)
    }

    fn prepared(
        &mut self,
        out: &mut impl Write,
        pipelines: usize,
        translated: usize,
        writes: u64,
        refused: u64,
        stores: u64,
    ) -> Result<()> {
        let fields = format!(
            ",\"pipelines\":{pipelines},\"translated\":{translated},\"write_failed\":{writes},\
             \"replacement_refused\":{refused},\"shader_store_failures\":{stores}"
        );
        self.emit(out, "end", &fields)
    }
}

pub(crate) struct Launch {
    bridge: Bridge,
    stream: Stream,
    settings: Settings,
    force: bool,
}

fn enabled(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| v == "1")
}

pub(crate) fn begin(path: &Path, full: bool) -> Result<Option<Launch>> {
    if !enabled(env::var_os("LARP_EVIDENCE_TELEMETRY").as_deref()) {
        return Ok(None);
    }
    let force = enabled(env::var_os("LARP_EVIDENCE_TEST_SOURCE_FALLBACK").as_deref());
    ensure!(
        !full || !force,
        "source fallback proof is only valid on restart"
    );
    let bridge = gpu_bridge()?;
    let payload = inventory::installed()?;
    let ini = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    let settings = Settings::resolve(&ini, larp_gpu::console::current(), |k| env::var(k).ok())?;
    let stream = Stream {
        clock: Clock::new()?,
        payload,
        digest: String::new(),
    };
    let launch = Launch {
        bridge,
        stream,
        settings,
        force,
    };
    launch.install(full)?;
    Ok(Some(launch))
}

impl Launch {
    fn install(&self, full: bool) -> Result<()> {
        // Registration can synchronously deliver checkpoints before the
        // gameplay device is available. Full has no Play event stream.
        if !full {
            let play = Play {
                force: self.force,
                ..Play::default()
            };
            PLAY.set(Mutex::new(play))
                .map_err(|_| anyhow::anyhow!("duplicate evidence session"))?;
        }
        (self.bridge.install)(observe, self.force);
        Ok(())
    }

    fn device(&self) -> Result<Device> {
        (self.bridge.device)(self.settings.requested).context("selected GPU evidence unavailable")
    }

    pub(crate) fn device_ready(self) -> Result<()> {
        let device = self.device()?;
        let play = PLAY.get().context("missing evidence session")?;
        let mut play = play.lock().unwrap_or_else(|e| e.into_inner());
        play.pending = Some((self.stream, self.settings, device));
        play.flush_ready(&mut io::stdout().lock())
    }

    pub(crate) fn finish_full(
        mut self,
        pipelines: usize,
        translated: usize,
        stores: u64,
    ) -> Result<()> {
        let device = self.device()?;
        let settings = self.settings.canonical(device, None)?;
        let (hit, writes) = (self.bridge.prepare)();
        let refused = larp_gpu::shader_replace::counts()[1];
        let mut out = io::stdout().lock();
        self.stream.effective(&mut out, &settings, hit, false, "")?;
        self.stream
            .prepared(&mut out, pipelines, translated, writes, refused, stores)
    }
}

static PLAY: OnceLock<Mutex<Play>> = OnceLock::new();

pub(crate) fn startup_output(w: u32, h: u32) {
    let Some(play) = PLAY.get() else {
        return;
    };
    let mut play = play.lock().unwrap_or_else(|e| e.into_inner());
    if play.output.is_none() {
        play.output = Some((w, h));
        if let Err(e) = play.flush_ready(&mut io::stdout().lock()) {
            play.ended = true;
            eprintln!("Runtime evidence error: {e:#}");
        }
    }
}

#[derive(Default)]
struct Play {
    pending: Option<(Stream, Settings, Device)>,
    active: Option<Stream>,
    output: Option<(u32, u32)>,
    reuse: Option<(bool, String)>,
    force: bool,
    checkpoints: Vec<(String, String)>,
    ended: bool,
}

// Forward the existing interval snapshot, never take/reset host counters here.
const SAMPLE: &str = "dropped_count indirect_count pending making late_work order_violations shader_misses \
shader_store_failures made_without no_entry damaged blob_refused write_failed no_blob_from_host \
not_kept_no_room pending_writes replacement_refused listing waiting present frames draws RayTracing \
Bind used capacity card_refused pressure disk_loaded";

fn counter(fields: &[(&str, u64)], key: &str) -> Result<u64> {
    let mut found = fields.iter().filter(|(name, _)| *name == key);
    let value = found
        .next()
        .with_context(|| format!("missing GPU counter {key}"))?
        .1;
    ensure!(found.next().is_none(), "duplicate GPU counter {key}");
    Ok(value)
}

impl Play {
    // Device selection, startup output and the two fences can arrive in
    // any order. Publish the identity before replaying either snapshot.
    fn flush_ready(&mut self, out: &mut impl Write) -> Result<()> {
        let (Some((_, settings, _)), Some((hit, reuse))) = (&self.pending, &self.reuse) else {
            return Ok(());
        };
        if self.ended || (settings.size.is_none() && self.output.is_none()) {
            return Ok(());
        }
        let (mut stream, settings, device) = self.pending.take().unwrap();
        let canonical = settings.canonical(device, self.output)?;
        stream.effective(out, &canonical, *hit, self.force, reuse)?;
        for (name, values) in &self.checkpoints {
            stream.emit(out, name, values)?;
        }
        self.active = Some(stream);
        Ok(())
    }

    fn event(&mut self, out: &mut impl Write, event: &str, fields: &[(&str, u64)]) -> Result<()> {
        if self.ended {
            return Ok(());
        }
        let get = |k| counter(fields, k);
        match event {
            "startup" | "render phases" => {
                if self.checkpoints.iter().any(|(seen, _)| seen == event) {
                    return Ok(());
                }
                let order = get("order_violations")?;
                let refused = larp_gpu::shader_replace::counts()[1];
                let misses = larp_gpu::shader_cache::stats().1;
                let stores = larp_gpu::shader_cache::store_failures();
                let snapshot = format!(
                    ",\"replacement_refused\":{refused},\"shader_misses\":{misses},\
                     \"shader_store_failures\":{stores},\"order_violations\":{order}"
                );
                self.checkpoints.push((event.to_owned(), snapshot));
                if self.checkpoints.len() < 2 {
                    return Ok(());
                }
                // Only the second fence has observed all startup reuse. Keep
                // both snapshots, in arrival order, behind the identity line.
                let hit = get("profile_hit")?;
                let fallback = get("source_fallback_verified")?;
                ensure!(
                    hit <= 1 && fallback == u64::from(self.force) && (!self.force || hit == 1),
                    "unverified source fallback or profile hit"
                );
                let manifest = match get("manifest_current")? {
                    1 => "current",
                    0 => "not-current",
                    _ => bail!("ambiguous manifest state"),
                };
                let reuse = format!(
                    ",\"manifest\":\"{manifest}\",\"entries\":{},\"manifest_skipped\":{}",
                    get("entries")?,
                    get("manifest_skipped")?
                );
                self.reuse = Some((hit == 1, reuse));
                self.flush_ready(out)?;
            }
            "sample" => {
                let Some(stream) = &mut self.active else {
                    return Ok(());
                };
                let mut values = format!(",\"settingsSha256\":\"{}\"", stream.digest);
                for key in SAMPLE.split_ascii_whitespace() {
                    write!(values, ",\"{key}\":{}", get(key)?)?;
                }
                if fields.iter().any(|(k, _)| *k == "gpuPercent") {
                    write!(values, ",\"gpuPercent\":{}", get("gpuPercent")?)?;
                }
                stream.emit(out, event, &values)?;
            }
            "end" => {
                self.ended = true;
                let stream = self
                    .active
                    .as_mut()
                    .context("closed before evidence readiness")?;
                stream.emit(out, "end", "")?;
            }
            _ => bail!("unknown evidence checkpoint"),
        }
        Ok(())
    }
}

fn observe(event: &str, fields: &[(&str, u64)]) {
    let Some(play) = PLAY.get() else {
        return;
    };
    let mut play = play.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = play.event(&mut io::stdout().lock(), event, fields) {
        play.ended = true;
        eprintln!("Runtime evidence error: {e:#}");
    }
}

pub(crate) fn end() {
    observe("end", &[]);
}
