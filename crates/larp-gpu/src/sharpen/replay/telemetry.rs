//! Optional NVML graphics clock for the adapter running the replay.

use std::ffi::c_void;
use std::ptr::null_mut;

use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct3D12::ID3D12Device;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, DXGI_ERROR_NOT_FOUND, IDXGIFactory4,
};
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};

type Device = *mut c_void;
type Power = unsafe extern "C" fn(Device, *mut u32) -> i32;
type InitOrShutdown = unsafe extern "C" fn() -> i32;
type Count = unsafe extern "C" fn(*mut u32) -> i32;
type ByIndex = unsafe extern "C" fn(u32, *mut Device) -> i32;
type ClockInfo = unsafe extern "C" fn(Device, u32, *mut u32) -> i32;

struct Nvml {
    module: HMODULE,
    shutdown: Option<InitOrShutdown>,
}

impl Drop for Nvml {
    fn drop(&mut self) {
        // SAFETY: balance our successful init, if any, before releasing the DLL.
        unsafe {
            if let Some(shutdown) = self.shutdown {
                shutdown();
            }
            FreeLibrary(self.module);
        }
    }
}

pub(super) struct Clock {
    _nvml: Nvml,
    gpu: Device,
    read: ClockInfo,
    temp: Option<ClockInfo>,
    power: Option<Power>,
}

// NVML indices and DXGI enumeration order are independent. Some Windows
// drivers do not export nvmlDeviceGetLuid. Require a single NVIDIA board
// in both enumerations and match the selected D3D device by LUID in DXGI.
fn only_nvidia(target: LUID) -> Option<bool> {
    // SAFETY: the factory owns its adapter references throughout enumeration.
    unsafe {
        let factory = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0)).ok()?;
        let mut found = false;
        for index in 0.. {
            let desc = match factory.EnumAdapters1(index) {
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => return Some(found),
                result => result.ok()?.GetDesc1().ok()?,
            };
            if crate::vendor::Vendor::from(desc.VendorId) == crate::vendor::Vendor::Nvidia {
                if found || desc.AdapterLuid != target {
                    return Some(false);
                }
                found = true;
            }
        }
        None
    }
}

impl Clock {
    pub(super) fn new(device: &ID3D12Device) -> Option<Self> {
        // SAFETY: the borrowed D3D12 device is live. Linked nodes share a LUID.
        let (target, nodes) = unsafe { (device.GetAdapterLuid(), device.GetNodeCount()) };
        if nodes != 1 || target == LUID::default() || !only_nvidia(target)? {
            return None;
        }
        // SAFETY: NUL-terminated name, restricted to the system directory.
        let module = unsafe {
            LoadLibraryExW(
                windows_sys::w!("nvml.dll"),
                null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            return None;
        }
        let mut nvml = Nvml {
            module,
            shutdown: None,
        };
        macro_rules! symbol {
            ($name:literal, $ty:ty) => {{
                // SAFETY: each name below is paired with its NVML C signature.
                // The guard owns the module throughout lookup and use.
                unsafe {
                    let proc = GetProcAddress(module, windows_sys::s!($name))?;
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(proc)
                }
            }};
        }
        let init = symbol!("nvmlInit_v2", InitOrShutdown);
        let shutdown = symbol!("nvmlShutdown", InitOrShutdown);
        let count = symbol!("nvmlDeviceGetCount_v2", Count);
        let by_index = symbol!("nvmlDeviceGetHandleByIndex_v2", ByIndex);
        let read = symbol!("nvmlDeviceGetClockInfo", ClockInfo);
        // Optional, read-only queries. No driver state is changed.
        // SAFETY: temperature uses the same (device, enum, out u32) ABI as the
        // clock query; power usage takes a device and out milliwatts.
        let temp = unsafe { GetProcAddress(module, windows_sys::s!("nvmlDeviceGetTemperature"))
            .map(|f| std::mem::transmute::<unsafe extern "system" fn() -> isize, ClockInfo>(f)) };
        let power = unsafe { GetProcAddress(module, windows_sys::s!("nvmlDeviceGetPowerUsage"))
            .map(|f| std::mem::transmute::<unsafe extern "system" fn() -> isize, Power>(f)) };

        // SAFETY: NVML is initialized before enumeration. All outputs are writable.
        unsafe {
            if init() != 0 {
                return None;
            }
            nvml.shutdown = Some(shutdown);
            let mut n = 0;
            let mut gpu = null_mut();
            if count(&mut n) != 0 || n != 1 || by_index(0, &mut gpu) != 0 || gpu.is_null() {
                return None;
            }
            Some(Self {
                _nvml: nvml,
                gpu,
                read, temp, power,
            })
        }
    }

    pub(super) fn sensors(&self) -> (Option<u32>,Option<u32>) {
        let (mut c,mut mw) = (0,0);
        // SAFETY: GPU sensor 0, initialized NVML device and writable outputs.
        unsafe {
            (self.temp.and_then(|f| (f(self.gpu,0,&mut c)==0).then_some(c)),
             self.power.and_then(|f| (f(self.gpu,&mut mw)==0).then_some(mw)))
        }
    }

    // NVML device-wide samples, independent of Reflex. Missing exports or
    // unsupported readings stay unknown. No clocks or power policies are set.
    #[allow(dead_code)]
    pub(super) fn activity(&self) -> (Option<u32>, Option<u64>) {
        type Util = unsafe extern "C" fn(Device, *mut [u32; 2]) -> i32;
        type Reasons = unsafe extern "C" fn(Device, *mut u64) -> i32;
        let mut usage = [0; 2];
        let mut flags = 0;
        // SAFETY: NVML's nvmlUtilization_t is two unsigned ints (GPU, memory).
        // Its event mask is unsigned long long. Self owns the live module.
        unsafe {
            let percent = GetProcAddress(self._nvml.module, windows_sys::s!("nvmlDeviceGetUtilizationRates"))
                .and_then(|f| (std::mem::transmute::<unsafe extern "system" fn() -> isize, Util>(f)(self.gpu, &mut usage) == 0 && usage[0] <= 100).then_some(usage[0]));
            let reasons = GetProcAddress(self._nvml.module, windows_sys::s!("nvmlDeviceGetCurrentClocksEventReasons"))
                .or_else(|| GetProcAddress(self._nvml.module, windows_sys::s!("nvmlDeviceGetCurrentClocksThrottleReasons")))
                .and_then(|f| (std::mem::transmute::<unsafe extern "system" fn() -> isize, Reasons>(f)(self.gpu, &mut flags) == 0).then_some(flags));
            (percent, reasons)
        }
    }

    pub(super) fn mhz(&self) -> Option<u32> {
        const NVML_CLOCK_GRAPHICS: u32 = 0;
        let mut mhz = 0;
        // SAFETY: self keeps the library and NVML session alive for this handle.
        let status = unsafe { (self.read)(self.gpu, NVML_CLOCK_GRAPHICS, &mut mhz) };
        (status == 0 && mhz != 0).then_some(mhz)
    }
}
