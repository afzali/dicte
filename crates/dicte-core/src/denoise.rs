//! Background-noise removal before recognition: RNNoise (Xiph), through the pure-Rust
//! `nnnoiseless`. Small (the weights are built in, well under a megabyte), real-time on any CPU,
//! offline, and the same on every platform.
//!
//! RNNoise works on 10 ms frames of 48 kHz audio; Dicte's audio is 16 kHz, so it is resampled up,
//! cleaned and resampled down. That adds about 10 ms of delay.

use nnnoiseless::DenoiseState;

use crate::resample::Resampler;
use crate::SAMPLE_RATE;

const RATE_48K: u32 = 48_000;

/// Cleans a stream of 16 kHz mono audio, piece by piece.
pub struct Denoiser {
    up: Resampler,
    down: Resampler,
    state: Box<DenoiseState<'static>>,
    /// 48 kHz audio waiting to make a whole frame.
    pending: Vec<f32>,
    frame_out: Vec<f32>,
    cleaned: Vec<f32>,
}

impl Default for Denoiser {
    fn default() -> Self {
        Self::new()
    }
}

impl Denoiser {
    pub fn new() -> Denoiser {
        Denoiser {
            up: Resampler::new(SAMPLE_RATE, RATE_48K),
            down: Resampler::new(RATE_48K, SAMPLE_RATE),
            state: DenoiseState::new(),
            pending: Vec::new(),
            frame_out: vec![0.0; DenoiseState::FRAME_SIZE],
            cleaned: Vec::new(),
        }
    }

    /// Feeds 16 kHz audio (values in -1..1) and appends the cleaned audio that is ready to `out`.
    pub fn process(&mut self, pcm: &[f32], out: &mut Vec<f32>) {
        let mut up = Vec::with_capacity(pcm.len() * 3);
        self.up.process(pcm, &mut up);
        // RNNoise expects 16-bit sample values.
        self.pending.extend(up.iter().map(|s| s * 32768.0));
        self.cleaned.clear();
        let n = DenoiseState::FRAME_SIZE;
        let whole = self.pending.len() / n * n;
        for frame in self.pending[..whole].chunks_exact(n) {
            self.state.process_frame(&mut self.frame_out, frame);
            self.cleaned.extend(self.frame_out.iter().map(|s| (s / 32768.0).clamp(-1.0, 1.0)));
        }
        self.pending.drain(..whole);
        self.down.process(&self.cleaned, out);
    }

    /// Cleans a whole recording at once.
    pub fn clean(pcm: &[f32]) -> Vec<f32> {
        let mut d = Denoiser::new();
        let mut out = Vec::with_capacity(pcm.len());
        d.process(pcm, &mut out);
        // push the last partial frame and the resamplers' delay through
        d.process(&vec![0.0; SAMPLE_RATE as usize / 10], &mut out);
        out.truncate(pcm.len());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    #[test]
    fn keeps_the_length_and_quietens_noise() {
        // one second of pseudo-random noise
        let mut seed = 1u32;
        let noise: Vec<f32> = (0..SAMPLE_RATE)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1u32 << 24) as f32 * 0.2 - 0.1
            })
            .collect();
        let cleaned = Denoiser::clean(&noise);
        assert_eq!(cleaned.len(), noise.len());
        assert!(rms(&cleaned[4000..]) < rms(&noise[4000..]) * 0.5, "{} vs {}", rms(&cleaned), rms(&noise));
    }
}
