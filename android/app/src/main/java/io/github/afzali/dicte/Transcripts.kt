package io.github.afzali.dicte

import android.content.Context
import org.json.JSONObject
import java.io.File

/**
 * Transcribed recordings, one JSON file each in the app's private storage (the format of
 * `dicte_core::transcript::Transcript`), kept until the user deletes them.
 */
object Transcripts {
    private fun dir(context: Context) = File(context.filesDir, "transcripts").apply { mkdirs() }

    /** Every transcript, newest first: (id, transcript). */
    fun list(context: Context): List<Pair<String, JSONObject>> =
        dir(context).listFiles().orEmpty()
            .filter { it.name.endsWith(".json") }
            .mapNotNull { f -> runCatching { f.nameWithoutExtension to JSONObject(f.readText()) }.getOrNull() }
            .sortedByDescending { it.second.optLong("created") }

    fun load(context: Context, id: String): JSONObject? =
        runCatching { JSONObject(File(dir(context), "$id.json").readText()) }.getOrNull()

    fun save(context: Context, id: String, transcript: JSONObject) {
        val target = File(dir(context), "$id.json")
        val tmp = File(dir(context), "$id.json.tmp")
        tmp.writeText(transcript.toString())
        tmp.renameTo(target)
    }

    /** Stores a new transcript; returns its id. */
    fun add(context: Context, json: String): String {
        val id = System.currentTimeMillis().toString()
        save(context, id, JSONObject(json))
        return id
    }

    fun delete(context: Context, id: String) {
        File(dir(context), "$id.json").delete()
    }

    /** "12:34" or "1:02:03", in Persian digits when [persian]. */
    fun clock(seconds: Double, persian: Boolean): String {
        val s = seconds.toLong().coerceAtLeast(0)
        val label = if (s >= 3600) "%d:%02d:%02d".format(java.util.Locale.ROOT, s / 3600, s / 60 % 60, s % 60)
        else "%02d:%02d".format(java.util.Locale.ROOT, s / 60, s % 60)
        return if (persian) label.map { if (it in '0'..'9') '۰' + (it - '0') else it }.joinToString("") else label
    }

    fun words(t: JSONObject): Int {
        val paragraphs = t.optJSONArray("paragraphs") ?: return 0
        return (0 until paragraphs.length()).sumOf { i ->
            paragraphs.getJSONObject(i).optString("text").split(Regex("\\s+")).count { it.isNotBlank() }
        }
    }
}

/** The file job in progress (one at a time), kept outside the activity so it survives it. */
object FileJob {
    @Volatile
    var handle = 0L

    var title = ""
    var path: File? = null

    /** The recording the user picked, kept so the transcript can play it back. */
    var source = ""
}
