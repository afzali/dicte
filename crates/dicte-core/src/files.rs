//! Transcribing audio files: decoding (any common format), cutting at quiet points, recognising
//! the pieces on several threads, and writing the result as text or Markdown.
//!
//! The file is decoded as a stream and cut into pieces of about a minute while it is read, so a
//! two-hour recording never sits in memory whole; workers take pieces as they come.
//!
//! Each piece is cut in the middle of a pause where there is one, and recognised with a few
//! seconds of the audio before and after it: the recogniser's voice detection has warmed up by
//! the time the piece starts, and a sentence running over the cut is heard whole on both sides.
//! Each word then belongs to the piece its middle falls in, so it is written once.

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
/// Pieces are cut near this length, in a pause within `CUT_WINDOW` of it.
const PIECE: usize = 60 * SR;
const CUT_WINDOW: usize = 15 * SR;
/// Audio before and after a piece that it is recognised with but whose words it does not keep.
const LEAD: usize = 4 * SR;
const TAIL: usize = 2 * SR;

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
            let cut = cut_point(&buffer, PIECE - CUT_WINDOW, PIECE + CUT_WINDOW);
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

/// Where to cut `x[from..to]`: the middle of its longest pause, a run of 20 ms frames no more
/// than 6 dB above the quietest tenth of the window (so it follows the background noise of
/// the recording); between pauses of the same length, the quieter. Without any, the quietest
/// 300 ms.
fn cut_point(x: &[f32], from: usize, to: usize) -> usize {
    let frame = SR / 50;
    let to = to.min(x.len());
    let n = to.saturating_sub(from) / frame;
    if n < 3 {
        return quietest(x, from, to);
    }
    let energy: Vec<f32> = (0..n).map(|k| x[from + k * frame..from + (k + 1) * frame].iter().map(|v| v * v).sum::<f32>() / frame as f32).collect();
    let mut sorted = energy.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let threshold = (sorted[n / 10] * 4.0).max(1e-9);
    let mut best: Option<(usize, f32, usize)> = None; // length, mean energy, middle sample
    let mut k = 0;
    while k < n {
        if energy[k] > threshold {
            k += 1;
            continue;
        }
        let mut j = k;
        while j < n && energy[j] <= threshold {
            j += 1;
        }
        let mean = energy[k..j].iter().sum::<f32>() / (j - k) as f32;
        let middle = from + (k + j) * frame / 2;
        if best.is_none_or(|(len, e, _)| j - k > len || (j - k == len && mean < e)) {
            best = Some((j - k, mean, middle));
        }
        k = j;
    }
    best.map_or_else(|| quietest(x, from, to), |(_, _, middle)| middle)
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

/// A piece on its way to a worker: `audio` is `lead` samples before the piece, the piece
/// (`len` samples from sample `start` of the file), and `tail` samples after it.
struct Job {
    index: usize,
    start: usize,
    len: usize,
    lead: usize,
    tail: usize,
    audio: Vec<f32>,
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
    let (tx, rx) = bounded::<Job>(workers * 2);
    let results: Mutex<Vec<(usize, Vec<Segment>)>> = Mutex::new(Vec::new());
    let done = Mutex::new(0f64);

    let decoded = std::thread::scope(|scope| {
        for _ in 0..workers {
            let rx = rx.clone();
            let (results, done) = (&results, &done);
            scope.spawn(move || {
                for job in rx {
                    if cancel.load(Ordering::Relaxed) {
                        continue;
                    }
                    let offset = (job.start - job.lead) as f32 / SAMPLE_RATE as f32;
                    // the piece's own stretch: words outside it belong to the pieces around it
                    let from = if job.lead == 0 { f32::MIN } else { job.start as f32 / SAMPLE_RATE as f32 };
                    let to = if job.tail == 0 { f32::MAX } else { (job.start + job.len) as f32 / SAMPLE_RATE as f32 };
                    let mut segments = Vec::new();
                    for mut s in engine.transcribe(&job.audio, options) {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        s.start += offset;
                        s.end += offset;
                        for w in &mut s.words {
                            w.start += offset;
                            w.end += offset;
                        }
                        segments.extend(keep_within(s, from, to));
                    }
                    results.lock().unwrap().push((job.index, segments));
                    let seconds = {
                        let mut d = done.lock().unwrap();
                        *d += job.len as f64 / SAMPLE_RATE as f64;
                        *d
                    };
                    progress(seconds, total);
                }
            });
        }
        drop(rx);
        // A piece waits for the next one, whose first seconds it is recognised with.
        let send = |(index, start, lead, piece): (usize, usize, Vec<f32>, Vec<f32>), tail: &[f32]| {
            let (len, lead_len) = (piece.len(), lead.len());
            let mut audio = lead;
            audio.extend_from_slice(&piece);
            audio.extend_from_slice(tail);
            let _ = tx.send(Job { index, start, len, lead: lead_len, tail: tail.len(), audio });
        };
        let mut pending: Option<(usize, usize, Vec<f32>, Vec<f32>)> = None;
        let mut index = 0;
        let decoded = decode_pieces(path, cancel, |start, pcm| {
            let lead = pending.as_ref().map(|(_, _, _, p)| p[p.len().saturating_sub(LEAD)..].to_vec()).unwrap_or_default();
            if let Some(previous) = pending.take() {
                send(previous, &pcm[..TAIL.min(pcm.len())]);
            }
            pending = Some((index, start, lead, pcm));
            index += 1;
        });
        if let Some(last) = pending.take() {
            send(last, &[]);
        }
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

/// The part of a sentence whose words have their middle in `from..to` (s); None if no word
/// does. A sentence cut short gets its text from the words it keeps.
fn keep_within(s: Segment, from: f32, to: f32) -> Option<Segment> {
    let inside = |a: f32, b: f32| (from..to).contains(&((a + b) / 2.0));
    if s.words.iter().all(|w| inside(w.start, w.end)) {
        return (!s.words.is_empty() || inside(s.start, s.end)).then_some(s);
    }
    let words: Vec<_> = s.words.into_iter().filter(|w| inside(w.start, w.end)).collect();
    let (first, last) = (words.first()?, words.last()?);
    let text = words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
    Some(Segment { start: first.start, end: last.end, text, words })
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

    /// A 16-bit WAV file, written by hand.
    fn write_wav(path: &Path, rate: u32, channels: u16, samples: &[i16]) {
        let n = samples.len() as u32;
        let mut bytes = Vec::new();
        bytes.extend(b"RIFF");
        bytes.extend((36 + n * 2).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16u32.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(channels.to_le_bytes());
        bytes.extend(rate.to_le_bytes());
        bytes.extend((rate * 2 * channels as u32).to_le_bytes());
        bytes.extend((2 * channels).to_le_bytes());
        bytes.extend(16u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend((n * 2).to_le_bytes());
        for v in samples {
            bytes.extend(v.to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }

    /// Hears a word wherever the audio is loud, except in its first half second (as voice
    /// detection that has not warmed up yet).
    struct Bursts;

    impl Engine for Bursts {
        fn name(&self) -> &str {
            "bursts"
        }
        fn languages(&self) -> Vec<String> {
            Vec::new()
        }
        fn start<'a>(&'a self, _: &SessionOptions) -> Box<dyn crate::engine::EngineSession + 'a> {
            unimplemented!()
        }
        fn transcribe<'a>(&'a self, pcm: &[f32], _: &SessionOptions) -> Box<dyn Iterator<Item = Segment> + 'a> {
            use crate::engine::RecognizedWord;
            let mut out = Vec::new();
            let mut i = 0;
            while i < pcm.len() {
                if pcm[i].abs() < 0.05 {
                    i += 1;
                    continue;
                }
                let mut j = i;
                while j < pcm.len() && pcm[j].abs() >= 0.05 {
                    j += 1;
                }
                if i >= SR / 2 {
                    let (a, b) = (i as f32 / SR as f32, j as f32 / SR as f32);
                    out.push(Segment { start: a, end: b, text: "w".into(), words: vec![RecognizedWord { text: "w".into(), confidence: 1.0, start: a, end: b }] });
                }
                i = j;
            }
            Box::new(out.into_iter())
        }
    }

    #[test]
    fn every_word_comes_out_once_across_the_cuts() {
        // 150 s: words of 0.3 s every 0.55 s from 1 s on, so the file is cut twice in a short pause
        let mut x = vec![0i16; 150 * SR];
        let mut starts = Vec::new();
        let mut t = SR;
        while t + SR * 3 / 10 < x.len() {
            for (k, v) in x[t..t + SR * 3 / 10].iter_mut().enumerate() {
                *v = if k % 2 == 0 { 10_000 } else { -10_000 };
            }
            starts.push(t as f32 / SR as f32);
            t += SR * 55 / 100;
        }
        let dir = std::env::temp_dir().join(format!("dicte-cuts-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("words.wav");
        write_wav(&path, SAMPLE_RATE, 1, &x);
        let mut cuts = 0;
        decode_pieces(&path, &AtomicBool::new(false), |_, _| cuts += 1).unwrap();
        assert!(cuts >= 2, "{cuts}");
        for workers in [1, 3] {
            let got = transcribe_file(&Bursts, &path, &SessionOptions::default(), workers, &AtomicBool::new(false), &|_, _| {}).unwrap();
            let heard: Vec<f32> = got.iter().flat_map(|s| s.words.iter().map(|w| w.start)).collect();
            assert_eq!(heard.len(), starts.len(), "{workers} workers");
            for (h, s) in heard.iter().zip(&starts) {
                assert!((h - s).abs() < 0.01, "{h} vs {s}");
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cuts_in_the_longest_pause() {
        // noise everywhere, a short dead-silent gap at 3 s and a long quiet pause at 7 s
        let mut x: Vec<f32> = (0..SR * 10).map(|i| if i % 2 == 0 { 0.3 } else { -0.3 }).collect();
        x[SR * 3..SR * 3 + SR / 10].fill(0.0);
        for v in &mut x[SR * 7..SR * 7 + SR] {
            *v *= 0.01;
        }
        let cut = cut_point(&x, SR, SR * 9);
        assert!(cut > SR * 7 + SR / 3 && cut < SR * 7 + SR * 2 / 3, "{cut}");
    }

    #[test]
    fn keeps_the_words_of_its_own_stretch() {
        use crate::engine::RecognizedWord;
        let w = |t: &str, a: f32| RecognizedWord { text: t.into(), confidence: 1.0, start: a, end: a + 0.4 };
        let s = Segment { start: 9.0, end: 11.4, text: "one two three four".into(), words: vec![w("one", 9.0), w("two", 9.6), w("three", 10.2), w("four", 11.0)] };
        let kept = keep_within(s.clone(), 0.0, 10.0).unwrap();
        assert_eq!((kept.text.as_str(), kept.start, kept.end), ("one two", 9.0, 10.0));
        assert_eq!(keep_within(s.clone(), 10.0, 20.0).unwrap().text, "three four");
        assert_eq!(keep_within(s.clone(), 0.0, 30.0), Some(s.clone()));
        assert_eq!(keep_within(s, 20.0, 30.0), None);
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
