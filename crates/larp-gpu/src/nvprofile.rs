//! Read-only NVIDIA driver profile diagnostics for the deployed Prosecco executable.
//!
//! The diagnostic checks the shader heap bit in the executable's registered
//! application profile. It never creates a profile or application entry and
//! has no bindings for setting or saving driver options.

use std::ffi::c_void;

/// NVAPI's driver settings functions, by their numbers for
/// `nvapi_QueryInterface` (`nvapi_interface.h`).
const CREATE_SESSION: u32 = 0x0694_D52E;
const DESTROY_SESSION: u32 = 0xDAD9_CFF8;
const LOAD_SETTINGS: u32 = 0x375D_BD6B;
const FIND_APPLICATION_BY_NAME: u32 = 0xEEE5_66B2;
const GET_SETTING: u32 = 0x73BF_8338;

/// The setting and the bit of its value that is set.
const SETTING: u32 = 0x001A_BC0F;
const BIT: u32 = 0x4000_0000;

/// `NvAPI_Status` values with a meaning here.
const SETTING_NOT_FOUND: i32 = -160;
const EXECUTABLE_NOT_FOUND: i32 = -166;

/// `NvAPI_UnicodeString`.
type Text = [u16; 2048];

/// `NVDRS_APPLICATION_V1`.
#[repr(C)]
struct Application {
    version: u32,
    is_predefined: u32,
    name: Text,
    friendly_name: Text,
    launcher: Text,
}

/// A value of `NVDRS_SETTING_V1`: a union whose largest member is the
/// binary one (a length and 4096 bytes), packed to 4; a DWORD is its first
/// four bytes.
#[repr(C)]
struct Value {
    dword: u32,
    rest: [u8; 4096],
}

/// `NVDRS_SETTING_V1` (packed to 4, which these fields are without it).
#[repr(C)]
struct Setting {
    version: u32,
    name: Text,
    id: u32,
    /// `NVDRS_SETTING_TYPE`: 0 is a DWORD.
    kind: u32,
    location: u32,
    is_current_predefined: u32,
    is_predefined_valid: u32,
    predefined: Value,
    current: Value,
}

const _: () = assert!(size_of::<Application>() == 12296 && size_of::<Setting>() == 12320);

type Handle = *mut c_void;

/// The functions, each with its signature from NVAPI's header.
struct Api {
    create_session: unsafe extern "C" fn(*mut Handle) -> i32,
    destroy_session: unsafe extern "C" fn(Handle) -> i32,
    load_settings: unsafe extern "C" fn(Handle) -> i32,
    find_application_by_name: unsafe extern "C" fn(Handle, *mut u16, *mut Handle, *mut Application) -> i32,
    get_setting: unsafe extern "C" fn(Handle, Handle, u32, *mut Setting) -> i32,
}

/// A session of the settings database, ended when dropped.
struct Session<'a> {
    api: &'a Api,
    handle: Handle,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        // SAFETY: the session this made.
        unsafe { (self.api.destroy_session)(self.handle) };
    }
}

/// `text` as NVAPI takes a string; `None` if it does not fit.
fn text(text: &str) -> Option<Box<Text>> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut out: Box<Text> = Box::new([0; 2048]);
    // One unit at least stays the terminator.
    out.get_mut(..units.len()).filter(|_| units.len() < 2048)?.copy_from_slice(&units);
    Some(out)
}

/// A structure of NVAPI's, zeroed.
fn zeroed<T>() -> Box<T> {
    // SAFETY: called for the structures above, plain integers throughout.
    Box::new(unsafe { std::mem::zeroed() })
}

/// The functions; `Err` where NVAPI or its driver is not there.
fn load() -> Result<Api, String> {
    let query = crate::reflex::interface()?;
    let find = |id: u32, name: &str| {
        // SAFETY: NVAPI's one export, which takes a function's number and
        // returns the function or null.
        let f = unsafe { query(id) };
        if f.is_null() { Err(format!("NVAPI has no {name}")) } else { Ok(f) }
    };
    // SAFETY: each is NVAPI's function of that number, with its signature
    // from NVAPI's header.
    let api = unsafe {
        Api {
            create_session: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut Handle) -> i32>(find(
                CREATE_SESSION,
                "NvAPI_DRS_CreateSession",
            )?),
            destroy_session: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Handle) -> i32>(find(
                DESTROY_SESSION,
                "NvAPI_DRS_DestroySession",
            )?),
            load_settings: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(Handle) -> i32>(find(
                LOAD_SETTINGS,
                "NvAPI_DRS_LoadSettings",
            )?),
            find_application_by_name: std::mem::transmute::<
                *mut c_void,
                unsafe extern "C" fn(Handle, *mut u16, *mut Handle, *mut Application) -> i32,
            >(find(FIND_APPLICATION_BY_NAME, "NvAPI_DRS_FindApplicationByName")?),
            get_setting: std::mem::transmute::<
                *mut c_void,
                unsafe extern "C" fn(Handle, Handle, u32, *mut Setting) -> i32,
            >(find(GET_SETTING, "NvAPI_DRS_GetSetting")?),
        }
    };
    Ok(api)
}

