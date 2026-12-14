use std::env;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use rust_video_player::{
    REGISTERED_AUDIO_EXTENSIONS, REGISTERED_SUBTITLE_EXTENSIONS, REGISTERED_VIDEO_EXTENSIONS,
};
use windows::core::PCWSTR;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, KEY_WRITE, REG_OPTION_NON_VOLATILE,
    REG_SZ, RRF_RT_REG_DWORD,
};
use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};

pub const PROG_ID: &str = "RustVideoPlayer.Video";
pub const SUB_PROG_ID: &str = "RustVideoPlayer.Subtitle";
pub const MUSIC_PROG_ID: &str = "RustVideoPlayer.Music";
pub const APP_EXE_NAME: &str = "RustVideoPlayer.exe";
pub const APP_DISPLAY_NAME: &str = "RPlayer";
const CAPABILITIES_KEY: &str = r"Software\RPlayer\Capabilities";

/// Register video & subtitle ProgIDs, per-extension `OpenWithProgids`,
/// `Applications\RustVideoPlayer.exe\SupportedTypes`, and Default Apps Capabilities
/// under HKCU without changing the user's current default apps.
pub fn register() -> Result<(), String> {
    let exe = env::current_exe().map_err(|e| format!("Could not resolve exe path: {e}"))?;
    register_for_exe(&exe)
}

pub fn register_for_exe(exe_path: &Path) -> Result<(), String> {
    let exe_str = exe_path.to_string_lossy();
    let open_cmd = format!("\"{exe_str}\" \"%1\"");
    // Video files show the main app icon (resource ID 1 / index 0); subtitles use ID 2; music uses ID 3.
    let video_icon = format!("\"{exe_str}\",0");
    let sub_icon = format!("\"{exe_str}\",-2");
    let music_icon = format!("\"{exe_str}\",-3");

    // 1. HKCU\Software\Classes\RustVideoPlayer.Video
    let prog_root = format!(r"Software\Classes\{PROG_ID}");
    set_reg_sz(&prog_root, None, "RPlayer Media")?;
    set_reg_sz(&format!(r"{prog_root}\DefaultIcon"), None, &video_icon)?;
    set_reg_sz(
        &format!(r"{prog_root}\shell\open"),
        Some("FriendlyAppName"),
        APP_DISPLAY_NAME,
    )?;
    set_reg_sz(&format!(r"{prog_root}\shell\open\command"), None, &open_cmd)?;

    // 2. HKCU\Software\Classes\RustVideoPlayer.Subtitle
    let sub_root = format!(r"Software\Classes\{SUB_PROG_ID}");
    set_reg_sz(&sub_root, None, "RPlayer Subtitle")?;
    set_reg_sz(&format!(r"{sub_root}\DefaultIcon"), None, &sub_icon)?;
    set_reg_sz(
        &format!(r"{sub_root}\shell\open"),
        Some("FriendlyAppName"),
        APP_DISPLAY_NAME,
    )?;
    set_reg_sz(&format!(r"{sub_root}\shell\open\command"), None, &open_cmd)?;

    // 2b. HKCU\Software\Classes\RustVideoPlayer.Music
    let music_root = format!(r"Software\Classes\{MUSIC_PROG_ID}");
    set_reg_sz(&music_root, None, "RPlayer Music")?;
    set_reg_sz(&format!(r"{music_root}\DefaultIcon"), None, &music_icon)?;
    set_reg_sz(
        &format!(r"{music_root}\shell\open"),
        Some("FriendlyAppName"),
        APP_DISPLAY_NAME,
    )?;
    set_reg_sz(&format!(r"{music_root}\shell\open\command"), None, &open_cmd)?;

    // 3. Per-extension OpenWithProgids (never changes the user's default app).
    for ext in REGISTERED_VIDEO_EXTENSIONS {
        let key = format!(r"Software\Classes\{ext}\OpenWithProgids");
        set_reg_sz(&key, Some(PROG_ID), "")?;
    }
    for ext in REGISTERED_SUBTITLE_EXTENSIONS {
        let key = format!(r"Software\Classes\{ext}\OpenWithProgids");
        set_reg_sz(&key, Some(SUB_PROG_ID), "")?;
    }
    for ext in REGISTERED_AUDIO_EXTENSIONS {
        let key = format!(r"Software\Classes\{ext}\OpenWithProgids");
        set_reg_sz(&key, Some(MUSIC_PROG_ID), "")?;
    }

    // 4. HKCU\Software\Classes\Applications\RustVideoPlayer.exe
    let app_root = format!(r"Software\Classes\Applications\{APP_EXE_NAME}");
    set_reg_sz(&app_root, Some("FriendlyAppName"), APP_DISPLAY_NAME)?;
    set_reg_sz(&format!(r"{app_root}\DefaultIcon"), None, &video_icon)?;
    set_reg_sz(&format!(r"{app_root}\shell\open\command"), None, &open_cmd)?;

    let supported = format!(r"{app_root}\SupportedTypes");
    for ext in REGISTERED_VIDEO_EXTENSIONS
        .iter()
        .chain(REGISTERED_SUBTITLE_EXTENSIONS.iter())
        .chain(REGISTERED_AUDIO_EXTENSIONS.iter())
    {
        set_reg_sz(&supported, Some(ext), "")?;
    }

    // 5. Default Apps Capabilities so Windows Settings > Default apps lists video, music & subtitle types for RPlayer.
    set_reg_sz(CAPABILITIES_KEY, Some("ApplicationName"), APP_DISPLAY_NAME)?;
    set_reg_sz(
        CAPABILITIES_KEY,
        Some("ApplicationDescription"),
        "Light video and music player for Windows",
    )?;
    let assoc_key = format!(r"{CAPABILITIES_KEY}\FileAssociations");
    for ext in REGISTERED_VIDEO_EXTENSIONS {
        set_reg_sz(&assoc_key, Some(ext), PROG_ID)?;
    }
    for ext in REGISTERED_SUBTITLE_EXTENSIONS {
        set_reg_sz(&assoc_key, Some(ext), SUB_PROG_ID)?;
    }
    for ext in REGISTERED_AUDIO_EXTENSIONS {
        set_reg_sz(&assoc_key, Some(ext), MUSIC_PROG_ID)?;
    }
    set_reg_sz(
        r"Software\RegisteredApplications",
        Some(APP_DISPLAY_NAME),
        CAPABILITIES_KEY,
    )?;

    notify_shell();
    Ok(())
}

