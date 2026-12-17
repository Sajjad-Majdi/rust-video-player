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
use std::sync::Arc;

use rust_video_player::core::keymap::Modifiers;
use rust_video_player::{AudioTrack, Command, CoverArt, Keymap, PlayerState, Settings, Spectrum, SubtitleTrack, TrackInfo, VideoSize, BANDS};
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
                // RVP_GPU=1: the real graphics card, to see what a frame costs.
                if std::env::var_os("RVP_GPU").is_some() { D3D_DRIVER_TYPE_HARDWARE } else { D3D_DRIVER_TYPE_WARP },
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
    music: ui_api::MusicView,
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
            music: Default::default(),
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
            music: &self.music,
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
                Command::SetPlayMode { mode } => self.st.play_mode = mode,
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
        self.st.playlist_moved = true;
        self.st.has_next = true;
        self.st.has_prev = true;
    }

    /// Song `i` of the fake album; `done` false = only opened, nothing is read yet.
    fn song(&mut self, i: usize, done: bool) {
        self.serial += 1;
        let st = &mut self.st;
        st.music = true;
        st.path = Some(format!(r"D:\Music\Night Drive\{}.mp3", SONGS[i].0));
        st.title = SONGS[i].0.into();
        (st.duration, st.position) = (SONGS[i].3, 0.0);
        (st.paused, st.loading, st.volume, st.engine_ready) = (false, false, 80.0, true);
        (st.has_next, st.has_prev) = (true, true);
        (st.playlist_index, st.playlist_count) = (Some(i), SONGS.len());
        st.video_size = None;
        st.subtitle_tracks.clear();
        st.audio_tracks.clear();
        self.playlist = SONGS.iter().map(|s| s.0.to_string()).collect();
        let n = SONGS.len();
        self.next = Some(SONGS[(i + 1) % n].0.into());
        self.prev = Some(SONGS[(i + n - 1) % n].0.into());
        self.sub_text = Default::default();
        if done {
            self.read(i);
        }
    }

    /// What the host finds out a moment later.
    fn read(&mut self, i: usize) {
        self.music = ui_api::MusicView {
            serial: self.serial,
            track: info(i),
            cover: cover(i).map(Arc::new),
            cover_done: true,
            spectrum: Some(Arc::new(beat(i, 40.0))),
            tracks: (0..SONGS.len()).map(info).collect(),
        };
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

// ---------------------------------------------------------------- fake songs

/// File name, artist, album, length. The title is the file name without its number.
const SONGS: [(&str, &str, &str, f64); 9] = [
    ("01 - Harbor Lights", "Nova Lane", "Night Drive", 222.0),
    ("02 - Paper Moons", "Nova Lane", "Night Drive", 197.0),
    ("03 - باران تویی", "گروه چارتار", "باران تویی", 251.0),
    ("04 - Slow Water", "", "", 305.0),
    ("05 - A Very Long Title of a Song That Does Not Want to End, Recorded Live in the Old Town Hall with the Whole Orchestra (Remastered)", "The Society of Remarkably Long Band Names", "Evenings, Volume Two", 611.0),
    ("06 - شب‌های روشن", "", "", 188.0),
    ("07 - Grey Morning", "Ida Holm", "Plain", 240.0),
    ("08 - Podcast 112 - The Deep Sea", "Field Notes", "", 4365.0),
    ("09 - Video Single", "Ida Holm", "Singles", 201.0),
];

fn info(i: usize) -> TrackInfo {
    let s = SONGS[i];
    TrackInfo { title: s.0[5..].into(), artist: s.1.into(), album: s.2.into(), duration: Some(s.3) }
}

/// Covers painted here: two in colour, a grey one and a wide one. The others have none.
fn cover(i: usize) -> Option<CoverArt> {
    let (w, h, colors) = match i {
        0 => (600u32, 600u32, [0xE4572E, 0x2E294E, 0xFFC914]),
        1 => (600, 600, [0x1B998B, 0x0B3954, 0xC8E9A0]),
        2 => (600, 600, [0x7B2D8B, 0xE0559A, 0x2B1B54]),
        6 => (600, 600, [0x8A8A8A, 0x3C3C3C, 0xD6D6D6]),
        8 => (720, 405, [0x2F6690, 0x81C3D7, 0xD9A05B]),
        _ => return None,
    };
    let rgb = |c: u32| [(c & 255) as f32, (c >> 8 & 255) as f32, (c >> 16 & 255) as f32];
    let [a, b, d] = colors.map(rgb);
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
            let mix = |p: [f32; 3], q: [f32; 3], t: f32| [0, 1, 2].map(|k| p[k] + (q[k] - p[k]) * t.clamp(0.0, 1.0));
            let mut c = mix(b, a, 1.2 - v * 1.3 + 0.12 * (u * 9.0).sin());
            let r = ((u - 0.62).powi(2) * (w as f32 / h as f32).powi(2) + (v - 0.38).powi(2)).sqrt();
            c = mix(c, d, ((0.2 - r) * 400.0).clamp(0.0, 1.0));
            let hill = 0.72 + 0.08 * (u * 7.0 + i as f32).sin();
            c = mix(c, mix(b, [0.0; 3], 0.35), ((v - hill) * 500.0).clamp(0.0, 1.0));
            // A little sleeve print.
            if (0.84..0.87).contains(&v) && (0.08..0.46).contains(&u) || (0.90..0.915).contains(&v) && (0.08..0.30).contains(&u) {
                c = mix(c, [245.0, 250.0, 255.0], 0.9);
            }
            bgra.extend_from_slice(&[c[0] as u8, c[1] as u8, c[2] as u8, 255]);
        }
    }
    Some(CoverArt { id: 100 + i as u64, width: w, height: h, bgra, colors })
}

