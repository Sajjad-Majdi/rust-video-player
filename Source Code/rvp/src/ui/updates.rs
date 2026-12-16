//! Built-in updates: the button beside the pin (only while an update waits), the card it opens and the row in Settings.

use super::anim::{Clock, Ease};
use super::draw::{tw, TAB_H};
use super::gfx::{ic, P, W_REG, W_SEMI};
use super::*;
use crate::ui_api::{UpdatePhase, UpdateView};

const CARD_W: f32 = 348.0;
pub(super) const BTN_W: f32 = 40.0;
const MAX_NOTES: usize = 4;

/// "0.6 MB"
fn size_text(b: u64) -> String {
    if b == 0 {
        String::new()
    } else if b < 100 * 1024 {
        format!("{} KB", b.div_ceil(1024))
    } else {
        format!("{:.1} MB", b as f64 / 1048576.0)
    }
}

pub(super) fn offered(u: &UpdateView) -> bool {
    matches!(u.phase, UpdatePhase::Available | UpdatePhase::Downloading(_) | UpdatePhase::Ready | UpdatePhase::Installing)
        || (matches!(u.phase, UpdatePhase::Failed(_)) && !u.version.is_empty())
}

/// What the main button says and does; None while work is running.
fn main_action(u: &UpdateView) -> Option<(&'static str, Command)> {
    match &u.phase {
        UpdatePhase::Available => Some(("Update", Command::UpdateInstall)),
        UpdatePhase::Ready => Some(("Restart now", Command::UpdateInstall)),
        UpdatePhase::Failed(_) if !u.version.is_empty() => Some(("Try again", Command::UpdateInstall)),
        UpdatePhase::Idle | UpdatePhase::UpToDate | UpdatePhase::Failed(_) => Some(("Check now", Command::UpdateCheck)),
        UpdatePhase::Checking | UpdatePhase::Downloading(_) | UpdatePhase::Installing | UpdatePhase::Off => None,
    }
}

fn status(u: &UpdateView) -> String {
    match &u.phase {
        UpdatePhase::Idle => String::new(),
        UpdatePhase::Off => "Updates are off in this build".into(),
        UpdatePhase::Checking => "Checking\u{2026}".into(),
        UpdatePhase::UpToDate => "Up to date".into(),
        UpdatePhase::Available => match size_text(u.size).as_str() {
            "" => "Update available".to_string(),
            s => format!("Update available  \u{00B7}  {}", s),
        },
        UpdatePhase::Downloading(f) => format!("Downloading {}%", (f.clamp(0.0, 1.0) * 100.0).round()),
        UpdatePhase::Ready if u.other_open => "Ready, close the other player window first".into(),
        UpdatePhase::Ready => "Ready, installs when you close the player".into(),
        UpdatePhase::Installing => "Installing\u{2026}".into(),
        UpdatePhase::Failed(m) => m.clone(),
    }
}

/// Tooltip of the button beside the pin.
pub(super) fn button_tip(u: &UpdateView) -> String {
    match &u.phase {
        UpdatePhase::Available => format!("Update to {}", u.version),
        UpdatePhase::Ready => "Update ready".into(),
        UpdatePhase::Failed(_) => "Update failed".into(),
        _ => status(u),
    }
}

impl S {
    /// Filled (accent) or quiet text button with hover and press.
    fn upd_button(&mut self, p: &mut P, c: &Clock, id: Id, r: R, label: &str, main: bool) {
        let pal = p.pal;
        let (hv, pr) = self.hp(id, c);
        p.push_scale(1.0 - 0.05 * pr, r.cx(), r.cy());
        let (bg, fg) = if main {
            (pal.accent.mix(pal.t1, 0.1 * hv), pal.on_accent)
        } else {
            (pal.t1.with_a(0.05 + 0.06 * hv), pal.t2.mix(pal.t1, hv))
        };
        p.fill_rr(r.x, r.y, r.w, r.h, 10.0, bg);
        p.text_c(label, r.cx(), r.cy(), 13.0, W_SEMI, fg, r.w);
        p.pop();
    }

    /// Thin bar that glides to `f`; a moving piece while the end is not known.
    fn upd_progress(&mut self, p: &mut P, c: &Clock, key: u8, x: f32, y: f32, w: f32, f: Option<f32>) {
        let pal = p.pal;
        p.fill_rr(x, y, w, 4.0, 2.0, pal.t1.with_a(0.10));
        let t = tw(&mut self.sel, Id::UpdAnim(key), 0.0);
        match f {
            Some(f) => {
                if f < t.target() {
                    t.snap(f);
                }
                t.out(f.clamp(0.0, 1.0), c.now, 0.25);
                let v = t.get(c);
                p.fill_rr(x, y, (w * v).max(4.0), 4.0, 2.0, pal.accent);
            }
            None => {
                c.keep();
                let k = ((c.now % 1.2) / 1.2) as f32;
                let a = (x - w * 0.3 + w * 1.3 * k).max(x);
                let b = (x + w * 1.3 * k).min(x + w);
                if b - a > 4.0 {
                    p.fill_rr(a, y, b - a, 4.0, 2.0, pal.accent);
                }
            }
        }
    }

