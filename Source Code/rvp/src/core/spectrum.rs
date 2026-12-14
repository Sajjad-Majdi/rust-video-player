//! Pure Rust FFT spectrum analyzer: 24 kHz mono PCM -> 30 fps x 48 ear-spaced bands (0..255).

use std::f64::consts::PI;

use crate::core::align::Fft;
use crate::core::music::BANDS;

pub const SPECTRUM_SAMPLE_RATE: u32 = 24_000;
pub const SPECTRUM_FFT_SIZE: usize = 2048;
/// Exact integer hop for 30 fps at 24 kHz (`24000 / 30 = 800`).
pub const SPECTRUM_HOP: usize = 800;
/// Cap stored spectrum at 2 hours (`216,000` frames ~= 9.9 MiB).
pub const MAX_SPECTRUM_FRAMES: usize = 2 * 3600 * 30;

const MIN_HZ: f64 = 40.0;
const MAX_HZ: f64 = 12_000.0;
const DYNAMIC_RANGE_DB: f32 = 54.0;
const HIGH_TILT_DB: f32 = 13.5;
const ATTACK_ALPHA: f32 = 0.68;
const DECAY_ALPHA: f32 = 0.26;

/// Streaming audio spectrum analyzer.
///
/// Pre-pads `FFT_SIZE / 2` leading zeros so frame `n` has its 2048-sample Hann window
/// centred on sample `n * 800`, i.e. exact time `n / 30.0` seconds.
pub struct SpectrumAnalyzer {
    fft: Fft,
    window: Vec<f32>,
    band_edges: [(f32, f32); BANDS],
    band_tilt: [f32; BANDS],
    /// Rolling buffer of recent mono samples (`-1.0..=1.0`), consumed in hops of `SPECTRUM_HOP`.
    pcm: Vec<f32>,
    pcm_head: usize,
    fft_buf: Vec<(f32, f32)>,
    power: Vec<f32>,
    /// Running loudness reference (dBFS) that adapts online without reading the whole file first.
    ref_db: f32,
    /// Per-band smoothed normalized levels (`0..=1`).
    smooth: [f32; BANDS],
    frames_emitted: usize,
}

impl Default for SpectrumAnalyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl SpectrumAnalyzer {
    pub fn new() -> Self {
        let fft = Fft::new(SPECTRUM_FFT_SIZE);
        let scale = 2.0 / SPECTRUM_FFT_SIZE as f64;
        let window: Vec<f32> = (0..SPECTRUM_FFT_SIZE)
            .map(|i| {
                let w = 0.5 * (1.0 - (2.0 * PI * i as f64 / (SPECTRUM_FFT_SIZE - 1) as f64).cos());
                (w * scale) as f32
            })
            .collect();

        // ERB-like perceptual frequency spacing from 40 Hz to 12 kHz:
        // ERB-rate(f) = 21.4 * log10(1 + 0.00437 * f), giving smooth resolution in bass and mids.
        let hz_to_erb = |f: f64| 21.4 * (1.0 + 0.00437 * f).log10();
        let erb_to_hz = |e: f64| (10.0f64.powf(e / 21.4) - 1.0) / 0.00437;
        let e_min = hz_to_erb(MIN_HZ);
        let e_max = hz_to_erb(MAX_HZ);
        let bin_per_hz = SPECTRUM_FFT_SIZE as f64 / SPECTRUM_SAMPLE_RATE as f64;
        let max_bin = (SPECTRUM_FFT_SIZE / 2) as f32;

        let mut band_edges = [(0.0f32, 0.0f32); BANDS];
        let mut band_tilt = [0.0f32; BANDS];
        for b in 0..BANDS {
            let f0 = erb_to_hz(e_min + (e_max - e_min) * (b as f64 / BANDS as f64));
            let f1 = erb_to_hz(e_min + (e_max - e_min) * ((b + 1) as f64 / BANDS as f64));
            let lo = (f0 * bin_per_hz) as f32;
            let hi = ((f1 * bin_per_hz) as f32).min(max_bin);
            band_edges[b] = (lo, hi.max(lo));
            band_tilt[b] = HIGH_TILT_DB * (b as f32 / (BANDS - 1) as f32);
        }

        // Pre-fill half a window of zeros so Frame 0 is centred at t = 0.0 s.
        let mut pcm = Vec::with_capacity(SPECTRUM_FFT_SIZE * 4);
        pcm.resize(SPECTRUM_FFT_SIZE / 2, 0.0);

        Self {
            fft,
            window,
            band_edges,
            band_tilt,
            pcm,
            pcm_head: 0,
            fft_buf: vec![(0.0, 0.0); SPECTRUM_FFT_SIZE],
            power: vec![0.0; SPECTRUM_FFT_SIZE / 2 + 1],
            ref_db: -18.0,
            smooth: [0.0; BANDS],
            frames_emitted: 0,
        }
    }