/// Reject stock and renamed binaries before loading NVAPI.
fn is_prosecco_executable(path: &std::path::Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("prosecco.exe"))
}

fn ok(status: i32, call: &str) -> Result<(), String> {
    if status == 0 { Ok(()) } else { Err(format!("{call}: status {status}")) }
}

fn read_heap_bit(api: &Api, mut path: Box<Text>) -> Result<bool, String> {
    let mut handle: Handle = std::ptr::null_mut();
    // SAFETY: an out pointer for the session's handle.
    ok(unsafe { (api.create_session)(&mut handle) }, "NvAPI_DRS_CreateSession")?;
    let session = Session { api, handle };
    // SAFETY: the session is live.
    ok(unsafe { (api.load_settings)(session.handle) }, "NvAPI_DRS_LoadSettings")?;

    let mut profile: Handle = std::ptr::null_mut();
    let mut application = zeroed::<Application>();
    application.version = crate::reflex::version::<Application>();
    // SAFETY: the session, a terminated string of NVAPI's length, and out
    // pointers for the profile and application record.
    let found =
        unsafe { (api.find_application_by_name)(session.handle, path.as_mut_ptr(), &mut profile, &mut *application) };
    if found == EXECUTABLE_NOT_FOUND {
        return Ok(false);
    }
    ok(found, "NvAPI_DRS_FindApplicationByName")?;

    let mut setting = zeroed::<Setting>();
    setting.version = crate::reflex::version::<Setting>();
    // SAFETY: the session and profile are live, and setting is an out structure.
    let status = unsafe { (api.get_setting)(session.handle, profile, SETTING, &mut *setting) };
    if status == SETTING_NOT_FOUND {
        return Ok(false);
    }
    ok(status, "NvAPI_DRS_GetSetting")?;
    if setting.kind != 0 {
        return Err(format!("the setting is of type {}, expected a DWORD", setting.kind));
    }
    Ok(setting.current.dword & BIT != 0)
}

/// `prosecco.exe nvprofile` prints read-only status. Exit 0 means the
/// bit is set, 1 a query failed, 3 the diagnostic is unavailable, and 4
/// the bit or the application's profile entry is absent.
pub fn command() -> i32 {
    let path = match std::env::current_exe() {
        Ok(path) if is_prosecco_executable(&path) => path,
        Ok(_) => {
            println!("NVIDIA driver profile: status is available only for prosecco.exe");
            return 3;
        }
        Err(error) => {
            println!("NVIDIA driver profile: could not identify this executable ({error})");
            return 1;
        }
    };
    let Some(path) = path.to_str().and_then(text) else {
        println!("NVIDIA driver profile: the executable path does not fit an NVAPI string");
        return 1;
    };
    if crate::host::on_wine() {
        println!("NVIDIA driver profile: status is unavailable under Wine");
        return 3;
    }
    let api = match load() {
        Ok(api) => api,
        Err(why) => {
            println!("NVIDIA driver profile: status is unavailable ({why})");
            return 3;
        }
    };
    match read_heap_bit(&api, path) {
        Ok(true) => {
            println!("NVIDIA driver profile: the shader heap bit is set for prosecco.exe");
            0
        }
        Ok(false) => {
            println!("NVIDIA driver profile: no shader heap bit found for prosecco.exe");
            4
        }
        Err(why) => {
            println!("NVIDIA driver profile: could not query the shader heap setting ({why})");
            1
        }
    }
}

#[test]
fn adaptive47_nvprofile_diagnostic_accepts_only_prosecco_runtime() {
    use std::path::Path;

    for name in ["prosecco.exe", "PROSECCO.EXE"] {
        assert!(is_prosecco_executable(Path::new(name)));
    }
    for name in ["vodka.exe", "larp.exe", "Prosecco-Launcher.exe", "prosecco-safe.exe", "prosecco.exe.bak", ""] {
        assert!(!is_prosecco_executable(Path::new(name)));
    }
}
