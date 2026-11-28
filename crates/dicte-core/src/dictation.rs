//! The dictation worker: one background thread that owns the engine, opens the microphone when a
//! dictation starts, feeds the audio through the engine and reports what was recognised.

use std::thread::JoinHandle;
use std::time::Instant;

use crossbeam_channel::{select, unbounded, Receiver, Sender};

use crate::audio::Capture;
use crate::engine::{Engine, EngineEvent, RecognizedWord, SessionOptions};

/// What the worker reports to the host application. Called on the worker thread.
#[derive(Clone, Debug, PartialEq)]
pub enum DictationEvent {
    /// The microphone is open and audio is being recognised.
    Started,
    /// Loudness of the latest audio, 0..1.
    Level(f32),
    /// Text still being refined; replaces the previous one.
    Partial(String),
    /// A final sentence, and the words in it the model was unsure of.
    Commit { text: String, uncertain: Vec<String> },
    /// The recogniser is now working in this language.
    Language(String),
    /// The dictation ended. `text` is everything that was committed, joined with spaces.
    Finished { text: String, duration_ms: u64, cancelled: bool },
    /// Something went wrong; the dictation (if any) is over.
    Error(String),
}

enum Command {
    Start,
    Stop,
    Cancel,
    SetEngine(Option<Box<dyn Engine>>),
    SetOptions { session: SessionOptions, input_device: String },
    #[cfg(feature = "speaker")]
    SetFilter(Option<VoiceFilter>),
    Shutdown,
}

/// Keeps only the words spoken in the user's voice.
#[cfg(feature = "speaker")]
#[derive(Clone)]
pub struct VoiceFilter {
    pub model: std::sync::Arc<dicte_speaker::VoiceModel>,
    pub voiceprint: dicte_speaker::Voiceprint,
    pub strictness: dicte_speaker::Strictness,
}

/// Handle to the worker thread.
pub struct Dictation {
    tx: Sender<Command>,
    thread: Option<JoinHandle<()>>,
}

impl Dictation {
    pub fn spawn(on_event: impl Fn(DictationEvent) + Send + 'static) -> Dictation {
        let (tx, rx) = unbounded();
        let thread = std::thread::Builder::new()
            .name("dicte-dictation".into())
            .spawn(move || worker(rx, on_event))
            .expect("cannot start the dictation thread");
        Dictation { tx, thread: Some(thread) }
    }

    /// Replace the loaded model (takes effect after the current dictation, if one is running).
    pub fn set_engine(&self, engine: Option<Box<dyn Engine>>) {
        let _ = self.tx.send(Command::SetEngine(engine));
    }

    pub fn set_options(&self, session: SessionOptions, input_device: String) {
        let _ = self.tx.send(Command::SetOptions { session, input_device });
    }

    /// Keep only the user's words from the next dictation on (None: keep everything).
    #[cfg(feature = "speaker")]
    pub fn set_filter(&self, filter: Option<VoiceFilter>) {
        let _ = self.tx.send(Command::SetFilter(filter));
    }

    pub fn start(&self) {
        let _ = self.tx.send(Command::Start);
    }

    /// End the dictation and keep its text.
    pub fn stop(&self) {
        let _ = self.tx.send(Command::Stop);
    }

    /// End the dictation and throw its text away.
    pub fn cancel(&self) {
        let _ = self.tx.send(Command::Cancel);
    }
}

