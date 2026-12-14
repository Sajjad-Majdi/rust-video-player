//! The music view: the cover, the words of the song and its real sound on one stage.
//!
//! The room is lit by the song. Everything soft (the colours of the cover, the glow behind it, its wide shadow and the
//! light along the sound) is one tiny picture that is computed here and stretched over the window, so a frame costs the
//! same in a small window and in 4K. On top of it are only the cover, short rounded strokes and text.

use std::sync::Arc;

use rust_video_player::{display_title, CoverArt, PlayMode, Spectrum, BANDS};

use super::anim::{ease, Clock, Ease, Tween};
use super::gfx::{ic, P, TWO_LINE, W_REG, W_SEMI};
use super::theme::{Pal, BLACK, C, WHITE};
use super::{Swap, R};
use crate::ui_api::UiData;
use rust_video_player::PlayerState;

/// Points of the sound line from the low to the high notes.
const N: usize = 64;
/// The sound leaves the cover and needs this long to reach the end of the line.
const TRAVEL: f64 = 0.28;
/// Size of the light picture.
const GW: usize = 96;
const GH: usize = 54;
/// Name and cover of a new song are waited for this long, then the view goes on without them.
const GRACE: f64 = 0.3;
/// Pace of the picture while music plays (the spectrum has 30 frames a second).
const PACE: f64 = 0.030;
/// Side of a cover that is made here.
const MADE: usize = 384;

pub fn mode_icon(m: PlayMode) -> char {
    match m {
        PlayMode::RepeatAll => ic::REPEAT_ALL,
        PlayMode::RepeatOne => ic::REPEAT_ONE,
        PlayMode::Shuffle => ic::SHUFFLE,
    }
}

// ---------------------------------------------------------------- position

/// The place in the song between two messages of the engine: runs on with the speed and leans softly to every new value.
#[derive(Default)]
pub struct PosClock {
    raw: f64,
    base: f64,
    t: f64,
    rate: f64,
}

impl PosClock {
    /// `rate` is the speed, 0 while nothing plays.
    pub fn sync(&mut self, raw: f64, rate: f64, now: f64) {
        if raw == self.raw && rate == self.rate {
            return;
        }
        let at = self.at(now);
        let off = raw - at;
        self.base = if off.abs() > 0.35 || (rate == 0.0 && raw != self.raw) { raw } else { at + off * 0.15 };
        self.raw = raw;
        self.rate = rate;
        self.t = now;
    }

    pub fn at(&self, now: f64) -> f64 {
        // Without news for a second the sound itself waits.
        self.base + (now - self.t).clamp(0.0, 1.0) * self.rate
    }
}

// ---------------------------------------------------------------- colours

/// Colours of the stage, made from the cover for the light or dark theme.
#[derive(Clone, Copy)]
struct Tones {
    base: C,
    blobs: [C; 3],
    glow: C,
    near: C,
    far: C,
}

/// A dark yellow is an olive smear: warm ones lean to amber, the green ones to real green.
fn deep(h: f32) -> f32 {
    match h {
        h if (0.85..2.0).contains(&h) => 0.85 + 1.45 * ((h - 0.85) / 1.45).powf(3.5),
        h if (2.0..2.6).contains(&h) => 2.6 - (2.6 - h) * 0.3,
        h => h,
    }
}

impl Tones {
    fn new(colors: [u32; 3], pal: &Pal) -> Tones {
        let tint = pal.accent.lch().2;
        let [a, b, d] = colors.map(|h| {
            let (l, c, h) = C::hex(h).lch();
            // A grey cover takes a breath of the theme colour.
            if c < 0.025 {
                (l, 0.03, tint)
            } else {
                (l, c, h)
            }
        });
        let t = |v: (f32, f32, f32), l: f32, k: f32, max: f32| C::from_lch(l, (v.1 * k).min(max), if l < 0.65 { deep(v.2) } else { v.2 });
        if pal.dark > 0.5 {
            Tones {
                base: t(a, 0.19, 0.45, 0.045).mix(pal.base, 0.35),
                blobs: [t(a, 0.40, 0.9, 0.11), t(b, 0.36, 0.9, 0.11), t(d, 0.33, 0.9, 0.10)],
                glow: t(a, 0.60, 1.1, 0.15),
                near: t(a, 0.84, 1.0, 0.12),
                far: t(b, 0.76, 1.0, 0.12),
            }
        } else {
            Tones {
                base: t(a, 0.94, 0.25, 0.025).mix(pal.base, 0.35),
                blobs: [t(a, 0.83, 0.75, 0.09), t(b, 0.86, 0.75, 0.085), t(d, 0.88, 0.75, 0.075)],
                glow: t(a, 0.79, 1.0, 0.12),
                near: t(a, 0.50, 1.1, 0.17),
                far: t(b, 0.58, 1.1, 0.16),
            }
        }
    }

    fn lerp(&self, o: &Tones, t: f32) -> Tones {
        Tones {
            base: self.base.lerp(o.base, t),
            blobs: [0, 1, 2].map(|i| self.blobs[i].lerp(o.blobs[i], t)),
            glow: self.glow.lerp(o.glow, t),
            near: self.near.lerp(o.near, t),
            far: self.far.lerp(o.far, t),
        }
    }
}

// ---------------------------------------------------------------- a cover for songs without one

fn seed_of(s: &str) -> u64 {
    let mut h = s.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    h ^= h >> 29;
    h.wrapping_mul(0xbf58_476d_1ce4_e5b9) ^ (h >> 32)
}

