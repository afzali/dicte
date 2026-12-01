package io.github.afzali.dicte

/**
 * The Rust recogniser (crates/dicte-android). Handles are opaque; every session must be closed
 * before the engine it was started from is freed.
 */
object Native {
    init {
        System.loadLibrary("dicte_android")
    }

    /** Loads a model file; `silero_vad.onnx(.gz)` must be in the same folder. Throws on failure. */
    external fun load(modelPath: String, threads: Int): Long

    /** Language codes of the model, comma separated. */
    external fun languages(engine: Long): String

    /**
     * Starts recognising. [languages] is comma separated (empty lets the model pick); [keywords]:
     * one per line. With [strictness] 1 (normal) or 2 (strict) and the voiceprint at [voiceprint],
     * only the words spoken in the user's voice are kept.
     */
    external fun start(engine: Long, languages: String, keywords: String, voiceprint: String, strictness: Int): Long

    /** Feeds 16 kHz mono samples; returns events, one per line (see [Event.parse]). */
    external fun push(session: Long, samples: ShortArray, length: Int): String

    external fun finish(session: Long): String

    external fun closeSession(session: Long)

    external fun free(engine: Long)

    /**
     * Persian writing rules, then the personal dictionary. [rules] holds `spoken<TAB>written`
     * lines; [flags]: 1 half-space in verbs, 2 before suffixes, 4 Persian punctuation, 8 Persian digits.
     */
    external fun process(input: String, rules: String, flags: Int): String

    /** Where the speaker models were unpacked. */
    external fun voiceInit(dir: String)

    /** Turns a reading into the user's voiceprint at [path]; returns `consistency<TAB>seconds`. Throws when too little speech was heard. */
    external fun enroll(samples: ShortArray, length: Int, path: String): String

    /**
     * The languages to transcribe a file in, comma separated (empty: automatic). [choice]: "*" for
     * the default (Persian if the model has it, otherwise [dictation]), "" for automatic, or a code.
     */
    external fun fileLanguages(engine: Long, choice: String, dictation: String): String

    /** Starts transcribing an audio file on a background thread; poll it with [filePoll]. */
    external fun fileStart(
        engine: Long, path: String, title: String, languages: String, keywords: String, rules: String,
        flags: Int, speakers: Boolean, voiceprint: String, me: String, label: String,
    ): Long

    /** `R<TAB>done<TAB>total<TAB>step` while running (step 1: telling speakers apart), `D<TAB>json` when done, `E<TAB>message` on failure. */
    external fun filePoll(job: Long): String

    external fun fileCancel(job: Long)

    external fun fileFree(job: Long)

    /** A transcript as text. [flags]: 1 time stamps, 2 speaker names, 4 words to check, 8 Markdown, 16 Persian digits. */
    external fun writeTranscript(json: String, flags: Int): String

    /** A transcript as a book nepi can import (nepi's backup format). [flags] as in [writeTranscript]. */
    external fun writeNepi(json: String, flags: Int, generator: String): String
}

sealed class Event {
    /** A final sentence. */
    data class Commit(val text: String) : Event()

    /** Text still being refined; replaces the previous one. */
    data class Partial(val text: String) : Event()

    data class Language(val code: String) : Event()

    companion object {
        fun parse(encoded: String): List<Event> = encoded.lineSequence().mapNotNull { line ->
            val text = line.substringAfter('\t', "")
            when (line.substringBefore('\t')) {
                "C" -> Commit(text)
                "P" -> Partial(text)
                "L" -> Language(text)
                else -> null
            }
        }.toList()
    }
}
