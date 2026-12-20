package io.github.afzali.dicte

import android.content.Context
import android.graphics.ImageFormat
import android.graphics.Rect
import android.graphics.YuvImage
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.DataOutputStream
import java.io.File
import java.io.OutputStream
import java.util.concurrent.Executors
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream

/**
 * What the camera saw of the mouth, kept together with what was said: material for teaching a
 * lip-reading model. Nothing is kept unless the user turned it on ([Prefs.lipData]); what is kept
 * stays in the app's private folder until the user exports or deletes it.
 *
 * One file per sentence: the line `DLIPS1`, a 4-byte length and that much JSON (the text, whether
 * it was `voiced` or `silent`, the words with their times, when each frame was taken, how the
 * picture is turned), then every frame as a 4-byte length and a grey JPEG. Lengths are big-endian;
 * times are milliseconds from the first frame. `training/lips/dicte_lips/phone.py` reads it.
 */
object LipData {
    const val MAGIC = "DLIPS1\n"

    /** Recording stops quietly once this much is kept. */
    const val LIMIT_BYTES = 500L * 1024 * 1024

    fun dir(context: Context) = File(context.filesDir, "lipdata")

    private fun files(context: Context): List<File> =
        dir(context).listFiles { file -> file.name.endsWith(".dlips") }?.sortedBy { it.name } ?: emptyList()

    /** How many sentences are kept, and how many bytes they take. */
    fun size(context: Context): Pair<Int, Long> = files(context).let { it.size to it.sumOf { file -> file.length() } }

    fun clear(context: Context) {
        dir(context).listFiles()?.forEach { it.delete() }
    }

    /** Writes everything kept as one zip archive; returns how many sentences went in. */
    fun export(context: Context, out: OutputStream): Int {
        val files = files(context)
        ZipOutputStream(out).use { zip ->
            // The pictures are JPEG already.
            zip.setLevel(0)
            for (file in files) {
                zip.putNextEntry(ZipEntry(file.name))
                file.inputStream().use { it.copyTo(zip) }
                zip.closeEntry()
            }
        }
        return files.size
    }
}

/**
 * Remembers the last [KEEP_MS] of mouth pictures, so that when a sentence is recognised a moment
 * later the pictures taken while it was said can be kept with it.
 */
class LipRecorder(context: Context) {
    private class Frame(val atMs: Long, val jpeg: ByteArray)

    private val dir = LipData.dir(context).apply { mkdirs() }
    private val frames = ArrayDeque<Frame>()
    private val writer = Executors.newSingleThreadExecutor()

    // A grey picture, dressed as the colour format the platform's JPEG writer takes.
    private val side = LipCamera.CROP
    private val nv21 = ByteArray(side * side * 3 / 2).apply { fill(128.toByte(), side * side) }
    private val jpeg = ByteArrayOutputStream()

    @Volatile
    private var kept = LipData.size(context).second

    /** Sentences kept since this recorder was made. */
    @Volatile
    var saved = 0
        private set

    /** A mouth picture ([LipCamera.CROP] squared grey values) taken at [atMs]. Camera thread. */
    fun frame(crop: ByteArray, atMs: Long) {
        System.arraycopy(crop, 0, nv21, 0, side * side)
        jpeg.reset()
        YuvImage(nv21, ImageFormat.NV21, side, side, null).compressToJpeg(Rect(0, 0, side, side), QUALITY, jpeg)
        val frame = Frame(atMs, jpeg.toByteArray())
        synchronized(frames) {
            frames.addLast(frame)
            while (frames.first().atMs < atMs - KEEP_MS) frames.removeFirst()
        }
    }

    /**
     * Keeps the pictures taken between [fromMs] and [toMs] (elapsed real time) as one sentence.
     * [words] are (word, start, end, confidence) with times on the same clock. Returns false when
     * the pictures do not cover the sentence (the face was out of view, or it was said too long ago).
     */
    fun save(fromMs: Long, toMs: Long, text: String, mode: String, words: List<Word>, meta: JSONObject): Boolean {
        if (kept > LipData.LIMIT_BYTES) return false
        val clip = synchronized(frames) { frames.filter { it.atMs in fromMs..toMs } }
        if (clip.size < FEWEST_FRAMES) return false
        val span = (toMs - fromMs).coerceAtLeast(1)
        // Covered from start to end, without a long stretch where the face was lost.
        if (clip.first().atMs - fromMs > EDGE_MS || toMs - clip.last().atMs > EDGE_MS) return false
        if (clip.zipWithNext().any { (a, b) -> b.atMs - a.atMs > GAP_MS }) return false
        val zero = clip.first().atMs
        meta.put("version", 1)
            .put("text", text)
            .put("mode", mode)
            .put("width", side)
            .put("height", side)
            .put("duration_ms", span)
            .put("frames_ms", JSONArray().apply { clip.forEach { put(it.atMs - zero) } })
            .put("words", JSONArray().apply {
                words.forEach {
                    put(JSONObject().put("text", it.text).put("start_ms", it.startMs - zero).put("end_ms", it.endMs - zero).put("confidence", it.confidence.toDouble()))
                }
            })
        val header = meta.toString().toByteArray()
        val file = File(dir, "${System.currentTimeMillis()}-$mode.dlips")
        saved++
        writer.execute {
            try {
                DataOutputStream(file.outputStream().buffered()).use { out ->
                    out.write(LipData.MAGIC.toByteArray())
                    out.writeInt(header.size)
                    out.write(header)
                    for (frame in clip) {
                        out.writeInt(frame.jpeg.size)
                        out.write(frame.jpeg)
                    }
                }
                kept += file.length()
            } catch (e: Exception) {
                file.delete()
            }
        }
        return true
    }

    fun close() {
        writer.shutdown()
        synchronized(frames) { frames.clear() }
    }

    /** A word and when it was said, on the elapsed-real-time clock. */
    class Word(val text: String, val startMs: Long, val endMs: Long, val confidence: Float)

    companion object {
        /** A sentence is recognised some time after it was said; pictures wait this long for it. */
        const val KEEP_MS = 30_000L
        private const val QUALITY = 85
        private const val FEWEST_FRAMES = 6
        private const val EDGE_MS = 400L
        private const val GAP_MS = 500L
    }
}