/// Calm abstract picture from the colour of the theme; the name decides its hues, its shapes and where they are, so every
/// song has its own one and keeps it.
fn make_cover(id: u64, seed: u64, pal: &Pal) -> CoverArt {
    let r = |i: u32| (seed >> (i * 8) & 255) as f32 / 255.0;
    let side = if seed & 1 == 0 { 1.0 } else { -1.0 };
    let h1 = pal.accent.lch().2 + (r(1) - 0.5) * 1.6;
    let (h2, h3) = (h1 + side * (0.5 + 0.8 * r(2)), h1 - side * (0.4 + 0.6 * r(3)));
    let d = pal.dark;
    let l = |dark: f32, light: f32| light + (dark - light) * d;
    let c1 = C::from_lch(l(0.30, 0.46), 0.11, deep(h1));
    let c2 = C::from_lch(l(0.56, 0.68), 0.14, deep(h2));
    let c3 = C::from_lch(l(0.80, 0.87), 0.10, h3);

    let s = MADE as f32;
    let cover = |d: f32| (d * s + 0.5).clamp(0.0, 1.0);
    let over = |a: C, b: C, k: f32| a.lerp(b, k);
    let kind = (seed >> 33) % 3;
    let (ox, oy) = (if side > 0.0 { 0.66 + 0.16 * r(4) } else { 0.18 + 0.16 * r(4) }, 0.24 + 0.2 * r(5));
    let mut bgra = Vec::with_capacity(MADE * MADE * 4);
    for py in 0..MADE {
        let y = (py as f32 + 0.5) / s;
        for px in 0..MADE {
            let x = (px as f32 + 0.5) / s;
            let col = match kind {
                // A record that leaves the picture, light turning on its grooves.
                0 => {
                    let mut col = c1.lerp(c2, (x * 0.35 + y * 0.65).powf(1.3));
                    let (dx, dy) = (x - ox, y - oy);
                    let q = (dx * dx + dy * dy).sqrt();
                    col = over(col, BLACK, 0.22 * (1.0 - ((q - 0.56) / 0.16).clamp(0.0, 1.0)).powi(2));
                    let disc = c1.lerp(c2, 0.18);
                    let groove = 0.5 + 0.5 * (q * 190.0).cos();
                    let shine = ((dx * 0.6 - dy * 0.8) * (dx * 0.8 + dy * 0.6) / (q * q + 1e-4)).abs() * 2.0;
                    let disc = disc.lerp(c3, 0.05 + 0.10 * groove + 0.30 * shine.powi(3));
                    col = over(col, disc, cover(0.56 - q));
                    col = over(col, c3.lerp(c2, (y - oy) * 2.2 + 0.4), cover(0.19 - q));
                    over(col, c1, cover(0.022 - q))
                }
                // Suns in a row, each one glowing through the next.
                1 => {
                    let mut col = c1.lerp(c2, y * y * 0.55);
                    for i in 0..4 {
                        let k = i as f32 / 3.0;
                        let (cx, cy, rad) = (ox + (0.5 - ox) * 1.9 * k, oy + 0.02 + (0.62 - oy) * 1.1 * k, 0.40 - 0.10 * k);
                        let q = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
                        let sun = c2.lerp(c3, ((cy + rad - y) / (2.0 * rad)).clamp(0.0, 1.0));
                        col = over(col, c3, 0.10 * (1.0 - ((q - rad) / 0.2).clamp(0.0, 1.0)).powi(2));
                        col = over(col, sun, cover(rad - q) * (0.34 + 0.22 * k));
                    }
                    col
                }
                // Waves, the near ones darker.
                _ => {
                    let mut col = c3.lerp(c2, (y * 1.5).min(1.0));
                    let q = ((x - ox).powi(2) + (y - oy).powi(2)).sqrt();
                    col = over(col, c3.lerp(WHITE, 0.35), cover(0.13 - q) * 0.85);
                    for i in 0..6 {
                        let k = i as f32 / 5.0;
                        let f = 1.1 + 0.5 * r(6) - 0.10 * i as f32;
                        let w = ((x * f + r(7) + i as f32 * 0.31) * std::f32::consts::TAU).sin();
                        let top = 0.36 + 0.115 * i as f32 + (0.075 - 0.006 * i as f32) * w;
                        let wave = c2.lerp(c1, 0.15 + 0.85 * k).lerp(c3, 0.30 * (1.0 - ((y - top) / 0.13).clamp(0.0, 1.0)).powi(2));
                        col = over(col, wave, cover(y - top));
                    }
                    col
                }
            };
            let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            bgra.extend_from_slice(&[q(col.b), q(col.g), q(col.r), 255]);
        }
    }
    CoverArt { id, width: MADE as u32, height: MADE as u32, bgra, colors: [c2.rgb(), c1.lerp(c2, 0.35).rgb(), c3.rgb()] }
}

// ---------------------------------------------------------------- layout

/// Where everything is for one shape of the stage.
#[derive(Clone, Copy, Default)]
struct Lay {
    /// Middle of the cover and the side of the square it fills.
    cx: f32,
    cy: f32,
    s: f32,
    /// Column of the words.
    tx: f32,
    tw: f32,
    ty: f32,
    /// Text sizes: title, artist, album, lyric.
    size: [f32; 4],
    /// Top of the lyric.
    ly: f32,
    /// Sound line under the words: middle and half height.
    sy: f32,
    sh: f32,
}

impl Lay {
    /// Cover above the words (`side` false), or beside them in a wide and low window.
    /// `tall` is the height of the words in title sizes, `lyric` and `strip` how much of those two is there (0..1).
    fn new(a: R, side: bool, tall: f32, lyric: f32, strip: f32) -> Lay {
        let half = |v: f32| (v * 2.0).round() * 0.5;
        if side {
            let s0 = (a.h * 0.80).min(a.w * 0.36).min(460.0);
            let k = (s0 / 210.0).clamp(0.6, 1.5);
            let size = [(25.0 * k).clamp(16.0, 34.0), (15.0 * k).clamp(12.5, 20.0), (13.0 * k).clamp(11.5, 17.0), (16.0 * k).clamp(13.0, 22.0)].map(half);
            let m = (a.w * 0.05).clamp(18.0, 90.0);
            let gap = (28.0 * k).max(18.0);
            let (th, lh, sh) = (tall * size[0], lyric * (size[3] * TWO_LINE * 2.0 + 8.0 * k), strip * (a.h * (0.26 - 0.08 * lyric)).clamp(24.0, 100.0));
            let cx = a.x + m + s0 * 0.5;
            let tx = cx + s0 * 0.5 + gap;
            let top = a.cy() - (th + lh + sh) * 0.5;
            Lay { cx, cy: a.cy(), s: s0, tx, tw: (a.r() - m - tx).max(60.0), ty: top, size, ly: top + th + 8.0 * k, sy: top + th + lh + sh * 0.58, sh: sh * 0.39 }
        } else {
            let s0 = (a.h * 0.57).min(a.w * 0.72).min(660.0);
            let k = (s0 / 330.0).clamp(0.6, 1.5);
            let size = [(28.0 * k).clamp(16.0, 40.0), (16.5 * k).clamp(12.5, 23.0), (13.5 * k).clamp(11.5, 18.0), (18.0 * k).clamp(13.0, 26.0)].map(half);
            let g = 22.0 * k;
            let (th, lh, sh) = (tall * size[0], lyric * (size[3] * TWO_LINE * 1.5 + 14.0 * k), strip * (a.h * 0.20).clamp(30.0, 150.0));
            let s = s0.min(a.h - th - lh - sh - g - 30.0 * k).max(48.0);
            let top = a.y + (a.h - s - g - th - lh - sh) * 0.48;
            let tw = (a.w - 36.0).min((s * 2.4).max(440.0));
            let ty = top + s + g;
            Lay { cx: a.cx(), cy: top + s * 0.5, s, tx: a.cx() - tw * 0.5, tw, ty, size, ly: ty + th + 14.0 * k, sy: ty + th + lh + sh * 0.54, sh: sh * 0.46 }
        }
    }