/// Drums, bass and a tune from a formula, 30 frames a second.
fn beat(i: usize, secs: f64) -> Spectrum {
    let sp = Spectrum::default();
    let mut all = Vec::new();
    for f in 0..(secs * 30.0) as usize {
        let t = f as f32 / 30.0;
        let p = (t * 2.0 + i as f32 * 0.1).fract() * 0.5;
        let (kick, snare) = ((-p * 9.0).exp(), if (t as i32) % 2 == 0 { 0.0 } else { (-p * 12.0).exp() });
        let hat = (-((t * 4.0).fract() * 0.25) * 18.0).exp();
        let tune = 16.0 + 7.0 * (t * 1.7).sin() + 4.0 * (t * 4.1).sin();
        for b in 0..BANDS {
            let b = b as f32;
            let low = (-(b / 5.0).powi(2)).exp() * (0.45 + 0.55 * kick);
            let mid = (-((b - tune) / 5.0).powi(2)).exp() * 0.62 + (-((b - tune * 1.6) / 4.0).powi(2)).exp() * 0.42;
            let noise = 0.07 * ((b * 12.9 + f as f32 * 78.2).sin() * 43758.5).fract().abs();
            let high = (b / 47.0).powi(2) * 0.42 * hat + (-((b - 22.0) / 11.0).powi(2)).exp() * 0.40 * snare;
            all.push(((low + mid + high + noise + 0.10).min(1.0) * 255.0) as u8);
        }
    }
    sp.push(&all);
    sp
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
        let mut res = self.paint();
        loop {
            // Like the host: every frame while something moves, else at the time that was asked for.
            let frame = if res.animating { self.now + 1.0 / 60.0 } else { f64::INFINITY };
            let next = frame.min(self.wake.unwrap_or(f64::INFINITY));
            if next > end {
                break;
            }
            self.go(next.max(self.now + 0.001));
            self.ev(UiEvent::Tick);
            res = self.paint();
        }
        self.go(end);
        self.ev(UiEvent::StateChanged);
        self.paint();
    }

    /// Time passes, and the song with it.
    fn go(&mut self, to: f64) {
        if self.w.st.music && self.w.st.is_playing() {
            self.w.st.position += (to - self.now) * self.w.st.speed;
        }
        self.now = to;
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
        ("60_music", |r| {
            for (name, theme, song, w, h) in [
                ("midnight", "midnight", 0, 1280.0, 720.0),
                ("frost", "frost", 0, 1280.0, 720.0),
                ("frost_none", "frost", 3, 1280.0, 720.0),
                ("ember_none", "ember", 5, 1280.0, 720.0),
                ("plum_fa", "plum", 2, 960.0, 540.0),
                ("sage_long", "sage", 4, 960.0, 540.0),
                ("small", "midnight", 1, 480.0, 270.0),
                ("small_light", "blush", 4, 480.0, 270.0),
                ("tall", "midnight", 2, 560.0, 900.0),
                ("wide", "frost", 1, 1280.0, 360.0),
                ("grey", "blush", 6, 1280.0, 720.0),
                ("video", "midnight", 8, 1280.0, 720.0),
            ] {
                let mut s = Sim::new(r, w, h);
                s.theme(theme);
                s.w.song(song, true);
                s.run(4.63);
                s.shot(&format!("60_music_{}", name));
            }
        }),
        // Two changes of the song, frame by frame: next, then back.
        ("63_change", |r| {
            let mut s = Sim::new(r, 960.0, 540.0);
            s.theme("midnight");
            s.w.song(0, true);
            s.run(3.0);
            for (dir, i) in [("next", 1), ("prev", 0)] {
                s.w.song(i, false);
                s.ev(UiEvent::StateChanged);
                for k in 0..9 {
                    if k == 1 {
                        s.w.read(i);
                        s.ev(UiEvent::StateChanged);
                    }
                    s.run(0.06);
                    s.shot(&format!("63_change_{dir}_{k}"));
                }
                s.run(2.0);
            }
        }),
        // Start screen to a song, song to a film and back, frame by frame.
        ("68_enter", |r| {
            let mut s = Sim::new(r, 960.0, 540.0);
            s.w.recents();
            s.w.recents[1].path = PathBuf::from("Podcast 112.mp3");
            s.run(1.5);
            s.shot("68_enter_start_0");
            let strip = |s: &mut Sim, name: &str| {
                s.ev(UiEvent::StateChanged);
                for k in 1..9 {
                    s.run(0.05);
                    s.shot(&format!("68_enter_{name}_{k}"));
                }
                s.run(1.5);
                s.shot(&format!("68_enter_{name}_9"));
            };
            s.w.song(2, true);
            strip(&mut s, "start");
            s.w.st.music = false;
            s.w.movie();
            s.w.st.paused = false;
            strip(&mut s, "film");
            s.w.song(0, true);
            strip(&mut s, "song");
        }),
        ("64_list", |r| {
            for (theme, w, h, song) in [("frost", 1280.0, 720.0, 2), ("midnight", 960.0, 540.0, 0), ("ember", 720.0, 480.0, 7)] {
                let mut s = Sim::new(r, w, h);
                s.theme(theme);
                s.w.song(song, true);
                s.run(2.0);
                s.click(Id::ListBtn);
                s.run(0.12);
                s.shot(&format!("64_list_{theme}_opening"));
                s.run(0.8);
                s.hover(Id::Row(ui::G_LIST, if song == 7 { 6 } else { 1 }));
                s.run(0.3);
                s.shot(&format!("64_list_{theme}"));
                if w < 800.0 {
                    s.click(Id::MoreBtn);
                    s.run(0.5);
                    s.click(Id::Row(ui::G_MORE, 5));
                    assert_eq!(s.w.st.play_mode, rust_video_player::PlayMode::RepeatOne);
                    s.run(0.5);
                    s.shot(&format!("64_list_{theme}_more"));
                }
            }
        }),
        ("65_lyrics", |r| {
            for (theme, w, h, song, line) in [("midnight", 1280.0, 720.0, 0, "And every light along the harbor knows your name"), ("blush", 1280.0, 720.0, 2, "باران تویی، به خاک من بزن"), ("frost", 480.0, 270.0, 1, "And every light along the harbor knows your name"), ("plum", 560.0, 900.0, 2, "باران تویی، به خاک من بزن")] {
                let mut s = Sim::new(r, w, h);
                s.theme(theme);
                s.w.song(song, true);
                s.w.st.subtitle_tracks = vec![SubtitleTrack { id: 1, title: "".into(), lang: None, external: true, external_path: Some("a.lrc".into()), selected: true, selected_top: false, codec: None }];
                s.w.sub_text[0] = "The first line of the song".into();
                s.run(3.0);
                s.w.sub_text[0] = line.into();
                s.ev(UiEvent::StateChanged);
                s.run(0.1);
                s.shot(&format!("65_lyrics_{theme}_changing"));
                s.run(0.6);
                s.shot(&format!("65_lyrics_{theme}"));
            }
        }),
        ("66_full", |r| {
            let mut s = Sim::new(r, 1920.0, 1080.0);
            s.theme("midnight");
            s.w.song(1, true);
            s.w.st.fullscreen = true;
            s.run(1.5);
            s.shot("66_full_bar");
            s.run(5.1);
            s.shot("66_full_idle");
        }),
        // Late news: first only the file name, then the tags and the cover; then pause and the play modes.
        ("67_states", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.theme("frost");
            s.run(0.5);
            s.w.song(0, false);
            s.ev(UiEvent::StateChanged);
            s.run(0.25);
            s.shot("67_states_0_opening");
            s.run(0.75);
            s.shot("67_states_1_nothing_read");
            s.w.read(0);
            s.ev(UiEvent::StateChanged);
            s.run(0.18);
            s.shot("67_states_2_arriving");
            s.run(2.0);
            s.key(0x00, 0x13, Modifiers::NONE);
            assert_eq!(s.w.st.play_mode, rust_video_player::PlayMode::RepeatOne);
            s.run(0.14);
            s.shot("67_states_3_mode_changing");
            s.key(0x00, 0x13, Modifiers::NONE);
            s.run(0.3);
            s.hover(Id::ModeBtn);
            s.run(0.8);
            s.shot("67_states_4_shuffle");
            s.w.st.paused = true;
            s.ev(UiEvent::StateChanged);
            s.run(0.2);
            s.shot("67_states_5_pausing");
            s.run(3.0);
            s.shot("67_states_6_paused");
            let res = s.paint();
            assert!(!res.animating && res.wake_at.is_none(), "a paused song costs no frames: {res:?}");
        }),
        // Not a picture: milliseconds per frame, with the work of the graphics card.
        ("90_cost", |r| {
            for (name, w, h, scale) in [("1080p", 1920.0, 1080.0, 1.0), ("4K", 1920.0, 1080.0, 2.0)] {
                for music in [false, true] {
                    let mut s = Sim::new(r, w, h);
                    s.scale = scale;
                    s.w.movie();
                    if music {
                        s.w.song(0, true);
                    }
                    s.w.st.paused = !music;
                    s.run(2.0);
                    s.shot("90_cost");
                    let n = 200;
                    let t = std::time::Instant::now();
                    for _ in 0..n {
                        s.go(s.now + 1.0 / 30.0);
                        s.paint();
                    }
                    let cpu = t.elapsed();
                    // Reading the picture back waits for the card.
                    s.shot("90_cost");
                    println!("{name} {}: {:.2} ms, of it {:.2} ms to record", if music { "music" } else { "bar over a film" }, t.elapsed().as_secs_f64() * 1e3 / n as f64, cpu.as_secs_f64() * 1e3 / n as f64);
                }
            }
        }),
        // What floats over the stage: volume in the smallest window, the file menu, files that are dragged in.
        ("69_over", |r| {
            let mut s = Sim::new(r, 480.0, 270.0);
            s.theme("midnight");
            s.w.song(1, true);
            s.run(2.0);
            s.hover(Id::VolIcon);
            s.run(0.6);
            s.shot("69_over_volume");
            let mut s = Sim::new(s.r, 960.0, 540.0);
            s.theme("sage");
            s.w.song(1, true);
            s.run(2.0);
            s.click(Id::TitleTab);
            s.run(0.5);
            s.shot("69_over_menu");
            s.key(0x1B, 0x01, Modifiers::NONE);
            s.ev(UiEvent::DragEnter { x: 400.0, y: 300.0, paths: vec![PathBuf::from("other.mp3")] });
            s.run(0.5);
            s.shot("69_over_drag");
            s.ev(UiEvent::DragLeave);
            s.click_at(480.0, 250.0);
            s.run(0.32);
            s.shot("69_over_flash");
            s.key(0x70, 0x3B, Modifiers::NONE);
            s.run(1.0);
            s.shot("69_over_shortcuts");
        }),
        ("61_made", |r| {
            // The covers that are made here, side by side: three themes, six names.
            for theme in ["frost", "ember", "midnight"] {
                for name in ["a", "b", "c", "d", "g", "k"] {
                    let mut s = Sim::new(r, 400.0, 560.0);
                    s.theme(theme);
                    s.w.song(3, false);
                    s.w.st.path = Some(format!("{name}.mp3"));
                    s.w.read(3);
                    s.run(2.0);
                    s.shot_crop(&format!("61_made_{theme}_{name}"), Some(R::new(0.0, 36.0, 400.0, 400.0)));
                }
            }
        }),
        ("62_zoom", |r| {
            for (theme, song) in [("frost", 0), ("blush", 2), ("midnight", 0)] {
                let mut s = Sim::new(r, 1280.0, 720.0);
                s.scale = 2.0;
                s.theme(theme);
                s.w.song(song, true);
                s.run(4.63);
                s.shot_crop(&format!("62_zoom_{theme}"), Some(R::new(360.0, 240.0, 560.0, 330.0)));
            }
        }),
        ("49_fit", |r| {
            let mid = |r: R| (r.cx(), r.cy());
            for (theme, w, h) in [("frost", 1280.0, 720.0), ("midnight", 1280.0, 720.0), ("ember", 560.0, 440.0), ("plum", 480.0, 270.0)] {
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
                s.shot(&format!("49_fit_{theme}_1_open"));
                s.click(Id::Row(ui::G_FIT, ui::FIT_MANUAL));
                s.run(0.1);
                s.shot(&format!("49_fit_{theme}_1b_turn"));
                s.run(0.5);
                s.shot(&format!("49_fit_{theme}_1c_manual"));
                // The right edge: pointed at, then pulled out.
                let (x, y) = mid(s.rect(Id::FitGrab(1)));
                s.move_to(x, y);
                s.run(0.3);
                s.shot(&format!("49_fit_{theme}_2_edge"));
                s.ev(UiEvent::MouseDown { x, y, button: MouseButton::Left, mods: Modifiers::NONE });
                for i in 1..8 {
                    s.move_to(x + 3.0 * i as f32, y);
                    s.run(0.03);
                }
                s.run(0.3);
                s.shot(&format!("49_fit_{theme}_3_pull"));
                s.ev(UiEvent::MouseUp { x: x + 21.0, y, button: MouseButton::Left, mods: Modifiers::NONE });
                assert!(s.w.st.video_scale_x > 1.1 && s.w.st.video_zoom == 1.0, "only the width");
                s.move_to(2.0, h * 0.5);
                s.run(0.5);
                s.shot(&format!("49_fit_{theme}_4_done"));
                // Plus for the size, held for half a second.
                let (x, y) = mid(s.rect(Id::FitStep(0, true)));
                s.ev(UiEvent::MouseMove { x, y });
                s.ev(UiEvent::MouseDown { x, y, button: MouseButton::Left, mods: Modifiers::NONE });
                s.run(0.8);
                s.ev(UiEvent::MouseUp { x, y, button: MouseButton::Left, mods: Modifiers::NONE });
                assert!(s.w.st.video_zoom > 1.1, "{}", s.w.st.video_zoom);
                // With the keys: down to the width, one step less.
                let width = s.w.st.video_scale_x;
                s.move_to(2.0, h * 0.5);
                for _ in 0..3 {
                    s.key(0x28, 0xE050, Modifiers::NONE);
                }
                s.key(0x25, 0xE04B, Modifiers::NONE);
                s.run(0.4);
                assert!(s.w.st.video_scale_x < width, "the arrow keys reach the width");
                s.shot(&format!("49_fit_{theme}_5_keys"));
                // Back to the presets: the button tells what was changed, a preset ends it.
                s.click(Id::MoreBack);
                s.run(0.5);
                s.hover(Id::Row(ui::G_FIT, ui::FIT_MANUAL));
                s.run(0.3);
                s.shot(&format!("49_fit_{theme}_6_changed"));
                s.click(Id::Row(ui::G_FIT, 1));
                s.run(0.5);
                assert_eq!(s.w.settings.video_fit, "fill");
                assert_eq!((s.w.st.video_zoom, s.w.st.video_scale_x, s.w.st.video_scale_y), (1.0, 1.0, 1.0));
                s.shot(&format!("49_fit_{theme}_7_fill"));
            }
        }),
        ("50_zoom_wheel", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.theme("midnight");
            s.w.movie();
            s.run(1.0);
            for _ in 0..3 {
                s.ev(UiEvent::Wheel { x: 500.0, y: 300.0, delta: -1.0, mods: Modifiers::CTRL });
                s.run(0.05);
            }
            let mid = s.w.st.video_zoom;
            s.run(0.1);
            s.shot_crop("50_zoom_pill", Some(R::new(440.0, 40.0, 400.0, 60.0)));
            s.run(1.0);
            assert!(mid > s.w.st.video_zoom && (s.w.st.video_zoom - (-0.15f64).exp()).abs() < 1e-3, "{mid} {}", s.w.st.video_zoom);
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
                    notes: ["Music player with covers and lyrics", "Smooth zoom by pinch or Ctrl+wheel", "New picture size panel and speed slider", "Each video keeps its size, speed, volume"].map(String::from).to_vec(),
                    size: 612 * 1024,
                    other_open: false,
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
            s.shot_crop("07_speed_a_closed", Some(R::new(840.0, 600.0, 440.0, 120.0)));
            s.click(Id::SpeedBtn);
            s.run(0.1);
            s.shot_crop("07_speed_b_opening", Some(R::new(840.0, 600.0, 440.0, 120.0)));
            s.run(1.0);
            s.shot_crop("07_speed_c_open", Some(R::new(840.0, 600.0, 440.0, 120.0)));
            let t = s.rect(Id::SpeedSlider);
            let (x0, x1, y) = (t.x + 12.0, t.r() - 10.0, t.cy());
            s.move_to(x1, y);
            s.ev(UiEvent::MouseDown { x: x1, y, button: MouseButton::Left, mods: Modifiers::NONE });
            s.run(0.2);
            assert_eq!(s.w.st.speed, 2.0);
            s.shot_crop("07_speed_d_fast", Some(R::new(840.0, 600.0, 440.0, 120.0)));
            s.move_to(x0 + (x1 - x0) * 0.2, y + 60.0);
            s.run(0.3);
            assert!(s.w.st.speed < 0.75, "{}", s.w.st.speed);
            s.shot_crop("07_speed_e_slow", Some(R::new(840.0, 600.0, 440.0, 120.0)));
            s.ev(UiEvent::MouseUp { x: x0, y: y - 200.0, button: MouseButton::Left, mods: Modifiers::NONE });
            s.move_to(x0, y - 200.0);
            s.click(Id::SpeedBtn);
            s.run(1.0);
            s.shot_crop("07_speed_f_closed", Some(R::new(840.0, 600.0, 440.0, 120.0)));
            assert!(s.ui.rect_of(Id::SpeedSlider).is_none());
            // The smallest window that has the button: the time makes way.
            let mut s = Sim::new(r, 610.0, 400.0);
            s.w.movie();
            s.run(1.0);
            s.shot("07_speed_g_small");
            s.click(Id::SpeedBtn);
            s.run(0.8);
            s.shot("07_speed_h_small_open");
            s.hover(Id::VolIcon);
            s.run(1.0);
            s.shot("07_speed_i_small_volume");
            let mut s = Sim::new(r, 480.0, 560.0);
            s.w.song(0, true);
            s.run(1.0);
            s.click(Id::SpeedBtn);
            s.run(0.8);
            s.shot("07_speed_j_music");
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
        ("50_taskbar_vol", |r| {
            let mut s = Sim::new(r, 1280.0, 720.0);
            s.w.movie();
            s.run(4.0);
            s.ev(UiEvent::TaskbarVolume { volume: 64.0, muted: false, dir: 1 });
            s.run(0.08);
            s.shot("50a_taskbar_vol_rising");
            s.run(0.5);
            s.shot("50b_taskbar_vol_held");
            s.run(1.5);
            s.shot("50c_taskbar_vol_gone");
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
            let t = s.rect(Id::SpeedRow);
            s.click_at(t.r() - 30.0, t.cy());
            s.run(0.4);
            assert!(s.w.st.speed > 1.5 && s.ui.rect_of(Id::SpeedRow).is_some(), "{}", s.w.st.speed);
            s.shot("13c_narrow_560_more_speed");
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
