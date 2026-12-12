//! Playlist popup (drag to reorder), the online subtitle pages, the suggestion card and the subtitle drop zones.

use super::anim::{ease, Clock, Ease};
use super::draw::tw;
use super::gfx::{ic, P, W_REG, W_SEMI};
use super::panels::{row, RowKind, RowSpec};
use super::theme::{C, WHITE};
use super::*;
use crate::ui_api::{SearchState, SyncState};

const TRACK_H: f32 = 40.0;
/// Fixed part of the playlist popup above the rows.
pub const LIST_HEAD: f32 = 140.0;
pub const DRAWER_W: f32 = 344.0;
/// The film keeps at least this width next to the drawer; in a narrower window the drawer lies over it.
const FILM_MIN: f32 = 480.0;

fn drawer_w(full: f32) -> f32 {
    DRAWER_W.min(full * 0.86).round()
}
const PAD: f32 = 6.0;
/// How long the suggestion card stays.
pub const SUGGEST_S: f64 = 12.0;

pub const LANGS: [&str; 16] = ["fa", "en", "ar", "tr", "ku", "ur", "fr", "de", "es", "it", "pt", "ru", "hi", "ja", "ko", "zh"];

/// A playlist row in the hand (or on its way to its new place after the drop).
pub struct PlDrag {
    pub from: usize,
    pub to: usize,
    press_y: f32,
    grab: f32,
    pub active: bool,
    dropped: Option<f64>,
    before: Vec<String>,
    last: f64,
}

impl PlDrag {
    /// Place of entry `i` while this row is moved.
    fn place(&self, i: usize) -> usize {
        if !self.active {
            i
        } else if i == self.from {
            self.to
        } else if self.from < i && i <= self.to {
            i - 1
        } else if self.to <= i && i < self.from {
            i + 1
        } else {
            i
        }
    }
}

/// Picture frame with a text line at the bottom or at the top.
pub fn glyph_slot(p: &mut P, cx: f32, cy: f32, slot: SubSlot, col: C) {
    p.stroke_rr(cx - 8.0, cy - 6.0, 16.0, 12.0, 3.0, col.a(0.75), 1.3);
    let y = if slot == SubSlot::Top { cy - 3.2 } else { cy + 1.4 };
    p.fill_rr(cx - 4.5, y, 9.0, 2.0, 1.0, col);
}

/// Three list lines with a small play mark.
pub fn glyph_list(p: &mut P, cx: f32, cy: f32, col: C) {
    for (dy, w) in [(-6.0, 16.0), (-0.9, 16.0), (4.2, 7.0)] {
        p.fill_rr(cx - 8.0, cy + dy, w, 1.8, 0.9, col);
    }
    p.fill_poly(&[(cx + 2.2, cy + 2.2), (cx + 2.2, cy + 8.6), (cx + 8.0, cy + 5.4)], col);
}

fn spinner(p: &mut P, c: &Clock, cx: f32, cy: f32, r: f32) {
    c.keep();
    let a0 = ((c.now % 0.9) / 0.9 * 360.0) as f32;
    let (t, a) = (p.pal.t1.with_a(0.14), p.pal.accent);
    p.stroke_circle(cx, cy, r, t, 2.0);
    p.arc(cx, cy, r, a0, 100.0, a, 2.0);
}

fn folder_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

