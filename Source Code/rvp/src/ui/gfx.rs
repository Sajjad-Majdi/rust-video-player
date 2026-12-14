//! Direct2D / DirectWrite drawing helpers with caches.
//!
//! - `Gfx` holds device resources (one solid brush recoloured per fill, gradient brushes cached by
//!   colour, the 64x64 noise tile, stroke styles). It is rebuilt only when the host's device
//!   context changes (device lost).
//! - `Text` holds DirectWrite formats and laid-out strings, cached by (text, style, width).
//!   Arabic-script runs (Persian names, subtitles titles) get the bundled Vazirmatn.
//! - `P` is the per-frame painter: alpha and transform stacks over the device context.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_UNORM};

use rust_video_player::CoverArt;

use super::theme::{Pal, C, WHITE};

/// `windows_numerics::Vector2` without naming the crate (it is not re-exported by `windows`).
macro_rules! v2 {
    ($x:expr, $y:expr) => {{
        let mut e = D2D1_ELLIPSE::default();
        e.point.X = $x;
        e.point.Y = $y;
        e.point
    }};
}

/// Glyphs from Segoe Fluent Icons (Windows 11) / Segoe MDL2 Assets (Windows 10).
pub mod ic {
    pub const PREV: char = '\u{E892}';
    pub const NEXT: char = '\u{E893}';
    pub const VOL_MUTE: char = '\u{E74F}';
    pub const VOL0: char = '\u{E992}';
    pub const VOL1: char = '\u{E993}';
    pub const VOL2: char = '\u{E994}';
    pub const VOL3: char = '\u{E995}';
    pub const FULL: char = '\u{E740}';
    pub const UNFULL: char = '\u{E73F}';
    pub const SETTINGS: char = '\u{E713}';
    pub const PIN: char = '\u{E718}';
    pub const PINNED: char = '\u{E842}';
    pub const MIN: char = '\u{E921}';
    pub const MAX: char = '\u{E922}';
    pub const RESTORE: char = '\u{E923}';
    pub const CLOSE: char = '\u{E8BB}';
    pub const OPEN: char = '\u{ED25}';
    pub const FILM: char = '\u{E8B2}';
    pub const SUBS: char = '\u{ED1E}';
    pub const MORE: char = '\u{E712}';
    pub const CHEV_DOWN: char = '\u{E70D}';
    pub const CHEV_RIGHT: char = '\u{E76C}';
    pub const CHEV_LEFT: char = '\u{E76B}';
    pub const CHECK: char = '\u{E73E}';
    pub const CANCEL: char = '\u{E711}';
    pub const ADD: char = '\u{E710}';
    pub const REMOVE: char = '\u{E738}';
    pub const UNDO: char = '\u{E7A7}';
    pub const REPLAY: char = '\u{E72C}';
    pub const FOLDER: char = '\u{E838}';
    pub const OPEN_FILE: char = '\u{E8E5}';
    pub const SPEED: char = '\u{EC4A}';
    pub const DOWNLOAD: char = '\u{E896}';
    pub const SYNC: char = '\u{E895}';
    pub const SWAP: char = '\u{E8CB}';
    pub const GLOBE: char = '\u{E774}';
    pub const DONE: char = '\u{E930}';
    pub const REPEAT_ALL: char = '\u{E8EE}';
    pub const REPEAT_ONE: char = '\u{E8ED}';
    pub const SHUFFLE: char = '\u{E8B1}';
    pub const NOTE: char = '\u{EC4F}';
}

pub const W_REG: u16 = 400;
pub const W_MED: u16 = 500;
pub const W_SEMI: u16 = 600;
pub const W_BOLD: u16 = 700;

/// 2D affine transform (D2D row-vector convention).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Xf {
    pub m11: f32,
    pub m12: f32,
    pub m21: f32,
    pub m22: f32,
    pub dx: f32,
    pub dy: f32,
}

impl Xf {
    pub const ID: Xf = Xf {
        m11: 1.0,
        m12: 0.0,
        m21: 0.0,
        m22: 1.0,
        dx: 0.0,
        dy: 0.0,
    };
    pub fn tr(x: f32, y: f32) -> Xf {
        Xf { dx: x, dy: y, ..Xf::ID }
    }
    pub fn scale_at(sx: f32, sy: f32, cx: f32, cy: f32) -> Xf {
        Xf {
            m11: sx,
            m12: 0.0,
            m21: 0.0,
            m22: sy,
            dx: cx - sx * cx,
            dy: cy - sy * cy,
        }
    }
    pub fn rot_at(deg: f32, cx: f32, cy: f32) -> Xf {
        let (s, c) = deg.to_radians().sin_cos();
        Xf::tr(-cx, -cy)
            .then(Xf {
                m11: c,
                m12: s,
                m21: -s,
                m22: c,
                dx: 0.0,
                dy: 0.0,
            })
            .then(Xf::tr(cx, cy))
    }
    /// Apply `self` first, then `o`.
    pub fn then(self, o: Xf) -> Xf {
        Xf {
            m11: self.m11 * o.m11 + self.m12 * o.m21,
            m12: self.m11 * o.m12 + self.m12 * o.m22,
            m21: self.m21 * o.m11 + self.m22 * o.m21,
            m22: self.m21 * o.m12 + self.m22 * o.m22,
            dx: self.dx * o.m11 + self.dy * o.m21 + o.dx,
            dy: self.dx * o.m12 + self.dy * o.m22 + o.dy,
        }
    }
}

fn col(c: C) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a.clamp(0.0, 1.0),
    }
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32) -> D2D1_ROUNDED_RECT {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    D2D1_ROUNDED_RECT {
        rect: rect(x, y, w, h),
        radiusX: r,
        radiusY: r,
    }
}

// ---------------------------------------------------------------- device resources

pub struct Gfx {
    key: usize,
    pub factory: ID2D1Factory,
    brush: ID2D1SolidColorBrush,
    sheen: ID2D1LinearGradientBrush,
    noise: Option<ID2D1BitmapBrush1>,
    round: ID2D1StrokeStyle,
    lin: HashMap<(u64, u64), ID2D1LinearGradientBrush>,
    rad: HashMap<u64, ID2D1RadialGradientBrush>,
    geo: HashMap<(u8, i32, i32, i32), ID2D1PathGeometry>,
    dots: Option<(u64, u32, ID2D1BitmapBrush1)>,
    /// Cover pictures by `CoverArt::id`, the last used one at the end.
    covers: Vec<(u64, ID2D1BitmapBrush1)>,
    /// Small picture of the light on the music stage, drawn stretched.
    light: Option<ID2D1Bitmap1>,
    /// Keeps the context alive, so a rebuilt one can never get the same address as `key`.
    _keep: ID2D1DeviceContext,
}