    pub fn frames_emitted(&self) -> usize {
        self.frames_emitted
    }

    pub fn reached_cap(&self) -> bool {
        self.frames_emitted >= MAX_SPECTRUM_FRAMES
    }

    /// Feed mono s16 PCM samples and append newly computed frames (`BANDS` bytes each) into `out`.
    /// Returns `false` once the 2-hour memory cap is reached.
    pub fn push_pcm(&mut self, samples: &[i16], out: &mut Vec<u8>) -> bool {
        if self.reached_cap() {
            return false;
        }
        self.pcm.reserve(samples.len());
        const INV_I16: f32 = 1.0 / 32768.0;
        for &s in samples {
            self.pcm.push(s as f32 * INV_I16);
        }
        self.drain_frames(out);
        !self.reached_cap()
    }

    /// Flush final frames at EOF by padding the trailing half-window with zeros.
    pub fn finish(&mut self, out: &mut Vec<u8>) {
        if self.reached_cap() {
            return;
        }
        let remaining_real = self.pcm.len().saturating_sub(self.pcm_head);
        if remaining_real <= SPECTRUM_FFT_SIZE / 2 {
            return;
        }
        self.pcm.resize(self.pcm.len() + SPECTRUM_FFT_SIZE / 2, 0.0);
        self.drain_frames(out);
    }

    fn drain_frames(&mut self, out: &mut Vec<u8>) {
        while !self.reached_cap() && self.pcm.len() - self.pcm_head >= SPECTRUM_FFT_SIZE {
            self.compute_one_frame(out);
            self.pcm_head += SPECTRUM_HOP;
            self.frames_emitted += 1;
        }
        if self.pcm_head >= SPECTRUM_FFT_SIZE * 2 {
            self.pcm.drain(..self.pcm_head);
            self.pcm_head = 0;
        }
    }

