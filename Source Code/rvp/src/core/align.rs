//! Matches subtitle times to the speech in the audio: one offset, a frame rate change, and offset changes in the
//! middle of the film (cut or added scenes). Own code, no dependency.

use std::f32::consts::PI;
use std::sync::atomic::{AtomicBool, Ordering};

use super::subfile::Cue;

/// One bin of the speech track.
pub const BIN_S: f64 = 0.02;

// ---------------------------------------------------------------- speech detection

/// Speech score per 20 ms bin from mono 16-bit audio. Streams: keeps only one f32 per bin.
pub struct Vad {
    bin_len: usize,
    n: usize,
    sum: f32,
    hp: (f32, f32),
    lp: f32,
    a_hp: f32,
    a_lp: f32,
    db: Vec<f32>,
}

impl Vad {
    pub fn new(rate: u32) -> Self {
        let dt = 1.0 / rate as f32;
        let rc = |f: f32| 1.0 / (2.0 * PI * f);
        Self {
            bin_len: (rate as f64 * BIN_S) as usize,
            n: 0,
            sum: 0.0,
            hp: (0.0, 0.0),
            lp: 0.0,
            a_hp: rc(250.0) / (rc(250.0) + dt),
            a_lp: dt / (rc(3000.0) + dt),
            db: Vec::new(),
        }
    }

    pub fn push(&mut self, pcm: &[i16]) {
        for &s in pcm {
            let x = s as f32 / 32768.0;
            let h = self.a_hp * (self.hp.1 + x - self.hp.0);
            self.hp = (x, h);
            self.lp += self.a_lp * (h - self.lp);
            self.sum += self.lp * self.lp;
            self.n += 1;
            if self.n == self.bin_len {
                self.db.push(10.0 * (self.sum / self.n as f32 + 1e-9).log10());
                self.n = 0;
                self.sum = 0.0;
            }
        }
    }

    pub fn bins(&self) -> usize {
        self.db.len()
    }

    /// 0..1 per bin: how much the voice band swings in the rhythm of syllables (3 to 8 a second) while it is over the
    /// local background. Music and noise can be as loud as speech, but they do not swing like it.
    pub fn finish(self) -> Vec<f32> {
        let n = self.db.len();
        let win = (5.0 / BIN_S) as usize;
        let mut smooth = self.db.clone();
        for i in 1..n {
            smooth[i] = smooth[i - 1] * 0.8 + self.db[i] * 0.2;
        }
        let mins: Vec<f32> = smooth.chunks(win).map(|c| c.iter().copied().fold(f32::MAX, f32::min)).collect();
        let (fast, slow) = (mean(&self.db, 2), mean(&self.db, 7));
        let swing: Vec<f32> = fast.iter().zip(&slow).map(|(a, b)| (a - b).abs()).collect();
        mean(&swing, 12)
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let k = i / win;
                let floor = mins[k.saturating_sub(1)..(k + 2).min(mins.len())].iter().copied().fold(f32::MAX, f32::min).max(-65.0);
                if smooth[i] - floor > 6.3 {
                    (s / 3.0).min(1.0)
                } else {
                    0.0
                }
            })
            .collect()
    }
}

/// Mean of every bin and its `h` neighbours on both sides.
fn mean(v: &[f32], h: usize) -> Vec<f32> {
    let mut cum = Vec::with_capacity(v.len() + 1);
    cum.push(0.0f64);
    v.iter().for_each(|x| cum.push(cum[cum.len() - 1] + *x as f64));
    (0..v.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(h), (i + h + 1).min(v.len()));
            ((cum[b] - cum[a]) / (b - a) as f64) as f32
        })
        .collect()
}