    /// The low window is better used with the cover on the left.
    fn wants_side(a: R, tall: f32, lyric: f32) -> bool {
        let (st, si) = (Lay::new(a, false, tall, lyric, 0.0), Lay::new(a, true, tall, lyric, 1.0));
        st.s < si.s * 0.68
    }

    fn lerp(&self, o: &Lay, t: f32) -> Lay {
        let f = |a: f32, b: f32| a + (b - a) * t;
        Lay {
            cx: f(self.cx, o.cx),
            cy: f(self.cy, o.cy),
            s: f(self.s, o.s),
            sy: f(self.sy, o.sy),
            sh: f(self.sh, o.sh),
            // The words are hidden in the middle of the way and change sides there.
            ..if t < 0.5 { *self } else { *o }
        }
    }
}

// ---------------------------------------------------------------- the view

pub struct Env<'a> {
    /// Width that an open side panel takes.
    pub shift: f32,
    /// Margin of the control bar.
    pub bar_m: f32,
    pub chrome: bool,
    pub spectrum: Option<&'a Spectrum>,
    pub pos: f64,
    pub speed: f64,
}

pub struct Music {
    /// The stage is there (0..1).
    pub on: Tween,
    serial: u64,
    changed: f64,
    /// The cover / the words of this song are not known yet.
    wait_cover: bool,
    wait_words: bool,
    /// 1 the next song (comes from the right), -1 the one before, 0 the first one (rises).
    dir: f32,
    near: [String; 2],
    near_i: Option<usize>,

    /// Title, artist, album.
    words: [Swap; 3],
    words_at: f64,
    gone: [String; 3],
    gone_at: f64,
    /// Title lines, artist and album of the words on stage.
    lines: Tween,
    have: [Tween; 2],
    tall: Tween,

    cover: Option<Arc<CoverArt>>,
    old: Option<Arc<CoverArt>>,
    cover_at: f64,
    slide: bool,
    /// How the old cover was drawn when it got replaced.
    old_from: (f32, f32),
    cover_now: (f32, f32),
    hop_at: f64,

    tones: [Tones; 2],
    tones_tw: Tween,
    tones_key: (u64, u64),

    live: Tween,
    bars: [f32; N],
    pulse: f32,
    energy: f32,
    slow: f32,
    peak: f32,
    last: f64,
    phase: f64,
    pub pos: PosClock,

    lyric: Swap,
    lyric_raw: String,
    lyric_tw: Tween,
    side: Tween,
    strip: Tween,
    room: Tween,
    win: (f32, f32),
    px: Vec<u16>,
    /// Middle of the cover, for the play / pause flash and the loading ring.
    pub middle: (f32, f32),
}

impl Music {
    pub fn new() -> Music {
        let none = Tones { base: BLACK, blobs: [BLACK; 3], glow: BLACK, near: WHITE, far: WHITE };
        Music {
            on: Tween::new(0.0),
            serial: u64::MAX,
            changed: 0.0,
            wait_cover: false,
            wait_words: false,
            dir: 0.0,
            near: Default::default(),
            near_i: None,
            words: Default::default(),
            words_at: -10.0,
            gone: Default::default(),
            gone_at: -10.0,
            lines: Tween::new(1.0),
            have: [Tween::new(0.0); 2],
            tall: Tween::new(3.0),
            cover: None,
            old: None,
            cover_at: -10.0,
            slide: false,
            old_from: (0.0, 0.0),
            cover_now: (0.0, 0.0),
            hop_at: -10.0,
            tones: [none; 2],
            tones_tw: Tween::new(1.0),
            tones_key: (0, 0),
            live: Tween::new(0.0),
            bars: [0.0; N],
            pulse: 0.0,
            energy: 0.0,
            slow: 0.0,
            peak: 0.5,
            last: 0.0,
            phase: 0.0,
            pos: PosClock::default(),
            lyric: Swap::default(),
            lyric_raw: String::new(),
            lyric_tw: Tween::new(0.0),
            side: Tween::new(0.0),
            strip: Tween::new(0.0),
            room: Tween::new(1.0),
            win: (0.0, 0.0),
            px: Vec::new(),
            middle: (0.0, 0.0),
        }
    }

