//! Picture size. First page: four presets and the way to the second one, where a small screen with the film on it is
//! pulled at its edges, with steps for the size, the width and the height. The film always stays in the middle.

use super::anim::{Clock, Ease};
use super::draw::tw;
use super::gfx::{ic, Xf, P, W_SEMI};
use super::panels::{row, RowKind, RowSpec};
use super::theme::{C, WHITE};
use super::*;
use rust_video_player::core::settings::VIDEO_FITS;

pub const TILES_H: f32 = 74.0;
pub const PAD_H: f32 = 160.0;
pub const STEPS_H: f32 = 60.0;
pub const MANUAL_H: f32 = 42.0;
/// The parts for the hand side by side, for a low window.
pub const FLAT_H: f32 = 118.0;
pub const WIDTH: f32 = 320.0;
const BACK_W: f32 = 30.0;
/// So many points around a stop the hand may move without moving the film.
const GRIP: f32 = 4.0;
/// A held step button: wait, then one percent after the other.
const HOLD_S: f64 = 0.35;
const HOLD_STEP_S: f64 = 0.04;

pub const NAMES: [&str; 4] = ["Fit", "Fill", "Stretch", "Original"];

/// What the board shows.
#[derive(Clone, Copy)]
pub struct Spec {
    /// Preset.
    pub cur: u8,
    /// Size, width, height (1.0 = 100 %).
    pub val: [f64; 3],
    /// Film at 100 % as a share of the window.
    share: (f32, f32),
    /// Shape of the film and of the window.
    film: f32,
    win: f32,
    changed: bool,
}

impl Spec {
    pub fn share(&self) -> (f32, f32) {
        self.share
    }
}

/// The film in the hand.
pub struct Pull {
    pub axis: u8,
    from: (f32, f32),
    /// Outwards from the middle, where it was taken.
    dir: (f32, f32),
    val: [f64; 3],
}

pub struct Hold {
    axis: u8,
    by: f64,
    next: f64,
}

/// Film at 100 % as a share of the window (`win` in pixels).
fn share(preset: usize, film: (f32, f32), win: (f32, f32)) -> (f32, f32) {
    let r = (film.0 / film.1) / (win.0 / win.1);
    match preset {
        1 => (r.max(1.0), (1.0 / r).max(1.0)),
        2 => (1.0, 1.0),
        // A film larger than the window is made to fit.
        3 if film.0 <= win.0 && film.1 <= win.1 => (film.0 / win.0, film.1 / win.1),
        _ => (r.min(1.0), (1.0 / r).min(1.0)),
    }
}

/// New value of the pulled axis: the edge follows the pointer, the other side does the same, so nothing moves sideways.
/// `half` is half of the film at 100 % in points. Holds on to 100 % and to the place where an edge of the film meets the
/// window (`edge`: the width and the height for that).
fn pulled(p: &Pull, x: f32, y: f32, half: (f32, f32), edge: (f64, f64)) -> f64 {
    let [z, w, h] = p.val.map(|v| v as f32);
    let (dx, dy) = ((x - p.from.0) * p.dir.0, (y - p.from.1) * p.dir.1);
    // A tiny film would jump; it is pulled like one of a usual size.
    let (hw, hh) = (half.0.max(28.0), half.1.max(28.0));
    let [z0, w0, h0] = p.val;
    // The value, how far a point of the hand changes it, and where to hold on.
    let (v, per, stops) = match p.axis {
        0 => (z + (dx / (hw * w) + dy / (hh * h)) * 0.5, (1.0 / (hw * w) + 1.0 / (hh * h)) * 0.5, vec![1.0, edge.0 / w0, edge.1 / h0]),
        1 => (w + dx / (hw * z), 1.0 / (hw * z), vec![1.0, edge.0 / z0]),
        _ => (h + dy / (hh * z), 1.0 / (hh * z), vec![1.0, edge.1 / z0]),
    };
    let v = clamp_video_scale(v as f64);
    let hold = (GRIP * per) as f64;
    let near = stops.into_iter().filter(|s| (0.5..=2.0).contains(s) && (v - s).abs() <= hold);
    near.min_by(|a, b| (v - a).abs().total_cmp(&(v - b).abs())).map(clamp_video_scale).unwrap_or(v)
}

impl S {
    pub(super) fn fit_spec(&self, st: &PlayerState, data: &UiData) -> Spec {
        let cur = super::panels::fit_index(data.settings);
        let film = st.video_size.map(|v| (v.width.max(1) as f32, v.height.max(1) as f32)).unwrap_or((1920.0, 1080.0));
        let win = (self.w.max(1.0) * self.dpi / 96.0, self.h.max(1.0) * self.dpi / 96.0);
        Spec {
            cur: cur as u8,
            val: [st.video_zoom, st.video_scale_x, st.video_scale_y],
            share: share(cur, film, win),
            film: film.0 / film.1,
            win: win.0 / win.1,
            changed: st.has_custom_video_scale(),
        }
    }