/// Speech track of a subtitle that is already in time (used as the reference instead of audio).
pub fn track_from_cues(cues: &[Cue]) -> Vec<f32> {
    let end = cues.iter().fold(0.0f64, |a, c| a.max(c.end));
    let mut v = vec![0.0; (end / BIN_S) as usize + 1];
    for c in cues {
        let (a, b) = ((c.start.max(0.0) / BIN_S) as usize, (c.end.max(0.0) / BIN_S) as usize);
        v[a..b.max(a)].iter_mut().for_each(|x| *x = 1.0);
    }
    v
}

// ---------------------------------------------------------------- matching

#[derive(Debug, Clone)]
pub struct AlignResult {
    /// New (start, end) per cue. A line of a scene that this video does not have gets zero length.
    pub times: Vec<(f64, f64)>,
    pub fps_ratio: f64,
    /// Median applied offset in seconds.
    pub shift: f64,
    /// Offset changes inside the film.
    pub splits: usize,
    /// 0..1; under 0.35 the match is not safe.
    pub confidence: f32,
}

const RATIOS: [f64; 7] = [1.0, 25.0 / 23.976, 23.976 / 25.0, 25.0 / 24.0, 24.0 / 25.0, 24.0 / 23.976, 23.976 / 24.0];
/// Largest offset that is searched, in seconds.
const MAX_SHIFT: f64 = 900.0;
/// Average lines that must fit better before the offset may change inside the film.
const SPLIT_LINES: f32 = 30.0;

