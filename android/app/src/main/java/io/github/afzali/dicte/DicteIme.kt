package io.github.afzali.dicte

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.SurfaceTexture
import android.inputmethodservice.InputMethodService
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.text.SpannableStringBuilder
import android.text.Spanned
import android.text.TextPaint
import android.text.method.LinkMovementMethod
import android.text.style.BackgroundColorSpan
import android.text.style.ClickableSpan
import android.text.style.ForegroundColorSpan
import android.view.ContextThemeWrapper
import android.view.KeyEvent
import android.view.LayoutInflater
import android.view.TextureView
import android.view.View
import android.view.inputmethod.EditorInfo
import android.text.InputType
import android.view.WindowManager
import org.json.JSONObject
import android.view.inputmethod.InputMethodManager
import android.widget.ImageButton
import android.widget.ScrollView
import android.widget.TextView
import java.io.File

/**
 * The voice keyboard. It has one job: turn speech into text in whatever field is focused. The
 * text being recognised is shown inside the field itself (as composing text) and becomes final
 * sentence by sentence.
 *
 * With the draft on, the text stays in the keyboard instead, where it can be corrected by voice
 * (the wake word, then what to change) or by touching a word, and goes into the field when the
 * user inserts it.
 */
class DicteIme : InputMethodService(), Dictation.Listener, LipCamera.Listener {
    private lateinit var prefs: Prefs
    private lateinit var history: HistoryDb

    private var root: View? = null
    private var status: TextView? = null
    private var language: TextView? = null
    private var mic: ImageButton? = null
    private var ring: View? = null
    private var micArea: View? = null
    private var draftToggle: TextView? = null
    private var draftPanel: View? = null
    private var draftScroll: ScrollView? = null
    private var draftText: TextView? = null
    private var draftActions: View? = null
    private var wordActions: View? = null
    private var wordLabel: TextView? = null
    private var confirmActions: View? = null
    private var draftCommand: TextView? = null
    private var cameraToggle: TextView? = null
    private var cameraView: TextureView? = null
    private var cameraInfo: TextView? = null

    private var lipsTrain: View? = null
    private var lipsPanel: View? = null
    private var lipsPrompt: TextView? = null

    private var camera: LipCamera? = null

    // Keeps mouth pictures with what was said, while the user has that turned on (see [LipData]).
    @Volatile
    private var recorder: LipRecorder? = null
    private var shown = false
    private val main = Handler(Looper.getMainLooper())

    // Lips. The camera thread reads these while frames come in.
    /** The phrase being taught, or null. */
    @Volatile
    private var teaching: String? = null

    /** When the microphone last heard something loud enough to be speech (elapsed real time). */
    @Volatile
    private var loudAt = 0L

    /** Camera thread only: when the mouth started the movement under way. */
    private var mouthMovedAt = 0L
    private var teachIndex = 0
    private var teachTaken = 0
    private var lipLine = ""
    private var cameraLine = ""

    private var dictation: Dictation? = null
    private val spoken = mutableListOf<String>()
    private var spokenLanguage = ""
    private var wantsToListen = false
    private var shownLevel = 0f

