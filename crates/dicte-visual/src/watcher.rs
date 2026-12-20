//! Cutting one stretch of lip movement out of a stream of camera frames.

use std::collections::VecDeque;

use crate::{features, normalise, Clip, Frame, GRID_H, GRID_W};

/// Frames kept from before the movement was noticed, so its beginning is not lost.
const LEAD_MS: u64 = 200;
/// This long without movement ends a clip.
const QUIET_MS: u64 = 450;
/// A shorter movement is a twitch, not a word.
const SHORTEST_MS: u64 = 250;
/// A longer one is talking, not a command.
const LONGEST_MS: u64 = 4000;
/// Movement must be this many times the resting level, and at least [`FLOOR`], to count.
const RATIO: f32 = 2.5;
const FLOOR: f32 = 0.15;
/// Frames after a face comes into view that only settle the resting level.
const SETTLE_FRAMES: u8 = 8;

/// What a frame brought.
#[derive(Clone, Debug, PartialEq)]
pub enum Watch {
    /// The mouth started moving.
    Started,
    /// The movement ended: here it is.
    Clip(Clip),
    /// The movement ended but is nothing to compare: too short, too long, or the face left.
    Dropped,
}

/// Follows the mouth frame by frame and hands out a [`Clip`] whenever it moved and came to rest.
#[derive(Debug, Default)]
pub struct Watcher {
    /// The features of the last two frames, newest last.
    previous: VecDeque<Frame>,
    /// How much the picture changes from frame to frame while the mouth is at rest (camera
    /// noise, small head movements); follows the quiet frames slowly.
    rest: f32,
    /// Recent frames while nothing is happening: (time, features).
    lead: VecDeque<(u64, Frame)>,
    /// The movement being recorded.
    clip: Vec<Frame>,
    recording: bool,
    /// When the clip's first frame was taken, when movement was first seen, and last seen.
    started_at: u64,
    noticed_at: u64,
    moved_at: u64,
    /// Frames seen since the face came into view, up to [`SETTLE_FRAMES`].
    settled: u8,
    /// Frames of movement among the latest ones, to start only on a run of them.
    run: u8,
    /// How much the mouth moved in the latest frame, for display.
    motion: f32,
}

impl Watcher {
    pub fn new() -> Watcher {
        Watcher::default()
    }

    /// Movement in the latest frame, in units of the resting level: about 1 at rest, several
    /// times that while the mouth moves. 0 until the resting level is known.
    pub fn motion(&self) -> f32 {
        if self.settled < SETTLE_FRAMES {
            0.0
        } else {
            self.motion / self.rest.max(FLOOR / RATIO)
        }
    }

    pub fn is_recording(&self) -> bool {
        self.recording
    }

    /// Takes the mouth picture of one frame ([`GRID_W`] x [`GRID_H`] grey values, row by row),
    /// or `None` when no face is in view, taken at `at_ms` on any steady clock.
    pub fn push(&mut self, grid: Option<&[u8]>, at_ms: u64) -> Option<Watch> {
        let Some(grid) = grid.filter(|g| g.len() == GRID_W * GRID_H) else {
            // Without a face there is nothing to follow; a movement under way is lost.
            self.previous.clear();
            self.settled = 0;
            self.lead.clear();
            self.run = 0;
            self.motion = 0.0;
            return self.recording.then(|| {
                self.stop();
                Watch::Dropped
            });
        };
        let frame = features(&normalise(grid));
        // Change is measured on the features, where camera noise has averaged out, and against
        // the frame before the last, so a slow movement still adds up.
        let motion = match self.previous.front() {
            Some(before) => frame.iter().zip(before).map(|(a, b)| (a - b) * (a - b)).sum::<f32>().sqrt(),
            None => 0.0,
        };
        if self.previous.len() == 2 {
            self.previous.pop_front();
        }
        self.previous.push_back(frame);
        self.motion = motion;
        if self.settled < SETTLE_FRAMES {
            // A face just came into view: learn what "at rest" looks like before judging.
            if self.settled >= 2 {
                self.rest = if self.settled == 2 { motion } else { self.rest + (motion - self.rest) * 0.3 };
            }
            self.settled += 1;
            return None;
        }
        let moving = motion > (self.rest * RATIO).max(FLOOR);

        if !self.recording {
            // The resting level comes down quickly and goes up slowly, so that a movement does
            // not raise it but a noisier picture (less light) eventually does.
            self.rest += (motion - self.rest) * if motion < self.rest { 0.2 } else { 0.02 };
            self.run = if moving { (self.run + 1).min(3) } else { self.run.saturating_sub(1) };
            self.lead.push_back((at_ms, frame));
            while self.lead.front().is_some_and(|(t, _)| t + LEAD_MS < at_ms) {
                self.lead.pop_front();
            }
            if self.run < 2 {
                return None;
            }
            self.recording = true;
            self.started_at = self.lead.front().map_or(at_ms, |(t, _)| *t);
            self.noticed_at = at_ms;
            self.moved_at = at_ms;
            self.clip = self.lead.drain(..).map(|(_, f)| f).collect();
            return Some(Watch::Started);
        }

        self.clip.push(frame);
        if moving {
            self.moved_at = at_ms;
        }
        if at_ms.saturating_sub(self.started_at) > LONGEST_MS {
            self.stop();
            return Some(Watch::Dropped);
        }
        if at_ms.saturating_sub(self.moved_at) < QUIET_MS {
            return None;
        }
        // Came to rest. The quiet tail is not part of the word, except a short piece of it.
        let moved_for = self.moved_at.saturating_sub(self.started_at);
        let total = at_ms.saturating_sub(self.started_at).max(1);
        let keep = (self.clip.len() as u64 * (moved_for + LEAD_MS).min(total) / total) as usize;
        let mut frames = std::mem::take(&mut self.clip);
        frames.truncate(keep.max(1));
        self.stop();
        Some(match Clip::new(frames) {
            Some(clip) if self.moved_at.saturating_sub(self.noticed_at) >= SHORTEST_MS => Watch::Clip(clip),
            _ => Watch::Dropped,
        })
    }

