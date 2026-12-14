//! Popups (Speed, Audio & subtitles, File menu, More) and the Settings sheet.

use super::anim::{ease, Clock, Ease};
use super::draw::{keycap, sheet_rect, tw};
use super::gfx::{ic, P, W_REG, W_SEMI};
use super::theme::{palette, C, MIDNIGHT, FROST, THEME_IDS, THEME_NAMES, WHITE};
use super::*;
use rust_video_player::core::keymap::SHORTCUT_GROUPS;
use rust_video_player::core::settings::VIDEO_FITS;

const ROW_H: f32 = 36.0;
const HEAD_H: f32 = 30.0;
const SEP_H: f32 = 9.0;
const DELAY_H: f32 = 40.0;
const PAD: f32 = 6.0;

#[derive(Clone)]
pub(super) enum RowKind {
    /// Selectable row with a check slot.
    Pick,
    /// Action row with a leading icon.
    Action(char),
    /// Play mode; a click goes to the next one and the popup stays.
    Mode,
    /// Opens a More sub-page.
    Nav,
    Back,
    Header,
    Sep,
    Delay,
    /// "Subtitles" with the Bottom | Top switch.
    Slot,
    /// Quiet text; true = with a spinner.
    Status(bool),
    Progress(f32),
    /// Two lines: a message and what a click does. (icon, is an error)
    Note(char, bool),
    /// Online result. state: 0 ready, 1 downloading, 2 loaded.
    Hit { kind: u8, state: u8 },
    /// Results of one language (its code): three are seen, the rest scrolls. The text of a row's `id` names the result.
    Hits(String, Vec<(String, RowSpec)>),
    /// Name of a language, how many results, and whether more are on their way.
    LangHead(usize, bool),
    /// "Find online" and, beside it, a file of this PC.
    Get,
    /// "Audio" with the button for a sound file.
    AudioHead,
    /// Picture size: the presets, the film to pull, the steps; or all of it side by side (true = with a way back).
    Fits(super::fit::Spec),
    FitPad(super::fit::Spec),
    FitSteps(super::fit::Spec),
    FitFlat(super::fit::Spec, bool),
}

#[derive(Clone)]
pub(super) struct RowSpec {
    pub id: Id,
    pub label: String,
    pub detail: String,
    pub sel: bool,
    pub kind: RowKind,
}

impl RowSpec {
    fn h(&self) -> f32 {
        match &self.kind {
            RowKind::Header => HEAD_H,
            RowKind::Sep => SEP_H,
            RowKind::Hits(_, v) => super::lists::hits_height(v.len()),
            RowKind::LangHead(..) => 34.0,
            RowKind::Get => 50.0,
            RowKind::Fits(..) => super::fit::TILES_H,
            RowKind::FitPad(..) => super::fit::PAD_H,
            RowKind::FitSteps(..) => super::fit::STEPS_H,
            RowKind::FitFlat(..) => super::fit::FLAT_H,
            RowKind::Delay | RowKind::Slot | RowKind::AudioHead | RowKind::Progress(_) => DELAY_H,
            RowKind::Note(..) | RowKind::Hit { .. } => super::lists::HIT_H,
            _ => ROW_H,
        }
    }
    fn interactive(&self) -> bool {
        !matches!(self.kind, RowKind::Header | RowKind::Sep | RowKind::Delay)
    }
}

pub(super) fn row(id: Id, label: impl Into<String>, detail: impl Into<String>, sel: bool, kind: RowKind) -> RowSpec {
    RowSpec {
        id,
        label: label.into(),
        detail: detail.into(),
        sel,
        kind,
    }
}

/// Place of the chosen way in `VIDEO_FITS`.
pub(super) fn fit_index(s: &Settings) -> usize {
    VIDEO_FITS.iter().position(|f| *f == s.video_fit).unwrap_or(0)
}

fn audio_detail(codec: Option<&str>, ch: Option<u32>, title: &str, label: &str) -> String {
    let mut parts = Vec::new();
    if let Some(c) = codec {
        if !c.is_empty() {
            parts.push(c.to_ascii_uppercase());
        }
    }
    match ch {
        Some(1) => parts.push("Mono".into()),
        Some(2) => parts.push("Stereo".into()),
        Some(6) => parts.push("5.1".into()),
        Some(8) => parts.push("7.1".into()),
        Some(n) if n > 0 => parts.push(format!("{} ch", n)),
        _ => {}
    }
    let t = title.trim();
    if !t.is_empty() && t != label && parts.is_empty() {
        return t.to_string();
    }
    parts.join(" ")
}

impl S {
    fn speed_rows(&self, st: &PlayerState) -> Vec<RowSpec> {
        SPEEDS
            .iter()
            .enumerate()
            .map(|(i, v)| row(Id::Row(G_SPEED, i as u16), fmt_speed(*v), if *v == 1.0 { "Normal" } else { "" }, (st.speed - v).abs() < 0.01, RowKind::Pick))
            .collect()
    }

    /// Tracks and tools for the place (bottom or top) chosen in the first row.
    fn sub_rows(&self, st: &PlayerState, data: &UiData) -> Vec<RowSpec> {
        let top = self.sub_slot == SubSlot::Top;
        let here = |t: &SubtitleTrack| if top { t.selected_top } else { t.selected };
        let there = |t: &SubtitleTrack| if top { t.selected } else { t.selected_top };
        let mut v = vec![row(Id::None, "Subtitles", "", false, RowKind::Slot)];
        let none = !st.subtitle_tracks.iter().any(here);
        v.push(row(Id::Row(G_SUB, 0), "Off", "", none, RowKind::Pick));
        for (i, t) in st.subtitle_tracks.iter().enumerate() {
            let label = track_label(&t.title, t.lang.as_deref(), t.id);
            let detail = if there(t) {
                if top { "At the bottom" } else { "At the top" }.to_string()
            } else if t.external {
                t.external_path.as_deref().map(file_name).unwrap_or_default()
            } else if t.title.to_ascii_lowercase().contains("forced") {
                "Forced".to_string()
            } else if !t.title.trim().is_empty() && t.title.trim() != label {
                t.title.trim().to_string()
            } else {
                String::new()
            };
            v.push(row(Id::Row(G_SUB, (i + 1) as u16), label, detail, here(t), RowKind::Pick));
        }
        v.push(row(Id::None, "", "", false, RowKind::Sep));
        v.push(row(Id::SubFind, "Find online", "", false, RowKind::Get));
        if st.subtitle_tracks.iter().any(|t| t.selected) && st.subtitle_tracks.iter().any(|t| t.selected_top) {
            v.push(row(Id::SubSwap, "Swap top and bottom", "", false, RowKind::Action(ic::SWAP)));
        }
        if !none {
            self.sync_rows(st, data, &mut v);
            v.push(row(Id::None, "Delay", "", false, RowKind::Delay));
        }
        v
    }