pub fn align(cues: &[Cue], speech: &[f32], progress: &dyn Fn(f32), cancel: &AtomicBool) -> Option<AlignResult> {
    if cues.len() < 5 || speech.len() < 500 {
        return None;
    }
    // Sounds and songs do not say where the speech is, unless there is nearly nothing else.
    let talk = cues.iter().filter(|c| c.spoken).count();
    let all = talk < 30 || talk * 4 < cues.len();
    let used = |c: &Cue| all || c.spoken;
    let lines = if all { cues.len() } else { talk };
    let refr = center(speech);
    let max_sub_time = (refr.len() as f64 * BIN_S + MAX_SHIFT).max(60.0);
    // Clamp against corrupt outlier timestamps (e.g. "99:00:00" credit lines) so FFT never blows up RAM/CPU.
    let last = cues
        .iter()
        .filter(|c| c.start.is_finite() && c.end.is_finite() && c.start >= 0.0 && c.start <= max_sub_time)
        .fold(0.0f64, |a, c| a.max(c.end.min(max_sub_time)));
    let need = refr.len() + (last * 1.05 / BIN_S) as usize + 2;
    let size = need.next_power_of_two();
    let fft = Fft::new(size);
    let mut spec: Vec<(f32, f32)> = refr.iter().map(|x| (*x, 0.0)).collect();
    spec.resize(size, (0.0, 0.0));
    fft.run(&mut spec);

    // Frame rate and the single best offset.
    let max_bin = (MAX_SHIFT / BIN_S) as i64;
    let mut best: Option<(f64, f32, i64)> = None; // ratio, peak, offset_bin
    for (ri, &ratio) in RATIOS.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        progress(0.05 + 0.65 * ri as f32 / RATIOS.len() as f32);
        let mut s = vec![(0.0f32, 0.0f32); size];
        for c in cues.iter().filter(|c| used(c) && c.start.is_finite() && c.end.is_finite() && c.start >= 0.0 && c.start <= max_sub_time) {
            let a = (c.start.max(0.0) * ratio / BIN_S) as usize;
            let b = ((c.end.max(0.0) * ratio / BIN_S) as usize).min(a + 500).min(size);
            if a < b {
                s[a..b].iter_mut().for_each(|x| x.0 = 1.0);
            }
        }
        fft.run(&mut s);
        for (x, r) in s.iter_mut().zip(&spec) {
            // conj(subtitle) * reference, conjugated once more so a forward transform inverts it
            let re = x.0 * r.0 + x.1 * r.1;
            let im = x.0 * r.1 - x.1 * r.0;
            *x = (re, -im);
        }
        fft.run(&mut s);
        let at = |o: i64| s[o.rem_euclid(size as i64) as usize].0 / size as f32;
        let (mut top, mut top_o) = (f32::MIN, 0i64);
        for o in -max_bin..=max_bin {
            if o.unsigned_abs() as usize >= size / 2 {
                continue;
            }
            let v = at(o);
            if v > top {
                top = v;
                top_o = o;
            }
        }
        // The film's own speed wins unless another ratio is clearly better (extra guard on the tiny 24/23.976
        // ratios so a single mid-film cut never mimics a 0.1% frame-rate drift).
        let margin = if best.is_some_and(|b| b.0 == 1.0) {
            if (ratio - 1.0).abs() < 0.005 { 1.28 } else { 1.18 }
        } else {
            1.0
        };
        let better = best.map(|b| top > b.1 * margin).unwrap_or(true);
        if better {
            best = Some((ratio, top, top_o));
        }
    }
    let (mut ratio, _, best_bin) = best?;
    // For tiny 0.1% ratios (24/23.976), verify the first and last thirds of spoken cues BOTH fit better
    // under `ratio` than `1.0` at their own best local shifts; a cut fails this check.
    if ratio != 1.0 && (ratio - 1.0).abs() < 0.005 {
        let spoken: Vec<usize> = (0..cues.len()).filter(|&i| used(&cues[i]) && cues[i].start <= max_sub_time).collect();
        if spoken.len() >= 30 {
            let third = spoken.len() / 3;
            let off_s = best_bin as f64 * BIN_S;
            let part_score = |slice: &[usize], r: f64, off: f64| -> f32 {
                slice
                    .iter()
                    .map(|&i| {
                        let a = ((cues[i].start * r + off) / BIN_S).round().clamp(0.0, refr.len() as f64) as usize;
                        let b = ((cues[i].end.min(cues[i].start + 8.0) * r + off) / BIN_S)
                            .round()
                            .clamp(a as f64, refr.len() as f64) as usize;
                        refr[a..b].iter().copied().sum::<f32>()
                    })
                    .sum()
            };
            let s_first = part_score(&spoken[..third], ratio, off_s);
            let s_last = part_score(&spoken[spoken.len() - third..], ratio, off_s);
            if s_first <= 0.0 || s_last <= 0.0 {
                ratio = 1.0;
            }
        }
    }
    progress(0.72);

    let sub: Vec<(f64, f64)> = cues.iter().map(|c| (c.start * ratio, c.end.max(c.start) * ratio)).collect();
    let mut order: Vec<usize> = (0..sub.len()).collect();
    order.sort_by(|a, b| sub[*a].0.total_cmp(&sub[*b].0));
    let cum: Vec<f32> = std::iter::once(0.0)
        .chain(refr.iter().scan(0.0f64, |a, x| {
            *a += *x as f64;
            Some(*a as f32)
        }))
        .collect();
    let sum = |a: f64, b: f64| {
        let i = |t: f64| ((t / BIN_S).round().max(0.0) as usize).min(refr.len());
        cum[i(b)] - cum[i(a)]
    };
    // Fit of one line at an offset: speech inside it, minus speech in the 0.3 s before it starts.
    let gain = |i: usize, off: f64| {
        if !used(&cues[i]) {
            return 0.0;
        }
        let (a, b) = (sub[i].0 + off, sub[i].1.min(sub[i].0 + 8.0) + off);
        sum(a, b) - 0.5 * sum(a - 0.3, a)
    };

    // Offsets that can occur at all: a grid of 60 ms.
    const STEP: f64 = 0.06;
    let reach = MAX_SHIFT.min(refr.len() as f64 * BIN_S * 0.6).max(30.0);
    let k = (2.0 * reach / STEP) as usize + 1;
    let off_of = |j: usize| -reach + j as f64 * STEP;

    let mut global = vec![0.0f32; k];
    for &i in order.iter().filter(|i| used(&cues[**i])) {
        for (j, g) in global.iter_mut().enumerate() {
            *g += gain(i, off_of(j));
        }
    }
    let g_best = global.iter().copied().fold(f32::MIN, f32::max);
    // Typical fit of a random offset (the middle half of all offsets, so peaks do not count).
    let noise = {
        let mut g: Vec<f32> = global.iter().map(|x| x.abs()).collect();
        g.sort_by(f32::total_cmp);
        (g[k / 2] / 0.6745).max(1e-3)
    };
    // A change of offset must pay for itself: some thirty well placed lines, and more than luck can give. Lines are
    // never timed exactly, so a cheaper change would chase every small difference.
    let cost = |fit: f32| (SPLIT_LINES * fit / lines as f32).max(14.0 * noise / (lines as f32).sqrt()).max(1e-3);
    let mut penalty = cost(g_best);
    progress(0.8);

    let words = k.div_ceil(64);
    let mut offs = vec![0.0f64; order.len()];
    // One offset fits a film with several changes badly, so the first price can be too low: the path itself then
    // tells what a well placed line is worth, and a second round uses that.
    for round in 0..2 {
    let mut score = vec![0.0f32; k];
    let mut jumped = vec![0u64; words * order.len()];
    let mut from = vec![0u32; order.len()];
    for (n, &i) in order.iter().enumerate() {
        if n % 64 == 0 {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            progress(0.8 + 0.17 * n as f32 / order.len() as f32);
        }
        let (bj, bv) = score.iter().copied().enumerate().fold((0, f32::MIN), |a, (j, v)| if v > a.1 { (j, v) } else { a });
        from[n] = bj as u32;
        let floor = bv - penalty;
        let bits = &mut jumped[n * words..(n + 1) * words];
        for (j, s) in score.iter_mut().enumerate() {
            if *s < floor {
                *s = floor;
                bits[j / 64] |= 1 << (j % 64);
            }
            *s += gain(i, off_of(j));
        }
    }
    let mut j = (0..k).max_by(|a, b| score[*a].total_cmp(&score[*b])).unwrap_or(0);
    for n in (0..order.len()).rev() {
        offs[n] = off_of(j);
        if n > 0 && jumped[n * words + j / 64] >> (j % 64) & 1 == 1 {
            j = from[n] as usize;
        }
    }
    let real = cost(order.iter().zip(&offs).map(|(i, o)| gain(*i, *o)).sum());
    if round == 1 || real < penalty * 1.15 {
        break;
    }
    penalty = real;
    }

    // Segments with one offset each; drop tiny micro-segments (< 6 spoken cues) into their better neighbour,
    // then fine tune every kept segment to 20 ms.
    let mut segs: Vec<(usize, usize, f64)> = Vec::new();
    for (n, o) in offs.iter().enumerate() {
        match segs.last_mut() {
            Some(s) if (s.2 - o).abs() < 0.4 => s.1 = n + 1,
            _ => segs.push((n, n + 1, *o)),
        }
    }
    let seg_spoken = |s: &(usize, usize, f64)| order[s.0..s.1].iter().filter(|&&i| used(&cues[i])).count();
    while segs.len() > 1 {
        let Some(tiny) = segs.iter().position(|s| seg_spoken(s) < 6) else {
            break;
        };
        let s = segs.remove(tiny);
        let into = if tiny == 0 {
            0
        } else if tiny >= segs.len() {
            segs.len() - 1
        } else {
            let left_sc: f32 = order[s.0..s.1].iter().map(|&i| gain(i, segs[tiny - 1].2)).sum();
            let right_sc: f32 = order[s.0..s.1].iter().map(|&i| gain(i, segs[tiny].2)).sum();
            if left_sc >= right_sc { tiny - 1 } else { tiny }
        };
        segs[into].0 = segs[into].0.min(s.0);
        segs[into].1 = segs[into].1.max(s.1);
    }
    for s in segs.iter_mut() {
        let fit = |o: f64| order[s.0..s.1].iter().map(|i| gain(*i, o)).sum::<f32>();
        let base = s.2;
        let mut top = (fit(base), base);
        for d in -15..=15 {
            let o = base + d as f64 * BIN_S;
            let v = fit(o);
            if v > top.0 {
                top = (v, o);
            }
        }
        s.2 = top.1;
    }

    let mut times = vec![(0.0, 0.0); cues.len()];
    for s in &segs {
        for &i in &order[s.0..s.1] {
            times[i] = (sub[i].0 + s.2, sub[i].1 + s.2);
        }
    }
    // Where the offset drops by D the video misses D seconds of the subtitle. Find the cut that keeps the best fitting
    // lines on both sides; the lines inside the missing part are hidden.
    for w in segs.windows(2) {
        let (a, b) = (w[0], w[1]);
        let d = a.2 - b.2;
        if d < 0.3 {
            continue;
        }
        let near = |n: usize| (sub[order[n]].0 - sub[order[b.0]].0).abs() < d + 60.0;
        let (lo, hi) = ((a.0..b.0).find(|n| near(*n)).unwrap_or(b.0), (b.0..b.1).rev().find(|n| near(*n)).unwrap_or(b.0) + 1);
        let keep = |cut: f64, n: usize| {
            let t = sub[order[n]];
            if t.1 <= cut + 0.15 {
                Some(a.2)
            } else if t.0 >= cut + d - 0.15 {
                Some(b.2)
            } else {
                None
            }
        };
        let mut best = (f32::MIN, 0.0);
        for n in lo..hi {
            for cut in [sub[order[n]].1, sub[order[n]].0 - d] {
                let v: f32 = (lo..hi).filter_map(|m| keep(cut, m).map(|o| gain(order[m], o))).sum();
                if v > best.0 {
                    best = (v, cut);
                }
            }
        }
        for n in lo..hi {
            let i = order[n];
            times[i] = match keep(best.1, n) {
                Some(o) => (sub[i].0 + o, sub[i].1 + o),
                None => (best.1 + a.2, best.1 + a.2),
            };
        }
    }
    let len = refr.len() as f64 * BIN_S;
    for t in times.iter_mut() {
        if !t.0.is_finite() || !t.1.is_finite() {
            *t = (0.0, 0.0);
            continue;
        }
        if t.1 <= 0.0 || t.0 >= len + 60.0 {
            t.1 = t.0;
        }
        t.0 = t.0.max(0.0);
        t.1 = t.1.max(t.0);
    }

    // How sure: total fit of the path against the spread of wrong offsets. A path of n segments could also be luck,
    // so the bar rises with the segments, and absurdly fragmented paths are never trusted.
    let total: f32 = segs.iter().map(|s| order[s.0..s.1].iter().map(|i| gain(*i, s.2)).sum::<f32>()).sum();
    let max_sane_segs = (lines / 25).clamp(2, 12);
    let confidence = if total <= 0.0 || segs.len() > max_sane_segs {
        0.0
    } else {
        let z = total / noise - 2.2 * (segs.len() as f32 - 1.0);
        ((z - 4.5) / 8.0).clamp(0.0, 1.0)
    };

    let mut sorted: Vec<f64> = segs.iter().flat_map(|s| std::iter::repeat_n(s.2, s.1 - s.0)).collect();
    sorted.sort_by(f64::total_cmp);
    progress(1.0);
    Some(AlignResult { times, fps_ratio: ratio, shift: sorted[sorted.len() / 2], splits: segs.len() - 1, confidence })
}