    /// Is the window too low for the board with its parts one under the other?
    pub(super) fn fit_flat(&self) -> bool {
        self.bar_r.y - 52.0 < 36.0 + PAD_H + STEPS_H + 12.0
    }

    /// `back`: the presets were opened from More.
    pub(super) fn fit_rows(&self, st: &PlayerState, data: &UiData, back: bool) -> Vec<RowSpec> {
        let s = self.fit_spec(st, data);
        // Low window: the way back sits beside the button for the hand.
        let low = back && self.bar_r.y - 52.0 < 36.0 + TILES_H + MANUAL_H + 12.0;
        let mut v = vec![row(Id::None, "", "", false, RowKind::Fits(s)), row(Id::Row(G_FIT, FIT_MANUAL), "Manual", "", s.changed, RowKind::FitManual(s, low))];
        if back && !low {
            v.insert(0, row(Id::MoreBack, "Picture size", "", false, RowKind::Back));
        }
        v
    }

    pub(super) fn fit_hand_rows(&self, st: &PlayerState, data: &UiData) -> Vec<RowSpec> {
        let s = self.fit_spec(st, data);
        let one = |k: RowKind| row(Id::None, "", "", false, k);
        if self.fit_flat() {
            return vec![one(RowKind::FitFlat(s))];
        }
        vec![row(Id::MoreBack, "Manual", "", false, RowKind::Back), one(RowKind::FitPad(s)), one(RowKind::FitSteps(s))]
    }

    /// A preset shows the picture exactly its way, so changes by hand end with it.
    pub(super) fn choose_fit(&mut self, i: usize, st: &PlayerState, data: &UiData, out: &mut Vec<Command>) {
        self.update_settings(data, |s| s.video_fit = VIDEO_FITS[i.min(3)].into(), out);
        if st.has_custom_video_scale() {
            out.push(Command::SetVideoTransform { zoom: 1.0, scale_x: 1.0, scale_y: 1.0 });
        }
    }

    // ------------------------------------------------------------ input

    pub(super) fn fit_press(&mut self, axis: u8, x: f32, y: f32, st: &PlayerState) {
        let (cx, cy, ..) = self.fit_geom;
        let dir = (if x < cx { -1.0 } else { 1.0 }, if y > cy { 1.0 } else { -1.0 });
        self.fit_pull = Some(Pull { axis, from: (x, y), dir, val: [st.video_zoom, st.video_scale_x, st.video_scale_y] });
    }

    pub(super) fn fit_move(&mut self, x: f32, y: f32, st: &PlayerState, out: &mut Vec<Command>) {
        let (_, _, hw, hh) = self.fit_geom;
        if let Some((axis, v)) = self.fit_pull.as_ref().map(|d| (d.axis, pulled(d, x, y, (hw, hh), self.fit_edge))) {
            self.set_fit_axis(axis, v, st, out);
        }
    }

    pub(super) fn fit_hold(&mut self, axis: u8, up: bool, st: &PlayerState, now: f64, out: &mut Vec<Command>) {
        let by = if up { 0.05 } else { -0.05 };
        self.step_fit_axis(axis, by, st, out);
        self.fit_held = Some(Hold { axis, by: by / 5.0, next: now + HOLD_S });
    }

    /// Goes on while the button is down.
    pub(super) fn fit_tick(&mut self, st: &PlayerState, now: f64, out: &mut Vec<Command>) {
        let Some(h) = self.fit_held.as_mut().filter(|h| now >= h.next) else { return };
        h.next = now + HOLD_STEP_S;
        let (axis, by) = (h.axis, h.by);
        let v = ((self.fit_val(axis, st) + by) * 100.0).round() / 100.0;
        self.set_fit_axis(axis, v, st, out);
        self.fit_ghost.out(1.0, now, 0.25);
    }

    pub(super) fn fit_wake(&self, c: &Clock) {
        if let Some(h) = &self.fit_held {
            c.wake_at(h.next.max(c.now + 0.001));
        }
    }

    pub(super) fn fit_val(&self, axis: u8, st: &PlayerState) -> f64 {
        [st.video_zoom, st.video_scale_x, st.video_scale_y][axis.min(2) as usize]
    }

