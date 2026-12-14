//! Plain text subtitles on the picture (bottom and top), and the settings controls for their look.

use super::anim::Clock;
use super::draw::{tw, SHEET_W, TAB_H};
use super::gfx::{SubLine, P, W_REG, W_SEMI};
use super::theme::{C, WHITE};
use super::*;
use rust_video_player::core::settings::{parse_color, MAX_SUBTITLE_DISTANCE};

/// Text colours, and backgrounds (0 = none).
pub const COLORS: [&str; 6] = ["#FFFFFF", "#FFE45C", "#FFEFD2", "#8FE6FF", "#A9F0A2", "#FFB6D2"];
pub const BACKS: [&str; 6] = ["", "#000000", "#3A4150", "#14264F", "#4A1630", "#FFFFFF"];
/// Sliders: opacity of the background, distance to the edge, default app volume.
pub const SL_OPACITY: u8 = 0;
pub const SL_DISTANCE: u8 = 1;
pub const SL_DEFAULT_VOL: u8 = 2;
/// How long an example stays on the picture after a change in the settings.
const SAMPLE_S: f64 = 2.5;
const SAMPLE: [&str; 2] = ["نمونه‌ی زیرنویس", "Subtitle example"];

/// Parts of the text size: the subtitle size of the settings is a line height, like in other players.
const EM: f32 = 0.64;
pub const LINE: f32 = 1.5;
pub const BASE: f32 = 1.04;
/// Free space above a capital letter and below the baseline part of a line (the ink is what keeps the distance).
const INK_TOP: f32 = 0.26;
const INK_BOTTOM: f32 = 0.22;

#[derive(Default)]
pub struct SubView {
    text: String,
    at: f64,
    /// The lines before, while they fade.
    old: String,
    lay: Option<Lay>,
    old_lay: Option<Lay>,
}

struct Lay {
    key: (String, u32, u32),
    lines: Vec<SubLine>,
    w: f32,
    h: f32,
}

/// One line of text with its italic parts (UTF-16 start, length).
#[derive(Debug, PartialEq, Default, Clone)]
pub struct Line {
    pub text: String,
    pub italic: Vec<(u32, u32)>,
}

/// Reads mpv's simple ASS text: `\N`, `\h`, `{\i1}`. Returns the lines and whether the text asks for the top (`\an8`).
pub fn parse(raw: &str) -> (Vec<Line>, bool) {
    let mut lines = Vec::new();
    let mut top = false;
    for event in raw.split('\n') {
        let mut cur = Line::default();
        let mut from: Option<u32> = None;
        let mut at = 0u32;
        let close = |cur: &mut Line, from: &mut Option<u32>, at: u32| {
            if let Some(s) = from.take().filter(|s| at > *s) {
                cur.italic.push((s, at - s));
            }
        };
        let mut it = event.chars().peekable();
        while let Some(ch) = it.next() {
            match ch {
                '{' => {
                    let tag: String = it.by_ref().take_while(|c| *c != '}').collect();
                    top |= ["\\an7", "\\an8", "\\an9"].iter().any(|t| tag.contains(t));
                    if tag.contains("\\i1") {
                        from.get_or_insert(at);
                    } else if tag.contains("\\i0") || tag.contains("\\r") {
                        close(&mut cur, &mut from, at);
                    }
                }
                '\\' if matches!(it.peek(), Some('N' | 'n')) => {
                    it.next();
                    let italic = from.is_some();
                    close(&mut cur, &mut from, at);
                    lines.push(std::mem::take(&mut cur));
                    at = 0;
                    from = italic.then_some(0);
                }
                '\\' if it.peek() == Some(&'h') => {
                    it.next();
                    cur.text.push(' ');
                    at += 1;
                }
                '\r' => {}
                c => {
                    cur.text.push(c);
                    at += c.len_utf16() as u32;
                }
            }
        }
        close(&mut cur, &mut from, at);
        lines.push(cur);
    }
    lines.retain(|l| !l.text.trim().is_empty());
    (lines, top)
}

impl S {
    /// A change of the look: show it on the picture even when nobody talks.
    pub(super) fn show_sub_sample(&mut self, now: f64) {
        self.sub_sample = now + SAMPLE_S;
    }

