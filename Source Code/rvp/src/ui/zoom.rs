//! Size of the picture with the wheel, a pinch, or the wheel over the picture board: it glides without steps and rests
//! for a moment on the sizes that matter.

use super::anim::Clock;
use super::*;

/// One notch of a wheel (as a logarithm, so that in and out are the same way).
const NOTCH: f64 = 0.05;
/// A pinch works a little finer than the fingers move.
const PINCH: f64 = 0.6;
/// How far the fingers go on before the picture leaves a resting place.
const HOLD: f64 = 0.03;
const HOLD_STRONG: f64 = 0.06;
const ROUND: [f64; 7] = [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0];

/// A picture size on its way.
pub struct Glide {
    axis: u8,
    want: f64,
    sent: f64,
    /// What was pushed against the resting place so far.
    push: f64,
    /// Seconds to come about two thirds closer.
    soft: f64,
    at: f64,
    serial: u64,
    moving: bool,
}

/// Sizes to rest on and how strongly: 100 %, the sizes where an edge of the film meets the window, and round numbers.
/// `share` is the film at 100 % as a share of the window in the directions that change.
fn stops(share: &[f64]) -> Vec<(f64, f64)> {
    let mut v = vec![(1.0, HOLD_STRONG)];
    let far = |v: &[(f64, f64)], s: f64| v.iter().all(|(t, _)| (s / t).ln().abs() > 0.04);
    for s in share.iter().filter(|s| **s > 0.0).map(|s| 1.0 / s) {
        if (0.5..=2.0).contains(&s) && far(&v, s) {
            v.push((s, HOLD_STRONG));
        }
    }
    for s in ROUND {
        if far(&v, s) {
            v.push((s, HOLD));
        }
    }
    v
}

/// The size after a move by `d`. It does not pass a resting place in one go; on one, it takes `push` to get away.
/// `firm` (a notch of a wheel) always gets away.
fn moved(from: f64, d: f64, push: &mut f64, stops: &[(f64, f64)], firm: bool) -> f64 {
    let near = |v: f64| stops.iter().find(|(s, _)| (v / s).ln().abs() < 1e-4);
    let mut d = d;
    if let (Some((_, hold)), false) = (near(from), firm) {
        if *push * d < 0.0 {
            *push = 0.0;
        }
        *push += d;
        if push.abs() < *hold {
            return from;
        }
        // Clearly off the place, or it would hold once more.
        d = push.signum() * (push.abs() - hold).max(5e-4);
    }
    *push = 0.0;
    let to = (from * d.exp()).clamp(0.5, 2.0);
    let (lo, hi) = (from.min(to), from.max(to));
    let passed = |s: f64| (s / from).ln().abs() > 1e-4 && s >= lo - 1e-9 && s <= hi + 1e-9;
    let first = stops.iter().map(|s| s.0).filter(|s| passed(*s)).min_by(|a, b| (a - from).abs().total_cmp(&(b - from).abs()));
    first.unwrap_or(to)
}

impl S {
    /// Wheel with Ctrl, or a pinch that is only known as notches.
    pub(super) fn zoom_wheel(&mut self, axis: u8, delta: f32, st: &PlayerState, data: &UiData, now: f64) {
        self.zoom_by(axis, delta as f64 * NOTCH, delta.abs() >= 0.9, 0.07, st, data, now);
    }

