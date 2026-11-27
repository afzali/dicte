//! Streaming resampler (windowed sinc) used to bring any microphone rate down to 16 kHz.

const HALF_TAPS: isize = 16;

pub struct Resampler {
    /// Input samples per output sample.
    step: f64,
    /// Low-pass cutoff relative to the input Nyquist frequency.
    cutoff: f64,
    /// Position of the next output sample, in input samples, relative to `buf[0]`.
    pos: f64,
    buf: Vec<f32>,
}

impl Resampler {
    pub fn new(from_hz: u32, to_hz: u32) -> Self {
        let step = from_hz as f64 / to_hz as f64;
        Self {
            step,
            cutoff: (1.0 / step).min(1.0) * 0.95,
            pos: HALF_TAPS as f64,
            // Leading silence so the first real samples have history behind them.
            buf: vec![0.0; HALF_TAPS as usize],
        }
    }

    pub fn is_identity(&self) -> bool {
        (self.step - 1.0).abs() < 1e-9
    }

    /// Feed input samples, append the resampled audio to `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.is_identity() {
            out.extend_from_slice(input);
            return;
        }
        self.buf.extend_from_slice(input);
        let len = self.buf.len() as isize;
        while (self.pos.floor() as isize) + HALF_TAPS < len {
            let centre = self.pos.floor() as isize;
            let frac = self.pos - centre as f64;
            let mut acc = 0.0f64;
            let mut norm = 0.0f64;
            for k in (-HALF_TAPS + 1)..=HALF_TAPS {
                let idx = centre + k;
                if idx < 0 {
                    continue;
                }
                let d = k as f64 - frac;
                let w = sinc(d * self.cutoff) * hann(d / HALF_TAPS as f64);
                acc += self.buf[idx as usize] as f64 * w;
                norm += w;
            }
            out.push(if norm.abs() > 1e-9 { (acc / norm) as f32 } else { 0.0 });
            self.pos += self.step;
        }
        // Drop input that no future output sample can reach.
        let drop = (self.pos.floor() as isize - HALF_TAPS).max(0) as usize;
        if drop > 0 {
            self.buf.drain(..drop);
            self.pos -= drop as f64;
        }
    }
}

fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-9 {
        1.0
    } else {
        let px = std::f64::consts::PI * x;
        px.sin() / px
    }
}

fn hann(x: f64) -> f64 {
    if x.abs() >= 1.0 {
        0.0
    } else {
        0.5 + 0.5 * (std::f64::consts::PI * x).cos()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_length_matches_ratio() {
        let mut r = Resampler::new(48_000, 16_000);
        let mut out = Vec::new();
        for _ in 0..10 {
            r.process(&vec![0.0; 4800], &mut out);
        }
        let expected = 16_000usize;
        assert!((out.len() as isize - expected as isize).abs() < 32, "{}", out.len());
    }

    #[test]
    fn keeps_a_low_tone() {
        // 440 Hz survives 48 kHz -> 16 kHz with roughly the same amplitude.
        let mut r = Resampler::new(48_000, 16_000);
        let input: Vec<f32> =
            (0..48_000).map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin()).collect();
        let mut out = Vec::new();
        r.process(&input, &mut out);
        let peak = out[1000..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak > 0.9 && peak < 1.1, "{peak}");
    }
}
