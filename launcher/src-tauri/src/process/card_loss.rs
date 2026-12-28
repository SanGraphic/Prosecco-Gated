//! What the engine's own log says about a lost graphics card, boiled down to
//! what a copied report can carry. Paths, names and the rest stay in the log.

use super::evidence::said_plainly;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs::File, io::{BufRead, BufReader}, path::Path, sync::LazyLock};

#[derive(Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub(crate) struct CardLoss {
    /// Direct3D's reason. The process itself always ends with 0x887A0005.
    pub reason: Option<u32>,
    /// What the engine was at when it found out.
    pub found: Option<String>,
    /// The part of the engine whose line came first.
    pub first: Option<String>,
    /// Where the thread that sends the card its work stood.
    pub sending: Option<String>,
    /// Warnings from before the first sign of the loss, and how many.
    pub before: BTreeMap<String, u32>,
}

/// Only these are looked for, and only our words for them go into a report.
const KNOWN: [(&str, &str); 9] = [
    ("a host texture could not be placed in a heap", "a texture could not be made"),
    ("a buffer could not be placed in a heap of ours", "a buffer did not fit its place"),
    ("host buffers: no ", "no memory for a buffer"),
    (" did not close (", "a command list was refused"),
    ("beer_rr_fallback", "Ray Reconstruction dropped out"),
    ("low windows memory headroom", "little PC memory left"),
    ("present did not plainly succeed", "a picture could not be shown"),
    ("0x887a0001", "an invalid call"),
    ("0x8007000e", "out of memory"),
];

const FAILURE: &str = "larp: host GPU failure: ";

/// `0x887A0005` to `0x887A0007` and `0x887A0020`, in either case.
fn loss_code(text: &str) -> Option<u32> {
    static CODE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?i)\b0x(887a00(?:05|06|07|20))\b").unwrap());
    u32::from_str_radix(&CODE.captures(text)?[1], 16).ok()
}

/// The engine's module that wrote a warning or an error, and what it says.
fn trouble(line: &str) -> Option<(&str, &str)> {
    let line = line.strip_prefix("[stderr] ")?;
    let (_, rest) = line.split_once("Z ERROR ").or_else(|| line.split_once("Z  WARN "))?;
    let (module, text) = rest.split_once(": ")?;
    let plain = module.bytes().all(|b| b.is_ascii_alphanumeric() || b"_:".contains(&b));
    plain.then_some((module, text))
}

fn sending(text: &str) -> Option<String> {
    static STOOD: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"^device removal: the submitting thread was ((?:between submissions|preparing a submission|",
            r"waiting for the card to run a submission|copying back what a submission wrote)",
            r"(?: \(nothing of ours was running on the card\)| \(\d+ submissions started and not finished\))?)",
        ))
        .unwrap()
    });
    Some(STOOD.captures(text)?[1].to_owned())
}

fn from_log(log: impl BufRead) -> CardLoss {
    let mut loss = CardLoss::default();
    let mut lost = false;
    for line in log.split(b'\n').map_while(Result::ok) {
        let line = String::from_utf8_lossy(&line);
        // A log that could not be put aside goes on with the next start.
        if line.starts_with("[launcher] Play • ") {
            (loss, lost) = (CardLoss::default(), false);
        } else if let Some(failure) = line.strip_prefix("[stderr] ").and_then(|l| l.strip_prefix(FAILURE)) {
            // The engine keeps its reason last before the debug layer's words.
            loss.reason = failure.rsplit_once("; device removed: ").and_then(|(_, why)| loss_code(why));
            loss.found = failure.split(';').next().and_then(said_plainly);
        } else if let Some((module, text)) = trouble(&line) {
            loss.sending = loss.sending.take().or_else(|| sending(text));
            if lost {
                continue;
            }
            lost = loss_code(text).is_some() || text.contains("at the removal") || text.starts_with("device remov");
            if lost {
                loss.first = Some(module.trim_start_matches("larp_gpu::").to_owned());
                continue;
            }
            // Without the module, whose names could look like a warning.
            let text = text.to_ascii_lowercase();
            if let Some((_, says)) = KNOWN.iter().find(|(sign, _)| text.contains(sign)) {
                *loss.before.entry((*says).to_owned()).or_default() += 1;
            }
        }
    }
    loss
}

/// `None`: the log could not be read, or the engine wrote nothing about it.
pub(super) fn read(log: &Path) -> Option<CardLoss> {
    let loss = from_log(BufReader::new(File::open(log).ok()?));
    (loss.found.is_some() || loss.first.is_some()).then_some(loss)
}