    /// One notch: 5 %, on round numbers.
    pub(super) fn step_fit_axis(&mut self, axis: u8, delta: f64, st: &PlayerState, out: &mut Vec<Command>) {
        self.set_fit_axis(axis, ((self.fit_val(axis, st) + delta) * 20.0).round() / 20.0, st, out);
    }

    pub(super) fn set_fit_axis(&mut self, axis: u8, val: f64, st: &PlayerState, out: &mut Vec<Command>) {
        let v = clamp_video_scale(val);
        if (v - self.fit_val(axis, st)).abs() < 5e-5 {
            return;
        }
        let mut to = [st.video_zoom, st.video_scale_x, st.video_scale_y];
        to[axis.min(2) as usize] = v;
        out.push(Command::SetVideoTransform { zoom: to[0], scale_x: to[1], scale_y: to[2] });
    }

    // ------------------------------------------------------------ drawing

    /// Presets one beside the other.
    pub(super) fn draw_fit_tiles(&mut self, p: &mut P, c: &Clock, s: &Spec, rr: R, live: bool, rows_out: &mut Vec<(Id, R)>) {
        let w = rr.w * 0.25;
        p.push_alpha(1.0 - 0.8 * self.fit_ghost.at(c.now));
        for i in 0..4u8 {
            let t = R::new(rr.x + i as f32 * w, rr.y, w, rr.h);
            self.draw_fit_tile(p, c, i, i == s.cur && !s.changed, t);
            if live {
                rows_out.push((Id::Row(G_FIT, i as u16), t.inset(2.0)));
            }
        }
        p.pop_alpha();
    }

    /// Small button under the presets; it shows what was changed by hand.
    pub(super) fn draw_fit_manual(&mut self, p: &mut P, c: &Clock, s: &Spec, back: bool, rr: R, live: bool, rows_out: &mut Vec<(Id, R)>) {
        let pal = p.pal;
        let mut b = R::new(rr.x + 6.0, rr.y + 4.0, rr.w - 12.0, rr.h - 8.0);
        if back {
            let r = R::new(b.x, b.y, BACK_W, b.h);
            self.draw_fit_back(p, c, r);
            if live {
                rows_out.push((Id::MoreBack, r));
            }
            b = R::new(b.x + BACK_W + 6.0, b.y, b.w - BACK_W - 6.0, b.h);
        }
        let id = Id::Row(G_FIT, FIT_MANUAL);
        let (hv, pr) = self.hp(id, c);
        let on = tw(&mut self.sel, id, if s.changed { 1.0 } else { 0.0 });
        on.out(if s.changed { 1.0 } else { 0.0 }, c.now, 0.22);
        let k = on.get(c);
        let cy = b.cy();
        p.push_scale(1.0 - 0.03 * pr, b.cx(), cy);
        p.fill_rr(b.x, b.y, b.w, b.h, 10.0, pal.t1.with_a(0.05 + 0.04 * hv).lerp(pal.accent.with_a(0.14 + 0.06 * hv), k));
        let col = pal.t2.mix(pal.t1, hv).mix(pal.accent, k);
        // Two sliders.
        for (d, at) in [(-3.5, -2.5 - 1.5 * hv), (3.5, 2.5 + 1.5 * hv)] {
            let x = b.x + 18.0;
            p.fill_rr(x - 7.0, cy + d - 0.75, 14.0, 1.5, 0.75, col);
            p.fill_circle(x + at, cy + d, 2.6, col);
        }
        p.text_v("Manual", b.x + 34.0, cy, 12.5, W_SEMI, col, 70.0);
        let mut x = b.r() - 14.0;
        p.icon(ic::CHEV_RIGHT, x + 2.0 * hv, cy, 10.0, col);
        x -= 14.0;
        for a in [2u8, 1, 0] {
            let v = s.val[a as usize];
            let t = tw(&mut self.sel, Id::FitPad(10 + a), 0.0);
            t.out(if (v - 1.0).abs() >= 0.005 { 1.0 } else { 0.0 }, c.now, 0.2);
            let t = t.get(c);
            if t > 0.01 {
                let w = 52.0 * t;
                p.push_alpha(t);
                glyph_axis(p, x - w + 8.0, cy, a, col);
                p.text_v(&format!("{}%", (v * 100.0).round() as i32), x - w + 18.0, cy, 12.0, W_SEMI, col, 40.0);
                p.pop_alpha();
                x -= w;
            }
        }
        p.pop();
        if live {
            rows_out.push((id, b));
        }
    }

