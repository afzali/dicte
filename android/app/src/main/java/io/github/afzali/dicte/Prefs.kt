package io.github.afzali.dicte

import android.content.Context

/** A personal-dictionary rule: whenever [from] is heard, [to] is written. */
data class Rule(val from: String, val to: String)

/** User settings, in the app's private preferences. */
class Prefs(context: Context) {
    private val store = context.applicationContext.getSharedPreferences("dicte", Context.MODE_PRIVATE)

    /** Model id (file name without extension); empty picks the first one. */
    var model: String
        get() = store.getString("model", "") ?: ""
        set(value) = store.edit().putString("model", value).apply()

    /** Language code to recognise in; empty lets the model pick. */
    var language: String
        get() = store.getString("language", "") ?: ""
        set(value) = store.edit().putString("language", value).apply()

    /** Start listening as soon as the keyboard appears. */
    var autoStart: Boolean
        get() = store.getBoolean("auto_start", true)
        set(value) = store.edit().putBoolean("auto_start", value).apply()

    /** Go back to the previous keyboard when a dictation ends. */
    var autoReturn: Boolean
        get() = store.getBoolean("auto_return", false)
        set(value) = store.edit().putBoolean("auto_return", value).apply()

    /** Hold dictated text in the keyboard, to correct it by voice or touch before inserting it. */
    var draft: Boolean
        get() = store.getBoolean("draft", false)
        set(value) = store.edit().putBoolean("draft", value).apply()

    /** Words that start a spoken command in the draft, one per line. */
    var wakeWords: String
        get() = store.getString("wake_words", null)?.takeIf { it.isNotBlank() } ?: "میرزا"
        set(value) = store.edit().putString("wake_words", value).apply()

    /** Watch the user's mouth with the front camera while the keyboard is open. */
    var camera: Boolean
        get() = store.getBoolean("camera", false)
        set(value) = store.edit().putBoolean("camera", value).apply()

    /**
     * Keep what the camera saw of the mouth together with what was said (on this phone only), as
     * material for teaching a lip-reading model. Off unless the user turns it on.
     */
    var lipData: Boolean
        get() = store.getBoolean("lip_data", false)
        set(value) = store.edit().putBoolean("lip_data", value).apply()

    var trailingSpace: Boolean
        get() = store.getBoolean("trailing_space", true)
        set(value) = store.edit().putBoolean("trailing_space", value).apply()

    var verbZwnj: Boolean
        get() = store.getBoolean("verb_zwnj", true)
        set(value) = store.edit().putBoolean("verb_zwnj", value).apply()

    var suffixZwnj: Boolean
        get() = store.getBoolean("suffix_zwnj", true)
        set(value) = store.edit().putBoolean("suffix_zwnj", value).apply()

    var persianPunctuation: Boolean
        get() = store.getBoolean("persian_punctuation", true)
        set(value) = store.edit().putBoolean("persian_punctuation", value).apply()

    var persianDigits: Boolean
        get() = store.getBoolean("persian_digits", false)
        set(value) = store.edit().putBoolean("persian_digits", value).apply()

    /** The writing rules as the flags [Native.process] takes. */
    val writingFlags: Int
        get() = (if (verbZwnj) 1 else 0) or (if (suffixZwnj) 2 else 0) or
            (if (persianPunctuation) 4 else 0) or (if (persianDigits) 8 else 0)

    var keepHistory: Boolean
        get() = store.getBoolean("keep_history", true)
        set(value) = store.edit().putBoolean("keep_history", value).apply()

    /** While dictating, keep only the words in the user's voice: 0 off, 1 normal, 2 strict. */
    var onlyMine: Int
        get() = store.getInt("only_mine", 0)
        set(value) = store.edit().putInt("only_mine", value).apply()

    /** The user's name in transcripts; empty: "Me". */
    var myName: String
        get() = store.getString("my_name", "") ?: ""
        set(value) = store.edit().putString("my_name", value).apply()

    /** Tell the speakers of a recording apart. */
    var fileSpeakers: Boolean
        get() = store.getBoolean("file_speakers", true)
        set(value) = store.edit().putBoolean("file_speakers", value).apply()

    /** The spoken language of files: null for the default, "" for automatic, or a code. */
    var fileLanguage: String?
        get() = if (store.contains("file_language")) store.getString("file_language", "") else null
        set(value) = store.edit().putString("file_language", value).apply()

    /** What an open transcript shows. */
    var showTimes: Boolean
        get() = store.getBoolean("show_times", true)
        set(value) = store.edit().putBoolean("show_times", value).apply()

    var showNames: Boolean
        get() = store.getBoolean("show_names", true)
        set(value) = store.edit().putBoolean("show_names", value).apply()

    var showMarks: Boolean
        get() = store.getBoolean("show_marks", false)
        set(value) = store.edit().putBoolean("show_marks", value).apply()

    /** Stored as the same `spoken<TAB>written` lines the native side reads. */
    var rules: List<Rule>
        get() = encodedRules.lineSequence().mapNotNull { line ->
            val from = line.substringBefore('\t')
            val to = line.substringAfter('\t', "")
            if (from.isBlank() || to.isBlank()) null else Rule(from, to)
        }.toList()
        set(value) = store.edit().putString("rules", value.joinToString("\n") { "${clean(it.from)}\t${clean(it.to)}" }).apply()

    /** The dictionary's words, both sides of each rule, as keywords for the recogniser (one per line). */
    val keywords: String
        get() = rules.flatMap { listOf(it.from, it.to) }.distinct().joinToString("\n")

    val encodedRules: String
        get() = store.getString("rules", "") ?: ""

    private fun clean(text: String) = text.replace('\t', ' ').replace('\n', ' ').trim()
}
