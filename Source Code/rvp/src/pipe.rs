use std::collections::VecDeque;
use std::env;
use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;

use rust_video_player::core::keymap::Modifiers;
use rust_video_player::{PlayMode, SubSlot};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_CONNECTED, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Storage::FileSystem::{
    FlushFileBuffers, ReadFile, WriteFile, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, MAPVK_VK_TO_VSC, VK_BACK, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT,
    VK_NEXT, VK_OEM_4, VK_OEM_6, VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS, VK_PRIOR,
    VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub const PIPE_ENV: &str = "RVP_PIPE";

#[derive(Debug, Clone, PartialEq)]
pub enum PipeCommand {
    Open(PathBuf),
    Pause,
    Play,
    SeekAbs(f64),
    SeekRel(f64),
    State,
    Tracks,
    Sub(Option<i64>),
    SubTop(Option<i64>),
    SubAdd {
        slot: SubSlot,
        path: PathBuf,
    },
    Swap,
    SubDelay {
        slot: SubSlot,
        seconds: f64,
    },
    Audio(i64),
    AudioAdd(PathBuf),
    /// Index into `VIDEO_FITS`.
    Fit(usize),
    /// The lines the player draws now.
    SubText,
    Next,
    Prev,
    PlayMode(PlayMode),
    Close,
    PlMove {
        from: usize,
        to: usize,
    },
    PlSort,
    PlPlay(usize),
    PlList,
    Sync(SubSlot),
    SyncUndo(SubSlot),
    SyncCancel,
    SyncState,
    SubSearch,
    SubDl {
        index: usize,
        slot: SubSlot,
    },
    SubAccept,
    Vol(f64),
    Speed(f64),
    Fullscreen(Option<bool>),
    /// Test only: resize the (hidden) window to w x h pixels from inside the App borrow.
    Resize(i32, i32),
    /// `window`: the video window as it is, with bars and cuts; else the frame of the film.
    Shot { path: PathBuf, window: bool },
    UiShot(PathBuf),
    Key {
        vk: u16,
        scan: u16,
        mods: Modifiers,
    },
    Click {
        x: f32,
        y: f32,
    },
    MouseDown {
        x: f32,
        y: f32,
    },
    MouseUp {
        x: f32,
        y: f32,
    },
    Move {
        x: f32,
        y: f32,
    },
    Wheel {
        x: f32,
        y: f32,
        notches: f32,
    },
    Rect,
    UpdateCheck,
    UpdateInstall,
    UpdateState,
    Quit,
}

pub struct PipeRequest {
    pub cmd: PipeCommand,
    pub reply: SyncSender<String>,
}

pub struct PipeServer {
    queue: Arc<Mutex<VecDeque<PipeRequest>>>,
    shutdown: Arc<AtomicBool>,
}

impl PipeServer {
    /// Start the named-pipe test server if `RVP_PIPE` is set and non-empty.
    pub fn start_from_env(hwnd: HWND, notify_msg: u32) -> Option<Self> {
        let raw = env::var(PIPE_ENV).ok()?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let pipe_name = normalize_pipe_name(trimmed);
        Some(Self::start(pipe_name, hwnd, notify_msg))
    }

    pub fn start(pipe_name: String, hwnd: HWND, notify_msg: u32) -> Self {
        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let q_bg = Arc::clone(&queue);
        let s_bg = Arc::clone(&shutdown);
        let hwnd_raw = hwnd.0 as isize;

        let _ = thread::Builder::new()
            .name("rvp-pipe".into())
            .spawn(move || {
                pipe_thread_loop(&pipe_name, hwnd_raw, notify_msg, q_bg, s_bg);
            });

        Self { queue, shutdown }
    }

    pub fn drain_requests(&self) -> Vec<PipeRequest> {
        let mut guard = match self.queue.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.drain(..).collect()
    }

    pub fn stop(&self) {
        self.shutdown.store(true, Ordering::Release);
    }
}

impl Drop for PipeServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn normalize_pipe_name(raw: &str) -> String {
    if raw.starts_with(r"\\.\pipe\") {
        raw.to_string()
    } else {
        format!(r"\\.\pipe\{}", raw.trim_start_matches('\\'))
    }
}

trait IntoPipeHandle {
    fn into_pipe_handle(self) -> Option<HANDLE>;
}

impl IntoPipeHandle for HANDLE {
    fn into_pipe_handle(self) -> Option<HANDLE> {
        if self.is_invalid() {
            None
        } else {
            Some(self)
        }
    }
}

impl IntoPipeHandle for windows::core::Result<HANDLE> {
    fn into_pipe_handle(self) -> Option<HANDLE> {
        self.ok().filter(|h| !h.is_invalid())
    }
}

fn pipe_thread_loop(
    pipe_name: &str,
    hwnd_raw: isize,
    notify_msg: u32,
    queue: Arc<Mutex<VecDeque<PipeRequest>>>,
    shutdown: Arc<AtomicBool>,
) {
    let wide: Vec<u16> = OsStr::new(pipe_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    while !shutdown.load(Ordering::Acquire) {
        let Some(handle) = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide.as_ptr()),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                65536,
                65536,
                0,
                None,
            )
        }
        .into_pipe_handle() else {
            thread::sleep(std::time::Duration::from_millis(50));
            continue;
        };

        let connected = match unsafe { ConnectNamedPipe(handle, None) } {
            Ok(()) => true,
            Err(e) => e.code() == ERROR_PIPE_CONNECTED.to_hresult(),
        };

        if connected && !shutdown.load(Ordering::Acquire) {
            handle_client(handle, hwnd_raw, notify_msg, &queue, &shutdown);
        }

        unsafe {
            let _ = FlushFileBuffers(handle);
            let _ = DisconnectNamedPipe(handle);
            let _ = CloseHandle(handle);
        }
    }
}