    fn compute_one_frame(&mut self, out: &mut Vec<u8>) {
        let slice = &self.pcm[self.pcm_head..self.pcm_head + SPECTRUM_FFT_SIZE];
        for i in 0..SPECTRUM_FFT_SIZE {
            self.fft_buf[i] = (slice[i] * self.window[i], 0.0);
        }
        self.fft.run(&mut self.fft_buf);

        let half = SPECTRUM_FFT_SIZE / 2;
        for k in 0..=half {
            let (re, im) = self.fft_buf[k];
            self.power[k] = re * re + im * im;
        }

        let mut band_db = [0.0f32; BANDS];
        let mut frame_peak = -120.0f32;
        for b in 0..BANDS {
            let (lo, hi) = self.band_edges[b];
            let p = band_avg_power(&self.power, lo, hi);
            let db = 10.0 * (p + 1e-12).log10() + self.band_tilt[b];
            band_db[b] = db;
            if db > frame_peak {
                frame_peak = db;
            }
        }

        // Streaming loudness normalisation: adapts quickly upward to loud passages and drifts
        // gently downward on quiet acoustic tracks while ignoring silence.
        if frame_peak > self.ref_db {
            self.ref_db = (self.ref_db * 0.85 + frame_peak * 0.15).clamp(-42.0, -2.0);
        } else if frame_peak > -55.0 {
            self.ref_db = (self.ref_db * 0.996 + frame_peak * 0.004).clamp(-42.0, -2.0);
        }

        let floor_db = self.ref_db - DYNAMIC_RANGE_DB;
        let inv_range = 1.0 / DYNAMIC_RANGE_DB;
        let base = out.len();
        out.resize(base + BANDS, 0);
        for b in 0..BANDS {
            let norm = ((band_db[b] - floor_db) * inv_range).clamp(0.0, 1.0);
            let cur = self.smooth[b];
            let alpha = if norm > cur { ATTACK_ALPHA } else { DECAY_ALPHA };
            let next = cur + (norm - cur) * alpha;
            self.smooth[b] = next;
            out[base + b] = (next.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
}

/// Average FFT bin power across fractional bin interval `[lo, hi]`, interpolating when narrower than 1 bin.
fn band_avg_power(power: &[f32], lo: f32, hi: f32) -> f32 {
    let max_idx = power.len().saturating_sub(1);
    if max_idx == 0 {
        return 0.0;
    }
    let width = hi - lo;
    if width <= 1.0 {
        let mid = (0.5 * (lo + hi)).clamp(0.0, max_idx as f32);
        let i0 = (mid.floor() as usize).min(max_idx);
        let i1 = (i0 + 1).min(max_idx);
        let frac = mid - i0 as f32;
        return power[i0] * (1.0 - frac) + power[i1] * frac;
    }
    let i_start = (lo.floor() as usize).min(max_idx);
    let i_end = (hi.ceil() as usize).min(max_idx);
    let mut sum = 0.0f32;
    let mut weight = 0.0f32;
    for i in i_start..=i_end {
        let bin_lo = i as f32 - 0.5;
        let bin_hi = i as f32 + 0.5;
        let ov = (bin_hi.min(hi) - bin_lo.max(lo)).max(0.0);
        if ov > 0.0 {
            sum += power[i] * ov;
            weight += ov;
        }
    }
    if weight > 0.0 { sum / weight } else { power[i_start] }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f64, from: f64, to: f64) -> impl Iterator<Item = i16> {
        let r = SPECTRUM_SAMPLE_RATE as f64;
        ((from * r) as usize..(to * r) as usize).map(move |i| ((i as f64 / r * hz * 2.0 * PI).sin() * 12_000.0) as i16)
    }

    #[test]
    fn frames_are_on_time_and_in_the_right_band() {
        let mut pcm: Vec<i16> = tone(100.0, 0.0, 1.0).collect();
        pcm.extend(std::iter::repeat_n(0i16, SPECTRUM_SAMPLE_RATE as usize));
        pcm.extend(tone(4000.0, 0.0, 1.0));
        let (mut a, mut out) = (SpectrumAnalyzer::new(), Vec::new());
        for c in pcm.chunks(777) {
            assert!(a.push_pcm(c, &mut out));
        }
        a.finish(&mut out);
        assert_eq!(out.len() % BANDS, 0);
        assert!((out.len() / BANDS).abs_diff(90) <= 1, "{}", out.len() / BANDS);
        let peak = |sec: f64| {
            let f = &out[(sec * 30.0) as usize * BANDS..][..BANDS];
            let (i, v) = f.iter().enumerate().max_by_key(|x| *x.1).unwrap();
            (i, *v)
        };
        let (low, high) = (peak(0.6), peak(2.6));
        assert!(low.0 < 8 && low.1 > 180, "{low:?}");
        assert!((26..40).contains(&high.0) && high.1 > 180, "{high:?}");
        assert!(peak(1.9).1 < 20, "{:?}", peak(1.9));
        // The new tone shows at its start, not a window later.
        let at = |n: usize| out[n * BANDS + high.0];
        assert!(at(57) < 40 && at(62) > 120, "{} {}", at(57), at(62));
    }
}