    /// Takes over what the host knows. `pal` is the theme that is being shown (or on its way).
    pub fn sync(&mut self, st: &PlayerState, data: &UiData, pal: &Pal, from_start: bool, now: f64) {
        self.pos.sync(st.position, if st.is_playing() { st.speed } else { 0.0 }, now);
        let on = st.music && st.has_media();
        if !on {
            if !st.has_media() {
                self.on.snap(0.0);
            }
            self.on.out(0.0, now, 0.3);
            self.live.out(0.0, now, 0.3);
            self.serial = u64::MAX;
            return;
        }
        let fresh = self.on.target() < 0.5;
        if fresh {
            if from_start {
                self.on.snap(1.0);
            } else {
                self.on.out(1.0, now, 0.35);
            }
        }
        if data.open_serial != self.serial {
            self.serial = data.open_serial;
            let name = st.path.as_deref().map(|p| display_title(std::path::Path::new(p))).unwrap_or_else(|| st.title.clone());
            self.dir = if fresh {
                0.0
            } else if name == self.near[0] {
                1.0
            } else if name == self.near[1] || matches!((st.playlist_index, self.near_i), (Some(a), Some(b)) if a < b) {
                -1.0
            } else {
                1.0
            };
            if fresh {
                (self.cover, self.old) = (None, None);
                // Until the cover is known the stage has the colours of the theme.
                self.tones = [Tones::new([pal.accent.rgb(), pal.blobs[0].rgb(), pal.blobs[1].rgb()], pal); 2];
                self.tones_key = (0, 0);
                self.words = Default::default();
                self.gone = Default::default();
            } else {
                // Skipped before its words came: the ones before are already on their way out.
                if !self.wait_words {
                    self.gone = [0, 1, 2].map(|i| self.words[i].cur.clone());
                    self.gone_at = now;
                }
                self.words = Default::default();
            }
            self.changed = now;
            (self.wait_cover, self.wait_words) = (true, true);
        }
        for (mine, new) in self.near.iter_mut().zip([data.next_title, data.prev_title]) {
            let new = new.unwrap_or("");
            if mine != new {
                *mine = new.to_string();
            }
        }
        self.near_i = st.playlist_index;

        let mv = data.music;
        let late = now - self.changed >= GRACE;
        let ours = mv.serial == data.open_serial;
        let listed = st.playlist_index.and_then(|i| mv.tracks.get(i)).filter(|t| !t.title.is_empty());
        let track = if ours && !mv.track.title.is_empty() { Some(&mv.track) } else { listed };
        if track.is_some() || late {
            let w = match track {
                Some(t) => [t.title.as_str(), t.artist.as_str(), t.album.as_str()],
                None => [st.title.as_str(), "", ""],
            };
            let enter = std::mem::take(&mut self.wait_words);
            if enter {
                // The old words go first.
                self.words_at = now.max(self.gone_at + 0.13);
            }
            for i in 0..3 {
                if enter {
                    self.words[i] = Swap { cur: w[i].to_string(), prev: String::new(), at: -10.0 };
                } else {
                    self.words[i].set(w[i], now);
                }
                if i > 0 {
                    let to = if w[i].is_empty() { 0.0 } else { 1.0 };
                    if enter {
                        self.have[i - 1].snap(to);
                    } else {
                        self.have[i - 1].out(to, now, 0.3);
                    }
                }
            }
        }

        let own = mv.cover.as_ref().filter(|_| ours);
        if let Some(c) = own {
            self.set_cover(c.clone(), now);
        } else if (ours && mv.cover_done) || late {
            let seed = seed_of(st.path.as_deref().unwrap_or(&st.title));
            let id = seed ^ pal.accent.key().rotate_left(17) ^ pal.base.key() ^ 1;
            if self.cover.as_ref().map(|c| c.id) != Some(id) {
                self.set_cover(Arc::new(make_cover(id, seed, pal)), now);
            } else {
                self.wait_cover = false;
            }
        }
        if let Some(c) = &self.cover {
            let key = (c.id, pal.accent.key() ^ pal.base.key().rotate_left(32));
            if key != self.tones_key {
                let to = Tones::new(c.colors, pal);
                self.tones[0] = if fresh { to } else { self.tones_at(now) };
                self.tones[1] = to;
                self.tones_tw.snap(0.0);
                self.tones_tw.to(1.0, now, if key.0 == self.tones_key.0 { 0.3 } else { 0.8 }, Ease::InOut);
                self.tones_key = key;
            }
        }

        // It comes to rest slower than it wakes up.
        let play = st.is_playing();
        self.live.out(if play { 1.0 } else { 0.0 }, now, if play { 0.45 } else { 0.7 });

        let has_lyrics = st.subtitle_tracks.iter().any(|t| t.selected || t.selected_top) || data.sub_text.iter().any(|t| !t.is_empty());
        self.lyric_tw.out(if has_lyrics { 1.0 } else { 0.0 }, now, 0.35);
        let raw = data.sub_text.iter().find(|t| !t.is_empty()).map(String::as_str).unwrap_or("");
        if raw != self.lyric_raw {
            self.lyric_raw = raw.to_string();
            let line: Vec<String> = super::subs::parse(raw).0.iter().map(|l| l.text.trim().to_string()).collect();
            self.lyric.set(&line.join(" "), now);
        }
    }

    fn tones_at(&self, now: f64) -> Tones {
        self.tones[0].lerp(&self.tones[1], self.tones_tw.at(now))
    }

    fn set_cover(&mut self, c: Arc<CoverArt>, now: f64) {
        let first = std::mem::take(&mut self.wait_cover);
        if self.cover.as_ref().map(|o| o.id) == Some(c.id) {
            // The next song of the same album: the cover stays and only nods.
            if first {
                self.hop_at = now;
            }
            return;
        }
        self.old = self.cover.replace(c);
        self.old_from = self.cover_now;
        self.cover_at = now;
        self.slide = first;
    }

    /// Text of the title tab.
    pub fn tab_title(&self, width: f32) -> Option<String> {
        let [t, a, _] = [0, 1, 2].map(|i| self.words[i].cur.as_str());
        if t.is_empty() {
            return None;
        }
        // Both names when they have room; the title alone says more than half of each.
        let fits = !a.is_empty() && ((t.chars().count() + a.chars().count()) as f32) * 7.5 < width * 0.42;
        Some(if fits { format!("{} - {}", a, t) } else { t.to_string() })
    }

    // ------------------------------------------------------------ sound

    fn bar(&self, u: f32) -> f32 {
        let x = u.clamp(0.0, 1.0) * (N - 1) as f32;
        let i = (x as usize).min(N - 2);
        self.bars[i] + (self.bars[i + 1] - self.bars[i]) * (x - i as f32)
    }

    /// Reads the spectrum at the place that is heard now. Returns whether anything still moves.
    fn listen(&mut self, e: &Env, live: f32, now: f64) -> bool {
        let dt = (now - self.last).clamp(0.0, 0.1) as f32;
        self.last = now;
        let mut to = [0.0f32; N];
        let (mut bass, mut all) = (0.0, 0.0);
        if let Some(sp) = e.spectrum.filter(|_| live > 0.001) {
            let mut l = [0.0f32; BANDS];
            const PART: usize = N / 8;
            for k in 0..8 {
                // Far from the cover is a moment ago.
                let ago = (k as f64 + 0.5) / 8.0 * TRAVEL * e.speed;
                sp.levels((e.pos - ago).max(0.0), &mut l);
                for i in k * PART..(k + 1) * PART {
                    let x = i as f32 / (N - 1) as f32 * (BANDS - 1) as f32;
                    let b = (x as usize).min(BANDS - 2);
                    to[i] = l[b] + (l[b + 1] - l[b]) * (x - b as f32);
                }
            }
            sp.levels(e.pos, &mut l);
            bass = l[1..7].iter().sum::<f32>() / 6.0;
            all = l.iter().sum::<f32>() / BANDS as f32;
            let top = to.iter().fold(0.0f32, |a, b| a.max(*b));
            // A quiet song moves as much as a loud one.
            self.peak = (self.peak * (-dt / 7.0).exp()).max(top).max(0.35);
        }
        let fall = |rate: f32| 1.0 - (-dt * rate).exp();
        let (up, down) = (fall(34.0), fall(10.0));
        let mut most = 0.0f32;
        for i in 0..N {
            let (a, b) = (to[i.saturating_sub(1)], to[(i + 1).min(N - 1)]);
            let v = ((a + to[i] * 2.0 + b) * 0.25 / self.peak).powf(1.7) * live;
            self.bars[i] += (v - self.bars[i]) * if v > self.bars[i] { up } else { down };
            most = most.max(self.bars[i]);
        }
        // A beat is bass above its usual level.
        self.slow += (bass - self.slow) * fall(1.4);
        let beat = (((bass - self.slow) / self.peak).max(0.0) * 2.6 + 0.25 * bass / self.peak).min(1.0) * live;
        self.pulse += (beat - self.pulse) * if beat > self.pulse { fall(28.0) } else { fall(7.0) };
        self.energy += (all / self.peak * live - self.energy) * fall(5.0);
        self.phase += (dt * live * (0.35 + 0.9 * self.energy)) as f64;
        most > 0.004 || self.pulse > 0.004 || self.energy > 0.01
    }