fn handle_client(
    handle: HANDLE,
    hwnd_raw: isize,
    notify_msg: u32,
    queue: &Arc<Mutex<VecDeque<PipeRequest>>>,
    shutdown: &Arc<AtomicBool>,
) {
    let mut buf = Vec::<u8>::with_capacity(1024);
    let mut chunk = [0u8; 512];

    while !shutdown.load(Ordering::Acquire) {
        let mut bytes_read: u32 = 0;
        let res = unsafe { ReadFile(handle, Some(&mut chunk), Some(&mut bytes_read), None) };
        if res.is_err() || bytes_read == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..bytes_read as usize]);

        while let Some(nl_pos) = buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = buf.drain(..=nl_pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let response = match parse_pipe_line(trimmed) {
                Ok(cmd) => {
                    let is_quit = matches!(cmd, PipeCommand::Quit);
                    let (tx, rx) = mpsc::sync_channel::<String>(1);
                    {
                        let mut guard = match queue.lock() {
                            Ok(g) => g,
                            Err(poisoned) => poisoned.into_inner(),
                        };
                        guard.push_back(PipeRequest { cmd, reply: tx });
                    }
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(hwnd_raw as *mut c_void)),
                            notify_msg,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                    let reply = rx
                        .recv()
                        .unwrap_or_else(|_| r#"{"ok":false,"error":"app closed"}"#.to_string());
                    if is_quit {
                        shutdown.store(true, Ordering::Release);
                    }
                    reply
                }
                Err(msg) => serde_json::json!({ "ok": false, "error": msg }).to_string(),
            };

            let mut out = response.into_bytes();
            out.push(b'\n');
            if !write_all_pipe(handle, &out) {
                return;
            }
            if shutdown.load(Ordering::Acquire) {
                return;
            }
        }
    }
}

fn write_all_pipe(handle: HANDLE, mut data: &[u8]) -> bool {
    while !data.is_empty() {
        let mut written: u32 = 0;
        let res = unsafe { WriteFile(handle, Some(data), Some(&mut written), None) };
        if res.is_err() || written == 0 {
            return false;
        }
        data = &data[written as usize..];
    }
    let _ = unsafe { FlushFileBuffers(handle) };
    true
}

