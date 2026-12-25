#![windows_subsystem = "windows"]

pub use rust_video_player::core;

mod app;
mod engine;
mod engine_fetch;
mod instance;
mod music;
mod pipe;
mod registry;
mod smtc;
mod subs;
mod taskbar;
mod touchpad;
mod ui;
mod ui_api;
mod ui_host;
mod sigcheck;
mod update;

use std::env;
use std::path::PathBuf;
use std::process;

use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

fn make_ui() -> Box<dyn ui_api::Ui> {
    Box::new(ui::PlayerUi::new())
}

struct CliArgs {
    register: bool,
    unregister: bool,
    ensure_engine: bool,
    silent: bool,
    hidden: bool,
    after_update: bool,
    path: Option<PathBuf>,
}

fn parse_cli() -> CliArgs {
    let mut args = CliArgs {
        register: false,
        unregister: false,
        ensure_engine: false,
        silent: false,
        hidden: false,
        after_update: false,
        path: None,
    };

    for raw in env::args_os().skip(1) {
        if let Some(s) = raw.to_str() {
            match s {
                "--register" => {
                    args.register = true;
                    continue;
                }
                "--unregister" => {
                    args.unregister = true;
                    continue;
                }
                "--ensure-engine" => {
                    args.ensure_engine = true;
                    continue;
                }
                "--silent" => {
                    args.silent = true;
                    continue;
                }
                "--hidden" => {
                    args.hidden = true;
                    continue;
                }
                "--after-update" => {
                    args.after_update = true;
                    continue;
                }
                _ => {}
            }
        }
        if args.path.is_none() {
            args.path = Some(PathBuf::from(raw));
        }
    }
    args
}

fn main() {
    let cli = parse_cli();

    if cli.register {
        let code = if registry::register().is_ok() { 0 } else { 1 };
        process::exit(code);
    }
    if cli.unregister {
        let code = if registry::unregister().is_ok() { 0 } else { 1 };
        process::exit(code);
    }
    if cli.ensure_engine {
        process::exit(engine_fetch::run(cli.silent));
    }

    // Isolated test runs (`--hidden` or `RVP_PIPE`) bypass the rule of one window per kind.
    let isolated_test = cli.hidden || env::var_os(pipe::PIPE_ENV).is_some_and(|v| !v.is_empty());
    let music = cli.path.as_deref().is_some_and(core::paths::is_audio_path);
    if instance::join(isolated_test) {
        let path = cli.path.as_deref();
        if music && path.is_some_and(instance::film_takes_sound) {
            process::exit(0);
        }
        let mut mine = instance::claim(music);
        if !mine && cli.after_update {
            // Briefly wait if the old process is still tearing down right after an update.
            for _ in 0..40 {
                std::thread::sleep(std::time::Duration::from_millis(50));
                mine = instance::claim(music);
                if mine {
                    break;
                }
            }
        }
        if !mine {
            instance::hand_off(path, music);
            process::exit(0);
        }
    }

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    // Start loading libmpv-2.dll in parallel with window creation and D3D11/D2D UiHost init.
    let mpv_api_rx = {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let _ = std::thread::Builder::new()
            .name("rvp-mpv-dll".into())
            .spawn(move || {
                let _ = tx.send(engine::ffi::MpvApi::load_default());
            });
        rx
    };

    // OLE drag and drop is registered after the window shows.
    let exit_code = app::run(cli.path, music, cli.hidden, cli.after_update, make_ui(), mpv_api_rx);
    app::finish_disk_writes();
    process::exit(exit_code);
}