    /// Short rounded strokes from `x0` outwards; at rest a row of dots.
    #[allow(clippy::too_many_arguments)]
    fn strokes(&self, p: &P, t: &Tones, x0: f32, dir: f32, len: f32, y: f32, amp: f32, k: f32) {
        let (step, w) = (10.5 * k, 4.2 * k);
        let n = (len / step) as usize;
        for i in 0..n {
            let u = (i as f32 + 0.5) / n as f32;
            let v = self.bar(u) * p.mot;
            let h = w + 2.0 * amp * v;
            let x = x0 + dir * (i as f32 + 0.5) * step;
            let fade = (1.0 - u).powf(0.8) * (0.34 + 0.62 * v.sqrt());
            p.fill_rr(x - w * 0.5, y - h * 0.5, w, h, w * 0.5, t.near.lerp(t.far, u).with_a(fade));
        }
    }

    // ------------------------------------------------------------ light

    /// The soft part of the picture. `cov` is the cover with how much of it is there, `line` the sound line as
    /// (middle x, gap to both sides, length to the left, to the right, y, half height, strength).
    fn light(&mut self, p: &mut P, t: &Tones, cov: (R, f32), lines: &[[f32; 7]]) {
        let (w, h) = (p.w, p.h);
        let big = (w * w + h * h).sqrt();
        let f = self.phase as f32;
        let (px, py) = (f * 0.31, f * 0.23);
        let dark = p.pal.dark;
        let (cr, ca) = cov;
        let beat = self.pulse * p.mot;
        // x, y, radius, strength, colour
        let spots = [
            (w * (0.14 + 0.07 * px.sin()), h * (0.16 + 0.10 * py.cos()), big * 0.52, 0.95, t.blobs[0]),
            (w * (0.90 - 0.08 * py.sin()), h * (0.26 + 0.12 * px.cos()), big * 0.48, 0.90, t.blobs[1]),
            (w * (0.52 + 0.16 * (px * 0.8).cos()), h * (1.02 - 0.07 * py.sin()), big * 0.50, 0.90, t.blobs[2]),
            (cr.cx(), cr.cy(), cr.w.max(cr.h) * (1.05 + 0.14 * beat), ca * (0.42 + 0.26 * self.energy + 0.24 * beat), t.glow),
        ];
        // Light along the sound: how high it is over every column.
        let mut cols = [[0.0f32; 3]; GW];
        for (gx, col) in cols.iter_mut().enumerate() {
            let x = (gx as f32 + 0.5) / GW as f32 * w;
            for l in lines {
                let (dx, len) = if x < l[0] { (l[0] - x - l[1], l[2]) } else { (x - l[0] - l[1], l[3]) };
                let u = dx.max(0.0) / len.max(1.0);
                if u < 1.0 && l[6] > 0.01 {
                    let v = self.bar(u) * p.mot;
                    *col = [l[4], 34.0 + 1.5 * l[5] * v, l[6] * v.sqrt() * (1.0 - u) * 0.50];
                }
            }
        }
        // Wide shadow of the cover, a little below it.
        let (sx, sy, sw, sh) = (cr.cx(), cr.cy() + cr.h * 0.07, cr.w * 0.5 + cr.h * 0.17, cr.h * 0.5 + cr.h * 0.17);
        let shadow = ca * (0.34 + 0.22 * dark) * (1.0 + 0.15 * beat);
        let shade = t.base.lerp(t.glow, 0.25).lerp(BLACK, 0.55 + 0.35 * dark);

        self.px.resize(GW * GH * 4, 0);
        for gy in 0..GH {
            let y = (gy as f32 + 0.5) / GH as f32 * h;
            for gx in 0..GW {
                let x = (gx as f32 + 0.5) / GW as f32 * w;
                let mut c = t.base;
                for (bx, by, r, k, col) in spots {
                    let d = ((x - bx) * (x - bx) + (y - by) * (y - by)) / (r * r);
                    if d < 1.0 {
                        c = c.lerp(col, (1.0 - d) * (1.0 - d) * k);
                    }
                }
                let [ly, lh, la] = cols[gx];
                if la > 0.0 {
                    let d = (y - ly) / lh;
                    let d = d * d;
                    if d < 1.0 {
                        c = c.lerp(t.glow, (1.0 - d) * (1.0 - d) * la);
                    }
                }
                let (qx, qy) = ((x - sx) / sw, (y - sy) / sh);
                let q = (qx * qx).powi(2) + (qy * qy).powi(2);
                if q < 1.0 {
                    c = c.lerp(shade, (1.0 - q) * (1.0 - q) * shadow);
                }
                let i = (gy * GW + gx) * 4;
                for (j, v) in [c.r, c.g, c.b, 1.0].into_iter().enumerate() {
                    self.px[i + j] = (v.clamp(0.0, 1.0) * 65535.0) as u16;
                }
            }
        }
        p.light(&self.px, GW as u32, GH as u32);
    }

    // ------------------------------------------------------------ frame