impl Gfx {
    pub fn key_of(dc: &ID2D1DeviceContext) -> usize {
        dc.as_raw() as usize
    }

    pub fn matches(&self, dc: &ID2D1DeviceContext) -> bool {
        self.key == Self::key_of(dc)
    }

    pub fn new(dc: &ID2D1DeviceContext) -> windows::core::Result<Gfx> {
        unsafe {
            let rt: &ID2D1RenderTarget = dc;
            let factory = rt.GetFactory()?;
            let brush = rt.CreateSolidColorBrush(&col(WHITE), None)?;
            let stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: col(WHITE),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: col(WHITE.with_a(0.0)),
                },
            ];
            let coll = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
            let sheen = rt.CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: v2!(0.0, 0.0),
                    endPoint: v2!(0.0, 1.0),
                },
                None,
                &coll,
            )?;
            let round = factory.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 10.0,
                    dashStyle: D2D1_DASH_STYLE_SOLID,
                    dashOffset: 0.0,
                },
                None,
            )?;
            let noise = Self::make_noise(dc).ok();
            Ok(Gfx {
                _keep: dc.clone(),
                key: Self::key_of(dc),
                factory,
                brush,
                sheen,
                noise,
                round,
                lin: HashMap::new(),
                rad: HashMap::new(),
                geo: HashMap::new(),
                dots: None,
                covers: Vec::new(),
                light: None,
            })
        }
    }

    unsafe fn bitmap(dc: &ID2D1DeviceContext, w: u32, h: u32, format: DXGI_FORMAT, data: *const u8, pitch: u32) -> windows::core::Result<ID2D1Bitmap1> {
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        dc.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(data as *const _), pitch, &props)
    }

    /// 64x64 grey noise tile made in code (the acrylic trick), drawn at ~2.5%.
    fn make_noise(dc: &ID2D1DeviceContext) -> windows::core::Result<ID2D1BitmapBrush1> {
        let mut px = vec![0u8; 64 * 64 * 4];
        let mut s: u32 = 0x9E37_79B9;
        for p in px.chunks_exact_mut(4) {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            let v = (s >> 24) as u8;
            p[0] = v;
            p[1] = v;
            p[2] = v;
            p[3] = 255;
        }
        unsafe {
            let bmp = Self::bitmap(dc, 64, 64, DXGI_FORMAT_B8G8R8A8_UNORM, px.as_ptr(), 64 * 4)?;
            dc.CreateBitmapBrush(
                &bmp,
                Some(&D2D1_BITMAP_BRUSH_PROPERTIES1 {
                    extendModeX: D2D1_EXTEND_MODE_WRAP,
                    extendModeY: D2D1_EXTEND_MODE_WRAP,
                    interpolationMode: D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                }),
                None,
            )
        }
    }
}

// ---------------------------------------------------------------- text

/// One laid-out string.
pub struct Tl {
    pub lay: IDWriteTextLayout,
    pub w: f32,
    pub h: f32,
    left: f32,
    /// Ink centre offset (icons only).
    ink: (f32, f32),
}

/// A laid-out subtitle line.
pub struct SubLine {
    lay: IDWriteTextLayout,
    pub w: f32,
    pub h: f32,
}

#[derive(Hash, PartialEq, Eq, Clone)]
struct LKey {
    s: String,
    size: u16,
    weight: u16,
    flags: u8,
    maxw: u32,
}

const F_ICON: u8 = 1;
const F_WRAP: u8 = 2;
const F_CENTER: u8 = 4;
/// At most two lines, then "...".
const F_TWO: u8 = 8;
/// Line height of two-line text, in font sizes (Vazirmatn needs more room than Segoe).
pub const TWO_LINE: f32 = 1.38;

pub struct Text {
    dw: IDWriteFactory,
    ui_family: Vec<u16>,
    /// The cut for big titles.
    big_family: Vec<u16>,
    icon_family: Vec<u16>,
    vazir: Option<(IDWriteFontCollection, Vec<u16>)>,
    formats: HashMap<(u16, u16, u8), IDWriteTextFormat>,
    layouts: HashMap<LKey, Rc<Tl>>,
    /// Width of the widest digit for the given (size, weight) (tabular time label).
    digit_w: HashMap<(u16, u16), f32>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn is_arabic(c: char) -> bool {
    matches!(c as u32, 0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF)
}

/// The paragraph direction from the first strong character.
pub fn is_rtl(s: &str) -> bool {
    for c in s.chars() {
        if is_arabic(c) || matches!(c as u32, 0x0590..=0x05FF) {
            return true;
        }
        if c.is_alphabetic() {
            return false;
        }
    }
    false
}

/// Where the bundled Persian font is looked for: `<exe dir>\fonts\`, `<exe dir>\`, and (dev builds)
/// any parent's `vendor\fonts\`.
pub fn find_vazir() -> Option<PathBuf> {
    const NAME: &str = "Vazirmatn-Medium.ttf";
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    for cand in [dir.join("fonts").join(NAME), dir.join(NAME)] {
        if cand.is_file() {
            return Some(cand);
        }
    }
    let mut p: Option<&Path> = Some(dir);
    for _ in 0..6 {
        let d = p?;
        for cand in [
            d.join("vendor").join("fonts").join(NAME),
            d.join("Source Code").join("vendor").join("fonts").join(NAME),
        ] {
            if cand.is_file() {
                return Some(cand);
            }
        }
        p = d.parent();
    }
    None
}

impl Text {
    pub fn new(dw: &IDWriteFactory, font_path: Option<&Path>) -> Text {
        let has = |name: &str| -> bool {
            unsafe {
                let mut coll: Option<IDWriteFontCollection> = None;
                if dw.GetSystemFontCollection(&mut coll, false).is_err() {
                    return false;
                }
                let Some(coll) = coll else { return false };
                let mut idx = 0u32;
                let mut exists = windows::core::BOOL(0);
                let n = wide(name);
                coll.FindFamilyName(PCWSTR(n.as_ptr()), &mut idx, &mut exists).is_ok() && exists.as_bool()
            }
        };
        let ui = if has("Segoe UI Variable Text") {
            "Segoe UI Variable Text"
        } else {
            "Segoe UI"
        };
        let big = if has("Segoe UI Variable Display") { "Segoe UI Variable Display" } else { ui };
        let icon = if has("Segoe Fluent Icons") {
            "Segoe Fluent Icons"
        } else {
            "Segoe MDL2 Assets"
        };
        let vazir = font_path.and_then(|p| Self::load_font(dw, p).ok().flatten());
        Text {
            dw: dw.clone(),
            ui_family: wide(ui),
            big_family: wide(big),
            icon_family: wide(icon),
            vazir,
            formats: HashMap::new(),
            layouts: HashMap::new(),
            digit_w: HashMap::new(),
        }
    }

