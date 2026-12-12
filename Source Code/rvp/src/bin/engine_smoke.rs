//! Engine smoke test: plays each file given on the command line into a HIDDEN window (never shown),
//! prints what the engine reports and saves a screenshot (with subtitles) per file.
//! usage: engine_smoke <out_dir> <file>...   (libmpv-2.dll next to the exe or on PATH)
#![allow(dead_code)]
use rust_video_player::core;
#[path = "../engine/mod.rs"]
mod engine;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use engine::{EngineEvent, MpvEngine};
use rust_video_player::{prepare_utf8_subtitle_file, discover_external_subtitles, SeekMode, Settings};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, w, l)
}

fn pump() {
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out = PathBuf::from(&args[1]);
    let files: Vec<PathBuf> = args[2..].iter().map(PathBuf::from).collect();
    let hwnd = unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: w!("rvp_smoke"), ..Default::default() };
        RegisterClassW(&wc);
        // WS_POPUP, never shown: decoding must still work.
        CreateWindowExW(Default::default(), w!("rvp_smoke"), w!("smoke"), WS_POPUP, 0, 0, 1280, 720, None, None, Some(hinst.into()), None).unwrap()
    };
    let settings = Settings::default();
    let t0 = Instant::now();
    let mut eng = match MpvEngine::new(hwnd.0 as isize, &settings, hwnd.0 as isize, 0x8001) {
        Ok(e) => e,
        Err(e) => { println!("ENGINE INIT FAILED: {}", e.user_message()); return; }
    };
    println!("engine init {} ms from {}", t0.elapsed().as_millis(), eng.loaded_dll_path());
    for (i, f) in files.iter().enumerate() {
        let t = Instant::now();
        if let Err(e) = eng.open_file(f, Some(3.0), false) { println!("{}: OPEN ERR {e}", f.display()); continue; }
        let (mut dur, mut loaded, mut pos, mut size, mut err) = (0.0, false, 0.0, None, None);
        let (mut na, mut ns) = (0usize, 0usize);
        let mut first_ms = None;
        let mut subs_added = false;
        while t.elapsed() < Duration::from_secs(6) {
            pump();
            for ev in eng.poll_events() {
                match ev {
                    EngineEvent::FileLoaded => { loaded = true; first_ms.get_or_insert(t.elapsed().as_millis()); }
                    EngineEvent::Duration(d) => dur = d,
                    EngineEvent::Position(p) => pos = p,
                    EngineEvent::VideoSize(s) => size = s,
                    EngineEvent::Tracks { audio, subtitles } => { na = audio.len(); ns = subtitles.len();
                        for s in &subtitles { if s.selected { println!("   sub selected: id {} '{}' lang {:?} ext {}", s.id, s.title, s.lang, s.external); } } }
                    EngineEvent::EndFile { error: Some(e), .. } => err = Some(e),
                    _ => {}
                }
            }
            if loaded && !subs_added {
                subs_added = true;
                for d in discover_external_subtitles(f) {
                    match prepare_utf8_subtitle_file(&d.path, &out.join("subcache")) {
                        Ok(p) => { let r = eng.add_external_subtitle(&p.load_path, &d.path, None, Some("fa"), true); println!("   ext sub {} enc {:?} -> {:?}", d.path.display(), p.encoding, r); }
                        Err(e) => println!("   ext sub prepare failed: {e}"),
                    }
                }
            }
            if loaded && pos > 4.5 { break; }
            std::thread::sleep(Duration::from_millis(15));
        }
        let shot = out.join(format!("shot{i}.png"));
        let r = eng.screenshot(&shot, false);
        println!("{}: loaded {} in {:?} ms, dur {:.1}, pos {:.2}, size {:?}, audio {}, subs {}, err {:?}, shot {:?}",
            f.file_name().unwrap().to_string_lossy(), loaded, first_ms, dur, pos, size.map(|s| (s.width, s.height)), na, ns, err, r.map(|_| shot.display().to_string()));
        eng.seek_abs(1.0, SeekMode::Exact);
    }
}
