#![allow(non_camel_case_types, dead_code)]

use std::env;
use std::ffi::{c_char, c_int, c_ulong, c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Foundation::FreeLibrary;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

pub const MPV_DLL_ENV: &str = "RVP_MPV_DLL";
pub const MPV_DLL_NAMES: &[&str] = &["libmpv-2.dll", "mpv-2.dll"];

// --- libmpv 2.x error codes (mpv/client.h) ---
pub const MPV_ERROR_SUCCESS: c_int = 0;
pub const MPV_ERROR_EVENT_QUEUE_FULL: c_int = -1;
pub const MPV_ERROR_NOMEM: c_int = -2;
pub const MPV_ERROR_UNINITIALIZED: c_int = -3;
pub const MPV_ERROR_INVALID_PARAMETER: c_int = -4;
pub const MPV_ERROR_OPTION_NOT_FOUND: c_int = -5;
pub const MPV_ERROR_OPTION_FORMAT: c_int = -6;
pub const MPV_ERROR_OPTION_ERROR: c_int = -7;
pub const MPV_ERROR_PROPERTY_NOT_FOUND: c_int = -8;
pub const MPV_ERROR_PROPERTY_FORMAT: c_int = -9;
pub const MPV_ERROR_PROPERTY_UNAVAILABLE: c_int = -10;
pub const MPV_ERROR_PROPERTY_ERROR: c_int = -11;
pub const MPV_ERROR_COMMAND: c_int = -12;
pub const MPV_ERROR_LOADING_FAILED: c_int = -13;
pub const MPV_ERROR_AO_INIT_FAILED: c_int = -14;
pub const MPV_ERROR_VO_INIT_FAILED: c_int = -15;
pub const MPV_ERROR_NOTHING_TO_PLAY: c_int = -16;
pub const MPV_ERROR_UNKNOWN_FORMAT: c_int = -17;
pub const MPV_ERROR_UNSUPPORTED: c_int = -18;
pub const MPV_ERROR_NOT_IMPLEMENTED: c_int = -19;
pub const MPV_ERROR_GENERIC: c_int = -20;

// --- libmpv 2.x data formats ---
pub const MPV_FORMAT_NONE: c_int = 0;
pub const MPV_FORMAT_STRING: c_int = 1;
pub const MPV_FORMAT_OSD_STRING: c_int = 2;
pub const MPV_FORMAT_FLAG: c_int = 3;
pub const MPV_FORMAT_INT64: c_int = 4;
pub const MPV_FORMAT_DOUBLE: c_int = 5;
pub const MPV_FORMAT_NODE: c_int = 6;
pub const MPV_FORMAT_NODE_ARRAY: c_int = 7;
pub const MPV_FORMAT_NODE_MAP: c_int = 8;
pub const MPV_FORMAT_BYTE_ARRAY: c_int = 9;

// --- libmpv 2.x event IDs ---
pub const MPV_EVENT_NONE: c_int = 0;
pub const MPV_EVENT_SHUTDOWN: c_int = 1;
pub const MPV_EVENT_LOG_MESSAGE: c_int = 2;
pub const MPV_EVENT_GET_PROPERTY_REPLY: c_int = 3;
pub const MPV_EVENT_SET_PROPERTY_REPLY: c_int = 4;
pub const MPV_EVENT_COMMAND_REPLY: c_int = 5;
pub const MPV_EVENT_START_FILE: c_int = 6;
pub const MPV_EVENT_END_FILE: c_int = 7;
pub const MPV_EVENT_FILE_LOADED: c_int = 8;
pub const MPV_EVENT_IDLE: c_int = 11;
pub const MPV_EVENT_CLIENT_MESSAGE: c_int = 16;
pub const MPV_EVENT_VIDEO_RECONFIG: c_int = 17;
pub const MPV_EVENT_AUDIO_RECONFIG: c_int = 18;
pub const MPV_EVENT_SEEK: c_int = 20;
pub const MPV_EVENT_PLAYBACK_RESTART: c_int = 21;
pub const MPV_EVENT_PROPERTY_CHANGE: c_int = 22;
pub const MPV_EVENT_QUEUE_OVERFLOW: c_int = 24;
pub const MPV_EVENT_HOOK: c_int = 25;

// --- libmpv 2.x end-file reasons ---
pub const MPV_END_FILE_REASON_EOF: c_int = 0;
pub const MPV_END_FILE_REASON_STOP: c_int = 2;
pub const MPV_END_FILE_REASON_QUIT: c_int = 3;
pub const MPV_END_FILE_REASON_ERROR: c_int = 4;
pub const MPV_END_FILE_REASON_REDIRECT: c_int = 5;

#[repr(C)]
pub struct mpv_handle {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union mpv_node_u {
    pub string: *mut c_char,
    pub flag: c_int,
    pub int64: i64,
    pub double_: f64,
    pub list: *mut mpv_node_list,
    pub ba: *mut mpv_byte_array,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct mpv_node {
    pub u: mpv_node_u,
    pub format: c_int,
}

#[repr(C)]
pub struct mpv_node_list {
    pub num: c_int,
    pub values: *mut mpv_node,
    pub keys: *mut *mut c_char,
}

#[repr(C)]
pub struct mpv_byte_array {
    pub data: *mut c_void,
    pub size: usize,
}

#[repr(C)]
pub struct mpv_event {
    pub event_id: c_int,
    pub error: c_int,
    pub reply_userdata: u64,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct mpv_event_property {
    pub name: *const c_char,
    pub format: c_int,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct mpv_event_end_file {
    pub reason: c_int,
    pub error: c_int,
    pub playlist_entry_id: i64,
    pub playlist_insert_id: i64,
    pub playlist_insert_num_entries: c_int,
}

pub type MpvWakeupCallback = unsafe extern "C" fn(d: *mut c_void);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    NotFound,
    MissingSymbol(String),
    UnsupportedApiVersion { major: u32, minor: u32 },
}

/// Dynamically loaded libmpv 2.x function table.
/// Owns the `HMODULE` and releases it on drop (must outlive any `mpv_handle`).
pub struct MpvApi {
    module: HMODULE,
    loaded_from: String,
    pub mpv_client_api_version: unsafe extern "C" fn() -> c_ulong,
    pub mpv_create: unsafe extern "C" fn() -> *mut mpv_handle,
    pub mpv_initialize: unsafe extern "C" fn(*mut mpv_handle) -> c_int,
    pub mpv_terminate_destroy: unsafe extern "C" fn(*mut mpv_handle),
    pub mpv_set_option_string:
        unsafe extern "C" fn(*mut mpv_handle, *const c_char, *const c_char) -> c_int,
    pub mpv_command: unsafe extern "C" fn(*mut mpv_handle, *const *const c_char) -> c_int,
    pub mpv_command_node:
        unsafe extern "C" fn(*mut mpv_handle, *mut mpv_node, *mut mpv_node) -> c_int,
    pub mpv_command_async:
        unsafe extern "C" fn(*mut mpv_handle, u64, *const *const c_char) -> c_int,
    pub mpv_set_property:
        unsafe extern "C" fn(*mut mpv_handle, *const c_char, c_int, *mut c_void) -> c_int,
    pub mpv_set_property_async:
        unsafe extern "C" fn(*mut mpv_handle, u64, *const c_char, c_int, *mut c_void) -> c_int,
    pub mpv_set_property_string:
        unsafe extern "C" fn(*mut mpv_handle, *const c_char, *const c_char) -> c_int,
    pub mpv_get_property:
        unsafe extern "C" fn(*mut mpv_handle, *const c_char, c_int, *mut c_void) -> c_int,
    pub mpv_get_property_string: unsafe extern "C" fn(*mut mpv_handle, *const c_char) -> *mut c_char,
    pub mpv_observe_property:
        unsafe extern "C" fn(*mut mpv_handle, u64, *const c_char, c_int) -> c_int,
    pub mpv_wait_event: unsafe extern "C" fn(*mut mpv_handle, f64) -> *const mpv_event,
    pub mpv_set_wakeup_callback:
        unsafe extern "C" fn(*mut mpv_handle, Option<MpvWakeupCallback>, *mut c_void),
    pub mpv_free: unsafe extern "C" fn(*mut c_void),
    pub mpv_free_node_contents: unsafe extern "C" fn(*mut mpv_node),
}

// Win32 HMODULE is process-global; transferring ownership across threads is safe.
unsafe impl Send for MpvApi {}

impl MpvApi {
    /// Locate and load `libmpv-2.dll` (or `mpv-2.dll`) at runtime:
    /// 1. `RVP_MPV_DLL` env override if set
    /// 2. Next to the current executable
    /// 3. Standard Windows DLL search path
    pub fn load_default() -> Result<Self, LoadError> {
        let mut candidates: Vec<PathBuf> = Vec::with_capacity(5);

        if let Some(custom) = env::var_os(MPV_DLL_ENV) {
            if !custom.is_empty() {
                candidates.push(PathBuf::from(custom));
            }
        }

        if let Ok(exe) = env::current_exe() {
            if let Some(dir) = exe.parent() {
                for name in MPV_DLL_NAMES {
                    candidates.push(dir.join(name));
                }
            }
        }

        for name in MPV_DLL_NAMES {
            candidates.push(PathBuf::from(name));
        }

        Self::load_from_candidates(&candidates)
    }

    pub fn load_from_candidates(candidates: &[PathBuf]) -> Result<Self, LoadError> {
        let mut loaded: Option<(HMODULE, String)> = None;

        for path in candidates {
            let wide = os_str_to_wide_null(path.as_os_str());
            if let Ok(hmod) = unsafe { LoadLibraryW(PCWSTR(wide.as_ptr())) } {
                if !hmod.is_invalid() {
                    loaded = Some((hmod, path.to_string_lossy().into_owned()));
                    break;
                }
            }
        }

        let Some((module, loaded_from)) = loaded else {
            return Err(LoadError::NotFound);
        };

        match unsafe { Self::resolve_symbols(module, loaded_from) } {
            Ok(api) => {
                let ver = unsafe { (api.mpv_client_api_version)() } as u32;
                let major = ver >> 16;
                let minor = ver & 0xFFFF;
                if major != 2 {
                    return Err(LoadError::UnsupportedApiVersion { major, minor });
                }
                Ok(api)
            }
            Err(err) => {
                unsafe {
                    let _ = FreeLibrary(module);
                }
                Err(err)
            }
        }
    }

    pub fn loaded_from(&self) -> &str {
        &self.loaded_from
    }

    unsafe fn resolve_symbols(module: HMODULE, loaded_from: String) -> Result<Self, LoadError> {
        Ok(Self {
            module,
            loaded_from,
            mpv_client_api_version: load_sym(module, b"mpv_client_api_version\0")?,
            mpv_create: load_sym(module, b"mpv_create\0")?,
            mpv_initialize: load_sym(module, b"mpv_initialize\0")?,
            mpv_terminate_destroy: load_sym(module, b"mpv_terminate_destroy\0")?,
            mpv_set_option_string: load_sym(module, b"mpv_set_option_string\0")?,
            mpv_command: load_sym(module, b"mpv_command\0")?,
            mpv_command_node: load_sym(module, b"mpv_command_node\0")?,
            mpv_command_async: load_sym(module, b"mpv_command_async\0")?,
            mpv_set_property: load_sym(module, b"mpv_set_property\0")?,
            mpv_set_property_async: load_sym(module, b"mpv_set_property_async\0")?,
            mpv_set_property_string: load_sym(module, b"mpv_set_property_string\0")?,
            mpv_get_property: load_sym(module, b"mpv_get_property\0")?,
            mpv_get_property_string: load_sym(module, b"mpv_get_property_string\0")?,
            mpv_observe_property: load_sym(module, b"mpv_observe_property\0")?,
            mpv_wait_event: load_sym(module, b"mpv_wait_event\0")?,
            mpv_set_wakeup_callback: load_sym(module, b"mpv_set_wakeup_callback\0")?,
            mpv_free: load_sym(module, b"mpv_free\0")?,
            mpv_free_node_contents: load_sym(module, b"mpv_free_node_contents\0")?,
        })
    }
}

impl Drop for MpvApi {
    fn drop(&mut self) {
        if !self.module.is_invalid() {
            unsafe {
                let _ = FreeLibrary(self.module);
            }
        }
    }
}

unsafe fn load_sym<T>(module: HMODULE, name_nul: &'static [u8]) -> Result<T, LoadError> {
    debug_assert!(name_nul.ends_with(&[0]));
    debug_assert_eq!(
        std::mem::size_of::<T>(),
        std::mem::size_of::<unsafe extern "system" fn() -> isize>()
    );
    let proc = GetProcAddress(module, PCSTR(name_nul.as_ptr()));
    match proc {
        Some(fp) => Ok(std::mem::transmute_copy(&fp)),
        None => {
            let label = std::str::from_utf8(&name_nul[..name_nul.len() - 1]).unwrap_or("unknown");
            Err(LoadError::MissingSymbol(label.to_string()))
        }
    }
}

fn os_str_to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

pub fn candidate_dll_paths_next_to(exe_dir: &Path) -> Vec<PathBuf> {
    MPV_DLL_NAMES.iter().map(|n| exe_dir.join(n)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mpv_c_struct_layouts_match_x64_abi() {
        assert_eq!(std::mem::size_of::<mpv_node>(), 16);
        assert_eq!(std::mem::align_of::<mpv_node>(), 8);
        assert_eq!(std::mem::size_of::<mpv_node_list>(), 24);
        assert_eq!(std::mem::align_of::<mpv_node_list>(), 8);
        assert_eq!(std::mem::size_of::<mpv_event>(), 24);
        assert_eq!(std::mem::size_of::<mpv_event_property>(), 24);
    }

    #[test]
    fn missing_dll_returns_clean_not_found_error() {
        let bogus = vec![PathBuf::from(
            r"C:\__rvp_nonexistent_dir__\__definitely_missing_libmpv_2__.dll",
        )];
        let res = MpvApi::load_from_candidates(&bogus);
        assert!(matches!(res, Err(LoadError::NotFound)));
    }
}