    pub fn has_vazir(&self) -> bool {
        self.vazir.is_some()
    }

    fn load_font(dw: &IDWriteFactory, path: &Path) -> windows::core::Result<Option<(IDWriteFontCollection, Vec<u16>)>> {
        unsafe {
            let f5: IDWriteFactory5 = dw.cast()?;
            let p = wide(&path.to_string_lossy());
            let file = dw.CreateFontFileReference(PCWSTR(p.as_ptr()), None)?;
            let builder = f5.CreateFontSetBuilder()?;
            builder.AddFontFile(&file)?;
            let set = builder.CreateFontSet()?;
            let coll1 = f5.CreateFontCollectionFromFontSet(&set)?;
            let coll: IDWriteFontCollection = coll1.cast()?;
            if coll.GetFontFamilyCount() == 0 {
                return Ok(None);
            }
            let fam = coll.GetFontFamily(0)?;
            let names = fam.GetFamilyNames()?;
            let len = names.GetStringLength(0)? as usize;
            let mut buf = vec![0u16; len + 1];
            names.GetString(0, &mut buf)?;
            Ok(Some((coll, buf)))
        }
    }

    fn format(&mut self, size: f32, weight: u16, flags: u8) -> Option<IDWriteTextFormat> {
        let key = ((size * 4.0).round() as u16, weight, flags);
        if let Some(f) = self.formats.get(&key) {
            return Some(f.clone());
        }
        unsafe {
            let fam = if flags & F_ICON != 0 {
                &self.icon_family
            } else if flags & F_TWO != 0 && size >= 18.0 {
                &self.big_family
            } else {
                &self.ui_family
            };
            let f = self
                .dw
                .CreateTextFormat(
                    PCWSTR(fam.as_ptr()),
                    None::<&IDWriteFontCollection>,
                    DWRITE_FONT_WEIGHT(weight as i32),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("en-us"),
                )
                .ok()?;
            let _ = f.SetWordWrapping(if flags & (F_WRAP | F_TWO) != 0 {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            });
            if flags & F_CENTER != 0 {
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            }
            if flags & F_TWO != 0 {
                let _ = f.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, size * TWO_LINE, size * 1.06);
            }
            if flags & (F_ICON | F_WRAP) == 0 {
                if let Ok(sign) = self.dw.CreateEllipsisTrimmingSign(&f) {
                    let _ = f.SetTrimming(
                        &DWRITE_TRIMMING {
                            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                            delimiter: 0,
                            delimiterCount: 0,
                        },
                        &sign,
                    );
                }
            }
            self.formats.insert(key, f.clone());
            Some(f)
        }
    }

    fn make(&mut self, s: &str, size: f32, weight: u16, flags: u8, maxw: f32) -> Option<Rc<Tl>> {
        let key = LKey {
            s: s.to_string(),
            size: (size * 4.0).round() as u16,
            weight,
            flags,
            maxw: maxw.max(1.0).round() as u32,
        };
        if let Some(t) = self.layouts.get(&key) {
            return Some(t.clone());
        }
        if self.layouts.len() > 600 {
            self.layouts.clear();
        }
        let fmt = self.format(size, weight, flags)?;
        let ws: Vec<u16> = s.encode_utf16().collect();
        let maxw = maxw.max(1.0);
        let maxh = if flags & F_ICON != 0 {
            size * 2.0
        } else if flags & F_TWO != 0 {
            size * TWO_LINE * 2.0 + 1.0
        } else {
            4000.0
        };
        unsafe {
            let lay = self.dw.CreateTextLayout(&ws, &fmt, maxw, maxh).ok()?;
            let rtl = flags & F_ICON == 0 && is_rtl(s);
            if rtl {
                let _ = lay.SetReadingDirection(DWRITE_READING_DIRECTION_RIGHT_TO_LEFT);
                if flags & F_CENTER == 0 {
                    // RTL text in an English row starts at the left edge (next to its icon).
                    let _ = lay.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
                }
            }
            if flags & F_ICON == 0 {
                if let Some((coll, fam)) = &self.vazir {
                    // Persian runs use Vazirmatn (Medium, no fake bold).
                    let mut i = 0usize;
                    let mut start: Option<usize> = None;
                    let mut last_ar = 0usize;
                    let chars: Vec<char> = s.chars().collect();
                    let mut idx16 = Vec::with_capacity(chars.len() + 1);
                    for c in &chars {
                        idx16.push(i);
                        i += c.len_utf16();
                    }
                    idx16.push(i);
                    let mut runs = Vec::new();
                    for (ci, c) in chars.iter().enumerate() {
                        if is_arabic(*c) || (start.is_some() && (c.is_whitespace() || c.is_ascii_digit() || matches!(*c, '\u{200C}' | '-' | '.' | '(' | ')' | '\u{060C}'))) {
                            if start.is_none() {
                                start = Some(ci);
                            }
                            if is_arabic(*c) {
                                last_ar = ci;
                            }
                        } else if let Some(st) = start.take() {
                            runs.push((st, last_ar));
                        }
                    }
                    if let Some(st) = start {
                        runs.push((st, last_ar));
                    }
                    for (a, b) in runs {
                        let range = DWRITE_TEXT_RANGE {
                            startPosition: idx16[a] as u32,
                            length: (idx16[b + 1] - idx16[a]) as u32,
                        };
                        let _ = lay.SetFontCollection(coll, range);
                        let _ = lay.SetFontFamilyName(PCWSTR(fam.as_ptr()), range);
                        let _ = lay.SetFontWeight(DWRITE_FONT_WEIGHT_MEDIUM, range);
                    }
                }
            }
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = lay.GetMetrics(&mut m);
            let mut ink = (0.0, 0.0);
            if flags & F_ICON != 0 {
                if let Ok(o) = lay.GetOverhangMetrics() {
                    let l = -o.left;
                    let t = -o.top;
                    let r = maxw + o.right;
                    let b = maxh + o.bottom;
                    ink = ((l + r) * 0.5, (t + b) * 0.5);
                }
            }
            let tl = Rc::new(Tl {
                lay,
                w: if flags & F_WRAP != 0 { m.width } else { m.widthIncludingTrailingWhitespace.min(maxw) },
                h: m.height,
                left: if flags & F_CENTER != 0 { 0.0 } else { m.left },
                ink,
            });
            self.layouts.insert(key, tl.clone());
            Some(tl)
        }
    }

