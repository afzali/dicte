package io.github.afzali.dicte

import android.content.Context
import android.os.Handler
import android.os.Looper
import java.io.File
import kotlin.concurrent.thread

/**
 * The loaded speech model, shared by the keyboard and the app. Loading happens once per process,
 * on a background thread; the model stays in memory so the next dictation starts instantly.
 */
object Engine {
    sealed class State {
        object Idle : State()
        object Loading : State()
        data class Ready(val handle: Long, val languages: List<String>) : State()
        data class Failed(val message: String) : State()
    }

    @Volatile
    var state: State = State.Idle
        private set

    private val main = Handler(Looper.getMainLooper())
    private val listeners = mutableListOf<(State) -> Unit>()

    /** Calls [listener] on the main thread with the current state and every later one. */
    fun observe(listener: (State) -> Unit) {
        listeners += listener
        listener(state)
    }

    fun removeObserver(listener: (State) -> Unit) {
        listeners -= listener
    }

    /** Starts loading if that has not happened yet. Call from the main thread. */
    fun ensureLoaded(context: Context) {
        if (state is State.Loading || state is State.Ready) return
        val app = context.applicationContext
        publish(State.Loading)
        thread(name = "dicte-load") {
            val next = try {
                val model = unpackModels(app)
                val threads = Runtime.getRuntime().availableProcessors().coerceIn(1, 4)
                val handle = Native.load(model.absolutePath, threads)
                State.Ready(handle, Native.languages(handle).split(',').filter { it.isNotBlank() })
            } catch (e: Throwable) {
                State.Failed(e.message ?: e.toString())
            }
            main.post { publish(next) }
        }
    }

    private fun publish(next: State) {
        state = next
        listeners.toList().forEach { it(next) }
    }

    /**
     * Copies the models out of the APK (native code needs real files) and returns the recogniser
     * to load.
     */
    private fun unpackModels(context: Context): File {
        val dir = File(context.filesDir, "models").apply { mkdirs() }
        val names = context.assets.list("models").orEmpty()
        // Copy again only when the app itself was installed or updated since the last copy.
        val installed = context.packageManager.getPackageInfo(context.packageName, 0).lastUpdateTime.toString()
        val stamp = File(dir, "copied")
        val fresh = stamp.isFile && stamp.readText() == installed
        for (name in names) {
            val target = File(dir, name)
            if (!fresh || !target.isFile) {
                context.assets.open("models/$name").use { input ->
                    target.outputStream().use { input.copyTo(it) }
                }
            }
        }
        // The speaker models (voice recording, "only my voice", speaker labels).
        val speaker = File(context.filesDir, "speaker").apply { mkdirs() }
        for (name in context.assets.list("speaker").orEmpty()) {
            val target = File(speaker, name)
            if (!fresh || !target.isFile) {
                context.assets.open("speaker/$name").use { input -> target.outputStream().use { input.copyTo(it) } }
            }
        }
        Native.voiceInit(speaker.absolutePath)
        stamp.writeText(installed)
        // Models the user removed from the APK in a later version should not linger.
        dir.listFiles().orEmpty().filter { it.name !in names && it != stamp }.forEach { it.delete() }
        val wanted = Prefs(context).model
        val models = dir.listFiles().orEmpty().filter { it.name.endsWith(".tzf") || it.name.endsWith(".tzf.gz") }
        // the chosen model, else Korsi (the English + Persian model fine-tuned for Dicte), else any
        return models.firstOrNull { wanted.isNotEmpty() && it.name.startsWith("$wanted.") }
            ?: models.firstOrNull { "korsi" in it.name }
            ?: models.minByOrNull { it.name }
            ?: throw IllegalStateException("no speech model inside the app")
    }
}
