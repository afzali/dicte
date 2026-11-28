//! Transcribing audio files: decoding (any common format), cutting at quiet points, recognising
//! the pieces on several threads, and writing the result as text or Markdown.
//!
//! The file is decoded as a stream and cut into pieces of about a minute while it is read, so a
//! two-hour recording never sits in memory whole; workers take pieces as they come.

use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use anyhow::{anyhow, Context, Result};
use crossbeam_channel::bounded;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::engine::{Engine, Segment, SessionOptions};
use crate::resample::Resampler;
use crate::SAMPLE_RATE;

/// File extensions offered in the file picker.
pub const AUDIO_EXTENSIONS: &[&str] = &["mp3", "wav", "m4a", "mp4", "aac", "flac", "ogg", "oga", "mka", "mkv", "webm", "caf", "aiff", "aif"];

const SR: usize = SAMPLE_RATE as usize;
/// Pieces are cut near this length, at the quietest moment within `CUT_WINDOW` of it.
const PIECE: usize = 60 * SR;
const CUT_WINDOW: usize = 8 * SR;

/// The length of a recording in seconds, if the file says (most formats do).
pub fn duration(path: &Path) -> Option<f64> {
    let (format, track_id) = open(path).ok()?;
    let track = format.tracks().iter().find(|t| t.id == track_id)?;
    let frames = track.codec_params.n_frames? as f64;
    let rate = track.codec_params.sample_rate? as f64;
    Some(frames / rate)
}

fn open(path: &Path) -> Result<(Box<dyn symphonia::core::formats::FormatReader>, u32)> {
    let file = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(&hint, stream, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| anyhow!("{}: not an audio file Dicte can read ({e})", path.display()))?;
    let format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL)
        .ok_or_else(|| anyhow!("{}: no audio track", path.display()))?;
    let id = track.id;
    Ok((format, id))
}

/// Decodes `path` to 16 kHz mono and hands it out in pieces cut at quiet moments:
/// `on_piece(start sample, audio)`. Returns the total number of samples.
pub fn decode_pieces(path: &Path, cancel: &AtomicBool, mut on_piece: impl FnMut(usize, Vec<f32>)) -> Result<usize> {
    let (mut format, track_id) = open(path)?;
    let track = format.tracks().iter().find(|t| t.id == track_id).ok_or_else(|| anyhow!("no audio track"))?;
    let rate = track.codec_params.sample_rate.ok_or_else(|| anyhow!("{}: unknown sample rate", path.display()))?;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| anyhow!("{}: this audio format is not supported ({e})", path.display()))?;
    let mut resampler = Resampler::new(rate, SAMPLE_RATE);
    let mut buffer: Vec<f32> = Vec::new(); // 16 kHz audio not yet handed out
    let mut start = 0usize; // sample at buffer[0]
    let mut mono: Vec<f32> = Vec::new();
    let mut samples: Option<SampleBuffer<f32>> = None;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(anyhow!("cancelled"));
        }
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(SymphoniaError::ResetRequired) => break,
            Err(e) => return Err(anyhow!("cannot read {}: {e}", path.display())),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue, // a damaged packet: skip it
            Err(e) => return Err(anyhow!("cannot decode {}: {e}", path.display())),
        };
        let spec = *decoded.spec();
        let channels = spec.channels.count().max(1);
        let sb = samples.get_or_insert_with(|| SampleBuffer::new(decoded.capacity() as u64, spec));
        if sb.capacity() < decoded.capacity() * channels {
            *sb = SampleBuffer::new(decoded.capacity() as u64, spec);
        }
        sb.copy_interleaved_ref(decoded);
        mono.clear();
        mono.extend(sb.samples().chunks(channels).map(|c| c.iter().sum::<f32>() / channels as f32));
        resampler.process(&mono, &mut buffer);

        while buffer.len() >= PIECE + CUT_WINDOW {
            let cut = quietest(&buffer, PIECE - CUT_WINDOW, PIECE + CUT_WINDOW);
            let rest = buffer.split_off(cut);
            on_piece(start, std::mem::replace(&mut buffer, rest));
            start += cut;
        }
    }
    let total = start + buffer.len();
    if !buffer.is_empty() {
        on_piece(start, buffer);
    }
    Ok(total)
}

/// The sample in `x[from..to]` at the centre of the quietest 300 ms.
fn quietest(x: &[f32], from: usize, to: usize) -> usize {
    let win = SR * 3 / 10;
    let step = SR / 50;
    let to = to.min(x.len().saturating_sub(win));
    let mut best = (f32::MAX, (from + to) / 2);
    let mut i = from;
    while i < to {
        let energy: f32 = x[i..i + win].iter().map(|v| v * v).sum();
        if energy < best.0 {
            best = (energy, i + win / 2);
        }
        i += step;
    }
    best.1
}

