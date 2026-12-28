use crate::hardware::{AdditionalAdapter, Hardware, architecture};

pub(super) struct Adapter {
    pub(super) luid: windows::Win32::Foundation::LUID,
    pub gpu: String,
    pub vendor: u32,
    pub vram: usize,
    pub umd: Option<u64>,
    /// Windows' own allowance for one program, now.
    pub allowed: Option<u64>,
}

// Keep setup, launch and diagnostics in the same DXGI preference order.
pub(super) fn adapters() -> Vec<Adapter> {
    use windows::{
        Win32::Graphics::Dxgi::{
            CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
            DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter1, IDXGIAdapter3,
            IDXGIDevice, IDXGIFactory1, IDXGIFactory6,
        },
        core::Interface,
    };

    // SAFETY: DXGI owns the adapter handles and fills the descriptor and UMD version.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return Vec::new();
        };
        let preferred = factory.cast::<IDXGIFactory6>().ok();
        let enumerate = |high: bool| (0..)
            .map_while(|index| {
                match preferred.as_ref().filter(|_| high) {
                    Some(f) => f.EnumAdapterByGpuPreference::<IDXGIAdapter1>(
                        index,
                        DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                    ),
                    None => factory.EnumAdapters1(index),
                }
                .ok()
            })
            .filter_map(|device| {
                let desc = device.GetDesc1().ok()?;
                if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0
                    || (desc.VendorId, desc.DeviceId) == (0x1414, 0x8c)
                {
                    return None;
                }
                // Never borrow another card's version when this query fails.
                let umd = device
                    .CheckInterfaceSupport(&IDXGIDevice::IID)
                    .ok()
                    .filter(|v| *v > 0)
                    .map(|v| v as u64);
                let allowed = device.cast::<IDXGIAdapter3>().ok().and_then(|device| {
                    let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                    device.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info).ok()?;
                    Some(info.Budget).filter(|&b| b > 0)
                });
                Some(Adapter {
                    allowed,
                    luid: desc.AdapterLuid,
                    gpu: String::from_utf16_lossy(desc.Description.split(|&c| c == 0).next().unwrap_or_default())
                        .trim().to_owned(),
                    vendor: desc.VendorId,
                    vram: desc.DedicatedVideoMemory,
                    umd,
                })
            })
            .collect::<Vec<_>>();
        let mut cards = if preferred.is_some() { enumerate(true) } else { Vec::new() };
        if cards.is_empty() {
            cards = enumerate(false);
            cards.sort_by_key(|card| std::cmp::Reverse(card.vram));
        }
        cards
    }
}

pub(crate) fn primary_display() -> Option<(u32, u32)> {
    display_mode().map(|(width, height, _)| (width, height))
}

/// The primary display as it is set now: its pixels, and its refresh rate
/// where Windows names one.
fn display_mode() -> Option<(u32, u32, Option<u32>)> {
    use windows::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW};
    let mut mode = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: the primary display writes its physical pixels to the sized structure.
    let ok = unsafe { EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut mode) };
    (ok.as_bool() && mode.dmPelsWidth > 0 && mode.dmPelsHeight > 0)
        // 0 and 1 stand for the hardware's default.
        .then_some((mode.dmPelsWidth, mode.dmPelsHeight, Some(mode.dmDisplayFrequency).filter(|&hz| hz > 1)))
}