    fn draw_fit_back(&mut self, p: &mut P, c: &Clock, b: R) {
        let pal = p.pal;
        let (hv, pr) = self.hp(Id::MoreBack, c);
        p.push_scale(1.0 - 0.06 * pr, b.cx(), b.cy());
        p.fill_rr(b.x, b.y, b.w, b.h, 9.0, pal.t1.with_a(0.05 + 0.05 * hv));
        p.icon(ic::CHEV_LEFT, b.cx() - 2.0 * hv, b.cy(), 11.0, pal.t2);
        p.pop();
    }

    /// Low window: the way back, film and steps side by side.
    pub(super) fn draw_fit_flat(&mut self, p: &mut P, c: &Clock, s: &Spec, rr: R, live: bool, rows_out: &mut Vec<(Id, R)>) {
        let b = R::new(rr.x, rr.y + 2.0, BACK_W - 4.0, rr.h - 4.0);
        p.push_alpha(1.0 - 0.8 * self.fit_ghost.at(c.now));
        self.draw_fit_back(p, c, b);
        p.pop_alpha();
        if live {
            rows_out.push((Id::MoreBack, b));
        }
        let (x, steps_w) = (rr.x + BACK_W, 116.0);
        let pad = R::new(x, rr.y + 2.0, rr.r() - steps_w - 6.0 - x, rr.h - 4.0);
        self.draw_fit_pad(p, c, s, pad, live, rows_out);
        self.draw_fit_steps(p, c, s, R::new(rr.r() - steps_w, rr.y + 2.0, steps_w, rr.h - 4.0), true, live, rows_out);
    }

    /// How strongly the parts of an axis light up: pointing at its edge shows its steps and the other way round.
    fn fit_lit(&self, c: &Clock, axis: u8) -> f32 {
        let held = self.fit_pull.as_ref().map(|d| d.axis == axis).unwrap_or(false);
        let ids = [Id::FitGrab(axis), Id::FitStep(axis, false), Id::FitStep(axis, true), Id::FitVal(axis)];
        ids.iter().map(|i| self.hp(*i, c).0).fold(if held { 1.0 } else { 0.0 }, f32::max)
    }

