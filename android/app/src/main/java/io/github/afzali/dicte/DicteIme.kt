package io.github.afzali.dicte

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.inputmethodservice.InputMethodService
import android.os.Build
import android.view.ContextThemeWrapper
import android.view.KeyEvent
import android.view.LayoutInflater
import android.view.View
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.widget.ImageButton
import android.widget.TextView
import java.io.File

/**
 * The voice keyboard. It has one job: turn speech into text in whatever field is focused. The
 * text being recognised is shown inside the field itself (as composing text) and becomes final
 * sentence by sentence.
 */
class DicteIme : InputMethodService(), Dictation.Listener {
    private lateinit var prefs: Prefs
    private lateinit var history: HistoryDb

    private var root: View? = null
    private var status: TextView? = null
    private var language: TextView? = null
    private var mic: ImageButton? = null
    private var ring: View? = null

    private var dictation: Dictation? = null
    private val spoken = mutableListOf<String>()
    private var spokenLanguage = ""
    private var wantsToListen = false
    private var shownLevel = 0f

    private val onEngine: (Engine.State) -> Unit = { state ->
        render()
        if (state is Engine.State.Ready && wantsToListen) startListening()
    }

    override fun onCreate() {
        super.onCreate()
        prefs = Prefs(this)
        history = HistoryDb(this)
        Engine.observe(onEngine)
        Engine.ensureLoaded(this)
    }

    override fun onDestroy() {
        dictation?.cancel()
        Engine.removeObserver(onEngine)
        history.close()
        super.onDestroy()
    }