    fn audio_rows(&self, st: &PlayerState) -> Vec<RowSpec> {
        let mut v = vec![row(Id::AudioFile, "Audio", "", false, RowKind::AudioHead)];
        if st.audio_tracks.is_empty() {
            v.push(row(Id::None, "This video has no sound", "", false, RowKind::Status(false)));
        }
        for (i, t) in st.audio_tracks.iter().enumerate() {
            let label = track_label(&t.title, t.lang.as_deref(), t.id);
            let detail = match &t.external_path {
                Some(p) if label != t.title => file_name(p),
                Some(_) => String::new(),
                None => audio_detail(t.codec.as_deref(), t.channels, &t.title, &label),
            };
            v.push(row(Id::Row(G_AUDIO, i as u16), label, detail, t.selected, RowKind::Pick));
        }
        v
    }

    fn file_rows(&self, st: &PlayerState) -> Vec<RowSpec> {
        vec![
            row(Id::Row(G_FILE, 0), "Open file\u{2026}", "Ctrl+O", false, RowKind::Action(ic::OPEN_FILE)),
            row(Id::Row(G_FILE, 1), "Show in folder", "", false, RowKind::Action(ic::FOLDER)),
            row(Id::Row(G_FILE, 2), if st.music { "Close song" } else { "Close video" }, "Ctrl+W", false, RowKind::Action(ic::CANCEL)),
        ]
    }

    fn more_rows(&self, st: &PlayerState, data: &UiData, page: u8) -> Vec<RowSpec> {
        match page {
            1 => {
                let mut v = vec![row(Id::MoreBack, "Speed", "", false, RowKind::Back)];
                v.extend(self.speed_rows(st));
                v
            }
            2 => self.fit_rows(st, data, true),
            _ => {
                let eq_w = self.bar_r.w + 24.0;
                let mut v = Vec::new();
                if st.music {
                    if eq_w < 420.0 {
                        v.push(row(Id::Row(G_MORE, 3), "Playlist", format!("{}", st.playlist_count), false, RowKind::Nav));
                        v.push(row(Id::Row(G_MORE, 5), st.play_mode.label(), "R", false, RowKind::Mode));
                    }
                    v.push(row(Id::Row(G_MORE, 2), "Speed", fmt_speed(st.speed), false, RowKind::Nav));
                    return v;
                }
                if eq_w < 560.0 {
                    v.push(row(Id::Row(G_MORE, 3), "Playlist", format!("{}", st.playlist_count), false, RowKind::Nav));
                }
                if eq_w < 520.0 {
                    v.push(row(Id::Row(G_MORE, 0), if st.position > 3.0 || !st.has_prev { "Restart" } else { "Previous file" }, "P", false, RowKind::Action(ic::PREV)));
                    if st.has_next {
                        v.push(row(Id::Row(G_MORE, 1), "Next file", "N", false, RowKind::Action(ic::NEXT)));
                    }
                }
                v.push(row(Id::Row(G_MORE, 4), "Picture size", super::fit::NAMES[fit_index(data.settings)], false, RowKind::Nav));
                if eq_w < 600.0 {
                    v.push(row(Id::Row(G_MORE, 2), "Speed", fmt_speed(st.speed), false, RowKind::Nav));
                }
                v
            }
        }
    }

    // ------------------------------------------------------------ popups

    pub(super) fn draw_popups(&mut self, p: &mut P, st: &PlayerState, data: &UiData, c: &Clock) {
        if let Some(mut old) = self.pop_old.take() {
            if old.open.get(c) > 0.01 {
                self.draw_popup(p, &mut old, st, data, c, false);
                self.pop_old = Some(old);
            }
        }
        if let Some(mut pop) = self.pop.take() {
            // A popup whose content is gone closes itself.
            let empty = !st.has_media();
            if empty {
                pop.closing = true;
                pop.open.out(0.0, c.now, 0.16);
                self.pop_old = Some(pop);
                return;
            }
            self.draw_popup(p, &mut pop, st, data, c, true);
            self.pop = Some(pop);
        }
    }