    /// The card never opens by itself; it goes when the offer is gone.
    pub(super) fn sync_update(&mut self, data: &UiData, now: f64) {
        self.upd_open &= offered(data.update);
        if self.upd_open != (self.upd_tw.target() > 0.5) {
            let (to, d) = if self.upd_open { (1.0, 0.22) } else { (0.0, 0.16) };
            self.upd_tw.out(to, now, d);
        }
    }

    /// The card hangs under the window buttons, where its button is.
    pub(super) fn draw_update_card(&mut self, p: &mut P, data: &UiData, c: &Clock) {
        let a = self.upd_tw.get(c);
        if a <= 0.01 {
            return;
        }
        let pal = p.pal;
        if offered(data.update) {
            self.upd_seen = data.update.clone();
        }
        let u = self.upd_seen.clone();
        let notes = &u.notes[..u.notes.len().min(MAX_NOTES)];
        let cw = CARD_W.min(p.w - 24.0);
        let nh = if notes.is_empty() { 0.0 } else { notes.len() as f32 * 21.0 + 10.0 };
        let chh = 66.0 + nh + 46.0;
        let (x, y) = (self.w - 12.0 - cw, TAB_H + 8.0);
        p.push_alpha(a);
        p.push_move(0.0, -10.0 * (1.0 - a));
        p.push_scale(0.96 + 0.04 * a, (x + cw - 100.0).max(x), y);
        p.glass_panel(x, y, cw, chh, 18.0, 1.3);
        p.fill_circle(x + 34.0, y + 34.0, 18.0, pal.accent.with_a(0.14));
        p.icon(ic::DOWNLOAD, x + 34.0, y + 34.0, 16.0, pal.accent);
        let iw = cw - 62.0 - 16.0;
        p.text("Update available", x + 62.0, y + 15.0, 13.5, W_SEMI, pal.t1, iw);
        let sub = match size_text(u.size) {
            s if s.is_empty() => format!("Version {}", u.version),
            s => format!("Version {}  \u{00B7}  {} to download", u.version, s),
        };
        p.text(&sub, x + 62.0, y + 36.0, 11.5, W_REG, pal.t3, iw);
        let mut yy = y + 70.0;
        for n in notes {
            p.fill_circle(x + 34.0, yy + 8.5, 2.0, pal.t3);
            p.text(n, x + 62.0, yy, 12.5, W_REG, pal.t2, iw);
            yy += 21.0;
        }
        let by = y + chh - 46.0;
        let live = self.upd_open;
        if live {
            self.hit(R::new(x, y, cw, chh), Id::CardBg, false);
        }
        // Buttons and progress cross-fade.
        let act = main_action(&u);
        let t = tw(&mut self.sel, Id::UpdAnim(0), if act.is_some() { 0.0 } else { 1.0 });
        t.out(if act.is_some() { 0.0 } else { 1.0 }, c.now, 0.2);
        let work = t.get(c);
        if work > 0.01 {
            p.push_alpha(work);
            p.text(&status(&u), x + 18.0, by, 12.0, W_REG, pal.t2, cw - 36.0);
            let f = if let UpdatePhase::Downloading(f) = u.phase { Some(f) } else { None };
            self.upd_progress(p, c, 1, x + 18.0, by + 21.0, cw - 36.0, f);
            p.pop_alpha();
        }
        if let Some((label, _)) = act {
            p.push_alpha(1.0 - work);
            let mw = p.measure(label, 13.0, W_SEMI) + 28.0;
            let lw = p.measure("Later", 13.0, W_SEMI) + 28.0;
            let later = R::new(x + cw - 14.0 - lw, by, lw, 32.0);
            let go = R::new(later.x - 8.0 - mw, by, mw, 32.0);
            if let UpdatePhase::Failed(m) = &u.phase {
                p.text_v(m, x + 18.0, go.cy(), 12.0, W_REG, pal.danger, go.x - x - 26.0);
            }
            self.upd_button(p, c, Id::UpdGo, go, label, true);
            self.upd_button(p, c, Id::UpdLater, later, "Later", false);
            p.pop_alpha();
            if live {
                self.hit(go, Id::UpdGo, true);
                self.hit(later, Id::UpdLater, true);
            }
        }
        p.pop();
        p.pop();
        p.pop_alpha();
    }

