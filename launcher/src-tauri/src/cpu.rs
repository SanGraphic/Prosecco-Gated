//! Check the runtime's CPU baseline before executing it, including System's
//! automatic profile query. Custom builds may target a different baseline.
use std::io::{self, Read};
use std::path::Path;

const V3_MARKER: &[u8] = b"VODKA-CPU:x86-64-v3;";

/// Total usable physical memory in bytes as reported by the operating system.
#[cfg(windows)]
pub(crate) fn ram_bytes() -> Option<u64> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let mut memory = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: The writable status structure is initialized with its size.
    unsafe { GlobalMemoryStatusEx(&mut memory) }.ok()?;
    std::num::NonZeroU64::new(memory.ullTotalPhys).map(std::num::NonZeroU64::get)
}

#[cfg(not(windows))]
pub(crate) fn ram_bytes() -> Option<u64> {
    None
}

/// Windows may expose the processor label even when CPUID is filtered.
#[cfg(windows)]
pub(crate) fn cpu_name() -> Option<String> {
    cpuid_name().or_else(|| {
        use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
        use windows::core::w;
        let mut data = [0u16; 256];
        let mut bytes = std::mem::size_of_val(&data) as u32;
        // SAFETY: read-only REG_SZ query into the sized buffer. Never use truncated data.
        unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                w!(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0"),
                w!("ProcessorNameString"),
                RRF_RT_REG_SZ,
                None,
                Some(data.as_mut_ptr().cast()),
                Some(&mut bytes),
            ).ok().ok()?;
        }
        windows_brand(&data, bytes as usize)
    })
}

#[cfg(not(windows))]
pub(crate) fn cpu_name() -> Option<String> {
    None
}

#[cfg(any(test, windows))]
fn windows_brand(data: &[u16], bytes: usize) -> Option<String> {
    if bytes % 2 != 0 { return None; }
    let units = data.get(..bytes / 2)?;
    let end = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    decode_cpu_name(String::from_utf16(&units[..end]).ok()?.as_bytes())
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn cpuid_name() -> Option<String> {
    use std::arch::x86_64::__cpuid;

    const BRAND_FIRST: u32 = 0x8000_0002;
    const BRAND_LAST: u32 = 0x8000_0004;
    if __cpuid(0x8000_0000).eax < BRAND_LAST {
        return None;
    }

    let mut brand = [0; 48];
    for (leaf, block) in (BRAND_FIRST..=BRAND_LAST).zip(brand.chunks_exact_mut(16)) {
        let result = __cpuid(leaf);
        for (register, bytes) in [result.eax, result.ebx, result.ecx, result.edx]
            .into_iter()
            .zip(block.chunks_exact_mut(4))
        {
            bytes.copy_from_slice(&register.to_le_bytes());
        }
    }
    decode_cpu_name(&brand)
}

#[cfg(all(windows, not(target_arch = "x86_64")))]
fn cpuid_name() -> Option<String> {
    None
}

#[cfg(any(test, windows))]
fn decode_cpu_name(brand: &[u8]) -> Option<String> {
    let end = brand.iter().position(|&byte| byte == 0).unwrap_or(brand.len());
    let name = std::str::from_utf8(&brand[..end]).ok()?.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return None;
    }
    Some(name.split_whitespace().collect::<Vec<_>>().join(" "))
}

#[cfg(target_arch = "x86_64")]
fn unavailable() -> Vec<&'static str> {
    // Matches rustc --print cfg -C target-cpu=x86-64-v3 over the x64 baseline.
    // Rust checks usable AVX state, including operating system support.
    macro_rules! detect {
        ($($feature:tt),+) => {
            [$(($feature, std::is_x86_feature_detected!($feature))),+]
        };
    }
    detect!(
        "avx2",
        "avx",
        "bmi1",
        "bmi2",
        "f16c",
        "fma",
        "lzcnt",
        "movbe",
        "xsave",
        "sse3",
        "ssse3",
        "sse4.1",
        "sse4.2",
        "popcnt",
        "cmpxchg16b"
    )
    .into_iter()
    .filter_map(|(name, present)| (!present).then_some(name))
    .collect()
}

