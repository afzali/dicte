//! JNI bridge used by the Android app (`io.github.afzali.dicte.Native`).
//!
//! Handles are raw pointers passed to Kotlin as `Long`. The Kotlin side owns them and must close
//! every session before freeing the engine it came from.
//!
//! Recognition events travel back as one string, one event per line: `C<TAB>text` for a final
//! sentence, `P<TAB>text` for text still being refined, `L<TAB>code` for a language switch. A
//! final sentence is preceded by its words, `W<TAB>start<TAB>end<TAB>confidence<TAB>word` each
//! (seconds from the start of the session's audio), for pairing them with what the camera saw.
//!
//! Speakers: `voiceInit` points at the speaker models; `enroll` turns a reading into the user's
//! voiceprint; a session started with a voiceprint keeps only the user's words. Recordings are
//! transcribed by file jobs (`fileStart` / `filePoll`) that hand back a transcript as JSON.
//!
//! The draft (`draftNew` ...) holds dictated text before it is inserted, so it can be corrected by
//! voice or touch; see `dicte-command`.
//!
//! Lips (`lipsNew` ...): silent phrases the user recorded, matched against the mouth pictures the
//! camera sends frame by frame; see `dicte-visual`.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use dicte_core::config::{FilesConfig, Replacement, WritingConfig};
use dicte_core::engine::{Engine, EngineEvent, EngineSession, ModelFile, SessionOptions};
use dicte_core::speaker::{Gate, Strictness, VoiceModel, Voiceprint};
use dicte_core::text;
use dicte_core::transcript::{self, Check, Layout, Line, Transcript};
use dicte_engine_tinyasr::TinyAsrEngine;
use jni::objects::{JByteArray, JObject, JShortArray, JString};
use jni::sys::{jboolean, jfloat, jint, jlong, jstring};
use jni::JNIEnv;

struct Session {
    // Borrows the engine behind the handle it was started from; see the module note.
    inner: Box<dyn EngineSession + 'static>,
    scratch: Vec<i16>,
    pcm: Vec<f32>,
    /// Keeps only the user's words, when "only my voice" is on.
    gate: Option<Gate>,
}

fn encode(events: Vec<EngineEvent>, gate: Option<&Gate>) -> String {
    let clean = |t: &str| t.replace(['\n', '\r', '\t'], " ");
    events
        .into_iter()
        .map(|e| match e {
            EngineEvent::Commit { text, words } => {
                let (text, words) = match gate {
                    Some(g) => dicte_core::voice::only_mine(g, text, words),
                    None => (text, words),
                };
                let text = clean(&text);
                if text.is_empty() {
                    return String::new();
                }
                let mut lines: Vec<String> =
                    words.iter().map(|w| format!("W\t{:.3}\t{:.3}\t{:.2}\t{}", w.start, w.end, w.confidence, clean(&w.text))).collect();
                lines.push(format!("C\t{text}"));
                lines.join("\n")
            }
            EngineEvent::Partial(t) => format!("P\t{}", clean(&t)),
            EngineEvent::Language(code) => format!("L\t{}", clean(&code)),
        })
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

// ---- speakers

/// The `speaker` models folder (set by `voiceInit`) and the voice model, loaded on first need.
static SPEAKER_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);
static VOICE: Mutex<Option<Arc<VoiceModel>>> = Mutex::new(None);

fn voice_model() -> Option<Arc<VoiceModel>> {
    let mut voice = VOICE.lock().ok()?;
    if voice.is_none() {
        let dir = SPEAKER_DIR.lock().ok()?.clone()?;
        match VoiceModel::load(&dir) {
            Ok(m) => *voice = Some(Arc::new(m)),
            Err(e) => {
                log::error!("{e:#}");
                return None;
            }
        }
    }
    voice.clone()
}

fn speaker_dir() -> Option<PathBuf> {
    let dir = SPEAKER_DIR.lock().ok()?.clone()?;
    dicte_core::speaker::find_models(&[dir.parent()?.to_path_buf()]).or(Some(dir))
}

fn load_voiceprint(path: &str) -> Option<Voiceprint> {
    if path.is_empty() || !Path::new(path).is_file() {
        return None;
    }
    Voiceprint::load(Path::new(path)).ok()
}

fn keywords(text: &str) -> Vec<String> {
    text.lines().map(str::trim).filter(|k| !k.is_empty()).map(String::from).collect()
}

fn string(env: &mut JNIEnv, value: &JString) -> String {
    env.get_string(value).map(|s| s.into()).unwrap_or_default()
}

