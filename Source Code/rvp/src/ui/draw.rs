//! Painting: start screen, playing view (shades, bar, seek, volume), window tabs, overlays and
//! on-video feedback. Popups and the Settings sheet live in `panels.rs`.

use super::anim::{ease, timed, Clock, Ease, Tween};
use super::gfx::{ic, Xf, P, W_BOLD, W_REG, W_SEMI};
use super::theme::{C, WHITE};
use super::*;

pub const SHEET_W: f32 = 360.0;

/// Place of the side panel (settings, playlist): x, y, width, height.
pub fn sheet_rect(w: f32, h: f32) -> (f32, f32, f32, f32) {
    let sw = if w < 720.0 { w - 24.0 } else { SHEET_W };
    (w - 12.0 - sw, 44.0, sw, (h - 44.0 - 12.0).max(120.0))
}
pub(super) const TAB_H: f32 = 36.0;

pub fn tw(map: &mut HashMap<Id, Tween>, id: Id, init: f32) -> &mut Tween {
    map.entry(id).or_insert_with(|| Tween::new(init))
}

// ---------------------------------------------------------------- glyphs drawn as shapes

pub fn glyph_play(p: &mut P, cx: f32, cy: f32, s: f32, col: C) {
    let pts = [(cx - 5.0 * s, cy - 7.5 * s), (cx + 8.0 * s, cy), (cx - 5.0 * s, cy + 7.5 * s)];
    p.fill_poly(&pts, col);
    p.polyline(&[pts[0], pts[1], pts[2], pts[0], pts[1]], col, 2.4 * s);
}

pub fn glyph_pause(p: &mut P, cx: f32, cy: f32, s: f32, col: C) {
    p.fill_rr(cx - 6.0 * s, cy - 7.5 * s, 4.4 * s, 15.0 * s, 1.6 * s, col);
    p.fill_rr(cx + 1.6 * s, cy - 7.5 * s, 4.4 * s, 15.0 * s, 1.6 * s, col);
}

pub fn glyph_skip(p: &mut P, cx: f32, cy: f32, s: f32, col: C, forward: bool) {
    let d = if forward { 1.0 } else { -1.0 };
    let tip = cx + 4.5 * s * d;
    let back = cx - 5.5 * s * d;
    let pts = [(back, cy - 6.5 * s), (tip, cy), (back, cy + 6.5 * s)];
    p.fill_poly(&pts, col);
    p.polyline(&[pts[0], pts[1], pts[2], pts[0], pts[1]], col, 2.2 * s);
    let bx = cx + 6.5 * s * d;
    p.fill_rr(bx - 1.3 * s, cy - 7.0 * s, 2.6 * s, 14.0 * s, 1.2 * s, col);
}

fn chevron(p: &mut P, cx: f32, cy: f32, s: f32, col: C, dir: f32) {
    // dir: 1 right, -1 left
    p.polyline(
        &[(cx - 2.5 * s * dir, cy - 5.0 * s), (cx + 2.5 * s * dir, cy), (cx - 2.5 * s * dir, cy + 5.0 * s)],
        col,
        2.0 * s,
    );
}

pub fn keycap(p: &mut P, label: &str, rx: f32, cy: f32, small: bool) -> f32 {
    let pal = p.pal;
    let size = if small { 11.0 } else { 11.5 };
    let tw = p.measure(label, size, W_SEMI);
    let w = (tw + 12.0).max(22.0);
    let h = if small { 20.0 } else { 22.0 };
    let x = rx - w;
    let y = cy - h * 0.5;
    p.fill_rr(x, y + 1.0, w, h, 6.0, pal.hair.a(1.6));
    p.fill_rr(x, y, w, h, 6.0, pal.raised.mix(WHITE, 0.25 - 0.22 * pal.dark));
    p.stroke_rr(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 5.5, pal.hair, 1.0);
    p.text_c(label, x + w * 0.5, cy, size, W_SEMI, pal.t2, 200.0);
    w
}

fn min_left(st: &PlayerState) -> String {
    let left = (st.duration - st.position).max(0.0);
    remaining_text(left)
}

pub fn remaining_text(left: f64) -> String {
    let m = (left / 60.0).round() as i64;
    if m < 1 {
        "under a minute left".to_string()
    } else if m < 60 {
        format!("{} min left", m)
    } else {
        format!("{} h {} min left", m / 60, m % 60)
    }
}

impl S {
    // ------------------------------------------------------------ frame

    pub(super) fn paint_all(&mut self, p: &mut P, st: &PlayerState, data: &UiData, c: &Clock) {
        self.schedule(st, data, c);
        let media = st.has_media();
        if media {
            self.draw_cover(p, st, c);
            let env = super::music::Env {
                shift: self.sheet_shift.get(c) * (SHEET_W + 12.0),
                bar_m: if st.fullscreen { 16.0 } else { 12.0 },
                chrome: self.chrome_on,
                spectrum: data.music.spectrum.as_deref().filter(|_| st.music && data.music.serial == data.open_serial),
                pos: self.shown_pos(st, c.now),
                speed: st.speed,
            };
            self.mus.draw(p, c, &env);
        }
        let sv = if media { self.start_tw.get(c) } else { 1.0 };
        if !media || sv > 0.01 {
            self.draw_start(p, st, data, c, sv, media);
        }
        if media {
            self.draw_playing(p, st, data, c);
        } else {
            self.seek_geom = None;
            (self.vol_geom, self.speed_geom) = (None, None);
            self.draw_sheet_dim(p, c);
            self.draw_subs(p, st, data, c);
        }
        self.sync_update(data, c.now);
        self.draw_tabs(p, st, data, c);
        self.draw_update_card(p, data, c);
        self.draw_popups(p, st, data, c);
        self.draw_feedback(p, st, c);
        self.draw_drag(p, st, c);
        self.draw_sheet(p, st, data, c);
        self.draw_drawer(p, st, data, c);
        self.draw_taskbar_vol(p, st, c);
        self.draw_tooltip(p, c);
        self.draw_focus(p, c);
    }

    /// Timers that need a wake-up while nothing animates.
    fn schedule(&mut self, st: &PlayerState, data: &UiData, c: &Clock) {
        let now = c.now;
        if self.chrome_on && st.is_playing() {
            c.wake_at(self.last_act + 2.5);
        }
        self.fit_wake(c);
        self.zoom_wake(c);
        if let Some(t) = self.upnext_at {
            c.wake_at(t + 5.0);
        }
        if let Some(pl) = &self.pill {
            if pl.clear_error {
                c.wake_at(pl.at + 1.6);
            }
        }
        if !self.vol_hover && !self.vol_drag && self.vol_open.target() > 0.5 {
            c.wake_at(self.vol_left_at + 0.4);
            if now >= self.vol_left_at + 0.4 {
                self.vol_open.out(0.0, now, 0.25);
            }
        }
        if self.tip_id != Id::None && self.pop.is_none() && self.tip_vis.target() < 0.5 {
            if now >= self.tip_since + 0.5 {
                self.tip_vis.out(1.0, now, 0.12);
            } else {
                c.wake_at(self.tip_since + 0.5);
            }
        }
        if self.sub_tw.running(now) {
            c.wake_at(now + 0.033);
        } else if st.has_media() && (self.sub_tw.at(now) * self.dpi / 96.0).round() as u32 != self.sub_sent {
            c.wake_at(now + 0.001);
        }
        if let Some(t) = self.load_since {
            if now < t + 0.25 {
                c.wake_at(t + 0.25);
            }
        }
        if let Some(t) = self.resume_at {
            c.wake_at(t + 6.0);
        }
        if let Some((_, t)) = self.sug_at.filter(|_| self.sug_tw.target() > 0.5) {
            c.wake_at(t + super::lists::SUGGEST_S);
        }
        let _ = data;
    }

    // ------------------------------------------------------------ start screen

    fn draw_start(&mut self, p: &mut P, st: &PlayerState, data: &UiData, c: &Clock, vis: f32, leaving: bool) {
        let pal = p.pal;
        let (w, h) = (p.w, p.h);
        let now = c.now;
        let t0 = if self.start_t0.is_nan() { now } else { self.start_t0 };
        p.push_alpha(vis);
        // Background: base, three soft blobs drifting into place once, faint dot grid.
        p.fill_rect(0.0, 0.0, w, h, pal.base);
        let drift = 1.0 - ease(Ease::Out, (c.since(t0, 0.9) / 0.9).clamp(0.0, 1.0));
        let big = w.max(h);
        let d = 40.0 * drift * p.mot;
        p.blob(w * 0.16 - d, h * 0.18 - d * 0.5, big * 0.42, pal.blobs[0]);
        p.blob(w * 0.86 + d, h * 0.28 - d * 0.4, big * 0.38, pal.blobs[1]);
        p.blob(w * 0.52 + d * 0.3, h * 0.98 + d, big * 0.46, pal.blobs[2]);
        p.dots(w, h, pal.t1.with_a(0.07 + 0.03 * pal.dark), self.dpi);

        // Layout: orb block and the Continue watching card.
        let show_recents = !data.recents.is_empty() && data.settings.remember_position;
        let orb_block = 184.0;
        let avail_h = h - 2.0 * TAB_H - 16.0;
        let row_h = 52.0;
        let mut rows = data.recents.len().min(6);
        let card_w = (w - 48.0).min(520.0);
        let mut side = false;
        if show_recents {
            let need = orb_block + 28.0 + 46.0 + rows as f32 * row_h;
            if need > avail_h && w >= 760.0 {
                side = true;
            }
            let room = if side { avail_h - 46.0 } else { avail_h - orb_block - 28.0 - 46.0 };
            rows = rows.min(((room / row_h).floor().max(1.0)) as usize);
        }
        let card_h = 46.0 + rows as f32 * row_h + 8.0;
        let (ocx, ocy, card_x, card_y, card_w) = if !show_recents {
            (w * 0.5, h * 0.5 - 30.0, 0.0, 0.0, 0.0)
        } else if side {
            let cw = (w * 0.5 - 24.0).min(520.0);
            (w * 0.27, h * 0.5 - 30.0, w * 0.5, (h - card_h) * 0.5, cw)
        } else {
            let total = orb_block + 28.0 + card_h;
            let top = ((h - total) * 0.5).max(TAB_H + 4.0);
            (w * 0.5, top + 56.0, (w - card_w) * 0.5, top + orb_block + 28.0, card_w)
        };

        let eng = self.engine_tw.get(c);
        if eng < 0.99 {
            self.draw_orb(p, st, c, ocx, ocy, (1.0 - eng) * if leaving { 1.0 } else { 1.0 }, leaving);
        }
        if eng > 0.01 {
            self.draw_card(p, st, data, c, Some((ocx, ocy + 20.0)), eng);
        }
        if show_recents && rows > 0 {
            let leave = if leaving { 1.0 - vis } else { 0.0 };
            p.push_move(0.0, 16.0 * leave);
            self.draw_recents(p, data, c, card_x, card_y, card_w, rows, t0);
            p.pop();
        }
        p.pop_alpha();
    }