    pub(super) fn draw_fit_pad(&mut self, p: &mut P, c: &Clock, s: &Spec, b: R, live: bool, rows_out: &mut Vec<(Id, R)>) {
        let pal = p.pal;
        let now = c.now;
        if self.fit_pull.is_some() {
            self.fit_ghost.out(1.0, now, 0.2);
        } else if self.fit_held.is_none() {
            self.fit_ghost.out(0.0, now, 0.35);
        }
        let ghost = self.fit_ghost.get(c);
        let (cx, cy) = (b.cx(), b.cy());
        let sw = (b.w * 0.56).min(b.h * 0.58 * s.win);
        let sh = sw / s.win;
        let half = (sw * s.share.0 * 0.5, sh * s.share.1 * 0.5);
        self.fit_geom = (cx, cy, half.0, half.1);
        self.fit_edge = (1.0 / s.share.0.max(0.01) as f64, 1.0 / s.share.1.max(0.01) as f64);
        // In the hand it follows at once, every other change glides.
        let want = [s.share.0 * (s.val[0] * s.val[1]) as f32, s.share.1 * (s.val[0] * s.val[2]) as f32];
        let mut f = [0.0; 2];
        for (i, (f, want)) in f.iter_mut().zip(want).enumerate() {
            let t = tw(&mut self.item_w, Id::FitPad(i as u8), want);
            if self.fit_pull.is_some() || self.fit_held.is_some() && ghost > 0.5 {
                t.snap(want);
            } else {
                t.out(want, now, 0.22);
            }
            *f = t.get(c);
        }
        let (fw, fh) = (f[0] * sw * 0.5, f[1] * sh * 0.5);

        p.push_alpha(1.0 - 0.75 * ghost);
        p.fill_rr(b.x, b.y, b.w, b.h, 12.0, pal.t1.with_a(0.055));
        p.pop_alpha();
        // What leaves the screen stays faintly visible.
        if p.push_rr_mask(b.x, b.y, b.w, b.h, 12.0) {
            p.push_alpha(0.34 - 0.10 * ghost);
            film_scene(p, cx, cy, fw * 2.0, fh * 2.0, s.film);
            p.pop_alpha();
            p.pop_layer();
        }
        let scr = R::new(cx - sw * 0.5, cy - sh * 0.5, sw, sh);
        p.push_alpha(1.0 - 0.35 * ghost);
        p.fill_rr(scr.x, scr.y, sw, sh, 5.0, C::hex(0x0B0D12));
        if p.push_rr_mask(scr.x, scr.y, sw, sh, 5.0) {
            film_scene(p, cx, cy, fw * 2.0, fh * 2.0, s.film);
            p.pop_layer();
        }
        p.stroke_rr(scr.x - 0.5, scr.y - 0.5, sw + 1.0, sh + 1.0, 5.5, pal.t1.with_a(0.35), 1.0);
        p.pop_alpha();

        // Edge of the film with its handles. They stay on the board, also when the film is larger than that.
        let lit = [0, 1, 2].map(|a| self.fit_lit(c, a));
        let (ex, ey) = (fw.min(b.w * 0.5 - 8.0), fh.min(b.h * 0.5 - 8.0));
        let line = pal.accent.mix(WHITE, 0.15 * pal.dark);
        p.stroke_rr(cx - ex, cy - ey, ex * 2.0, ey * 2.0, 3.0, line.with_a(0.85), 1.5);
        let knob = |p: &mut P, x: f32, y: f32, w: f32, h: f32, k: f32| {
            let (w, h) = (w * (1.0 + 0.25 * k), h * (1.0 + 0.25 * k));
            let r = w.min(h) * 0.5;
            p.fill_rr(x - w * 0.5 - 1.5, y - h * 0.5 - 0.5, w + 3.0, h + 3.0, r + 1.5, C::hex(0x000000).with_a(0.22));
            p.fill_rr(x - w * 0.5 - 1.5, y - h * 0.5 - 1.5, w + 3.0, h + 3.0, r + 1.5, line);
            p.fill_rr(x - w * 0.5, y - h * 0.5, w, h, r, WHITE.lerp(line, k));
        };
        for d in [-1.0f32, 1.0] {
            // Width: left and right, height: top and bottom.
            knob(p, cx + d * ex, cy, 4.0, (ey * 0.9).clamp(8.0, 20.0), lit[1]);
            knob(p, cx, cy + d * ey, (ex * 0.9).clamp(8.0, 20.0), 4.0, lit[2]);
            arrow(p, cx + d * (ex + 9.0 + 3.0 * lit[1]), cy, (d, 0.0), line.with_a(lit[1]));
            arrow(p, cx, cy + d * (ey + 9.0 + 3.0 * lit[2]), (0.0, d), line.with_a(lit[2]));
            for e in [-1.0f32, 1.0] {
                knob(p, cx + d * ex, cy + e * ey, 7.0, 7.0, lit[0]);
                arrow(p, cx + d * (ex + 8.0 + 2.0 * lit[0]), cy + e * (ey + 8.0 + 2.0 * lit[0]), (d * 0.7, e * 0.7), line.with_a(lit[0]));
            }
        }

        // The number beside the hand.
        if ghost > 0.01 {
            let axis = self.fit_pull.as_ref().map(|d| d.axis).or(self.fit_held.as_ref().map(|h| h.axis)).unwrap_or(self.fit_last);
            self.fit_last = axis;
            let txt = format!("{}%", (s.val[axis.min(2) as usize] * 100.0).round() as i32);
            let w = p.measure("200%", 14.0, W_SEMI) + 46.0;
            p.push_alpha(ghost);
            p.push_scale(0.85 + 0.15 * ghost, cx, cy);
            p.fill_rr(cx - w * 0.5, cy - 15.0, w, 30.0, 15.0, pal.tip_bg);
            glyph_axis(p, cx - w * 0.5 + 18.0, cy, axis, pal.tip_fg);
            p.text_c(&txt, cx + 11.0, cy, 14.0, W_SEMI, pal.tip_fg, 80.0);
            p.pop();
            p.pop_alpha();
        }

        if live {
            // The film itself is taken for the size, its edges for one direction, its corners for the size again.
            rows_out.push((Id::FitPad(0), b));
            rows_out.push((Id::FitGrab(0), R::new(cx - ex, cy - ey, ex * 2.0, ey * 2.0)));
            for d in [-1.0, 1.0] {
                rows_out.push((Id::FitGrab(1), R::new(cx + d * ex - 12.0, cy - ey, 24.0, ey * 2.0)));
                rows_out.push((Id::FitGrab(2), R::new(cx - ex, cy + d * ey - 12.0, ex * 2.0, 24.0)));
            }
            let q = ex.min(ey).min(13.0);
            for (d, e) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                rows_out.push((Id::FitGrab(0), R::new(cx + d * ex - q, cy + e * ey - q, q * 2.0, q * 2.0)));
            }
        }
    }

    /// Minus, value and plus for the size, the width and the height, and the way back.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_fit_steps(&mut self, p: &mut P, c: &Clock, s: &Spec, rr: R, stack: bool, live: bool, rows_out: &mut Vec<(Id, R)>) {
        let pal = p.pal;
        let t = tw(&mut self.sel, Id::FitReset, if s.changed { 1.0 } else { 0.0 });
        t.to(if s.changed { 1.0 } else { 0.0 }, c.now, 0.3, if s.changed { Ease::Spring } else { Ease::Out });
        let k = t.get(c);
        let ghost = self.fit_ghost.at(c.now);
        let gap = 5.0;
        let (w, h) = if stack {
            (rr.w, (rr.h - 2.0 * gap - 31.0) / 3.0)
        } else {
            ((rr.w - 2.0 * gap - 35.0) / 3.0, rr.h - 10.0)
        };
        for a in 0..3u8 {
            let i = a as f32;
            let r = if stack { R::new(rr.x, rr.y + i * (h + gap), w, h) } else { R::new(rr.x + i * (w + gap), rr.y + 8.0, w, h) };
            let active = self.fit_pull.as_ref().map(|d| d.axis) == Some(a) || self.fit_held.as_ref().map(|d| d.axis) == Some(a);
            p.push_alpha(1.0 - if active { 0.35 } else { 0.8 } * ghost);
            let lit = self.fit_lit(c, a);
            p.fill_rr(r.x, r.y, r.w, r.h, 12.0, pal.t1.with_a(0.05).lerp(pal.accent.with_a(0.12), lit));
            let val = s.val[a as usize];
            let changed = (val - 1.0).abs() >= 0.005;
            let mark = tw(&mut self.sel, Id::FitVal(a), 0.0);
            mark.out(if changed { 1.0 } else { 0.0 }, c.now, 0.2);
            let col = pal.t1.mix(pal.accent, mark.get(c));
            // The number runs to its new value.
            let shown = tw(&mut self.item_w, Id::FitVal(a), val as f32);
            if active {
                shown.snap(val as f32);
            } else {
                shown.out(val as f32, c.now, 0.22);
            }
            let txt = format!("{}%", (shown.get(c) * 100.0).round() as i32);
            let (_, pr) = self.hp(Id::FitVal(a), c);
            p.push_scale(1.0 - 0.06 * pr, r.cx(), r.cy());
            if stack {
                glyph_axis(p, r.cx() - 19.0, r.cy(), a, col);
                p.text_c(&txt, r.cx() + 8.0, r.cy(), 12.0, W_SEMI, col, 60.0);
            } else {
                glyph_axis(p, r.cx(), r.cy() - 11.0, a, col);
                p.text_c(&txt, r.cx(), r.cy() + 9.0, 12.5, W_SEMI, col, 60.0);
            }
            p.pop();
            let d = (r.h - 6.0).min(r.w * 0.25);
            for (up, bx) in [(false, r.x + d * 0.5 + 4.0), (true, r.r() - d * 0.5 - 4.0)] {
                let id = Id::FitStep(a, up);
                let (hv, pr) = self.hp(id, c);
                let end = if up { val >= 1.995 } else { val <= 0.505 };
                p.push_scale(1.0 - 0.12 * pr, bx, r.cy());
                p.fill_circle(bx, r.cy(), d * 0.5, pal.t1.with_a(0.06).lerp(pal.accent.with_a(0.20), hv));
                let col = pal.t1.mix(pal.accent, hv).a(if end { 0.35 } else { 1.0 });
                p.fill_rr(bx - 4.5, r.cy() - 0.8, 9.0, 1.6, 0.8, col);
                if up {
                    p.fill_rr(bx - 0.8, r.cy() - 4.5, 1.6, 9.0, 0.8, col);
                }
                p.pop();
                if live {
                    rows_out.push((id, R::new(bx - d * 0.5 - 4.0, r.y, d + 6.0, r.h)));
                }
            }
            if live {
                rows_out.push((Id::FitVal(a), R::new(r.x + d + 6.0, r.y, r.w - 2.0 * d - 12.0, r.h)));
            }
            p.pop_alpha();
        }
        // Always at its place, faint while there is nothing to reset: the steps must not move under the mouse.
        {
            let b = if stack { R::new(rr.x, rr.b() - 26.0, rr.w, 26.0) } else { R::new(rr.r() - 30.0, rr.y + 8.0, 30.0, h) };
            let (hv, pr) = self.hp(Id::FitReset, c);
            let on = k.clamp(0.0, 1.0);
            p.push_alpha(1.0 - 0.8 * ghost);
            p.push_scale((0.9 + 0.1 * k) * (1.0 - 0.08 * pr), b.cx(), b.cy());
            p.fill_rr(b.x, b.y, b.w, b.h, 12.0, pal.t1.with_a(0.05).lerp(pal.accent.with_a(0.13 + 0.10 * hv), on));
            p.push(Xf::rot_at(-40.0 * hv * p.mot, b.cx(), b.cy()));
            p.icon(ic::UNDO, b.cx(), b.cy(), 13.0, pal.t1.a(0.35).lerp(pal.accent, on));
            p.pop();
            p.pop();
            p.pop_alpha();
            if live && s.changed {
                rows_out.push((Id::FitReset, b));
            }
        }
    }

    /// A small screen with a wide film on it, shown the way preset `i` does it. What is cut off stays faintly visible
    /// outside the screen, and the round sun tells whether the picture is pulled.
    fn draw_fit_tile(&mut self, p: &mut P, c: &Clock, i: u8, on: bool, t: R) {
        const WIDE: f32 = 2.39;
        let pal = p.pal;
        let id = Id::Row(G_FIT, i as u16);
        let (hv, pr) = self.hp(id, c);
        let k = tw(&mut self.sel, id, if on { 1.0 } else { 0.0 });
        k.to(if on { 1.0 } else { 0.0 }, c.now, 0.28, Ease::Out);
        let k = k.get(c);
        let sh = (t.h - 38.0).clamp(26.0, 36.0);
        let sw = (t.w - 14.0).clamp(44.0, sh * 16.0 / 9.0);
        let (cx, cy) = (t.cx(), t.y + (t.h - sh - 18.0) * 0.5 + sh * 0.5);
        let fit = (sw, sw / WIDE);
        let (fw, fh) = match i {
            0 => fit,
            1 => (sh * WIDE, sh),
            2 => (sw, sh),
            _ => (fit.0 * 0.56, fit.1 * 0.56),
        };
        p.push_scale(1.0 + 0.04 * hv - 0.05 * pr, cx, cy);
        if fw > sw + 1.0 {
            let peek = sw + 10.0;
            if p.push_rr_mask(cx - peek * 0.5, cy - sh * 0.5, peek, sh, 4.0) {
                p.push_alpha(0.22);
                film_scene(p, cx, cy, fw, fh, WIDE);
                p.pop_alpha();
                p.pop_layer();
            }
        }
        p.fill_rr(cx - sw * 0.5, cy - sh * 0.5, sw, sh, 5.0, C::hex(0x0B0D12));
        if p.push_rr_mask(cx - sw * 0.5, cy - sh * 0.5, sw, sh, 5.0) {
            film_scene(p, cx, cy, fw, fh, WIDE);
            p.pop_layer();
        }
        p.stroke_rr(cx - sw * 0.5 - 0.5, cy - sh * 0.5 - 0.5, sw + 1.0, sh + 1.0, 5.5, pal.t1.with_a(0.28), 1.0);
        if k > 0.01 {
            let g = 1.0 + 2.0 * k;
            p.stroke_rr(cx - sw * 0.5 - g, cy - sh * 0.5 - g, sw + 2.0 * g, sh + 2.0 * g, 5.0 + g, pal.accent.with_a(k), 2.0);
        }
        p.pop();
        p.text_c(NAMES[i as usize & 3], cx, cy + sh * 0.5 + 12.0, 11.5, W_SEMI, pal.t2.mix(pal.accent, k).mix(pal.t1, (1.0 - k) * 0.5), t.w - 2.0);
    }
}