fn to_java(env: &mut JNIEnv, value: &str) -> jstring {
    env.new_string(value).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}

fn throw(env: &mut JNIEnv, message: &str) {
    let _ = env.throw_new("java/lang/RuntimeException", message);
}

/// Runs `body`, turning a panic into a Java exception instead of unwinding into the JVM.
fn guarded<T>(env: &mut JNIEnv, fallback: T, body: impl FnOnce(&mut JNIEnv) -> T) -> T {
    match catch_unwind(AssertUnwindSafe(|| body(env))) {
        Ok(v) => v,
        Err(_) => {
            throw(env, "the speech engine failed unexpectedly");
            fallback
        }
    }
}

/// Loads the model file at `model_path`; `silero_vad.onnx(.gz)` must sit in the same folder.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_load<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    model_path: JString<'l>,
    threads: jint,
) -> jlong {
    guarded(&mut env, 0, |env| {
        let path = PathBuf::from(string(env, &model_path));
        let dir = path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        let id = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let id = id.trim_end_matches(".gz").trim_end_matches(".tzf").to_string();
        let model = ModelFile { id, engine: dicte_engine_tinyasr::ENGINE_NAME.into(), path, size_bytes: 0 };
        match TinyAsrEngine::load(&model, &[dir], threads.max(0) as usize) {
            Ok(engine) => Box::into_raw(Box::new(engine)) as jlong,
            Err(e) => {
                throw(env, &format!("{e:#}"));
                0
            }
        }
    })
}

/// The languages to transcribe a file in, separated by commas (empty: automatic). `choice`:
/// "*" for the default (Persian if the model has it, otherwise `dictation`), "" for automatic,
/// or a code; `dictation`: the dictation language, "" for automatic.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_fileLanguages<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    engine: jlong,
    choice: JString<'l>,
    dictation: JString<'l>,
) -> jstring {
    if engine == 0 {
        return to_java(&mut env, "");
    }
    // SAFETY: as in `languages`.
    let engine = unsafe { &*(engine as *const TinyAsrEngine) };
    let choice = string(&mut env, &choice);
    let dictation: Vec<String> = string(&mut env, &dictation).split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
    let files = FilesConfig { language: (choice != "*").then_some(choice), ..Default::default() };
    let codes = files.languages(&engine.languages(), &dictation).join(",");
    to_java(&mut env, &codes)
}

/// Language codes of the loaded model, separated by commas.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_languages<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    engine: jlong,
) -> jstring {
    if engine == 0 {
        return to_java(&mut env, "");
    }
    // SAFETY: `engine` came from `load` and has not been freed (the Kotlin side's contract).
    let engine = unsafe { &*(engine as *const TinyAsrEngine) };
    let codes = engine.languages().join(",");
    to_java(&mut env, &codes)
}

/// Starts recognising. `languages` is a comma-separated list of codes (empty lets the model
/// pick); `keywords` holds words to favour, one per line.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_start<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    engine: jlong,
    languages: JString<'l>,
    keywords: JString<'l>,
    voiceprint: JString<'l>,
    strictness: jint,
) -> jlong {
    if engine == 0 {
        throw(&mut env, "no speech model is loaded");
        return 0;
    }
    guarded(&mut env, 0, |env| {
        let languages: Vec<String> =
            string(env, &languages).split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
        // SAFETY: as in `languages`. The session borrows the engine; extending that borrow to
        // 'static is sound because Kotlin closes every session before it frees the engine.
        let engine: &'static TinyAsrEngine = unsafe { &*(engine as *const TinyAsrEngine) };
        let keywords = self::keywords(&string(env, &keywords));
        let inner = engine.start(&SessionOptions { languages, keywords, ..Default::default() });
        // Only my voice: 1 normal, 2 strict; needs the voiceprint and the speaker models.
        let voiceprint = string(env, &voiceprint);
        let gate = match strictness {
            1 | 2 => load_voiceprint(&voiceprint).zip(voice_model()).map(|(print, model)| {
                Gate::start(model, print, if strictness == 2 { Strictness::Strict } else { Strictness::Normal })
            }),
            _ => None,
        };
        Box::into_raw(Box::new(Session { inner, scratch: Vec::new(), pcm: Vec::new(), gate })) as jlong
    })
}