/// Parse one test-harness line into a `PipeCommand`.
pub fn parse_pipe_line(line: &str) -> Result<PipeCommand, String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err("empty command".into());
    }

    let (verb_raw, rest) = match trimmed.find(char::is_whitespace) {
        Some(idx) => (&trimmed[..idx], trimmed[idx..].trim()),
        None => (trimmed, ""),
    };
    let verb = verb_raw.to_ascii_lowercase();

    match verb.as_str() {
        "open" => {
            let p = strip_quotes(rest);
            if p.is_empty() {
                Err("open requires a file path".into())
            } else {
                Ok(PipeCommand::Open(PathBuf::from(p)))
            }
        }
        "pause" => Ok(PipeCommand::Pause),
        "play" => Ok(PipeCommand::Play),
        "seek" => {
            if rest.is_empty() {
                return Err("seek requires seconds".into());
            }
            let val: f64 = rest
                .parse()
                .map_err(|_| format!("invalid seek value: {rest}"))?;
            if rest.starts_with('+') || rest.starts_with('-') {
                Ok(PipeCommand::SeekRel(val))
            } else {
                Ok(PipeCommand::SeekAbs(val))
            }
        }
        "state" => Ok(PipeCommand::State),
        "tracks" => Ok(PipeCommand::Tracks),
        "sub" => {
            if rest.eq_ignore_ascii_case("off")
                || rest.eq_ignore_ascii_case("none")
                || rest.eq_ignore_ascii_case("no")
            {
                Ok(PipeCommand::Sub(None))
            } else {
                let id: i64 = rest
                    .parse()
                    .map_err(|_| format!("invalid subtitle track id: {rest}"))?;
                Ok(PipeCommand::Sub(Some(id)))
            }
        }
        "substop" => {
            if rest.eq_ignore_ascii_case("no")
                || rest.eq_ignore_ascii_case("off")
                || rest.eq_ignore_ascii_case("none")
            {
                Ok(PipeCommand::SubTop(None))
            } else {
                let id: i64 = rest
                    .parse()
                    .map_err(|_| format!("invalid top subtitle track id: {rest}"))?;
                Ok(PipeCommand::SubTop(Some(id)))
            }
        }
        "subadd" => {
            let (slot_str, path_rest) = match rest.find(char::is_whitespace) {
                Some(i) => (&rest[..i], rest[i..].trim()),
                None => return Err("subadd requires <bottom|top> <path>".into()),
            };
            let slot = parse_slot(slot_str)?;
            let p = strip_quotes(path_rest);
            if p.is_empty() {
                return Err("subadd requires a file path".into());
            }
            Ok(PipeCommand::SubAdd {
                slot,
                path: PathBuf::from(p),
            })
        }
        "swap" => Ok(PipeCommand::Swap),
        "subdelay" => {
            let mut it = rest.split_whitespace();
            let slot = parse_slot(it.next().ok_or("subdelay requires <bottom|top> <sec>")?)?;
            let sec: f64 = it
                .next()
                .ok_or("subdelay requires <bottom|top> <sec>")?
                .parse()
                .map_err(|_| format!("invalid delay value: {rest}"))?;
            Ok(PipeCommand::SubDelay { slot, seconds: sec })
        }
        "audioadd" => Ok(PipeCommand::AudioAdd(PathBuf::from(rest))),
        "fit" => rest.parse().map(PipeCommand::Fit).map_err(|_| "fit 0..3".to_string()),
        "subtext" => Ok(PipeCommand::SubText),
        "audio" => {
            let id: i64 = rest
                .parse()
                .map_err(|_| format!("invalid audio track id: {rest}"))?;
            Ok(PipeCommand::Audio(id))
        }
        "next" => Ok(PipeCommand::Next),
        "prev" => Ok(PipeCommand::Prev),
        "playmode" | "mode" => parse_play_mode(rest).map(PipeCommand::PlayMode),
        "close" => Ok(PipeCommand::Close),
        "plmove" => {
            let mut it = rest.split_whitespace();
            let from: usize = it
                .next()
                .ok_or("plmove requires <from> <to>")?
                .parse()
                .map_err(|_| "invalid plmove from")?;
            let to: usize = it
                .next()
                .ok_or("plmove requires <from> <to>")?
                .parse()
                .map_err(|_| "invalid plmove to")?;
            Ok(PipeCommand::PlMove { from, to })
        }
        "plsort" => Ok(PipeCommand::PlSort),
        "plplay" => {
            let idx: usize = rest
                .parse()
                .map_err(|_| format!("invalid playlist index: {rest}"))?;
            Ok(PipeCommand::PlPlay(idx))
        }
        "pllist" => Ok(PipeCommand::PlList),
        "sync" => Ok(PipeCommand::Sync(parse_slot(rest)?)),
        "syncundo" => Ok(PipeCommand::SyncUndo(parse_slot(rest)?)),
        "synccancel" => Ok(PipeCommand::SyncCancel),
        "syncstate" => Ok(PipeCommand::SyncState),
        "subsearch" => Ok(PipeCommand::SubSearch),
        "subdl" => {
            let mut it = rest.split_whitespace();
            let index: usize = it
                .next()
                .ok_or("subdl requires <index> <bottom|top>")?
                .parse()
                .map_err(|_| "invalid subdl index")?;
            let slot = parse_slot(it.next().ok_or("subdl requires <index> <bottom|top>")?)?;
            Ok(PipeCommand::SubDl { index, slot })
        }
        "subaccept" => Ok(PipeCommand::SubAccept),
        "vol" | "volume" => {
            let v: f64 = rest
                .parse()
                .map_err(|_| format!("invalid volume value: {rest}"))?;
            Ok(PipeCommand::Vol(v))
        }
        "speed" => {
            let s: f64 = rest
                .parse()
                .map_err(|_| format!("invalid speed value: {rest}"))?;
            Ok(PipeCommand::Speed(s))
        }
        "resize" => {
            let mut it = rest.split_whitespace().map(|v| v.parse::<i32>());
            match (it.next(), it.next()) {
                (Some(Ok(w)), Some(Ok(h))) if w > 0 && h > 0 => Ok(PipeCommand::Resize(w, h)),
                _ => Err(format!("invalid resize arguments: {rest}")),
            }
        }
        "fullscreen" => match rest.to_ascii_lowercase().as_str() {
            "" => Ok(PipeCommand::Fullscreen(None)),
            "on" | "true" | "1" => Ok(PipeCommand::Fullscreen(Some(true))),
            "off" | "false" | "0" => Ok(PipeCommand::Fullscreen(Some(false))),
            _ => Err(format!("invalid fullscreen argument: {rest}")),
        },
        "shot" | "winshot" => {
            let p = strip_quotes(rest);
            if p.is_empty() {
                Err("shot requires an output PNG path".into())
            } else {
                Ok(PipeCommand::Shot { path: PathBuf::from(p), window: verb == "winshot" })
            }
        }
        "uishot" => {
            let p = strip_quotes(rest);
            if p.is_empty() {
                Err("uishot requires an output PNG path".into())
            } else {
                Ok(PipeCommand::UiShot(PathBuf::from(p)))
            }
        }
        "key" => {
            let (vk, scan, mods) = parse_pipe_key(rest)?;
            Ok(PipeCommand::Key { vk, scan, mods })
        }
        "click" => {
            let mut it = rest.split_whitespace();
            let x: f32 = it
                .next()
                .ok_or("click requires <x> <y>")?
                .parse()
                .map_err(|_| "invalid click x")?;
            let y: f32 = it
                .next()
                .ok_or("click requires <x> <y>")?
                .parse()
                .map_err(|_| "invalid click y")?;
            Ok(PipeCommand::Click { x, y })
        }
        "mousedown" => {
            let mut it = rest.split_whitespace();
            let x: f32 = it
                .next()
                .ok_or("mousedown requires <x> <y>")?
                .parse()
                .map_err(|_| "invalid mousedown x")?;
            let y: f32 = it
                .next()
                .ok_or("mousedown requires <x> <y>")?
                .parse()
                .map_err(|_| "invalid mousedown y")?;
            Ok(PipeCommand::MouseDown { x, y })
        }
        "mouseup" => {
            let mut it = rest.split_whitespace();
            let x: f32 = it
                .next()
                .ok_or("mouseup requires <x> <y>")?
                .parse()
                .map_err(|_| "invalid mouseup x")?;
            let y: f32 = it
                .next()
                .ok_or("mouseup requires <x> <y>")?
                .parse()
                .map_err(|_| "invalid mouseup y")?;
            Ok(PipeCommand::MouseUp { x, y })
        }
        "move" => {
            let mut it = rest.split_whitespace();
            let x: f32 = it
                .next()
                .ok_or("move requires <x> <y>")?
                .parse()
                .map_err(|_| "invalid move x")?;
            let y: f32 = it
                .next()
                .ok_or("move requires <x> <y>")?
                .parse()
                .map_err(|_| "invalid move y")?;
            Ok(PipeCommand::Move { x, y })
        }
        "wheel" => {
            let mut it = rest.split_whitespace();
            let x: f32 = it
                .next()
                .ok_or("wheel requires <x> <y> <notches>")?
                .parse()
                .map_err(|_| "invalid wheel x")?;
            let y: f32 = it
                .next()
                .ok_or("wheel requires <x> <y> <notches>")?
                .parse()
                .map_err(|_| "invalid wheel y")?;
            let notches: f32 = it
                .next()
                .ok_or("wheel requires <x> <y> <notches>")?
                .parse()
                .map_err(|_| "invalid wheel notches")?;
            Ok(PipeCommand::Wheel { x, y, notches })
        }
        "rect" => Ok(PipeCommand::Rect),
        "updatecheck" => Ok(PipeCommand::UpdateCheck),
        "updateinstall" => Ok(PipeCommand::UpdateInstall),
        "updatestate" => Ok(PipeCommand::UpdateState),
        "quit" | "exit" => Ok(PipeCommand::Quit),
        _ => Err(format!("unknown command: {verb}")),
    }
}