    /// "Version 0.2.0" with the state and one button. Returns the button place for hit testing.
    pub(super) fn draw_update_row(&mut self, p: &mut P, data: &UiData, c: &Clock, r: R) -> Option<R> {
        let pal = p.pal;
        let u = data.update;
        let st = status(u);
        let two = tw(&mut self.sel, Id::UpdAnim(2), if st.is_empty() { 0.0 } else { 1.0 });
        two.out(if st.is_empty() { 0.0 } else { 1.0 }, c.now, 0.2);
        let k = two.get(c);
        let act = main_action(u);
        let bw = act.as_ref().map(|a| p.measure(a.0, 13.0, W_SEMI) + 28.0).unwrap_or(0.0);
        let tw_ = r.w - 16.0 - bw - 10.0;
        p.text_v(&format!("Version {}", env!("CARGO_PKG_VERSION")), r.x + 8.0, r.cy() - 9.0 * k, 13.5, W_REG, pal.t1, tw_);
        if k > 0.01 {
            let col = match &u.phase {
                UpdatePhase::Failed(_) => pal.danger,
                UpdatePhase::Available | UpdatePhase::Ready => pal.accent,
                _ => pal.t3,
            };
            p.push_alpha(k);
            p.text_v(&st, r.x + 8.0, r.cy() + 10.0, 12.0, W_REG, col, tw_);
            p.pop_alpha();
        }
        match &u.phase {
            UpdatePhase::Downloading(f) => self.upd_progress(p, c, 3, r.r() - 8.0 - 120.0, r.cy() - 2.0, 120.0, Some(*f)),
            UpdatePhase::Checking | UpdatePhase::Installing => self.upd_progress(p, c, 3, r.r() - 8.0 - 120.0, r.cy() - 2.0, 120.0, None),
            _ => {}
        }
        let (label, _) = act?;
        let b = R::new(r.r() - 8.0 - bw, r.cy() - 16.0, bw, 32.0);
        self.upd_button(p, c, Id::UpdRow, b, label, matches!(u.phase, UpdatePhase::Available | UpdatePhase::Ready));
        Some(b)
    }

    /// A round button, as tall as the pin. It springs in while the plate grows, shows the download as a ring and opens the card.
    pub(super) fn draw_update_button(&mut self, p: &mut P, data: &UiData, c: &Clock, r: R, live: bool) {
        let u = data.update;
        let on = offered(u);
        let t = tw(&mut self.sel, Id::UpdAnim(4), 0.0);
        if on != (t.target() > 0.5) {
            t.to(if on { 1.0 } else { 0.0 }, c.now, if on { 0.35 } else { 0.18 }, if on { Ease::Spring } else { Ease::Out });
        }
        let k = t.get(c);
        if k <= 0.01 {
            return;
        }
        let pal = p.pal;
        let (hv, pr) = self.hp(Id::UpdBtn, c);
        let ot = tw(&mut self.sel, Id::UpdBtn, 0.0);
        ot.out(if self.upd_open { 1.0 } else { 0.0 }, c.now, 0.2);
        let o = ot.get(c);
        let busy = matches!(u.phase, UpdatePhase::Downloading(_) | UpdatePhase::Installing);
        let bt = tw(&mut self.sel, Id::UpdAnim(5), 0.0);
        bt.out(if busy { 1.0 } else { 0.0 }, c.now, 0.2);
        let b = bt.get(c);
        let (cx, cy) = (r.cx(), r.cy());
        p.push_alpha(k.min(1.0));
        p.push_scale((0.5 + 0.5 * k) * (1.0 - 0.1 * pr), cx, cy);
        let col = if matches!(u.phase, UpdatePhase::Failed(_)) { pal.danger } else { pal.accent };
        p.fill_circle(cx, cy, 14.0, col.with_a(0.14 + (0.10 * hv).max(0.12 * o) + 0.06 * pr));
        p.icon(ic::DOWNLOAD, cx, cy, 13.0 - 1.5 * b, col);
        if b > 0.01 {
            let f = match u.phase {
                UpdatePhase::Downloading(f) => f,
                _ => 1.0,
            };
            let ft = tw(&mut self.sel, Id::UpdAnim(6), f);
            if f < ft.target() {
                ft.snap(f);
            }
            ft.out(f, c.now, 0.25);
            let f = ft.get(c);
            p.push_alpha(b);
            p.stroke_circle(cx, cy, 13.0, pal.t1.with_a(0.14), 2.0);
            p.arc(cx, cy, 13.0, 0.0, 360.0 * f, pal.accent, 2.0);
            p.pop_alpha();
        }
        p.pop();
        p.pop_alpha();
        if live && on {
            self.hit(r, Id::UpdBtn, true);
        }
    }

    pub(super) fn activate_update(&mut self, id: Id, data: &UiData, now: f64, out: &mut Vec<Command>) -> bool {
        match id {
            Id::UpdBtn => {
                let open = !self.upd_open;
                self.close_popup(now);
                self.close_sheet(now);
                self.tip_vis.out(0.0, now, 0.1);
                self.upd_open = open;
            }
            Id::UpdGo | Id::UpdRow => out.extend(main_action(data.update).map(|a| a.1)),
            Id::UpdLater => self.close_popup(now),
            _ => return false,
        }
        true
    }
}