/// Feeds `length` samples of 16 kHz mono 16-bit audio; returns the events they produced.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_push<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    session: jlong,
    samples: JShortArray<'l>,
    length: jint,
) -> jstring {
    if session == 0 {
        return to_java(&mut env, "");
    }
    let out = guarded(&mut env, String::new(), |env| {
        // SAFETY: `session` came from `start` and has not been closed.
        let session = unsafe { &mut *(session as *mut Session) };
        let available = env.get_array_length(&samples).unwrap_or(0).max(0) as usize;
        let n = (length.max(0) as usize).min(available);
        session.scratch.resize(n, 0);
        if n == 0 || env.get_short_array_region(&samples, 0, &mut session.scratch).is_err() {
            return String::new();
        }
        session.pcm.clear();
        session.pcm.extend(session.scratch.iter().map(|&s| s as f32 / 32768.0));
        if let Some(gate) = &session.gate {
            gate.push(&session.pcm);
        }
        encode(session.inner.push(&session.pcm), session.gate.as_ref())
    });
    to_java(&mut env, &out)
}

/// No more audio: returns the last events. The session must still be closed afterwards.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_finish<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    session: jlong,
) -> jstring {
    if session == 0 {
        return to_java(&mut env, "");
    }
    let out = guarded(&mut env, String::new(), |_| {
        // SAFETY: as in `push`.
        let session = unsafe { &mut *(session as *mut Session) };
        if let Some(gate) = &session.gate {
            gate.flush();
        }
        let events = session.inner.finish();
        encode(events, session.gate.as_ref())
    });
    to_java(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_closeSession<'l>(
    _env: JNIEnv<'l>,
    _this: JObject<'l>,
    session: jlong,
) {
    if session != 0 {
        // SAFETY: `session` came from `start`; Kotlin never uses it again after this call.
        drop(unsafe { Box::from_raw(session as *mut Session) });
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_free<'l>(_env: JNIEnv<'l>, _this: JObject<'l>, engine: jlong) {
    if engine != 0 {
        // SAFETY: `engine` came from `load`, all its sessions are closed, and it is not used again.
        drop(unsafe { Box::from_raw(engine as *mut TinyAsrEngine) });
    }
}

/// Prepares a dictated sentence: Persian writing rules, then the personal dictionary.
/// `rules` holds one rule per line (`spoken<TAB>written`); `flags` turns the writing rules on:
/// 1 half-space in verbs, 2 before suffixes, 4 Persian punctuation, 8 Persian digits.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_process<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    input: JString<'l>,
    rules: JString<'l>,
    flags: jint,
) -> jstring {
    let input = string(&mut env, &input);
    let rules = string(&mut env, &rules);
    let out = process(&input, &rules, flags);
    to_java(&mut env, &out)
}

// ---- the draft

/// A draft and the large deletion waiting for the user's confirmation, if any.
#[derive(Default)]
struct DraftState {
    draft: dicte_command::Draft,
    pending: Option<dicte_command::Command>,
}

/// What happened to a sentence, for Kotlin: `T` it became text, `E` a command changed the draft,
/// `L` the wake word alone (the next sentence is the command), `F` a large deletion waits for
/// confirmation, `H<TAB>name` a command for the keyboard itself (done, pause, resume, next,
/// previous, none), `U<TAB>reason<TAB>word<TAB>count` nothing was done (reason: unknown, missing,
/// ambiguous, target, choice, undo).
fn encode_outcome(state: &mut DraftState, outcome: dicte_command::Outcome) -> String {
    use dicte_command::{Command, Outcome, Unclear};
    state.pending = None;
    match outcome {
        Outcome::Text => "T".into(),
        Outcome::Edited => "E".into(),
        Outcome::Listening => "L".into(),
        Outcome::Confirm(command) => {
            state.pending = Some(command);
            "F".into()
        }
        Outcome::Host(command) => format!(
            "H\t{}",
            match command {
                Command::Done => "done",
                Command::Pause => "pause",
                Command::Resume => "resume",
                Command::Next => "next",
                Command::Previous => "previous",
                _ => "none",
            }
        ),
        Outcome::Unclear(unclear) => {
            let clean = |t: String| t.replace(['\n', '\r', '\t'], " ");
            match unclear {
                Unclear::NotUnderstood => "U\tunknown".into(),
                Unclear::NotFound(word) => format!("U\tmissing\t{}", clean(word)),
                Unclear::Ambiguous(word, count) => format!("U\tambiguous\t{}\t{count}", clean(word)),
                Unclear::NoTarget => "U\ttarget".into(),
                Unclear::NoSuchChoice => "U\tchoice".into(),
                Unclear::NothingToUndo => "U\tundo".into(),
            }
        }
    }
}

/// Runs `body` on the draft behind `handle`; `fallback` when the handle is null.
fn with_draft<T>(env: &mut JNIEnv, handle: jlong, fallback: T, body: impl FnOnce(&mut JNIEnv, &mut DraftState) -> T) -> T {
    if handle == 0 {
        return fallback;
    }
    // SAFETY: `handle` came from `draftNew` and was not freed; Kotlin uses a draft from one thread.
    let state = unsafe { &mut *(handle as *mut DraftState) };
    guarded(env, fallback, |env| body(env, state))
}

#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_draftNew<'l>(_env: JNIEnv<'l>, _this: JObject<'l>) -> jlong {
    Box::into_raw(Box::new(DraftState::default())) as jlong
}