/// Convert a textual key spec (e.g. `"space"`, `"shift+left"`, `"ctrl+o"`, `"."`) into
/// Win32 virtual key, hardware scan code, and `Modifiers`.
pub fn parse_pipe_key(spec: &str) -> Result<(u16, u16, Modifiers), String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err("key requires a key name".into());
    }

    let mut mods = Modifiers::NONE;
    // Allow literal "+" key while still splitting modifier prefixes like "ctrl+o".
    let parts: Vec<&str> = if trimmed == "+" {
        vec!["+"]
    } else {
        trimmed.split('+').collect()
    };

    for m in &parts[..parts.len() - 1] {
        match m.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods.ctrl = true,
            "shift" => mods.shift = true,
            "alt" => mods.alt = true,
            other => return Err(format!("unknown modifier: {other}")),
        }
    }

    let key_part = parts[parts.len() - 1].trim().to_ascii_lowercase();
    let vk: u16 = match key_part.as_str() {
        "space" => VK_SPACE.0,
        "enter" | "return" => VK_RETURN.0,
        "esc" | "escape" => VK_ESCAPE.0,
        "backspace" | "back" => VK_BACK.0,
        "tab" => VK_TAB.0,
        "left" | "arrowleft" => VK_LEFT.0,
        "right" | "arrowright" => VK_RIGHT.0,
        "up" | "arrowup" => VK_UP.0,
        "down" | "arrowdown" => VK_DOWN.0,
        "pageup" | "pgup" | "prior" => VK_PRIOR.0,
        "pagedown" | "pgdn" | "next" => VK_NEXT.0,
        "home" => VK_HOME.0,
        "end" => VK_END.0,
        "[" | "bracketleft" | "lbracket" => VK_OEM_4.0,
        "]" | "bracketright" | "rbracket" => VK_OEM_6.0,
        "," | "comma" => VK_OEM_COMMA.0,
        "." | "period" | "dot" => VK_OEM_PERIOD.0,
        "-" | "minus" => VK_OEM_MINUS.0,
        "=" | "+" | "equal" | "plus" => VK_OEM_PLUS.0,
        s if s.len() == 1 => {
            let b = s.as_bytes()[0];
            if b.is_ascii_alphabetic() {
                b.to_ascii_uppercase() as u16
            } else if b.is_ascii_digit() {
                b as u16
            } else {
                return Err(format!("unknown key: {key_part}"));
            }
        }
        s if s.starts_with('f') && s.len() <= 3 => {
            let num: u16 = s[1..]
                .parse()
                .map_err(|_| format!("unknown key: {key_part}"))?;
            if (1..=12).contains(&num) {
                0x6F + num
            } else {
                return Err(format!("unknown key: {key_part}"));
            }
        }
        _ => return Err(format!("unknown key: {key_part}")),
    };

    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
    Ok((vk, scan, mods))
}