/// Evening sky, sun and two hills. `shape` is the shape the film really has: the sun is round only when the box has it too.
fn film_scene(p: &mut P, cx: f32, cy: f32, w: f32, h: f32, shape: f32) {
    let (bw, bh) = (100.0, 100.0 / shape.clamp(0.3, 4.0));
    p.push(Xf::scale_at(w / bw, h / bh, cx, cy));
    let (x, y) = (cx - bw * 0.5, cy - bh * 0.5);
    p.clip(x, y, bw, bh);
    p.vgrad(x, y, bw, bh, C::hex(0x4A6FD0), C::hex(0xF2A46B));
    p.fill_circle(cx, cy - 3.0, 8.5 * (bh / 42.0).clamp(1.0, 1.6), C::hex(0xFFE7B0));
    p.fill_circle(x + 20.0, y + bh + 22.0, 36.0, C::hex(0x2E3A63));
    p.fill_circle(x + 84.0, y + bh + 30.0, 42.0, C::hex(0x232C4D));
    p.unclip();
    p.pop();
}

/// Small arrow head at (x, y) that points along `d`.
fn arrow(p: &P, x: f32, y: f32, d: (f32, f32), col: C) {
    let (n, s) = ((-d.1, d.0), 3.4);
    p.polyline(&[(x - d.0 * s + n.0 * s, y - d.1 * s + n.1 * s), (x, y), (x - d.0 * s - n.0 * s, y - d.1 * s - n.1 * s)], col, 1.8);
}