    // The draft (a [Native] handle, made on first use), the sentence still being recognised,
    // what the last command came to, and how long the user spoke into this draft.
    private var draft = 0L
    private var partial = ""
    private var note: String? = null
    private var draftMs = 0L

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
        stopCamera()
        if (draft != 0L) Native.draftFree(draft)
        draft = 0L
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
        micArea = view.findViewById(R.id.mic_area)
        draftToggle = view.findViewById(R.id.draft_toggle)
        draftPanel = view.findViewById(R.id.draft_panel)
        draftScroll = view.findViewById(R.id.draft_scroll)
        draftText = view.findViewById(R.id.draft_text)
        draftActions = view.findViewById(R.id.draft_actions)
        wordActions = view.findViewById(R.id.word_actions)
        wordLabel = view.findViewById(R.id.word_label)
        confirmActions = view.findViewById(R.id.confirm_actions)
        draftCommand = view.findViewById(R.id.draft_command)
        draftText?.movementMethod = LinkMovementMethod.getInstance()
        draftText?.highlightColor = 0
        setUpDraft(view)
        cameraToggle = view.findViewById(R.id.camera_toggle)
        cameraView = view.findViewById(R.id.camera_view)
        cameraInfo = view.findViewById(R.id.camera_info)
        lipsTrain = view.findViewById(R.id.lips_train)
        lipsPanel = view.findViewById(R.id.lips_panel)
        lipsPrompt = view.findViewById(R.id.lips_prompt)
        lipsTrain?.setOnClickListener { if (teaching == null) teach(0) else teach(-1) }
        view.findViewById<View>(R.id.lips_skip).setOnClickListener { teach(teachIndex + 1) }
        view.findViewById<View>(R.id.lips_done).setOnClickListener { teach(-1) }
        cameraToggle?.setOnClickListener {
            if (!hasCamera()) {
                // A keyboard cannot ask for permissions itself; this asks and turns the camera on.
                startActivity(Intent(this, CameraPermissionActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
            } else {
                prefs.camera = !prefs.camera
                if (prefs.camera) startCamera() else stopCamera()
                render()
            }
        }
        cameraView?.surfaceTextureListener = object : TextureView.SurfaceTextureListener {
            override fun onSurfaceTextureAvailable(texture: SurfaceTexture, width: Int, height: Int) = startCamera()

            override fun onSurfaceTextureSizeChanged(texture: SurfaceTexture, width: Int, height: Int) = Unit

            override fun onSurfaceTextureDestroyed(texture: SurfaceTexture): Boolean {
                stopCamera()
                return true
            }

            override fun onSurfaceTextureUpdated(texture: SurfaceTexture) = Unit
        }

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
        view.findViewById<View>(R.id.backspace).setOnClickListener {
            // With text in the draft, the key takes its last word; otherwise it works on the field.
            val last = if (prefs.draft) words(draftNow()).lastIndex else -1
            if (last >= 0) edit { Native.draftDeleteWord(draftHandle(), last) } else sendDownUpKeyEvents(KeyEvent.KEYCODE_DEL)
        }
        view.findViewById<View>(R.id.enter).setOnClickListener {
            // Enter sends what the user sees: the draft goes in first.
            if (prefs.draft) insertDraft()
            pressEnter()
        }
        render()
        return view
    }

    override fun onStartInputView(info: EditorInfo?, restarting: Boolean) {
        super.onStartInputView(info, restarting)
        shown = true
        render()
        startCamera()
        if (prefs.autoStart && dictation == null && !restarting) startListening()
    }

    override fun onFinishInputView(finishingInput: Boolean) {
        wantsToListen = false
        shown = false
        stopListening()
        stopCamera()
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
        if (prefs.draft) return onDraftEvents(events)
        val input = currentInputConnection ?: return
        for (event in events) {
            when (event) {
                is Event.Partial -> input.setComposingText(event.text, 1)
                is Event.Commit -> {
                    keepLips(event)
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
        if (level > SPEECH_LEVEL) loudAt = SystemClock.elapsedRealtime()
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
        if (prefs.draft) {
            // The text is in the draft; it reaches the field and the history when it is inserted.
            partial = ""
            if (!cancelled) draftMs += durationMs
            spoken.clear()
            render(error)
            return
        }
        currentInputConnection?.finishComposingText()
        val text = spoken.joinToString(" ")
        if (!cancelled && text.isNotBlank() && prefs.keepHistory) {
            history.add(text, currentInputEditorInfo?.packageName ?: "", spokenLanguage, durationMs)
        }
        spoken.clear()
        render(error)
        if (error == null && !cancelled && prefs.autoReturn && text.isNotBlank()) switchKeyboard()
    }

    // ---- the camera

    private fun hasCamera() = checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED

    /** Opens the camera if it is wanted, allowed, and the keyboard and its preview are on screen. */
    private fun startCamera() {
        if (!shown || !prefs.camera || !hasCamera() || camera != null) return
        val view = cameraView ?: return
        view.visibility = View.VISIBLE
        // The preview's surface comes a moment after the view is shown; its listener calls back.
        val texture = view.surfaceTexture ?: return
        cameraLine = getString(R.string.kb_camera_starting)
        lipLine = ""
        showCameraInfo()
        cameraInfo?.visibility = View.VISIBLE
        lipsTrain?.visibility = View.VISIBLE
        // Nothing is kept from a password field, or where the app asked for no learning.
        if (prefs.lipData && !sensitive()) recorder = LipRecorder(this)
        camera = LipCamera(this, this).also {
            it.wantCrops = recorder != null
            it.start(texture)
        }
    }

    /** True for fields whose content should leave no trace: passwords, private browsing. */
    private fun sensitive(): Boolean {
        val info = currentInputEditorInfo ?: return false
        if ((info.imeOptions and EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING) != 0) return true
        val kind = info.inputType and InputType.TYPE_MASK_CLASS
        val variation = info.inputType and InputType.TYPE_MASK_VARIATION
        return when (kind) {
            InputType.TYPE_CLASS_TEXT -> variation == InputType.TYPE_TEXT_VARIATION_PASSWORD ||
                variation == InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD ||
                variation == InputType.TYPE_TEXT_VARIATION_WEB_PASSWORD
            InputType.TYPE_CLASS_NUMBER -> variation == InputType.TYPE_NUMBER_VARIATION_PASSWORD
            else -> false
        }
    }

    /** How the picture is turned, for whoever reads the kept pictures later. */
    private fun pictureMeta(): JSONObject {
        @Suppress("DEPRECATION")
        val turned = getSystemService(WindowManager::class.java).defaultDisplay.rotation * 90
        return JSONObject()
            .put("sensor_orientation", camera?.sensorOrientation ?: 0)
            .put("display_rotation", turned)
            .put("region", if (camera?.onMouth == true) "mouth" else "face")
            .put("language", spokenLanguage)
    }

    /** Keeps the mouth pictures taken while [event]'s sentence was said, if the user wants that. */
    private fun keepLips(event: Event.Commit) {
        val recorder = recorder ?: return
        if (event.originMs == 0L || event.words.isEmpty()) return
        val words = event.words.map {
            LipRecorder.Word(it.text, event.originMs + (it.start * 1000).toLong(), event.originMs + (it.end * 1000).toLong(), it.confidence)
        }
        recorder.save(words.first().startMs - AROUND_MS, words.last().endMs + AROUND_MS, event.text, "voiced", words, pictureMeta())
        showCameraInfo()
    }

    private fun stopCamera() {
        camera?.stop()
        camera = null
        recorder?.close()
        recorder = null
        teach(-1)
        cameraView?.visibility = View.GONE
        cameraInfo?.visibility = View.GONE
        lipsTrain?.visibility = View.GONE
    }

    private fun showCameraInfo() {
        val lines = mutableListOf(cameraLine)
        if (lipLine.isNotEmpty()) lines += lipLine
        recorder?.let { lines += getString(R.string.kb_lips_keeping, it.saved) }
        cameraInfo?.text = lines.joinToString("\n")
    }

    // ---- lips: silent phrases, taught by the user and matched against the mouth's movement

    private fun lips(): Long = Lips.handle(this)

    /** What can be said silently: the wake word, then the commands worth having without a sound. */
    private fun phrases(): List<String> =
        prefs.wakeWords.lines().map { it.trim() }.filter { it.isNotEmpty() } + SILENT_COMMANDS

    /** Teaches phrase number [index] ([EXAMPLES] silent examples each); out of range ends teaching. */
    private fun teach(index: Int) {
        val list = phrases()
        teachIndex = index
        teachTaken = 0
        teaching = list.getOrNull(index)
        lipsPanel?.visibility = if (teaching != null) View.VISIBLE else View.GONE
        lipsPrompt?.text = teaching?.let { getString(R.string.kb_lips_prompt, it, 1, EXAMPLES) } ?: ""
        lipsTrain?.alpha = if (teaching != null) 1f else 0.7f
    }

    override fun onMouthFrame(grid: ByteArray?, crop: ByteArray?, atMs: Long): Float {
        if (crop != null) recorder?.frame(crop, atMs)
        val lips = lips()
        when (Native.lipsPush(lips, grid ?: NO_FACE, atMs)) {
            1 -> mouthMovedAt = atMs
            2 -> {
                val phrase = teaching
                if (phrase != null) {
                    if (Native.lipsRecord(lips, phrase) > 0) {
                        // A silent example whose text is known: the rarest material there is.
                        val from = mouthMovedAt
                        main.post {
                            recorder?.save(from - AROUND_MS, atMs, phrase, "silent", emptyList(), pictureMeta())
                            onExample(phrase)
                        }
                    }
                } else if (loudAt < mouthMovedAt - 300) {
                    // Nothing was heard while the mouth moved: it was said silently.
                    val found = Native.lipsRecognise(lips)
                    if (found.isNotEmpty()) main.post { onSilent(found) }
                }
            }
        }
        return Native.lipsMotion(lips)
    }

    /** One more example of the phrase being taught was recorded. */
    private fun onExample(phrase: String) {
        if (teaching != phrase) return
        teachTaken++
        if (teachTaken >= EXAMPLES) teach(teachIndex + 1)
        else lipsPrompt?.text = getString(R.string.kb_lips_prompt, phrase, teachTaken + 1, EXAMPLES)
    }

    /** A silent movement was matched (see [Native.lipsRecognise]). */
    private fun onSilent(found: String) {
        val parts = found.split('\t')
        val phrase = parts.getOrElse(1) { "" }
        if (parts[0] != "A") {
            lipLine = getString(R.string.kb_lips_unsure, phrase)
            showCameraInfo()
            return
        }
        lipLine = getString(R.string.kb_lips_heard, phrase)
        showCameraInfo()
        // Silent phrases are commands for the draft; without it there is nothing to command.
        if (!prefs.draft) return
        note = null
        Native.draftListen(draftHandle())
        val wake = prefs.wakeWords.lines().any { it.trim() == phrase }
        // The wake word alone leaves the draft waiting for the command, spoken or silent.
        if (!wake) outcome(Native.draftHear(draftHandle(), phrase, ""))
        render()
    }

    override fun onCamera(stats: LipCamera.Stats) {
        val found = { yes: Boolean -> getString(if (yes) R.string.kb_camera_yes else R.string.kb_camera_no) }
        cameraLine = getString(
            R.string.kb_camera_stats,
            stats.framesPerSecond,
            if (stats.findsFaces) found(stats.face) else getString(R.string.kb_camera_unsupported),
            if (stats.findsFaces && stats.face) found(stats.mouth) else "-",
            stats.motion,
        )
        showCameraInfo()
    }

    override fun onCameraError(message: String) {
        // Keep the message on screen: whether a keyboard may use the camera is what is being tried.
        camera = null
        teach(-1)
        cameraView?.visibility = View.GONE
        lipsTrain?.visibility = View.GONE
        cameraInfo?.text = getString(R.string.kb_camera_failed, message)
        cameraInfo?.visibility = View.VISIBLE
    }

    // ---- the draft

    private fun draftHandle(): Long {
        if (draft == 0L) draft = Native.draftNew()
        return draft
    }

    private fun draftNow(): String = if (draft == 0L) "" else Native.draftText(draft)

    /** Where the whitespace-separated words of [text] are; the native side counts them the same way. */
    private fun words(text: String): List<IntRange> {
        val out = mutableListOf<IntRange>()
        var start = -1
        for (i in text.indices) {
            val space = text[i].isWhitespace() || text[i] == '\u00a0' || text[i] == '\u2007' || text[i] == '\u202f'
            if (space && start >= 0) {
                out += start until i
                start = -1
            } else if (!space && start < 0) {
                start = i
            }
        }
        if (start >= 0) out += start until text.length
        return out
    }

    /** Changes the draft from a touch, then shows it. */
    private fun edit(change: () -> Unit) {
        note = null
        change()
        render()
    }

    private fun setUpDraft(view: View) {
        draftToggle?.setOnClickListener {
            // Turning the draft off must not lose what is in it.
            if (prefs.draft) insertDraft()
            prefs.draft = !prefs.draft
            partial = ""
            note = null
            render()
        }
        view.findViewById<View>(R.id.draft_undo).setOnClickListener {
            edit { if (!Native.draftUndo(draftHandle())) note = getString(R.string.kb_cmd_nothing_to_undo) }
        }
        draftCommand?.setOnClickListener {
            edit { if (Native.draftMode(draftHandle()) == 1) Native.draftCancel(draftHandle()) else Native.draftListen(draftHandle()) }
            if (Native.draftMode(draftHandle()) == 1 && dictation == null) startListening()
        }
        view.findViewById<View>(R.id.draft_clear).setOnClickListener {
            // The same as saying it, so a long text asks first and a short one can be undone.
            edit {
                Native.draftListen(draftHandle())
                outcome(Native.draftHear(draftHandle(), "همه رو پاک کن", ""))
            }
        }
        view.findViewById<View>(R.id.draft_insert).setOnClickListener { insertDraft() }
        view.findViewById<View>(R.id.word_respeak).setOnClickListener {
            val word = Native.draftReviewed(draftHandle())
            edit { Native.draftRespeak(draftHandle(), word) }
            if (dictation == null) startListening()
        }
        view.findViewById<View>(R.id.word_delete).setOnClickListener {
            val word = Native.draftReviewed(draftHandle())
            edit {
                Native.draftCancel(draftHandle())
                Native.draftDeleteWord(draftHandle(), word)
            }
        }
        view.findViewById<View>(R.id.word_close).setOnClickListener { edit { Native.draftCancel(draftHandle()) } }
        view.findViewById<View>(R.id.confirm_yes).setOnClickListener { edit { outcome(Native.draftConfirm(draftHandle())) } }
        view.findViewById<View>(R.id.confirm_no).setOnClickListener { edit { Native.draftCancel(draftHandle()) } }
    }

    private fun onDraftEvents(events: List<Event>) {
        for (event in events) {
            when (event) {
                is Event.Partial -> partial = event.text
                is Event.Commit -> {
                    partial = ""
                    keepLips(event)
                    val sentence = Native.process(event.text, prefs.encodedRules, prefs.writingFlags)
                    if (sentence.isNotBlank()) {
                        note = null
                        outcome(Native.draftHear(draftHandle(), sentence, prefs.wakeWords))
                    }
                }
                is Event.Language -> spokenLanguage = event.code
            }
        }
        render()
    }

    /** Acts on what a sentence or a confirmation came to (see [Native.draftHear]). */
    private fun outcome(encoded: String) {
        val parts = encoded.split('\t')
        when (parts[0]) {
            "H" -> when (parts.getOrNull(1)) {
                "done" -> insertDraft()
                "pause" -> stopListening()
            }
            "U" -> note = when (parts.getOrNull(1)) {
                "missing" -> getString(R.string.kb_cmd_missing, parts.getOrElse(2) { "" })
                "ambiguous" -> getString(R.string.kb_cmd_ambiguous, parts.getOrElse(2) { "" })
                "undo" -> getString(R.string.kb_cmd_nothing_to_undo)
                "choice" -> getString(R.string.kb_cmd_no_choice)
                else -> getString(R.string.kb_cmd_unknown)
            }
        }
    }

    /** Puts the draft into the field and starts a new one. Without a field the draft is kept. */
    private fun insertDraft() {
        val text = draftNow()
        if (text.isBlank()) return
        val input = currentInputConnection ?: return
        input.commitText(if (prefs.trailingSpace) "$text " else text, 1)
        if (prefs.keepHistory) history.add(text, currentInputEditorInfo?.packageName ?: "", spokenLanguage, draftMs)
        Native.draftClear(draftHandle())
        draftMs = 0L
        partial = ""
        note = null
        render()
    }

    private inner class WordSpan(private val index: Int) : ClickableSpan() {
        override fun onClick(widget: View) = edit { Native.draftSelect(draftHandle(), index) }

        // A word looks like text, not like a link.
        override fun updateDrawState(paint: TextPaint) = Unit
    }

    private fun renderDraft() {
        val on = prefs.draft
        draftPanel?.visibility = if (on) View.VISIBLE else View.GONE
        draftToggle?.alpha = if (on) 1f else 0.45f
        // The microphone gives up some room to the draft.
        micArea?.let { area ->
            val height = ((if (on) 84 else 124) * resources.displayMetrics.density).toInt()
            if (area.layoutParams.height != height) {
                area.layoutParams.height = height
                area.requestLayout()
            }
        }
        if (!on) return

        val text = draftNow()
        val selected = if (draft == 0L) -1 else Native.draftReviewed(draft)
        val mode = if (draft == 0L) 0 else Native.draftMode(draft)
        val spans = words(text)
        val shown = SpannableStringBuilder(text)
        spans.forEachIndexed { i, range ->
            shown.setSpan(WordSpan(i), range.first, range.last + 1, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            if (i == selected) {
                shown.setSpan(BackgroundColorSpan(getColor(R.color.accent_soft)), range.first, range.last + 1, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            }
        }
        if (partial.isNotBlank()) {
            // The sentence still being recognised, muted: it may still change, or be a command.
            val start = shown.length
            shown.append(if (text.isEmpty() || text.endsWith('\n')) partial else " $partial")
            shown.setSpan(ForegroundColorSpan(getColor(R.color.muted)), start, shown.length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
        }
        draftText?.text = shown
        draftScroll?.post { draftScroll?.fullScroll(View.FOCUS_DOWN) }

        val word = spans.getOrNull(selected)
        confirmActions?.visibility = if (mode == 3) View.VISIBLE else View.GONE
        wordActions?.visibility = if (mode != 3 && word != null) View.VISIBLE else View.GONE
        draftActions?.visibility = if (mode != 3 && word == null) View.VISIBLE else View.GONE
        wordLabel?.text = word?.let { text.substring(it.first, it.last + 1) } ?: ""
        draftCommand?.alpha = if (mode == 1) 1f else 0.7f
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
        renderDraft()
        cameraToggle?.alpha = if (prefs.camera && hasCamera()) 1f else 0.45f
        val listening = dictation != null
        val state = Engine.state
        val waiting = if (prefs.draft && draft != 0L) Native.draftMode(draft) else 0
        status?.text = when {
            error != null -> error
            !hasMicrophone() -> getString(R.string.kb_needs_permission)
            prefs.draft && note != null -> note
            listening && waiting == 1 -> getString(R.string.kb_say_command)
            listening && waiting == 2 -> getString(R.string.kb_say_word)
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

    private companion object {
        /** Loudness (0..1 RMS) above which the microphone is hearing speech rather than a room. */
        const val SPEECH_LEVEL = 0.02f

        /** Pictures kept before and after a sentence, in milliseconds: the mouth starts early. */
        private const val AROUND_MS = 300L

        /** Silent examples asked for per phrase when teaching. */
        const val EXAMPLES = 3

        val NO_FACE = ByteArray(0)

        /** Commands offered for teaching, as the draft understands them when spoken. */
        val SILENT_COMMANDS = listOf("برگردون", "کلمه آخر رو پاک کن", "جمله آخر رو پاک کن", "خط جدید", "تموم شد")
    }
}