    fn stop(&mut self) {
        self.recording = false;
        self.clip.clear();
        self.lead.clear();
        self.run = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;

    /// Feeds pictures at 30 frames a second from `*clock`; returns what came out.
    fn feed(watcher: &mut Watcher, pictures: &[Vec<u8>], clock: &mut u64) -> Vec<Watch> {
        let mut out = Vec::new();
        for picture in pictures {
            *clock += 33;
            out.extend(watcher.push(Some(picture), *clock));
        }
        out
    }

    fn still(frames: usize, random: &mut Random) -> Vec<Vec<u8>> {
        (0..frames).map(|_| mouth(REST.0, REST.1, 3.0, 0.0, random)).collect()
    }

    #[test]
    fn a_still_face_gives_nothing() {
        let (mut watcher, mut random, mut clock) = (Watcher::new(), Random(3), 0);
        assert!(feed(&mut watcher, &still(120, &mut random), &mut clock).is_empty());
        assert!(watcher.motion() < RATIO, "{}", watcher.motion());
    }

    #[test]
    fn cuts_out_a_word_between_two_rests() {
        let (mut watcher, mut random, mut clock) = (Watcher::new(), Random(4), 0);
        feed(&mut watcher, &still(30, &mut random), &mut clock);
        let spoken = word(WORDS[0], 7, 3.0, 0.0, &mut random);
        let mut events = feed(&mut watcher, &spoken, &mut clock);
        assert_eq!(events, vec![Watch::Started]);
        events = feed(&mut watcher, &still(30, &mut random), &mut clock);
        let [Watch::Clip(clip)] = events.as_slice() else {
            panic!("{events:?}");
        };
        // about the word's own length: the lead-in and a short tail, not the whole rest after it
        assert!(clip.len() >= spoken.len() - 4 && clip.len() <= spoken.len() + 14, "{} for {}", clip.len(), spoken.len());
        // and it is that word
        let (same, other) = (crate::testing::clip(&spoken), crate::testing::clip(&word(WORDS[1], 7, 3.0, 0.0, &mut random)));
        assert!(clip.distance(&same) * 2.0 < clip.distance(&other));
        // ready for the next one
        assert!(!watcher.is_recording());
        feed(&mut watcher, &word(WORDS[2], 7, 3.0, 0.0, &mut random), &mut clock);
        assert!(watcher.is_recording());
    }

    #[test]
    fn drops_a_twitch_a_speech_and_a_lost_face() {
        let (mut watcher, mut random, mut clock) = (Watcher::new(), Random(5), 0);
        feed(&mut watcher, &still(30, &mut random), &mut clock);
        // a twitch: three frames
        let twitch = word(&[REST, (0.8, 0.5), REST], 2, 3.0, 0.0, &mut random);
        let mut events = feed(&mut watcher, &twitch, &mut clock);
        events.extend(feed(&mut watcher, &still(30, &mut random), &mut clock));
        assert_eq!(events, vec![Watch::Started, Watch::Dropped]);
        // talking on and on
        let mut events = Vec::new();
        for _ in 0..6 {
            events.extend(feed(&mut watcher, &word(WORDS[1], 7, 3.0, 0.0, &mut random), &mut clock));
        }
        assert!(events.contains(&Watch::Dropped) && !events.iter().any(|e| matches!(e, Watch::Clip(_))));
        // the face leaves in the middle of a word
        feed(&mut watcher, &still(40, &mut random), &mut clock);
        assert_eq!(feed(&mut watcher, &word(WORDS[0], 7, 3.0, 0.0, &mut random)[..12], &mut clock), vec![Watch::Started]);
        assert_eq!(watcher.push(None, clock + 33), Some(Watch::Dropped));
        assert_eq!(watcher.push(None, clock + 66), None);
    }

    #[test]
    fn a_change_of_light_is_not_movement() {
        let (mut watcher, mut random, mut clock) = (Watcher::new(), Random(6), 0);
        feed(&mut watcher, &still(30, &mut random), &mut clock);
        let brighter: Vec<Vec<u8>> = (0..30).map(|i| mouth(REST.0, REST.1, 3.0, i as f32 * 2.0, &mut random)).collect();
        assert!(feed(&mut watcher, &brighter, &mut clock).is_empty());
    }
}
