//! Offscreen UI renderer: draws the real UI (src/ui) into a D3D11 WARP + Direct2D bitmap with fake
//! player states and saves PNGs (WIC) to `Source Code\design\shots\`. No window is ever opened.
//!
//! Usage: `ui_shot [filter]` renders the scenes whose name contains `filter` (all by default).

#![allow(dead_code)]

#[path = "../ui_api.rs"]
mod ui_api;

#[path = "../ui/mod.rs"]
mod ui;

use std::path::{Path, PathBuf};

use rust_video_player::core::keymap::Modifiers;
use rust_video_player::{AudioTrack, Command, Keymap, PlayerState, Settings, SubtitleTrack, VideoSize};
use windows::core::{Interface, HSTRING};
use windows::Win32::Foundation::{GENERIC_WRITE, HMODULE};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;

use ui::{Id, PlayerUi, R};
use ui_api::{MouseButton, PaintCx, PaintResult, RecentItem, Ui, UiData, UiEvent};

macro_rules! v2 {
    ($x:expr, $y:expr) => {{
        let mut e = D2D1_ELLIPSE::default();
        e.point.X = $x;
        e.point.Y = $y;
        e.point
    }};
}


type Res<T> = windows::core::Result<T>;

// ---------------------------------------------------------------- renderer

struct Renderer {
    dc: ID2D1DeviceContext,
    dw: IDWriteFactory,
    wic: IWICImagingFactory,
    target: Option<(u32, u32, ID2D1Bitmap1)>,
}