#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_draftFree<'l>(_env: JNIEnv<'l>, _this: JObject<'l>, draft: jlong) {
    if draft != 0 {
        // SAFETY: `draft` came from `draftNew`; Kotlin never uses it again after this call.
        drop(unsafe { Box::from_raw(draft as *mut DraftState) });
    }
}

/// Takes one recognised sentence; `wake` holds the wake words, one per line.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_draftHear<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    draft: jlong,
    sentence: JString<'l>,
    wake: JString<'l>,
) -> jstring {
    let out = with_draft(&mut env, draft, String::new(), |env, state| {
        let (sentence, wake) = (string(env, &sentence), string(env, &wake));
        let wake: Vec<&str> = wake.lines().map(str::trim).filter(|w| !w.is_empty()).collect();
        let outcome = state.draft.hear(&sentence, &wake);
        encode_outcome(state, outcome)
    });
    to_java(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_draftText<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, draft: jlong) -> jstring {
    let out = with_draft(&mut env, draft, String::new(), |_, state| state.draft.text().to_string());
    to_java(&mut env, &out)
}

/// What the draft waits for: 0 dictation, 1 a command, 2 a word said again, 3 a confirmation.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_draftMode<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, draft: jlong) -> jint {
    with_draft(&mut env, draft, 0, |_, state| match () {
        _ if state.pending.is_some() => 3,
        _ if state.draft.is_respeaking() => 2,
        _ if state.draft.is_listening() => 1,
        _ => 0,
    })
}

/// The word under review, or -1.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_draftReviewed<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, draft: jlong) -> jint {
    with_draft(&mut env, draft, -1, |_, state| state.draft.reviewed().map_or(-1, |(word, _)| word as jint))
}

/// The next sentence is a command (the command button).
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_draftListen<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, draft: jlong) {
    with_draft(&mut env, draft, (), |_, state| {
        state.pending = None;
        state.draft.listen()
    })
}

/// Selects a word (a touch on it), without waiting for anything yet.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_draftSelect<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, draft: jlong, word: jint) {
    with_draft(&mut env, draft, (), |_, state| {
        state.pending = None;
        state.draft.cancel();
        state.draft.review(word.max(0) as usize, Vec::new())
    })
}

/// The next sentence replaces this word.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_draftRespeak<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, draft: jlong, word: jint) -> jboolean {
    with_draft(&mut env, draft, 0, |_, state| {
        state.pending = None;
        state.draft.respeak(word.max(0) as usize) as jboolean
    })
}

#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_draftDeleteWord<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, draft: jlong, word: jint) -> jboolean {
    with_draft(&mut env, draft, 0, |_, state| {
        state.pending = None;
        (word >= 0 && state.draft.delete_word(word as usize)) as jboolean
    })
}

/// Ends a review and any waiting (for a command, a word, a confirmation).
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_draftCancel<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, draft: jlong) {
    with_draft(&mut env, draft, (), |_, state| {
        state.pending = None;
        state.draft.cancel()
    })
}

/// Carries out the large deletion that was waiting; returns an outcome as `draftHear` does.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_draftConfirm<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, draft: jlong) -> jstring {
    let out = with_draft(&mut env, draft, String::new(), |_, state| match state.pending.take() {
        Some(command) => {
            let outcome = state.draft.confirm(&command);
            encode_outcome(state, outcome)
        }
        None => "U\tunknown".into(),
    });
    to_java(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_draftUndo<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, draft: jlong) -> jboolean {
    with_draft(&mut env, draft, 0, |_, state| {
        state.pending = None;
        state.draft.undo() as jboolean
    })
}

/// Empties the draft once its text was inserted.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_draftClear<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, draft: jlong) {
    with_draft(&mut env, draft, (), |_, state| *state = DraftState::default())
}

// ---- lips

