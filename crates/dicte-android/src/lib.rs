//! JNI bridge used by the Android app (`io.github.afzali.dicte.Native`).
//!
//! Handles are raw pointers passed to Kotlin as `Long`. The Kotlin side owns them and must close
//! every session before freeing the engine it came from.
//!
//! Recognition events travel back as one string, one event per line: `C<TAB>text` for a final
//! sentence, `P<TAB>text` for text still being refined, `L<TAB>code` for a language switch.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;

use dicte_core::config::{Replacement, WritingConfig};
use dicte_core::engine::{Engine, EngineEvent, EngineSession, ModelFile, SessionOptions};
use dicte_core::text;
use dicte_engine_tinyasr::TinyAsrEngine;
use jni::objects::{JObject, JShortArray, JString};
use jni::sys::{jint, jlong, jstring};
use jni::JNIEnv;

struct Session {
    // Borrows the engine behind the handle it was started from; see the module note.
    inner: Box<dyn EngineSession + 'static>,
    scratch: Vec<i16>,
    pcm: Vec<f32>,
}

fn encode(events: Vec<EngineEvent>) -> String {
    let clean = |t: &str| t.replace(['\n', '\r', '\t'], " ");
    events
        .iter()
        .map(|e| match e {
            EngineEvent::Commit { text, .. } => format!("C\t{}", clean(text)),
            EngineEvent::Partial(t) => format!("P\t{}", clean(t)),
            EngineEvent::Language(code) => format!("L\t{}", clean(code)),
        })
        .collect::<Vec<_>>()
        .join("\n")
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
        Box::into_raw(Box::new(Session { inner, scratch: Vec::new(), pcm: Vec::new() })) as jlong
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
        encode(session.inner.push(&session.pcm))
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
        encode(session.inner.finish())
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

fn process(input: &str, rules: &str, flags: i32) -> String {
    let rules: Vec<Replacement> = rules
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(from, to)| Replacement { from: from.to_string(), to: to.to_string() })
        .collect();
    let writing = WritingConfig {
        verb_zwnj: flags & 1 != 0,
        suffix_zwnj: flags & 2 != 0,
        persian_punctuation: flags & 4 != 0,
        persian_digits: flags & 8 != 0,
        suggestions: false,
    };
    text::process(input, &writing, &rules)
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
        assert_eq!(encode(events), "L\tfa\nP\tسلام دنیا\nC\tHello world.");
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