    override fun onCreateInputView(): View {
        val themed = ContextThemeWrapper(this, R.style.Theme_Dicte)
        val view = LayoutInflater.from(themed).inflate(R.layout.keyboard, null)
        root = view
        status = view.findViewById(R.id.status)
        language = view.findViewById(R.id.language)
        mic = view.findViewById(R.id.mic)
        ring = view.findViewById(R.id.ring)

        mic?.setOnClickListener {
            when {
                // A keyboard cannot ask for permissions itself; the app's own screen does.
                !hasMicrophone() -> startActivity(Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                dictation == null -> startListening()
                else -> stopListening()
            }
        }
        language?.setOnClickListener { cycleLanguage() }
        view.findViewById<View>(R.id.settings).setOnClickListener {
            startActivity(Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        }
        view.findViewById<View>(R.id.switch_keyboard).setOnClickListener { switchKeyboard() }
        view.findViewById<View>(R.id.switch_keyboard).setOnLongClickListener {
            getSystemService(InputMethodManager::class.java).showInputMethodPicker()
            true
        }
        view.findViewById<View>(R.id.space).setOnClickListener { currentInputConnection?.commitText(" ", 1) }
        view.findViewById<View>(R.id.backspace).setOnClickListener { sendDownUpKeyEvents(KeyEvent.KEYCODE_DEL) }
        view.findViewById<View>(R.id.enter).setOnClickListener { pressEnter() }
        render()
        return view
    }

    override fun onStartInputView(info: EditorInfo?, restarting: Boolean) {
        super.onStartInputView(info, restarting)
        render()
        if (prefs.autoStart && dictation == null && !restarting) startListening()
    }

    override fun onFinishInputView(finishingInput: Boolean) {
        wantsToListen = false
        stopListening()
        super.onFinishInputView(finishingInput)
    }

    // ---- dictation

    private fun hasMicrophone() = checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED

    private fun startListening() {
        if (dictation != null) return
        if (!hasMicrophone()) {
            wantsToListen = false
            render()
            return
        }
        val state = Engine.state
        if (state !is Engine.State.Ready) {
            // The model is still loading; `onEngine` starts the dictation when it is ready.
            wantsToListen = state !is Engine.State.Failed
            Engine.ensureLoaded(this)
            render()
            return
        }
        wantsToListen = false
        spoken.clear()
        spokenLanguage = prefs.language
        shownLevel = 0f
        dictation = Dictation(state.handle, prefs.language, prefs.keywords, Voice.file(this).path, prefs.onlyMine, testWav(), this).also { it.start() }
        render()
    }

    private fun stopListening() {
        dictation?.finish()
        render()
    }

    /** Debug builds: `test.wav` in the app's external files folder stands in for the microphone. */
    private fun testWav(): File? {
        if (!BuildConfig.DEBUG) return null
        return getExternalFilesDir(null)?.let { File(it, "test.wav") }?.takeIf { it.isFile }
    }

    override fun onEvents(events: List<Event>) {
        val input = currentInputConnection ?: return
        for (event in events) {
            when (event) {
                is Event.Partial -> input.setComposingText(event.text, 1)
                is Event.Commit -> {
                    val sentence = Native.process(event.text, prefs.encodedRules, prefs.writingFlags)
                    if (sentence.isNotBlank()) {
                        spoken += sentence
                        input.commitText(if (prefs.trailingSpace) "$sentence " else sentence, 1)
                    }
                }
                is Event.Language -> spokenLanguage = event.code
            }
        }
    }

    override fun onLevel(level: Float) {
        // Speech sits around 0.02-0.2 RMS; the square root spreads that over the ring.
        val target = (kotlin.math.sqrt(level) * 2.4f).coerceIn(0f, 1f)
        shownLevel = if (target > shownLevel) target else shownLevel * 0.8f + target * 0.2f
        ring?.apply {
            scaleX = 1f + shownLevel * 0.6f
            scaleY = 1f + shownLevel * 0.6f
            alpha = 0.25f + shownLevel * 0.5f
        }
    }

    override fun onFinished(cancelled: Boolean, durationMs: Long, error: String?) {
        dictation = null
        currentInputConnection?.finishComposingText()
        val text = spoken.joinToString(" ")
        if (!cancelled && text.isNotBlank() && prefs.keepHistory) {
            history.add(text, currentInputEditorInfo?.packageName ?: "", spokenLanguage, durationMs)
        }
        spoken.clear()
        render(error)
        if (error == null && !cancelled && prefs.autoReturn && text.isNotBlank()) switchKeyboard()
    }

    // ---- keys

    private fun cycleLanguage() {
        val languages = (Engine.state as? Engine.State.Ready)?.languages.orEmpty()
        if (languages.size < 2 || dictation != null) return
        val index = languages.indexOf(prefs.language)
        prefs.language = if (index + 1 < languages.size) languages[index + 1] else ""
        render()
    }

    private fun switchKeyboard() {
        dictation?.finish()
        val switched = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            switchToPreviousInputMethod()
        } else {
            @Suppress("DEPRECATION")
            getSystemService(InputMethodManager::class.java).switchToLastInputMethod(window.window?.attributes?.token)
        }
        if (!switched) getSystemService(InputMethodManager::class.java).showInputMethodPicker()
    }

    private fun pressEnter() {
        val info = currentInputEditorInfo
        val action = (info?.imeOptions ?: 0) and EditorInfo.IME_MASK_ACTION
        val plainEnter = info == null || (info.imeOptions and EditorInfo.IME_FLAG_NO_ENTER_ACTION) != 0 ||
            action == EditorInfo.IME_ACTION_NONE || action == EditorInfo.IME_ACTION_UNSPECIFIED
        if (plainEnter) sendDownUpKeyEvents(KeyEvent.KEYCODE_ENTER) else currentInputConnection?.performEditorAction(action)
    }

    // ---- appearance

    private fun render(error: String? = null) {
        val listening = dictation != null
        val state = Engine.state
        status?.text = when {
            error != null -> error
            !hasMicrophone() -> getString(R.string.kb_needs_permission)
            listening -> getString(R.string.kb_listening)
            state is Engine.State.Failed -> state.message
            state !is Engine.State.Ready -> getString(R.string.kb_loading)
            else -> getString(R.string.kb_tap_to_speak)
        }
        mic?.setBackgroundResource(if (listening) R.drawable.bg_mic_active else R.drawable.bg_mic)
        mic?.setImageResource(if (listening) R.drawable.ic_stop else R.drawable.ic_mic)
        mic?.contentDescription = getString(if (listening) R.string.kb_stop else R.string.kb_start)
        ring?.visibility = if (listening) View.VISIBLE else View.INVISIBLE

        val languages = (state as? Engine.State.Ready)?.languages.orEmpty()
        language?.visibility = if (languages.isEmpty()) View.INVISIBLE else View.VISIBLE
        language?.text = when {
            prefs.language.isNotEmpty() -> prefs.language.uppercase()
            languages.size == 1 -> languages[0].uppercase()
            else -> getString(R.string.kb_auto)
        }
    }
}