/// Following the mouth, the user's recorded phrases and where they are kept, and the movement
/// that just ended, waiting to be recognised or recorded as an example.
struct LipsState {
    watcher: dicte_visual::Watcher,
    lexicon: dicte_visual::Lexicon,
    path: PathBuf,
    pending: Option<dicte_visual::Clip>,
}

impl LipsState {
    fn save(&self) {
        if let Err(e) = std::fs::write(&self.path, self.lexicon.to_bytes()) {
            log::error!("could not store the lip phrases: {e}");
        }
    }
}

/// Runs `body` on the lips behind `handle`. Frames come from the camera thread and the rest from
/// the main thread, hence the lock.
fn with_lips<T>(env: &mut JNIEnv, handle: jlong, fallback: T, body: impl FnOnce(&mut JNIEnv, &mut LipsState) -> T) -> T {
    if handle == 0 {
        return fallback;
    }
    // SAFETY: `handle` came from `lipsNew` and is never freed.
    let lips = unsafe { &*(handle as *const Mutex<LipsState>) };
    let Ok(mut state) = lips.lock() else {
        return fallback;
    };
    body(env, &mut state)
}

/// The phrases stored at `path` (none if the file is missing or unreadable). Lives as long as
/// the process.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_lipsNew<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, path: JString<'l>) -> jlong {
    let path = PathBuf::from(string(&mut env, &path));
    let lexicon = std::fs::read(&path).ok().and_then(|bytes| dicte_visual::Lexicon::from_bytes(&bytes)).unwrap_or_default();
    let state = LipsState { watcher: dicte_visual::Watcher::new(), lexicon, path, pending: None };
    Box::into_raw(Box::new(Mutex::new(state))) as jlong
}

/// One camera frame: the mouth picture (`dicte_visual::GRID_W` x `GRID_H` grey values), or an
/// empty array when no face is in view. Returns 0 nothing, 1 the mouth started moving, 2 a
/// movement ended and waits for `lipsRecognise` or `lipsRecord`, 3 a movement ended and was dropped.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_lipsPush<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    lips: jlong,
    grid: JByteArray<'l>,
    at_ms: jlong,
) -> jint {
    with_lips(&mut env, lips, 0, |env, state| {
        let grid = env.convert_byte_array(&grid).unwrap_or_default();
        match state.watcher.push((!grid.is_empty()).then_some(grid.as_slice()), at_ms.max(0) as u64) {
            None => 0,
            Some(dicte_visual::Watch::Started) => 1,
            Some(dicte_visual::Watch::Clip(clip)) => {
                state.pending = Some(clip);
                2
            }
            Some(dicte_visual::Watch::Dropped) => 3,
        }
    })
}

/// Movement in the latest frame: about 1 at rest, several times that while the mouth moves.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_lipsMotion<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, lips: jlong) -> jfloat {
    with_lips(&mut env, lips, 0.0, |_, state| state.watcher.motion())
}

/// Which phrase the movement that just ended was: `A<TAB>phrase<TAB>distance<TAB>next` when it
/// can safely be taken for it, `R<TAB>...` when that phrase is merely the nearest, empty when
/// there is no movement waiting or nothing was recorded yet.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_lipsRecognise<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, lips: jlong) -> jstring {
    let out = with_lips(&mut env, lips, String::new(), |_, state| {
        let Some(found) = state.pending.take().and_then(|clip| state.lexicon.recognise(&clip)) else {
            return String::new();
        };
        let phrase = found.phrase.replace(['\n', '\r', '\t'], " ");
        format!("{}\t{phrase}\t{:.2}\t{:.2}", if found.accepted { 'A' } else { 'R' }, found.distance, found.next)
    });
    to_java(&mut env, &out)
}

/// Records the movement that just ended as an example of `phrase`; returns how many examples
/// the phrase has now, or 0 when there was no movement waiting.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_lipsRecord<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, lips: jlong, phrase: JString<'l>) -> jint {
    with_lips(&mut env, lips, 0, |env, state| {
        let phrase = string(env, &phrase);
        let Some(clip) = state.pending.take().filter(|_| !phrase.trim().is_empty()) else {
            return 0;
        };
        let count = state.lexicon.add(&phrase, clip) as jint;
        state.save();
        count
    })
}

/// The recorded phrases, one per line: `phrase<TAB>examples`.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_lipsPhrases<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, lips: jlong) -> jstring {
    let out = with_lips(&mut env, lips, String::new(), |_, state| {
        state.lexicon.phrases().iter().map(|(phrase, count)| format!("{phrase}\t{count}")).collect::<Vec<_>>().join("\n")
    });
    to_java(&mut env, &out)
}

