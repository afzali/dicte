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

    /** Starts recognising. [languages] is comma separated; empty lets the model pick. */
    external fun start(engine: Long, languages: String): Long

    /** Feeds 16 kHz mono samples; returns events, one per line (see [Event.parse]). */
    external fun push(session: Long, samples: ShortArray, length: Int): String

    external fun finish(session: Long): String

    external fun closeSession(session: Long)

    external fun free(engine: Long)

    /** Applies the personal dictionary; [rules] holds `spoken<TAB>written` lines. */
    external fun applyRules(input: String, rules: String): String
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