    pub(super) fn draw_subs(&mut self, p: &mut P, st: &PlayerState, data: &UiData, c: &Clock) {
        let now = c.now;
        let sample = now < self.sub_sample;
        if sample {
            c.wake_at(self.sub_sample);
        }
        let media = st.has_media();
        let mut want = [String::new(), String::new()];
        // In music the line is part of the stage.
        if media && !st.music {
            want = data.sub_text.clone();
            // A line that belongs to the top goes there when the place is free.
            if want[1].is_empty() && want[0].contains("\\an8") {
                want.swap(0, 1);
            }
        }
        for (w, s) in want.iter_mut().zip(SAMPLE) {
            if w.is_empty() && sample {
                *w = s.to_string();
            }
        }
        let mut views = std::mem::take(&mut self.sub_view);
        for (i, v) in views.iter_mut().enumerate() {
            if v.text != want[i] {
                v.old = std::mem::replace(&mut v.text, std::mem::take(&mut want[i]));
                v.old_lay = v.lay.take();
                v.at = now;
            }
            let t = (c.since(v.at, 0.12) / 0.12).clamp(0.0, 1.0);
            if t < 1.0 && !v.old.is_empty() {
                p.push_alpha(1.0 - t);
                self.draw_sub(p, data, c, i == 1, &v.old, &mut v.old_lay);
                p.pop_alpha();
            }
            if !v.text.is_empty() {
                p.push_alpha((t * 1.5).min(1.0));
                self.draw_sub(p, data, c, i == 1, &v.text, &mut v.lay);
                p.pop_alpha();
            }
        }
        self.sub_view = views;
    }

    fn draw_sub(&mut self, p: &mut P, data: &UiData, c: &Clock, top: bool, raw: &str, lay: &mut Option<Lay>) {
        let s = data.settings;
        // Beside an open side panel the text keeps to the free part of the picture.
        let area = p.w - self.sheet_shift.get(c) * (SHEET_W + 12.0);
        let em = s.subtitle_size as f32 * EM * p.h.min(area * 0.75) / 720.0;
        if em < 4.0 {
            return;
        }
        let maxw = (area * 0.9).max(60.0);
        let key = (raw.to_string(), (em * 8.0) as u32, maxw as u32);
        if lay.as_ref().map(|l| l.key != key).unwrap_or(true) {
            let lines: Vec<SubLine> = parse(raw).0.iter().filter_map(|l| p.tx.sub_line(&l.text, &l.italic, em, maxw)).collect();
            let w = lines.iter().map(|l| l.w).fold(0.0, f32::max);
            let h = lines.iter().map(|l| l.h).sum();
            *lay = Some(Lay { key, lines, w, h });
        }
        let Some(l) = lay.as_ref().filter(|l| !l.lines.is_empty()) else { return };

        let back = parse_color(&s.subtitle_back);
        let (px, py) = if back.is_some() { (0.55 * em, 0.26 * em) } else { (0.0, 0.0) };
        let ink_h = l.h - (INK_TOP + INK_BOTTOM) * em;
        let (bw, bh) = (l.w + 2.0 * px, ink_h + 2.0 * py);
        let dist = p.h * s.subtitle_distance / 100.0;
        let y = if top {
            // Under the title and the window buttons while they are there.
            dist.max((TAB_H + 8.0) * self.chrome_tw.get(c))
        } else {
            p.h - dist.max(self.sub_tw.get(c)) - bh
        };
        let cx = area * 0.5;
        if let Some(b) = back {
            p.fill_rr(cx - bw * 0.5, y, bw, bh, (0.34 * em).min(bh * 0.5), C::hex(b).with_a(s.subtitle_back_opacity as f32 / 100.0));
        }
        let col = C::hex(parse_color(&s.subtitle_color).unwrap_or(0xFFFFFF));
        let x = cx - maxw * 0.5;
        let mut ly = y + py - INK_TOP * em;
        for line in &l.lines {
            if back.is_none() {
                // Soft halo, then a solid outline.
                for (r, a, n) in [(0.11, 0.10, 12), (0.055, 0.85, 12)] {
                    for k in 0..n {
                        let t = k as f32 / n as f32 * std::f32::consts::TAU;
                        p.draw_sub_line(line, x + r * em * t.cos(), ly + r * em * t.sin() + 0.02 * em, C::hex(0x000000).with_a(a));
                    }
                }
            }
            p.draw_sub_line(line, x, ly, col);
            ly += line.h;
        }
    }