impl Renderer {
    fn new() -> Res<Self> {
        unsafe {
            let mut device: Option<ID3D11Device> = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )?;
            let device = device.unwrap();
            let dxgi: IDXGIDevice = device.cast()?;
            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d = factory.CreateDevice(&dxgi)?;
            let dc = d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            Ok(Renderer { dc, dw, wic, target: None })
        }
    }

    fn ensure_target(&mut self, w: u32, h: u32) -> Res<ID2D1Bitmap1> {
        if let Some((tw, th, b)) = &self.target {
            if *tw == w && *th == h {
                return Ok(b.clone());
            }
        }
        unsafe {
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let b = self.dc.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &props)?;
            self.target = Some((w, h, b.clone()));
            Ok(b)
        }
    }

    /// A fake film frame: warm sky over a dark landscape (tests glass over bright and dark areas).
    fn fake_video(&self, w: f32, h: f32) -> Res<()> {
        unsafe {
            let rt: &ID2D1RenderTarget = &self.dc;
            let stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: D2D1_COLOR_F { r: 0.96, g: 0.80, b: 0.55, a: 1.0 } },
                D2D1_GRADIENT_STOP { position: 0.45, color: D2D1_COLOR_F { r: 0.80, g: 0.45, b: 0.32, a: 1.0 } },
                D2D1_GRADIENT_STOP { position: 0.62, color: D2D1_COLOR_F { r: 0.22, g: 0.20, b: 0.26, a: 1.0 } },
                D2D1_GRADIENT_STOP { position: 1.0, color: D2D1_COLOR_F { r: 0.07, g: 0.09, b: 0.12, a: 1.0 } },
            ];
            let coll = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
            let b = rt.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: v2!(0.0, 0.0), endPoint: v2!(0.0, h) },
                None,
                &coll,
            )?;
            self.dc.FillRectangle(&D2D_RECT_F { left: 0.0, top: 0.0, right: w, bottom: h }, &b);
            let sun = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 1.0, g: 0.93, b: 0.78, a: 0.95 }, None)?;
            self.dc.FillEllipse(&D2D1_ELLIPSE { point: v2!(w * 0.68, h * 0.42), radiusX: h * 0.09, radiusY: h * 0.09 }, &sun);
            let hill = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.05, g: 0.06, b: 0.08, a: 1.0 }, None)?;
            self.dc.FillEllipse(&D2D1_ELLIPSE { point: v2!(w * 0.25, h * 1.05), radiusX: w * 0.5, radiusY: h * 0.42 }, &hill);
            self.dc.FillEllipse(&D2D1_ELLIPSE { point: v2!(w * 0.9, h * 1.1), radiusX: w * 0.45, radiusY: h * 0.36 }, &hill);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn render(&mut self, ui: &mut PlayerUi, world: &World, w: f32, h: f32, scale: f32, now: f64, video: bool, save: Option<(&Path, Option<R>)>) -> Res<PaintResult> {
        let (pw, ph) = ((w * scale).round() as u32, (h * scale).round() as u32);
        let target = self.ensure_target(pw, ph)?;
        let res;
        unsafe {
            self.dc.SetTarget(&target);
            self.dc.SetDpi(96.0 * scale, 96.0 * scale);
            self.dc.BeginDraw();
            self.dc.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }));
            if video && world.st.has_media() {
                self.fake_video(w, h)?;
            }
            let mut cx = PaintCx { d2d: &self.dc, dwrite: &self.dw, width: w, height: h, dpi: 96.0 * scale, data: world.data() };
            res = ui.paint(&mut cx, &world.st, now);
            self.dc.EndDraw(None, None)?;
        }
        if let Some((path, crop)) = save {
            let c = crop.map(|r| ((r.x * scale) as u32, (r.y * scale) as u32, (r.w * scale) as u32, (r.h * scale) as u32)).unwrap_or((0, 0, pw, ph));
            self.save_png(&target, pw, ph, c, path)?;
        }
        Ok(res)
    }

    fn save_png(&self, target: &ID2D1Bitmap1, w: u32, h: u32, crop: (u32, u32, u32, u32), path: &Path) -> Res<()> {
        unsafe {
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let cpu = self.dc.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &props)?;
            cpu.CopyFromBitmap(None, target, None)?;
            let map = cpu.Map(D2D1_MAP_OPTIONS_READ)?;
            let mut buf = vec![0u8; (w * h * 4) as usize];
            for y in 0..h as usize {
                let src = std::slice::from_raw_parts(map.bits.add(y * map.pitch as usize), (w * 4) as usize);
                buf[y * (w * 4) as usize..(y + 1) * (w * 4) as usize].copy_from_slice(src);
            }
            cpu.Unmap()?;
            for px in buf.chunks_exact_mut(4) {
                px[3] = 255;
            }
            let (cx, cy, cw, ch) = crop;
            let cw = cw.min(w - cx);
            let ch = ch.min(h - cy);
            let mut out = vec![0u8; (cw * ch * 4) as usize];
            for y in 0..ch as usize {
                let src = ((cy as usize + y) * w as usize + cx as usize) * 4;
                out[y * cw as usize * 4..(y + 1) * cw as usize * 4].copy_from_slice(&buf[src..src + cw as usize * 4]);
            }
            let (w, h, buf) = (cw, ch, out);
            let stream = self.wic.CreateStream()?;
            stream.InitializeFromFilename(&HSTRING::from(path.as_os_str()), GENERIC_WRITE.0)?;
            let enc = self.wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
            enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
            let mut frame: Option<IWICBitmapFrameEncode> = None;
            let mut bag = None;
            enc.CreateNewFrame(&mut frame, &mut bag)?;
            let frame = frame.unwrap();
            frame.Initialize(bag.as_ref())?;
            frame.SetSize(w, h)?;
            let mut fmt = GUID_WICPixelFormat32bppBGRA;
            frame.SetPixelFormat(&mut fmt)?;
            frame.WritePixels(h, w * 4, &buf)?;
            frame.Commit()?;
            enc.Commit()?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- fake world

struct World {
    st: PlayerState,
    settings: Settings,
    keymap: Keymap,
    recents: Vec<RecentItem>,
    next: Option<String>,
    prev: Option<String>,
    resumed_at: Option<f64>,
    serial: u64,
    engine_missing: bool,
    system_dark: bool,
    maximized: bool,
    reduced: bool,
    online: ui_api::OnlineSubs,
    playlist: Vec<String>,
    sub_text: [String; 2],
    update: ui_api::UpdateView,
}

impl World {
    fn new() -> World {
        World {
            st: PlayerState::default(),
            settings: Settings::default(),
            keymap: Keymap::default_keymap(),
            recents: Vec::new(),
            next: None,
            prev: None,
            resumed_at: None,
            serial: 0,
            engine_missing: false,
            system_dark: false,
            maximized: false,
            reduced: false,
            online: Default::default(),
            playlist: Vec::new(),
            update: Default::default(),
            sub_text: Default::default(),
        }
    }

    fn data(&self) -> UiData<'_> {
        UiData {
            settings: &self.settings,
            keymap: &self.keymap,
            recents: &self.recents,
            next_title: self.next.as_deref(),
            prev_title: self.prev.as_deref(),
            resumed_at: self.resumed_at,
            open_serial: self.serial,
            engine_missing: self.engine_missing,
            system_dark: self.system_dark,
            maximized: self.maximized,
            window_focused: true,
            reduced_motion: self.reduced,
            online: &self.online,
            playlist: &self.playlist,
            update: &self.update,
            sub_text: &self.sub_text,
        }
    }

    fn apply(&mut self, cmds: Vec<Command>) {
        for c in cmds {
            match c {
                Command::SetTheme { theme_id } => self.settings.theme_id = theme_id,
                Command::UpdateSettings { settings } => self.settings = settings,
                Command::SetVolume { volume } => self.st.volume = volume,
                Command::ToggleMute => self.st.muted = !self.st.muted,
                Command::SetMuted { muted } => self.st.muted = muted,
                Command::SetSpeed { speed } => self.st.speed = speed,
                Command::SetVideoTransform { zoom, scale_x, scale_y } => {
                    self.st.video_zoom = zoom;
                    self.st.video_scale_x = scale_x;
                    self.st.video_scale_y = scale_y;
                }
                Command::AdjustSpeed { delta } => self.st.speed = rust_video_player::clamp_speed(self.st.speed + delta),
                Command::TogglePause => self.st.paused = !self.st.paused,
                Command::SetPaused { paused } => self.st.paused = paused,
                Command::ToggleAlwaysOnTop => self.st.always_on_top = !self.st.always_on_top,
                Command::AdjustSubDelay { delta } => self.st.sub_delay = ((self.st.sub_delay + delta) * 10.0).round() / 10.0,
                Command::SeekRel { seconds, .. } => self.st.position = (self.st.position + seconds).clamp(0.0, self.st.duration),
                Command::SeekAbs { seconds, .. } => self.st.position = seconds,
                Command::PlaylistMove { from, to } => {
                    let t = self.playlist.remove(from);
                    self.playlist.insert(to, t);
                }
                _ => {}
            }
        }
    }

    fn playlist(&mut self) {
        self.playlist = ["Episode 1 - The Beginning", "Episode 2 - Nobody Knows", "قسمت سوم - راه طولانی", "Episode 4 - A very long title that does not fit in one line of the list", "Episode 5", "Episode 6", "Episode 7", "Episode 8", "Episode 9", "Episode 10", "Episode 11", "Episode 12"]
            .map(String::from)
            .to_vec();
        self.st.playlist_index = Some(1);
        self.st.playlist_count = self.playlist.len();
        self.st.has_next = true;
        self.st.has_prev = true;
    }

    fn hits(&mut self) {
        let h = |release: &str, lang: &str, match_kind: u8, provider: &str, downloads: Option<u32>| ui_api::HitView {
            key: format!("{provider}{release}{lang}"),
            release: release.into(),
            lang: lang.into(),
            match_kind,
            provider: provider.into(),
            hearing_impaired: match_kind == 2,
            downloads,
        };
        self.online.search = ui_api::SearchState::Done;
        self.online.hits = vec![
            h("Mountain.Road.2024.1080p.WEB.x264", "fa", 0, "SubDL", None),
            h("Mountain.Road.2024.1080p.BluRay.x265", "fa", 1, "Subf2m", None),
            h("Mountain.Road.2024.720p.WEB", "fa", 2, "SubDL", None),
            h("Mountain.Road.2024.480p.WEB", "fa", 2, "SubDL", None),
            h("Mountain.Road.2024.HDCAM", "fa", 2, "Subf2m", None),
            h("Mountain.Road.2024.1080p.WEB.x264", "en", 0, "SubDL", None),
            h("Mountain Road 2024", "en", 2, "SubDL", None),
        ];
        self.online.notes = vec!["Subf2m is busy, try again later.".into()];
    }

    fn movie(&mut self) {
        let st = &mut self.st;
        st.path = Some(r"D:\Videos\Mountain Road (2024)\Mountain Road.mkv".into());
        st.title = "Mountain Road".into();
        st.duration = 10140.0;
        st.position = 3725.0;
        st.paused = true;
        st.loading = false;
        st.volume = 80.0;
        st.speed = 1.0;
        st.theme = "frost".into();
        st.audio_tracks = vec![
            AudioTrack { id: 1, title: "".into(), lang: Some("eng".into()), codec: Some("eac3".into()), channels: Some(6), selected: true, external_path: None },
            AudioTrack { id: 2, title: "دوبله فارسی".into(), lang: Some("per".into()), codec: Some("aac".into()), channels: Some(2), selected: false, external_path: None },
        ];
        st.subtitle_tracks = vec![
            SubtitleTrack { id: 1, title: "".into(), lang: Some("fa".into()), external: true, external_path: Some(r"D:\Videos\Mountain Road (2024)\Mountain Road.fa.srt".into()), selected: true, selected_top: false, codec: None },
            SubtitleTrack { id: 2, title: "".into(), lang: Some("en".into()), external: false, external_path: None, selected: false, selected_top: false, codec: None },
            SubtitleTrack { id: 3, title: "Forced".into(), lang: Some("en".into()), external: false, external_path: None, selected: false, selected_top: false, codec: None },
            SubtitleTrack { id: 4, title: "زیرنویس تیم ترجمه".into(), lang: None, external: false, external_path: None, selected: false, selected_top: false, codec: None },
        ];
        st.video_size = Some(VideoSize { width: 1920, height: 800 });
        st.engine_ready = true;
        st.has_next = true;
        st.has_prev = true;
        st.playlist_index = Some(2);
        st.playlist_count = 8;
        self.next = Some("Mountain Road - Behind the Scenes".into());
        self.prev = Some("Desert Morning".into());
        self.serial += 1;
    }

    fn recents(&mut self) {
        let item = |title: &str, folder: &str, pos: f64, dur: f64| RecentItem {
            path: PathBuf::from(format!(r"D:\Videos\{}\{}.mkv", folder, title)),
            title: title.to_string(),
            folder: folder.to_string(),
            position: pos,
            duration: dur,
        };
        self.recents = vec![
            item("سفر به شمال - قسمت ۳", "سریال", 1300.0, 2700.0),
            item("Harbor at Night", "Movies", 5200.0, 9960.0),
            item("Lecture 07 - Graph Algorithms", "Courses", 600.0, 4800.0),
            item("Desert Morning", "Movies", 8100.0, 10800.0),
            item("کوچه‌های شهر - قسمت ۱۲", "سریال", 300.0, 3000.0),
            item("Life in the Reef E04", "Documentaries", 2900.0, 3300.0),
        ];
    }
}