    fn draw_popup(&mut self, p: &mut P, pop: &mut Popup, st: &PlayerState, data: &UiData, c: &Clock, live: bool) {
        let pal = p.pal;
        let now = c.now;
        let (w, h) = (p.w, p.h);
        let o = pop.open.get(c);
        if o <= 0.005 {
            return;
        }

        // Columns of rows.
        let cols: Vec<Vec<RowSpec>> = match pop.kind {
            PopKind::Speed => vec![self.speed_rows(st)],
            PopKind::Fit => vec![self.fit_rows(st, data, false)],
            PopKind::File => vec![self.file_rows(st)],
            PopKind::More => vec![self.more_rows(st, data, pop.page)],
            PopKind::List => Vec::new(),
            PopKind::Av if pop.page == 1 => vec![self.online_rows(data)],
            PopKind::Av if pop.page == 2 => vec![self.lang_rows(data)],
            PopKind::Av => {
                vec![self.audio_rows(st), self.sub_rows(st, data)]
            }
        };
        let col_w: f32 = match pop.kind {
            PopKind::Speed => 160.0,
            PopKind::File => 250.0,
            PopKind::Fit if self.fit_flat(false) => super::fit::FLAT_W,
            PopKind::Fit => super::fit::WIDTH,
            PopKind::More if pop.page == 2 && self.fit_flat(true) => super::fit::FLAT_W + 30.0,
            PopKind::More => [236.0, 236.0, super::fit::WIDTH][pop.page.min(2) as usize],
            PopKind::Av => [280.0, 430.0, 240.0][pop.page.min(2) as usize],
            PopKind::List => 0.0,
        };
        let content_h = cols.iter().map(|cl| cl.iter().map(|r| r.h()).sum::<f32>()).fold(0.0, f32::max) + 2.0 * PAD;
        let pw = col_w * cols.len() as f32 + 2.0 * PAD;
        let pw = pw.min(w - 16.0);
        // The box glides to the width of the next page.
        let pw = if live {
            let t = tw(&mut self.item_w, Id::PopupBg, pw);
            if pop.height_tw.target() < 1.0 {
                t.snap(pw);
            }
            t.out(pw, now, 0.22);
            t.get(c).min(w - 16.0)
        } else {
            pw
        };
        // a narrow window cuts the popup: the columns shrink with it instead of clipping the last one
        let col_w = if cols.is_empty() { col_w } else { col_w.min((pw - 2.0 * PAD) / cols.len() as f32) };

        // Place it.
        let down = pop.kind == PopKind::File;
        let anchor = match (pop.kind, pop.at) {
            (_, Some((ax, ay))) => R::new(ax, ay, 0.0, 0.0),
            (PopKind::File, None) => R::new(6.0, 36.0 + 6.0, 0.0, 0.0),
            _ => {
                let id = match pop.kind {
                    PopKind::Speed => Id::SpeedBtn,
                    PopKind::Fit => Id::FitBtn,
                    PopKind::Av => Id::AvBtn,
                    _ => Id::MoreBtn,
                };
                // If the button folded away, anchor to More, else to the bar's right end.
                self.hit_rect(id)
                    .or_else(|| self.hit_rect(Id::MoreBtn))
                    .unwrap_or(R::new(self.bar_r.r() - 60.0, self.bar_r.y, 40.0, 40.0))
            }
        };
        let max_h = if down { h - anchor.y - 8.0 } else { (self.bar_r.y - 8.0) - (36.0 + 8.0) };
        let target_h = content_h.min(max_h.max(80.0));
        if pop.height_tw.target() < 1.0 {
            pop.height_tw.snap(target_h);
        }
        pop.height_tw.out(target_h, now, 0.22);
        let ph = pop.height_tw.get(c);
        let (px, py) = if down {
            let x = anchor.x.clamp(8.0, (w - 8.0 - pw).max(8.0));
            let y = if anchor.y + ph > h - 8.0 { (anchor.y - ph).max(8.0) } else { anchor.y };
            (x, y)
        } else {
            let right = anchor.r().clamp(8.0 + pw, (w - 8.0).max(8.0 + pw));
            (right - pw, self.bar_r.y - 8.0 - ph)
        };
        pop.rect = R::new(px, py, pw, ph);
        let max_scroll = (content_h - ph).max(0.0);
        pop.scroll = pop.scroll.clamp(0.0, max_scroll);
        if pop.scroll_tw.target() > max_scroll {
            pop.scroll_tw.snap(max_scroll);
        }
        let scroll = pop.scroll_tw.get(c).clamp(0.0, max_scroll);

        // Open / close motion: fade, rise 10 px, scale 0.96 -> 1 from the button corner.
        let (ox, oy) = if down { (px, py) } else { (px + pw, py + ph) };
        p.push_alpha(o);
        p.push_move(0.0, if down { -10.0 } else { 10.0 } * (1.0 - o));
        p.push_scale(0.96 + 0.04 * o, ox, oy);
        // While the film is pulled the panel lets the real one behind it through.
        let solid = if pop.kind == PopKind::Fit || (pop.kind == PopKind::More && pop.page == 2) { 1.0 - 0.9 * self.fit_ghost.get(c) } else { 1.0 };
        p.push_alpha(solid);
        p.glass_panel(px, py, pw, ph, 16.0, 1.3);
        p.pop_alpha();
        if live && !pop.closing {
            self.hit(pop.rect, Id::PopupBg, false);
        }

        // Page slide (More sub-pages).
        let pt = pop.page_tw.get(c);
        let page_dx = 24.0 * (1.0 - pt) * pop.page_dir;

        p.clip(px, py + 1.0, pw, ph - 2.0);
        // Gliding highlight (hover and arrow keys).
        let ha = pop.hl_a.get(c);
        if ha > 0.01 && pop.hl.is_some() {
            let hx = pop.hl_r[0].get(c);
            let hy = pop.hl_r[1].get(c);
            let hw = pop.hl_r[2].get(c);
            let hh = pop.hl_r[3].get(c);
            p.fill_rr(hx, hy, hw, hh, 10.0, pal.accent.with_a(0.10 * ha));
        }
        p.push_alpha(pt);
        p.push_move(page_dx, 0.0);
        let mut rows_out: Vec<(Id, R)> = Vec::new();
        for (ci, col) in cols.iter().enumerate() {
            let cx0 = px + PAD + ci as f32 * col_w;
            let mut y = py + PAD - scroll;
            for r in col {
                let rh = r.h();
                let rr = R::new(cx0, y, col_w, rh);
                if rr.b() >= py && rr.y <= py + ph {
                    self.draw_row(p, c, pop, r, rr, st, live && !pop.closing && pt > 0.5, &mut rows_out);
                }
                y += rh;
            }
            if ci > 0 {
                p.fill_rect(cx0 - 0.5, py + 10.0, 1.0, ph - 20.0, pal.hair);
            }
        }
        p.pop();
        p.pop_alpha();
        // Soft fade edges when the list scrolls.
        if max_scroll > 0.5 && p.push_rr_mask(px, py, pw, ph, 16.0) {
            let g = pal.glass.with_a(1.0);
            if scroll > 0.5 {
                p.vgrad(px, py + 1.0, pw, 18.0, g, g.with_a(0.0));
            }
            if scroll < max_scroll - 0.5 {
                p.vgrad(px, py + ph - 19.0, pw, 18.0, g.with_a(0.0), g);
            }
            p.pop_layer();
        }
        p.unclip();
        p.pop();
        p.pop();
        p.pop_alpha();

        if live && !pop.closing {
            // Keep the highlight on its row while the list scrolls or rows change.
            if let Some(i) = pop.hl {
                if let Some((_, r)) = rows_out.get(i) {
                    if (pop.hl_r[1].target() - r.y).abs() > 0.5 || (pop.hl_r[0].target() - r.x).abs() > 0.5 {
                        let r = *r;
                        pop.set_hl(i, r, now);
                    }
                } else {
                    pop.hl = None;
                    pop.hl_a.out(0.0, now, 0.1);
                }
            }
            for (id, r) in &rows_out {
                let vis = R::new(r.x, r.y.max(py), r.w, (r.b().min(py + ph) - r.y.max(py)).max(0.0));
                if vis.h > 4.0 {
                    self.hit(vis, *id, false);
                }
            }
            self.pop_rows = rows_out;
        }
        let _ = data;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_row(&mut self, p: &mut P, c: &Clock, pop: &Popup, r: &RowSpec, rr: R, st: &PlayerState, live: bool, rows_out: &mut Vec<(Id, R)>) {
        let pal = p.pal;
        let now = c.now;
        let cy = rr.cy();
        match &r.kind {
            RowKind::Header => {
                p.text_v(&r.label, rr.x + 10.0, rr.y + 18.0, 12.0, W_SEMI, pal.t3, rr.w - 20.0);
                return;
            }
            RowKind::Sep => {
                p.fill_rect(rr.x + 8.0, cy - 0.5, rr.w - 16.0, 1.0, pal.hair);
                return;
            }
            RowKind::Delay => {
                self.draw_delay(p, c, st, rr, live, rows_out);
                return;
            }
            _ => {
                if self.draw_special(p, c, r, rr, live, rows_out) {
                    return;
                }
            }
        }
        let (_, pr) = self.hp(r.id, c);
        p.push_scale(1.0 - 0.03 * pr, rr.cx(), cy);
        let mut tx = rr.x + 10.0;
        match &r.kind {
            RowKind::Pick => {
                // The check pops in on the selected row.
                let st_t = tw(&mut self.sel, r.id, if r.sel { 1.0 } else { 0.0 });
                st_t.to(if r.sel { 1.0 } else { 0.0 }, now, 0.3, Ease::Spring);
                let k = st_t.get(c);
                let open_pop = ease(Ease::Spring, (c.since(pop.opened_at + 0.05, 0.3) / 0.3).clamp(0.0, 1.0));
                let k = k * open_pop;
                if k > 0.01 {
                    p.push_scale(0.4 + 0.6 * k, tx + 7.0, cy);
                    p.push_alpha(k.min(1.0));
                    p.icon(ic::CHECK, tx + 7.0, cy, 13.0, pal.accent);
                    p.pop_alpha();
                    p.pop();
                }
                tx += 24.0;
            }
            RowKind::Action(g) => {
                p.icon(*g, tx + 8.0, cy, 15.0, pal.t2);
                tx += 28.0;
            }
            RowKind::Mode => {
                self.draw_mode_glyph(p, c, st, tx + 8.0, cy, None);
                tx += 28.0;
            }
            RowKind::Back => {
                p.icon(ic::CHEV_LEFT, tx + 6.0, cy, 11.0, pal.t2);
                tx += 22.0;
            }
            _ => {}
        }
        let sel_col = if r.sel { pal.accent } else { pal.t1 };
        let wt = if r.sel { W_SEMI } else { W_REG };
        let detail_w = if r.detail.is_empty() { 0.0 } else { p.measure(&r.detail, 12.0, W_REG).min(rr.w * 0.45) + 8.0 };
        let nav_w = if matches!(r.kind, RowKind::Nav) { 18.0 } else { 0.0 };
        let label_w = (rr.r() - 10.0 - nav_w - detail_w - tx).max(20.0);
        p.text_v(&r.label, tx, cy, 13.5, wt, sel_col, label_w);
        if !r.detail.is_empty() {
            let dx = rr.r() - 10.0 - nav_w;
            p.text_r(&r.detail, dx, cy, 12.0, W_REG, pal.t3, rr.w * 0.45);
        }
        if matches!(r.kind, RowKind::Nav) {
            p.icon(ic::CHEV_RIGHT, rr.r() - 16.0, cy, 11.0, pal.t2);
        }
        p.pop();
        if live && r.interactive() {
            rows_out.push((r.id, R::new(rr.x, rr.y + 1.0, rr.w, rr.h - 2.0)));
        }
    }

    fn draw_delay(&mut self, p: &mut P, c: &Clock, st: &PlayerState, rr: R, live: bool, rows_out: &mut Vec<(Id, R)>) {
        let pal = p.pal;
        let now = c.now;
        let cy = rr.cy();
        p.text_v("Delay", rr.x + 10.0, cy, 13.5, W_REG, pal.t1, 80.0);
        let sub_delay = if self.sub_slot == SubSlot::Top { st.sub_delay_top } else { st.sub_delay };
        let txt = fmt_delay(sub_delay);
        self.delay_txt.set(&txt, now);
        let plus = R::new(rr.r() - 8.0 - 30.0, cy - 15.0, 30.0, 30.0);
        let val_w = 62.0;
        let val_cx = plus.x - val_w * 0.5;
        let minus = R::new(plus.x - val_w - 30.0, cy - 15.0, 30.0, 30.0);
        let reset = R::new(minus.x - 32.0, cy - 14.0, 28.0, 28.0);
        for (id, r, g) in [(Id::DelayMinus, minus, '\u{2212}'), (Id::DelayPlus, plus, '+')] {
            let (hv, pr) = self.hp(id, c);
            p.push_scale(1.0 - 0.12 * pr, r.cx(), r.cy());
            p.fill_circle(r.cx(), r.cy(), 14.0, pal.t1.with_a(0.06 + 0.07 * hv));
            let mut b = [0u8; 4];
            p.text_c(g.encode_utf8(&mut b), r.cx(), r.cy() - 1.0, 16.0, W_SEMI, pal.t1, 30.0);
            p.pop();
            if live {
                rows_out.push((id, r));
            }
        }
        // Value rolls when it changes.
        let t = ((now - self.delay_txt.at) / 0.18).clamp(0.0, 1.0) as f32;
        let up = sub_delay >= 0.0;
        if t < 1.0 && !self.delay_txt.prev.is_empty() {
            c.keep();
            let e = ease(Ease::Out, t);
            let d = if up { -1.0 } else { 1.0 };
            p.push_alpha(1.0 - e);
            p.push_move(0.0, 7.0 * e * d);
            p.text_c(&self.delay_txt.prev.clone(), val_cx, cy, 13.0, W_SEMI, pal.t2, val_w);
            p.pop();
            p.pop_alpha();
            p.push_alpha(e);
            p.push_move(0.0, -7.0 * (1.0 - e) * d);
            p.text_c(&txt, val_cx, cy, 13.0, W_SEMI, pal.t1, val_w);
            p.pop();
            p.pop_alpha();
        } else {
            p.text_c(&txt, val_cx, cy, 13.0, W_SEMI, pal.t1, val_w);
        }
        // Reset arrow pops in when the delay is not 0.
        let nz = sub_delay.abs() > 0.05;
        let rt = tw(&mut self.sel, Id::DelayReset, if nz { 1.0 } else { 0.0 });
        rt.to(if nz { 1.0 } else { 0.0 }, now, 0.3, Ease::Spring);
        let k = rt.get(c);
        if k > 0.01 {
            let (hv, pr) = self.hp(Id::DelayReset, c);
            p.push_alpha(k.min(1.0));
            p.push_scale((0.5 + 0.5 * k) * (1.0 - 0.12 * pr), reset.cx(), reset.cy());
            p.fill_circle(reset.cx(), reset.cy(), 13.0, pal.accent.with_a(0.06 + 0.08 * hv));
            p.icon(ic::UNDO, reset.cx(), reset.cy(), 12.0, pal.accent);
            p.pop();
            p.pop_alpha();
            if live && nz {
                rows_out.push((Id::DelayReset, reset));
            }
        }
    }

    pub(super) fn activate_row(&mut self, id: Id, st: &PlayerState, data: &UiData, now: f64, out: &mut Vec<Command>) {
        let n_sub = st.subtitle_tracks.len();
        match id {
            Id::Row(G_SPEED, i) => {
                if let Some(v) = SPEEDS.get(i as usize) {
                    out.push(Command::SetSpeed { speed: *v });
                }
                self.close_popup(now);
            }
            // Stays open: the film behind shows what it does.
            Id::Row(G_FIT, i) => self.update_settings(data, |s| s.video_fit = VIDEO_FITS[(i as usize).min(3)].into(), out),
            Id::Row(G_AUDIO, i) => {
                if let Some(t) = st.audio_tracks.get(i as usize) {
                    if !t.selected {
                        out.push(Command::SelectAudio { id: t.id });
                    }
                }
            }
            Id::Row(G_SUB, 0) => out.push(Command::SelectSubIn { slot: self.sub_slot, id: None }),
            Id::Row(G_SUB, i) if (i as usize) <= n_sub => {
                if let Some(t) = st.subtitle_tracks.get(i as usize - 1) {
                    out.push(Command::SelectSubIn { slot: self.sub_slot, id: Some(t.id) });
                }
            }
            Id::Row(G_FILE, i) => {
                self.close_popup(now);
                match i {
                    0 => out.push(Command::OpenDialog),
                    1 => out.push(Command::RevealInFolder),
                    _ => {
                        self.close_sheet(now);
                        out.push(Command::CloseVideo)
                    }
                }
            }
            Id::Row(G_MORE, i) => match i {
                0 => {
                    self.close_popup(now);
                    self.activate(Id::Prev, st, data, now, out);
                }
                1 => {
                    self.close_popup(now);
                    out.push(Command::Next);
                }
                3 => {
                    self.toggle_drawer(now);
                }
                4 => self.popup_page(2, 1.0, now),
                5 => self.next_mode(st, now, out),
                _ => {
                    if let Some(pop) = &mut self.pop {
                        pop.page = 1;
                        pop.page_dir = 1.0;
                        pop.page_tw.snap(0.0);
                        pop.page_tw.out(1.0, now, 0.22);
                        pop.scroll = 0.0;
                        pop.scroll_tw.snap(0.0);
                        pop.hl = None;
                        pop.hl_a.snap(0.0);
                    }
                }
            },
            Id::MoreBack => {
                let deeper = self.pop.as_ref().map(|p| p.kind == PopKind::Av && p.page == 2).unwrap_or(false);
                if deeper {
                    self.popup_page(1, -1.0, now);
                } else if let Some(pop) = &mut self.pop {
                    pop.page = 0;
                    pop.page_dir = -1.0;
                    pop.page_tw.snap(0.0);
                    pop.page_tw.out(1.0, now, 0.22);
                    pop.scroll = 0.0;
                    pop.scroll_tw.snap(0.0);
                    pop.hl = None;
                    pop.hl_a.snap(0.0);
                }
            }
            Id::DelayMinus => out.push(Command::AdjustSubDelayIn { slot: self.sub_slot, delta: -0.1 }),
            Id::DelayPlus => out.push(Command::AdjustSubDelayIn { slot: self.sub_slot, delta: 0.1 }),
            Id::DelayReset => out.push(Command::SetSubDelayIn { slot: self.sub_slot, seconds: 0.0 }),
            _ => {}
        }
    }

    // ------------------------------------------------------------ settings sheet

    /// Round close button of a side panel.
    pub(super) fn close_x(&mut self, p: &mut P, c: &Clock, id: Id, r: R) {
        let pal = p.pal;
        let (hv, pr) = self.hp(id, c);
        p.push_scale(1.0 - 0.1 * pr, r.cx(), r.cy());
        p.fill_circle(r.cx(), r.cy(), 15.0, pal.t1.with_a(0.05 + 0.07 * hv));
        p.push(super::gfx::Xf::rot_at(90.0 * hv * p.mot, r.cx(), r.cy()));
        p.icon(ic::CANCEL, r.cx(), r.cy(), 11.0, pal.t2);
        p.pop();
        p.pop();
    }

    pub(super) fn draw_sheet(&mut self, p: &mut P, st: &PlayerState, data: &UiData, c: &Clock) {
        let t = self.sheet_tw.get(c);
        if t <= 0.005 {
            self.sheet_geom = None;
            return;
        }
        let pal = p.pal;
        let now = c.now;
        let (w, h) = (p.w, p.h);
        let (sx, sy, sw, sh) = sheet_rect(w, h);
        let live = self.sheet_open && t > 0.5;
        p.push_alpha(t);
        p.push_move(24.0 * (1.0 - t), 0.0);
        p.glass_panel(sx, sy, sw, sh, 18.0, 1.6);
        if live {
            self.hit(R::new(sx, sy, sw, sh), Id::SheetBg, false);
        }

        // Header: segmented "Settings | Shortcuts" and close.
        let seg = R::new(sx + 16.0, sy + 14.0, 210.0, 32.0);
        p.fill_rr(seg.x, seg.y, seg.w, seg.h, 10.0, pal.raised.mix(pal.t1, 0.04));
        p.stroke_rr(seg.x + 0.5, seg.y + 0.5, seg.w - 1.0, seg.h - 1.0, 9.5, pal.hair, 1.0);
        let tv = self.tab_tw.get(c);
        let half = seg.w * 0.5;
        let thumb = R::new(seg.x + 3.0 + tv * half, seg.y + 3.0, half - 6.0, seg.h - 6.0);
        p.shadow_rr(thumb.x, thumb.y, thumb.w, thumb.h, 8.0, 0.4);
        p.fill_rr(thumb.x, thumb.y, thumb.w, thumb.h, 8.0, pal.glass.with_a(1.0).mix(WHITE, 0.35 - 0.3 * pal.dark));
        for (i, name) in ["Settings", "Shortcuts"].iter().enumerate() {
            let r = R::new(seg.x + i as f32 * half, seg.y, half, seg.h);
            let on = 1.0 - (tv - i as f32).abs().min(1.0);
            let (hv, pr) = self.hp(Id::SheetTab(i as u8), c);
            p.push_scale(1.0 - 0.03 * pr, r.cx(), r.cy());
            p.text_c(name, r.cx(), r.cy(), 13.0, W_SEMI, pal.t2.mix(pal.t1, on.max(hv * 0.5)), r.w);
            p.pop();
            if live {
                self.hit(r, Id::SheetTab(i as u8), true);
            }
        }
        let cr = R::new(sx + sw - 16.0 - 32.0, sy + 14.0, 32.0, 32.0);
        self.close_x(p, c, Id::SheetClose, cr);
        if live {
            self.hit(cr, Id::SheetClose, true);
        }

        // Body (scrolls; pages slide 24 px sideways and cross-fade inside the same sheet).
        let body = R::new(sx, sy + 58.0, sw, sh - 58.0 - 8.0);
        self.sheet_geom = Some((body, sx, sw));
        let scroll = self.sheet_scroll_tw.get(c);
        p.clip(body.x, body.y, body.w, body.h);
        let mut content_h = 0.0;
        for page in 0..2u8 {
            let a = 1.0 - (tv - page as f32).abs().min(1.0);
            if a <= 0.01 {
                continue;
            }
            let dx = (page as f32 - tv) * 24.0;
            let page_live = live && self.sheet_tab == page && a > 0.5;
            p.push_alpha(a);
            p.push_move(dx, 0.0);
            let hgt = if page == 0 {
                self.draw_settings_page(p, st, data, c, body, scroll, page_live)
            } else {
                self.draw_shortcuts_page(p, c, body, scroll, page_live)
            };
            if page == self.sheet_tab {
                content_h = hgt;
            }
            p.pop();
            p.pop_alpha();
        }
        p.unclip();
        self.sheet_content_h = content_h;
        let max = (content_h - body.h).max(0.0);
        if self.sheet_scroll > max {
            self.sheet_scroll = max;
            self.sheet_scroll_tw.out(max, now, 0.15);
        }

        // Thin scrollbar: shows while scrolling, fades out 0.8 s later.
        if max > 0.5 {
            let since = (now - self.scroll_shown) as f32;
            let dragging = self.scroll_drag.is_some();
            let sa = if dragging || since < 0.8 {
                if !dragging {
                    c.wake_at(self.scroll_shown + 0.8);
                }
                1.0
            } else if since < 1.1 {
                c.keep();
                1.0 - (since - 0.8) / 0.3
            } else {
                0.0
            };
            let track = body.h - 8.0;
            let th = (body.h / content_h * track).max(28.0);
            let ty = body.y + 4.0 + (scroll / max) * (track - th);
            if sa > 0.01 {
                let (hv, _) = self.hp(Id::SheetScroll, c);
                let wdt = 3.0 + 2.0 * hv;
                p.push_alpha(sa);
                p.fill_rr(sx + sw - 6.0 - wdt * 0.5, ty, wdt, th, wdt * 0.5, pal.t1.with_a(0.28 + 0.12 * hv));
                p.pop_alpha();
                if live {
                    self.hit(R::new(sx + sw - 12.0, body.y, 12.0, body.h), Id::SheetScroll, false);
                }
            }
        }
        p.pop();
        p.pop_alpha();
    }

    fn group_header(&mut self, p: &mut P, title: &str, x: f32, y: f32) {
        let pal = p.pal;
        p.text(title, x, y, 12.0, W_SEMI, pal.t3, 300.0);
    }

    /// Visible part of a rect inside the body (for hit testing).
    pub(super) fn clip_hit(&mut self, r: R, body: R, id: Id, focus: bool) {
        let top = r.y.max(body.y);
        let bot = r.b().min(body.b());
        if bot - top > 6.0 {
            self.hit(R::new(r.x, top, r.w, bot - top), id, focus);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_settings_page(&mut self, p: &mut P, st: &PlayerState, data: &UiData, c: &Clock, body: R, scroll: f32, live: bool) -> f32 {
        let pal = p.pal;
        let now = c.now;
        let x = body.x + 18.0;
        let iw = body.w - 36.0;
        let top = body.y - scroll;
        let mut y = top + 4.0;
        let s = data.settings;

        // Look: theme chips.
        self.group_header(p, "Look", x, y);
        y += 26.0;
        let cur_theme = self.effective_theme(data);
        let cw = 72.0;
        let gap = ((iw - 4.0 * cw) / 3.0).clamp(8.0, 18.0);
        for i in 0..7usize {
            let (rowi, coli) = if i < 4 { (0, i) } else { (1, i - 4) };
            let cx = x + coli as f32 * (cw + gap);
            let cy = y + rowi as f32 * (52.0 + 30.0);
            let id = Id::Chip(i as u8);
            let r = R::new(cx, cy, cw, 52.0);
            let selected = THEME_IDS[i] == cur_theme;
            let (hv, pr) = self.hp(id, c);
            let selt = tw(&mut self.sel, id, if selected { 1.0 } else { 0.0 });
            selt.to(if selected { 1.0 } else { 0.0 }, now, if selected { 0.35 } else { 0.2 }, if selected { Ease::Spring } else { Ease::Out });
            let k = selt.get(c);
            p.push_move(0.0, -2.0 * hv);
            p.push_scale(1.0 - 0.03 * pr, r.cx(), r.cy());
            if k > 0.01 {
                let g = 3.0 * k;
                p.stroke_rr(r.x - g, r.y - g, r.w + 2.0 * g, r.h + 2.0 * g, 14.0 + g, pal.accent.with_a(k.min(1.0)), 2.0);
            }
            p.shadow_rr(r.x, r.y, r.w, r.h, 14.0, 0.35 + 0.3 * hv);
            let draw_chip = |p: &mut P, tp: &Pal| {
                p.fill_rr(r.x, r.y, r.w, r.h, 14.0, tp.base);
                p.fill_rr(r.x + 10.0, r.y + 30.0, r.w - 20.0, 12.0, 6.0, tp.glass.with_a(1.0));
                p.fill_circle(r.x + 18.0, r.y + 36.0, 3.0, tp.accent);
                p.fill_rr(r.x + 26.0, r.y + 35.0, 22.0, 2.0, 1.0, tp.t2.with_a(0.6));
            };
            if i == 0 {
                // System: split diagonally into Frost and Midnight.
                draw_chip(p, &FROST);
                if p.push_poly_mask(&[(r.r() + 1.0, r.y - 1.0), (r.r() + 1.0, r.b() + 1.0), (r.x - 1.0, r.b() + 1.0)]) {
                    draw_chip(p, &MIDNIGHT);
                    p.pop_layer();
                }
            } else {
                let tp = palette(THEME_IDS[i], data.system_dark);
                draw_chip(p, &tp);
            }
            p.stroke_rr(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0, 13.5, pal.hair, 1.0);
            if k > 0.01 {
                // check pops in
                let ccx = r.r() - 10.0;
                let ccy = r.y + 10.0;
                p.push_scale(0.3 + 0.7 * k, ccx, ccy);
                p.push_alpha(k.min(1.0));
                p.fill_circle(ccx, ccy, 7.5, pal.accent);
                p.icon_flat(ic::CHECK, ccx, ccy, 8.5, pal.on_accent);
                p.pop_alpha();
                p.pop();
            }
            p.pop();
            p.pop();
            let name_col = pal.t2.mix(pal.t1, k.min(1.0));
            p.text_c(THEME_NAMES[i], r.cx(), r.b() + 13.0, 11.5, if selected { W_SEMI } else { W_REG }, name_col, cw + gap);
            if live {
                self.clip_hit(R::new(r.x - 4.0, r.y - 4.0, r.w + 8.0, r.h + 26.0), body, id, true);
            }
        }
        y += 2.0 * (52.0 + 30.0) + 6.0;

        // Playback switches.
        self.group_header(p, "Playback", x, y);
        y += 24.0;
        let switches: [(u8, &str, bool); 5] = [
            (0, "Resume where I left off", s.remember_position),
            (1, "Play next file automatically", s.auto_next),
            (2, "Fit window to video", s.fit_window_to_video),
            (5, "Ambient bars", s.ambient_bars),
            (3, "Hardware decoding", s.hardware_decode),
        ];
        for (idx, (sw_id, label, on)) in switches.iter().enumerate() {
            let r = R::new(x - 8.0, y, iw + 16.0, 48.0);
            let id = Id::Switch(*sw_id);
            self.switch_row(p, c, id, r, label, *on, idx > 0);
            if live {
                self.clip_hit(r, body, id, true);
            }
            y += 48.0;
        }
        {
            let r = R::new(x - 8.0, y, iw + 16.0, 48.0);
            p.fill_rect(r.x + 8.0, r.y, r.w - 16.0, 1.0, pal.hair);
            self.slider_row(p, c, subs::SL_DEFAULT_VOL, "Default volume", r, data, body, live);
            y += 48.0;
        }
        y += 14.0;

        // Subtitles.
        self.group_header(p, "Subtitles", x, y);
        y += 24.0;
        let size_i = SUB_SIZES.iter().position(|v| *v == s.subtitle_size).unwrap_or_else(|| {
            let mut best = 1;
            let mut bd = u32::MAX;
            for (i, v) in SUB_SIZES.iter().enumerate() {
                let d = v.abs_diff(s.subtitle_size);
                if d < bd {
                    bd = d;
                    best = i;
                }
            }
            best
        });
        let line = |p: &mut P, r: R| p.fill_rect(r.x + 8.0, r.y, r.w - 16.0, 1.0, pal.hair);
        let row_at = |y: f32| R::new(x - 8.0, y, iw + 16.0, 48.0);

        let r = row_at(y);
        p.text_v("Size", x, r.cy(), 13.5, W_REG, pal.t1, iw * 0.45);
        self.segmented(p, c, 0, &["S", "M", "L", "XL"], size_i, r.r() - 8.0, r.cy(), body, live);
        y += 48.0;
        let r = row_at(y);
        line(p, r);
        p.text_v("Color", x, r.cy(), 13.5, W_REG, pal.t1, iw * 0.4);
        self.swatches(p, c, 0, &subs::COLORS, &s.subtitle_color, r.r() - 8.0, r.cy(), body, live);
        y += 48.0;
        let r = row_at(y);
        line(p, r);
        p.text_v("Background", x, r.cy(), 13.5, W_REG, pal.t1, iw * 0.4);
        self.swatches(p, c, 1, &subs::BACKS, &s.subtitle_back, r.r() - 8.0, r.cy(), body, live);
        y += 48.0;
        // Only with a background: the row unfolds.
        let on = !s.subtitle_back.is_empty();
        let ot = tw(&mut self.item_w, Id::Swatch(1, 255), if on { 1.0 } else { 0.0 });
        ot.out(if on { 1.0 } else { 0.0 }, now, 0.22);
        let k = ot.get(c);
        if k > 0.01 {
            let r = row_at(y);
            p.clip(r.x, r.y, r.w, 48.0 * k);
            p.push_alpha(k);
            p.push_move(0.0, -12.0 * (1.0 - k));
            line(p, r);
            self.slider_row(p, c, subs::SL_OPACITY, "Opacity", r, data, body, live && k > 0.9);
            p.pop();
            p.pop_alpha();
            p.unclip();
            y += 48.0 * k;
        }
        let r = row_at(y);
        line(p, r);
        self.slider_row(p, c, subs::SL_DISTANCE, "Distance from edge", r, data, body, live);
        y += 48.0;
        let r = R::new(x - 8.0, y, iw + 16.0, 48.0);
        self.switch_row(p, c, Id::Switch(4), r, "Offer subtitles found online", s.suggest_online_subs, true);
        if live {
            self.clip_hit(r, body, Id::Switch(4), true);
        }
        y += 48.0;
        y += 14.0;
        self.group_header(p, "Updates", x, y);
        y += 24.0;
        let r = R::new(x - 8.0, y, iw + 16.0, 48.0);
        let b = self.draw_update_row(p, data, c, r);
        if let Some(b) = b.filter(|_| live) {
            self.clip_hit(b, body, Id::UpdRow, true);
        }
        y += 48.0;
        y += 16.0;
        let _ = st;
        y - top
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn switch_row(&mut self, p: &mut P, c: &Clock, id: Id, r: R, label: &str, on: bool, line: bool) {
        let pal = p.pal;
        let now = c.now;
        let (hv, pr) = self.hp(id, c);
        if line {
            p.fill_rect(r.x + 8.0, r.y, r.w - 16.0, 1.0, pal.hair);
        }
        p.push_scale(1.0 - 0.02 * pr, r.cx(), r.cy());
        p.fill_rr(r.x, r.y + 3.0, r.w, r.h - 6.0, 10.0, pal.t1.with_a(0.04 * hv + 0.03 * pr));
        p.text_v(label, r.x + 8.0, r.cy(), 13.5, W_REG, pal.t1, r.w - 70.0);
        let t = tw(&mut self.sel, id, if on { 1.0 } else { 0.0 });
        let running_before = t.running(now);
        t.out(if on { 1.0 } else { 0.0 }, now, 0.2);
        let v = t.get(c);
        let _ = running_before;
        let tr = R::new(r.r() - 8.0 - 40.0, r.cy() - 11.0, 40.0, 22.0);
        p.fill_rr(tr.x, tr.y, tr.w, tr.h, 11.0, pal.t1.with_a(0.18).lerp(pal.accent, v));
        // Knob slides with a short stretch.
        let stretch = 6.0 * (v * std::f32::consts::PI).sin();
        let kw = 16.0 + stretch;
        let kx = tr.x + 3.0 + (tr.w - 6.0 - kw) * v;
        let knob = pal.raised.mix(WHITE, 0.7 - 0.25 * pal.dark).with_a(1.0).lerp(pal.on_accent.with_a(1.0), v);
        p.fill_rr(kx, tr.y + 3.0 + 0.5, kw, 16.0, 8.0, C::hex(0x000000).with_a(0.12));
        p.fill_rr(kx, tr.y + 3.0, kw, 16.0, 8.0, knob);
        p.pop();
    }

    #[allow(clippy::too_many_arguments)]
    fn segmented(&mut self, p: &mut P, c: &Clock, row_i: u8, opts: &[&str], sel: usize, right: f32, cy: f32, body: R, live: bool) {
        let pal = p.pal;
        let now = c.now;
        let widths: Vec<f32> = opts.iter().map(|o| (p.measure(o, 12.5, W_SEMI) + 20.0).max(36.0)).collect();
        let total: f32 = widths.iter().sum::<f32>() + 6.0;
        let x0 = right - total;
        let h = 30.0;
        p.fill_rr(x0, cy - h * 0.5, total, h, 10.0, pal.raised.mix(pal.t1, 0.04));
        p.stroke_rr(x0 + 0.5, cy - h * 0.5 + 0.5, total - 1.0, h - 1.0, 9.5, pal.hair, 1.0);
        let mut xs = Vec::with_capacity(opts.len());
        let mut xx = x0 + 3.0;
        for w in &widths {
            xs.push(xx);
            xx += w;
        }
        let key = Id::Seg(row_i, 255);
        let tx = tw(&mut self.sel, key, xs[sel]);
        tx.out(xs[sel], now, 0.25);
        let tx_v = tx.get(c);
        let key_w = Id::Seg(row_i, 254);
        let twd = tw(&mut self.sel, key_w, widths[sel]);
        twd.out(widths[sel], now, 0.25);
        let tw_v = twd.get(c);
        p.shadow_rr(tx_v, cy - h * 0.5 + 3.0, tw_v, h - 6.0, 8.0, 0.35);
        p.fill_rr(tx_v, cy - h * 0.5 + 3.0, tw_v, h - 6.0, 8.0, pal.glass.with_a(1.0).mix(WHITE, 0.35 - 0.3 * pal.dark));
        for (i, o) in opts.iter().enumerate() {
            let id = Id::Seg(row_i, i as u8);
            let r = R::new(xs[i], cy - h * 0.5, widths[i], h);
            let ct = tw(&mut self.sel, id, if i == sel { 1.0 } else { 0.0 });
            ct.out(if i == sel { 1.0 } else { 0.0 }, now, 0.25);
            let on = ct.get(c);
            let (hv, pr) = self.hp(id, c);
            p.push_scale(1.0 - 0.04 * pr, r.cx(), r.cy());
            p.text_c(o, r.cx(), r.cy(), 12.5, W_SEMI, pal.t2.mix(pal.t1, on.max(0.5 * hv)), r.w);
            p.pop();
            if live {
                self.clip_hit(r, body, id, true);
            }
        }
    }

    fn draw_shortcuts_page(&mut self, p: &mut P, c: &Clock, body: R, scroll: f32, live: bool) -> f32 {
        let pal = p.pal;
        let x = body.x + 18.0;
        let iw = body.w - 36.0;
        let top = body.y - scroll;
        let mut y = top + 4.0;
        let mut k = 0usize;
        for g in SHORTCUT_GROUPS {
            self.group_header(p, g.title, x, y);
            y += 24.0;
            for (ri, r) in g.rows.iter().enumerate() {
                // Rows rise in one after another when the tab opens.
                let t = ((c.now - self.tab_at - k as f64 * 0.018) / 0.22).clamp(0.0, 1.0) as f32;
                if t < 1.0 {
                    c.keep();
                }
                let e = ease(Ease::Out, t);
                k += 1;
                let rh = 34.0;
                if y + rh >= body.y - 40.0 && y <= body.b() + 40.0 {
                    p.push_alpha(e);
                    p.push_move(0.0, 6.0 * (1.0 - e));
                    if ri > 0 {
                        p.fill_rect(x, y, iw, 1.0, pal.hair.a(0.7));
                    }
                    let mut rx = x + iw;
                    let mut caps_w = 0.0;
                    for key in r.keys.iter().rev() {
                        let kw = keycap(p, key, rx, y + rh * 0.5, true);
                        rx -= kw + 5.0;
                        caps_w += kw + 5.0;
                    }
                    p.text_v(r.action, x, y + rh * 0.5, 13.0, W_REG, pal.t1, (iw - caps_w - 8.0).max(40.0));
                    p.pop();
                    p.pop_alpha();
                }
                y += rh;
            }
            y += 12.0;
        }
        let _ = live;
        y - top
    }
}
