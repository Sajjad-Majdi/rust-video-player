//! Speed: the button in the bar opens to a slider under the pointer, like the volume does. 1x is in the middle.

use super::anim::Clock;
use super::gfx::{P, W_REG, W_SEMI};
use super::*;

/// Room for the slider beside the number.
pub const SLIDER_W: f32 = 116.0;

const SLOWEST: f64 = 0.5;
const FASTEST: f64 = 2.0;

/// Place of a speed on the track, 0..=1. Half and double speed are the same way from 1x.
pub(super) fn place(v: f64) -> f32 {
    ((v.max(0.01).log2() + 1.0) * 0.5).clamp(0.0, 1.0) as f32
}

/// Speed at a place of the track: steps of 0.1, with a soft stop at 1x.
fn speed_at(f: f32) -> f64 {
    let f = f.clamp(0.0, 1.0);
    if (f - 0.5).abs() <= 0.045 {
        return 1.0;
    }
    tenth((f as f64 * 2.0 - 1.0).exp2())
}

fn tenth(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

impl S {
    /// Back to 1x, and from 1x to the speed before that.
    pub(super) fn speed_click(&mut self, st: &PlayerState, out: &mut Vec<Command>) {
        if (st.speed - 1.0).abs() > 0.001 {
            self.speed_back = st.speed;
            out.push(Command::SetSpeed { speed: 1.0 });
        } else if self.speed_back != 1.0 {
            out.push(Command::SetSpeed { speed: self.speed_back });
        }
    }

    pub(super) fn speed_from_x(&mut self, x: f32, st: &PlayerState, out: &mut Vec<Command>) {
        let Some((x0, x1)) = self.speed_geom.filter(|g| g.1 > g.0) else { return };
        let v = speed_at((x - x0) / (x1 - x0));
        self.speed_disp.snap(place(v));
        if (v - st.speed).abs() > 0.001 {
            out.push(Command::SetSpeed { speed: v });
        }
    }

    /// Wheel over the slider in a popup.
    pub(super) fn speed_wheel(&mut self, delta: f32, st: &PlayerState, out: &mut Vec<Command>) {
        self.wheel_acc += delta;
        let steps = self.wheel_acc.trunc();
        self.wheel_acc -= steps;
        self.step_speed(SPEED_STEP * steps as f64, st, out);
    }

    pub(super) fn step_speed(&mut self, by: f64, st: &PlayerState, out: &mut Vec<Command>) {
        let v = tenth((st.speed + by).clamp(SLOWEST.min(st.speed), FASTEST.max(st.speed)));
        if (v - st.speed).abs() > 0.001 {
            out.push(Command::SetSpeed { speed: v });
        }
    }

    pub(super) fn hover_speed(&mut self, id: Id, now: f64) {
        let on = matches!(id, Id::SpeedBtn | Id::SpeedSlider);
        if on != self.speed_hover {
            self.speed_hover = on;
            if !on {
                self.speed_left_at = now;
            }
        }
        self.speed_knob.out(if matches!(id, Id::SpeedSlider | Id::SpeedRow) || self.speed_drag { 1.0 } else { 0.0 }, now, 0.15);
    }

    /// Width of the slider in the bar now. It closes a moment after the pointer left.
    pub(super) fn speed_width(&mut self, c: &Clock) -> f32 {
        let left = self.speed_left_at + 0.4;
        let in_bar = self.speed_drag && self.pop.is_none();
        let open = self.speed_hover || in_bar || c.now < left;
        if open && !self.speed_hover && !in_bar {
            c.wake_at(left);
        }
        self.speed_open.out(if open { 1.0 } else { 0.0 }, c.now, 0.25);
        SLIDER_W * self.speed_open.get(c)
    }

    /// Track from `x0` to `x1`; filled from 1x to the thumb.
    pub(super) fn draw_speed_track(&mut self, p: &mut P, c: &Clock, x0: f32, x1: f32, cy: f32) {
        let pal = p.pal;
        let at = |f: f32| x0 + (x1 - x0) * f;
        let (x, mid) = (at(self.speed_disp.get(c)), at(0.5));
        p.fill_rr(x0, cy - 2.0, x1 - x0, 4.0, 2.0, pal.t1.with_a(0.16));
        p.fill_rr(x.min(mid), cy - 2.0, (x - mid).abs(), 4.0, 2.0, pal.accent);
        p.fill_rect(mid - 0.5, cy - 5.0, 1.0, 10.0, pal.t1.with_a(0.25));
        let k = 1.0 + 0.3 * self.speed_knob.get(c);
        p.fill_circle(x, cy, 6.0 * k + 1.0, pal.t1.with_a(0.12));
        p.fill_circle(x, cy, 6.0 * k, pal.t1);
    }

    /// The same slider as a row of More, where the bar has no room for the button.
    pub(super) fn draw_speed_row(&mut self, p: &mut P, c: &Clock, r: &super::panels::RowSpec, rr: R, live: bool, rows_out: &mut Vec<(Id, R)>) {
        let pal = p.pal;
        let cy = rr.cy();
        p.text_v(&r.label, rr.x + 10.0, cy, 13.5, W_REG, pal.t1, 60.0);
        p.text_r(&r.detail, rr.r() - 10.0, cy, 12.5, W_SEMI, pal.t2, 44.0);
        let (x0, x1) = (rr.x + 72.0, rr.r() - 62.0);
        self.draw_speed_track(p, c, x0, x1, cy);
        if live {
            self.speed_geom = Some((x0, x1));
            rows_out.push((Id::SpeedRow, R::new(x0 - 12.0, rr.y + 2.0, x1 - x0 + 24.0, rr.h - 4.0)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_slider_has_1x_in_the_middle_and_steps_of_a_tenth() {
        assert_eq!((place(0.5), place(1.0), place(2.0), place(4.0)), (0.0, 0.5, 1.0, 1.0));
        assert_eq!((speed_at(-1.0), speed_at(0.46), speed_at(0.54), speed_at(3.0)), (0.5, 1.0, 1.0, 2.0));
        let mut seen: Vec<f64> = (0..=960).map(|i| speed_at(i as f32 / 960.0)).collect();
        seen.dedup();
        assert_eq!(seen, (5..=20).map(|v| v as f64 / 10.0).collect::<Vec<_>>());
    }
}