/// Forgets a phrase and its examples; an empty `phrase` forgets them all.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_lipsForget<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, lips: jlong, phrase: JString<'l>) {
    with_lips(&mut env, lips, (), |env, state| {
        let phrase = string(env, &phrase);
        if phrase.is_empty() {
            state.lexicon = dicte_visual::Lexicon::new();
        } else {
            state.lexicon.remove(&phrase);
        }
        state.save();
    })
}

fn parse_rules(rules: &str) -> Vec<Replacement> {
    rules
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(from, to)| Replacement { from: from.to_string(), to: to.to_string() })
        .collect()
}

fn writing(flags: i32) -> WritingConfig {
    WritingConfig {
        verb_zwnj: flags & 1 != 0,
        suffix_zwnj: flags & 2 != 0,
        persian_punctuation: flags & 4 != 0,
        persian_digits: flags & 8 != 0,
        suggestions: false,
    }
}

fn process(input: &str, rules: &str, flags: i32) -> String {
    text::process(input, &writing(flags), &parse_rules(rules))
}

/// Where the speaker models were unpacked (the folder holding `resnet34_int8.onnx`).
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_voiceInit<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, dir: JString<'l>) {
    let dir = PathBuf::from(string(&mut env, &dir));
    if let Ok(mut d) = SPEAKER_DIR.lock() {
        *d = Some(dir);
    }
}

/// Turns a reading (16 kHz mono 16-bit) into the user's voiceprint, saved at `path`. Returns
/// `consistency<TAB>seconds of speech`; throws when there is too little speech.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_enroll<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    samples: JShortArray<'l>,
    length: jint,
    path: JString<'l>,
) -> jstring {
    let path = string(&mut env, &path);
    let available = env.get_array_length(&samples).unwrap_or(0).max(0) as usize;
    let n = (length.max(0) as usize).min(available);
    let mut raw = vec![0i16; n];
    if n > 0 && env.get_short_array_region(&samples, 0, &mut raw).is_err() {
        throw(&mut env, "cannot read the recording");
        return std::ptr::null_mut();
    }
    let result = guarded(&mut env, Err("the speaker model failed".to_string()), |_| {
        let model = voice_model().ok_or_else(|| "the speaker recognition model could not be loaded".to_string())?;
        let pcm: Vec<f32> = raw.iter().map(|&s| s as f32 / 32768.0).collect();
        let e = model.enroll(&pcm).map_err(|e| format!("{e:#}"))?;
        e.voiceprint.save(Path::new(&path)).map_err(|e| format!("{e:#}"))?;
        Ok(format!("{:.2}\t{:.0}", e.consistency, e.speech_seconds))
    });
    match result {
        Ok(out) => to_java(&mut env, &out),
        Err(message) => {
            throw(&mut env, &message);
            std::ptr::null_mut()
        }
    }
}

// ---- transcribing a recording

enum JobState {
    /// Seconds done, seconds in all (0 if unknown), step: 0 recognising, 1 telling speakers apart.
    Running(f64, f64, i32),
    Done(String),
    Failed(String),
}

struct FileJob {
    state: Arc<Mutex<JobState>>,
    cancel: Arc<AtomicBool>,
}

/// What a file job needs besides the engine.
struct FileRequest {
    path: PathBuf,
    title: String,
    languages: Vec<String>,
    keywords: Vec<String>,
    rules: Vec<Replacement>,
    writing: WritingConfig,
    speakers: bool,
    voiceprint: String,
    me: String,
    /// "Speaker {n}" in the interface language.
    label: String,
}

