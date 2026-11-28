//! `dicte-cli <file.wav> [language ...]`  transcribe a recording
//! `dicte-cli --mic [language ...]`       transcribe the microphone until Enter is pressed
//! `dicte-cli --models`                   list the models that were found
//! `dicte-cli --download <id>`            fetch a model from the TinyASR repository
//! `dicte-cli --transcribe <file> [workers] [--timestamps] [--md] [--speakers] [language ...]`
//!                                        transcribe any audio file on several threads
//! `dicte-cli --only-me <reading.wav> <dictation.wav> [normal|strict]`
//!                                        dictate a recording keeping only one voice's words
//!
//! Handy for checking a model on your own voice without the desktop app.

use std::time::Instant;

use anyhow::{bail, Context, Result};
use dicte_core::engine::{Engine, EngineEvent, SessionOptions};
use dicte_core::resample::Resampler;
use dicte_core::{paths, SAMPLE_RATE};
use dicte_engine_tinyasr::TinyAsrEngine;

fn read_wav(path: &str) -> Result<Vec<f32>> {
    let mut reader = hound::WavReader::open(path).with_context(|| format!("cannot open {path}"))?;
    let spec = reader.spec();
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<_, _>>()?,
        hound::SampleFormat::Int => {
            let scale = (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader.samples::<i32>().map(|s| s.map(|v| v as f32 / scale)).collect::<Result<_, _>>()?
        }
    };
    let ch = spec.channels.max(1) as usize;
    let mono: Vec<f32> = samples.chunks(ch).map(|c| c.iter().sum::<f32>() / ch as f32).collect();
    let mut out = Vec::new();
    Resampler::new(spec.sample_rate, SAMPLE_RATE).process(&mono, &mut out);
    Ok(out)
}

fn print(events: Vec<EngineEvent>) {
    for e in events {
        match e {
            EngineEvent::Commit { text, words } => {
                let unsure: Vec<String> = words
                    .iter()
                    .filter(|w| w.is_uncertain())
                    .map(|w| format!("{} ({:.0}%)", w.text, w.confidence * 100.0))
                    .collect();
                if unsure.is_empty() {
                    println!("{text}");
                } else {
                    println!("{text}    [unsure: {}]", unsure.join(", "));
                }
            }
            EngineEvent::Language(l) => eprintln!("[language: {l}]"),
            EngineEvent::Partial(_) => {}
        }
    }
}

