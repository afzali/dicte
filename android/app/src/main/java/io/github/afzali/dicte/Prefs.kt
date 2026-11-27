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

    var trailingSpace: Boolean
        get() = store.getBoolean("trailing_space", true)
        set(value) = store.edit().putBoolean("trailing_space", value).apply()

    var keepHistory: Boolean
        get() = store.getBoolean("keep_history", true)
        set(value) = store.edit().putBoolean("keep_history", value).apply()

    /** Stored as the same `spoken<TAB>written` lines the native side reads. */
    var rules: List<Rule>
        get() = encodedRules.lineSequence().mapNotNull { line ->
            val from = line.substringBefore('\t')
            val to = line.substringAfter('\t', "")
            if (from.isBlank() || to.isBlank()) null else Rule(from, to)
        }.toList()
        set(value) = store.edit().putString("rules", value.joinToString("\n") { "${clean(it.from)}\t${clean(it.to)}" }).apply()

    val encodedRules: String
        get() = store.getString("rules", "") ?: ""

    private fun clean(text: String) = text.replace('\t', ' ').replace('\n', ' ').trim()
}