    fn draw_orb(&mut self, p: &mut P, st: &PlayerState, c: &Clock, cx: f32, cy: f32, a: f32, leaving: bool) {
        let pal = p.pal;
        let now = c.now;
        let t0 = if self.start_t0.is_nan() { now } else { self.start_t0 };
        let pop_t = (c.since(t0, 0.4) / 0.4).clamp(0.0, 1.0);
        let pop = 0.8 + 0.2 * ease(Ease::Spring, pop_t);
        let (hv, pr) = self.hp(Id::Orb, c);
        let dg = self.drag_tw.get(c);
        let bad = matches!(self.drag.as_ref().map(|d| &d.kind), Some(DragKind::Bad));
        let bad_flash = timed(c, self.bad_at, 0.05, 0.4, 0.3);
        let red = if bad { dg } else { bad_flash };
        let mut s = pop * (1.0 + 0.05 * hv - 0.06 * pr) * (1.0 + 0.2 * dg);
        if leaving {
            s *= 0.5 + 0.5 * a;
        }
        let shake = {
            let t = (now - self.bad_at) as f32;
            if t < 0.45 {
                c.keep();
                (t * 46.0).sin() * 7.0 * (1.0 - t / 0.45)
            } else {
                0.0
            }
        };
        let r = 56.0;
        let accent = pal.accent.mix(pal.danger, red);
        p.push_alpha(a);
        // glow
        p.blob(cx, cy + 6.0, r * (1.55 + 0.25 * hv + 0.3 * dg) * s, accent.with_a(0.30 + 0.12 * hv));
        // ripple rings while a file is dragged over
        if dg > 0.01 {
            let t = ((now - self.drag_since) % 1.4) as f32 / 1.4;
            c.keep();
            for k in 0..2 {
                let tt = (t + k as f32 * 0.5) % 1.0;
                p.stroke_circle(cx, cy, r * s * (1.0 + 0.7 * tt), accent.with_a(0.45 * (1.0 - tt) * dg), 2.0);
            }
        }
        p.push_scale(s, cx, cy);
        p.fill_circle(cx, cy + 3.0, r, accent.mix(C::hex(0x000000), 0.3).with_a(0.25));
        p.fill_circle(cx, cy, r, accent);
        p.fill_circle(cx, cy - r * 0.35, r * 0.62, WHITE.with_a(0.07));
        p.icon_flat(ic::OPEN, cx, cy, 38.0, pal.on_accent);
        p.pop();
        let orb_r = R::new(cx - r, cy - r, 2.0 * r, 2.0 * r);
        if !leaving && a > 0.5 {
            self.hit(orb_r, Id::Orb, true);
        }
        // label + keycap
        let rise = 8.0 * (1.0 - ease(Ease::Out, (c.since(t0 + 0.08, 0.35) / 0.35).clamp(0.0, 1.0)));
        let label = if dg > 0.5 {
            if bad {
                CANT_PLAY
            } else {
                "Drop to play"
            }
        } else if bad_flash > 0.01 {
            CANT_PLAY
        } else {
            "Open video or music"
        };
        let ly = cy + r + 26.0 + rise * p.mot + 10.0 * dg;
        p.push_move(shake, 0.0);
        let lc = pal.t1.mix(pal.danger, red);
        p.text_c(label, cx, ly, 15.0, W_SEMI, lc, 400.0);
        p.pop();
        let ky = ly + 30.0;
        p.push_alpha(1.0 - dg);
        let w1 = p.measure("Ctrl", 11.5, W_SEMI) + 12.0;
        let w2 = 22.0;
        let total = w1 + 6.0 + w2;
        keycap(p, "Ctrl", cx - total * 0.5 + w1, ky, false);
        keycap(p, "O", cx + total * 0.5, ky, false);
        p.pop_alpha();
        p.pop_alpha();
        let _ = st;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_recents(&mut self, p: &mut P, data: &UiData, c: &Clock, x: f32, y: f32, w: f32, rows: usize, t0: f64) {
        let pal = p.pal;
        let now = c.now;
        let row_h = 52.0;
        // Rows below a removed one glide up.
        let paths: Vec<PathBuf> = data.recents.iter().take(rows).map(|r| r.path.clone()).collect();
        if paths != self.last_recents {
            self.last_recents = paths.clone();
        }
        let card_t = (c.since(t0 + 0.05, 0.3) / 0.3).clamp(0.0, 1.0);
        let ca = ease(Ease::Out, card_t);
        let ghost_t = self.ghost.as_ref().map(|g| ((now - g.2) / 0.22) as f32).unwrap_or(1.0);
        let ghost_h = if ghost_t < 1.0 { row_h * (1.0 - ease(Ease::Out, ghost_t)) } else { 0.0 };
        let target_h = 46.0 + rows as f32 * row_h + 8.0;
        let ht = tw(&mut self.item_w, Id::RecentsCard, target_h);
        ht.out(target_h, now, 0.25);
        let card_h = ht.get(c) + ghost_h * 0.0;
        p.push_alpha(ca);
        p.push_move(0.0, 10.0 * (1.0 - ca));
        p.glass(x, y, w, card_h, 18.0, 1.0);
        self.hit(R::new(x, y, w, card_h), Id::RecentsCard, false);
        p.text(if data.recents.iter().any(|r| is_audio_path(&r.path)) { "Continue" } else { "Continue watching" }, x + 18.0, y + 16.0, 12.0, W_SEMI, pal.t3, w - 36.0);
        p.clip(x, y + 40.0, w, card_h - 40.0);
        if let Some((g, gy, gt0)) = self.ghost.clone() {
            let t = ((now - gt0) / 0.22) as f32;
            if t < 1.0 {
                c.keep();
                p.push_alpha(1.0 - t);
                p.push_move(-16.0 * t, 0.0);
                self.draw_recent_row(p, c, &g, 255, x, y + 42.0 + gy, w, 1.0, false);
                p.pop();
                p.pop_alpha();
            } else {
                self.ghost = None;
            }
        }
        for (i, r) in data.recents.iter().take(rows).enumerate() {
            let target = i as f32 * row_h;
            let fresh = !self.recent_y.contains_key(&r.path);
            let yt = self.recent_y.entry(r.path.clone()).or_insert_with(|| Tween::new(target));
            if fresh {
                yt.snap(target);
            }
            yt.out(target, now, 0.25);
            let ry = yt.get(c);
            let st_t = (c.since(t0 + 0.12 + i as f64 * 0.04, 0.3) / 0.3).clamp(0.0, 1.0);
            let ra = ease(Ease::Out, st_t);
            let prog_t = ease(Ease::Out, (c.since(t0 + 0.2 + i as f64 * 0.04, 0.4) / 0.4).clamp(0.0, 1.0));
            p.push_alpha(ra);
            p.push_move(0.0, 8.0 * (1.0 - ra));
            self.draw_recent_row(p, c, r, i as u8, x, y + 42.0 + ry, w, prog_t, ra > 0.5);
            p.pop();
            p.pop_alpha();
        }
        p.unclip();
        p.pop();
        p.pop_alpha();
        let _ = pal;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_recent_row(&mut self, p: &mut P, c: &Clock, r: &RecentItem, i: u8, x: f32, y: f32, w: f32, prog: f32, live: bool) {
        let pal = p.pal;
        let rr = R::new(x + 6.0, y, w - 12.0, 52.0);
        let id = Id::Recent(i);
        let xid = Id::RecentX(i);
        let (hv, pr) = self.hp(id, c);
        let (xh, xp) = self.hp(xid, c);
        let hv = hv.max(xh);
        p.push_scale(1.0 - 0.03 * pr, rr.cx(), rr.cy());
        p.fill_rr(rr.x, rr.y + 2.0, rr.w, rr.h - 4.0, 12.0, pal.accent.with_a(0.07 * hv + 0.05 * pr));
        // film tile
        let tx = rr.x + 10.0;
        let ty = rr.cy() - 18.0;
        p.fill_rr(tx, ty, 36.0, 36.0, 10.0, pal.accent.with_a(0.13));
        p.icon(if is_audio_path(&r.path) { ic::NOTE } else { ic::FILM }, tx + 18.0, ty + 18.0, 17.0, pal.accent);
        let text_x = tx + 48.0;
        let text_w = rr.r() - text_x - 40.0;
        p.text_v(&r.title, text_x, rr.y + 17.0, 13.5, W_SEMI, pal.t1, text_w);
        let left = if r.duration > 0.0 { remaining_text(r.duration - r.position) } else { String::new() };
        // Folder (own direction, may be Persian) then the English "· 24 min left" part.
        let mut sx = text_x;
        if !r.folder.is_empty() {
            sx += p.text_v(&r.folder, sx, rr.y + 35.0, 12.0, W_REG, pal.t3, text_w * 0.6);
        }
        if !left.is_empty() {
            let part = if r.folder.is_empty() { left } else { format!("  \u{00B7}  {}", left) };
            p.text_v(&part, sx, rr.y + 35.0, 12.0, W_REG, pal.t3, (text_x + text_w - sx).max(10.0));
        }
        // progress line
        let frac = if r.duration > 0.0 { (r.position / r.duration).clamp(0.0, 1.0) as f32 } else { 0.0 };
        let lx = text_x;
        let lw = rr.r() - 14.0 - lx;
        p.fill_rr(lx, rr.b() - 5.0, lw, 2.0, 1.0, pal.t1.with_a(0.08));
        p.fill_rr(lx, rr.b() - 5.0, lw * frac * prog, 2.0, 1.0, pal.accent);
        // remove (x) slides in on hover
        let xr = R::new(rr.r() - 36.0, rr.cy() - 14.0, 28.0, 28.0);
        p.push_alpha(hv);
        p.push_move(8.0 * (1.0 - hv), 0.0);
        p.push_scale(1.0 - 0.12 * xp, xr.cx(), xr.cy());
        p.fill_circle(xr.cx(), xr.cy(), 13.0, pal.t1.with_a(0.06 + 0.08 * xh));
        p.icon(ic::CANCEL, xr.cx(), xr.cy(), 10.0, pal.t2.mix(pal.danger, xh));
        p.pop();
        p.pop();
        p.pop_alpha();
        p.pop();
        if live && i != 255 {
            self.hit(rr, id, true);
            self.hit(xr, xid, false);
        }
    }

    /// Error card ("Can't play this file") or the engine-missing card (start screen).
    fn draw_card(&mut self, p: &mut P, st: &PlayerState, data: &UiData, c: &Clock, center: Option<(f32, f32)>, a: f32) {
        let pal = p.pal;
        let now = c.now;
        let engine = data.engine_missing && !st.has_media();
        let (w, h) = (p.w, p.h);
        let cw = (w - 32.0).min(400.0);
        let (title, line, file) = if engine {
            (
                "Player engine missing",
                "libmpv-2.dll was not found next to the app.".to_string(),
                String::new(),
            )
        } else {
            (
                "Can't play this file",
                st.error.clone().unwrap_or_else(|| "This file could not be opened.".into()),
                st.path.as_deref().map(file_name).unwrap_or_default(),
            )
        };
        let line_l = p.tx.layout_wrap(&line, 13.5, W_REG, cw - 48.0, true);
        let line_h = line_l.as_ref().map(|l| l.h).unwrap_or(20.0);
        let ch = 24.0 + 44.0 + 16.0 + 22.0 + 8.0 + line_h + if file.is_empty() { 0.0 } else { 22.0 } + 20.0 + 36.0 + 24.0;
        let (cx, cy) = center.unwrap_or((w * 0.5, h * 0.5));
        let x = cx - cw * 0.5;
        let y = (cy - ch * 0.5).max(TAB_H + 8.0);
        let shake = {
            let t = (now - self.shake_at) as f32;
            if t < 0.45 {
                c.keep();
                (t * 46.0).sin() * 8.0 * (1.0 - t / 0.45)
            } else {
                0.0
            }
        };
        p.push_alpha(a);
        p.push_move(shake, 16.0 * (1.0 - a));
        p.glass(x, y, cw, ch, 20.0, 1.4);
        self.hit(R::new(x, y, cw, ch), Id::CardBg, false);
        // icon pops
        let it = ease(Ease::Spring, (c.since(self.err_at.max(self.start_t0.max(0.0)), 0.45) / 0.45).clamp(0.0, 1.0));
        let icx = cx;
        let icy = y + 24.0 + 22.0;
        p.push_scale(0.6 + 0.4 * it, icx, icy);
        p.fill_circle(icx, icy, 22.0, pal.danger.with_a(0.14));
        p.text_c("!", icx, icy, 22.0, W_BOLD, pal.danger, 40.0);
        p.pop();
        let mut ty = icy + 22.0 + 16.0;
        p.text_c(title, cx, ty + 11.0, 16.0, W_SEMI, pal.t1, cw - 32.0);
        ty += 30.0;
        if let Some(l) = line_l {
            p.draw(&l, x + 24.0, ty, pal.t2);
        }
        ty += line_h;
        if !file.is_empty() {
            p.text_c(&file, cx, ty + 12.0, 12.5, W_REG, pal.t3, cw - 48.0);
            ty += 22.0;
        }
        ty += 20.0;
        // buttons
        let (prim, sec): (&str, Option<&str>) = if engine {
            ("Check again", Some("Open app folder"))
        } else {
            ("Open another file", if st.has_next { Some("Next file") } else { None })
        };
        let pw = p.measure(prim, 13.5, W_SEMI) + 36.0;
        let sw = sec.map(|s| p.measure(s, 13.5, W_SEMI) + 32.0).unwrap_or(0.0);
        let gap = if sec.is_some() { 10.0 } else { 0.0 };
        let total = pw + gap + sw;
        let bx = cx - total * 0.5;
        let spin = engine && self.retry_at.is_some();
        self.card_button(p, c, Id::CardPrimary, R::new(bx, ty, pw, 36.0), prim, true, spin, a > 0.5);
        if let Some(s) = sec {
            self.card_button(p, c, Id::CardSecondary, R::new(bx + pw + gap, ty, sw, 36.0), s, false, false, a > 0.5);
        }
        p.pop();
        p.pop_alpha();
    }

    #[allow(clippy::too_many_arguments)]
    fn card_button(&mut self, p: &mut P, c: &Clock, id: Id, r: R, label: &str, primary: bool, spin: bool, live: bool) {
        let pal = p.pal;
        let (hv, pr) = self.hp(id, c);
        p.push_scale(1.0 - 0.04 * pr, r.cx(), r.cy());
        if primary {
            p.shadow_rr(r.x, r.y, r.w, r.h, 12.0, 0.6 + 0.6 * hv);
            p.fill_rr(r.x, r.y, r.w, r.h, 12.0, pal.accent.mix(WHITE, 0.1 * hv));
            if spin {
                c.keep();
                let a0 = ((c.now * 400.0) % 360.0) as f32;
                p.arc(r.cx(), r.cy(), 8.0, a0, 270.0, pal.on_accent, 2.2);
            } else {
                p.text_c(label, r.cx(), r.cy(), 13.5, W_SEMI, pal.on_accent, r.w);
            }
        } else {
            p.fill_rr(r.x, r.y, r.w, r.h, 12.0, pal.raised.mix(pal.t1, 0.06 * hv));
            p.stroke_rr(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0, 11.5, pal.hair, 1.0);
            p.text_c(label, r.cx(), r.cy(), 13.5, W_SEMI, pal.t1, r.w);
        }
        p.pop();
        if live {
            self.hit(r, id, true);
        }
    }

    // ------------------------------------------------------------ playing view

    fn draw_cover(&mut self, p: &mut P, st: &PlayerState, c: &Clock) {
        let pal = p.pal;
        let cv = self.cover_tw.get(c);
        if cv > 0.002 {
            p.push_alpha(cv);
            p.fill_rect(0.0, 0.0, p.w, p.h, pal.stage);
            p.pop_alpha();
        }
        let dm = self.dim_tw.get(c);
        if dm > 0.002 {
            p.fill_rect(0.0, 0.0, p.w, p.h, C::hex(0x000000).with_a(dm));
        }
        let _ = st;
    }

    fn draw_sheet_dim(&mut self, p: &mut P, c: &Clock) {
        let t = self.sheet_tw.get(c);
        if t > 0.002 {
            p.fill_rect(0.0, 0.0, p.w, p.h, C::hex(0x05070c).with_a(0.2 * t));
            if self.sheet_open {
                self.hit(R::new(0.0, 0.0, p.w, p.h), Id::SheetDim, false);
            }
        }
    }

    fn draw_playing(&mut self, p: &mut P, st: &PlayerState, data: &UiData, c: &Clock) {
        let pal = p.pal;
        let (w, h) = (p.w, p.h);
        let now = c.now;
        let ch = self.chrome_tw.get(c);

        // Shades behind the glass (fade with the bar). The music stage is calm enough without them.
        let film = 1.0 - self.mus.on.get(c);
        if ch * film > 0.002 {
            p.push_alpha(ch * film);
            p.vgrad(0.0, h - 140.0, w, 140.0, pal.shade.with_a(0.0), pal.shade);
            p.vgrad(0.0, 0.0, w, 90.0, pal.shade.a(0.8), pal.shade.with_a(0.0));
            p.pop_alpha();
        }

        // The settings darken the film, but not the text whose look is chosen there.
        let dimmed = self.sheet_tw.get(c) > 0.002;
        if !dimmed {
            self.draw_subs(p, st, data, c);
        }

        // Loading spinner (only after 250 ms).
        let want_spin = self.load_since.map(|t| now - t >= 0.25).unwrap_or(false);
        self.spin_tw.out(if want_spin { 1.0 } else { 0.0 }, now, 0.2);
        let sp = self.spin_tw.get(c);
        if sp > 0.01 {
            c.keep();
            let a0 = ((now % 0.9) / 0.9 * 360.0) as f32;
            let (cx, cy) = self.middle(st);
            p.push_alpha(sp);
            p.stroke_circle(cx, cy, 20.0, WHITE.with_a(0.16), 3.5);
            p.arc(cx, cy, 20.0, a0, 100.0, pal.accent, 3.5);
            p.pop_alpha();
        }

        // Can't play card.
        let ea = self.err_tw.get(c);
        if ea > 0.01 {
            self.draw_card(p, st, data, c, None, ea);
        }

        // Replay at the end.
        let rp = self.replay_tw.get(c);
        if rp > 0.01 {
            let (hv, pr) = self.hp(Id::Replay, c);
            let cx = w * 0.5;
            let cy = h * 0.5;
            let s = (0.7 + 0.3 * rp) * (1.0 + 0.06 * hv - 0.06 * pr);
            p.push_alpha(rp.min(1.0));
            p.blob(cx, cy + 8.0, 44.0 * 1.6, pal.accent.with_a(0.35));
            p.push_scale(s, cx, cy);
            p.fill_circle(cx, cy, 44.0, pal.accent);
            p.icon_flat(ic::REPLAY, cx, cy, 32.0, pal.on_accent);
            p.pop();
            p.pop_alpha();
            if self.replay_tw.target() > 0.5 {
                self.hit(R::new(cx - 44.0, cy - 44.0, 88.0, 88.0), Id::Replay, true);
            }
        }

        let m = if st.fullscreen { 16.0 } else { 12.0 };
        let bar_top = h - m - 76.0;

        // Up next card.
        let up = self.upnext_tw.get(c);
        if up > 0.01 {
            self.draw_upnext(p, st, data, c, w - m - 300.0, bar_top - 12.0 - 72.0, up);
        }

        // Subtitle found online.
        self.draw_suggestion(p, data, c, w - m, bar_top - 12.0);

        // Resume pill.
        if let Some(t0) = self.resume_at {
            let t = (now - t0) as f32;
            if t >= 6.3 {
                self.resume_at = None;
            } else {
                self.draw_resume(p, c, m, bar_top - 12.0 - 44.0, t);
            }
        }

        self.draw_sheet_dim(p, c);
        if dimmed {
            self.draw_subs(p, st, data, c);
        }
        self.draw_bar(p, st, data, c, m);
    }

    /// Middle of the picture, or of the cover.
    fn middle(&self, st: &PlayerState) -> (f32, f32) {
        if st.music && self.mus.middle.0 > 0.0 {
            self.mus.middle
        } else {
            (self.w * 0.5, self.h * 0.5)
        }
    }

    fn draw_upnext(&mut self, p: &mut P, st: &PlayerState, data: &UiData, c: &Clock, x: f32, y: f32, a: f32) {
        let pal = p.pal;
        let now = c.now;
        let (cw, chh) = (300.0, 72.0);
        let t = self.upnext_at.map(|t0| ((now - t0) / 5.0).clamp(0.0, 1.0) as f32).unwrap_or(1.0);
        if self.upnext_at.is_some() {
            c.keep();
        }
        let (hv, pr) = self.hp(Id::UpNext, c);
        p.push_alpha(a);
        p.push_move(24.0 * (1.0 - a), 0.0);
        p.push_scale(1.0 - 0.02 * pr, x + cw * 0.5, y + chh * 0.5);
        p.glass(x, y, cw, chh, 18.0, 1.2);
        p.fill_rr(x, y, cw, chh, 18.0, pal.accent.with_a(0.05 * hv));
        let bcx = x + 14.0 + 22.0;
        let bcy = y + chh * 0.5;
        p.fill_circle(bcx, bcy, 20.0, pal.accent);
        glyph_play(p, bcx + 1.0, bcy, 0.75, pal.on_accent);
        p.stroke_circle(bcx, bcy, 24.5, pal.accent.with_a(0.18), 2.5);
        p.arc(bcx, bcy, 24.5, 0.0, 360.0 * (1.0 - t), pal.accent, 2.5);
        let tx = bcx + 34.0;
        let cancel_w = p.measure("Cancel", 13.0, W_SEMI) + 20.0;
        let tw_ = x + cw - tx - cancel_w - 14.0;
        p.text("Up next", tx, y + 15.0, 12.0, W_SEMI, pal.t3, tw_);
        p.text(data.next_title.unwrap_or("Next file"), tx, y + 34.0, 13.5, W_SEMI, pal.t1, tw_);
        let cr = R::new(x + cw - 10.0 - cancel_w, y + chh * 0.5 - 15.0, cancel_w, 30.0);
        let (ch_, cp) = self.hp(Id::UpNextCancel, c);
        p.push_scale(1.0 - 0.05 * cp, cr.cx(), cr.cy());
        p.fill_rr(cr.x, cr.y, cr.w, cr.h, 10.0, pal.t1.with_a(0.05 + 0.07 * ch_));
        p.text_c("Cancel", cr.cx(), cr.cy(), 13.0, W_SEMI, pal.t2, cr.w);
        p.pop();
        p.pop();
        p.pop();
        p.pop_alpha();
        if self.upnext_tw.target() > 0.5 {
            self.hit(R::new(x, y, cw, chh), Id::UpNext, true);
            self.hit(cr, Id::UpNextCancel, true);
        }
        let _ = st;
    }

    fn draw_resume(&mut self, p: &mut P, c: &Clock, x: f32, y: f32, t: f32) {
        let pal = p.pal;
        let a = if t < 0.25 {
            c.keep();
            ease(Ease::Out, t / 0.25)
        } else if t < 6.0 {
            1.0
        } else {
            c.keep();
            1.0 - ease(Ease::InOut, (t - 6.0) / 0.3)
        };
        let label = format!("Resumed at {}", fmt_time(self.resume_pos, self.resume_pos >= 3600.0));
        let lw = p.measure(&label, 13.5, W_SEMI);
        let bw = p.measure("Start over", 13.0, W_SEMI) + 22.0;
        let pw = 16.0 + lw + 12.0 + bw + 6.0;
        let ph = 44.0;
        let rise = if t < 6.0 { 10.0 * (1.0 - a) } else { 10.0 * (1.0 - a) };
        p.push_alpha(a);
        p.push_move(0.0, rise);
        p.glass(x, y, pw, ph, 16.0, 1.0);
        p.text_v(&label, x + 16.0, y + ph * 0.5, 13.5, W_SEMI, pal.t1, lw + 2.0);
        let br = R::new(x + pw - 6.0 - bw, y + 6.0, bw, ph - 12.0);
        let (hv, pr) = self.hp(Id::ResumeStart, c);
        p.push_scale(1.0 - 0.05 * pr, br.cx(), br.cy());
        p.fill_rr(br.x, br.y, br.w, br.h, 11.0, pal.accent.with_a(0.12 + 0.08 * hv));
        p.text_c("Start over", br.cx(), br.cy(), 13.0, W_SEMI, pal.accent, br.w);
        p.pop();
        // drain line (6 s)
        if t < 6.0 {
            c.keep();
        }
        let left = (1.0 - t / 6.0).clamp(0.0, 1.0);
        p.fill_rr(x + 14.0, y + ph - 3.0, (pw - 28.0) * left, 2.0, 1.0, pal.accent.with_a(0.7));
        p.pop();
        p.pop_alpha();
        if t < 6.0 && !self.resume_done {
            self.hit(R::new(x, y, pw, ph), Id::ResumePill, false);
            self.hit(br, Id::ResumeStart, true);
        }
    }

    // ------------------------------------------------------------ control bar

    fn item(&mut self, c: &Clock, id: Id, w: f32, want: bool) -> (f32, f32) {
        let now = c.now;
        let v = tw(&mut self.item_vis, id, if want { 1.0 } else { 0.0 });
        v.out(if want { 1.0 } else { 0.0 }, now, 0.2);
        let vv = v.get(c);
        let wt = tw(&mut self.item_w, id, w);
        wt.out(w, now, 0.2);
        (wt.get(c), vv)
    }

    fn draw_bar(&mut self, p: &mut P, st: &PlayerState, data: &UiData, c: &Clock, m: f32) {
        let pal = p.pal;
        let now = c.now;
        let ch = self.chrome_tw.get(c);
        let (w, h) = (p.w, p.h);
        let shift = self.sheet_shift.get(c) * (SHEET_W + 12.0);
        let bx = m;
        let bw = (w - 2.0 * m - shift).max(200.0);
        let bh = 76.0;
        let by = h - m - bh;
        if ch <= 0.01 {
            self.seek_geom = None;
            (self.vol_geom, self.speed_geom) = (None, None);
            return;
        }
        let live = !st.has_media() || self.chrome_on || ch > 0.3;
        p.push_alpha(ch);
        p.push_move(0.0, 14.0 * (1.0 - ch));
        p.glass(bx, by, bw, bh, 18.0, 1.0);
        if live {
            self.hit(R::new(bx, by, bw, bh), Id::BarBg, false);
        }

        // Seek row.
        self.draw_seek(p, st, c, bx + 16.0, bx + bw - 16.0, by + 15.0, R::new(bx, by, bw, bh), live);

        // Button row.
        let row_y = by + 30.0;
        let eq_w = bw + 2.0 * m;

        // Volume slider width (slides open on hover / drag, closes 400 ms after leaving).
        let open = self.vol_hover || self.vol_drag || now - self.vol_left_at < 0.4;
        self.vol_open.out(if open { 1.0 } else { 0.0 }, now, 0.25);
        let vs_w = 84.0 * self.vol_open.get(c);

        // Time text.
        let long = st.duration >= 3600.0;
        let pos = self.shown_pos(st, now);
        let music = st.music;
        // Music has fewer buttons, so it keeps them longer. Where there is no room for both, the time makes way for the
        // open volume slider.
        let time_s = if eq_w < if music { 600.0 } else { 520.0 } {
            fmt_time(pos, long)
        } else if self.time_remaining {
            format!("\u{2212}{} / {}", fmt_time(st.duration - pos, long), fmt_time(st.duration, long))
        } else {
            format!("{} / {}", fmt_time(pos, long), fmt_time(st.duration, long))
        };
        self.time.set(&time_s, now);
        let time_w = self.time_width(p, &time_s);

        let speed_s = fmt_speed(st.speed);
        self.speed_txt.set(&speed_s, now);
        if self.speed_drag {
            self.speed_txt.prev.clear();
        }
        let speed_w = speed_text_w(p, &speed_s);
        // A window that became too small for the button has the slider in More.
        self.speed_on &= eq_w >= if music { 470.0 } else { 600.0 };
        let ss_w = self.speed_width(c);

        let right_items = [
            (Id::ListBtn, 40.0, eq_w >= if music { 420.0 } else { 560.0 }),
            (Id::MoreBtn, 40.0, eq_w < if music { 470.0 } else { 640.0 }),
            (Id::FitBtn, 40.0, !music && eq_w >= 640.0),
            (Id::SpeedBtn, speed_w + ss_w, eq_w >= if music { 470.0 } else { 600.0 }),
            (Id::AvBtn, 40.0, !music),
        ];
        // Beside an open slider the time may have no room.
        let sliders = 84.0 * self.vol_open.target() + speed::SLIDER_W * self.speed_open.target();
        let buttons = right_items.iter().filter(|i| i.2 && i.0 != Id::SpeedBtn).count() + 3 + (st.has_next || music) as usize + music as usize;
        let room = sliders < 1.0 || 42.0 * buttons as f32 + speed_w + sliders + time_w + 40.0 < bw;
        let left_items = [
            (Id::Prev, 40.0, music || eq_w >= 520.0),
            (Id::Play, 40.0, true),
            (Id::Next, 40.0, st.has_next && (music || eq_w >= 520.0)),
            (Id::ModeBtn, 40.0, music && eq_w >= 420.0),
            (Id::VolIcon, 40.0 + vs_w, true),
            (Id::Time, time_w + 16.0, room),
        ];
        let mut x = bx + 8.0;
        let mut placed: Vec<(Id, R, f32)> = Vec::new();
        for (id, iw, want) in left_items {
            let (ww, v) = self.item(c, id, iw, want);
            let eff = ww * v;
            if v > 0.01 {
                placed.push((id, R::new(x, row_y, ww, 40.0), v));
            }
            x += eff + 2.0 * v;
        }
        let mut rx = bx + bw - 8.0;
        for (id, iw, want) in right_items {
            let (ww, v) = self.item(c, id, iw, want);
            let eff = ww * v;
            if v > 0.01 {
                placed.push((id, R::new(rx - eff + (eff - ww) * 0.5, row_y, ww, 40.0), v));
            }
            rx -= eff + 2.0 * v;
        }
        for (id, r, v) in placed {
            self.draw_bar_item(p, st, data, c, id, r, v, live);
        }

        self.bar_r = R::new(bx, by, bw, bh);
        p.pop();
        p.pop_alpha();
        let _ = pal;
    }

    fn time_width(&mut self, p: &mut P, s: &str) -> f32 {
        let dw = p.tx.digit_width(13.5, W_SEMI);
        let mut w = 0.0;
        let mut b = [0u8; 4];
        for ch in s.chars() {
            w += if ch.is_ascii_digit() { dw } else { p.measure(ch.encode_utf8(&mut b), 13.5, W_SEMI) };
        }
        w
    }

    fn btn_bg(&mut self, p: &mut P, c: &Clock, id: Id, r: R, open: bool) -> f32 {
        let pal = p.pal;
        let (hv, pr) = self.hp(id, c);
        let ot = tw(&mut self.sel, id, if open { 1.0 } else { 0.0 });
        ot.out(if open { 1.0 } else { 0.0 }, c.now, 0.15);
        let o = ot.get(c);
        let a = (0.10 * hv).max(0.15 * o) + 0.08 * pr;
        p.fill_rr(r.x, r.y, r.w, r.h, 12.0, pal.accent.with_a(a));
        pr
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_bar_item(&mut self, p: &mut P, st: &PlayerState, data: &UiData, c: &Clock, id: Id, r: R, v: f32, live: bool) {
        let pal = p.pal;
        let now = c.now;
        let open_kind = self.pop.as_ref().filter(|q| q.at.is_none()).map(|q| q.kind);
        let ic_c = pal.t1;
        let cx = r.cx();
        let cy = r.cy();
        p.push_alpha(v);
        match id {
            Id::Prev | Id::Next | Id::Play | Id::ModeBtn | Id::AvBtn | Id::FitBtn | Id::MoreBtn | Id::FullBtn | Id::ListBtn => {
                let open = match id {
                    Id::AvBtn => open_kind == Some(PopKind::Av),
                    Id::FitBtn => open_kind == Some(PopKind::Fit),
                    Id::MoreBtn => open_kind == Some(PopKind::More),
                    Id::ListBtn => self.drawer_open(),
                    _ => false,
                };
                let ir = R::new(cx - 20.0, r.y, 40.0, 40.0);
                p.push_scale(v, cx, cy);
                let pr = self.btn_bg(p, c, id, ir, open);
                p.push_scale(1.0 - 0.12 * pr, cx, cy);
                let sh = p.shadow_color().with_a(0.16 + 0.2 * pal.dark);
                match id {
                    Id::Prev => {
                        glyph_skip(p, cx, cy + 1.0, 1.0, sh, false);
                        glyph_skip(p, cx, cy, 1.0, ic_c, false)
                    }
                    Id::Next => {
                        glyph_skip(p, cx, cy + 1.0, 1.0, sh, true);
                        glyph_skip(p, cx, cy, 1.0, ic_c, true)
                    }
                    Id::Play => {
                        let t = self.play_tw.get(c);
                        // old glyph shrinks to 0.5, turns -30 deg and fades; new one grows in
                        if t < 0.999 {
                            p.push_alpha(1.0 - t);
                            p.push(Xf::rot_at(-30.0 * t * p.mot, cx, cy));
                            p.push_scale(1.0 - 0.5 * t, cx, cy);
                            glyph_play(p, cx + 1.0, cy + 1.0, 1.0, sh);
                            glyph_play(p, cx + 1.0, cy, 1.0, ic_c);
                            p.pop();
                            p.pop();
                            p.pop_alpha();
                        }
                        if t > 0.001 {
                            p.push_alpha(t);
                            p.push(Xf::rot_at(30.0 * (1.0 - t) * p.mot, cx, cy));
                            p.push_scale(0.5 + 0.5 * t, cx, cy);
                            glyph_pause(p, cx, cy + 1.0, 1.0, sh);
                            glyph_pause(p, cx, cy, 1.0, ic_c);
                            p.pop();
                            p.pop();
                            p.pop_alpha();
                        }
                    }
                    Id::ModeBtn => self.draw_mode_glyph(p, c, st, cx, cy, Some(r.y + 33.0)),
                    Id::AvBtn => {
                        let on = self.sub_on_tw.get(c);
                        p.glyph_av(cx, cy, ic_c.mix(pal.accent, on));
                        if on > 0.01 {
                            let lw = 16.0 * on;
                            p.fill_rr(cx - lw * 0.5, r.y + 33.0, lw, 2.5, 1.25, pal.accent);
                        }
                    }

                    Id::FitBtn => {
                        // Marked like the subtitle button while the picture is not shown the normal way.
                        let on = self.fit_custom_tw.get(c);
                        let col = ic_c.mix(pal.accent, on);
                        // A screen, and the film on it as large as it is now.
                        let w: [f32; 3] = [0, 1, 2].map(|i| self.fit_tw[i].get(c));
                        let full = (w[0] + w[1]).min(1.0);
                        let iw = 14.0 - 7.0 * w[2];
                        let ih = 5.0 + 4.0 * full - 1.0 * w[2];
                        p.stroke_rr(cx - 9.5, cy - 7.0, 19.0, 14.0, 3.5, col, 1.5);
                        p.fill_rr(cx - iw * 0.5, cy - ih * 0.5, iw, ih, 1.5, col.a(0.9));
                        if on > 0.01 {
                            let lw = 16.0 * on;
                            p.fill_rr(cx - lw * 0.5, r.y + 33.0, lw, 2.5, 1.25, pal.accent);
                        }
                    }
                    Id::ListBtn => super::lists::glyph_list(p, cx, cy, ic_c),
                    Id::MoreBtn => p.icon(ic::MORE, cx, cy, 18.0, ic_c),
                    Id::FullBtn => {
                        let t = self.full_tw.get(c);
                        if t < 0.999 {
                            p.push_alpha(1.0 - t);
                            p.push_scale(1.0 - 0.5 * t, cx, cy);
                            p.icon(ic::FULL, cx, cy, 17.0, ic_c);
                            p.pop();
                            p.pop_alpha();
                        }
                        if t > 0.001 {
                            p.push_alpha(t);
                            p.push_scale(0.5 + 0.5 * t, cx, cy);
                            p.icon(ic::UNFULL, cx, cy, 17.0, ic_c);
                            p.pop();
                            p.pop_alpha();
                        }
                    }
                    _ => {}
                }
                p.pop();
                p.pop();
                if live && v > 0.5 {
                    self.hit(ir, id, true);
                }
            }
            Id::VolIcon => {
                let ir = R::new(r.x, r.y, 40.0, 40.0);
                p.push_scale(v, ir.cx(), cy);
                let pr = self.btn_bg(p, c, id, ir, false);
                p.push_scale(1.0 - 0.12 * pr, ir.cx(), cy);
                let g = vol_glyph(st.volume, st.muted);
                if g != self.vol_glyph.0 {
                    self.vol_glyph = (g, self.vol_glyph.0, now);
                }
                let gt = ((now - self.vol_glyph.2) / 0.18).clamp(0.0, 1.0) as f32;
                if gt < 1.0 {
                    c.keep();
                    p.push_alpha(1.0 - gt);
                    p.icon(self.vol_glyph.1, ir.cx(), cy, 18.0, ic_c);
                    p.pop_alpha();
                }
                p.push_alpha(gt);
                p.icon(g, ir.cx(), cy, 18.0, ic_c);
                p.pop_alpha();
                p.pop();
                p.pop();
                if live && v > 0.5 {
                    self.hit(ir, Id::VolIcon, true);
                }
                // Slider.
                let sw = r.w - 40.0;
                if sw > 1.0 {
                    let sx = r.x + 40.0;
                    let x0 = sx + 6.0;
                    let x1 = sx + 84.0 - 10.0;
                    p.clip(sx, r.y, sw, 40.0);
                    p.push_alpha((sw / 40.0).min(1.0));
                    let vd = self.vol_disp.get(c).clamp(0.0, 200.0);
                    let fx = x0 + (x1 - x0) * vd / 200.0;
                    let hund = x0 + (x1 - x0) * 100.0 / 200.0;
                    p.fill_rr(x0, cy - 2.0, x1 - x0, 4.0, 2.0, pal.t1.with_a(0.16));
                    p.fill_rr(x0, cy - 2.0, (fx.min(hund) - x0).max(0.0), 4.0, 2.0, pal.accent);
                    if fx > hund {
                        p.fill_rr(hund - 1.0, cy - 2.0, fx - hund + 1.0, 4.0, 2.0, pal.boost);
                    }
                    p.fill_rect(hund - 0.5, cy - 5.0, 1.0, 10.0, pal.t1.with_a(0.25));
                    let k = 1.0 + 0.3 * self.vol_knob.get(c);
                    p.fill_circle(fx, cy, 6.0 * k + 1.0, pal.t1.with_a(0.12));
                    p.fill_circle(fx, cy, 6.0 * k, pal.t1);
                    p.pop_alpha();
                    p.unclip();
                    if live && sw > 30.0 {
                        self.vol_geom = Some((x0, x1));
                        self.hit(R::new(sx, r.y + 6.0, sw, 28.0), Id::VolSlider, false);
                    }
                }
            }
            Id::Time => {
                let (hv, pr) = self.hp(id, c);
                p.push_scale(1.0 - 0.04 * pr, cx, cy);
                p.fill_rr(r.x, r.y + 6.0, r.w, 28.0, 9.0, pal.accent.with_a(0.08 * hv));
                self.draw_time(p, c, r.x + 8.0, cy);
                p.pop();
                if live && v > 0.5 {
                    self.hit(R::new(r.x, r.y + 4.0, r.w, 32.0), Id::Time, true);
                }
            }
            Id::SpeedBtn => {
                // The number stays at the right end, the slider opens to the left of it.
                let open = (r.w - speed_text_w(p, &self.speed_txt.cur)).clamp(0.0, speed::SLIDER_W);
                let tr = R::new(r.x + open, r.y, (r.w - open).max(40.0), r.h);
                let cx = tr.cx();
                p.push_scale(v, cx, cy);
                let pr = self.btn_bg(p, c, id, tr, false);
                p.push_scale(1.0 - 0.1 * pr, cx, cy);
                self.swap_text(p, c, &self.speed_txt.clone(), cx, cy, 14.0, W_BOLD, pal.t1, true);
                p.pop();
                p.pop();
                if open > 1.0 {
                    let x1 = tr.x - 10.0;
                    let x0 = tr.x - speed::SLIDER_W + 12.0;
                    p.clip(r.x, r.y, open, 40.0);
                    p.push_alpha((open / 40.0).min(1.0));
                    self.draw_speed_track(p, c, x0, x1, cy);
                    p.pop_alpha();
                    p.unclip();
                    if live && open > 30.0 {
                        self.speed_geom = Some((x0, x1));
                        self.hit(R::new(r.x, r.y + 6.0, open, 28.0), Id::SpeedSlider, false);
                    }
                }
                if live && v > 0.5 {
                    self.hit(tr, id, true);
                }
            }
            _ => {}
        }
        p.pop_alpha();
        let _ = data;
    }

    /// Repeat all, repeat one or shuffle. The old glyph turns away, the new one turns in; not the usual order gets the
    /// same mark as the other buttons that are "on".
    pub(super) fn draw_mode_glyph(&mut self, p: &mut P, c: &Clock, st: &PlayerState, cx: f32, cy: f32, mark_y: Option<f32>) {
        let pal = p.pal;
        let g = super::music::mode_icon(st.play_mode);
        if g != self.mode_glyph.0 {
            self.mode_glyph = (g, self.mode_glyph.0, c.now);
        }
        self.mode_on.out(if st.play_mode == PlayMode::RepeatAll { 0.0 } else { 1.0 }, c.now, 0.25);
        let on = self.mode_on.get(c);
        let col = pal.t1.mix(pal.accent, on);
        let t = (c.since(self.mode_glyph.2, 0.3) / 0.3).clamp(0.0, 1.0);
        let (out, e) = (ease(Ease::InOut, t), ease(Ease::Spring, t));
        for (g, a, s, deg) in [(self.mode_glyph.1, 1.0 - out, 1.0 - 0.5 * out, -60.0 * out), (g, out, 0.5 + 0.5 * e, 60.0 * (1.0 - e))] {
            if a > 0.002 {
                p.push_alpha(a);
                p.push(Xf::rot_at(deg * p.mot, cx, cy));
                p.push_scale(s, cx, cy);
                p.icon(g, cx, cy, if mark_y.is_some() { 18.0 } else { 15.0 }, col);
                p.pop();
                p.pop();
                p.pop_alpha();
            }
        }
        if let Some(y) = mark_y.filter(|_| on > 0.01) {
            let lw = 16.0 * on;
            p.fill_rr(cx - lw * 0.5, y, lw, 2.5, 1.25, pal.accent);
        }
    }

    /// Text that cross-fades when it changes (centered or left-aligned at x).
    #[allow(clippy::too_many_arguments)]
    fn swap_text(&mut self, p: &mut P, c: &Clock, s: &Swap, x: f32, cy: f32, size: f32, wt: u16, col: C, center: bool) {
        let t = ((c.now - s.at) / 0.2).clamp(0.0, 1.0) as f32;
        let draw = |p: &mut P, txt: &str, a: f32, dy: f32| {
            p.push_alpha(a);
            p.push_move(0.0, dy);
            if center {
                p.text_c(txt, x, cy, size, wt, col, 400.0);
            } else {
                p.text_v(txt, x, cy, size, wt, col, 260.0);
            }
            p.pop();
            p.pop_alpha();
        };
        if t < 1.0 && !s.prev.is_empty() {
            c.keep();
            draw(p, &s.prev, 1.0 - t, -5.0 * t);
            draw(p, &s.cur, t, 5.0 * (1.0 - t));
        } else {
            draw(p, &s.cur, 1.0, 0.0);
        }
    }

    /// Time label: the digits simply change, as in other players (Sajjad, 2026-12-17: no rolling, it looked like
    /// jumping). Digits keep one fixed width so the label never shifts.
    fn draw_time(&mut self, p: &mut P, _c: &Clock, x: f32, cy: f32) {
        let col = p.pal.t2;
        let dw = p.tx.digit_width(13.5, W_SEMI);
        let mut b = [0u8; 4];
        let mut xx = x;
        for ch in self.time.cur.clone().chars() {
            let s = ch.encode_utf8(&mut b).to_string();
            let adv = if ch.is_ascii_digit() { dw } else { p.measure(&s, 13.5, W_SEMI) };
            p.text_c(&s, xx + adv * 0.5, cy, 13.5, W_SEMI, col, 40.0);
            xx += adv;
        }
    }

    // ------------------------------------------------------------ seek bar

    #[allow(clippy::too_many_arguments)]
    fn draw_seek(&mut self, p: &mut P, st: &PlayerState, c: &Clock, x0: f32, x1: f32, cy: f32, bar: R, live: bool) {
        let pal = p.pal;
        let now = c.now;
        let dur = st.duration;
        let width = (x1 - x0).max(1.0);
        if live {
            self.seek_geom = Some((x0, x1, cy));
            self.hit(R::new(x0 - 8.0, cy - 11.0, width + 16.0, 22.0), Id::Seek, true);
        }
        let g = self.seek_grow.get(c);
        let th = 4.0 + 3.0 * g;
        let pos = self.shown_pos(st, now);
        let frac = if dur > 0.0 { (pos / dur).clamp(0.0, 1.0) as f32 } else { 0.0 };
        let hx = self.mx.clamp(x0, x1);
        let hover_on = self.seek_hover && dur > 0.0;
        let hfrac = (hx - x0) / width;

        let y = cy - th * 0.5;
        p.fill_rr(x0, y, width, th, th * 0.5, pal.t1.with_a(0.16 + if hover_on { 0.10 * g } else { 0.0 }));
        if hover_on {
            p.fill_rr(x0, y, hx - x0, th, th * 0.5, pal.t1.with_a(0.12 * g));
        }
        if frac > 0.0 {
            p.fill_rr(x0, y, frac * width, th, th * 0.5, pal.accent);
        }
        // Thumb: small at rest, 1.1 on hover / drag.
        let tx = x0 + frac * width;
        let s = 0.6 + 0.5 * g;
        p.fill_circle(tx, cy, 7.0 * s + 4.0 * g, pal.accent.with_a(0.18));
        p.fill_circle(tx, cy, 7.0 * s, pal.accent);

        // Tooltip with the time, following the pointer with light easing.
        let ta = self.seek_tip_a.get(c);
        if ta > 0.01 && dur > 0.0 {
            let f = if self.seek_drag { self.drag_frac as f32 } else { hfrac };
            let t_s = fmt_time(f as f64 * dur, dur >= 3600.0);
            let bw = p.measure(&t_s, 12.0, W_SEMI) + 20.0;
            let bh = 26.0;
            let target_x = x0 + f * width;
            let fx = self.tip_follow.get(target_x, c, 22.0);
            let bx = (fx - bw * 0.5).clamp(bar.x + 4.0, (bar.r() - 4.0 - bw).max(bar.x + 4.0));
            let by = bar.y - 10.0 - bh;
            p.push_alpha(ta);
            p.push_move(0.0, 6.0 * (1.0 - ta));
            p.fill_rr(bx, by, bw, bh, 9.0, pal.tip_bg);
            p.text_c(&t_s, bx + bw * 0.5, by + bh * 0.5, 12.0, W_SEMI, pal.tip_fg, 200.0);
            p.pop();
            p.pop_alpha();
        } else {
            self.tip_follow.reset();
        }
    }

    // ------------------------------------------------------------ window tabs

    fn draw_tabs(&mut self, p: &mut P, st: &PlayerState, data: &UiData, c: &Clock) {
        let pal = p.pal;
        let now = c.now;
        let w = p.w;
        let ch = if st.has_media() { self.chrome_tw.get(c) } else { 1.0 };
        if ch <= 0.01 {
            return;
        }
        let live = !st.has_media() || self.chrome_on || ch > 0.3;
        p.push_alpha(ch);
        p.push_move(0.0, -10.0 * (1.0 - ch));

        // Title tab (hidden on the start screen).
        if st.has_media() {
            let name_w = p.measure(&self.title.cur, 13.0, W_SEMI);
            let room = w - self.item_w.get(&Id::TabBg).map(|t| t.target()).unwrap_or(0.0) - 12.0;
            let max_w = (w * 0.5).min(room).max(120.0);
            let tw_ = (16.0 + name_w + 10.0 + 12.0 + 14.0).min(max_w);
            let wt = tw(&mut self.item_w, Id::TitleTab, tw_);
            wt.out(tw_, now, 0.2);
            let tab_w = wt.get(c);
            let (hv, pr) = self.hp(Id::TitleTab, c);
            p.glass_tab(0.0, tab_w, TAB_H, 14.0, 0);
            p.push_scale(1.0 - 0.02 * pr, tab_w * 0.5, TAB_H * 0.5);
            p.fill_rr(4.0, 4.0, tab_w - 8.0, TAB_H - 8.0, 10.0, pal.accent.with_a(0.08 * hv + 0.06 * pr));
            let text_max = tab_w - 16.0 - 30.0;
            p.clip(8.0, 0.0, text_max + 8.0, TAB_H);
            let t = ((now - self.title.at) / 0.18).clamp(0.0, 1.0) as f32;
            if t < 1.0 && !self.title.prev.is_empty() {
                c.keep();
                let e = ease(Ease::Out, t);
                p.push_alpha(1.0 - e);
                p.push_move(14.0 * e, 0.0);
                p.text_v(&self.title.prev.clone(), 16.0, TAB_H * 0.5, 13.0, W_SEMI, pal.t1, text_max);
                p.pop();
                p.pop_alpha();
                p.push_alpha(e);
                p.push_move(-14.0 * (1.0 - e), 0.0);
                p.text_v(&self.title.cur.clone(), 16.0, TAB_H * 0.5, 13.0, W_SEMI, pal.t1, text_max);
                p.pop();
                p.pop_alpha();
            } else {
                p.text_v(&self.title.cur.clone(), 16.0, TAB_H * 0.5, 13.0, W_SEMI, pal.t1, text_max);
            }
            p.unclip();
            let shown_w = p.measure(&self.title.cur, 13.0, W_SEMI).min(text_max);
            let chx = 16.0 + shown_w + 14.0;
            let open = self.pop.as_ref().map(|q| q.kind == PopKind::File && q.at.is_none()).unwrap_or(false);
            let rt = tw(&mut self.sel, Id::TitleTab, 0.0);
            rt.out(if open { 1.0 } else { 0.0 }, now, 0.2);
            let rot = rt.get(c) * 180.0;
            p.push(Xf::rot_at(rot * p.mot, chx, TAB_H * 0.5));
            p.icon(ic::CHEV_DOWN, chx, TAB_H * 0.5, 10.0, pal.t2);
            p.pop();
            p.pop();
            if live {
                self.hit(R::new(0.0, 0.0, tab_w, TAB_H), Id::TitleTab, true);
            }
        }

        // Window tab: Pin, Settings, hairline, Minimize, Maximize/Restore, Close. An update adds one button on the left.
        let full = st.fullscreen;
        // Same buttons in full screen; there Maximize shows Restore and leaves full screen.
        const ITEMS: [(Id, f32); 6] = [(Id::Pin, 40.0), (Id::Gear, 40.0), (Id::None, 9.0), (Id::Min, 46.0), (Id::Max, 46.0), (Id::Close, 46.0)];
        let fixed: f32 = ITEMS.iter().map(|i| i.1).sum();
        let total = fixed + 6.0 + if updates::offered(data.update) { updates::BTN_W } else { 0.0 };
        let wt = tw(&mut self.item_w, Id::TabBg, total);
        wt.out(total, now, 0.2);
        let tab_w = wt.get(c);
        let tx = w - tab_w;
        p.glass_tab(tx, tab_w, TAB_H, 14.0, 1);
        if live {
            self.hit(R::new(tx, 0.0, tab_w, TAB_H), Id::TabBg, false);
        }
        // The fixed buttons never move; the plate grows to the left and uncovers the update button.
        let mut x = w - fixed;
        let cy = TAB_H * 0.5;
        self.draw_update_button(p, data, c, R::new(x - updates::BTN_W, 0.0, updates::BTN_W, TAB_H), live);
        for (id, iw) in ITEMS {
            let r = R::new(x, 0.0, iw, TAB_H);
            x += iw;
            if id == Id::None {
                p.fill_rect(r.cx() - 0.5, 9.0, 1.0, TAB_H - 18.0, pal.hair.a(1.4));
                continue;
            }
            let (hv, pr) = self.hp(id, c);
            let s = 1.0 - 0.1 * pr;
            let close = id == Id::Close;
            let inner = if matches!(id, Id::Min | Id::Max | Id::Close) {
                R::new(r.x, 0.0, r.w, TAB_H)
            } else {
                R::new(r.x + 2.0, 4.0, r.w - 4.0, TAB_H - 8.0)
            };
            p.push_scale(s, r.cx(), cy);
            if close {
                let cr = if full { 0.0 } else { 0.0 };
                p.fill_rr(inner.x, inner.y, inner.w, inner.h, cr, pal.danger.with_a(0.92 * hv));
            } else if matches!(id, Id::Min | Id::Max) {
                p.fill_rect(inner.x, inner.y, inner.w, inner.h, pal.t1.with_a(0.07 * hv + 0.05 * pr));
            } else {
                let open = id == Id::Gear && self.sheet_open;
                let ot = tw(&mut self.sel, id, 0.0);
                ot.out(if open { 1.0 } else { 0.0 }, now, 0.2);
                let o = ot.get(c);
                p.fill_rr(inner.x, inner.y, inner.w, inner.h, 9.0, pal.accent.with_a((0.10 * hv).max(0.14 * o) + 0.06 * pr));
            }
            match id {
                Id::Pin => {
                    let t = self.pin_tw.get(c);
                    let col = pal.t1.mix(pal.accent, t.clamp(0.0, 1.0));
                    // Pin on: a 20 degree tilt-in; off: straight fade back.
                    let tilt = if st.always_on_top { 20.0 * (1.0 - t.min(1.0)) } else { 0.0 };
                    p.push(Xf::rot_at(tilt * p.mot, r.cx(), cy));
                    if t < 0.999 {
                        p.push_alpha(1.0 - t.clamp(0.0, 1.0));
                        p.icon(ic::PIN, r.cx(), cy, 14.0, col);
                        p.pop_alpha();
                    }
                    if t > 0.001 {
                        p.push_alpha(t.clamp(0.0, 1.0));
                        p.icon(ic::PINNED, r.cx(), cy, 14.0, col);
                        p.pop_alpha();
                    }
                    p.pop();
                    if t > 0.01 {
                        p.fill_circle(r.cx(), TAB_H - 6.0, 2.0 * t, pal.accent);
                    }
                }
                Id::Gear => {
                    let o = self.sel.get(&Id::Gear).map(|t| t.at(now)).unwrap_or(0.0);
                    p.push(Xf::rot_at(45.0 * hv * p.mot, r.cx(), cy));
                    p.icon(ic::SETTINGS, r.cx(), cy, 15.0, pal.t1.mix(pal.accent, o));
                    p.pop();
                }
                Id::Min => p.icon(ic::MIN, r.cx(), cy, 10.0, pal.t1),
                Id::Max => {
                    let t = self.max_tw.get(c);
                    if t < 0.999 {
                        p.push_alpha(1.0 - t);
                        p.push_scale(1.0 - 0.2 * t, r.cx(), cy);
                        p.icon(ic::MAX, r.cx(), cy, 10.0, pal.t1);
                        p.pop();
                        p.pop_alpha();
                    }
                    if t > 0.001 {
                        p.push_alpha(t);
                        p.push_scale(0.8 + 0.2 * t, r.cx(), cy);
                        p.icon(ic::RESTORE, r.cx(), cy, 10.0, pal.t1);
                        p.pop();
                        p.pop_alpha();
                    }
                }
                Id::Close => {
                    let col = pal.t1.mix(C::hex(0xfbf3f4), hv);
                    p.icon_flat(ic::CLOSE, r.cx(), cy, 10.0, col);
                }
                _ => {}
            }
            p.pop();
            if live {
                self.hit(r, id, !matches!(id, Id::Min | Id::Max | Id::Close));
            }
        }
        p.pop();
        p.pop_alpha();
    }

    // ------------------------------------------------------------ feedback

    fn draw_feedback(&mut self, p: &mut P, st: &PlayerState, c: &Clock) {
        let pal = p.pal;
        let (w, h) = (p.w, p.h);
        let now = c.now;
        let dark_glass = C::hex(0x141a2a).with_a(0.58);

        // Play / pause flash.
        if let Some((t0, pause)) = self.flash {
            let t = ((now - t0) / 0.6) as f32;
            if t >= 1.0 {
                self.flash = None;
            } else {
                c.keep();
                let e = ease(Ease::Out, t);
                let s = 0.7 + 0.65 * e;
                let a = 0.95 * (1.0 - e);
                let (cx, cy) = self.middle(st);
                p.push_alpha(a);
                p.push_scale(s, cx, cy);
                p.fill_circle(cx, cy, 38.0, dark_glass);
                if pause {
                    glyph_pause(p, cx, cy, 1.45, C::hex(0xf3f6fb));
                } else {
                    glyph_play(p, cx + 2.0, cy, 1.45, C::hex(0xf3f6fb));
                }
                p.pop();
                p.pop_alpha();
            }
        }

        // Skip pill: repeated presses add up, chevrons light in turn.
        if let Some(sk) = &self.skip {
            let a = timed(c, sk.at, 0.1, 0.45, 0.3);
            if a <= 0.0 && now - sk.at > 0.5 {
                self.skip = None;
            } else {
                let fwd = sk.dir > 0;
                let label = format!("{} s", fmt_num(sk.total));
                let tw_ = p.measure(&label, 16.0, W_BOLD);
                let pw = tw_ + 3.0 * 11.0 + 44.0;
                let ph = 52.0;
                let cx = if fwd { w * 2.0 / 3.0 } else { w / 3.0 };
                let x = cx - pw * 0.5;
                let y = h * 0.5 - ph * 0.5;
                let t = (now - sk.at) as f32;
                if t < 0.6 {
                    c.keep();
                }
                p.push_alpha(a);
                p.fill_rr(x, y, pw, ph, ph * 0.5, dark_glass);
                let fg = C::hex(0xf3f6fb);
                let (chev_x0, text_x) = if fwd { (x + 22.0 + tw_ + 10.0, x + 20.0) } else { (x + 20.0, x + 20.0 + 33.0 + 6.0) };
                p.text_v(&label, text_x, h * 0.5, 16.0, W_BOLD, fg, 200.0);
                for k in 0..3 {
                    let order = if fwd { k } else { 2 - k };
                    let lit = ((t - order as f32 * 0.08) / 0.16).clamp(0.0, 1.0);
                    let lit = if lit >= 1.0 { (1.0 - ((t - order as f32 * 0.08 - 0.16) / 0.25).clamp(0.0, 1.0)) * 0.6 + 0.4 } else { 0.4 + 0.6 * lit };
                    let chx = chev_x0 + k as f32 * 11.0 + 4.0;
                    chevron(p, chx, h * 0.5, 0.9, fg.with_a(lit), if fwd { 1.0 } else { -1.0 });
                }
                p.pop_alpha();
            }
        }

        // Status pill, top centre.
        if let Some(pl) = &self.pill {
            // Comes once, however often the value changes, and goes after the last change.
            let a = timed(c, pl.at - 0.18, 0.18, 1.38, 0.25) * ease(Ease::Out, c.since(pl.since, 0.18) / 0.18);
            if a <= 0.0 && now - pl.at > 0.3 {
                if !pl.clear_error {
                    self.pill = None;
                }
            } else {
                let text = pl.text.clone();
                let prev = pl.prev.clone();
                let changed = pl.changed_at;
                let danger = pl.danger;
                let icon = pl.icon;
                let vol = pl.vol;
                let size = 13.5;
                // A running number does not shake the pill.
                let wide: String = text.chars().map(|ch| if ch.is_ascii_digit() { '0' } else { ch }).collect();
                let tw_ = p.measure(&wide, size, W_SEMI).max(if (now - changed) < 0.2 { p.measure(&prev, size, W_SEMI) } else { 0.0 });
                let icon_w = if icon.is_some() { 26.0 } else { 0.0 };
                let bar_w = if vol.is_some() { 72.0 } else { 0.0 };
                let target_w = 18.0 + icon_w + bar_w + tw_ + 18.0;
                let wt_ = tw(&mut self.item_w, Id::ResumePill, target_w);
                wt_.out(target_w, now, 0.15);
                let pw = wt_.get(c);
                let ph = 38.0;
                // In the middle of what a side panel leaves free.
                let x = (w - self.sheet_shift.get(c) * (SHEET_W + 12.0)) * 0.5 - pw * 0.5;
                let y = 52.0;
                p.push_alpha(a);
                p.push_move(0.0, -8.0 * (1.0 - a));
                p.glass(x, y, pw, ph, ph * 0.5, 1.0);
                if danger {
                    p.fill_rr(x, y, pw, ph, ph * 0.5, pal.danger.with_a(0.14));
                }
                let col = if danger { pal.danger } else { pal.t1 };
                let mut cx = x + 18.0;
                if let Some(g) = icon {
                    p.icon(g, cx + 9.0, y + ph * 0.5, 15.0, col);
                    cx += icon_w;
                }
                if vol.is_some() {
                    let v = self.pill_vol.get(c).clamp(0.0, 200.0);
                    let bw = 60.0;
                    let hund = bw * 100.0 / 200.0;
                    p.fill_rr(cx, y + ph * 0.5 - 2.0, bw, 4.0, 2.0, pal.t1.with_a(0.16));
                    let fw = bw * v / 200.0;
                    p.fill_rr(cx, y + ph * 0.5 - 2.0, fw.min(hund), 4.0, 2.0, pal.accent);
                    if fw > hund {
                        p.fill_rr(cx + hund - 1.0, y + ph * 0.5 - 2.0, fw - hund + 1.0, 4.0, 2.0, pal.boost);
                    }
                    cx += bar_w;
                }
                let t = ((now - changed) / 0.15).clamp(0.0, 1.0) as f32;
                if t < 1.0 && !prev.is_empty() {
                    c.keep();
                    p.push_alpha(1.0 - t);
                    p.text_v(&prev, cx, y + ph * 0.5, size, W_SEMI, col, 600.0);
                    p.pop_alpha();
                    p.push_alpha(t);
                    p.text_v(&text, cx, y + ph * 0.5, size, W_SEMI, col, 600.0);
                    p.pop_alpha();
                } else {
                    p.text_v(&text, cx, y + ph * 0.5, size, W_SEMI, col, 600.0);
                }
                p.pop();
                p.pop_alpha();
            }
        }
        let _ = st;
    }

    /// Large, high-contrast centered volume overlay for DWM taskbar live thumbnails (video and music).
    fn draw_taskbar_vol(&mut self, p: &mut P, st: &PlayerState, c: &Clock) {
        let Some(tv) = &self.tb_vol else { return };
        if !st.has_media() {
            self.tb_vol = None;
            return;
        }
        let now = c.now;
        let fin = super::TB_VOL_FIN;
        let hold = super::TB_VOL_HOLD;
        let fout = super::TB_VOL_FOUT;
        // Fade in once from `since`, fade out after `at` (the last notch).
        let a = timed(c, tv.at - fin as f64, fin, hold, fout) * ease(Ease::Out, c.since(tv.since, fin) / fin);
        if a <= 0.0 && now - tv.at > 0.3 {
            self.tb_vol = None;
            return;
        }
        let (volume, muted, dir, nudge_at) = (tv.volume, tv.muted, tv.dir, tv.nudge_at);
        let pal = p.pal;
        let (w, h) = (p.w, p.h);
        let s = w.min(h).clamp(180.0, 900.0);
        let scale = (s / 480.0).clamp(0.55, 1.65);
        let cw = (300.0 * scale).min((w - 24.0).max(140.0));
        let ch = (196.0 * scale).min((h - 24.0).max(100.0));
        let cx = w * 0.5;
        let cy = h * 0.5;
        let x = cx - cw * 0.5;
        let y = cy - ch * 0.5;

        let nt = (now - nudge_at).max(0.0) as f32;
        if nt < 0.45 && dir != 0 {
            c.keep();
        }
        let kick = if dir != 0 { 1.0 - ease(Ease::Out, (nt / 0.28).clamp(0.0, 1.0)) } else { 0.0 };
        let nudge_y = -(dir as f32) * 10.0 * scale * kick * p.mot;

        p.push_alpha(a);
        p.push_move(0.0, nudge_y + 10.0 * (1.0 - a) * p.mot);
        p.push_scale(1.0 - (0.08 * (1.0 - a) * p.mot), cx, cy);

        let rad = 28.0 * scale;
        p.shadow_rr(x, y, cw, ch, rad, 0.9);
        p.fill_rr(x, y, cw, ch, rad, C::hex(0x0f1420).with_a(0.88));
        p.stroke_rr(x + 0.75, y + 0.75, cw - 1.5, ch - 1.5, rad - 0.75, WHITE.with_a(0.20), 1.5);

        let v = self.tb_vol_tw.get(c).clamp(0.0, 200.0);
        let boost = !muted && v > 100.5;
        let fg = if muted { C::hex(0xb8c0d0) } else { C::hex(0xf6f8fc) };
        let accent = if muted { C::hex(0x8892a6) } else if boost { pal.boost } else { pal.accent };

        // Top row: speaker icon, bold percentage, animated up/down chevrons.
        let top_y = y + ch * 0.42;
        let label = if muted { "Muted".to_string() } else { format!("{}%", volume.round() as i64) };
        let font_sz = (if muted { 40.0 } else { 54.0 }) * scale;
        let wide: String = label.chars().map(|ch| if ch.is_ascii_digit() { '0' } else { ch }).collect();
        let tw_ = p.measure(&wide, font_sz, W_BOLD).min(cw * 0.56);
        let icon_s = 38.0 * scale;
        let icon_gap = 12.0 * scale;
        let chev_gap = 12.0 * scale;
        let chev_w = if dir != 0 { 22.0 * scale } else { 0.0 };
        let row_w = icon_s + icon_gap + tw_ + chev_gap + chev_w;
        let rx0 = cx - row_w * 0.5;

        p.icon(super::vol_glyph(volume, muted), rx0 + icon_s * 0.5, top_y, icon_s, fg);
        p.text_c(&label, rx0 + icon_s + icon_gap + tw_ * 0.5, top_y, font_sz, W_BOLD, fg, tw_ + 16.0);

        if dir != 0 {
            let acx = rx0 + icon_s + icon_gap + tw_ + chev_gap + chev_w * 0.5;
            let d = dir as f32; // +1 up, -1 down
            for k in 0..2 {
                let order = if dir > 0 { 1 - k } else { k };
                let phase = ((nt - order as f32 * 0.08) / 0.16).clamp(0.0, 1.0);
                let tail = ((nt - order as f32 * 0.08 - 0.16) / 0.24).clamp(0.0, 1.0);
                let lit = 0.28 + 0.72 * phase * (1.0 - 0.65 * tail);
                let travel = -d * 5.0 * scale * ease(Ease::Out, (nt / 0.35).clamp(0.0, 1.0)) * p.mot;
                let ay = top_y + (k as f32 - 0.5) * 14.0 * scale + travel;
                let dx = 8.0 * scale;
                let dy = 5.0 * scale * d;
                p.polyline(
                    &[(acx - dx, ay + dy), (acx, ay - dy), (acx + dx, ay + dy)],
                    accent.with_a(lit),
                    3.0 * scale,
                );
            }
        }

        // Bottom row: thick rounded volume bar (0..100% accent, 100..200% boost) with a 100% mark.
        let pad_x = 28.0 * scale;
        let bw = (cw - pad_x * 2.0).max(60.0);
        let bh = 16.0 * scale;
        let bx = cx - bw * 0.5;
        let by = y + ch * 0.76 - bh * 0.5;
        let br = bh * 0.5;
        let hund = bw * 0.5;
        p.fill_rr(bx, by, bw, bh, br, WHITE.with_a(0.18));
        let fw = bw * v / 200.0;
        if fw > 0.5 {
            p.fill_rr(bx, by, fw.min(hund).max(br * 2.0).min(bw), bh, br, pal.accent);
            if fw > hund {
                let ov = (fw - hund + br).min(bw - hund + br);
                p.fill_rr(bx + hund - br, by, ov, bh, br, pal.boost);
            }
        }
        p.fill_rr(bx + hund - 1.0 * scale, by - 3.0 * scale, 2.0 * scale, bh + 6.0 * scale, 1.0 * scale, WHITE.with_a(0.55));

        p.pop();
        p.pop();
        p.pop_alpha();
    }

    fn draw_drag(&mut self, p: &mut P, st: &PlayerState, c: &Clock) {
        let a = self.drag_tw.get(c);
        if a <= 0.01 || !st.has_media() {
            return;
        }
        let sound = matches!(self.drag.as_ref().map(|d| &d.kind), Some(DragKind::Audio(_)));
        let sub = matches!(self.drag.as_ref().map(|d| &d.kind), Some(DragKind::Sub(_)));
        if sub && !st.music {
            return self.draw_drop_zones(p, c, a);
        }
        let pal = p.pal;
        let (w, h) = (p.w, p.h);
        let (kind, label) = match self.drag.as_ref().map(|d| &d.kind) {
            Some(DragKind::Bad) => (1, CANT_PLAY),
            _ if sub => (0, "Drop to show these lyrics"),
            _ if sound => (0, "Drop to play this sound with the film"),
            _ => (0, "Drop to play"),
        };
        let col = if kind == 1 { pal.danger } else { pal.accent };
        p.push_alpha(a);
        for k in 0..4 {
            let inset = 1.0 + k as f32 * 2.0;
            p.stroke_rr(inset, inset, w - 2.0 * inset, h - 2.0 * inset, 8.0, col.with_a(if k == 0 { 1.0 } else { 0.22 / k as f32 }), 2.0);
        }
        let tw_ = p.measure(label, 14.0, W_SEMI);
        let pw = tw_ + 40.0;
        let ph = 44.0;
        p.push_scale(0.92 + 0.08 * a, w * 0.5, h * 0.5);
        p.glass(w * 0.5 - pw * 0.5, h * 0.5 - ph * 0.5, pw, ph, ph * 0.5, 1.2);
        p.text_c(label, w * 0.5, h * 0.5, 14.0, W_SEMI, if kind == 1 { pal.danger } else { pal.t1 }, 400.0);
        p.pop();
        p.pop_alpha();
    }

    // ------------------------------------------------------------ tooltip and focus

    fn draw_tooltip(&mut self, p: &mut P, c: &Clock) {
        let a = self.tip_vis.get(c);
        if a <= 0.01 || self.tip_text.is_empty() {
            return;
        }
        let pal = p.pal;
        let text = self.tip_text.clone();
        let key = self.tip_key.clone();
        let tw_ = p.measure(&text, 12.5, W_SEMI).min(520.0);
        let kw = if key.is_empty() { 0.0 } else { p.measure(&key, 11.0, W_SEMI) + 12.0 + 8.0 };
        let bw = tw_ + kw + 20.0;
        let bh = 28.0;
        let cx = self.tip_x.get(c);
        let ay = self.tip_y.get(c);
        let below = self.tip_below;
        let x = (cx - bw * 0.5).clamp(6.0, (p.w - 6.0 - bw).max(6.0));
        let y = if below { ay + 8.0 } else { ay - 8.0 - bh };
        p.push_alpha(a);
        p.push_move(0.0, if below { -4.0 } else { 4.0 } * (1.0 - a));
        p.fill_rr(x, y, bw, bh, 8.0, pal.tip_bg);
        p.text_v(&text, x + 10.0, y + bh * 0.5, 12.5, W_SEMI, pal.tip_fg, 520.0);
        if !key.is_empty() {
            let kx = x + 10.0 + tw_ + 8.0;
            let kww = kw - 8.0;
            p.stroke_rr(kx + 0.5, y + 5.5, kww - 1.0, bh - 11.0, 5.0, pal.tip_fg.with_a(0.35), 1.0);
            p.text_c(&key, kx + kww * 0.5, y + bh * 0.5, 11.0, W_SEMI, pal.tip_fg.a(0.85), 200.0);
        }
        p.pop();
        p.pop_alpha();
    }

    fn draw_focus(&mut self, p: &mut P, c: &Clock) {
        let a = self.focus_a.get(c);
        if a <= 0.01 || !self.focus_vis {
            return;
        }
        // The focused control must still be on screen.
        if let Some(f) = self.focus {
            match self.hit_rect(f) {
                Some(r) => {
                    let cur = [r.x, r.y, r.w, r.h];
                    for k in 0..4 {
                        if (self.focus_r[k].target() - cur[k]).abs() > 0.5 {
                            self.focus_r[k].out(cur[k], c.now, 0.18);
                        }
                    }
                }
                None => {
                    self.focus_vis = false;
                    return;
                }
            }
        }
        let pal = p.pal;
        let x = self.focus_r[0].get(c);
        let y = self.focus_r[1].get(c);
        let w = self.focus_r[2].get(c);
        let h = self.focus_r[3].get(c);
        p.push_alpha(a);
        p.stroke_rr(x - 2.0, y - 2.0, w + 4.0, h + 4.0, 12.0, pal.accent, 2.0);
        p.pop_alpha();
    }
}

pub fn fmt_num(v: f64) -> String {
    if (v - v.round()).abs() < 0.05 {
        format!("{}", v.round() as i64)
    } else {
        format!("{:.1}", v)
    }
}

/// Room of the speed in the bar. It is the same for the usual numbers, so nothing moves under the pointer.
fn speed_text_w(p: &mut P, s: &str) -> f32 {
    p.measure("1.5\u{00D7}", 14.0, W_BOLD).max(p.measure(s, 14.0, W_BOLD)) + 14.0
}
