//! The 7 themes (design section 7). Only colours change between themes; the layout never does.

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct C {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl C {
    pub const fn hex(h: u32) -> C {
        C {
            r: ((h >> 16) & 0xFF) as f32 / 255.0,
            g: ((h >> 8) & 0xFF) as f32 / 255.0,
            b: (h & 0xFF) as f32 / 255.0,
            a: 1.0,
        }
    }
    pub const fn hexa(h: u32, a: f32) -> C {
        let c = C::hex(h);
        C { r: c.r, g: c.g, b: c.b, a }
    }
    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> C {
        C { r, g, b, a }
    }
    /// Multiply the alpha.
    pub fn a(self, m: f32) -> C {
        C { a: self.a * m, ..self }
    }
    pub fn with_a(self, a: f32) -> C {
        C { a, ..self }
    }
    pub fn lerp(self, o: C, t: f32) -> C {
        C {
            r: self.r + (o.r - self.r) * t,
            g: self.g + (o.g - self.g) * t,
            b: self.b + (o.b - self.b) * t,
            a: self.a + (o.a - self.a) * t,
        }
    }
    /// Mix the colour part only (keeps own alpha).
    pub fn mix(self, o: C, t: f32) -> C {
        C {
            a: self.a,
            ..self.lerp(o, t)
        }
    }
    /// Lightness, chroma and hue as the eye sees them (OKLCH).
    pub fn lch(self) -> (f32, f32, f32) {
        let f = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        let (r, g, b) = (f(self.r), f(self.g), f(self.b));
        let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
        let a = 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s;
        let bb = 0.025_904_04 * l + 0.782_771_77 * m - 0.808_675_77 * s;
        (0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s, a.hypot(bb), bb.atan2(a))
    }
    /// The other way; a colour the screen cannot show gets less chroma, never another hue.
    pub fn from_lch(l: f32, c: f32, h: f32) -> C {
        let mut c = c;
        for _ in 0..12 {
            let (a, b) = (c * h.cos(), c * h.sin());
            let lms = [l + 0.396_337_78 * a + 0.215_803_76 * b, l - 0.105_561_346 * a - 0.063_854_17 * b, l - 0.089_484_18 * a - 1.291_485_5 * b].map(|v| v * v * v);
            let rgb = [
                4.076_741_7 * lms[0] - 3.307_711_6 * lms[1] + 0.230_969_94 * lms[2],
                -1.268_438 * lms[0] + 2.609_757_4 * lms[1] - 0.341_319_38 * lms[2],
                -0.004_196_086_3 * lms[0] - 0.703_418_6 * lms[1] + 1.707_614_7 * lms[2],
            ];
            if c < 0.002 || rgb.iter().all(|v| (-0.002..=1.002).contains(v)) {
                let f = |v: f32| {
                    let v = v.clamp(0.0, 1.0);
                    if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
                };
                return C::rgba(f(rgb[0]), f(rgb[1]), f(rgb[2]), 1.0);
            }
            c *= 0.85;
        }
        C::rgba(l, l, l, 1.0)
    }
    pub fn rgb(self) -> u32 {
        (self.key() >> 8) as u32
    }
    pub fn key(self) -> u64 {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u64;
        (q(self.r) << 24) | (q(self.g) << 16) | (q(self.b) << 8) | q(self.a)
    }
}

pub const WHITE: C = C::rgba(1.0, 1.0, 1.0, 1.0);
pub const BLACK: C = C::rgba(0.0, 0.0, 0.0, 1.0);

#[derive(Clone, Copy, Debug)]
pub struct Pal {
    /// 1.0 for dark themes, 0.0 for light (lerps during a theme cross-fade).
    pub dark: f32,
    pub base: C,
    pub blobs: [C; 3],
    /// Glass colour with its alpha (0.88 light, 0.82 dark).
    pub glass: C,
    pub raised: C,
    pub t1: C,
    pub t2: C,
    pub t3: C,
    pub accent: C,
    pub on_accent: C,
    pub hair: C,
    pub tip_bg: C,
    pub tip_fg: C,
    pub shade: C,
    pub stage: C,
    pub danger: C,
    pub boost: C,
}

pub const THEME_IDS: [&str; 7] = ["system", "frost", "sage", "blush", "midnight", "ember", "plum"];
pub const THEME_NAMES: [&str; 7] = ["System", "Frost", "Sage", "Blush", "Midnight", "Ember", "Plum"];

#[allow(clippy::too_many_arguments)]
const fn light(
    base: u32,
    blobs: [u32; 3],
    glass: u32,
    raised: u32,
    t: [u32; 3],
    accent: u32,
    on_accent: u32,
    hair: (u32, f32),
    tip: (u32, u32),
    shade: u32,
    stage: u32,
    danger: u32,
    boost: u32,
) -> Pal {
    Pal {
        dark: 0.0,
        base: C::hex(base),
        blobs: [C::hexa(blobs[0], 0.75), C::hexa(blobs[1], 0.75), C::hexa(blobs[2], 0.75)],
        glass: C::hexa(glass, 0.88),
        raised: C::hex(raised),
        t1: C::hex(t[0]),
        t2: C::hex(t[1]),
        t3: C::hex(t[2]),
        accent: C::hex(accent),
        on_accent: C::hex(on_accent),
        hair: C::hexa(hair.0, hair.1),
        tip_bg: C::hexa(tip.0, 0.92),
        tip_fg: C::hex(tip.1),
        shade: C::hexa(shade, 0.28),
        stage: C::hex(stage),
        danger: C::hex(danger),
        boost: C::hex(boost),
    }
}

#[allow(clippy::too_many_arguments)]
const fn dark(
    base: u32,
    blobs: [u32; 3],
    blob_a: f32,
    glass: u32,
    raised: u32,
    t: [u32; 3],
    accent: u32,
    on_accent: u32,
    hair: (u32, f32),
    tip: (u32, u32),
    shade: u32,
    stage: u32,
    danger: u32,
    boost: u32,
) -> Pal {
    Pal {
        dark: 1.0,
        base: C::hex(base),
        blobs: [C::hexa(blobs[0], blob_a), C::hexa(blobs[1], blob_a), C::hexa(blobs[2], blob_a)],
        glass: C::hexa(glass, 0.82),
        raised: C::hex(raised),
        t1: C::hex(t[0]),
        t2: C::hex(t[1]),
        t3: C::hex(t[2]),
        accent: C::hex(accent),
        on_accent: C::hex(on_accent),
        hair: C::hexa(hair.0, hair.1),
        tip_bg: C::hexa(tip.0, 0.96),
        tip_fg: C::hex(tip.1),
        shade: C::hexa(shade, 0.45),
        stage: C::hex(stage),
        danger: C::hex(danger),
        boost: C::hex(boost),
    }
}

pub const FROST: Pal = light(
    0xe9eef7,
    [0xc9d5f3, 0xd8cff3, 0xc6e6df],
    0xeef3fb,
    0xe3e9f4,
    [0x1a2133, 0x465068, 0x6d7790],
    0x3a52c4,
    0xf3f6fb,
    (0x1e376e, 0.12),
    (0x1a2133, 0xeef2fa),
    0x1a284b,
    0x0e1322,
    0xc2303c,
    0xa96200,
);

pub const SAGE: Pal = light(
    0xe6efe9,
    [0xc6e2d2, 0xdbe7c7, 0xcde2e6],
    0xeef5f0,
    0xdde8e1,
    [0x15241c, 0x42564a, 0x697d71],
    0x1f7a57,
    0xeff7f2,
    (0x144630, 0.13),
    (0x15241c, 0xeaf3ee),
    0x12301f,
    0x0b1510,
    0xc0363a,
    0xa3660a,
);

pub const BLUSH: Pal = light(
    0xf3e8ed,
    [0xf1ccdb, 0xe3d1f0, 0xf5dccd],
    0xf8eef3,
    0xecdbe3,
    [0x2a1720, 0x5e4550, 0x8a6f7a],
    0xb5305c,
    0xfbf0f4,
    (0x6e1e3c, 0.12),
    (0x2a1720, 0xf8ecf1),
    0x46192d,
    0x170d12,
    0xc62828,
    0xa8620a,
);

pub const MIDNIGHT: Pal = dark(
    0x0f1422,
    [0x1d2b55, 0x2a2152, 0x10383a],
    0.6,
    0x182033,
    0x222b41,
    [0xe6ebf5, 0xa8b2c8, 0x7a859c],
    0x8296ff,
    0x0f1422,
    (0xaabef0, 0.12),
    (0x2a3450, 0xeef2fa),
    0x05080f,
    0x070a12,
    0xff6b78,
    0xf0a64a,
);

pub const EMBER: Pal = dark(
    0x16110e,
    [0x3b2516, 0x3b1c1c, 0x2d2a14],
    0.8,
    0x231b15,
    0x2e241d,
    [0xf3e9df, 0xc7b6a6, 0x95847a],
    0xf2a24e,
    0x1d140d,
    (0xffd2aa, 0.10),
    (0x3a2d23, 0xf7eee5),
    0x0c0704,
    0x0a0705,
    0xff6f61,
    0xff7a59,
);

pub const PLUM: Pal = dark(
    0x141020,
    [0x2c1f4e, 0x3e1e40, 0x1d2552],
    0.8,
    0x1e1830,
    0x292141,
    [0xece6f7, 0xb4a9cb, 0x85799c],
    0xb48cff,
    0x160f24,
    (0xc8aaff, 0.12),
    (0x2e2546, 0xf1ecfa),
    0x08050f,
    0x08060e,
    0xff6b8a,
    0xf0a64a,
);

/// Resolve a theme id. Unknown ids (and the core's old default "dark") fall back sensibly.
pub fn palette(id: &str, system_dark: bool) -> Pal {
    match id {
        "frost" => FROST,
        "sage" => SAGE,
        "blush" => BLUSH,
        "midnight" | "dark" => MIDNIGHT,
        "ember" => EMBER,
        "plum" => PLUM,
        "system" => {
            if system_dark {
                MIDNIGHT
            } else {
                FROST
            }
        }
        _ => FROST,
    }
}

pub fn lerp_pal(a: &Pal, b: &Pal, t: f32) -> Pal {
    if t <= 0.0 {
        return *a;
    }
    if t >= 1.0 {
        return *b;
    }
    Pal {
        dark: a.dark + (b.dark - a.dark) * t,
        base: a.base.lerp(b.base, t),
        blobs: [
            a.blobs[0].lerp(b.blobs[0], t),
            a.blobs[1].lerp(b.blobs[1], t),
            a.blobs[2].lerp(b.blobs[2], t),
        ],
        glass: a.glass.lerp(b.glass, t),
        raised: a.raised.lerp(b.raised, t),
        t1: a.t1.lerp(b.t1, t),
        t2: a.t2.lerp(b.t2, t),
        t3: a.t3.lerp(b.t3, t),
        accent: a.accent.lerp(b.accent, t),
        on_accent: a.on_accent.lerp(b.on_accent, t),
        hair: a.hair.lerp(b.hair, t),
        tip_bg: a.tip_bg.lerp(b.tip_bg, t),
        tip_fg: a.tip_fg.lerp(b.tip_fg, t),
        shade: a.shade.lerp(b.shade, t),
        stage: a.stage.lerp(b.stage, t),
        danger: a.danger.lerp(b.danger, t),
        boost: a.boost.lerp(b.boost, t),
    }
}

/// Stage colour (letterbox and loading background) as 0xRRGGBB, for the host to give the engine
/// (mpv `background-color`), so the bars around the video match the theme.
pub fn stage_rgb(theme_id: &str, system_dark: bool) -> u32 {
    let c = palette(theme_id, system_dark).stage;
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    (q(c.r) << 16) | (q(c.g) << 8) | q(c.b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lch_goes_there_and_back() {
        for h in [0x3a52c4, 0xf2a24e, 0x1f7a57, 0x808080, 0x0f1422] {
            let (l, c, hue) = C::hex(h).lch();
            let b = C::from_lch(l, c, hue).rgb();
            for s in [16, 8, 0] {
                assert!(((b >> s & 255) as i32 - (h >> s & 255) as i32).abs() <= 2, "{h:06x} -> {b:06x}");
            }
        }
        // Too strong for a screen: the lightness stays.
        assert!((C::from_lch(0.8, 0.4, 4.6).lch().0 - 0.8).abs() < 0.03);
    }
}