    /// One subtitle line, centred in `maxw`; a long one wraps. Vazirmatn for every script it has.
    pub fn sub_line(&mut self, s: &str, italic: &[(u32, u32)], em: f32, maxw: f32) -> Option<SubLine> {
        let (coll, fam) = match &self.vazir {
            Some((c, f)) => (Some(c.clone()), f.as_ptr()),
            None => (None, self.ui_family.as_ptr()),
        };
        unsafe {
            let fmt = self
                .dw
                .CreateTextFormat(PCWSTR(fam), coll.as_ref(), DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, em, w!("en-us"))
                .ok()?;
            let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = fmt.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, em * super::subs::LINE, em * super::subs::BASE);
            let s = s.trim_end();
            let ws: Vec<u16> = s.encode_utf16().collect();
            let lay = self.dw.CreateTextLayout(&ws, &fmt, maxw, 4000.0).ok()?;
            if is_rtl(s) {
                let _ = lay.SetReadingDirection(DWRITE_READING_DIRECTION_RIGHT_TO_LEFT);
            }
            for &(start, len) in italic {
                let _ = lay.SetFontStyle(DWRITE_FONT_STYLE_ITALIC, DWRITE_TEXT_RANGE { startPosition: start, length: len });
            }
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = lay.GetMetrics(&mut m);
            Some(SubLine { lay, w: m.width, h: m.height })
        }
    }

    pub fn layout(&mut self, s: &str, size: f32, weight: u16, maxw: f32) -> Option<Rc<Tl>> {
        self.make(s, size, weight, 0, maxw)
    }

    pub fn layout_wrap(&mut self, s: &str, size: f32, weight: u16, maxw: f32, center: bool) -> Option<Rc<Tl>> {
        self.make(s, size, weight, F_WRAP | if center { F_CENTER } else { 0 }, maxw)
    }

    /// One or two lines for `P::draw`; with `center` its left edge is the left edge of `maxw`.
    pub fn layout_two(&mut self, s: &str, size: f32, weight: u16, maxw: f32, center: bool) -> Option<Rc<Tl>> {
        self.make(s, size, weight, F_TWO | if center { F_CENTER } else { 0 }, maxw)
    }

    pub fn icon_layout(&mut self, g: char, size: f32) -> Option<Rc<Tl>> {
        let mut b = [0u8; 4];
        self.make(g.encode_utf8(&mut b), size, W_REG, F_ICON, size * 2.0)
    }

    pub fn measure(&mut self, s: &str, size: f32, weight: u16) -> f32 {
        self.layout(s, size, weight, 4000.0).map(|t| t.w).unwrap_or(0.0)
    }

    pub fn digit_width(&mut self, size: f32, weight: u16) -> f32 {
        let key = ((size * 4.0).round() as u16, weight);
        if let Some(w) = self.digit_w.get(&key) {
            return *w;
        }
        let mut w = 0.0f32;
        for d in ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"] {
            w = w.max(self.measure(d, size, weight));
        }
        self.digit_w.insert(key, w);
        w
    }
}

// ---------------------------------------------------------------- painter

pub struct P<'a> {
    pub dc: &'a ID2D1DeviceContext,
    pub g: &'a mut Gfx,
    pub tx: &'a mut Text,
    pub pal: Pal,
    /// 0 when Windows animation effects are off (motion becomes fades only).
    pub mot: f32,
    pub w: f32,
    pub h: f32,
    alpha: f32,
    astack: Vec<f32>,
    base: Xf,
    xf: Xf,
    xstack: Vec<Xf>,
}