#[cfg(not(target_arch = "x86_64"))]
fn unavailable() -> Vec<&'static str> {
    // A translated Windows x64 process may expose different capabilities.
    Vec::new()
}

fn marked_v3(mut reader: impl Read) -> io::Result<bool> {
    // Keep the tail of every read so even a split marker can be recognized.
    let mut buf = vec![0; 64 * 1024];
    let mut carry = 0;
    loop {
        let n = reader.read(&mut buf[carry..])?;
        if n == 0 {
            return Ok(false);
        }
        let end = carry + n;
        if buf[..end]
            .windows(V3_MARKER.len())
            .any(|bytes| bytes == V3_MARKER)
        {
            return Ok(true);
        }
        carry = end.min(V3_MARKER.len() - 1);
        buf.copy_within(end - carry..end, 0);
    }
}

fn check(missing: &[&str], inspect: impl FnOnce() -> io::Result<bool>) -> Option<String> {
    // Skip disk access on supported CPUs. A missing or unreadable executable
    // should surface the existing path error, never a speculated CPU failure.
    if missing.is_empty() || !inspect().unwrap_or(false) {
        return None;
    }
    Some(format!(
        "This build needs an x86-64-v3 CPU. Unavailable features: {}.",
        missing.join(", ").to_ascii_uppercase()
    ))
}

pub fn incompatibility(exe: &Path) -> Option<String> {
    check(&unavailable(), || marked_v3(std::fs::File::open(exe)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test7_hw_registry_name_is_bounded_and_validated() {
        let data = "  CPU   Model™  \0discard".encode_utf16().collect::<Vec<_>>();
        assert_eq!(windows_brand(&data, data.len() * 2).as_deref(), Some("CPU Model™"));
        assert_eq!(windows_brand(&data, 1), None);
        assert_eq!(windows_brand(&data, data.len() * 2 + 2), None);
        assert_eq!(windows_brand(&[0xd800], 2), None);
        assert_eq!(windows_brand(&[0], 2), None);
    }

    #[test]
    fn adaptive47_cpu_name_trims_padding_and_stops_at_the_terminator() {
        assert_eq!(
            decode_cpu_name(b"  Example CPU  \0ignored").as_deref(),
            Some("Example CPU")
        );
        assert_eq!(decode_cpu_name(b"Example CPU").as_deref(), Some("Example CPU"));
    }

    #[test]
    fn adaptive47_cpu_name_preserves_unknowns() {
        assert!(decode_cpu_name(b"  \0").is_none());
        assert!(decode_cpu_name(b"Example \xff").is_none());
        assert!(decode_cpu_name(b"Example\x1b CPU").is_none());
    }

    #[test]
    fn unsupported_cpu_only_blocks_identified_v3_runners() {
        assert_eq!(
            check(&["avx2", "bmi1"], || marked_v3(V3_MARKER)).as_deref(),
            Some("This build needs an x86-64-v3 CPU. Unavailable features: AVX2, BMI1.")
        );
        assert!(check(&["bmi2"], || marked_v3(&b"VODKA-CPU:x86-64-v2;"[..])).is_none());
        assert!(check(&["avx2"], || Err(io::ErrorKind::PermissionDenied.into())).is_none());
        assert!(check(&[], || panic!("checked a supported CPU")).is_none());
    }

    #[test]
    fn recognizes_markers_crossing_a_read_boundary() {
        let mut bytes = vec![0; 64 * 1024 - 4];
        bytes.extend_from_slice(V3_MARKER);
        assert!(marked_v3(bytes.as_slice()).unwrap());
        bytes.pop();
        assert!(!marked_v3(bytes.as_slice()).unwrap());
    }
}
