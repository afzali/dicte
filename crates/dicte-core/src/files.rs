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
    denoise: bool,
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
                    let pcm = if denoise { crate::denoise::Denoiser::clean(&pcm) } else { pcm };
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

// ------------------------------------------------------------------ writing the result

/// How a transcript is written out.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// Each paragraph starts with its time («12:34»).
    pub timestamps: bool,
    /// Markdown (title, bold times) rather than plain text.
    pub markdown: bool,
    /// Persian digits in the time labels.
    pub persian_digits: bool,
    /// Title for Markdown output (usually the file name).
    pub title: String,
}

/// A sentence ready to be written: its processed text, start time, and the words to point out
/// with their suggestion (if any).
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub start: f32,
    pub end: f32,
    pub text: String,
    pub check: Vec<(String, Option<String>)>,
}

/// Paragraphs break at a pause longer than this (s), or once they are this long (s).
const PARAGRAPH_PAUSE: f32 = 2.0;
const PARAGRAPH_LENGTH: f32 = 40.0;

/// "12:34" or "1:02:03".
pub fn time_label(seconds: f32, persian_digits: bool) -> String {
    let s = seconds.max(0.0) as u64;
    let (h, m, sec) = (s / 3600, s / 60 % 60, s % 60);
    let label = if h > 0 { format!("{h}:{m:02}:{sec:02}") } else { format!("{m:02}:{sec:02}") };
    if persian_digits {
        label.chars().map(|c| c.to_digit(10).map_or(c, |d| char::from_u32('۰' as u32 + d).unwrap_or(c))).collect()
    } else {
        label
    }
}

/// Marks the words to check in a sentence: «خوم» → «خوم (خون؟)», or «خوم (؟)» without a suggestion.
fn mark(line: &Line, markdown: bool) -> String {
    let mut text = line.text.clone();
    let mut from = 0usize;
    for (word, suggestion) in &line.check {
        // the next whole-word occurrence (the words come in sentence order)
        let is_letter = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '\u{200c}');
        let found = text[from..].match_indices(word.as_str()).map(|(p, _)| p + from).find(|&p| {
            !is_letter(text[..p].chars().next_back()) && !is_letter(text[p + word.len()..].chars().next())
        });
        let Some(pos) = found else { continue };
        let end = pos + word.len();
        let persian = word.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c));
        let q = if persian { "؟" } else { "?" };
        let note = match suggestion {
            Some(s) => format!("{s}{q}"),
            None => q.to_string(),
        };
        let note = if markdown { format!(" *({note})*") } else { format!(" ({note})") };
        text.insert_str(end, &note);
        from = end + note.len();
    }
    text
}

/// Writes a transcript: paragraphs at pauses, optional time labels and Markdown.
pub fn write_transcript(lines: &[Line], layout: &Layout) -> String {
    let mut paragraphs: Vec<Vec<&Line>> = Vec::new();
    for line in lines {
        let new_paragraph = match paragraphs.last() {
            None => true,
            Some(p) => {
                let (first, last) = (p[0], p[p.len() - 1]);
                line.start - last.end > PARAGRAPH_PAUSE || line.start - first.start >= PARAGRAPH_LENGTH
            }
        };
        if new_paragraph {
            paragraphs.push(Vec::new());
        }
        paragraphs.last_mut().unwrap().push(line);
    }
    let mut out = String::new();
    if layout.markdown && !layout.title.is_empty() {
        out.push_str(&format!("# {}\n\n", layout.title));
    }
    for p in &paragraphs {
        let body = p.iter().map(|l| mark(l, layout.markdown)).collect::<Vec<_>>().join(" ");
        if layout.timestamps {
            let t = time_label(p[0].start, layout.persian_digits);
            if layout.markdown {
                out.push_str(&format!("**{t}**  {body}\n\n"));
            } else {
                out.push_str(&format!("[{t}] {body}\n\n"));
            }
        } else {
            out.push_str(&body);
            out.push_str("\n\n");
        }
    }
    out.trim_end().to_string() + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(start: f32, end: f32, text: &str) -> Line {
        Line { start, end, text: text.into(), check: Vec::new() }
    }

    #[test]
    fn time_labels() {
        assert_eq!(time_label(754.0, false), "12:34");
        assert_eq!(time_label(3723.0, false), "1:02:03");
        assert_eq!(time_label(754.0, true), "۱۲:۳۴");
    }

    #[test]
    fn paragraphs_break_at_long_pauses() {
        let lines = [line(0.0, 2.0, "One."), line(2.5, 4.0, "Two."), line(9.0, 10.0, "Three.")];
        let plain = Layout { timestamps: false, markdown: false, persian_digits: false, title: String::new() };
        assert_eq!(write_transcript(&lines, &plain), "One. Two.\n\nThree.\n");
        let timed = Layout { timestamps: true, ..plain.clone() };
        assert_eq!(write_transcript(&lines, &timed), "[00:00] One. Two.\n\n[00:09] Three.\n");
        let md = Layout { timestamps: true, markdown: true, title: "meeting.mp3".into(), ..plain };
        assert_eq!(write_transcript(&lines, &md), "# meeting.mp3\n\n**00:00**  One. Two.\n\n**00:09**  Three.\n");
    }

    #[test]
    fn words_to_check_are_marked() {
        let mut l = line(0.0, 1.0, "فشار خوم بالاست و دکتر آمد.");
        l.check = vec![("خوم".into(), Some("خون".into())), ("دکتر".into(), None)];
        let plain = Layout { timestamps: false, markdown: false, persian_digits: false, title: String::new() };
        assert_eq!(write_transcript(&[l.clone()], &plain), "فشار خوم (خون؟) بالاست و دکتر (؟) آمد.\n");
        let md = Layout { markdown: true, ..plain };
        assert_eq!(write_transcript(&[l], &md), "فشار خوم *(خون؟)* بالاست و دکتر *(؟)* آمد.\n");
    }

    #[test]
    fn marks_the_whole_word_in_order() {
        let mut l = line(0.0, 1.0, "there is the cat and the dog");
        l.check = vec![("the".into(), None)];
        let plain = Layout { timestamps: false, markdown: false, persian_digits: false, title: String::new() };
        // not inside "there"
        assert_eq!(write_transcript(&[l], &plain), "there is the (?) cat and the dog\n");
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
