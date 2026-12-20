package io.github.afzali.dicte

import android.annotation.SuppressLint
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import java.io.File
import kotlin.math.sqrt

/**
 * One dictation: records the microphone on its own thread, feeds the recogniser and reports back
 * on the main thread. Call [finish] to keep the text or [cancel] to drop it; either way
 * [Listener.onFinished] is called exactly once.
 */
class Dictation(
    private val engine: Long,
    private val languages: String,
    /** Words to favour, one per line. */
    private val keywords: String,
    /** The user's voiceprint file, and 0 off, 1 normal, 2 strict: keep only the user's words. */
    private val voiceprint: String,
    private val strictness: Int,
    /** Debug builds only: a 16 kHz mono 16-bit WAV played in place of the microphone. */
    private val testWav: File?,
    private val listener: Listener,
) {
    interface Listener {
        fun onEvents(events: List<Event>)

        /** Loudness of the latest audio, 0..1. */
        fun onLevel(level: Float)

        fun onFinished(cancelled: Boolean, durationMs: Long, error: String?)
    }

    private val main = Handler(Looper.getMainLooper())

    @Volatile
    private var running = true

    @Volatile
    private var cancelled = false

    // When the session's audio started, on the elapsed-real-time clock, judged from how much audio
    // has arrived by now. Reads arrive late, never early, so the earliest estimate is the best.
    private var fed = 0L
    private var originMs = 0L

    private val worker = Thread({ run() }, "dicte-dictation")

    fun start() = worker.start()

    fun finish() {
        running = false
    }

    fun cancel() {
        cancelled = true
        running = false
    }

    @SuppressLint("MissingPermission") // checked by the keyboard before a dictation starts
    private fun run() {
        val started = System.currentTimeMillis()
        var session = 0L
        var record: AudioRecord? = null
        var error: String? = null
        try {
            session = Native.start(engine, languages, keywords, voiceprint, strictness)
            val buffer = ShortArray(RATE / 10)
            if (testWav != null) {
                playFile(testWav, session, buffer)
            } else {
                val minSize = AudioRecord.getMinBufferSize(RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
                record = AudioRecord(
                    MediaRecorder.AudioSource.VOICE_RECOGNITION, RATE,
                    AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT, maxOf(minSize, RATE),
                )
                check(record.state == AudioRecord.STATE_INITIALIZED) { "the microphone is not available" }
                record.startRecording()
                while (running) {
                    val n = record.read(buffer, 0, buffer.size)
                    if (n < 0) error("the microphone stopped ($n)")
                    if (n > 0) feed(session, buffer, n)
                }
            }
            if (!cancelled) deliver(Native.finish(session))
        } catch (e: Throwable) {
            error = e.message ?: e.toString()
        } finally {
            runCatching { record?.stop() }
            record?.release()
            if (session != 0L) Native.closeSession(session)
        }
        val duration = System.currentTimeMillis() - started
        main.post { listener.onFinished(cancelled, duration, error) }
    }

    private fun feed(session: Long, buffer: ShortArray, n: Int) {
        fed += n
        val origin = SystemClock.elapsedRealtime() - fed * 1000L / RATE
        if (originMs == 0L || origin < originMs) originMs = origin
        var sum = 0.0
        for (i in 0 until n) {
            val s = buffer[i] / 32768.0
            sum += s * s
        }
        val level = sqrt(sum / n).toFloat()
        main.post { listener.onLevel(level) }
        deliver(Native.push(session, buffer, n))
    }

    private fun deliver(encoded: String) {
        if (encoded.isEmpty()) return
        val origin = originMs
        val events = Event.parse(encoded).map { if (it is Event.Commit) it.copy(originMs = origin) else it }
        main.post { listener.onEvents(events) }
    }

    /** Feeds a WAV file at real-time speed, then ends the dictation as if the user had stopped. */
    private fun playFile(file: File, session: Long, buffer: ShortArray) {
        file.inputStream().use { input ->
            input.skip(44)
            val bytes = ByteArray(buffer.size * 2)
            while (running) {
                val read = input.read(bytes)
                if (read <= 1) break
                val n = read / 2
                for (i in 0 until n) {
                    buffer[i] = ((bytes[2 * i].toInt() and 0xff) or (bytes[2 * i + 1].toInt() shl 8)).toShort()
                }
                feed(session, buffer, n)
                Thread.sleep(100)
            }
        }
    }

    companion object {
        const val RATE = 16_000
    }
}