fn thousands(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn langs_text(l: &[String]) -> String {
    let v: Vec<String> = l.iter().map(|c| lang_name(c).map(str::to_string).unwrap_or_else(|| c.to_uppercase())).collect();
    match v.len() {
        0 => "Any".into(),
        1 | 2 => v.join(", "),
        n => format!("{} +{}", v[0], n - 1),
    }
}

impl S {
    // ------------------------------------------------------------ playlist popup

    /// Width of the drawer in this frame, before anything is drawn.
    pub(super) fn layout_drawer(&mut self, c: &Clock) {
        let o = self.drawer.as_ref().map(|d| d.open.get(c)).unwrap_or(0.0);
        let dw = drawer_w(self.full_w);
        let push = if self.full_w - dw >= FILM_MIN { 1.0 } else { 0.0 };
        if self.drawer.is_none() {
            self.dr_push.snap(push);
        }
        self.dr_push.out(push, c.now, 0.2);
        // Whole pixels, so the film and the drawer meet exactly.
        let k = self.dpi / 96.0;
        self.inset = (o * dw * self.dr_push.get(c) * k).round() / k;
        self.w = self.full_w - self.inset;
    }

    /// The drawer is the right wall of the window: top to bottom, no gap, with the window buttons in its first line.
    /// Returns how far it is open.
    pub(super) fn draw_drawer(&mut self, p: &mut P, st: &PlayerState, data: &UiData, c: &Clock) -> f32 {
        let Some(mut d) = self.drawer.take() else { return 0.0 };
        if d.closing && d.open.get(c) <= 0.003 {
            self.pl_drag = None;
            return 0.0;
        }
        self.draw_list(p, &mut d, st, data, c, true);
        let o = d.open.get(c);
        self.drawer = Some(d);
        o
    }

    fn draw_list(&mut self, p: &mut P, pop: &mut Popup, st: &PlayerState, data: &UiData, c: &Clock, live: bool) {
        let pal = p.pal;
        let now = c.now;
        let o = pop.open.get(c);
        let n = data.playlist.len();
        let first = pop.height_tw.target() < 1.0;
        pop.height_tw.snap(p.h.max(1.0));
        let (pw, ph) = (drawer_w(self.full_w), p.h);
        let (px, py) = (self.full_w - o * pw, 0.0);
        pop.rect = R::new(px, py, pw, ph);
        let view = R::new(px, py + LIST_HEAD, pw, ph - LIST_HEAD - PAD);
        let max_scroll = (n as f32 * TRACK_H - view.h).max(0.0);
        if first {
            // Start with the current video in the middle.
            let cur = st.playlist_index.unwrap_or(0) as f32;
            pop.scroll = (cur * TRACK_H - view.h * 0.5 + TRACK_H * 0.5).clamp(0.0, max_scroll);
            pop.scroll_tw.snap(pop.scroll);
            self.pl_y.clear();
        }
        pop.scroll = pop.scroll.clamp(0.0, max_scroll);
        if pop.scroll_tw.target() > max_scroll {
            pop.scroll_tw.snap(max_scroll);
        }
        let held = self.pl_drag.as_ref().map(|d| d.active && d.dropped.is_none()).unwrap_or(false);
        // Another video started: bring its row into view.
        if self.dr_cur != st.playlist_index {
            self.dr_cur = st.playlist_index;
            if let (false, false, Some(i)) = (first, held, self.dr_cur) {
                let y = i as f32 * TRACK_H;
                if y < pop.scroll || y + TRACK_H > pop.scroll + view.h {
                    pop.scroll = (y - view.h * 0.5 + TRACK_H * 0.5).clamp(0.0, max_scroll);
                    pop.scroll_tw.out(pop.scroll, now, 0.3);
                }
            }
        }
        if held {
            // Near an edge the list scrolls under the held row.
            let my = self.my;
            if let Some(d) = self.pl_drag.as_mut() {
                let dt = ((now - d.last) as f32).clamp(0.0, 0.05);
                d.last = now;
                let over = if my < view.y + 28.0 {
                    (my - view.y - 28.0).max(-40.0)
                } else if my > view.b() - 28.0 {
                    (my - view.b() + 28.0).min(40.0)
                } else {
                    0.0
                };
                if over != 0.0 && max_scroll > 0.0 {
                    pop.scroll = (pop.scroll + over * 14.0 * dt).clamp(0.0, max_scroll);
                    pop.scroll_tw.snap(pop.scroll);
                    c.keep();
                }
            }
        }
        let scroll = pop.scroll_tw.get(c).clamp(0.0, max_scroll);
        self.pl_view = (view, scroll);
        self.drag_playlist_row(n);
        if let Some(d) = &self.pl_drag {
            if d.dropped.map(|t| d.before != data.playlist || now - t > 0.6).unwrap_or(false) || d.from >= n {
                if d.before != data.playlist && d.from != d.to {
                    if let Some(mut lt) = self.sel.remove(&Id::Row(G_LIST, d.from as u16)) {
                        lt.out(0.0, d.dropped.unwrap_or(now), 0.15);
                        self.sel.insert(Id::Row(G_LIST, d.to as u16), lt);
                    }
                }
                self.pl_drag = None;
            }
        }

        // Solid wall with a soft edge on the film.
        let wall = pal.glass.with_a(1.0);
        p.fill_rect(px, py, pw, ph, wall);
        p.vgrad(px, py, pw, 160.0, wall.mix(WHITE, 0.05 + 0.2 * (1.0 - pal.dark)), wall);
        let sh = p.shadow_color();
        for i in 0..8 {
            p.fill_rect(px - 2.0 - i as f32 * 2.0, py, 2.0, ph, sh.with_a(0.2 * o * (1.0 - i as f32 / 8.0).powi(2)));
        }
        p.fill_rect(px, py, 1.0, ph, pal.hair.a(1.4));
        let live = live && !pop.closing;
        if live {
            self.hit(pop.rect, Id::DrawerBg, false);
        }
        let mut rows: Vec<(Id, R)> = Vec::with_capacity(n + 2);

        // Header: count, order button, auto play switch.
        let head = match st.playlist_index {
            Some(i) if n > 1 => format!("{} of {}", i + 1, n),
            _ => format!("{} video{}", n, if n == 1 { "" } else { "s" }),
        };
        // First line, shared with the window buttons: put away, title.
        let xr = R::new(px + 8.0, 4.0, 28.0, 28.0);
        let (hv, pr) = self.hp(Id::DrawerClose, c);
        p.push_scale(1.0 - 0.08 * pr, xr.cx(), xr.cy());
        p.fill_rr(xr.x, xr.y, xr.w, xr.h, 9.0, pal.t1.with_a(0.09 * hv));
        p.icon(ic::CHEV_RIGHT, xr.cx() + 1.5 * hv, xr.cy(), 11.0, pal.t2.mix(pal.t1, hv));
        p.pop();
        rows.push((Id::DrawerClose, xr));
        // The update button takes the place of the title while an update waits.
        let title_a = 1.0 - self.sel.get(&Id::UpdAnim(4)).map(|t| t.at(c.now).clamp(0.0, 1.0)).unwrap_or(0.0);
        p.text_v("Playlist", px + 42.0, 18.0, 14.0, W_SEMI, pal.t1.with_a(title_a), 66.0);
        let mut sort_w = 0.0;
        if n > 1 {
            let label = "Sort by name";
            let w = p.measure(label, 12.5, W_SEMI) + 20.0;
            sort_w = w + 8.0;
            let r = R::new(px + pw - 10.0 - w, py + 95.0, w, 30.0);
            let (hv, pr) = self.hp(Id::ListSort, c);
            p.push_scale(1.0 - 0.05 * pr, r.cx(), r.cy());
            p.fill_rr(r.x, r.y, r.w, r.h, 9.0, pal.t1.with_a(0.05 + 0.06 * hv));
            p.text_c(label, r.cx(), r.cy(), 12.5, W_SEMI, pal.t2.mix(pal.t1, hv), r.w);
            p.pop();
            rows.push((Id::ListSort, r));
        }
        // Folder of the list; a click opens the file explorer there.
        let fr = R::new(px + 10.0, py + 46.0, pw - 20.0, 40.0);
        let (hv, pr) = self.hp(Id::ListFolder, c);
        p.push_scale(1.0 - 0.02 * pr, fr.cx(), fr.cy());
        p.fill_rr(fr.x, fr.y, fr.w, fr.h, 10.0, pal.t1.with_a(0.05 + 0.05 * hv));
        p.icon(ic::FOLDER, fr.x + 18.0, fr.cy(), 15.0, pal.t2.mix(pal.accent, hv));
        let cw = p.measure("Change", 12.5, W_SEMI);
        let dir = st.path.as_deref().and_then(|p| Path::new(p).parent());
        // Folder name, then the place in the list.
        let name = dir.map(folder_name).unwrap_or_default();
        let hw = p.measure(&head, 12.0, W_REG);
        let nw = p.measure(&name, 13.0, W_SEMI).min(fr.w - cw - hw - 84.0);
        p.text_v(&name, fr.x + 36.0, fr.cy(), 13.0, W_SEMI, pal.t1, nw + 1.0);
        p.text_v(&head, fr.x + 36.0 + nw + 10.0, fr.cy() + 0.5, 12.0, W_REG, pal.t3, hw + 2.0);
        p.text_r("Change", fr.r() - 24.0, fr.cy(), 12.5, W_SEMI, pal.t2.mix(pal.accent, hv), cw + 4.0);
        p.icon(ic::CHEV_RIGHT, fr.r() - 13.0 + 2.0 * hv, fr.cy(), 10.0, pal.t2.mix(pal.accent, hv));
        p.pop();
        rows.push((Id::ListFolder, fr));
        let ar = R::new(px + 10.0, py + 90.0, pw - 20.0 - sort_w, 40.0);
        self.switch_row(p, c, Id::ListAuto, ar, "Auto play next", data.settings.auto_next, false);
        rows.push((Id::ListAuto, ar));
        p.fill_rect(px + 12.0, py + LIST_HEAD - 3.0, pw - 24.0, 1.0, pal.hair);

        // Rows; the held one is drawn last, lifted.
        p.clip(view.x, view.y, view.w, view.h);
        let moved = self.pl_drag.as_ref().filter(|d| d.active).map(|d| d.from);
        let base = rows.len();
        for i in 0..n {
            let place = self.pl_drag.as_ref().map(|d| d.place(i)).unwrap_or(i);
            let y = view.y + place as f32 * TRACK_H - scroll;
            rows.push((Id::Row(G_LIST, i as u16), R::new(view.x + PAD, y, view.w - 2.0 * PAD, TRACK_H)));
        }
        // Places of rows that are gone (another folder) must not pile up while the drawer stays open.
        if self.pl_y.len() > 2 * n + 64 {
            self.pl_y.clear();
        }
        let order = (0..n).filter(|i| moved != Some(*i)).chain(moved);
        for i in order {
            let r = rows[base + i].1;
            let lifted = moved == Some(i);
            if !lifted && (r.b() < view.y - TRACK_H || r.y > view.b() + TRACK_H) {
                continue;
            }
            let title = &data.playlist[i];
            let same = data.playlist[..i].iter().filter(|t| *t == title).count();
            let y = r.y - view.y + scroll;
            let t = self.pl_y.entry((title.clone(), same)).or_insert_with(|| Tween::new(y));
            if let Some(d) = self.pl_drag.as_ref().filter(|_| lifted && held) {
                t.snap((self.my - d.grab - view.y + scroll).clamp(-6.0, (n as f32 - 1.0) * TRACK_H + 6.0));
            } else {
                t.out(y, now, 0.2);
            }
            let yy = t.get(c) - scroll + view.y;
            let hl = if pop.hl == Some(base + i) { pop.hl_a.get(c) } else { 0.0 };
            let place = self.pl_drag.as_ref().map(|d| d.place(i)).unwrap_or(i);
            self.draw_track(p, c, st, i, place, title, R::new(r.x, yy, r.w, r.h), lifted && held, hl);
        }
        if max_scroll > 0.5 {
            let g = wall;
            if scroll > 0.5 {
                p.vgrad(view.x, view.y, view.w, 14.0, g, g.with_a(0.0));
            }
            if scroll < max_scroll - 0.5 {
                p.vgrad(view.x, view.b() - 14.0, view.w, 14.0, g.with_a(0.0), g);
            }
            // Scroll mark.
            let th = (view.h * view.h / (n as f32 * TRACK_H)).max(28.0);
            let ty = view.y + scroll / max_scroll * (view.h - th);
            let t = tw(&mut self.sel, Id::DrawerBg, 0.0);
            t.out(if self.hover.is_drawer() || held { 1.0 } else { 0.0 }, now, 0.25);
            p.fill_rr(px + pw - 5.0, ty, 3.0, th, 1.5, pal.t1.with_a(0.22 * t.get(c)));
        }
        p.unclip();

        if live {
            for (id, r) in &rows {
                let v = if matches!(id, Id::Row(..)) { R::new(r.x, r.y.max(view.y), r.w, r.b().min(view.b()) - r.y.max(view.y)) } else { *r };
                if v.h > 4.0 {
                    self.hit(v, *id, !matches!(id, Id::Row(..)));
                }
            }
            self.dr_rows = rows;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_track(&mut self, p: &mut P, c: &Clock, st: &PlayerState, i: usize, place: usize, title: &str, r: R, held: bool, hl: f32) {
        let pal = p.pal;
        let id = Id::Row(G_LIST, i as u16);
        let cur = st.playlist_index == Some(i);
        let (hv, pr) = self.hp(id, c);
        let lt = tw(&mut self.sel, id, 0.0);
        lt.out(if held { 1.0 } else { 0.0 }, c.now, 0.15);
        let l = lt.get(c);
        let cy = r.cy();
        p.push_scale(1.0 + 0.015 * l - 0.02 * pr * (1.0 - l), r.cx(), cy);
        if l > 0.01 {
            p.push_alpha(l);
            p.shadow_rr(r.x, r.y + 2.0, r.w, r.h - 4.0, 11.0, 1.0);
            p.fill_rr(r.x, r.y + 2.0, r.w, r.h - 4.0, 11.0, pal.glass.with_a(1.0).mix(WHITE, 0.2 - 0.14 * pal.dark));
            p.pop_alpha();
        }
        p.fill_rr(r.x, r.y + 2.0, r.w, r.h - 4.0, 11.0, pal.accent.with_a(0.10 * hv.max(hl).max(l)));
        // Grip dots.
        let gc = pal.t3.a(0.45 + 0.55 * hv.max(l));
        for dx in [0.0, 5.0] {
            for dy in [-5.0, 0.0, 5.0] {
                p.fill_circle(r.x + 11.0 + dx, cy + dy, 1.25, gc);
            }
        }
        // Number, or moving bars on the current video.
        let nx = r.x + 37.0;
        if cur {
            let play = self.play_tw.get(c);
            if play > 0.5 {
                c.keep();
            }
            for (k, f) in [7.0f64, 9.5, 8.1].iter().enumerate() {
                let w = ((c.now * f + k as f64 * 1.7).sin() * 0.5 + 0.5) as f32;
                let h = 4.0 + 8.0 * w * play * p.mot;
                p.fill_rr(nx - 6.0 + k as f32 * 4.6, cy + 6.0 - h, 3.0, h, 1.5, pal.accent);
            }
        } else {
            p.text_c(&format!("{}", place + 1), nx, cy, 12.0, W_REG, pal.t3, 34.0);
        }
        let col = if cur { pal.accent } else { pal.t1 };
        p.text_v(title, r.x + 58.0, cy, 13.5, if cur { W_SEMI } else { W_REG }, col, r.w - 68.0);
        p.pop();
    }

    /// Target place of the held row.
    fn drag_playlist_row(&mut self, n: usize) {
        let (view, scroll) = self.pl_view;
        let my = self.my;
        if let Some(d) = self.pl_drag.as_mut().filter(|d| d.active && d.dropped.is_none()) {
            let y = my - d.grab - view.y + scroll + TRACK_H * 0.5;
            d.to = ((y / TRACK_H).floor().max(0.0) as usize).min(n.saturating_sub(1));
        }
    }

    pub(super) fn list_press(&mut self, i: usize, y: f32, data: &UiData, now: f64) {
        let top = self.dr_rows.iter().find(|r| r.0 == Id::Row(G_LIST, i as u16)).map(|r| r.1.y).unwrap_or(y);
        self.pl_drag = Some(PlDrag {
            from: i,
            to: i,
            press_y: y,
            grab: y - top,
            active: false,
            dropped: None,
            before: data.playlist.to_vec(),
            last: now,
        });
    }

    pub(super) fn list_move(&mut self, y: f32, data: &UiData, now: f64) {
        let start = match self.pl_drag.as_mut() {
            Some(d) if !d.active && d.dropped.is_none() && (y - d.press_y).abs() > 5.0 => {
                d.active = true;
                d.last = now;
                true
            }
            _ => false,
        };
        if start {
            self.release(now);
        }
        self.drag_playlist_row(data.playlist.len());
    }

    /// The row is let go. True when it was a drag (so it is not a click).
    pub(super) fn list_drop(&mut self, now: f64, out: &mut Vec<Command>) -> bool {
        let Some(d) = self.pl_drag.as_mut() else { return false };
        if !d.active || d.dropped.is_some() {
            self.pl_drag = None;
            return false;
        }
        if d.from == d.to {
            self.pl_drag = None;
        } else {
            d.dropped = Some(now);
            out.push(Command::PlaylistMove { from: d.from, to: d.to });
        }
        self.release(now);
        true
    }

    // ------------------------------------------------------------ subtitle rows

    /// Rows for automatic timing, under the track list.
    pub(super) fn sync_rows(&self, st: &PlayerState, data: &UiData, v: &mut Vec<RowSpec>) {
        let top = self.sub_slot == SubSlot::Top;
        let Some(t) = st.subtitle_tracks.iter().find(|t| if top { t.selected_top } else { t.selected }) else { return };
        let mine = data.online.sync_slot == self.sub_slot;
        let r = |label: &str, detail: &str, kind: RowKind| row(Id::SubSync, label, detail, false, kind);
        v.push(match &data.online.sync {
            SyncState::Running { fraction, matching } if mine => {
                r(if *matching { "Matching the lines" } else { "Listening to the audio" }, "Cancel", RowKind::Progress(*fraction))
            }
            SyncState::Done { summary, can_undo } if mine => r(summary, if *can_undo { "Undo" } else { "" }, RowKind::Note(ic::CHECK, false)),
            SyncState::Failed(m) if mine => r(m, "Try again", RowKind::Note(ic::CANCEL, true)),
            _ if t.external => r("Fix timing automatically", "", RowKind::Action(ic::SYNC)),
            _ => return,
        });
    }

    pub(super) fn online_rows(&self, data: &UiData) -> Vec<RowSpec> {
        let on = data.online;
        let mut v = vec![row(Id::MoreBack, "Find subtitles online", "", false, RowKind::Back)];
        v.push(row(Id::SubLangs, "Languages", langs_text(&data.settings.preferred_sub_langs), false, RowKind::Nav));
        v.push(row(Id::None, "", "", false, RowKind::Sep));
        let status = |t: &str, spin: bool| row(Id::None, t, "", false, RowKind::Status(spin));
        if on.unavailable {
            v.push(status("Online search is not set up on this PC yet.", false));
            return v;
        }
        let mine = on.for_serial == data.open_serial;
        match &on.search {
            SearchState::Failed(m) if mine => {
                v.push(status(m, false));
                v.push(row(Id::SubRetry, "Try again", "", false, RowKind::Action(ic::REPLAY)));
            }
            SearchState::Done if mine => {
                if on.hits.is_empty() {
                    v.push(status("No subtitles found for this video.", false));
                }
                let mut langs: Vec<&String> = Vec::new();
                for h in &on.hits {
                    if !langs.contains(&&h.lang) {
                        langs.push(&h.lang);
                    }
                }
                langs.sort_by_key(|l| data.settings.preferred_sub_langs.iter().position(|x| x == *l).unwrap_or(99));
                for l in langs {
                    v.push(row(Id::None, lang_name(l).unwrap_or(l), "", false, RowKind::Header));
                    for (i, h) in on.hits.iter().enumerate().filter(|(_, h)| h.lang == *l) {
                        let fit = ["Same release", "Same quality", "Other release"][h.match_kind.min(2) as usize];
                        let mut d = vec![fit.to_string(), h.provider.clone()];
                        if let Some(n) = h.downloads {
                            d.push(format!("{} downloads", thousands(n)));
                        }
                        if h.hearing_impaired {
                            d.push("with sounds".into());
                        }
                        let state = if on.downloading == Some(i) { 1 } else { on.loaded.contains(&i) as u8 * 2 };
                        v.push(row(Id::Row(G_HIT, i as u16), &h.release, d.join("  \u{00B7}  "), false, RowKind::Hit { kind: h.match_kind, state }));
                    }
                }
                for n in &on.notes {
                    v.push(status(n, false));
                }
            }
            _ => v.push(status("Searching\u{2026}", true)),
        }
        v
    }

    pub(super) fn lang_rows(&self, data: &UiData) -> Vec<RowSpec> {
        let mut v = vec![row(Id::MoreBack, "Subtitle languages", "", false, RowKind::Back)];
        for (i, l) in LANGS.iter().enumerate() {
            let on = data.settings.preferred_sub_langs.iter().any(|x| x == l);
            v.push(row(Id::Row(G_LANG, i as u16), lang_name(l).unwrap_or(l), "", on, RowKind::Pick));
        }
        v
    }

    /// The rows that are more than one line of text. True when `r` was one of them.
    pub(super) fn draw_special(&mut self, p: &mut P, c: &Clock, r: &RowSpec, rr: R, live: bool, rows_out: &mut Vec<(Id, R)>) -> bool {
        let pal = p.pal;
        let now = c.now;
        let cy = rr.cy();
        let whole = R::new(rr.x, rr.y + 1.0, rr.w, rr.h - 2.0);
        match r.kind {
            RowKind::Slot => {
                p.text_v(&r.label, rr.x + 10.0, cy, 13.5, W_SEMI, pal.t1, 90.0);
                let total = 164.0;
                let (x0, h) = (rr.r() - 6.0 - total, 30.0);
                p.fill_rr(x0, cy - h * 0.5, total, h, 10.0, pal.raised.mix(pal.t1, 0.04));
                p.stroke_rr(x0 + 0.5, cy - h * 0.5 + 0.5, total - 1.0, h - 1.0, 9.5, pal.hair, 1.0);
                let on = if self.sub_slot == SubSlot::Top { 1.0 } else { 0.0 };
                let t = tw(&mut self.sel, Id::SlotSeg(2), on);
                t.out(on, now, 0.25);
                let t = t.get(c);
                let half = (total - 6.0) * 0.5;
                let tx = x0 + 3.0 + half * t;
                p.shadow_rr(tx, cy - h * 0.5 + 3.0, half, h - 6.0, 8.0, 0.35);
                p.fill_rr(tx, cy - h * 0.5 + 3.0, half, h - 6.0, 8.0, pal.glass.with_a(1.0).mix(WHITE, 0.35 - 0.3 * pal.dark));
                for (i, (name, slot)) in [("Bottom", SubSlot::Bottom), ("Top", SubSlot::Top)].into_iter().enumerate() {
                    let id = Id::SlotSeg(i as u8);
                    let sr = R::new(x0 + 3.0 + half * i as f32, cy - h * 0.5, half, h);
                    let (hv, pr) = self.hp(id, c);
                    let k = (1.0 - (t - i as f32).abs()).max(0.5 * hv);
                    let col = pal.t2.mix(pal.t1, k);
                    let w = p.measure(name, 12.5, W_SEMI);
                    let left = sr.cx() - (w + 22.0) * 0.5;
                    p.push_scale(1.0 - 0.04 * pr, sr.cx(), cy);
                    glyph_slot(p, left + 8.0, cy, slot, col);
                    p.text_v(name, left + 22.0, cy, 12.5, W_SEMI, col, w + 4.0);
                    p.pop();
                    if live {
                        rows_out.push((id, sr));
                    }
                }
            }
            RowKind::Status(spin) => {
                let mut x = rr.x + 10.0;
                if spin {
                    spinner(p, c, x + 8.0, cy, 7.0);
                    x += 26.0;
                }
                p.text_v(&r.label, x, cy, 13.0, W_REG, pal.t2, rr.r() - x - 8.0);
            }
            RowKind::Progress(f) => {
                let (hv, pr) = self.hp(r.id, c);
                p.push_scale(1.0 - 0.02 * pr, rr.cx(), cy);
                spinner(p, c, rr.x + 18.0, cy - 3.0, 7.0);
                p.text_v(&r.label, rr.x + 38.0, cy - 4.0, 13.0, W_REG, pal.t1, rr.w - 110.0);
                p.text_r(&r.detail, rr.r() - 10.0, cy - 4.0, 12.5, W_SEMI, pal.t2.mix(pal.danger, hv), 70.0);
                let w = rr.w - 48.0;
                let t = tw(&mut self.sel, Id::SlotSeg(9), f);
                if f < t.target() {
                    t.snap(f);
                }
                t.out(f.clamp(0.0, 1.0), now, 0.35);
                let v = t.get(c);
                p.fill_rr(rr.x + 38.0, rr.b() - 8.0, w, 3.0, 1.5, pal.t1.with_a(0.10));
                p.fill_rr(rr.x + 38.0, rr.b() - 8.0, w * v, 3.0, 1.5, pal.accent);
                p.pop();
                if live {
                    rows_out.push((r.id, whole));
                }
            }
            RowKind::Note(g, bad) => {
                let (hv, pr) = self.hp(r.id, c);
                p.push_scale(1.0 - 0.02 * pr, rr.cx(), cy);
                p.icon(g, rr.x + 18.0, cy - 8.0, 12.0, if bad { pal.danger } else { pal.accent });
                p.text_v(&r.label, rr.x + 38.0, cy - 8.0, 12.5, W_REG, pal.t1, rr.w - 44.0);
                p.text_v(&r.detail, rr.x + 38.0, cy + 10.0, 12.5, W_SEMI, pal.accent.a(0.85 + 0.15 * hv), rr.w - 44.0);
                p.pop();
                if live && !r.detail.is_empty() {
                    rows_out.push((r.id, whole));
                }
            }
            RowKind::Hit { kind, state } => {
                let Id::Row(_, i) = r.id else { return true };
                let (_, pr) = self.hp(r.id, c);
                p.push_scale(1.0 - 0.015 * pr, rr.cx(), cy);
                let dot = match kind {
                    0 => pal.accent,
                    1 => pal.accent.a(0.45),
                    _ => pal.t3.a(0.5),
                };
                p.fill_circle(rr.x + 14.0, cy - 8.0, 3.2, dot);
                let tw_ = rr.w - 24.0 - 86.0;
                p.text_v(&r.label, rr.x + 26.0, cy - 8.0, 12.5, W_SEMI, pal.t1, tw_);
                p.text_v(&r.detail, rr.x + 26.0, cy + 10.0, 11.5, W_REG, pal.t3, tw_);
                let btns = [(G_HITB, SubSlot::Bottom, 78.0), (G_HITT, SubSlot::Top, 40.0)]
                    .map(|(g, slot, dx)| (Id::Row(g, i), slot, R::new(rr.r() - dx, cy - 16.0, 34.0, 32.0)));
                if state == 1 {
                    spinner(p, c, rr.r() - 41.0, cy, 8.0);
                } else {
                    for (id, slot, br) in btns {
                        let (hv, pr) = self.hp(id, c);
                        p.push_scale(1.0 - 0.1 * pr, br.cx(), cy);
                        p.fill_rr(br.x, br.y, br.w, br.h, 10.0, pal.t1.with_a(0.05).lerp(pal.accent.with_a(0.20), hv));
                        glyph_slot(p, br.cx(), cy, slot, pal.t2.mix(pal.accent, hv));
                        p.pop();
                    }
                }
                let t = tw(&mut self.sel, r.id, 0.0);
                t.to(if state == 2 { 1.0 } else { 0.0 }, now, 0.3, Ease::Spring);
                let k = t.get(c);
                if k > 0.01 {
                    p.push_scale(k, rr.x + 14.0, cy + 10.0);
                    p.icon(ic::CHECK, rr.x + 14.0, cy + 10.0, 10.0, pal.accent);
                    p.pop();
                }
                p.pop();
                if live {
                    rows_out.push((r.id, whole));
                    if state != 1 {
                        rows_out.extend(btns.map(|b| (b.0, b.2)));
                    }
                }
            }
            _ => return false,
        }
        true
    }

    /// Clicks on the rows of this file. True when the id was handled here.
    pub(super) fn activate_list(&mut self, id: Id, st: &PlayerState, data: &UiData, now: f64, out: &mut Vec<Command>) -> bool {
        match id {
            Id::Row(G_LIST, i) => {
                if st.playlist_index != Some(i as usize) {
                    out.push(Command::PlayPlaylistIndex { index: i as usize });
                }
            }
            Id::ListSort => out.push(Command::PlaylistSort),
            Id::ListFolder => {
                out.push(Command::ChangeFolder);
            }
            Id::ListAuto => self.update_settings(data, |s| s.auto_next = !s.auto_next, out),
            Id::SlotSeg(i) => self.sub_slot = if i == 1 { SubSlot::Top } else { SubSlot::Bottom },
            Id::SubSwap => out.push(Command::SwapSubs),
            Id::SubSync => {
                let slot = self.sub_slot;
                let mine = data.online.sync_slot == slot;
                out.push(match &data.online.sync {
                    SyncState::Running { .. } if mine => Command::SubsCancelSync,
                    SyncState::Done { can_undo: true, .. } if mine => Command::SubsUndoSync { slot },
                    _ => Command::SubsAutoSync { slot },
                })
            }
            Id::SubFind => {
                self.popup_page(1, 1.0, now);
                let fresh = data.online.for_serial == data.open_serial && matches!(data.online.search, SearchState::Searching | SearchState::Done);
                if !fresh && !data.online.unavailable {
                    out.push(Command::SubsSearch);
                }
            }
            Id::SubRetry => out.push(Command::SubsSearch),
            Id::SubLangs => self.popup_page(2, 1.0, now),
            Id::Row(G_LANG, i) => {
                if let Some(l) = LANGS.get(i as usize) {
                    out.push(Command::SubsToggleLang { lang: l.to_string() });
                }
            }
            Id::Row(g, i) if matches!(g, G_HIT | G_HITB | G_HITT) => {
                if data.online.downloading.is_none() {
                    self.sub_slot = match g {
                        G_HITB => SubSlot::Bottom,
                        G_HITT => SubSlot::Top,
                        _ => self.sub_slot,
                    };
                    out.push(Command::SubsDownload { index: i as usize, slot: self.sub_slot });
                }
            }
            Id::SugAdd => {
                self.sug_tw.out(0.0, now, 0.2);
                out.push(Command::SubsAcceptSuggestion);
            }
            Id::SugClose => {
                self.sug_tw.out(0.0, now, 0.2);
                out.push(Command::SubsDismissSuggestion);
            }
            _ => return false,
        }
        true
    }

    pub(super) fn popup_page(&mut self, page: u8, dir: f32, now: f64) {
        if let Some(pop) = &mut self.pop {
            pop.page = page;
            pop.page_dir = dir;
            pop.page_tw.snap(0.0);
            pop.page_tw.out(1.0, now, 0.22);
            pop.scroll = 0.0;
            pop.scroll_tw.snap(0.0);
            pop.hl = None;
            pop.hl_a.snap(0.0);
        }
    }

    // ------------------------------------------------------------ suggestion card

    pub(super) fn draw_suggestion(&mut self, p: &mut P, data: &UiData, c: &Clock, right: f32, bottom: f32) {
        let a = self.sug_tw.get(c);
        if a <= 0.01 {
            return;
        }
        let pal = p.pal;
        if let Some(h) = data.online.suggestion.and_then(|i| data.online.hits.get(i)) {
            self.sug_text = (format!("{} subtitle found", lang_name(&h.lang).unwrap_or("A")), h.release.clone());
        }
        let (title, rel) = self.sug_text.clone();
        let (cw, chh) = (348.0f32.min(p.w - 24.0), 64.0);
        let (x, y) = (right - cw, bottom - chh);
        p.push_alpha(a);
        p.push_move(24.0 * (1.0 - a), 0.0);
        p.glass(x, y, cw, chh, 18.0, 1.2);
        p.fill_circle(x + 34.0, y + 32.0, 18.0, pal.accent.with_a(0.14));
        p.icon(ic::SUBS, x + 34.0, y + 32.0, 17.0, pal.accent);
        let bw = p.measure("Add", 13.0, W_SEMI) + 26.0;
        let close = R::new(x + cw - 10.0 - 30.0, y + 17.0, 30.0, 30.0);
        let add = R::new(close.x - 4.0 - bw, y + 17.0, bw, 30.0);
        let w = add.x - x - 62.0 - 8.0;
        p.text(&title, x + 62.0, y + 13.0, 13.5, W_SEMI, pal.t1, w);
        p.text(&rel, x + 62.0, y + 34.0, 11.5, W_REG, pal.t3, w);
        let (hv, pr) = self.hp(Id::SugAdd, c);
        p.push_scale(1.0 - 0.05 * pr, add.cx(), add.cy());
        p.fill_rr(add.x, add.y, add.w, add.h, 10.0, pal.accent.mix(pal.t1, 0.1 * hv));
        p.text_c("Add", add.cx(), add.cy(), 13.0, W_SEMI, pal.on_accent, add.w);
        p.pop();
        let (hv, pr) = self.hp(Id::SugClose, c);
        p.push_scale(1.0 - 0.1 * pr, close.cx(), close.cy());
        p.fill_circle(close.cx(), close.cy(), 14.0, pal.t1.with_a(0.07 * hv));
        p.icon(ic::CANCEL, close.cx(), close.cy(), 10.0, pal.t2);
        p.pop();
        p.pop();
        p.pop_alpha();
        if self.sug_tw.target() > 0.5 {
            self.hit(R::new(x, y, cw, chh), Id::CardBg, false);
            self.hit(add, Id::SugAdd, true);
            self.hit(close, Id::SugClose, true);
        }
    }

    // ------------------------------------------------------------ drop zones

    /// Where a dropped subtitle goes: the upper half of the picture is the top place.
    pub(super) fn drop_slot(&self, y: f32) -> SubSlot {
        if y < self.h * 0.5 {
            SubSlot::Top
        } else {
            SubSlot::Bottom
        }
    }

    pub(super) fn draw_drop_zones(&mut self, p: &mut P, c: &Clock, a: f32) {
        let pal = p.pal;
        let (w, h) = (p.w, p.h);
        let top = self.drag.as_ref().map(|d| self.drop_slot(d.y) == SubSlot::Top).unwrap_or(self.drop_tw.target() > 0.5);
        self.drop_tw.out(if top { 1.0 } else { 0.0 }, c.now, 0.18);
        let t = self.drop_tw.get(c);
        p.push_alpha(a);
        p.fill_rect(0.0, 0.0, w, h, C::hex(0x000000).with_a(0.35));
        let gap = 14.0;
        let zh = h * 0.5 - gap * 1.5;
        let zones = [(SubSlot::Top, gap, t, "Show at the top"), (SubSlot::Bottom, gap * 2.0 + zh, 1.0 - t, "Show at the bottom")];
        for (slot, y, on, label) in zones {
            let r = R::new(gap, y, w - 2.0 * gap, zh).inset(6.0 * (1.0 - ease(Ease::Out, a)) + 3.0 * (1.0 - on));
            p.fill_rr(r.x, r.y, r.w, r.h, 18.0, pal.accent.with_a(0.06 + 0.22 * on));
            p.stroke_rr(r.x + 1.0, r.y + 1.0, r.w - 2.0, r.h - 2.0, 17.0, WHITE.with_a(0.25).lerp(pal.accent.with_a(1.0), on), 1.5 + on);
            let tw_ = p.measure(label, 14.0, W_SEMI);
            let pw = tw_ + 66.0;
            p.push_scale(0.94 + 0.06 * on, r.cx(), r.cy());
            p.glass(r.cx() - pw * 0.5, r.cy() - 22.0, pw, 44.0, 22.0, 1.2);
            glyph_slot(p, r.cx() - pw * 0.5 + 28.0, r.cy(), slot, pal.t2.mix(pal.accent, on));
            p.text_v(label, r.cx() - pw * 0.5 + 46.0, r.cy(), 14.0, W_SEMI, pal.t2.mix(pal.t1, on), tw_ + 6.0);
            p.pop();
        }
        p.pop_alpha();
    }

    // ------------------------------------------------------------ host state

    /// Reacts to news from the subtitle jobs: the suggestion card and short messages.
    pub(super) fn sync_online(&mut self, data: &UiData, now: f64) {
        let on = data.online;
        let want = on.suggestion.is_some() && on.for_serial == data.open_serial && self.upnext_at.is_none();
        if want && self.sug_at.map(|s| s.0) != Some(data.open_serial) {
            self.sug_at = Some((data.open_serial, now));
            self.sug_tw.out(1.0, now, 0.3);
        } else if !want && self.sug_tw.target() > 0.5 {
            self.sug_tw.out(0.0, now, 0.2);
        }
        let av_open = self.pop.as_ref().map(|p| p.kind == PopKind::Av).unwrap_or(false);
        if on.sync != self.sync_seen {
            let old = std::mem::replace(&mut self.sync_seen, on.sync.clone());
            if !av_open && matches!(old, SyncState::Running { .. }) {
                match &on.sync {
                    SyncState::Done { summary, .. } => self.show_pill(&format!("Subtitle timing: {}", summary), Some(ic::SUBS), None, false, now),
                    SyncState::Failed(m) => self.show_pill(m, Some(ic::SUBS), None, true, now),
                    _ => {}
                }
            }
        }
        let n = on.loaded.len();
        if n > self.loaded_seen && !av_open {
            self.show_pill("Subtitle added", Some(ic::SUBS), None, false, now);
        }
        self.loaded_seen = n;
    }
}