/// `--transcribe <file> [workers] [--timestamps] [--md] [--speakers] [language ...]`
fn transcribe(args: &[String], dirs: &[std::path::PathBuf], models: &[dicte_core::engine::ModelFile]) -> Result<()> {
    use dicte_core::files::{decode_all, split_by_speaker, transcribe_file};
    use dicte_core::transcript::{paragraphs, Layout, Line, Transcript};
    let Some(path) = args.first() else { bail!("usage: dicte-cli --transcribe <file> [workers] [--timestamps] [--md] [--speakers]") };
    let workers: usize = args.get(1).and_then(|w| w.parse().ok()).unwrap_or(2);
    let flag = |f: &str| args.iter().any(|a| a == f);
    let languages: Vec<String> = args.iter().skip(1).filter(|a| a.len() <= 3 && !a.starts_with('-') && a.parse::<usize>().is_err()).cloned().collect();
    let model = dicte_engine_tinyasr::default_model(&models).ok_or_else(|| anyhow::anyhow!("no model found"))?;
    // one thread per worker: the workers are the parallelism
    let engine = TinyAsrEngine::load(model, dirs, 1)?;
    let options = SessionOptions { languages, ..Default::default() };
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let started = Instant::now();
    let segments = transcribe_file(&engine, std::path::Path::new(path), &options, workers, &cancel, &|done, total| {
        match total {
            Some(t) => eprintln!("[{:.0}% of {:.0} s, {:.1} s elapsed]", 100.0 * done / t, t, started.elapsed().as_secs_f32()),
            None => eprintln!("[{done:.0} s done]"),
        }
    })?;
    let took = started.elapsed().as_secs_f32();
    let audio = segments.last().map_or(0.0, |s| s.end);
    let mut names = Vec::new();
    let pieces = if flag("--speakers") {
        let dir = dicte_core::speaker::find_models(dirs).ok_or_else(|| anyhow::anyhow!("no speaker models found"))?;
        let t = Instant::now();
        let pcm = decode_all(std::path::Path::new(path), &cancel)?;
        let found = dicte_core::speaker::diarize(&dir, &pcm, None)?;
        eprintln!("[{} speakers found in {:.1} s]", found.count, t.elapsed().as_secs_f32());
        names = (1..=found.count).map(|n| format!("Speaker {n}")).collect();
        split_by_speaker(segments, |t| found.at(t))
    } else {
        segments.into_iter().map(|s| (s, None)).collect()
    };
    let lines: Vec<Line> = pieces
        .iter()
        .map(|(s, speaker)| Line {
            start: s.start,
            end: s.end,
            text: s.text.clone(),
            speaker: *speaker,
            check: s.words.iter().filter(|w| w.is_uncertain()).map(|w| dicte_core::transcript::Check::new(w.text.clone(), None, Some(w.confidence))).collect(),
        })
        .collect();
    let t = Transcript { title: path.clone(), paragraphs: paragraphs(&lines), speakers: names, ..Default::default() };
    let layout = Layout { timestamps: flag("--timestamps"), speakers: true, marks: true, markdown: flag("--md"), persian_digits: false };
    print!("{}", t.write(&layout));
    eprintln!("[{audio:.0} s of audio in {took:.1} s with {workers} workers: {:.1}x real time]", audio / took.max(0.01));
    Ok(())
}

