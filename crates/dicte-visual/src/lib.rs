//! Silent commands, read from the mouth.
//!
//! This is not general lip reading: no model is involved and no sentence is transcribed. The user
//! records a few silent examples of each phrase they want (a wake word, "undo", "insert"...), and
//! a later stretch of lip movement is matched against those examples. It is personal by
//! construction, works for a small set of phrases, and needs nothing but camera frames.
//!
//! * The camera side hands over, for every frame, a small grey picture of the mouth area
//!   ([`GRID_W`] x [`GRID_H`] pixels) or nothing when no face is in view.
//! * [`Watcher`] turns the frames into features and cuts out one stretch of movement: a [`Clip`].
//! * [`Lexicon`] holds the user's examples and tells which phrase a clip is, or that it is none
//!   of them. Like the rest of Dicte it errs on the safe side: an uncertain match is no match.
//!
//! Features: the picture is normalised for brightness and contrast and reduced to its low
//! spatial frequencies (a 2-D cosine transform), the classic appearance feature for visual speech.
//! Per clip the average is removed, so what is compared is how the mouth moves, not how it looks
//! at rest. Clips are compared by dynamic time warping, which absorbs differences in speed.

mod lexicon;
mod watcher;

pub use lexicon::{Lexicon, Match};
pub use watcher::{Watch, Watcher};

/// Size of the mouth picture the camera side provides, row by row.
pub const GRID_W: usize = 24;
pub const GRID_H: usize = 16;

/// Cosine-transform coefficients kept per frame: the lowest [`FREQ`] x [`FREQ`] frequencies
/// without the constant one.
const FREQ: usize = 6;
pub(crate) const BASE: usize = FREQ * FREQ - 1;

/// One frame's appearance features.
pub(crate) type Frame = [f32; BASE];

/// A stretch of lip movement, as features ready to compare.
#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    /// Per frame: appearance with the clip's average removed.
    pub(crate) frames: Vec<Frame>,
}