    pub fn draw(&mut self, p: &mut P, c: &Clock, e: &Env) {
        let on = self.on.get(c);
        if on <= 0.002 {
            if self.on.target() < 0.5 && (self.cover.take().is_some() | self.old.take().is_some()) {
                p.forget_covers();
            }
            return;
        }
        let now = c.now;
        if self.wait_cover || self.wait_words {
            c.wake_at(self.changed + GRACE + 0.001);
        }
        let live = self.live.get(c);
        let moves = self.listen(e, live, now);
        if p.mot > 0.5 && (moves || (live > 0.5 && e.spectrum.is_some())) {
            c.wake_at(now + PACE);
        } else if live > 0.5 && e.chrome {
            // The time goes on.
            c.wake_at(now + 0.1);
        }

        // The free part of the window; in full screen it grows when the bar is gone.
        self.room.to(if e.chrome { 1.0 } else { 0.0 }, now, 0.6, Ease::Out);
        let room = self.room.get(c);
        let top = 36.0 * room;
        let a = R::new(0.0, top, (p.w - e.shift).max(120.0), (p.h - top - (76.0 + e.bar_m) * room).max(60.0));

        // Shape of the stage. It glides when a panel opens; a window that is being resized is followed at once.
        let resized = self.win != (p.w, p.h);
        self.win = (p.w, p.h);
        let lyric = self.lyric_tw.get(c);
        let side_to = if Lay::wants_side(a, self.tall.target().max(1.0), self.lyric_tw.target()) { 1.0 } else { 0.0 };
        let around = (a.w - a.h.min(a.w) * 0.57) * 0.5;
        let strip_to = if around < 130.0 || side_to > 0.5 { 1.0 } else { 0.0 };
        for (t, to) in [(&mut self.side, side_to), (&mut self.strip, strip_to)] {
            if resized {
                t.snap(to);
            } else {
                t.to(to, now, 0.45, Ease::InOut);
            }
        }
        let (side, strip) = (self.side.get(c), self.strip.get(c));
        let tall = self.tall.get(c);
        let mut l = Lay::new(a, side > 0.5, tall, lyric, strip);
        if side > 0.001 && side < 0.999 {
            l = Lay::new(a, false, tall, lyric, strip).lerp(&Lay::new(a, true, tall, lyric, strip), side);
        }
        let words_a = if side > 0.0 && side < 1.0 { (2.0 * side - 1.0).abs() } else { 1.0 };
        let left = side > 0.5;
        self.middle = (l.cx, l.cy);

        p.push_alpha(on);
        self.draw_stage(p, c, a, &l, side, strip, live);
        p.push_alpha(words_a);
        // A low window has no room for the album and a lyric of two lines.
        let album = if left && a.h < 230.0 { 1.0 - lyric } else { 1.0 };
        self.draw_words(p, c, &l, left, resized, album);
        self.draw_lyric(p, c, &l, left, lyric);
        p.pop_alpha();
        p.pop_alpha();
    }

    /// Light, sound and covers.
    #[allow(clippy::too_many_arguments)]
    fn draw_stage(&mut self, p: &mut P, c: &Clock, a: R, l: &Lay, side: f32, strip: f32, live: f32) {
        let t = self.tones[0].lerp(&self.tones[1], self.tones_tw.get(c));
        // Covers are drawn in their own shape with the same area.
        let shape = |art: &CoverArt, s: f32| {
            let q = (art.width as f32 / art.height.max(1) as f32).clamp(0.5, 2.0).sqrt();
            let (w, h) = (s * q, s / q);
            let k = (s * 1.34 / w).min(1.0);
            (w * k, h * k)
        };
        // Paused: one step back. Every beat: a small push.
        let rest = 0.93 + 0.07 * live;
        let hop = (c.since(self.hop_at, 0.5) / 0.5).clamp(0.0, 1.0);
        let hop = (hop * std::f32::consts::PI).sin();
        let k = (1.0 + (rest - 1.0) * p.mot) * (1.0 + (0.022 * self.pulse - 0.05 * hop) * p.mot);

        let far = (a.w * 0.34).min(l.s * 1.25);
        let tt = (c.since(self.cover_at, 0.6) / 0.6).clamp(0.0, 1.0);
        let out = ease(Ease::Out, tt);
        let (nx, ny, na, nk) = if !self.slide {
            (0.0, 0.0, ease(Ease::InOut, tt), 1.0)
        } else if self.dir == 0.0 {
            (0.0, 34.0 * (1.0 - out), out, 0.90 + 0.10 * out)
        } else {
            (self.dir * far * (1.0 - out), 0.0, (out * 1.15).min(1.0), 0.88 + 0.12 * out)
        };
        // Its place is kept free before it is there.
        let w = l.s * k;
        let mut r = R::new(l.cx - w * 0.5, l.cy - w * 0.5, w, w);
        if let Some(art) = &self.cover {
            let (w, h) = shape(art, l.s * k * nk);
            r = R::new(l.cx + nx * p.mot - w * 0.5, l.cy + ny * p.mot - h * 0.5, w, h);
            self.cover_now = (na, nx);
        }
        // Where the sound line is: from both edges of the cover outwards, and under the words.
        let ks = (l.s / 330.0).clamp(0.62, 1.5);
        let gap = r.w * 0.5 + 22.0 * ks;
        let (wl, wr) = (l.cx - gap - a.x, a.r() - l.cx - gap);
        // While covers pass, the sound holds its breath.
        let calm = if self.slide && self.dir != 0.0 { (1.0 - tt / 0.2).max((tt - 0.4) / 0.6).clamp(0.0, 1.0) } else { 1.0 };
        let wings = (1.0 - strip) * calm * if wl.min(wr) > 40.0 { 1.0 } else { 0.0 };
        let mid = if side > 0.5 { l.tx } else { a.cx() };
        let (sl, sr) = if side > 0.5 { (1.0, l.tw) } else { (a.w * 0.5 - 14.0, a.w * 0.5 - 14.0) };
        let amp = l.s * 0.42;
        let lines = [[l.cx, gap, wl, wr, l.cy, amp, wings], [mid, 0.0, sl, sr, l.sy, l.sh, strip]];
        let cov_a = if self.cover.is_some() { if self.old.is_some() && !self.slide { 1.0 } else { na } } else { 0.0 };
        self.light(p, &t, (r, cov_a), &lines[..]);

        if wings > 0.01 {
            p.push_alpha(wings);
            self.strokes(p, &t, l.cx - gap, -1.0, wl, l.cy, amp, ks);
            self.strokes(p, &t, l.cx + gap, 1.0, wr, l.cy, amp, ks);
            p.pop_alpha();
        }
        if strip > 0.01 && l.sh > 4.0 {
            p.push_alpha(strip);
            let ks = (l.sh / 46.0).clamp(0.62, 1.3);
            if side <= 0.5 {
                self.strokes(p, &t, mid, -1.0, sl, l.sy, l.sh, ks);
            }
            self.strokes(p, &t, mid, 1.0, sr, l.sy, l.sh, ks);
            p.pop_alpha();
        }

        let round = |s: f32| (s * 0.052).clamp(9.0, 26.0);
        let edge = WHITE.with_a(0.10 + 0.16 * (1.0 - p.pal.dark));
        if let Some(art) = self.old.clone() {
            let (fa, fx) = self.old_from;
            let (w, h) = shape(&art, l.s * k * if self.slide { 1.0 - 0.10 * out } else { 1.0 });
            let x = if self.slide { fx + (-self.dir * far - fx) * out } else { fx };
            p.push_alpha(fa * if self.slide { 1.0 - ease(Ease::InOut, tt * 1.5) } else { 1.0 - (na - 0.6).max(0.0) * 2.5 });
            let o = R::new(l.cx + x * p.mot - w * 0.5, l.cy - h * 0.5, w, h);
            p.cover(&art, o.x, o.y, w, h, round(h));
            p.pop_alpha();
            if tt >= 1.0 {
                self.old = None;
            }
        }
        if let Some(art) = self.cover.clone() {
            p.push_alpha(na);
            // Close shadow; the wide one is part of the light.
            let shade = t.base.lerp(BLACK, 0.75);
            for i in 0..9 {
                let g = 0.5 + i as f32 * (0.9 + r.h * 0.0028);
                p.fill_rr(r.x - g * 0.7, r.y - g * 0.4 + 2.0, r.w + g * 1.4, r.h + g * 1.5, round(r.h) + g, shade.with_a(0.040 * (1.0 - i as f32 / 9.0)));
            }
            p.cover(&art, r.x, r.y, r.w, r.h, round(r.h));
            p.stroke_rr(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0, round(r.h) - 0.5, edge, 1.0);
            p.pop_alpha();
        }
    }