// ---------------------------------------------------------------- simulation

struct Sim<'r> {
    r: &'r mut Renderer,
    ui: PlayerUi,
    w: World,
    now: f64,
    width: f32,
    height: f32,
    video: bool,
    wake: Option<f64>,
    scale: f32,
}

impl<'r> Sim<'r> {
    fn new(r: &'r mut Renderer, width: f32, height: f32) -> Self {
        Sim { r, ui: PlayerUi::new(), w: World::new(), now: 10.0, width, height, video: true, wake: None, scale: 1.0 }
    }

    fn ev(&mut self, e: UiEvent) {
        let cmds = self.ui.event(e, &self.w.st, &self.w.data(), self.now);
        self.w.apply(cmds);
    }

    fn paint(&mut self) -> PaintResult {
        let res = self.r.render(&mut self.ui, &self.w, self.width, self.height, self.scale, self.now, self.video, None).expect("paint");
        self.wake = res.wake_at;
        res
    }

    /// Advance time, delivering Ticks at the wake-up times on the way, and repaint.
    fn run(&mut self, secs: f64) {
        let end = self.now + secs;
        self.paint();
        loop {
            let next = match self.wake {
                Some(t) if t <= end => t,
                _ => break,
            };
            self.now = next.max(self.now + 0.001);
            self.ev(UiEvent::Tick);
            self.paint();
        }
        self.now = end;
        self.ev(UiEvent::StateChanged);
        self.paint();
    }