/// `--only-me <reading.wav> <dictation.wav> [normal|strict] [language ...]`: dictates a recording
/// as if it came from the microphone, keeping only the words in the voice of the reading.
fn only_me(args: &[String], dirs: &[std::path::PathBuf], models: &[dicte_core::engine::ModelFile]) -> Result<()> {
    use dicte_core::speaker::{find_models, Gate, Strictness, VoiceModel};
    let (Some(reading), Some(input)) = (args.first(), args.get(1)) else {
        bail!("usage: dicte-cli --only-me <reading.wav> <dictation.wav> [normal|strict] [language ...]")
    };
    let strictness = if args.iter().any(|a| a == "strict") { Strictness::Strict } else { Strictness::Normal };
    let languages = args[2..].iter().filter(|a| *a != "strict" && *a != "normal").cloned().collect();
    let dir = find_models(dirs).ok_or_else(|| anyhow::anyhow!("no speaker models found"))?;
    let voice = std::sync::Arc::new(VoiceModel::load(&dir)?);
    let enrolled = voice.enroll(&read_wav(reading)?)?;
    eprintln!("[voice: {:.0} s of speech, consistency {:.2}]", enrolled.speech_seconds, enrolled.consistency);
    let model = dicte_engine_tinyasr::default_model(&models).ok_or_else(|| anyhow::anyhow!("no model found"))?;
    let engine = TinyAsrEngine::load(model, dirs, 0)?;
    let mut session = engine.start(&SessionOptions { languages, ..Default::default() });
    let gate = Gate::start(voice, enrolled.voiceprint, strictness);
    let report = |events: Vec<EngineEvent>| {
        for e in events {
            if let EngineEvent::Commit { words, .. } = e {
                let spans: Vec<(f32, f32)> = words.iter().map(|w| (w.start, w.end)).collect();
                let scores = gate.scores(&spans, std::time::Duration::from_secs(10));
                let keep = gate.keep(&spans, std::time::Duration::from_secs(10));
                let line: Vec<String> = words
                    .iter()
                    .zip(keep.iter().zip(&scores))
                    .map(|(w, (k, s))| {
                        let s = s.map_or("-".into(), |s| format!("{s:.2}"));
                        if *k { format!("{} [{s}]", w.text) } else { format!("~~{}~~ [{s}]", w.text) }
                    })
                    .collect();
                println!("{}", line.join(" "));
            }
        }
    };
    let pcm = read_wav(input)?;
    for chunk in pcm.chunks(SAMPLE_RATE as usize / 20) {
        gate.push(chunk);
        report(session.push(chunk));
    }
    gate.flush();
    report(session.finish());
    Ok(())
}
fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dirs = paths::model_dirs();
    let models = dicte_engine_tinyasr::discover(&dirs);
    if args.first().map(String::as_str) == Some("--models") {
        for m in &models {
            println!("{}\t{}\t{:.1} MB", m.id, m.path.display(), m.size_bytes as f64 / 1e6);
        }
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("--download") {
        // Fetches a catalog model into the models folder.
        let Some(id) = args.get(1) else { bail!("usage: dicte-cli --download <model id>") };
        let dir = paths::default_models_dir();
        let mut last = 0;
        let path = dicte_engine_tinyasr::download(id, &dir, &mut |received, total| {
            let percent = received * 100 / total.max(1);
            if percent / 10 != last / 10 {
                eprintln!("[{percent}%]");
            }
            last = percent;
        })?;
        println!("{}", path.display());
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("--transcribe") {
        return transcribe(&args[1..], &dirs, &models);
    }
    if args.first().map(String::as_str) == Some("--only-me") {
        return only_me(&args[1..], &dirs, &models);
    }
    if args.first().map(String::as_str) == Some("--type") {
        // Types the given text into the focused window after a few seconds: for testing insertion.
        std::thread::sleep(std::time::Duration::from_secs(5));
        return dicte_platform::type_text(&args[1..].join(" "));
    }
    let Some(input) = args.first() else {
        bail!("usage: dicte-cli <file.wav> | --mic | --models  [language ...]");
    };
    let Some(model) = dicte_engine_tinyasr::default_model(&models) else {
        bail!("no model found; searched {dirs:?}");
    };
    let t = Instant::now();
    let engine = TinyAsrEngine::load(model, &dirs, 0)?;
    eprintln!("[model {} loaded in {:.2} s, languages {:?}]", model.id, t.elapsed().as_secs_f32(), engine.languages());
    // Arguments after the input: language codes, and keywords as +word (e.g. +Dicte).
    let languages = args[1..].iter().filter(|a| !a.starts_with('+')).cloned().collect();
    let keywords = args[1..].iter().filter_map(|a| a.strip_prefix('+')).map(String::from).collect();
    let mut options = SessionOptions { languages, keywords, ..Default::default() };
    if let Some(w) = std::env::var("DICTE_KEYWORD_WEIGHT").ok().and_then(|w| w.parse().ok()) {
        options.keyword_weight = w;
    }
    let mut session = engine.start(&options);

    if input == "--mic" {
        let (capture, audio) = dicte_core::audio::Capture::start("")?;
        eprintln!("[listening on {:?}; press Enter to stop]", capture.device_name);
        let (stop_tx, stop_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = std::io::stdin().read_line(&mut String::new());
            let _ = stop_tx.send(());
        });
        while stop_rx.try_recv().is_err() {
            if let Ok(chunk) = audio.recv_timeout(std::time::Duration::from_millis(100)) {
                print(session.push(&chunk.pcm));
            }
        }
        drop(capture);
        print(session.finish());
        return Ok(());
    }

    let pcm = read_wav(input)?;
    let seconds = pcm.len() as f32 / SAMPLE_RATE as f32;
    let t = Instant::now();
    // Fed in 100 ms pieces, as the microphone would deliver it.
    for piece in pcm.chunks(SAMPLE_RATE as usize / 10) {
        print(session.push(piece));
    }
    print(session.finish());
    let took = t.elapsed().as_secs_f32();
    eprintln!("[{seconds:.1} s of audio in {took:.2} s, {:.1}x real time]", seconds / took);
    Ok(())
}