/// Arrows for the size (both ways), the width and the height.
fn glyph_axis(p: &P, cx: f32, cy: f32, axis: u8, col: C) {
    let d = [(0.7, -0.7), (1.0, 0.0), (0.0, 1.0)][axis.min(2) as usize];
    let l = 5.4;
    p.line(cx - d.0 * l, cy - d.1 * l, cx + d.0 * l, cy + d.1 * l, col, 1.5);
    for e in [-1.0, 1.0] {
        let (x, y) = (cx + e * d.0 * l, cy + e * d.1 * l);
        let (a, n, s) = ((e * d.0, e * d.1), (-d.1, d.0), 2.6);
        p.polyline(&[(x - a.0 * s + n.0 * s, y - a.1 * s + n.1 * s), (x, y), (x - a.0 * s - n.0 * s, y - a.1 * s - n.1 * s)], col, 1.5);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: (f64, f64) = (1.0, 1.0);

    fn pull(axis: u8, from: (f32, f32), dir: (f32, f32), val: [f64; 3]) -> Pull {
        Pull { axis, from, dir, val }
    }

    #[test]
    fn the_edge_follows_the_hand_and_both_sides_are_the_same() {
        let half = (80.0, 45.0);
        // Right edge 40 points out, left edge 40 points out: the same width.
        let r = pulled(&pull(1, (80.0, 0.0), (1.0, 1.0), [1.0; 3]), 120.0, 7.0, half, ONE);
        let l = pulled(&pull(1, (-80.0, 0.0), (-1.0, 1.0), [1.0; 3]), -120.0, -7.0, half, ONE);
        assert_eq!((r, l), (1.5, 1.5));
        // Bottom edge inwards.
        assert_eq!(pulled(&pull(2, (0.0, 45.0), (1.0, 1.0), [1.0; 3]), 30.0, 36.0, half, ONE), 0.8);
        // A corner along the diagonal changes both, from a film that is already wider.
        let v = [1.0, 1.25, 1.0];
        assert_eq!(pulled(&pull(0, (100.0, 45.0), (1.0, 1.0), v), 150.0, 67.5, half, ONE), 1.5);
        // With a large size the edge still stays under the pointer.
        assert_eq!(pulled(&pull(1, (160.0, 0.0), (1.0, 1.0), [2.0, 1.0, 1.0]), 192.0, 0.0, half, ONE), 1.2);
    }

    #[test]
    fn it_holds_on_to_100_and_stops_at_the_limits() {
        let half = (80.0, 45.0);
        let p = pull(1, (96.0, 0.0), (1.0, 1.0), [1.0, 1.2, 1.0]);
        assert_eq!(pulled(&p, 82.0, 0.0, half, ONE), 1.0);
        assert_eq!(pulled(&p, 84.0, 0.0, half, ONE), 1.0);
        assert_eq!(pulled(&p, 74.0, 0.0, half, ONE), 0.925);
        // Height: the film (74 % of the window) meets the top and the bottom at 135 %.
        let edge = (1.0, 1.0 / 0.74);
        let (p2, half2) = (pull(2, (0.0, 33.3), (1.0, 1.0), [1.0; 3]), (80.0, 33.3));
        let top = clamp_video_scale(edge.1);
        assert_eq!(pulled(&p2, 0.0, 45.0 - 3.0, half2, edge), top);
        assert_eq!(pulled(&p2, 0.0, 45.0 + 3.0, half2, edge), top);
        assert!(pulled(&p2, 0.0, 45.0 + 6.0, half2, edge) > top + 0.1);
        // With a larger size the window is nearer.
        let p3 = pull(2, (0.0, 33.3), (1.0, 1.0), [1.2, 1.0, 1.0]);
        assert_eq!(pulled(&p3, 0.0, 33.3 + 5.0, half2, edge), clamp_video_scale(edge.1 / 1.2));
        assert_eq!(pulled(&p, 900.0, 0.0, half, ONE), 2.0);
        assert_eq!(pulled(&p, -900.0, 0.0, half, ONE), 0.5);
    }

    #[test]
    fn the_film_on_the_board_has_its_real_place() {
        let (film, win) = ((1920.0, 800.0), (1280.0, 720.0));
        let near = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01;
        assert!(near(share(0, film, win), (1.0, 0.74)));
        assert!(near(share(1, film, win), (1.35, 1.0)));
        assert!(near(share(2, film, win), (1.0, 1.0)));
        assert!(near(share(3, film, win), (1.0, 0.74)));
        assert!(near(share(3, (640.0, 360.0), win), (0.5, 0.5)));
        // Upright film.
        assert!(near(share(0, (900.0, 1600.0), win), (0.316, 1.0)));
    }
}