    fn shot(&mut self, name: &str) {
        self.shot_crop(name, None);
    }

    fn shot_crop(&mut self, name: &str, crop: Option<R>) {
        let path = out_dir().join(format!("{}.png", name));
        self.r
            .render(&mut self.ui, &self.w, self.width, self.height, self.scale, self.now, self.video, Some((&path, crop)))
            .expect("shot");
        println!("saved {}", path.display());
    }

    fn rect(&self, id: Id) -> R {
        self.ui.rect_of(id).unwrap_or_else(|| panic!("no rect for {:?}", id))
    }

    fn hover(&mut self, id: Id) {
        let r = self.rect(id);
        self.ev(UiEvent::MouseMove { x: r.cx(), y: r.cy() });
    }

    fn move_to(&mut self, x: f32, y: f32) {
        self.ev(UiEvent::MouseMove { x, y });
    }

    fn click(&mut self, id: Id) {
        let r = self.rect(id);
        self.click_at(r.cx(), r.cy());
    }

    fn click_at(&mut self, x: f32, y: f32) {
        self.ev(UiEvent::MouseMove { x, y });
        self.ev(UiEvent::MouseDown { x, y, button: MouseButton::Left, mods: Modifiers::NONE });
        self.ev(UiEvent::MouseUp { x, y, button: MouseButton::Left, mods: Modifiers::NONE });
    }

    fn key(&mut self, vk: u16, scan: u16, mods: Modifiers) {
        self.ev(UiEvent::Key { vk, scan, mods, repeat: false });
    }

    fn theme(&mut self, id: &str) {
        self.w.settings.theme_id = id.to_string();
    }
}

// ---------------------------------------------------------------- scenes

