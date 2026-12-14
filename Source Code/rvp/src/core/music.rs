//! Music playback data shared by the host (fills it) and the UI (draws it): play mode, tags, cover and spectrum.

use std::sync::RwLock;

use serde::{Deserialize, Serialize};

/// What plays after a song. Only for music; videos keep their own "auto play next" switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayMode {
    /// The whole playlist, then from the top again.
    #[default]
    RepeatAll,
    RepeatOne,
    /// Every song once in a random order, then a new order.
    Shuffle,
}

impl PlayMode {
    /// The mode one click further.
    pub fn next(self) -> Self {
        match self {
            PlayMode::RepeatAll => PlayMode::RepeatOne,
            PlayMode::RepeatOne => PlayMode::Shuffle,
            PlayMode::Shuffle => PlayMode::RepeatAll,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PlayMode::RepeatAll => "Repeat all",
            PlayMode::RepeatOne => "Repeat one",
            PlayMode::Shuffle => "Shuffle",
        }
    }
}

/// Tags of one song. Empty strings and `None` = not known (yet).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackInfo {
    /// Never empty: the file name without its extension when there is no title tag.
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Seconds.
    pub duration: Option<f64>,
}

/// Cover picture: premultiplied BGRA, no padding between rows, longest side at most 720 px.
#[derive(Debug, Clone, PartialEq)]
pub struct CoverArt {
    /// Changes with the picture: songs of one album with the same cover share the id.
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    /// Three main colours of the picture, the strongest first (0xRRGGBB).
    pub colors: [u32; 3],
}

/// Number of frequency bands, low to high, spaced like the ear hears them (about 40 Hz to 12 kHz).
pub const BANDS: usize = 48;
/// Spectrum frames per second of sound.
pub const SPECTRUM_FPS: f64 = 30.0;

/// Loudness of every band over the whole song, read once in the background (much faster than real time).
/// Made from the file, so it follows seeks, pauses and speed exactly and needs no work while the song plays.
#[derive(Debug, Default)]
pub struct Spectrum {
    /// First stored frame index (0 normally; non-zero when decoded starting near a resume point).
    start_frame: usize,
    /// `BANDS` bytes per frame, 0 = silent, 255 = loudest of the song. Grows while the file is read.
    frames: RwLock<Vec<u8>>,
}

impl Spectrum {
    /// Create a spectrum whose first pushed frame corresponds to `start_frame` (`start_frame / SPECTRUM_FPS` s).
    pub fn with_start_frame(start_frame: usize) -> Self {
        Self {
            start_frame,
            frames: RwLock::new(Vec::new()),
        }
    }

    /// Start time (seconds) covered by the first stored frame.
    pub fn start_seconds(&self) -> f64 {
        self.start_frame as f64 / SPECTRUM_FPS
    }

    pub fn push(&self, frames: &[u8]) {
        debug_assert!(frames.len() % BANDS == 0);
        if let Ok(mut f) = self.frames.write() {
            f.extend_from_slice(frames);
        }
    }

    /// Seconds of sound read so far.
    pub fn seconds(&self) -> f64 {
        self.frames.read().map(|f| (f.len() / BANDS) as f64 / SPECTRUM_FPS).unwrap_or(0.0)
    }

    /// Band levels (0..1) at `pos` seconds, blended between two frames. False (and silence) when not read yet.
    pub fn levels(&self, pos: f64, out: &mut [f32; BANDS]) -> bool {
        out.fill(0.0);
        let Ok(f) = self.frames.read() else { return false };
        let n = f.len() / BANDS;
        if n == 0 || !pos.is_finite() || pos < 0.0 {
            return false;
        }
        let t = pos * SPECTRUM_FPS - self.start_frame as f64;
        if t < 0.0 {
            return false;
        }
        let i = t as usize;
        if i >= n {
            return false;
        }
        let j = (i + 1).min(n - 1);
        let k = (t - i as f64) as f32;
        for b in 0..BANDS {
            let a = f[i * BANDS + b] as f32;
            let z = f[j * BANDS + b] as f32;
            out[b] = (a + (z - a) * k) / 255.0;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_click_walks_through_all_modes() {
        let m = PlayMode::default();
        assert_eq!(m, PlayMode::RepeatAll);
        assert_eq!(m.next(), PlayMode::RepeatOne);
        assert_eq!(m.next().next(), PlayMode::Shuffle);
        assert_eq!(m.next().next().next(), m);
    }

    #[test]
    fn levels_blend_and_know_what_is_not_read() {
        let s = Spectrum::default();
        let mut l = [0.0; BANDS];
        assert!(!s.levels(0.0, &mut l));
        s.push(&[0u8; BANDS]);
        s.push(&[255u8; BANDS]);
        assert!(s.levels(0.5 / SPECTRUM_FPS, &mut l));
        assert!((l[0] - 0.5).abs() < 0.01);
        assert!(!s.levels(1.0, &mut l));
        assert_eq!(l[0], 0.0);
        assert!((s.seconds() - 2.0 / SPECTRUM_FPS).abs() < 1e-9);
    }
}