fn parse_play_mode(s: &str) -> Result<PlayMode, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "repeat_all" | "repeatall" | "all" => Ok(PlayMode::RepeatAll),
        "repeat_one" | "repeatone" | "one" => Ok(PlayMode::RepeatOne),
        "shuffle" => Ok(PlayMode::Shuffle),
        _ => Err(format!(
            "invalid play mode (expected repeat_all, repeat_one, or shuffle): {s}"
        )),
    }
}

fn parse_slot(s: &str) -> Result<SubSlot, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "bottom" | "bot" | "primary" => Ok(SubSlot::Bottom),
        "top" | "secondary" => Ok(SubSlot::Top),
        _ => Err(format!("invalid slot (expected bottom or top): {s}")),
    }
}

fn strip_quotes(s: &str) -> &str {
    let t = s.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        &t[1..t.len() - 1]
    } else {
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pipe_commands() {
        assert_eq!(
            parse_pipe_line(r#"open "C:\My Videos\clip 1.mkv""#).unwrap(),
            PipeCommand::Open(PathBuf::from(r"C:\My Videos\clip 1.mkv"))
        );
        assert_eq!(parse_pipe_line("seek 42.5").unwrap(), PipeCommand::SeekAbs(42.5));
        assert_eq!(parse_pipe_line("seek -5").unwrap(), PipeCommand::SeekRel(-5.0));
        assert_eq!(parse_pipe_line("sub off").unwrap(), PipeCommand::Sub(None));
        assert_eq!(parse_pipe_line("sub 2").unwrap(), PipeCommand::Sub(Some(2)));
        assert_eq!(parse_pipe_line("audio 1").unwrap(), PipeCommand::Audio(1));
        assert_eq!(parse_pipe_line("vol 125").unwrap(), PipeCommand::Vol(125.0));
        assert_eq!(
            parse_pipe_line("click 120.5 340").unwrap(),
            PipeCommand::Click { x: 120.5, y: 340.0 }
        );
        assert_eq!(
            parse_pipe_line("move 50 60").unwrap(),
            PipeCommand::Move { x: 50.0, y: 60.0 }
        );
        assert_eq!(
            parse_pipe_line("wheel 200 100 -1").unwrap(),
            PipeCommand::Wheel {
                x: 200.0,
                y: 100.0,
                notches: -1.0
            }
        );
        assert_eq!(
            parse_pipe_line(r#"uishot C:\tmp\ui.png"#).unwrap(),
            PipeCommand::UiShot(PathBuf::from(r"C:\tmp\ui.png"))
        );

        let (vk, _scan, mods) = parse_pipe_key("ctrl+o").unwrap();
        assert_eq!(vk, b'O' as u16);
        assert!(mods.ctrl && !mods.shift && !mods.alt);

        assert_eq!(parse_pipe_line("substop 2").unwrap(), PipeCommand::SubTop(Some(2)));
        assert_eq!(parse_pipe_line("substop no").unwrap(), PipeCommand::SubTop(None));
        assert_eq!(
            parse_pipe_line(r#"subadd top "C:\subs\my sub.srt""#).unwrap(),
            PipeCommand::SubAdd {
                slot: SubSlot::Top,
                path: PathBuf::from(r"C:\subs\my sub.srt"),
            }
        );
        assert_eq!(parse_pipe_line("swap").unwrap(), PipeCommand::Swap);
        assert_eq!(
            parse_pipe_line("plmove 3 1").unwrap(),
            PipeCommand::PlMove { from: 3, to: 1 }
        );
        assert_eq!(parse_pipe_line("plsort").unwrap(), PipeCommand::PlSort);
        assert_eq!(parse_pipe_line("plplay 2").unwrap(), PipeCommand::PlPlay(2));
        assert_eq!(parse_pipe_line("pllist").unwrap(), PipeCommand::PlList);
        assert_eq!(
            parse_pipe_line("sync bottom").unwrap(),
            PipeCommand::Sync(SubSlot::Bottom)
        );
        assert_eq!(
            parse_pipe_line("syncundo top").unwrap(),
            PipeCommand::SyncUndo(SubSlot::Top)
        );
        assert_eq!(parse_pipe_line("syncstate").unwrap(), PipeCommand::SyncState);
        assert_eq!(parse_pipe_line("subsearch").unwrap(), PipeCommand::SubSearch);
        assert_eq!(
            parse_pipe_line("subdl 0 top").unwrap(),
            PipeCommand::SubDl {
                index: 0,
                slot: SubSlot::Top,
            }
        );
    }
}
