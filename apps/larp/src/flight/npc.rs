//! Value-only handoff to the optional benchmark ASI. No game calls here.
#[cfg(windows)]
pub(super) fn order(
    op: i32,
    p: [f32; 3],
    speed: f32,
    sample: &mut [f32; 4],
) -> Result<i32, &'static str> {
    use std::ffi::{c_char, c_void};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleExA(flags: u32, name: *const c_char, module: *mut *mut c_void) -> i32;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
    }
    let mut module = std::ptr::null_mut();
    // Hold a module reference until the value-only callback returns.
    unsafe {
        if GetModuleHandleExA(0, c"Road623.asi".as_ptr(), &mut module) == 0 {
            return Err("NPC plugin unavailable. Check benchmark ViceHook installation");
        }
        let entry = GetProcAddress(module, c"Spectate623".as_ptr());
        let result = if entry.is_null() {
            -1
        } else {
            let send = std::mem::transmute::<
                *mut c_void,
                unsafe extern "C" fn(i32, f32, f32, f32, f32, *mut f32) -> i32,
            >(entry);
            send(op, p[0], p[1], p[2], speed, sample.as_mut_ptr())
        };
        FreeLibrary(module);
        if result == 1 && !sample.iter().all(|x| x.is_finite()) {
            return Err("Invalid NPC position");
        }
        if result < 0 {
            return Err(match result {
                -2 => "Failed to create the benchmark Sultan",
                -3 => "Failed to create the NPC driver",
                -4 => "Benchmark car was already occupied",
                -5 => "NPC did not reach the driver's seat",
                -7 => "NPC lost the benchmark car or stopped responding",
                _ => "NPC plugin could not start",
            });
        }
        Ok(result)
    }
}
#[cfg(not(windows))]
pub(super) fn order(_: i32, _: [f32; 3], _: f32, _: &mut [f32; 4]) -> Result<i32, &'static str> {
    Err("NPC mode requires Windows")
}
