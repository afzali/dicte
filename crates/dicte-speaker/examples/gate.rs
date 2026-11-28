//! Tunes the live filter on LibriSpeech: a user dictates while another person talks nearby.
//!
//!     cargo run --release -p dicte-speaker --example gate -- <LibriSpeech/test-clean> <speaker models>
//!
//! Each trial enrolls one speaker from ~20 s of their speech, then streams a conversation through
//! the gate: the user's sentences, the other person's sentences between them (6 dB quieter, as if
//! further away), and some of the user's sentences with the other person talking underneath.
//! Every 0.4 s of each sentence stands in for a word.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use dicte_speaker::{Gate, Strictness, VoiceModel};

const SR: usize = 16000;

fn load(path: &Path) -> Vec<f32> {
    use symphonia::core::{audio::SampleBuffer, codecs::DecoderOptions, formats::FormatOptions, io::MediaSourceStream, meta::MetadataOptions, probe::Hint};
    let mss = MediaSourceStream::new(Box::new(std::fs::File::open(path).unwrap()), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("flac");
    let mut format = symphonia::default::get_probe().format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default()).unwrap().format;
    let track = format.default_track().unwrap().clone();
    let mut dec = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()).unwrap();
    let mut out = Vec::new();
    while let Ok(p) = format.next_packet() {
        let buf = dec.decode(&p).unwrap();
        let mut sb = SampleBuffer::<f32>::new(buf.capacity() as u64, *buf.spec());
        sb.copy_interleaved_ref(buf);
        out.extend_from_slice(sb.samples());
    }
    out
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut chapters: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).collect();
    chapters.sort();
    for c in chapters {
        let mut f: Vec<_> = std::fs::read_dir(&c).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "flac")).collect();
        f.sort();
        out.extend(f);
    }
    out
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let root = PathBuf::from(&args[1]);
    let model = Arc::new(VoiceModel::load(Path::new(&args[2])).unwrap());
    let mut speakers: Vec<PathBuf> = std::fs::read_dir(&root).unwrap().flatten().map(|e| e.path()).collect();
    speakers.sort();
    let thresholds = [0.15f32, 0.2, 0.25, 0.3, 0.33, 0.36, 0.4];
    // per threshold: user words kept (alone), user words kept (with someone underneath), other words dropped
    let mut stats = vec![[0usize; 3]; thresholds.len()];
    let (mut n_user, mut n_mixed, mut n_other) = (0usize, 0usize, 0usize);
    let trials = 20;
    for trial in 0..trials {
        let u = files(&speakers[trial * 2 % speakers.len()]);
        let o = files(&speakers[(trial * 2 + 1) % speakers.len()]);
        let mut enroll = Vec::new();
        let mut i = 0;
        while enroll.len() < 20 * SR {
            enroll.extend(load(&u[i]));
            i += 1;
        }
        let print = model.enroll(&enroll).unwrap().voiceprint;
        let gate = Gate::start(model.clone(), print, Strictness::Normal);
        let mut stream: Vec<f32> = Vec::new();
        let mut words: Vec<(f32, f32, u8)> = Vec::new(); // 0 user, 1 user over other, 2 other
        for k in 0..8 {
            let user = load(&u[i + k]);
            let other = load(&o[k]);
            let gain = rms(&user) / rms(&other).max(1e-6) * 0.5; // 6 dB quieter
            // the other person's sentence, then a short pause
            let start = stream.len();
            stream.extend(other.iter().map(|v| v * gain));
            push_words(&mut words, start, other.len(), 2);
            stream.extend(std::iter::repeat_n(0.0, SR / 2));
            // the user's sentence; every third one with the other person talking underneath
            let start = stream.len();
            let mut s = user.clone();
            let kind = if k % 3 == 2 {
                let under = load(&o[k + 10]);
                for (a, b) in s.iter_mut().zip(&under) {
                    *a += b * gain;
                }
                1
            } else {
                0
            };
            stream.extend(s.iter());
            push_words(&mut words, start, user.len(), kind);
            stream.extend(std::iter::repeat_n(0.0, SR / 2));
        }
        for chunk in stream.chunks(SR / 20) {
            gate.push(chunk);
        }
        gate.flush();
        let spans: Vec<(f32, f32)> = words.iter().map(|w| (w.0, w.1)).collect();
        let scores = gate.scores(&spans, Duration::from_secs(600));
        for (w, s) in words.iter().zip(&scores) {
            match w.2 {
                0 => n_user += 1,
                1 => n_mixed += 1,
                _ => n_other += 1,
            }
            for (t, st) in thresholds.iter().zip(stats.iter_mut()) {
                let keep = s.is_none_or(|s| s >= *t);
                match (w.2, keep) {
                    (0, true) => st[0] += 1,
                    (1, true) => st[1] += 1,
                    (2, false) => st[2] += 1,
                    _ => {}
                }
            }
        }
        eprint!(".");
    }
    println!("\n{trials} conversations: {n_user} words of the user alone, {n_mixed} with someone underneath, {n_other} of the other person");
    for (t, st) in thresholds.iter().zip(&stats) {
        println!(
            "threshold {t:.2}: user kept {:.1}% | user with someone underneath kept {:.1}% | other person dropped {:.1}%",
            st[0] as f32 * 100.0 / n_user as f32,
            st[1] as f32 * 100.0 / n_mixed.max(1) as f32,
            st[2] as f32 * 100.0 / n_other as f32
        );
    }
}

fn push_words(words: &mut Vec<(f32, f32, u8)>, start: usize, len: usize, kind: u8) {
    let w = SR * 2 / 5;
    let mut a = start;
    while a + w <= start + len {
        words.push((a as f32 / SR as f32, (a + w) as f32 / SR as f32, kind));
        a += w;
    }
}
