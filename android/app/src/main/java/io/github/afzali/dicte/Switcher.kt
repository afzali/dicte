package io.github.afzali.dicte

import android.app.Activity
import android.app.PendingIntent
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.service.quicksettings.TileService
import android.view.inputmethod.InputMethodManager

/**
 * An invisible screen whose only job is to show the system's keyboard chooser. Android lets only
 * the app in front open that chooser, so the quick-settings tile goes through this.
 */
class PickerActivity : Activity() {
    private var shown = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        Engine.ensureLoaded(this)
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (!hasFocus) return
        if (shown) {
            // Focus came back: the chooser has closed.
            finish()
        } else {
            shown = true
            getSystemService(InputMethodManager::class.java).showInputMethodPicker()
        }
    }
}

/** The "Dicte" tile in quick settings: one tap from any app brings up the keyboard chooser. */
class SwitchTile : TileService() {
    override fun onClick() {
        val intent = Intent(this, PickerActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startActivityAndCollapse(PendingIntent.getActivity(this, 0, intent, PendingIntent.FLAG_IMMUTABLE))
        } else {
            @Suppress("DEPRECATION", "StartActivityAndCollapseDeprecated")
            startActivityAndCollapse(intent)
        }
    }
}