fn run_file(engine: &TinyAsrEngine, r: &FileRequest, state: &Mutex<JobState>, cancel: &AtomicBool) -> anyhow::Result<String> {
    use dicte_core::files;
    let options = SessionOptions { languages: r.languages.clone(), keywords: r.keywords.clone(), ..Default::default() };
    let segments = files::transcribe_file(engine, &r.path, &options, 1, cancel, &|done, total| {
        if let Ok(mut s) = state.lock() {
            *s = JobState::Running(done, total.unwrap_or(0.0), 0);
        }
    })?;
    let duration = files::duration(&r.path).map(|d| d as f32).unwrap_or_else(|| segments.last().map_or(0.0, |s| s.end));
    let found = match speaker_dir().filter(|_| r.speakers) {
        Some(dir) => {
            if let Ok(mut s) = state.lock() {
                *s = JobState::Running(duration as f64, duration as f64, 1);
            }
            let me = load_voiceprint(&r.voiceprint).zip(voice_model());
            let pcm = files::decode_all(&r.path, cancel)?;
            match dicte_core::speaker::diarize(&dir, &pcm, me.as_ref().map(|(p, m)| (m.as_ref(), p))) {
                Ok(s) if s.count > 0 => Some(s),
                Ok(_) => None,
                Err(e) => {
                    log::error!("speakers: {e:#}");
                    None
                }
            }
        }
        None => None,
    };
    if cancel.load(Ordering::Relaxed) {
        anyhow::bail!("cancelled");
    }
    let pieces = match &found {
        Some(s) => files::split_by_speaker(segments, |t| s.at(t)),
        None => segments.into_iter().map(|s| (s, None)).collect(),
    };
    let marks: &[char] = &['.', ',', '،', '?', '؟', '!', ':', ';', '؛', '"', '«', '»'];
    let lines: Vec<Line> = pieces
        .into_iter()
        .map(|(s, speaker)| {
            let text = text::keyword_casing(&text::process(&s.text, &r.writing, &r.rules), &r.keywords);
            let check = s
                .words
                .iter()
                .filter(|w| w.is_uncertain())
                .map(|w| (text::process(&w.text, &r.writing, &[]).trim_matches(marks).to_string(), w.confidence))
                .filter(|(w, _)| !w.is_empty() && !r.keywords.iter().any(|k| k.eq_ignore_ascii_case(w)))
                .map(|(w, confidence)| Check::new(w, None, Some(confidence)))
                .collect();
            Line { start: s.start, end: s.end, text, speaker, check }
        })
        .filter(|l| !l.text.trim().is_empty())
        .collect();
    let mut names = Vec::new();
    let mut me = None;
    if let Some(s) = &found {
        let mut n = 0;
        for k in 0..s.count {
            if Some(k) == s.me {
                me = Some(k);
                names.push(r.me.clone());
            } else {
                n += 1;
                names.push(r.label.replace("{n}", &n.to_string()));
            }
        }
    }
    let created = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let t = Transcript {
        title: r.title.clone(),
        source: String::new(),
        created,
        duration,
        paragraphs: transcript::paragraphs(&lines),
        speakers: names,
        me,
        direction: transcript::DIRECTION_AUTO,
    };
    Ok(serde_json::to_string(&t)?)
}

/// Starts transcribing the audio file at `path` on its own thread; poll it with `filePoll`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_github_afzali_dicte_Native_fileStart<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    engine: jlong,
    path: JString<'l>,
    title: JString<'l>,
    languages: JString<'l>,
    keywords: JString<'l>,
    rules: JString<'l>,
    flags: jint,
    speakers: jboolean,
    voiceprint: JString<'l>,
    me: JString<'l>,
    label: JString<'l>,
) -> jlong {
    if engine == 0 {
        throw(&mut env, "no speech model is loaded");
        return 0;
    }
    let request = FileRequest {
        path: PathBuf::from(string(&mut env, &path)),
        title: string(&mut env, &title),
        languages: string(&mut env, &languages).split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect(),
        keywords: self::keywords(&string(&mut env, &keywords)),
        rules: parse_rules(&string(&mut env, &rules)),
        writing: writing(flags),
        speakers: speakers != 0,
        voiceprint: string(&mut env, &voiceprint),
        me: string(&mut env, &me),
        label: string(&mut env, &label),
    };
    // SAFETY: as in `start`; the app keeps its engine for the life of the process.
    let engine: &'static TinyAsrEngine = unsafe { &*(engine as *const TinyAsrEngine) };
    let state = Arc::new(Mutex::new(JobState::Running(0.0, 0.0, 0)));
    let cancel = Arc::new(AtomicBool::new(false));
    let (s, c) = (state.clone(), cancel.clone());
    std::thread::spawn(move || {
        let result = catch_unwind(AssertUnwindSafe(|| run_file(engine, &request, &s, &c)));
        let next = match result {
            Ok(Ok(json)) => JobState::Done(json),
            Ok(Err(e)) => JobState::Failed(format!("{e:#}")),
            Err(_) => JobState::Failed("transcribing failed unexpectedly".into()),
        };
        if let Ok(mut st) = s.lock() {
            *st = next;
        }
    });
    Box::into_raw(Box::new(FileJob { state, cancel })) as jlong
}