impl CardLoss {
    /// The lines of a copied report.
    pub(crate) fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        out.extend(self.reason.map(|code| {
            let name = match code {
                0x887A_0006 => "hung",
                0x887A_0007 => "reset",
                0x887A_0020 => "driver error",
                _ => "removed",
            };
            format!("Direct3D's reason: {name} (0x{code:08X})")
        }));
        out.extend(self.found.as_ref().map(|at| format!("Found at: {at}")));
        out.extend(self.first.as_ref().map(|part| format!("First seen by: {part}")));
        out.extend(self.sending.as_ref().map(|at| format!("Sending thread: {at}")));
        let before: Vec<_> = self.before.iter()
            .map(|(says, &n)| if n > 1 { format!("{says} x{n}") } else { says.clone() })
            .collect();
        out.push(format!(
            "Warnings before it: {}",
            if before.is_empty() { "none of the known ones".into() } else { before.join(", ") }
        ));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: &str = r"[launcher] Play • C:\Users\Some One\prosecco.exe";
    const SENDING: &str = "[stderr] 2026-12-23T23:02:08.099711Z ERROR larp_gpu::host: device removal: the submitting thread was between submissions (1 submissions started and not finished), of 0 lists, for 1.0 ms; pipelines: no creation running";
    /// A real end, Windows' own words in another language.
    const END: &str = "[stderr] larp: host GPU failure: host GPU device removed after 1 submissions sent ahead of 26 lists; no GPU diagnostics requested.; device removed: Экземпляр устройства GPU приостановлен. (0x887A0005); no debug layer messages (LARP_D3D12_DEBUG=1)";

    fn of(lines: &[&str]) -> CardLoss {
        from_log(lines.join("\r\n").as_bytes())
    }

    #[test]
    fn a_lost_card_is_told_without_paths_or_windows_words() {
        let loss = of(&[
            START,
            r#"[stderr] 2026-12-23T23:00:00.000000Z  WARN larp_gpu::dlss: BEER_RR_FALLBACK attempting DLSS SR count=1"#,
            r#"[stderr] 2026-12-23T23:00:01.000000Z  WARN larp_gpu::dlss: BEER_RR_FALLBACK attempting DLSS SR count=2"#,
            r"[stderr] 2026-12-23T23:00:02.000000Z  WARN larp_gpu::even_better: rewritten shaders: not used dir=C:\Users\Some One\even-better",
            "[stderr] 2026-12-23T23:02:08.094716Z ERROR larp_gpu::texheap: placed textures: a host texture could not be placed in a heap: none is made (said once) error=Suspended. (0x887A0005) bytes=65536",
            "[stderr] 2026-12-23T23:02:08.099640Z ERROR larp_gpu::host: device removal: DRED; no GPU diagnostics requested.",
            SENDING,
            "[stderr] 2026-12-23T23:02:08.099800Z  WARN larp_gpu::host: host buffers: no upload buffer size=32768",
            END,
        ]);
        assert_eq!(loss.lines(), [
            "Direct3D's reason: removed (0x887A0005)",
            "Found at: host GPU device removed after 1 submissions sent ahead of 26 lists",
            // The refused texture is the loss itself here, not a warning before it.
            "First seen by: texheap",
            "Sending thread: between submissions (1 submissions started and not finished)",
            "Warnings before it: Ray Reconstruction dropped out x2",
        ]);
        let kept: CardLoss = serde_json::from_str(&serde_json::to_string(&loss).unwrap()).unwrap();
        assert_eq!(kept, loss);
    }

    #[test]
    fn a_texture_refused_earlier_is_a_warning_and_a_hang_is_named() {
        let loss = of(&[
            START,
            "[stderr] 2026-12-23T23:01:08.094716Z ERROR larp_gpu::texheap: placed textures: a host texture could not be placed in a heap: none is made (said once) error=Not enough memory. (0x8007000E) bytes=65536",
            "[stderr] 2026-12-23T23:02:08.090000Z ERROR larp_gpu::host: landing at the removal: 2 flights",
            &END.replace("0x887A0005", "0x887A0006"),
        ]);
        assert_eq!((loss.reason, loss.first.as_deref()), (Some(0x887A_0006), Some("host")));
        assert_eq!(loss.before, BTreeMap::from([("a texture could not be made".into(), 1)]));
        assert_eq!(loss.lines()[0], "Direct3D's reason: hung (0x887A0006)");
    }

    #[test]
    fn an_earlier_start_and_the_games_own_output_say_nothing() {
        assert_eq!(of(&[START, SENDING, END, START]), CardLoss::default());
        let said = format!("[stderr]   title said: {}", &END[9..]);
        assert_eq!(of(&[START, &said, "[stdout] larp: host GPU failure: x; device removed: (0x887A0005)"]), CardLoss::default());
        let folder = tempfile::tempdir().unwrap();
        let log = folder.path().join("launcher.log");
        assert_eq!(read(&log), None);
        std::fs::write(&log, START).unwrap();
        assert_eq!(read(&log), None);
    }
}