impl Drop for Dictation {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Cancel);
        let _ = self.tx.send(Command::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct State {
    engine: Option<Box<dyn Engine>>,
    session: SessionOptions,
    input_device: String,
    #[cfg(feature = "speaker")]
    filter: Option<VoiceFilter>,
}

fn worker(rx: Receiver<Command>, on_event: impl Fn(DictationEvent)) {
    let mut state = State {
        engine: None,
        session: SessionOptions::default(),
        input_device: String::new(),
        #[cfg(feature = "speaker")]
        filter: None,
    };
    let mut queued: Vec<Command> = Vec::new();
    loop {
        let cmd = if queued.is_empty() {
            match rx.recv() {
                Ok(c) => c,
                Err(_) => return,
            }
        } else {
            queued.remove(0)
        };
        match cmd {
            Command::Shutdown => return,
            Command::SetEngine(e) => state.engine = e,
            Command::SetOptions { session, input_device } => {
                state.session = session;
                state.input_device = input_device;
            }
            #[cfg(feature = "speaker")]
            Command::SetFilter(f) => state.filter = f,
            Command::Stop | Command::Cancel => {}
            Command::Start => {
                let Some(engine) = state.engine.as_deref() else {
                    on_event(DictationEvent::Error("no speech model is loaded".into()));
                    continue;
                };
                #[cfg(feature = "speaker")]
                let gate = state.filter.clone().map(|f| Gate::start(f.model, f.voiceprint, f.strictness));
                #[cfg(not(feature = "speaker"))]
                let gate: Option<Gate> = None;
                if let Err(e) = run(engine, &state.session, &state.input_device, gate, &rx, &mut queued, &on_event) {
                    on_event(DictationEvent::Error(format!("{e:#}")));
                }
            }
        }
    }
}

#[cfg(feature = "speaker")]
use dicte_speaker::Gate;

/// Stands in for the voice filter when it is not compiled in.
#[cfg(not(feature = "speaker"))]
struct Gate;

#[cfg(not(feature = "speaker"))]
impl Gate {
    fn push(&self, _: &[f32]) {}
    fn flush(&self) {}
    fn keep(&self, words: &[(f32, f32)], _: std::time::Duration) -> Vec<bool> {
        vec![true; words.len()]
    }
}

/// The part of a sentence the user said, by voice: other people's words are left out. With all
/// words kept the text stays as recognised; otherwise it is rebuilt from the kept words.
fn only_mine(gate: &Gate, text: String, words: Vec<RecognizedWord>) -> (String, Vec<RecognizedWord>) {
    if words.is_empty() {
        return (text, words);
    }
    let spans: Vec<(f32, f32)> = words.iter().map(|w| (w.start, w.end)).collect();
    let keep = gate.keep(&spans, std::time::Duration::from_millis(1500));
    if keep.iter().all(|k| *k) {
        return (text, words);
    }
    let kept: Vec<RecognizedWord> = words.into_iter().zip(&keep).filter(|(_, k)| **k).map(|(w, _)| w).collect();
    log::info!("voice filter: left out {} of {} words", keep.len() - kept.len(), keep.len());
    let text = kept.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
    (text, kept)
}

/// One dictation, from `Start` to `Stop`/`Cancel`. Commands that must wait until it is over are
/// pushed onto `queued`.
fn run(
    engine: &dyn Engine,
    options: &SessionOptions,
    input_device: &str,
    gate: Option<Gate>,
    rx: &Receiver<Command>,
    queued: &mut Vec<Command>,
    on_event: &impl Fn(DictationEvent),
) -> anyhow::Result<()> {
    let (capture, audio) = Capture::start(input_device)?;
    let mut session = engine.start(options);
    let started = Instant::now();
    let mut committed: Vec<String> = Vec::new();
    on_event(DictationEvent::Started);

    let handle = |events: Vec<EngineEvent>, committed: &mut Vec<String>| {
        for e in events {
            match e {
                EngineEvent::Commit { text, words } => {
                    let (text, words) = match &gate {
                        Some(gate) => only_mine(gate, text, words),
                        None => (text, words),
                    };
                    let text = text.trim().to_string();
                    if !text.is_empty() {
                        committed.push(text.clone());
                        let uncertain = words.iter().filter(|w| w.is_uncertain()).map(|w| w.text.clone()).collect();
                        on_event(DictationEvent::Commit { text, uncertain });
                    }
                }
                EngineEvent::Partial(t) => on_event(DictationEvent::Partial(t)),
                EngineEvent::Language(l) => on_event(DictationEvent::Language(l)),
            }
        }
    };

    let mut cancelled = false;
    loop {
        select! {
            recv(rx) -> cmd => match cmd {
                Ok(Command::Stop) => break,
                Ok(Command::Cancel) => { cancelled = true; break }
                Ok(Command::Start) => {}
                Ok(Command::Shutdown) | Err(_) => { cancelled = true; queued.push(Command::Shutdown); break }
                Ok(other) => queued.push(other),
            },
            recv(audio) -> chunk => match chunk {
                Ok(chunk) => {
                    on_event(DictationEvent::Level(chunk.level));
                    if let Some(gate) = &gate {
                        gate.push(&chunk.pcm);
                    }
                    handle(session.push(&chunk.pcm), &mut committed);
                }
                Err(_) => break, // the microphone went away
            },
        }
    }

    drop(capture);
    if !cancelled {
        // Audio that arrived while the last piece was being recognised.
        for chunk in audio.try_iter() {
            if let Some(gate) = &gate {
                gate.push(&chunk.pcm);
            }
            handle(session.push(&chunk.pcm), &mut committed);
        }
        if let Some(gate) = &gate {
            gate.flush();
        }
        handle(session.finish(), &mut committed);
    }
    on_event(DictationEvent::Partial(String::new()));
    on_event(DictationEvent::Finished {
        text: if cancelled { String::new() } else { committed.join(" ") },
        duration_ms: started.elapsed().as_millis() as u64,
        cancelled,
    });
    Ok(())
}