    // ------------------------------------------------------------ settings controls

    /// Round colour samples; the first background is "none".
    #[allow(clippy::too_many_arguments)]
    pub(super) fn swatches(&mut self, p: &mut P, c: &Clock, row_i: u8, colors: &[&str], cur: &str, right: f32, cy: f32, body: R, live: bool) {
        let pal = p.pal;
        let step = 32.0;
        for (i, hex) in colors.iter().enumerate() {
            let id = Id::Swatch(row_i, i as u8);
            let cx = right - 13.0 - (colors.len() - 1 - i) as f32 * step;
            let on = hex.eq_ignore_ascii_case(cur);
            let t = tw(&mut self.sel, id, if on { 1.0 } else { 0.0 });
            t.to(if on { 1.0 } else { 0.0 }, c.now, 0.28, if on { super::anim::Ease::Spring } else { super::anim::Ease::Out });
            let k = t.get(c);
            let (hv, pr) = self.hp(id, c);
            p.push_scale(1.0 + 0.08 * hv - 0.1 * pr, cx, cy);
            if k > 0.01 {
                p.stroke_circle(cx, cy, 10.0 + 3.5 * k, pal.accent.with_a(k.min(1.0)), 2.0);
            }
            match parse_color(hex) {
                Some(v) => p.fill_circle(cx, cy, 10.0, C::hex(v)),
                None => {
                    p.fill_circle(cx, cy, 10.0, pal.t1.with_a(0.06));
                    p.line(cx - 5.5, cy + 5.5, cx + 5.5, cy - 5.5, pal.t2, 1.6);
                }
            }
            p.stroke_circle(cx, cy, 9.5, pal.t1.with_a(0.22), 1.0);
            p.pop();
            if live {
                self.clip_hit(R::new(cx - 15.0, cy - 16.0, 30.0, 32.0), body, id, true);
            }
        }
    }