impl Clip {
    /// From the raw features of consecutive frames. `None` when there are too few to compare.
    pub(crate) fn new(mut frames: Vec<Frame>) -> Option<Clip> {
        if frames.len() < 4 {
            return None;
        }
        let mut mean = [0f32; BASE];
        for frame in &frames {
            for (m, v) in mean.iter_mut().zip(frame) {
                *m += v;
            }
        }
        let n = frames.len() as f32;
        for frame in &mut frames {
            for (v, m) in frame.iter_mut().zip(&mean) {
                *v -= m / n;
            }
        }
        Some(Clip { frames })
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// How different two clips are: 0 for the same movement, growing with the difference.
    /// Dynamic time warping over the frames and their change from frame to frame, within a band
    /// (one clip may be up to about twice as slow as the other), averaged over the path.
    pub fn distance(&self, other: &Clip) -> f32 {
        let (a, b) = (&self.frames, &other.frames);
        let (n, m) = (a.len(), b.len());
        if n == 0 || m == 0 {
            return f32::INFINITY;
        }
        let band = (n.max(m) / 2).max(n.abs_diff(m) + 2);
        let (da, db) = (deltas(a), deltas(b));
        let cost = |i: usize, j: usize| -> f32 {
            let mut sum = 0f32;
            for k in 0..BASE {
                let (d, e) = (a[i][k] - b[j][k], da[i][k] - db[j][k]);
                sum += d * d + e * e;
            }
            sum.sqrt()
        };
        // two rows of the usual table; (cost so far, steps so far)
        let mut prev = vec![(f32::INFINITY, 0u32); m + 1];
        let mut row = vec![(f32::INFINITY, 0u32); m + 1];
        prev[0] = (0.0, 0);
        for i in 1..=n {
            row.fill((f32::INFINITY, 0));
            let centre = i * m / n;
            let (lo, hi) = (centre.saturating_sub(band).max(1), (centre + band).min(m));
            for j in lo..=hi {
                let best = [prev[j - 1], prev[j], row[j - 1]].into_iter().fold((f32::INFINITY, 0), |x, y| if y.0 < x.0 { y } else { x });
                if best.0.is_finite() {
                    row[j] = (best.0 + cost(i - 1, j - 1), best.1 + 1);
                }
            }
            std::mem::swap(&mut prev, &mut row);
        }
        let (total, steps) = prev[m];
        if steps == 0 {
            f32::INFINITY
        } else {
            total / steps as f32
        }
    }
}

/// The change around each frame (half the difference of its neighbours).
fn deltas(frames: &[Frame]) -> Vec<Frame> {
    (0..frames.len())
        .map(|i| {
            let (before, after) = (&frames[i.saturating_sub(1)], &frames[(i + 1).min(frames.len() - 1)]);
            let mut d = [0f32; BASE];
            for k in 0..BASE {
                d[k] = (after[k] - before[k]) * 0.5;
            }
            d
        })
        .collect()
}

/// The mouth picture with brightness and contrast taken out (zero mean, unit spread).
pub(crate) fn normalise(grid: &[u8]) -> [f32; GRID_W * GRID_H] {
    let mut out = [0f32; GRID_W * GRID_H];
    let mean = grid.iter().map(|&v| v as f32).sum::<f32>() / grid.len() as f32;
    let spread = (grid.iter().map(|&v| (v as f32 - mean).powi(2)).sum::<f32>() / grid.len() as f32).sqrt();
    // A flat picture (a covered lens) has no contrast to scale by.
    let scale = 1.0 / spread.max(4.0);
    for (o, &v) in out.iter_mut().zip(grid) {
        *o = (v as f32 - mean) * scale;
    }
    out
}

/// The low spatial frequencies of a normalised mouth picture.
pub(crate) fn features(picture: &[f32; GRID_W * GRID_H]) -> Frame {
    use std::f32::consts::PI;
    let mut out = [0f32; BASE];
    for u in 0..FREQ {
        for v in 0..FREQ {
            if u == 0 && v == 0 {
                continue;
            }
            let mut sum = 0f32;
            for y in 0..GRID_H {
                let cy = (PI * (y as f32 + 0.5) * u as f32 / GRID_H as f32).cos();
                for x in 0..GRID_W {
                    let cx = (PI * (x as f32 + 0.5) * v as f32 / GRID_W as f32).cos();
                    sum += picture[y * GRID_W + x] * cy * cx;
                }
            }
            out[u * FREQ + v - 1] = sum / ((GRID_W * GRID_H) as f32).sqrt();
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod testing {
    //! A drawn mouth: a dark ellipse on a face, whose opening and width follow a "word".

    use super::*;

    /// A tiny deterministic random source, so tests need no dependency.
    pub struct Random(pub u64);

    impl Random {
        pub fn next(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 40) as f32 / (1u64 << 24) as f32
        }
    }

    /// One frame: `open` and `wide` in 0..1, with `noise` grey levels of camera noise and the
    /// whole picture `light` grey levels brighter.
    pub fn mouth(open: f32, wide: f32, noise: f32, light: f32, random: &mut Random) -> Vec<u8> {
        let mut grid = vec![0u8; GRID_W * GRID_H];
        let (cx, cy) = (GRID_W as f32 / 2.0, GRID_H as f32 / 2.0);
        let (rx, ry) = (4.0 + 6.0 * wide, 0.6 + 5.0 * open);
        for y in 0..GRID_H {
            for x in 0..GRID_W {
                let (dx, dy) = ((x as f32 + 0.5 - cx) / rx, (y as f32 + 0.5 - cy) / ry);
                let inside = (1.0 - (dx * dx + dy * dy)).clamp(0.0, 1.0);
                let value = 150.0 - 110.0 * inside.sqrt() + light + (random.next() - 0.5) * 2.0 * noise;
                grid[y * GRID_W + x] = value.clamp(0.0, 255.0) as u8;
            }
        }
        grid
    }

    /// A word as (opening, width) key shapes; frames glide from one to the next.
    pub fn word(shapes: &[(f32, f32)], frames_per_shape: usize, noise: f32, light: f32, random: &mut Random) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for pair in shapes.windows(2) {
            for step in 0..frames_per_shape {
                let t = step as f32 / frames_per_shape as f32;
                let (open, wide) = (pair[0].0 + (pair[1].0 - pair[0].0) * t, pair[0].1 + (pair[1].1 - pair[0].1) * t);
                out.push(mouth(open, wide, noise, light, random));
            }
        }
        out
    }

    pub const REST: (f32, f32) = (0.05, 0.5);
    /// Three made-up words with different mouth movements, starting and ending at rest.
    pub const WORDS: [&[(f32, f32)]; 3] = [
        &[REST, (0.9, 0.4), (0.1, 0.2), (0.8, 0.9), REST],
        &[REST, (0.2, 1.0), (0.7, 0.1), (0.2, 0.9), (0.6, 0.3), REST],
        &[REST, (0.5, 0.0), (0.5, 1.0), REST],
    ];

    pub fn clip(pictures: &[Vec<u8>]) -> Clip {
        Clip::new(pictures.iter().map(|p| features(&normalise(p))).collect()).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    #[test]
    fn brightness_and_contrast_do_not_matter() {
        let mut random = Random(7);
        let dim = mouth(0.6, 0.5, 0.0, 0.0, &mut random);
        let bright = mouth(0.6, 0.5, 0.0, 60.0, &mut random);
        let (a, b) = (features(&normalise(&dim)), features(&normalise(&bright)));
        let difference: f32 = a.iter().zip(&b).map(|(x, y)| (x - y).abs()).sum();
        assert!(difference < 0.05, "{difference}");
        // while another mouth shape is clearly different
        let closed = features(&normalise(&mouth(0.1, 0.5, 0.0, 0.0, &mut random)));
        let other: f32 = a.iter().zip(&closed).map(|(x, y)| (x - y).abs()).sum();
        assert!(other > 20.0 * difference.max(0.01), "{other}");
    }

    #[test]
    fn the_same_word_is_close_at_any_speed() {
        let mut random = Random(1);
        let slow = clip(&word(WORDS[0], 9, 3.0, 0.0, &mut random));
        let fast = clip(&word(WORDS[0], 5, 3.0, 20.0, &mut random));
        let other = clip(&word(WORDS[1], 6, 3.0, 0.0, &mut random));
        let (same, different) = (slow.distance(&fast), slow.distance(&other));
        assert!(same * 2.0 < different, "same {same}, different {different}");
        assert!(slow.distance(&slow) < 1e-4);
        assert!((slow.distance(&other) - other.distance(&slow)).abs() < 0.2 * different);
    }

    #[test]
    fn too_short_to_be_a_clip() {
        assert!(Clip::new(vec![[0.0; BASE]; 3]).is_none());
    }
}