impl<'a> P<'a> {
    pub fn new(dc: &'a ID2D1DeviceContext, g: &'a mut Gfx, tx: &'a mut Text, pal: Pal, mot: f32, w: f32, h: f32) -> Self {
        let mut m = D2D1_BRUSH_PROPERTIES::default().transform;
        unsafe {
            dc.GetTransform(&mut m);
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        let base = Xf {
            m11: m.M11,
            m12: m.M12,
            m21: m.M21,
            m22: m.M22,
            dx: m.M31,
            dy: m.M32,
        };
        P {
            dc,
            g,
            tx,
            pal,
            mot,
            w,
            h,
            alpha: 1.0,
            astack: Vec::new(),
            base,
            xf: Xf::ID,
            xstack: Vec::new(),
        }
    }

    pub fn alpha(&self) -> f32 {
        self.alpha
    }

    pub fn push_alpha(&mut self, a: f32) {
        self.astack.push(self.alpha);
        self.alpha *= a.clamp(0.0, 1.0);
    }

    pub fn pop_alpha(&mut self) {
        self.alpha = self.astack.pop().unwrap_or(1.0);
    }

    fn apply_xf(&self) {
        let x = self.xf.then(self.base);
        let mut m = D2D1_BRUSH_PROPERTIES::default().transform;
        m.M11 = x.m11;
        m.M12 = x.m12;
        m.M21 = x.m21;
        m.M22 = x.m22;
        m.M31 = x.dx;
        m.M32 = x.dy;
        unsafe { self.dc.SetTransform(&m) };
    }

    /// Push a transform applied before the current one (local space).
    pub fn push(&mut self, x: Xf) {
        self.xstack.push(self.xf);
        self.xf = x.then(self.xf);
        self.apply_xf();
    }

    pub fn pop(&mut self) {
        self.xf = self.xstack.pop().unwrap_or(Xf::ID);
        self.apply_xf();
    }

    /// Scale around a point, honouring reduced motion.
    pub fn push_scale(&mut self, s: f32, cx: f32, cy: f32) {
        let s = 1.0 + (s - 1.0) * self.mot;
        self.push(Xf::scale_at(s, s, cx, cy));
    }

    pub fn push_move(&mut self, dx: f32, dy: f32) {
        self.push(Xf::tr(dx * self.mot, dy * self.mot));
    }

    pub fn finish(&mut self) {
        self.xf = Xf::ID;
        self.xstack.clear();
        self.apply_xf();
    }

    fn brush(&self, c: C) -> &ID2D1SolidColorBrush {
        unsafe { self.g.brush.SetColor(&col(c.a(self.alpha))) };
        &self.g.brush
    }

    pub fn clear_all(&self, c: C) {
        unsafe { self.dc.Clear(Some(&col(c))) };
    }

    pub fn fill_rect(&self, x: f32, y: f32, w: f32, h: f32, c: C) {
        if w <= 0.0 || h <= 0.0 || c.a * self.alpha <= 0.002 {
            return;
        }
        unsafe { self.dc.FillRectangle(&rect(x, y, w, h), self.brush(c)) };
    }

    pub fn fill_rr(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: C) {
        if w <= 0.0 || h <= 0.0 || c.a * self.alpha <= 0.002 {
            return;
        }
        unsafe { self.dc.FillRoundedRectangle(&rrect(x, y, w, h, r), self.brush(c)) };
    }

    pub fn stroke_rr(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: C, sw: f32) {
        if w <= 0.0 || h <= 0.0 || c.a * self.alpha <= 0.002 {
            return;
        }
        unsafe {
            self.dc
                .DrawRoundedRectangle(&rrect(x, y, w, h, r), self.brush(c), sw, None::<&ID2D1StrokeStyle>)
        };
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, r: f32, c: C) {
        if r <= 0.0 || c.a * self.alpha <= 0.002 {
            return;
        }
        unsafe {
            self.dc.FillEllipse(
                &D2D1_ELLIPSE {
                    point: v2!(cx, cy),
                    radiusX: r,
                    radiusY: r,
                },
                self.brush(c),
            )
        };
    }

    pub fn stroke_circle(&self, cx: f32, cy: f32, r: f32, c: C, sw: f32) {
        if r <= 0.0 || c.a * self.alpha <= 0.002 {
            return;
        }
        unsafe {
            self.dc.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: v2!(cx, cy),
                    radiusX: r,
                    radiusY: r,
                },
                self.brush(c),
                sw,
                None::<&ID2D1StrokeStyle>,
            )
        };
    }

    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, c: C, sw: f32) {
        if c.a * self.alpha <= 0.002 {
            return;
        }
        unsafe { self.dc.DrawLine(v2!(x0, y0), v2!(x1, y1), self.brush(c), sw, &self.g.round) };
    }

    /// Arc from `a0` degrees (0 = 12 o'clock, clockwise) sweeping `sweep` degrees.
    pub fn arc(&self, cx: f32, cy: f32, r: f32, a0: f32, sweep: f32, c: C, sw: f32) {
        let sweep = sweep.clamp(-359.9, 359.9);
        if sweep.abs() < 0.5 || c.a * self.alpha <= 0.002 {
            return;
        }
        let pt = |a: f32| {
            let t = (a - 90.0).to_radians();
            (cx + r * t.cos(), cy + r * t.sin())
        };
        let (sx, sy) = pt(a0);
        let (ex, ey) = pt(a0 + sweep);
        unsafe {
            let Ok(path) = self.g.factory.CreatePathGeometry() else { return };
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(v2!(sx, sy), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: v2!(ex, ey),
                size: D2D_SIZE_F { width: r, height: r },
                rotationAngle: 0.0,
                sweepDirection: if sweep >= 0.0 {
                    D2D1_SWEEP_DIRECTION_CLOCKWISE
                } else {
                    D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE
                },
                arcSize: if sweep.abs() > 180.0 { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            self.dc.DrawGeometry(&path, self.brush(c), sw, &self.g.round);
        }
    }

    /// Filled polygon (closed).
    pub fn fill_poly(&self, pts: &[(f32, f32)], c: C) {
        if pts.len() < 3 || c.a * self.alpha <= 0.002 {
            return;
        }
        unsafe {
            let Ok(path) = self.g.factory.CreatePathGeometry() else { return };
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(v2!(pts[0].0, pts[0].1), D2D1_FIGURE_BEGIN_FILLED);
            for p in &pts[1..] {
                sink.AddLine(v2!(p.0, p.1));
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            self.dc.FillGeometry(&path, self.brush(c), None::<&ID2D1Brush>);
        }
    }

    /// Polyline with round joins (chevrons, checks).
    pub fn polyline(&self, pts: &[(f32, f32)], c: C, sw: f32) {
        if pts.len() < 2 || c.a * self.alpha <= 0.002 {
            return;
        }
        unsafe {
            let Ok(path) = self.g.factory.CreatePathGeometry() else { return };
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(v2!(pts[0].0, pts[0].1), D2D1_FIGURE_BEGIN_HOLLOW);
            for p in &pts[1..] {
                sink.AddLine(v2!(p.0, p.1));
            }
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            self.dc.DrawGeometry(&path, self.brush(c), sw, &self.g.round);
        }
    }

    /// Subtitle frame with an audio waveform cutout at top-right (Audio & subtitles button).
    pub fn glyph_av(&self, cx: f32, cy: f32, c: C) {
        if c.a * self.alpha <= 0.002 {
            return;
        }
        // Rounded subtitle frame (bottom-left), cleanly opened at top-right for the audio waveform.
        let (x0, x1) = (cx - 9.0, cx + 7.5);
        let (y0, y1) = (cy - 5.2, cy + 6.8);
        let r = 3.0;
        let arc = |px: f32, py: f32| D2D1_ARC_SEGMENT {
            point: v2!(px, py),
            size: D2D_SIZE_F { width: r, height: r },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_SMALL,
        };
        unsafe {
            let Ok(path) = self.g.factory.CreatePathGeometry() else { return };
            let Ok(sink) = path.Open() else { return };
            // Open path going counter-clockwise: top-middle -> top-left -> bottom-left -> bottom-right -> right-middle.
            sink.BeginFigure(v2!(cx - 0.5, y0), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddLine(v2!(x0 + r, y0));
            sink.AddArc(&arc(x0, y0 + r));
            sink.AddLine(v2!(x0, y1 - r));
            sink.AddArc(&arc(x0 + r, y1));
            sink.AddLine(v2!(x1 - r, y1));
            sink.AddArc(&arc(x1, y1 - r));
            sink.AddLine(v2!(x1, cy + 1.0));
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            self.dc.DrawGeometry(&path, self.brush(c), 1.5, &self.g.round);
        }
        // Two staggered subtitle lines along the bottom of the frame.
        let lh = 1.6;
        self.fill_rr(x0 + 3.0, cy + 0.6, 5.4, lh, lh * 0.5, c);
        self.fill_rr(x0 + 9.6, cy + 0.6, 3.0, lh, lh * 0.5, c);
        self.fill_rr(x0 + 3.0, cy + 3.4, 3.0, lh, lh * 0.5, c);
        self.fill_rr(x0 + 7.2, cy + 3.4, 5.4, lh, lh * 0.5, c);

        // Three crisp vertical audio waveform bars tucked into the top-right cutout.
        let wcy = cy - 4.4;
        for (dx, h) in [(2.2_f32, 4.4_f32), (5.2, 8.2), (8.2, 5.2)] {
            self.fill_rr(cx + dx - 0.85, wcy - h * 0.5, 1.7, h, 0.85, c);
        }
    }

    /// Tab shape flush to the window corner: only one corner rounded.
    /// `corner`: 0 = bottom-right rounded (title tab), 1 = bottom-left rounded (window tab).
    fn tab_geom(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, corner: u8) -> Option<ID2D1PathGeometry> {
        let key = (corner, (x * 4.0) as i32, (w * 4.0) as i32, (h * 4.0) as i32 + (y as i32) * 100_000);
        if let Some(g) = self.g.geo.get(&key) {
            return Some(g.clone());
        }
        if self.g.geo.len() > 32 {
            self.g.geo.clear();
        }
        unsafe {
            let path = self.g.factory.CreatePathGeometry().ok()?;
            let sink = path.Open().ok()?;
            let arc = |px: f32, py: f32| D2D1_ARC_SEGMENT {
                point: v2!(px, py),
                size: D2D_SIZE_F { width: r, height: r },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: D2D1_ARC_SIZE_SMALL,
            };
            if corner == 0 {
                sink.BeginFigure(v2!(x, y), D2D1_FIGURE_BEGIN_FILLED);
                sink.AddLine(v2!(x + w, y));
                sink.AddLine(v2!(x + w, y + h - r));
                sink.AddArc(&arc(x + w - r, y + h));
                sink.AddLine(v2!(x, y + h));
            } else {
                sink.BeginFigure(v2!(x, y), D2D1_FIGURE_BEGIN_FILLED);
                sink.AddLine(v2!(x + w, y));
                sink.AddLine(v2!(x + w, y + h));
                sink.AddLine(v2!(x + r, y + h));
                sink.AddArc(&arc(x, y + h - r));
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close().ok()?;
            self.g.geo.insert(key, path.clone());
            Some(path)
        }
    }

    pub fn shadow_color(&self) -> C {
        C::hex(0x14285a).lerp(C::hex(0x000000), self.pal.dark)
    }

    /// Soft drop shadow made of a few expanding low-alpha layers (cheap, no blur effect).
    pub fn shadow_rr(&self, x: f32, y: f32, w: f32, h: f32, r: f32, k: f32) {
        let base = self.shadow_color();
        let strength = k * (0.05 + 0.05 * self.pal.dark);
        let n = 5;
        for i in 0..n {
            let e = 1.5 + i as f32 * 2.6;
            let a = strength * (1.0 - i as f32 / n as f32);
            self.fill_rr(x - e * 0.6, y - e * 0.3 + 3.0 + i as f32 * 1.2, w + e * 1.2, h + e * 1.1, r + e, base.with_a(a));
        }
    }

    fn fill_brush_rr(&self, x: f32, y: f32, w: f32, h: f32, r: f32, b: &ID2D1Brush) {
        unsafe { self.dc.FillRoundedRectangle(&rrect(x, y, w, h, r), b) };
    }

    /// The frosted glass of every floating piece (section 9): tint, top sheen, noise, top light
    /// line, hairline and a soft shadow. `k` scales the shadow.
    /// Panel with rows to read: nearly solid, so a bright or busy picture does not mix with its text.
    pub fn glass_panel(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, k: f32) {
        let g = self.pal.glass;
        self.glass_col(x, y, w, h, r, k, g.with_a(0.965));
    }

    pub fn glass(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, k: f32) {
        let g = self.pal.glass;
        self.glass_col(x, y, w, h, r, k, g);
    }

    #[allow(clippy::too_many_arguments)]
    fn glass_col(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, k: f32, fill: C) {
        if w <= 1.0 || h <= 1.0 {
            return;
        }
        let pal = self.pal;
        if k > 0.0 {
            self.shadow_rr(x, y, w, h, r, k);
        }
        self.fill_rr(x, y, w, h, r, fill);
        unsafe {
            let sheen_a = (0.10 - 0.06 * pal.dark) * self.alpha;
            self.g.sheen.SetStartPoint(v2!(x, y));
            self.g.sheen.SetEndPoint(v2!(x, y + h.min(60.0)));
            self.g.sheen.SetOpacity(sheen_a);
            let b: &ID2D1Brush = &self.g.sheen;
            self.fill_brush_rr(x, y, w, h, r, b);
            if let Some(n) = &self.g.noise {
                n.SetOpacity(0.025 * self.alpha);
                let b: &ID2D1Brush = n;
                self.fill_brush_rr(x, y, w, h, r, b);
            }
        }
        let top = WHITE.with_a(0.55 - 0.47 * pal.dark);
        if w > 2.0 * r + 2.0 {
            self.line(x + r, y + 0.8, x + w - r, y + 0.8, top, 1.0);
        }
        self.stroke_rr(x + 0.5, y + 0.5, w - 1.0, h - 1.0, (r - 0.5).max(0.0), pal.hair, 1.0);
    }

    /// Glass tab flush to the top corner (one rounded corner).
    pub fn glass_tab(&mut self, x: f32, w: f32, h: f32, r: f32, corner: u8) {
        let Some(geo) = self.tab_geom(x, 0.0, w, h, r, corner) else { return };
        let pal = self.pal;
        let sc = self.shadow_color();
        unsafe {
            for i in 0..4 {
                let off = 1.0 + i as f32 * 1.6;
                self.push(Xf::tr(if corner == 0 { off * 0.4 } else { -off * 0.4 }, off));
                let b = self.brush(sc.with_a((0.035 + 0.03 * pal.dark) * (1.0 - i as f32 / 4.0)));
                self.dc.FillGeometry(&geo, b, None::<&ID2D1Brush>);
                self.pop();
            }
            self.dc.FillGeometry(&geo, self.brush(pal.glass), None::<&ID2D1Brush>);
            self.g.sheen.SetStartPoint(v2!(x, 0.0));
            self.g.sheen.SetEndPoint(v2!(x, h));
            self.g.sheen.SetOpacity((0.08 - 0.05 * pal.dark) * self.alpha);
            let b: &ID2D1Brush = &self.g.sheen;
            self.dc.FillGeometry(&geo, b, None::<&ID2D1Brush>);
            if let Some(n) = &self.g.noise {
                n.SetOpacity(0.025 * self.alpha);
                let b: &ID2D1Brush = n;
                self.dc.FillGeometry(&geo, b, None::<&ID2D1Brush>);
            }
            self.dc.DrawGeometry(&geo, self.brush(pal.hair), 1.0, None::<&ID2D1StrokeStyle>);
        }
    }

    /// Vertical gradient c0 (top) -> c1 (bottom).
    pub fn vgrad(&mut self, x: f32, y: f32, w: f32, h: f32, c0: C, c1: C) {
        if w <= 0.0 || h <= 0.0 || self.alpha <= 0.002 {
            return;
        }
        let key = (c0.key(), c1.key());
        if !self.g.lin.contains_key(&key) {
            if self.g.lin.len() > 24 {
                self.g.lin.clear();
            }
            unsafe {
                let rt: &ID2D1RenderTarget = self.dc;
                let stops = [
                    D2D1_GRADIENT_STOP { position: 0.0, color: col(c0) },
                    D2D1_GRADIENT_STOP { position: 1.0, color: col(c1) },
                ];
                let Ok(coll) = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else { return };
                let Ok(b) = rt.CreateLinearGradientBrush(
                    &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                        startPoint: v2!(0.0, 0.0),
                        endPoint: v2!(0.0, 1.0),
                    },
                    None,
                    &coll,
                ) else {
                    return;
                };
                self.g.lin.insert(key, b);
            }
        }
        let b = &self.g.lin[&key];
        unsafe {
            b.SetStartPoint(v2!(x, y));
            b.SetEndPoint(v2!(x, y + h));
            b.SetOpacity(self.alpha);
            self.dc.FillRectangle(&rect(x, y, w, h), b);
        }
    }

    /// Soft round blob: colour in the middle fading to clear.
    pub fn blob(&mut self, cx: f32, cy: f32, r: f32, c: C) {
        if r <= 0.0 || self.alpha <= 0.002 {
            return;
        }
        let key = c.key();
        if !self.g.rad.contains_key(&key) {
            if self.g.rad.len() > 24 {
                self.g.rad.clear();
            }
            unsafe {
                let rt: &ID2D1RenderTarget = self.dc;
                let stops = [
                    D2D1_GRADIENT_STOP { position: 0.0, color: col(c) },
                    D2D1_GRADIENT_STOP { position: 0.45, color: col(c.a(0.6)) },
                    D2D1_GRADIENT_STOP { position: 1.0, color: col(c.with_a(0.0)) },
                ];
                let Ok(coll) = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else { return };
                let Ok(b) = rt.CreateRadialGradientBrush(
                    &D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                        center: v2!(0.0, 0.0),
                        gradientOriginOffset: v2!(0.0, 0.0),
                        radiusX: 1.0,
                        radiusY: 1.0,
                    },
                    None,
                    &coll,
                ) else {
                    return;
                };
                self.g.rad.insert(key, b);
            }
        }
        let b = &self.g.rad[&key];
        unsafe {
            b.SetCenter(v2!(cx, cy));
            b.SetRadiusX(r);
            b.SetRadiusY(r);
            b.SetOpacity(self.alpha);
            self.dc.FillEllipse(
                &D2D1_ELLIPSE {
                    point: v2!(cx, cy),
                    radiusX: r,
                    radiusY: r,
                },
                b,
            );
        }
    }

    /// Faint dot grid (start screen) from one cached 30 DIP tile at the device DPI.
    pub fn dots(&mut self, w: f32, h: f32, c: C, dpi: f32) {
        let px = ((30.0 * dpi / 96.0).round() as u32).clamp(8, 120);
        let key = c.key();
        let fresh = matches!(&self.g.dots, Some((k, p, _)) if *k == key && *p == px);
        if !fresh {
            let n = px as usize;
            let mut buf = vec![0u8; n * n * 4];
            let r = 1.6 * dpi / 96.0;
            let ctr = n as f32 * 0.5;
            for yy in 0..n {
                for xx in 0..n {
                    let d = ((xx as f32 + 0.5 - ctr).powi(2) + (yy as f32 + 0.5 - ctr).powi(2)).sqrt();
                    let cov = (r + 0.5 - d).clamp(0.0, 1.0) * c.a;
                    let i = (yy * n + xx) * 4;
                    buf[i] = (c.b * cov * 255.0) as u8;
                    buf[i + 1] = (c.g * cov * 255.0) as u8;
                    buf[i + 2] = (c.r * cov * 255.0) as u8;
                    buf[i + 3] = (cov * 255.0) as u8;
                }
            }
            unsafe {
                let props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: dpi,
                    dpiY: dpi,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                    colorContext: std::mem::ManuallyDrop::new(None),
                };
                let Ok(bmp) = self.dc.CreateBitmap(
                    D2D_SIZE_U { width: px, height: px },
                    Some(buf.as_ptr() as *const _),
                    px * 4,
                    &props,
                ) else {
                    return;
                };
                let Ok(b) = self.dc.CreateBitmapBrush(
                    &bmp,
                    Some(&D2D1_BITMAP_BRUSH_PROPERTIES1 {
                        extendModeX: D2D1_EXTEND_MODE_WRAP,
                        extendModeY: D2D1_EXTEND_MODE_WRAP,
                        interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR,
                    }),
                    None,
                ) else {
                    return;
                };
                self.g.dots = Some((key, px, b));
            }
        }
        if let Some((_, _, b)) = &self.g.dots {
            unsafe {
                b.SetOpacity(self.alpha);
                self.dc.FillRectangle(&rect(0.0, 0.0, w, h), b);
            }
        }
    }

    /// Cover picture filling a rounded box; it is sent to the graphics card once.
    pub fn cover(&mut self, art: &CoverArt, x: f32, y: f32, w: f32, h: f32, r: f32) {
        if self.alpha <= 0.002 || art.width == 0 || art.height == 0 || art.bgra.len() < (art.width * art.height * 4) as usize {
            return;
        }
        match self.g.covers.iter().position(|c| c.0 == art.id) {
            Some(i) => {
                let c = self.g.covers.remove(i);
                self.g.covers.push(c);
            }
            None => unsafe {
                let Ok(bmp) = Gfx::bitmap(self.dc, art.width, art.height, DXGI_FORMAT_B8G8R8A8_UNORM, art.bgra.as_ptr(), art.width * 4) else { return };
                let props = D2D1_BITMAP_BRUSH_PROPERTIES1 {
                    extendModeX: D2D1_EXTEND_MODE_CLAMP,
                    extendModeY: D2D1_EXTEND_MODE_CLAMP,
                    interpolationMode: D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                };
                let Ok(b) = self.dc.CreateBitmapBrush(&bmp, Some(&props), None) else { return };
                if self.g.covers.len() > 2 {
                    self.g.covers.remove(0);
                }
                self.g.covers.push((art.id, b));
            },
        }
        let Some((_, b)) = self.g.covers.last() else { return };
        let mut m = D2D1_BRUSH_PROPERTIES::default().transform;
        m.M11 = w / art.width as f32;
        m.M22 = h / art.height as f32;
        m.M31 = x;
        m.M32 = y;
        unsafe {
            b.SetTransform(&m);
            b.SetOpacity(self.alpha);
        }
        self.fill_brush_rr(x, y, w, h, r, b);
    }

    /// No music any more: give the memory back.
    pub fn forget_covers(&mut self) {
        self.g.covers.clear();
        self.g.light = None;
    }

    /// Small picture (16 bits per channel, so soft light shows no steps) stretched over the window, with a fine grain.
    pub fn light(&mut self, px: &[u16], gw: u32, gh: u32) {
        let pitch = gw * 8;
        unsafe {
            match &self.g.light {
                Some(b) => {
                    let _ = b.CopyFromMemory(None, px.as_ptr() as *const _, pitch);
                }
                None => self.g.light = Gfx::bitmap(self.dc, gw, gh, DXGI_FORMAT_R16G16B16A16_UNORM, px.as_ptr() as *const u8, pitch).ok(),
            }
            let all = rect(0.0, 0.0, self.w, self.h);
            if let Some(b) = &self.g.light {
                self.dc.DrawBitmap(b, Some(&all), self.alpha, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
            }
            if let Some(n) = &self.g.noise {
                n.SetOpacity(0.018 * self.alpha);
                self.dc.FillRectangle(&all, n);
            }
        }
    }

    pub fn clip(&self, x: f32, y: f32, w: f32, h: f32) {
        unsafe { self.dc.PushAxisAlignedClip(&rect(x, y, w, h), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) };
    }

    pub fn unclip(&self) {
        unsafe { self.dc.PopAxisAlignedClip() };
    }

    /// Clip to a rounded rectangle (layer with a geometric mask).
    pub fn push_rr_mask(&self, x: f32, y: f32, w: f32, h: f32, r: f32) -> bool {
        unsafe {
            let Ok(g) = self.g.factory.CreateRoundedRectangleGeometry(&rrect(x, y, w, h, r)) else { return false };
            let Ok(geo) = g.cast::<ID2D1Geometry>() else { return false };
            let mut p = D2D1_LAYER_PARAMETERS1 {
                contentBounds: rect(-1e6, -1e6, 2e6, 2e6),
                geometricMask: std::mem::ManuallyDrop::new(Some(geo)),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: D2D1_BRUSH_PROPERTIES::default().transform,
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            p.maskTransform.M11 = 1.0;
            p.maskTransform.M22 = 1.0;
            self.dc.PushLayer(&p, None::<&ID2D1Layer>);
            std::mem::ManuallyDrop::drop(&mut p.geometricMask);
            true
        }
    }

    /// Clip to a polygon (layer with a geometric mask).
    pub fn push_poly_mask(&self, pts: &[(f32, f32)]) -> bool {
        if pts.len() < 3 {
            return false;
        }
        unsafe {
            let Ok(path) = self.g.factory.CreatePathGeometry() else { return false };
            let Ok(sink) = path.Open() else { return false };
            sink.BeginFigure(v2!(pts[0].0, pts[0].1), D2D1_FIGURE_BEGIN_FILLED);
            for p in &pts[1..] {
                sink.AddLine(v2!(p.0, p.1));
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            if sink.Close().is_err() {
                return false;
            }
            let Ok(geo) = path.cast::<ID2D1Geometry>() else { return false };
            let mut p = D2D1_LAYER_PARAMETERS1 {
                contentBounds: rect(-1e6, -1e6, 2e6, 2e6),
                geometricMask: std::mem::ManuallyDrop::new(Some(geo)),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: D2D1_BRUSH_PROPERTIES::default().transform,
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            p.maskTransform.M11 = 1.0;
            p.maskTransform.M22 = 1.0;
            self.dc.PushLayer(&p, None::<&ID2D1Layer>);
            std::mem::ManuallyDrop::drop(&mut p.geometricMask);
            true
        }
    }

    pub fn pop_layer(&self) {
        unsafe { self.dc.PopLayer() };
    }

    // ------------------------------------------------------------ text

    pub fn lay(&mut self, s: &str, size: f32, weight: u16, maxw: f32) -> Option<Rc<Tl>> {
        self.tx.layout(s, size, weight, maxw)
    }

    pub fn measure(&mut self, s: &str, size: f32, weight: u16) -> f32 {
        self.tx.measure(s, size, weight)
    }

    /// `x` is the left edge of the width the line was laid out for.
    pub fn draw_sub_line(&self, t: &SubLine, x: f32, y: f32, c: C) {
        unsafe { self.dc.DrawTextLayout(v2!(x, y), &t.lay, self.brush(c), D2D1_DRAW_TEXT_OPTIONS_NONE) };
    }

    pub fn draw(&self, t: &Tl, x: f32, y: f32, c: C) {
        if c.a * self.alpha <= 0.002 {
            return;
        }
        unsafe {
            self.dc
                .DrawTextLayout(v2!(x - t.left, y), &t.lay, self.brush(c), D2D1_DRAW_TEXT_OPTIONS_NONE)
        };
    }

    /// Text with its top-left at (x, y). Returns the drawn width.
    pub fn text(&mut self, s: &str, x: f32, y: f32, size: f32, weight: u16, c: C, maxw: f32) -> f32 {
        match self.tx.layout(s, size, weight, maxw) {
            Some(t) => {
                self.draw(&t, x, y, c);
                t.w
            }
            None => 0.0,
        }
    }

    /// Text vertically centred on `cy`, starting at `x`.
    pub fn text_v(&mut self, s: &str, x: f32, cy: f32, size: f32, weight: u16, c: C, maxw: f32) -> f32 {
        match self.tx.layout(s, size, weight, maxw) {
            Some(t) => {
                self.draw(&t, x, cy - t.h * 0.5, c);
                t.w
            }
            None => 0.0,
        }
    }

    /// Text centred on (cx, cy).
    pub fn text_c(&mut self, s: &str, cx: f32, cy: f32, size: f32, weight: u16, c: C, maxw: f32) -> f32 {
        match self.tx.layout(s, size, weight, maxw) {
            Some(t) => {
                self.draw(&t, cx - t.w * 0.5, cy - t.h * 0.5, c);
                t.w
            }
            None => 0.0,
        }
    }

    /// Text right-aligned to `rx`, vertically centred.
    pub fn text_r(&mut self, s: &str, rx: f32, cy: f32, size: f32, weight: u16, c: C, maxw: f32) -> f32 {
        match self.tx.layout(s, size, weight, maxw) {
            Some(t) => {
                self.draw(&t, rx - t.w, cy - t.h * 0.5, c);
                t.w
            }
            None => 0.0,
        }
    }

    /// Icon glyph centred on (cx, cy) by its ink box, with the soft 1 px shadow icons on glass get.
    pub fn icon(&mut self, g: char, cx: f32, cy: f32, size: f32, c: C) {
        if let Some(t) = self.tx.icon_layout(g, size) {
            let x = cx - t.ink.0;
            let y = cy - t.ink.1;
            let sh = self.shadow_color().with_a(0.18 + 0.2 * self.pal.dark);
            self.draw(&t, x, y + 1.0, sh.a(c.a));
            self.draw(&t, x, y, c);
        }
    }

    /// Icon without the shadow (inside solid fills).
    pub fn icon_flat(&mut self, g: char, cx: f32, cy: f32, size: f32, c: C) {
        if let Some(t) = self.tx.icon_layout(g, size) {
            self.draw(&t, cx - t.ink.0, cy - t.ink.1, c);
        }
    }
}
