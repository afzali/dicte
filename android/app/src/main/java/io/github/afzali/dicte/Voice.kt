package io.github.afzali.dicte

import android.annotation.SuppressLint
import android.app.Activity
import android.app.AlertDialog
import android.content.Context
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.Handler
import android.os.Looper
import android.view.View
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.TextView
import java.io.File
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.concurrent.thread
import kotlin.math.sqrt

/** The user's voice: a voice signature (not a recording) used by "only my voice" and speaker labels. */
object Voice {
    fun file(context: Context) = File(context.filesDir, "voiceprint.bin")

    fun recorded(context: Context) = file(context).isFile

    fun delete(context: Context) {
        file(context).delete()
    }

    private const val MAX_SECONDS = 30
    private const val GOAL_SECONDS = 22

    /**
     * Shows the reading dialog: the user reads a passage aloud for about 20 seconds, then the
     * voiceprint is worked out and saved. [onDone] runs when a voiceprint was saved.
     */
    @SuppressLint("MissingPermission") // the caller checks the microphone permission
    fun record(activity: Activity, onDone: () -> Unit) {
        val main = Handler(Looper.getMainLooper())
        val pad = (16 * activity.resources.displayMetrics.density).toInt()
        val passage = TextView(activity, null, 0, R.style.Body).apply {
            setText(R.string.voice_passage)
            textSize = 16f
            textDirection = View.TEXT_DIRECTION_FIRST_STRONG
            setBackgroundResource(R.drawable.bg_field)
            setPadding(pad, pad, pad, pad)
        }
        val progress = ProgressBar(activity, null, android.R.attr.progressBarStyleHorizontal).apply { max = 100 }
        val status = TextView(activity, null, 0, R.style.Hint).apply { setText(R.string.voice_press_start) }
        val explain = TextView(activity, null, 0, R.style.Hint).apply { setText(R.string.voice_explain) }
        val body = LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(pad + pad / 2, pad / 2, pad + pad / 2, 0)
            addView(explain)
            addView(passage, LinearLayout.LayoutParams(-1, -2).apply { topMargin = pad / 2 })
            addView(progress, LinearLayout.LayoutParams(-1, -2).apply { topMargin = pad / 2 })
            addView(status)
        }
        val dialog = AlertDialog.Builder(activity)
            .setTitle(R.string.voice_record_title)
            .setView(body)
            .setPositiveButton(R.string.voice_start, null)
            .setNegativeButton(android.R.string.cancel, null)
            .create()

        var recording = false // main thread only
        val stopped = AtomicBoolean(false)
        val cancelled = AtomicBoolean(false)

        dialog.setOnShowListener {
            val start = dialog.getButton(AlertDialog.BUTTON_POSITIVE)
            start.setOnClickListener {
                if (recording) {
                    stopped.set(true)
                    return@setOnClickListener
                }
                recording = true
                start.setText(R.string.voice_done)
                status.setText(R.string.voice_recording)
                thread(name = "dicte-voice") {
                    val rate = Dictation.RATE
                    val pcm = ShortArray(rate * MAX_SECONDS)
                    var n = 0
                    var error: String? = null
                    var record: AudioRecord? = null
                    try {
                        val minSize = AudioRecord.getMinBufferSize(rate, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
                        record = AudioRecord(MediaRecorder.AudioSource.VOICE_RECOGNITION, rate, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT, maxOf(minSize, rate))
                        check(record.state == AudioRecord.STATE_INITIALIZED) { activity.getString(R.string.voice_no_mic) }
                        record.startRecording()
                        while (!stopped.get() && !cancelled.get() && n < pcm.size) {
                            val read = record.read(pcm, n, minOf(rate / 10, pcm.size - n))
                            if (read < 0) break
                            var sum = 0.0
                            for (i in n until n + read) sum += (pcm[i] / 32768.0) * (pcm[i] / 32768.0)
                            n += read
                            val seconds = n / rate
                            val level = sqrt(sum / maxOf(1, read))
                            main.post {
                                progress.progress = minOf(100, n * 100 / (rate * GOAL_SECONDS))
                                status.text = if (seconds < GOAL_SECONDS) activity.getString(R.string.voice_seconds, seconds)
                                else activity.getString(R.string.voice_enough)
                                status.alpha = if (level > 0.01) 1f else 0.6f
                            }
                        }
                    } catch (e: Throwable) {
                        error = e.message ?: e.toString()
                    } finally {
                        runCatching { record?.stop() }
                        record?.release()
                    }
                    if (cancelled.get()) return@thread
                    main.post {
                        status.setText(R.string.voice_working)
                        start.isEnabled = false
                    }
                    var consistency = 1f
                    if (error == null) {
                        try {
                            consistency = Native.enroll(pcm, n, file(activity).path).substringBefore('\t').toFloatOrNull() ?: 1f
                        } catch (e: Throwable) {
                            error = activity.getString(R.string.voice_too_little)
                        }
                    }
                    main.post {
                        if (error != null) {
                            status.text = error
                            recording = false
                            stopped.set(false)
                            start.isEnabled = true
                            start.setText(R.string.voice_start)
                        } else {
                            var note = activity.getString(R.string.voice_saved)
                            if (consistency < 0.6f) note += " " + activity.getString(R.string.voice_noisy)
                            status.text = note
                            progress.progress = 100
                            start.visibility = View.GONE
                            dialog.getButton(AlertDialog.BUTTON_NEGATIVE).setText(R.string.close)
                            onDone()
                        }
                    }
                }
            }
        }
        dialog.setOnDismissListener {
            cancelled.set(true)
            stopped.set(true)
        }
        dialog.show()
    }
}
