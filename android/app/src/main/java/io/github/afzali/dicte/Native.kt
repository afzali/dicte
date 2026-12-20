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

    // ---- the draft: dictated text held in the keyboard until the user inserts it

    external fun draftNew(): Long

    external fun draftFree(draft: Long)

    /**
     * Takes one recognised sentence: dictation is added to the draft, a sentence that starts with
     * one of the wake words ([wake], one per line) is carried out as a command. Returns `T` (text),
     * `E` (edited), `L` (the wake word alone: the next sentence is the command), `F` (a large
     * deletion waits for [draftConfirm]), `H<TAB>done|pause|resume|next|previous|none` (for the
     * keyboard itself) or `U<TAB>unknown|missing|ambiguous|target|choice|undo<TAB>word<TAB>count`
     * (nothing was done).
     */
    external fun draftHear(draft: Long, sentence: String, wake: String): String

    external fun draftText(draft: Long): String

    /** What the draft waits for: 0 dictation, 1 a command, 2 a word said again, 3 a confirmation. */
    external fun draftMode(draft: Long): Int

    /** The selected word (counting whitespace-separated words from 0), or -1. */
    external fun draftReviewed(draft: Long): Int

    /** The next sentence is a command, as if the wake word had been said. */
    external fun draftListen(draft: Long)

    external fun draftSelect(draft: Long, word: Int)

    /** The next sentence replaces this word. */
    external fun draftRespeak(draft: Long, word: Int): Boolean

    external fun draftDeleteWord(draft: Long, word: Int): Boolean

    /** Ends a selection and any waiting. */
    external fun draftCancel(draft: Long)

    /** Carries out the deletion that was waiting; returns an outcome as [draftHear] does. */
    external fun draftConfirm(draft: Long): String

    external fun draftUndo(draft: Long): Boolean

    /** Empties the draft once its text was inserted. */
    external fun draftClear(draft: Long)

    // ---- lips: silent phrases the user recorded, matched against what the camera sees

    /** The phrases stored at [path]. The handle lives as long as the process. */
    external fun lipsNew(path: String): Long

    /**
     * One camera frame: the mouth picture ([LipCamera.GRID_X] x [LipCamera.GRID_Y] grey values, row
     * by row), or an empty array when no face is in view. Returns 0 nothing, 1 the mouth started
     * moving, 2 a movement ended and waits for [lipsRecognise] or [lipsRecord], 3 a movement ended
     * and was dropped (too short, too long, the face left).
     */
    external fun lipsPush(lips: Long, grid: ByteArray, atMs: Long): Int

    /** Movement in the latest frame: about 1 at rest, several times that while the mouth moves. */
    external fun lipsMotion(lips: Long): Float

    /**
     * Which phrase the movement that just ended was: `A<TAB>phrase<TAB>distance<TAB>next` when it
     * can safely be taken for it, `R<TAB>…` when that phrase is merely the nearest; empty when
     * nothing was recorded yet.
     */
    external fun lipsRecognise(lips: Long): String

    /** Records the movement that just ended as an example of [phrase]; returns its number of examples. */
    external fun lipsRecord(lips: Long, phrase: String): Int

    /** The recorded phrases, one per line: `phrase<TAB>examples`. */
    external fun lipsPhrases(lips: Long): String

    /** Forgets a phrase and its examples; an empty [phrase] forgets them all. */
    external fun lipsForget(lips: Long, phrase: String)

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
    /** A recognised word: when it was said (seconds from the start of the session's audio) and how sure the model was (0..1). */
    data class Word(val text: String, val start: Float, val end: Float, val confidence: Float)

    /**
     * A final sentence, with its words. [originMs] is when the session's audio started, on the
     * elapsed-real-time clock (0 if unknown), so a word can be placed among camera frames.
     */
    data class Commit(val text: String, val words: List<Word> = emptyList(), val originMs: Long = 0L) : Event()

    /** Text still being refined; replaces the previous one. */
    data class Partial(val text: String) : Event()

    data class Language(val code: String) : Event()

    companion object {
        fun parse(encoded: String): List<Event> {
            val events = mutableListOf<Event>()
            // `W` lines belong to the `C` line that follows them.
            var words = mutableListOf<Word>()
            for (line in encoded.lineSequence()) {
                val text = line.substringAfter('\t', "")
                when (line.substringBefore('\t')) {
                    "W" -> {
                        val parts = text.split('\t', limit = 4)
                        if (parts.size == 4) {
                            words += Word(parts[3], parts[0].toFloatOrNull() ?: 0f, parts[1].toFloatOrNull() ?: 0f, parts[2].toFloatOrNull() ?: 0f)
                        }
                    }
                    "C" -> {
                        events += Commit(text, words)
                        words = mutableListOf()
                    }
                    "P" -> events += Partial(text)
                    "L" -> events += Language(text)
                }
            }
            return events
        }
    }
}