/// Remove HKCU Open-With registration entries created by `--register`.
pub fn unregister() -> Result<(), String> {
    let prog_root = format!(r"Software\Classes\{PROG_ID}");
    delete_tree_ignore_missing(&prog_root);

    let sub_root = format!(r"Software\Classes\{SUB_PROG_ID}");
    delete_tree_ignore_missing(&sub_root);

    let music_root = format!(r"Software\Classes\{MUSIC_PROG_ID}");
    delete_tree_ignore_missing(&music_root);

    let app_root = format!(r"Software\Classes\Applications\{APP_EXE_NAME}");
    delete_tree_ignore_missing(&app_root);

    for ext in REGISTERED_VIDEO_EXTENSIONS {
        let key = format!(r"Software\Classes\{ext}\OpenWithProgids");
        delete_value_ignore_missing(&key, PROG_ID);
    }
    for ext in REGISTERED_SUBTITLE_EXTENSIONS {
        let key = format!(r"Software\Classes\{ext}\OpenWithProgids");
        delete_value_ignore_missing(&key, SUB_PROG_ID);
    }
    for ext in REGISTERED_AUDIO_EXTENSIONS {
        let key = format!(r"Software\Classes\{ext}\OpenWithProgids");
        delete_value_ignore_missing(&key, MUSIC_PROG_ID);
    }

    delete_value_ignore_missing(r"Software\RegisteredApplications", APP_DISPLAY_NAME);
    delete_tree_ignore_missing(r"Software\RPlayer");

    notify_shell();
    Ok(())
}

/// Returns `true` when Windows Apps theme is Dark (`AppsUseLightTheme == 0`).
pub fn read_system_dark_mode() -> bool {
    let subkey = to_wide_null(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let value = to_wide_null("AppsUseLightTheme");
    let mut data: u32 = 0;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;

    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut size),
        )
    };
    // Windows' own default is the light theme when the value is missing.
    err.is_ok() && data == 0
}

fn set_reg_sz(subkey: &str, value_name: Option<&str>, data: &str) -> Result<(), String> {
    let subkey_w = to_wide_null(subkey);
    let mut hkey = HKEY::default();
    let err = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
    };
    if !err.is_ok() {
        return Err(format!("RegCreateKeyExW({subkey}) failed: {:?}", err));
    }

    let val_name_w = value_name.map(to_wide_null);
    let val_name_ptr = match &val_name_w {
        Some(v) => PCWSTR(v.as_ptr()),
        None => PCWSTR::null(),
    };
    let data_w = to_wide_null(data);
    let data_bytes = unsafe {
        std::slice::from_raw_parts(data_w.as_ptr() as *const u8, data_w.len() * 2)
    };

    let set_err = unsafe {
        RegSetValueExW(hkey, val_name_ptr, None, REG_SZ, Some(data_bytes))
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }

    if !set_err.is_ok() {
        return Err(format!("RegSetValueExW({subkey}) failed: {:?}", set_err));
    }
    Ok(())
}

fn delete_tree_ignore_missing(subkey: &str) {
    let subkey_w = to_wide_null(subkey);
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(subkey_w.as_ptr()));
    }
}

fn delete_value_ignore_missing(subkey: &str, value_name: &str) {
    let subkey_w = to_wide_null(subkey);
    let mut hkey = HKEY::default();
    let err = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            None,
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if err.is_ok() {
        let val_w = to_wide_null(value_name);
        unsafe {
            let _ = RegDeleteValueW(hkey, PCWSTR(val_w.as_ptr()));
            let _ = RegCloseKey(hkey);
        }
    }
}

fn notify_shell() {
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}
