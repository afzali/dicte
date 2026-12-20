package io.github.afzali.dicte

import android.content.Context
import java.io.File

/**
 * The silent phrases the user taught (see `dicte-visual`), shared by whoever shows the camera.
 * They are stored as movement features in the app's private files; no picture is kept.
 */
object Lips {
    private var handle = 0L

    /** The native handle, loaded on first use. Safe from any thread. */
    @Synchronized
    fun handle(context: Context): Long {
        if (handle == 0L) handle = Native.lipsNew(File(context.applicationContext.filesDir, "lips.bin").path)
        return handle
    }
}
