//! Tiny tween / spring helpers. Every value that moves on screen is a `Tween` (or a `Follow`).
//! Reading a running tween through the paint `Clock` marks the frame as animating, so the host
//! keeps repainting exactly as long as something moves and stops (zero cost) when all settle.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};

static REDUCED: AtomicBool = AtomicBool::new(false);

/// Windows "Animation effects" off: every motion becomes a short cross-fade.
pub fn set_reduced(v: bool) {
    REDUCED.store(v, Ordering::Relaxed);
}

pub fn reduced() -> bool {
    REDUCED.load(Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ease {
    /// cubic-bezier(.2,.8,.2,1): fast start, soft stop (the lesson player's curve).
    Out,
    InOut,
    Linear,
    /// Light spring for pops (about 6% overshoot).
    Spring,
}

fn bezier(p1: f32, p2: f32, t: f32) -> f32 {
    let u = 1.0 - t;
    3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t
}

fn bezier_d(p1: f32, p2: f32, t: f32) -> f32 {
    let u = 1.0 - t;
    3.0 * u * u * p1 + 6.0 * u * t * (p2 - p1) + 3.0 * t * t * (1.0 - p2)
}

pub fn ease(e: Ease, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    match e {
        Ease::Linear => t,
        Ease::InOut => t * t * (3.0 - 2.0 * t),
        Ease::Out => {
            // Solve x(s) = t for the curve (.2,.8,.2,1), then return y(s).
            let (x1, y1, x2, y2) = (0.2, 0.8, 0.2, 1.0);
            let mut s = t;
            for _ in 0..6 {
                let x = bezier(x1, x2, s) - t;
                let d = bezier_d(x1, x2, s);
                if x.abs() < 1e-4 || d.abs() < 1e-5 {
                    break;
                }
                s = (s - x / d).clamp(0.0, 1.0);
            }
            bezier(y1, y2, s)
        }
        Ease::Spring => {
            if t >= 1.0 {
                1.0
            } else {
                1.0 - (-7.0 * t).exp() * (8.0 * t).cos()
            }
        }
    }
}

/// Per-paint clock: collects "still animating" and the earliest wake-up time.
pub struct Clock {
    pub now: f64,
    active: Cell<bool>,
    wake: Cell<f64>,
    tick: Cell<bool>,
}

impl Clock {
    pub fn new(now: f64) -> Self {
        Self {
            now,
            active: Cell::new(false),
            wake: Cell::new(f64::INFINITY),
            tick: Cell::new(false),
        }
    }
    /// Something moves this frame: paint again on the next vsync.
    pub fn keep(&self) {
        self.active.set(true);
    }
    /// Ask for a one-shot wake-up at `t` (ignored if in the past).
    pub fn wake_at(&self, t: f64) {
        if t > self.now && t < self.wake.get() {
            self.wake.set(t);
        }
    }
    /// Like `keep`, and the next step needs an event of its own (commands leave the UI only with events).
    pub fn tick(&self) {
        self.tick.set(true);
        self.keep();
    }
    pub fn ticking(&self) -> bool {
        self.tick.get()
    }
    pub fn animating(&self) -> bool {
        self.active.get()
    }
    pub fn wake(&self) -> Option<f64> {
        let w = self.wake.get();
        if w.is_finite() {
            Some(w)
        } else {
            None
        }
    }
    /// Seconds since `t0`, marking the frame active while `t < dur`.
    pub fn since(&self, t0: f64, dur: f32) -> f32 {
        let t = (self.now - t0) as f32;
        if t < dur {
            self.keep();
        }
        t
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Tween {
    from: f32,
    to: f32,
    t0: f64,
    dur: f32,
    ease: Ease,
}

impl Default for Tween {
    fn default() -> Self {
        Self::new(0.0)
    }
}

impl Tween {
    pub const fn new(v: f32) -> Self {
        Self {
            from: v,
            to: v,
            t0: 0.0,
            dur: 0.0,
            ease: Ease::Out,
        }
    }

    /// Move to `target` over `dur` seconds (restarts from the current value).
    pub fn to(&mut self, target: f32, now: f64, dur: f32, ease: Ease) {
        if (target - self.to).abs() < 1e-5 {
            return;
        }
        let dur = if reduced() { dur.min(0.15) } else { dur };
        self.from = self.at(now);
        self.to = target;
        self.t0 = now;
        self.dur = dur;
        self.ease = if reduced() && ease == Ease::Spring { Ease::Out } else { ease };
    }

    pub fn out(&mut self, target: f32, now: f64, dur: f32) {
        self.to(target, now, dur, Ease::Out);
    }

    pub fn snap(&mut self, v: f32) {
        self.from = v;
        self.to = v;
        self.dur = 0.0;
    }

    pub fn at(&self, now: f64) -> f32 {
        if self.dur <= 0.0 {
            return self.to;
        }
        let t = ((now - self.t0) as f32 / self.dur).clamp(0.0, 1.0);
        if t >= 1.0 {
            return self.to;
        }
        self.from + (self.to - self.from) * ease(self.ease, t)
    }

    pub fn running(&self, now: f64) -> bool {
        self.dur > 0.0 && ((now - self.t0) as f32) < self.dur
    }

    /// Value for this frame; keeps the frame loop alive while running.
    pub fn get(&self, c: &Clock) -> f32 {
        if self.running(c.now) {
            c.keep();
        }
        self.at(c.now)
    }

    pub fn target(&self) -> f32 {
        self.to
    }
}

/// Smooth pointer follower (exponential), e.g. the seek tooltip.
#[derive(Clone, Copy, Debug, Default)]
pub struct Follow {
    v: f32,
    t: f64,
    init: bool,
}

impl Follow {
    pub fn get(&mut self, target: f32, c: &Clock, rate: f32) -> f32 {
        if !self.init || reduced() {
            self.v = target;
            self.t = c.now;
            self.init = true;
            return target;
        }
        let dt = ((c.now - self.t) as f32).clamp(0.0, 0.1);
        self.t = c.now;
        let k = 1.0 - (-dt * rate).exp();
        self.v += (target - self.v) * k;
        if (target - self.v).abs() > 0.25 {
            c.keep();
        } else {
            self.v = target;
        }
        self.v
    }
    pub fn reset(&mut self) {
        self.init = false;
    }
}

/// 0..1 fade for a timed item shown at `t0` for `hold` seconds, with `fin`/`fout` fades.
pub fn timed(c: &Clock, t0: f64, fin: f32, hold: f32, fout: f32) -> f32 {
    let t = (c.now - t0) as f32;
    let total = fin + hold + fout;
    if t < 0.0 || t >= total {
        return 0.0;
    }
    if t < fin {
        c.keep();
        ease(Ease::Out, t / fin)
    } else if t < fin + hold {
        // Holding still: no frames, just wake up when the fade-out starts.
        c.wake_at(t0 + (fin + hold) as f64);
        1.0
    } else {
        c.keep();
        1.0 - ease(Ease::InOut, (t - fin - hold) / fout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eases_hit_their_ends() {
        for e in [Ease::Out, Ease::InOut, Ease::Linear, Ease::Spring] {
            assert!(ease(e, 0.0).abs() < 1e-3, "{:?}", e);
            assert!((ease(e, 1.0) - 1.0).abs() < 1e-3, "{:?}", e);
        }
        assert!(ease(Ease::Out, 0.5) > 0.7);
    }

    #[test]
    fn tween_settles_and_stops_animating() {
        let mut t = Tween::new(0.0);
        t.out(1.0, 10.0, 0.2);
        let c = Clock::new(10.1);
        let v = t.get(&c);
        assert!(v > 0.0 && v < 1.0);
        assert!(c.animating());
        let c2 = Clock::new(10.5);
        assert_eq!(t.get(&c2), 1.0);
        assert!(!c2.animating());
    }
}