/// Unknown when Windows does not say, as on a PC without a battery.
fn on_battery() -> Option<bool> {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: Windows fills the structure it is given.
    unsafe { GetSystemPowerStatus(&mut status) }.ok()?;
    match status.ACLineStatus {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

pub fn detect() -> Hardware {
    use windows::{
        Wdk::System::SystemServices::RtlGetVersion,
        Win32::System::SystemInformation::OSVERSIONINFOW,
    };
    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: ntdll fills the sized version structure.
    let os = if unsafe { RtlGetVersion(&mut version) }.is_ok() {
        let name = if version.dwBuildNumber >= 22000 {
            "Windows 11"
        } else {
            "Windows"
        };
        format!(
            "{name} · {}.{}.{}",
            version.dwMajorVersion, version.dwMinorVersion, version.dwBuildNumber
        )
    } else {
        "Windows".into()
    };
    let mut hw = describe_selected(adapters(), os, |card| {
        super::dxr::host_fit((card.luid.LowPart, card.luid.HighPart))
    });
    if let Some((width, height, refresh)) = display_mode() {
        (hw.display_width, hw.display_height, hw.refresh_hz) = (Some(width), Some(height), refresh);
    }
    hw.on_battery = on_battery();
    hw
}

// Match checks::select_adapter without mixing the name, driver and memory of
// different cards. Retain all other adapters in their original DXGI order.
fn describe_selected(mut cards: Vec<Adapter>, os: String, mut fit: impl FnMut(&Adapter) -> super::dxr::HostFit) -> Hardware {
    use super::dxr::HostFit;
    let mut selected = None;
    for (i, card) in cards.iter().enumerate() {
        match fit(card) {
            HostFit::Discrete => { selected = Some(i); break; }
            HostFit::Integrated if selected.is_none() => selected = Some(i),
            _ => {}
        }
    }
    if let Some(i) = selected {
        cards[..=i].rotate_right(1);
    }
    let mut hw = describe(cards, os);
    // Keep inventory visible, but an unverified host cannot justify a preset.
    if selected.is_none() { hw.arch = "unknown".into(); }
    hw
}

fn thread_count(available: Option<usize>, fallback: impl FnOnce() -> usize) -> usize {
    available.filter(|&n| n > 0).unwrap_or_else(fallback)
}

fn describe(adapters: Vec<Adapter>, os: String) -> Hardware {
    let mut cards = adapters.into_iter();
    let primary = cards.next();
    let (driver, driver_version) = primary.as_ref().map(driver_versions).unwrap_or_default();
    let additional_adapters = cards
        .map(|card| AdditionalAdapter {
            driver_version: driver_versions(&card).1,
            gpu: card.gpu,
            vram_bytes: card.vram,
        })
        .collect();
    Hardware {
        driver,
        driver_version,
        additional_adapters,
        arch: architecture(primary.as_ref().map(|card| card.gpu.as_str())),
        vendor_id: primary.as_ref().map(|card| card.vendor),
        vram_bytes: primary.as_ref().map(|card| card.vram),
        vram_allowed_bytes: primary.as_ref().and_then(|card| card.allowed),
        gpu_scheduling: primary.as_ref().filter(|card| card.vendor == 0x10de).and_then(|card| super::checks::scheduling(card.luid)),
        logical_cores: thread_count(std::thread::available_parallelism().ok().map(usize::from), || {
            // SAFETY: read-only, all processor groups. Zero means unknown.
            unsafe { windows::Win32::System::Threading::GetActiveProcessorCount(u16::MAX) as usize }
        }),
        gpu: primary.map(|card| card.gpu),
        os,
        ..Default::default()
    }
}

// Preserve the legacy driver label alongside the full version for triage.
fn driver_versions(card: &Adapter) -> (Option<String>, Option<String>) {
    let Some(version) = card.umd.filter(|v| *v != 0) else {
        return (None, None);
    };
    let [a, b, c, d] = [48, 32, 16, 0].map(|shift| (version >> shift) & 0xffffu64);
    let raw = format!("{a}.{b}.{c}.{d}");
    if card.vendor == 0x10de
        && let Some((major, minor)) = super::checks::nvidia_version(version)
    {
        let label = format!("{major}.{minor:02}");
        return (Some(label.clone()), Some(format!("{raw} (NVIDIA {label})")));
    }
    (Some(format!("UMD {raw}")), Some(raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(vendor: u32, umd: Option<u64>) -> Adapter {
        Adapter {
            luid: Default::default(),
            gpu: format!("GPU {vendor:x}"),
            vendor,
            vram: 8 << 30,
            umd,
            allowed: Some(7 << 30),
        }
    }

    #[test]
    fn test7_hw_hybrid_keeps_driver_and_vram_with_selected_luid() {
        use super::super::dxr::HostFit::*;
        let mut integrated = card(0x8086, Some(1));
        integrated.vram = 128 << 20;
        let mut discrete = card(0x10de, Some((32u64 << 48) | (15 << 16) | 7242));
        discrete.gpu = "RTX 4050 Laptop GPU".into();
        discrete.vram = 6141 << 20;
        discrete.luid.LowPart = 9;
        let hw = describe_selected(vec![integrated, discrete, card(0x1002, None)], "Windows".into(), |c| {
            match c.luid.LowPart {
                9 => Discrete,
                _ if c.vendor == 0x8086 => Integrated,
                _ => panic!("stop at first usable discrete"),
            }
        });
        assert_eq!((hw.vendor_id, hw.vram_bytes), (Some(0x10de), Some(6141 << 20)));
        assert_eq!(hw.driver.as_deref(), Some("572.42"));
        assert_eq!(hw.arch, "ada");
        assert_eq!(hw.additional_adapters[0].vram_bytes, 128 << 20);
        assert_eq!(hw.additional_adapters[1].gpu, "GPU 1002");
    }

    #[test]
    fn test7_hw_no_usable_gpu_or_thread_count_is_not_guessed() {
        use super::super::dxr::HostFit::*;
        let mut bad = card(0x10de, None);
        bad.gpu = "RTX 4090".into();
        let hw = describe_selected(vec![bad], "Windows".into(), |_| Unusable);
        assert_eq!(hw.arch, "unknown");
        let hw = describe_selected(vec![card(0x10de, None), card(0x8086, None)], "Windows".into(),
            |c| if c.vendor == 0x8086 { Integrated } else { Unusable });
        assert_eq!(hw.vendor_id, Some(0x8086));
        assert_eq!(thread_count(Some(6), || panic!("process count wins")), 6);
        assert_eq!(thread_count(None, || 12), 12);
        assert_eq!(thread_count(None, || 0), 0);
    }

    #[test]
    fn nvidia_keeps_the_umd_and_pads_the_release_number() {
        for (c, d, expected) in [
            (15, 7242, "572.42"),
            (15, 7205, "572.05"),
            (16, 7, "600.07"),
            (16, 0, "600.00"),
        ] {
            let umd = (32u64 << 48) | (c << 16) | d;
            let (label, full) = driver_versions(&card(0x10de, Some(umd)));
            assert_eq!(label.as_deref(), Some(expected));
            assert_eq!(full.unwrap(), format!("32.0.{c}.{d} (NVIDIA {expected})"));
        }
    }

    #[test]
    fn other_vendors_and_nonstandard_nvidia_versions_keep_only_the_raw_version() {
        for (vendor, c, d) in [
            (0x1002, 21001, 9024),
            (0x8086, 101, 6559),
            (0xffff, 15, 7242),
            (0x10de, 15, 10000),
            (0x10de, 0, 42),
            (0x10de, 10, 0),
        ] {
            let umd = (32u64 << 48) | (1 << 32) | (c << 16) | d;
            let (label, full) = driver_versions(&card(vendor, Some(umd)));
            assert_eq!(full.unwrap(), format!("32.1.{c}.{d}"));
            assert_eq!(label.unwrap(), format!("UMD 32.1.{c}.{d}"));
        }
    }

    #[test]
    fn unavailable_versions_stay_with_their_own_adapter() {
        let hw = describe(
            vec![
                card(0x1002, None),
                card(0x10de, Some((32u64 << 48) | (15 << 16) | 7242)),
                card(0x8086, Some(0)),
            ],
            "Windows".into(),
        );
        assert_eq!(hw.vendor_id, Some(0x1002));
        assert_eq!(hw.gpu.as_deref(), Some("GPU 1002"));
        assert!(hw.driver.is_none() && hw.driver_version.is_none());
        assert_eq!(hw.additional_adapters.len(), 2);
        assert_eq!(hw.additional_adapters[0].gpu, "GPU 10de");
        assert_eq!(
            hw.additional_adapters[0].driver_version.as_deref(),
            Some("32.0.15.7242 (NVIDIA 572.42)")
        );
        assert!(hw.additional_adapters[1].driver_version.is_none());
        let empty = describe(vec![], "Windows".into());
        assert!(empty.gpu.is_none() && empty.driver_version.is_none());
    }
}