    fn draw_words(&mut self, p: &mut P, c: &Clock, l: &Lay, left: bool, resized: bool, album: f32) {
        let now = c.now;
        let hs = [l.size[0] * TWO_LINE, l.size[1] * 1.75, l.size[2] * 1.5];
        let lines = |p: &mut P, s: &str| {
            let t = p.tx.layout_two(s, l.size[0], W_SEMI, l.tw, !left);
            t.map(|t| (t.h / hs[0]).round().clamp(1.0, 2.0)).unwrap_or(1.0)
        };
        // Words that leave.
        let t = (c.since(self.gone_at, 0.26) / 0.26).clamp(0.0, 1.0);
        if t < 1.0 {
            let n = lines(p, &self.gone[0]);
            let mut y = l.ty;
            for i in 0..3 {
                let h = if i == 0 { hs[0] * n } else { hs[i] };
                if !self.gone[i].is_empty() {
                    p.push_alpha(1.0 - ease(Ease::InOut, t));
                    p.push_move(-self.dir * 54.0 * t * t, 0.0);
                    word(p, l, left, i, &self.gone[i], y, h);
                    p.pop();
                    p.pop_alpha();
                    y += h;
                }
            }
        }
        if self.wait_words {
            return;
        }
        let n = lines(p, &self.words[0].cur);
        if now - self.words_at < 0.02 || resized {
            self.lines.snap(n);
        } else {
            self.lines.out(n, now, 0.3);
        }
        let n = self.lines.get(c);
        let have = [self.have[0].get(c), self.have[1].get(c) * album];
        let full = (n * hs[0] + self.have[0].target() * hs[1] + self.have[1].target() * album * hs[2]) / l.size[0];
        let early = self.cover.is_none() || (self.dir == 0.0 && now - self.cover_at < 0.06);
        if resized || early {
            self.tall.snap(full);
        } else if (full - self.tall.target()).abs() > 0.05 {
            self.tall.out(full, now, 0.4);
        }
        let mut y = l.ty;
        for i in 0..3 {
            let (h, there) = if i == 0 { (hs[0] * n, 1.0) } else { (hs[i], have[i - 1]) };
            // One line after the other.
            let t = ((now - self.words_at - 0.05 * i as f64) / 0.45).clamp(0.0, 1.0) as f32;
            if t < 1.0 {
                c.keep();
            }
            let e = ease(Ease::Out, t);
            let w = &self.words[i];
            let s = if w.prev.is_empty() { 1.0 } else { (c.since(w.at, 0.3) / 0.3).clamp(0.0, 1.0) };
            p.push_alpha(e);
            p.push_move(self.dir * 54.0 * (1.0 - e), if self.dir == 0.0 { 18.0 * (1.0 - e) } else { 0.0 });
            if s < 1.0 {
                p.push_alpha(1.0 - s * 2.2);
                p.push_move(0.0, -6.0 * s);
                word(p, l, left, i, &w.prev, y, h);
                p.pop();
                p.pop_alpha();
            }
            let s = (if w.prev.is_empty() { 1.0 } else { ((s - 0.35) / 0.65).max(0.0) }).min(there);
            p.push_alpha(s);
            p.push_move(0.0, 6.0 * (1.0 - s));
            word(p, l, left, i, &w.cur, y, h);
            p.pop();
            p.pop_alpha();
            p.pop();
            p.pop_alpha();
            y += h * there;
        }
    }

    fn draw_lyric(&mut self, p: &mut P, c: &Clock, l: &Lay, left: bool, there: f32) {
        if there <= 0.01 {
            return;
        }
        let t = (c.since(self.lyric.at, 0.38) / 0.38).clamp(0.0, 1.0);
        let e = ease(Ease::Out, t);
        let col = p.pal.t1.mix(self.tones[1].near, 0.35);
        let h = l.size[3] * TWO_LINE;
        for (s, a, dy) in [(&self.lyric.prev, 1.0 - (t * 2.0).min(1.0), -12.0 * e), (&self.lyric.cur, e, 14.0 * (1.0 - e))] {
            if s.is_empty() || a <= 0.0 {
                continue;
            }
            if let Some(tl) = p.tx.layout_two(s, l.size[3], W_SEMI, l.tw, !left) {
                p.push_alpha(a * there);
                p.push_move(0.0, dy);
                // One line sits in the middle of the place for two.
                let y = l.ly + if left { 0.0 } else { (h * 1.5 - tl.h).max(0.0) * 0.5 };
                p.draw(&tl, l.tx, y, col);
                p.pop();
                p.pop_alpha();
            }
        }
    }

