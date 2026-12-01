package io.github.afzali.dicte

import android.content.Context
import org.json.JSONObject
import java.io.File

/**
 * Transcribed recordings, one JSON file each in the app's private storage (the format of
 * `dicte_core::transcript::Transcript`), kept until the user deletes them or they pass
 * [MAX_BYTES], when the oldest go first.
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

    /** The most space transcripts may take; the same limit as on the computer. */
    const val MAX_BYTES = 100_000_000L

    /**
     * Deletes the oldest transcripts until the rest take at most [maxBytes], or are no more
     * than [maxCount]; the newest is always kept. Returns how many were deleted.
     */
    fun trim(context: Context, maxBytes: Long = MAX_BYTES, maxCount: Int = Int.MAX_VALUE): Int {
        val files = dir(context).listFiles().orEmpty().filter { it.name.endsWith(".json") }
            .sortedByDescending { it.nameWithoutExtension.toLongOrNull() ?: 0L }
        var total = 0L
        var deleted = 0
        files.forEachIndexed { k, f ->
            total += f.length()
            if (k > 0 && (total > maxBytes || k >= maxCount) && f.delete()) deleted++
        }
        return deleted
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