fn scenes() -> Vec<(&'static str, fn(&mut Renderer) -> ())> {
    vec![
        ("01_start_frost", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.w.recents();
            s.run(1.5);
            s.hover(Id::Recent(1));
            s.run(0.6);
            s.shot("01_start_frost");
        }),
        ("02_start_midnight_empty", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.theme("midnight");
            s.run(1.5);
            s.hover(Id::Orb);
            s.run(0.5);
            s.shot("02_start_midnight_empty");
        }),
        ("03_start_small_window", |r| {
            let mut s = Sim::new(r, 960.0, 540.0);
            s.theme("sage");
            s.w.recents();
            s.run(1.5);
            s.shot("03_start_960x540_sage");
        }),
        ("04_play_seek_hover", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.w.movie();
            s.run(1.0);
            let sr = s.rect(Id::Seek);
            s.move_to(sr.x + sr.w * 0.62, sr.cy());
            s.run(0.6);
            s.shot("04_play_seek_hover_frost");
        }),
        ("05_play_tooltip_volume", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.w.movie();
            s.run(1.0);
            s.hover(Id::VolIcon);
            s.run(0.9);
            s.shot("05_play_volume_tooltip_frost");
        }),
        ("06_popup_av", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.w.movie();
            s.w.st.sub_delay = 0.3;
            s.run(1.0);
            s.click(Id::AvBtn);
            s.run(0.6);
            s.move_to(0.0, 0.0);
            let rows: Vec<R> = (0..3).map(|i| s.ui.rect_of(Id::Row(ui::G_SUB, i)).unwrap_or_default()).collect();
            s.move_to(rows[2].cx(), rows[2].cy());
            s.run(0.4);
            s.shot("06_popup_audio_subs_frost");
        }),
        ("40_playlist", |r| {
            for (theme, w, h) in [("frost", 1280.0, 720.0), ("midnight", 960.0, 540.0)] {
                let mut s = Sim::new(r, w, h);
                s.theme(theme);
                s.w.movie();
                s.w.st.paused = false;
                s.w.playlist();
                s.run(1.0);
                s.click(Id::ListBtn);
                s.run(0.6);
                s.hover(Id::Row(ui::G_LIST, 3));
                s.run(0.3);
                s.shot(&format!("40_playlist_{}", theme));
                let a = s.rect(Id::Row(ui::G_LIST, 3));
                s.ev(UiEvent::MouseDown { x: a.cx(), y: a.cy(), button: MouseButton::Left, mods: Modifiers::NONE });
                for k in 1..10 {
                    s.move_to(a.cx(), a.cy() + 8.0 * k as f32);
                    s.run(0.03);
                }
                s.run(0.1);
                s.shot(&format!("40b_playlist_drag_{}", theme));
                s.ev(UiEvent::MouseUp { x: a.cx(), y: a.cy() + 72.0, button: MouseButton::Left, mods: Modifiers::NONE });
                s.run(0.4);
                s.shot(&format!("40c_playlist_dropped_{}", theme));
            }
        }),
        ("47_look", |r| {
            for (name, w, h, back, color, dist) in [("outline", 1280.0, 720.0, "", "#FFFFFF", 4.0), ("black", 1280.0, 720.0, "#000000", "#FFE45C", 4.0), ("small", 720.0, 405.0, "#14264F", "#FFFFFF", 8.0)] {
                let mut s = Sim::new(r, w, h);
                s.theme("midnight");
                s.w.movie();
                s.w.st.paused = false;
                s.w.settings.subtitle_back = back.into();
                s.w.settings.subtitle_color = color.into();
                s.w.settings.subtitle_distance = dist;
                s.w.sub_text = ["فقط می‌دونم فردا صبح که بیدار بشیم،\\Nبابانوئل اومده و رفته".into(), "All I know is, when we wake up tomorrow,\\N{\\i1}Santa{\\i0} will have been here.".into()];
                s.run(6.0);
                s.shot(&format!("47_look_{}", name));
                s.move_to(w * 0.5, h * 0.5);
                s.run(0.4);
                s.click(Id::Gear);
                s.run(0.6);
                for _ in 0..8 {
                    s.ev(UiEvent::Wheel { x: w - 100.0, y: h * 0.5, delta: -1.0, mods: Modifiers::NONE });
                    s.run(0.1);
                }
                s.run(0.5);
                s.shot(&format!("47b_look_settings_{}", name));
            }
        }),
        ("49_fit", |r| {
            for (theme, w, h) in [("frost", 1280.0, 720.0), ("midnight", 1280.0, 720.0), ("ember", 560.0, 400.0)] {
                let mut s = Sim::new(r, w, h);
                s.theme(theme);
                s.w.movie();
                s.run(1.0);
                if w > 600.0 {
                    s.click(Id::FitBtn);
                } else {
                    s.click(Id::MoreBtn);
                    s.run(0.4);
                    s.click(Id::Row(ui::G_MORE, 4));
                }
                s.run(0.5);
                if theme == "frost" {
                    // Default untouched state first.
                    s.shot("49_fit_frost_default");
                }
                s.click(Id::Row(ui::G_FIT, 1));
                s.run(0.4);
                assert_eq!(s.w.settings.video_fit, "fill");
                // Adjust Zoom to ~130% and Width to ~85% so we inspect bipolar fills + Reset pill.
                s.w.st.video_zoom = 1.30;
                s.w.st.video_scale_x = 0.85;
                s.ev(UiEvent::StateChanged);
                s.run(0.4);
                s.hover(Id::FitSlider(0));
                s.run(0.3);
                s.shot(&format!("49_fit_{}", theme));
                // Verify one-click Reset restores everything cleanly.
                s.click(Id::FitReset);
                s.run(0.3);
                assert_eq!(s.w.settings.video_fit, "fit");
                assert_eq!((s.w.st.video_zoom, s.w.st.video_scale_x, s.w.st.video_scale_y), (1.0, 1.0, 1.0));
            }
        }),
        // Wheel over the results, slider and colour clicks: checks, not only pictures.
        ("48_touch", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.w.movie();
            s.w.settings.preferred_sub_langs = vec!["fa".into(), "en".into()];
            s.run(1.0);
            s.click(Id::AvBtn);
            s.run(0.5);
            s.w.online.for_serial = s.w.serial;
            s.w.hits();
            s.click(Id::SubFind);
            s.run(0.6);
            let first = s.rect(Id::Row(ui::G_HIT, 0));
            assert!(s.ui.rect_of(Id::Row(ui::G_HIT, 4)).is_none());
            for _ in 0..4 {
                s.ev(UiEvent::Wheel { x: first.cx(), y: first.cy() + 40.0, delta: -1.0, mods: Modifiers::NONE });
                s.run(0.3);
            }
            assert!(s.ui.rect_of(Id::Row(ui::G_HIT, 4)).is_some(), "the wheel reaches the last result");
            s.shot("48_hits_scrolled");
            s.click(Id::AvBtn);
            s.run(0.4);
            s.click(Id::Gear);
            s.run(0.6);
            for _ in 0..12 {
                s.ev(UiEvent::Wheel { x: 1180.0, y: 360.0, delta: -1.0, mods: Modifiers::NONE });
                s.run(0.1);
            }
            s.run(0.4);
            s.click(Id::Swatch(0, 1));
            s.click(Id::Swatch(1, 1));
            s.run(0.5);
            assert_eq!((s.w.settings.subtitle_color.as_str(), s.w.settings.subtitle_back.as_str()), ("#FFE45C", "#000000"));
            for _ in 0..4 {
                s.ev(UiEvent::Wheel { x: 1180.0, y: 360.0, delta: -1.0, mods: Modifiers::NONE });
                s.run(0.1);
            }
            s.run(0.4);
            let t = s.rect(Id::Slider(1));
            s.ev(UiEvent::MouseDown { x: t.x + 12.0, y: t.cy(), button: MouseButton::Left, mods: Modifiers::NONE });
            s.move_to(t.cx(), t.cy() + 60.0);
            s.ev(UiEvent::MouseUp { x: t.cx(), y: t.cy() + 60.0, button: MouseButton::Left, mods: Modifiers::NONE });
            s.run(0.4);
            assert_eq!(s.w.settings.subtitle_distance, 10.0);
            s.move_to(300.0, 300.0);
            assert_eq!(s.w.settings.subtitle_distance, 10.0, "the drag has ended");
            s.shot("48b_example_after_a_change");
        }),
        ("46_folder", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.w.movie();
            s.w.playlist();
            s.run(1.0);
            s.click(Id::ListBtn);
            s.run(0.6);
            s.hover(Id::ListFolder);
            s.run(0.4);
            s.shot("46_playlist_folder");
        }),
        ("41_subs", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.w.movie();
            s.w.st.subtitle_tracks[1].selected_top = true;
            s.run(1.0);
            s.click(Id::AvBtn);
            s.run(0.6);
            s.shot("41_subs_bottom");
            s.click(Id::SlotSeg(1));
            s.run(0.5);
            s.shot("41b_subs_top");
            s.click(Id::SlotSeg(0));
            s.w.online.sync = ui_api::SyncState::Running { fraction: 0.42, matching: false };
            s.run(0.6);
            s.shot("41c_sync_running");
            s.w.online.sync = ui_api::SyncState::Done { summary: "Moved 2.4 s later, fixed 2 cuts".into(), can_undo: true };
            s.run(0.4);
            s.shot("41d_sync_done");
            s.w.online.sync = ui_api::SyncState::Failed("Could not match this subtitle to the audio.".into());
            s.run(0.4);
            s.shot("41e_sync_failed");
        }),
        ("42_online", |r| {
            for theme in ["frost", "ember"] {
                let mut s = Sim::new(r, 1280.0, 720.0);
                s.theme(theme);
                s.w.movie();
                s.w.settings.preferred_sub_langs = vec!["fa".into(), "en".into()];
                s.run(1.0);
                s.click(Id::AvBtn);
                s.run(0.5);
                s.w.online.search = ui_api::SearchState::Searching;
                s.w.online.pending = vec!["fa".into(), "en".into()];
                s.w.online.for_serial = s.w.serial;
                s.click(Id::SubFind);
                s.run(0.6);
                s.shot(&format!("42_online_searching_{}", theme));
                s.w.hits();
                s.w.online.pending = vec!["en".into()];
                s.w.online.downloading = Some(1);
                s.w.online.loaded = vec![0];
                s.run(0.6);
                s.hover(Id::Row(ui::G_HIT, 2));
                s.run(0.3);
                s.shot(&format!("42b_online_results_{}", theme));
                s.click(Id::SubLangs);
                s.run(0.6);
                s.shot(&format!("42c_online_languages_{}", theme));
            }
        }),
        ("43_suggest", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.w.movie();
            s.run(1.0);
            s.w.hits();
            s.w.online.for_serial = s.w.serial;
            s.w.online.suggestion = Some(0);
            s.run(0.6);
            s.hover(Id::SugAdd);
            s.run(0.3);
            s.shot("43_suggestion");
        }),
        ("44_drop", |r| {
            for (n, y) in [("top", 150.0), ("bottom", 600.0)] {
                let mut s = Sim::new(r, 1280.0, 720.0);
                s.w.movie();
                s.run(1.0);
                s.ev(UiEvent::DragEnter { x: 600.0, y, paths: vec![PathBuf::from("a.srt")] });
                s.run(0.5);
                s.shot(&format!("44_drop_{}", n));
            }
        }),
        ("45_update", |r| {
            for theme in ["frost", "midnight"] {
                let mut s = Sim::new(r, 1280.0, 720.0);
                s.theme(theme);
                s.w.update = ui_api::UpdateView {
                    phase: ui_api::UpdatePhase::Available,
                    version: "0.3.0".into(),
                    notes: vec!["Faster start".into(), "Two subtitles can be moved on their own, also with the keyboard".into()],
                    size: 612 * 1024,
                };
                s.w.movie();
                s.w.st.paused = false;
                s.run(1.0);
                assert!(s.ui.rect_of(Id::UpdGo).is_none(), "the card never opens by itself");
                s.hover(Id::UpdBtn);
                s.run(0.8);
                s.shot(&format!("45_update_button_{}", theme));
                s.click(Id::UpdBtn);
                s.run(0.6);
                s.shot(&format!("45_update_card_{}", theme));
                s.w.update.phase = ui_api::UpdatePhase::Downloading(0.6);
                s.run(0.6);
                s.run(0.6);
                s.shot(&format!("45b_update_down_{}", theme));
                s.w.update.phase = ui_api::UpdatePhase::Failed("No connection. Try again.".into());
                s.run(0.6);
                s.shot(&format!("45c_update_failed_{}", theme));
                s.w.update.phase = ui_api::UpdatePhase::Available;
                s.click(Id::Gear);
                s.run(0.6);
                for _ in 0..12 {
                    s.ev(UiEvent::Wheel { x: 1080.0, y: 400.0, delta: -3.0, mods: Modifiers::NONE });
                    s.run(0.05);
                }
                s.run(0.6);
                s.shot(&format!("45d_update_settings_{}", theme));
            }
        }),
        ("07_popup_speed", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.theme("midnight");
            s.w.movie();
            s.w.st.speed = 1.25;
            s.run(1.0);
            s.click(Id::SpeedBtn);
            s.run(0.6);
            s.shot("07_popup_speed_midnight");
        }),
        ("09_file_menu", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.theme("sage");
            s.w.movie();
            s.run(1.0);
            s.click(Id::TitleTab);
            s.run(0.6);
            s.shot("09_file_menu_sage");
        }),
        ("10_settings", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.w.movie();
            s.run(1.0);
            s.click(Id::Gear);
            s.run(0.8);
            s.hover(Id::Switch(1));
            s.run(0.3);
            s.shot("10_settings_frost");
            s.click(Id::Chip(4));
            s.run(0.15);
            s.shot("10b_settings_theme_crossfade");
            s.run(0.8);
            s.shot("10c_settings_midnight");
        }),
        ("11_shortcuts", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.theme("plum");
            s.w.movie();
            s.run(1.0);
            s.key(0x70, 0x3B, Modifiers::NONE);
            s.run(1.2);
            s.shot("11_shortcuts_plum");
        }),
        ("12_themes", |r| {
            for id in ["system", "frost", "sage", "blush", "midnight", "ember", "plum"] {
                let mut s = Sim::new(r, 1280.0, 720.0);
                s.theme(id);
                s.w.system_dark = true;
                s.w.movie();
                s.run(1.0);
                s.key(0x26, 0x48, Modifiers::NONE);
                s.key(0x26, 0x48, Modifiers::NONE);
                s.key(0x26, 0x48, Modifiers::NONE);
                s.key(0x26, 0x48, Modifiers::NONE);
                s.run(0.4);
                s.shot(&format!("12_theme_{}", id));
            }
        }),
        ("13_narrow", |r| {
            let mut s = Sim::new(r, 560.0, 315.0);
            s.w.movie();
            s.run(1.0);
            s.shot("13_narrow_560");
            s.click(Id::MoreBtn);
            s.run(0.6);
            s.shot("13b_narrow_560_more");
            s.click(Id::Row(ui::G_MORE, 2));
            s.run(0.6);
            s.shot("13c_narrow_560_more_speed_page");
        }),
        ("14_error_card", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.run(0.5);
            s.w.movie();
            s.w.st.duration = 0.0;
            s.w.st.video_size = None;
            s.w.st.error = Some("This format is not supported.".into());
            s.ev(UiEvent::StateChanged);
            s.run(1.0);
            s.shot("14_error_card");
        }),
        ("15_engine_missing", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.theme("blush");
            s.w.engine_missing = true;
            s.run(1.2);
            s.shot("15_engine_missing_blush");
        }),
        ("16_upnext", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.w.movie();
            s.w.st.position = s.w.st.duration;
            s.w.st.eof_reached = true;
            s.run(2.0);
            s.shot("16_up_next");
        }),
        ("17_replay", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.theme("midnight");
            s.w.movie();
            s.w.st.has_next = false;
            s.w.st.position = s.w.st.duration;
            s.w.st.eof_reached = true;
            s.run(1.0);
            s.hover(Id::Replay);
            s.run(0.4);
            s.shot("17_replay_midnight");
        }),
        ("18_resume", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.w.movie();
            s.w.st.paused = false;
            s.w.resumed_at = Some(1421.0);
            s.w.st.position = 1421.0;
            s.run(1.5);
            s.move_to(640.0, 400.0);
            s.run(0.5);
            s.shot("18_resume_pill_playing");
        }),
        ("19_drag", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.w.movie();
            s.run(1.0);
            s.ev(UiEvent::DragEnter { x: 600.0, y: 300.0, paths: vec![PathBuf::from(r"D:\x\movie.fa.srt")] });
            s.run(0.5);
            s.shot("19_drag_subtitle_over_video");
            let mut s2 = Sim::new(s.r, 1280.0, 720.0);
            s2.w.recents();
            s2.run(1.5);
            s2.ev(UiEvent::DragEnter { x: 600.0, y: 300.0, paths: vec![PathBuf::from(r"D:\x\movie.mkv")] });
            s2.run(0.6);
            s2.shot("19b_drag_video_start_screen");
        }),
        ("20_feedback", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.w.movie();
            s.w.st.paused = false;
            s.run(3.5);
            s.key(0x27, 0xE04D, Modifiers::NONE);
            s.key(0x27, 0xE04D, Modifiers::NONE);
            s.key(0x27, 0xE04D, Modifiers::NONE);
            s.key(0x00, 0x2D, Modifiers::NONE);
            s.run(0.25);
            s.shot("20_skip_and_status_pill");
        }),
        ("21_fullscreen", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.theme("midnight");
            s.w.movie();
            s.w.st.fullscreen = true;
            s.w.st.always_on_top = true;
            s.run(1.0);
            s.hover(Id::ListBtn);
            s.run(0.8);
            s.shot("21_fullscreen_midnight");
        }),
        ("22_loading", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.w.movie();
            s.run(1.0);
            s.w.st.loading = true;
            s.w.serial += 1;
            s.ev(UiEvent::StateChanged);
            s.run(0.6);
            s.shot("22_loading_next_file");
        }),
        ("24_zoom", |r| {
            // 2x DPI crops: Persian text, digits and small labels must not be clipped.
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.scale = 2.0;
            s.w.recents();
            s.run(1.5);
            s.shot_crop("24_zoom_recents_persian_2x", Some(R::new(380.0, 290.0, 520.0, 300.0)));
            let mut s = Sim::new(s.r, 1280.0, 720.0);
            s.scale = 2.0;
            s.theme("ember");
            s.w.movie();
            s.run(1.0);
            s.click(Id::AvBtn);
            s.run(0.6);
            let pr = s.ui.rect_of(Id::PopupBg).unwrap_or(R::new(600.0, 300.0, 560.0, 330.0));
            s.shot_crop("24_zoom_audio_subs_2x", Some(R::new(pr.x - 10.0, pr.y - 10.0, pr.w + 20.0, 720.0 - pr.y + 10.0)));
        }),
        ("23_pin_and_hover", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.theme("blush");
            s.w.movie();
            s.w.st.always_on_top = true;
            s.run(1.0);
            s.hover(Id::Close);
            s.run(0.6);
            s.shot("23_window_tab_close_hover_blush");
        }),
    ]
}

/// Where the pictures go: RVP_SHOTS, else a folder in target.
fn out_dir() -> PathBuf {
    std::env::var_os("RVP_SHOTS").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("target").join("shots"))
}

fn main() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    std::fs::create_dir_all(out_dir()).expect("shots folder");
    let filter = std::env::args().nth(1).unwrap_or_default();
    let mut r = Renderer::new().expect("D3D11 WARP + D2D");
    for (name, f) in scenes() {
        if filter.is_empty() || name.contains(&filter) {
            let t = std::time::Instant::now();
            f(&mut r);
            println!("{} done in {} ms", name, t.elapsed().as_millis());
        }
    }
}