/// Takes the local mean (30 s) away, so loud and quiet parts of a film count the same.
fn center(v: &[f32]) -> Vec<f32> {
    v.iter().zip(mean(v, (15.0 / BIN_S) as usize)).map(|(x, m)| x - m).collect()
}

/// Radix-2 FFT, in place.
pub struct Fft {
    tw: Vec<(f32, f32)>,
}

impl Fft {
    pub fn new(n: usize) -> Self {
        let tw = (0..n / 2)
            .map(|i| {
                let a = -2.0 * std::f64::consts::PI * i as f64 / n as f64;
                (a.cos() as f32, a.sin() as f32)
            })
            .collect();
        Self { tw }
    }

    pub fn run(&self, x: &mut [(f32, f32)]) {
        let n = x.len();
        let bits = n.trailing_zeros();
        for i in 0..n {
            let j = i.reverse_bits() >> (usize::BITS - bits);
            if j > i {
                x.swap(i, j);
            }
        }
        let mut len = 2;
        while len <= n {
            let (half, step) = (len / 2, n / len);
            for block in x.chunks_exact_mut(len) {
                let (lo, hi) = block.split_at_mut(half);
                for i in 0..half {
                    let (wr, wi) = self.tw[i * step];
                    let (a, b) = (lo[i], hi[i]);
                    let t = (b.0 * wr - b.1 * wi, b.0 * wi + b.1 * wr);
                    lo[i] = (a.0 + t.0, a.1 + t.1);
                    hi[i] = (a.0 - t.0, a.1 - t.1);
                }
            }
            len *= 2;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rng(u64);
    impl Rng {
        fn f(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    /// Dialogue like a film: bursts of lines with pauses, about 20 lines a minute.
    fn film(n: usize, seed: u64) -> Vec<Cue> {
        let mut r = Rng(seed);
        let mut t = 40.0;
        (0..n)
            .map(|_| {
                t += if r.f() < 0.12 { 5.0 + r.f() * 30.0 } else { 0.1 + r.f() * 1.2 };
                let c = Cue { start: t, end: t + 0.8 + r.f() * 2.6, spoken: true };
                t = c.end;
                c
            })
            .collect()
    }

    /// Imperfect speech track: 20% of the lines are missed, 25% of the bins are noise.
    fn speech(cues: &[Cue], seed: u64) -> Vec<f32> {
        let mut r = Rng(seed);
        let heard: Vec<Cue> = cues.iter().copied().filter(|_| r.f() > 0.2).collect();
        let mut v = track_from_cues(&heard);
        v.iter_mut().for_each(|x| {
            if r.f() < 0.25 {
                *x = r.f() as f32
            }
        });
        v
    }

    fn run(sub: &[Cue], sp: &[f32]) -> AlignResult {
        align(sub, sp, &|_| {}, &AtomicBool::new(false)).unwrap()
    }

    fn worst(r: &AlignResult, want: &[Cue], skip: std::ops::Range<usize>) -> f64 {
        (0..want.len()).filter(|i| !skip.contains(i)).map(|i| (r.times[i].0 - want[i].start).abs()).fold(0.0, f64::max)
    }

    #[test]
    fn constant_shift_has_no_splits() {
        let truth = film(700, 7);
        let sub: Vec<Cue> = truth.iter().map(|c| Cue { start: c.start - 2.5, end: c.end - 2.5, spoken: true }).collect();
        let r = run(&sub, &speech(&truth, 3));
        assert_eq!((r.splits, r.fps_ratio), (0, 1.0));
        assert!((r.shift - 2.5).abs() < 0.06, "{}", r.shift);
        assert!(r.confidence > 0.8, "{}", r.confidence);
    }

    #[test]
    fn frame_rate_change() {
        let truth = film(900, 11);
        let k = 25.0 / 23.976;
        let sub: Vec<Cue> = truth.iter().map(|c| Cue { start: c.start / k + 4.0, end: c.end / k + 4.0, spoken: true }).collect();
        let r = run(&sub, &speech(&truth, 5));
        assert!((r.fps_ratio - k).abs() < 1e-6, "{}", r.fps_ratio);
        assert!(worst(&r, &truth, 0..0) < 0.15);
        assert_eq!(r.splits, 0);
    }

    #[test]
    fn added_scene_moves_the_rest() {
        // The video has 42 s more after line 300.
        let sub = film(800, 21);
        let truth: Vec<Cue> =
            sub.iter().enumerate().map(|(i, c)| if i < 300 { *c } else { Cue { start: c.start + 42.0, end: c.end + 42.0, spoken: true } }).collect();
        let r = run(&sub, &speech(&truth, 9));
        assert_eq!(r.splits, 1);
        assert!(worst(&r, &truth, 298..302) < 0.1, "{}", worst(&r, &truth, 298..302));
    }

    #[test]
    fn cut_scenes_hide_their_lines() {
        // The video misses lines 400..415 and lines 600..610 of the subtitle.
        let sub = film(900, 33);
        let gap1 = sub[415].start - sub[400].start;
        let gap2 = sub[610].start - sub[600].start;
        let at = |i: usize| if i < 400 { 0.0 } else if i < 600 { -gap1 } else { -gap1 - gap2 };
        let truth: Vec<Cue> = sub.iter().enumerate().map(|(i, c)| Cue { start: c.start + at(i), end: c.end + at(i), spoken: true }).collect();
        let heard: Vec<Cue> =
            truth.iter().enumerate().filter(|(i, _)| !(400..415).contains(i) && !(600..610).contains(i)).map(|(_, c)| *c).collect();
        let r = run(&sub, &speech(&heard, 13));
        assert_eq!(r.splits, 2);
        let bad = (0..900)
            .filter(|i| !(398..417).contains(i) && !(598..612).contains(i))
            .filter(|i| (r.times[*i].0 - truth[*i].start).abs() > 0.15)
            .count();
        assert_eq!(bad, 0);
        let hidden = (400..415).filter(|i| r.times[*i].1 <= r.times[*i].0).count();
        assert!(hidden >= 12, "{hidden}");
    }

    #[test]
    fn wrong_film_is_not_trusted() {
        for seed in 1..6 {
            let r = run(&film(700, 100 + seed), &speech(&film(700, 500 + seed), seed));
            assert!(r.confidence < 0.35, "{} splits {}", r.confidence, r.splits);
        }
    }

    #[test]
    fn outlier_credit_timestamp_does_not_blow_up_alignment() {
        let truth = film(500, 41);
        let mut sub: Vec<Cue> = truth.iter().map(|c| Cue { start: c.start - 1.8, end: c.end - 1.8, spoken: true }).collect();
        // Corrupt fan-sub credit line at 99 hours must not cause OOM or bad alignment.
        sub.push(Cue { start: 99.0 * 3600.0, end: 99.0 * 3600.0 + 4.0, spoken: true });
        let r = run(&sub, &speech(&truth, 19));
        assert_eq!((r.splits, r.fps_ratio), (0, 1.0));
        assert!((r.shift - 1.8).abs() < 0.08, "{}", r.shift);
        assert!(r.confidence > 0.7, "{}", r.confidence);
    }

    #[test]
    fn vad_hears_syllables_but_not_a_tone() {
        let mut v = Vad::new(8000);
        let mut r = Rng(3);
        let pcm: Vec<i16> = (0..8000 * 12)
            .map(|i| {
                let t = i as f32 / 8000.0;
                // Second 2: four syllables. Second 6: a steady tone, as loud.
                let on = match i / 8000 {
                    2 => (0.5 - 0.5 * (2.0 * PI * 4.0 * t).cos()).powi(2),
                    6 => 1.0,
                    _ => 0.0,
                };
                ((r.f() as f32 - 0.5) * 80.0 + on * (2.0 * PI * 700.0 * t).sin() * 6000.0) as i16
            })
            .collect();
        v.push(&pcm);
        let s = v.finish();
        assert_eq!(s.len(), 600);
        assert!(s[125] > 0.8 && s[325] < 0.1 && s[60] < 0.1 && s[270] < 0.1, "{} {} {} {}", s[125], s[325], s[60], s[270]);
    }
}