    /// Three levels for the small bars in the playlist.
    pub fn small_bars(&self) -> [f32; 3] {
        [0.06, 0.3, 0.6].map(|u| (self.bar(u) * 1.15).min(1.0))
    }
}

/// Line `i` (title, artist, album) in the box that starts at `y`.
fn word(p: &mut P, l: &Lay, left: bool, i: usize, s: &str, y: f32, h: f32) {
    if s.is_empty() {
        return;
    }
    let pal = p.pal;
    if i == 0 {
        if let Some(t) = p.tx.layout_two(s, l.size[0], W_SEMI, l.tw, !left) {
            p.draw(&t, l.tx, y, pal.t1);
        }
        return;
    }
    let (w, col) = if i == 1 { (W_SEMI, pal.t2.mix(pal.t1, 0.35)) } else { (W_REG, pal.t2) };
    if left {
        p.text_v(s, l.tx, y + h * 0.5, l.size[i], w, col, l.tw);
    } else {
        p.text_c(s, l.tx + l.tw * 0.5, y + h * 0.5, l.size[i], w, col, l.tw);
    }
}

#[cfg(test)]
mod tests {
    use super::super::theme;
    use super::*;

    #[test]
    fn the_position_runs_on_and_follows_seeks_speed_and_pause() {
        let mut p = PosClock::default();
        p.sync(10.0, 1.0, 100.0);
        assert!((p.at(100.4) - 10.4).abs() < 1e-9);
        // A small lag of the engine never moves it back.
        let before = p.at(100.5);
        p.sync(10.42, 1.0, 100.5);
        assert!((p.at(100.5) - before).abs() < 0.02 && p.at(100.52) > before - 0.01);
        // Double speed, then a seek, then a pause.
        p.sync(10.42, 2.0, 100.5);
        assert!((p.at(100.8) - p.at(100.5) - 0.6).abs() < 1e-9);
        p.sync(60.0, 2.0, 101.0);
        assert_eq!(p.at(101.0), 60.0);
        p.sync(60.0, 0.0, 101.1);
        assert_eq!(p.at(105.0), p.at(101.1));
        p.sync(5.0, 0.0, 106.0);
        assert_eq!(p.at(110.0), 5.0);
        // The engine is silent: the clock does not run away.
        p.sync(5.0, 1.0, 110.0);
        assert_eq!(p.at(140.0), 6.0);
    }

    #[test]
    fn a_song_comes_from_the_side_it_lies_on_and_waits_for_its_names() {
        use super::super::tests::{data, playing};
        let (s, k) = (Default::default(), rust_video_player::Keymap::default_keymap());
        let mut st = playing();
        (st.music, st.path, st.playlist_index) = (true, Some("C:\\m\\b.mp3".into()), Some(1));
        let mut d = data(&s, &k, 1);
        (d.prev_title, d.next_title) = (Some("a"), Some("c"));
        let mut m = Music::new();
        m.sync(&st, &d, &theme::FROST, true, 1.0);
        assert!(m.dir == 0.0 && m.wait_words, "the first one rises, and its name is not known yet");
        assert_eq!(m.tab_title(1000.0), None);
        m.sync(&st, &d, &theme::FROST, false, 1.0 + GRACE);
        assert_eq!(m.tab_title(1000.0).as_deref(), Some("a"), "after a moment the file name is shown");
        assert!(m.cover.is_some());

        // Shuffle: the next one lies before this one in the list, and still comes from the right.
        let mut open = |m: &mut Music, serial: u64, name: &str, i: usize, near: [&'static str; 2], now: f64| {
            (st.path, st.playlist_index) = (Some(format!("C:\\m\\{name}.mp3")), Some(i));
            let mut d = data(&s, &k, serial);
            (d.next_title, d.prev_title) = (Some(near[0]), Some(near[1]));
            m.sync(&st, &d, &theme::FROST, false, now);
            m.dir
        };
        assert_eq!(open(&mut m, 2, "c", 0, ["e", "b"], 3.0), 1.0);
        assert_eq!(open(&mut m, 3, "b", 1, ["c", "a"], 4.0), -1.0);
        // A click in the playlist: by the place in the list.
        assert_eq!(open(&mut m, 4, "z", 9, ["y", "x"], 5.0), 1.0);
        assert_eq!(open(&mut m, 5, "k", 4, ["l", "j"], 6.0), -1.0);
    }

    #[test]
    fn every_song_without_a_cover_gets_its_own_and_keeps_it() {
        let a = make_cover(1, seed_of("C:\\m\\one.mp3"), &theme::FROST);
        let b = make_cover(1, seed_of("C:\\m\\two.mp3"), &theme::FROST);
        assert_eq!(a, make_cover(1, seed_of("C:\\m\\one.mp3"), &theme::FROST));
        assert!(a.bgra != b.bgra);
        assert_eq!(a.bgra.len(), MADE * MADE * 4);
    }

    #[test]
    fn the_layout_fits_every_shape() {
        for (w, h) in [(480.0, 146.0), (560.0, 776.0), (960.0, 416.0), (1280.0, 596.0), (908.0, 596.0), (1920.0, 1080.0), (1280.0, 180.0), (480.0, 900.0)] {
            let a = R::new(0.0, 36.0, w, h);
            // Two title lines, artist, album and a lyric: the fullest stage.
            for (tall, lyric) in [(5.5, 1.0), (1.4, 0.0)] {
                let side = Lay::wants_side(a, tall, lyric);
                let l = Lay::new(a, side, tall, lyric, 1.0);
                assert!(l.cy - l.s * 0.5 >= a.y - 1.0 && l.cy + l.s * 0.5 <= a.b() + 1.0, "cover in {w}x{h}");
                assert!(l.cx - l.s * 0.5 >= 0.0 && l.tx >= 0.0 && l.tx + l.tw <= w + 0.5, "{w}x{h}");
                assert!(l.ty >= a.y - 8.0 && l.sy + l.sh <= a.b() + 8.0, "words in {w}x{h}: {} {}", l.ty, l.sy + l.sh);
            }
        }
        assert!(Lay::wants_side(R::new(0.0, 36.0, 480.0, 146.0), 4.0, 0.0));
        assert!(!Lay::wants_side(R::new(0.0, 36.0, 1280.0, 596.0), 4.0, 0.0));
    }
}