/// Transcribes a file with `workers` threads sharing one engine. `progress(seconds done,
/// seconds in total if known)` is called as pieces finish. Segments come back in order.
pub fn transcribe_file(
    engine: &dyn Engine,
    path: &Path,
    options: &SessionOptions,
    workers: usize,
    cancel: &AtomicBool,
    progress: &(dyn Fn(f64, Option<f64>) + Sync),
) -> Result<Vec<Segment>> {
    let total = duration(path);
    let workers = workers.max(1);
    let (tx, rx) = bounded::<(usize, usize, Vec<f32>)>(workers * 2);
    let results: Mutex<Vec<(usize, Vec<Segment>)>> = Mutex::new(Vec::new());
    let done = Mutex::new(0f64);

    let decoded = std::thread::scope(|scope| {
        for _ in 0..workers {
            let rx = rx.clone();
            let (results, done) = (&results, &done);
            scope.spawn(move || {
                for (index, start, pcm) in rx {
                    if cancel.load(Ordering::Relaxed) {
                        continue;
                    }
                    let offset = start as f32 / SAMPLE_RATE as f32;
                    let mut segments = Vec::new();
                    for mut s in engine.transcribe(&pcm, options) {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        s.start += offset;
                        s.end += offset;
                        for w in &mut s.words {
                            w.start += offset;
                            w.end += offset;
                        }
                        segments.push(s);
                    }
                    results.lock().unwrap().push((index, segments));
                    let seconds = {
                        let mut d = done.lock().unwrap();
                        *d += pcm.len() as f64 / SAMPLE_RATE as f64;
                        *d
                    };
                    progress(seconds, total);
                }
            });
        }
        drop(rx);
        let mut index = 0;
        let decoded = decode_pieces(path, cancel, |start, pcm| {
            let _ = tx.send((index, start, pcm));
            index += 1;
        });
        drop(tx);
        decoded
    });
    if cancel.load(Ordering::Relaxed) {
        return Err(anyhow!("cancelled"));
    }
    decoded?;
    let mut results = results.into_inner().unwrap();
    results.sort_by_key(|(i, _)| *i);
    Ok(results.into_iter().flat_map(|(_, s)| s).collect())
}

/// Decodes a whole file to 16 kHz mono (for finding the speakers, which needs all of it).
pub fn decode_all(path: &Path, cancel: &AtomicBool) -> Result<Vec<f32>> {
    let mut all = Vec::new();
    decode_pieces(path, cancel, |_, pcm| all.extend(pcm))?;
    Ok(all)
}

/// Gives each sentence its speaker (`speaker_at(seconds)`), splitting a sentence where the
/// speaker changes between its words. A split sentence's text is rebuilt from its words.
pub fn split_by_speaker(segments: Vec<Segment>, speaker_at: impl Fn(f32) -> Option<u32>) -> Vec<(Segment, Option<u32>)> {
    let mut out = Vec::new();
    for s in segments {
        if s.words.is_empty() {
            let who = speaker_at((s.start + s.end) / 2.0);
            out.push((s, who));
            continue;
        }
        let who: Vec<Option<u32>> = s.words.iter().map(|w| speaker_at((w.start + w.end) / 2.0)).collect();
        if who.iter().all(|w| *w == who[0]) {
            out.push((s, who[0]));
            continue;
        }
        let mut i = 0;
        while i < s.words.len() {
            let mut j = i;
            while j < s.words.len() && who[j] == who[i] {
                j += 1;
            }
            let words = s.words[i..j].to_vec();
            let text = words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
            out.push((Segment { start: words[0].start, end: words[words.len() - 1].end, text, words }, who[i]));
            i = j;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_sentences_where_the_speaker_changes() {
        use crate::engine::RecognizedWord;
        let w = |t: &str, a: f32| RecognizedWord { text: t.into(), confidence: 1.0, start: a, end: a + 0.4 };
        let s = Segment { start: 0.0, end: 2.4, text: "Are you there? Yes I am.".into(), words: vec![w("Are", 0.0), w("you", 0.5), w("there?", 1.0), w("Yes", 1.5), w("I", 1.8), w("am.", 2.0)] };
        let out = split_by_speaker(vec![s.clone()], |t| Some(if t < 1.45 { 0 } else { 1 }));
        assert_eq!(out.len(), 2);
        assert_eq!((out[0].0.text.as_str(), out[0].1), ("Are you there?", Some(0)));
        assert_eq!((out[1].0.text.as_str(), out[1].1), ("Yes I am.", Some(1)));
        assert_eq!(out[1].0.start, 1.5);
        // one speaker throughout: the sentence stays as it was
        let same = split_by_speaker(vec![s.clone()], |_| Some(2));
        assert_eq!(same, vec![(s, Some(2))]);
    }

    #[test]
    fn cuts_at_the_quietest_moment() {
        let mut x = vec![0.5f32; SR * 10];
        for v in &mut x[SR * 6..SR * 6 + SR / 2] {
            *v = 0.0;
        }
        let cut = quietest(&x, SR * 2, SR * 9);
        assert!(cut > SR * 6 && cut < SR * 6 + SR / 2, "{cut}");
    }

    #[test]
    fn decodes_a_wav_file_in_pieces() {
        // 3 s of a 440 Hz tone at 44.1 kHz stereo, written by hand as a WAV file
        let dir = std::env::temp_dir().join(format!("dicte-files-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tone.wav");
        let (rate, secs) = (44_100u32, 3u32);
        let n = rate * secs;
        let mut bytes = Vec::new();
        bytes.extend(b"RIFF");
        bytes.extend((36 + n * 4).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16u32.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(2u16.to_le_bytes());
        bytes.extend(rate.to_le_bytes());
        bytes.extend((rate * 4).to_le_bytes());
        bytes.extend(4u16.to_le_bytes());
        bytes.extend(16u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend((n * 4).to_le_bytes());
        for i in 0..n {
            let v = ((i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 8000.0) as i16;
            bytes.extend(v.to_le_bytes());
            bytes.extend(v.to_le_bytes());
        }
        std::fs::write(&path, bytes).unwrap();
        assert!((duration(&path).unwrap() - 3.0).abs() < 0.01);
        let mut got = Vec::new();
        let total = decode_pieces(&path, &AtomicBool::new(false), |start, pcm| got.push((start, pcm.len()))).unwrap();
        assert!((total as i64 - (3 * SR) as i64).abs() < 64, "{total}");
        assert_eq!(got.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}