    pub(super) fn zoom_pinch(&mut self, ratio: f32, st: &PlayerState, data: &UiData, now: f64) {
        if st.has_media() && !st.music && !self.sheet_open && ratio > 0.0 {
            self.zoom_by(0, (ratio as f64).ln() * PINCH, false, 0.03, st, data, now);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn zoom_by(&mut self, axis: u8, d: f64, firm: bool, soft: f64, st: &PlayerState, data: &UiData, now: f64) {
        let (sx, sy) = self.fit_spec(st, data).share();
        let (z, w, h) = (st.video_zoom, st.video_scale_x, st.video_scale_y);
        let share = [sx as f64 * w * if axis == 0 { 1.0 } else { z }, sy as f64 * h * if axis == 0 { 1.0 } else { z }];
        // Width alone meets only the sides, height alone only the top.
        let stops = match axis {
            0 => stops(&share),
            1 => stops(&[sx as f64 * z]),
            _ => stops(&[sy as f64 * z]),
        };
        let cur = self.fit_val(axis, st);
        let same = self.zoom.as_ref().is_some_and(|g| g.axis == axis && g.serial == data.open_serial && (g.sent - cur).abs() < 1e-3);
        if !same {
            self.zoom = Some(Glide { axis, want: cur, sent: cur, push: 0.0, soft, at: now, serial: data.open_serial, moving: false });
        }
        let Some(g) = self.zoom.as_mut() else { return };
        if !g.moving {
            (g.at, g.moving) = (now, true);
        }
        g.want = clamp_video_scale(moved(g.want, d, &mut g.push, &stops, firm));
        g.soft = soft;
        if axis == 0 && self.pop.is_none() {
            self.zoom_pill(cur, now);
        }
    }

    /// One step of the way, once per frame.
    pub(super) fn zoom_tick(&mut self, st: &PlayerState, data: &UiData, now: f64, out: &mut Vec<Command>) {
        let Some(g) = self.zoom.as_mut().filter(|g| g.moving && now > g.at) else { return };
        let axis = g.axis;
        // Another hand changed the picture, or another film is open.
        let cur = [st.video_zoom, st.video_scale_x, st.video_scale_y][axis.min(2) as usize];
        if g.serial != data.open_serial || (cur - g.sent).abs() > 1e-3 || st.music {
            self.zoom = None;
            return;
        }
        let dt = (now - g.at).min(0.05);
        g.at = now;
        let left = (g.want / g.sent).ln();
        g.sent = if left.abs() < 8e-4 || anim::reduced() { g.want } else { clamp_video_scale(g.sent * (left * (1.0 - (-dt / g.soft).exp())).exp()) };
        // A step smaller than the last digit would never arrive.
        if g.sent == cur {
            g.sent = g.want;
        }
        g.moving = g.sent != g.want;
        let v = g.sent;
        self.set_fit_axis(axis, v, st, out);
        if axis == 0 && self.pop.is_none() {
            self.zoom_pill(v, now);
        }
    }

    pub(super) fn zoom_wake(&self, c: &Clock) {
        if self.zoom.as_ref().is_some_and(|g| g.moving) {
            c.tick();
        }
    }

    /// The number runs in place, without a fade for each percent.
    fn zoom_pill(&mut self, v: f64, now: f64) {
        self.show_pill(&format!("Zoom {}%", (v * 100.0).round() as i32), None, None, false, now);
        if let Some(p) = self.pill.as_mut().filter(|p| p.prev.starts_with("Zoom")) {
            p.prev.clear();
            p.changed_at = -10.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_moves_in_any_small_step_and_rests_on_what_matters() {
        let st = stops(&[1.0, 0.74]);
        // 135 % is where the black bars are gone.
        assert!(st.iter().any(|s| (s.0 - 1.0 / 0.74).abs() < 1e-9 && s.1 == HOLD_STRONG));
        let mut push = 0.0;
        let mut v = 1.1;
        for _ in 0..10 {
            v = moved(v, 0.003, &mut push, &st, false);
        }
        assert!((v - 1.1 * 0.03f64.exp()).abs() < 1e-9, "no steps: {v}");
        // Down to 100 %: it stops there, although the move goes further.
        v = moved(v, -0.4, &mut push, &st, false);
        assert_eq!(v, 1.0);
        for _ in 0..5 {
            v = moved(v, -0.01, &mut push, &st, false);
            assert_eq!(v, 1.0);
        }
        // Back and forth does not add up, going on gets away without a jump.
        v = moved(v, 0.01, &mut push, &st, false);
        assert_eq!((v, push), (1.0, 0.01));
        for _ in 0..6 {
            v = moved(v, 0.01, &mut push, &st, false);
        }
        assert!(v > 1.005 && v < 1.02, "{v}");
        // A notch of a wheel always gets away, and the ends are ends.
        push = 0.0;
        assert!(moved(1.0, 0.05, &mut push, &st, true) > 1.04);
        assert_eq!(moved(1.9, 0.5, &mut push, &st, true), 2.0);
        assert_eq!(moved(2.0, 0.05, &mut push, &st, true), 2.0);
        assert_eq!(moved(0.52, -0.5, &mut push, &st, true), 0.5);
    }

    #[test]
    fn an_edge_wins_over_a_round_number_beside_it() {
        let st = stops(&[1.0, 1.0 / 1.26]);
        assert!(!st.iter().any(|s| s.0 == 1.25));
        assert!(st.iter().any(|s| (s.0 - 1.26).abs() < 1e-9));
    }
}