    /// Label, track, value.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn slider_row(&mut self, p: &mut P, c: &Clock, i: u8, label: &str, r: R, data: &UiData, body: R, live: bool) {
        let pal = p.pal;
        let cy = r.cy();
        let (f, text) = slider_value(i, data.settings);
        p.text_v(label, r.x + 8.0, cy, 13.5, W_REG, pal.t1, r.w * 0.5);
        p.text_r(&text, r.r() - 8.0, cy, 12.5, W_SEMI, pal.t2, 44.0);
        let (x1, x0) = (r.r() - 62.0, r.r() - 62.0 - 120.0);
        let id = Id::Slider(i);
        let (hv, _) = self.hp(id, c);
        let held = self.slider_drag == Some(i);
        let gt = tw(&mut self.item_w, id, 0.0);
        gt.out(if held { 1.0 } else { 0.6 * hv }, c.now, 0.15);
        let g = gt.get(c);
        let vt = tw(&mut self.sel, id, f);
        if held {
            vt.snap(f);
        } else {
            vt.out(f, c.now, 0.2);
        }
        let x = x0 + (x1 - x0) * vt.get(c);
        let th = 4.0 + 1.5 * g;
        let fill = if i == SL_DEFAULT_VOL && data.settings.volume > 100.5 { pal.boost } else { pal.accent };
        p.fill_rr(x0, cy - th * 0.5, x1 - x0, th, th * 0.5, pal.t1.with_a(0.16));
        if i == SL_DEFAULT_VOL {
            let mid = x0 + (x1 - x0) * 0.5;
            p.fill_rr(mid - 0.75, cy - 5.0, 1.5, 10.0, 0.75, pal.t1.with_a(0.28));
        }
        p.fill_rr(x0, cy - th * 0.5, x - x0, th, th * 0.5, fill);
        p.fill_circle(x, cy + 0.8, 7.0 + 1.5 * g, C::hex(0x000000).with_a(0.16));
        p.fill_circle(x, cy, 7.0 + 1.5 * g, fill);
        p.fill_circle(x, cy, 2.8 + 0.8 * g, WHITE.with_a(0.92));
        if live {
            self.slider_geom[i as usize] = (x0, x1);
            self.clip_hit(R::new(x0 - 12.0, cy - 16.0, x1 - x0 + 24.0, 32.0), body, id, true);
        }
    }

    /// The pointer is at `x` on the track.
    pub(super) fn slide_to(&mut self, i: u8, x: f32, data: &UiData, now: f64, out: &mut Vec<Command>) {
        let (x0, x1) = self.slider_geom[i as usize];
        if x1 > x0 {
            self.set_slider(i, ((x - x0) / (x1 - x0)).clamp(0.0, 1.0), data, now, out);
        }
    }

    /// One step with the arrow keys.
    pub(super) fn step_slider(&mut self, i: u8, dir: f32, data: &UiData, now: f64, out: &mut Vec<Command>) {
        let step = match i {
            SL_OPACITY => 5.0 / 90.0,
            SL_DEFAULT_VOL => 5.0 / 200.0,
            _ => 0.5 / MAX_SUBTITLE_DISTANCE,
        };
        self.set_slider(i, (slider_value(i, data.settings).0 + dir * step).clamp(0.0, 1.0), data, now, out);
    }

    fn set_slider(&mut self, i: u8, f: f32, data: &UiData, now: f64, out: &mut Vec<Command>) {
        if i != SL_DEFAULT_VOL {
            self.show_sub_sample(now);
        }
        let mut s = data.settings.clone();
        match i {
            SL_OPACITY => s.subtitle_back_opacity = 10 + ((f * 18.0).round() as u32) * 5,
            SL_DEFAULT_VOL => {
                let mut v = ((f * 40.0).round() * 5.0).clamp(0.0, 200.0) as f64;
                if (v - 100.0).abs() <= 5.0 && self.slider_drag == Some(SL_DEFAULT_VOL) {
                    v = 100.0;
                }
                s.volume = v;
            }
            _ => s.subtitle_distance = (f * MAX_SUBTITLE_DISTANCE * 2.0).round() / 2.0,
        }
        if s != *data.settings {
            out.push(Command::UpdateSettings { settings: s });
        }
    }
}

/// Place on the track (0..1) and the text beside it.
fn slider_value(i: u8, s: &Settings) -> (f32, String) {
    match i {
        SL_OPACITY => ((s.subtitle_back_opacity as f32 - 10.0) / 90.0, format!("{} %", s.subtitle_back_opacity)),
        SL_DEFAULT_VOL => ((s.volume as f32 / 200.0).clamp(0.0, 1.0), format!("{} %", s.volume.round() as u32)),
        _ => {
            let d = s.subtitle_distance;
            (d / MAX_SUBTITLE_DISTANCE, if d.fract() == 0.0 { format!("{d:.0} %") } else { format!("{d:.1} %") })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_lines_italics_and_the_top_mark() {
        let (l, top) = parse("{\\i1}One\\Ntwo{\\i0} three\\hfour");
        assert_eq!(l[0], Line { text: "One".into(), italic: vec![(0, 3)] });
        assert_eq!(l[1], Line { text: "two three four".into(), italic: vec![(0, 3)] });
        assert!(!top);
        let (l, top) = parse("{\\an8}سلام\n\\N  \nHi");
        assert_eq!(l.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["سلام", "Hi"]);
        assert!(top);
        assert!(parse("").0.is_empty());
        assert_eq!(parse("a {open").0[0].text, "a ");
    }

    #[test]
    fn slider_steps_stay_in_range() {
        let s = Settings { subtitle_distance: 20.0, subtitle_back_opacity: 10, ..Settings::default() };
        assert_eq!(slider_value(SL_DISTANCE, &s), (1.0, "20 %".into()));
        assert_eq!(slider_value(SL_OPACITY, &s), (0.0, "10 %".into()));
    }
}