/// `R<TAB>done<TAB>total<TAB>step` while running, `D<TAB>json` when done, `E<TAB>message` on failure.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_filePoll<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, job: jlong) -> jstring {
    if job == 0 {
        return to_java(&mut env, "E\tno job");
    }
    // SAFETY: `job` came from `fileStart` and has not been freed.
    let job = unsafe { &*(job as *const FileJob) };
    let out = match &*job.state.lock().unwrap() {
        JobState::Running(done, total, step) => format!("R\t{done}\t{total}\t{step}"),
        JobState::Done(json) => format!("D\t{json}"),
        JobState::Failed(m) => format!("E\t{m}"),
    };
    to_java(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_fileCancel<'l>(_env: JNIEnv<'l>, _this: JObject<'l>, job: jlong) {
    if job != 0 {
        // SAFETY: as in `filePoll`.
        unsafe { &*(job as *const FileJob) }.cancel.store(true, Ordering::Relaxed);
    }
}

/// Frees a job; a job still running is cancelled and finishes on its own.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_fileFree<'l>(_env: JNIEnv<'l>, _this: JObject<'l>, job: jlong) {
    if job != 0 {
        // SAFETY: `job` came from `fileStart`; Kotlin never uses it again after this call.
        let job = unsafe { Box::from_raw(job as *mut FileJob) };
        job.cancel.store(true, Ordering::Relaxed);
    }
}

/// A transcript (JSON) as text. `flags`: 1 time stamps, 2 speaker names, 4 words to check,
/// 8 Markdown, 16 Persian digits.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_writeTranscript<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    json: JString<'l>,
    flags: jint,
) -> jstring {
    let json = string(&mut env, &json);
    let out = write_transcript(&json, flags);
    to_java(&mut env, &out)
}

/// A transcript (JSON) as a book nepi can import (nepi's backup format). `flags` as in
/// `writeTranscript`; `generator` names the app.
#[no_mangle]
pub extern "system" fn Java_io_github_afzali_dicte_Native_writeNepi<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    json: JString<'l>,
    flags: jint,
    generator: JString<'l>,
) -> jstring {
    let json = string(&mut env, &json);
    let generator = string(&mut env, &generator);
    let out = match serde_json::from_str::<Transcript>(&json) {
        Ok(t) => t.to_nepi_json(&layout(flags), &generator),
        Err(_) => String::new(),
    };
    to_java(&mut env, &out)
}

fn layout(flags: i32) -> Layout {
    Layout {
        timestamps: flags & 1 != 0,
        speakers: flags & 2 != 0,
        marks: flags & 4 != 0,
        markdown: flags & 8 != 0,
        persian_digits: flags & 16 != 0,
    }
}

fn write_transcript(json: &str, flags: i32) -> String {
    let Ok(t) = serde_json::from_str::<Transcript>(json) else { return String::new() };
    t.write(&Layout {
        timestamps: flags & 1 != 0,
        speakers: flags & 2 != 0,
        marks: flags & 4 != 0,
        markdown: flags & 8 != 0,
        persian_digits: flags & 16 != 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_events_one_per_line() {
        let events = vec![
            EngineEvent::Language("fa".into()),
            EngineEvent::Partial("سلام\tدنیا".into()),
            EngineEvent::Commit { text: "Hello\nworld.".into(), words: Vec::new() },
        ];
        assert_eq!(encode(events, None), "L\tfa\nP\tسلام دنیا\nC\tHello world.");
    }

    #[test]
    fn writes_a_transcript_from_json() {
        let json = r#"{"title":"a.m4a","paragraphs":[{"start":61.0,"end":63.0,"speaker":0,"text":"سلام","check":[]}],"speakers":["من"]}"#;
        assert_eq!(write_transcript(json, 1 | 2), "من [01:01]: سلام\n");
        assert_eq!(write_transcript(json, 0), "سلام\n");
        assert_eq!(write_transcript("not json", 0), "");
    }

    #[test]
    fn keywords_are_one_per_line() {
        assert_eq!(keywords("Dicte\n\n  وزیرمتن \n"), vec!["Dicte".to_string(), "وزیرمتن".to_string()]);
    }

    #[test]
    fn applies_rules_from_lines() {
        assert_eq!(process("say  hello now", "hello\tسلام\nbroken line", 0), "say سلام now");
    }

    #[test]
    fn flags_select_the_writing_rules() {
        assert_eq!(process("کتاب ها", "", 0), "کتاب ها");
        assert_eq!(process("کتاب ها", "", 2), "کتاب\u{200c}ها");
        assert_eq!(process("ساعت 5", "", 8), "ساعت ۵");
    }
}
