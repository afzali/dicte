package io.github.afzali.dicte

import android.Manifest
import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.OpenableColumns
import android.provider.Settings
import android.text.Editable
import android.text.TextWatcher
import android.text.format.DateUtils
import android.view.LayoutInflater
import android.view.View
import android.view.inputmethod.InputMethodManager
import android.widget.AdapterView
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.Spinner
import android.widget.Switch
import android.widget.ProgressBar
import android.widget.TextView
import java.io.File
import java.util.Locale

/** Set-up steps, settings, the personal dictionary and the history, on one scrolling page. */
class MainActivity : Activity() {
    private lateinit var prefs: Prefs
    private lateinit var history: HistoryDb
    private var languages: List<String> = emptyList()

    private val onEngine: (Engine.State) -> Unit = { state ->
        findViewById<TextView>(R.id.model_status).text = when (state) {
            is Engine.State.Ready -> getString(R.string.model_ready, state.languages.joinToString(", ") { languageName(it) })
            is Engine.State.Failed -> getString(R.string.model_failed, state.message)
            else -> getString(R.string.kb_loading)
        }
        if (state is Engine.State.Ready && state.languages != languages) {
            languages = state.languages
            fillLanguages()
            fillFileLanguages()
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(R.layout.activity_main)
        prefs = Prefs(this)
        history = HistoryDb(this)

        findViewById<Button>(R.id.enable_keyboard).setOnClickListener {
            startActivity(Intent(Settings.ACTION_INPUT_METHOD_SETTINGS))
        }
        findViewById<Button>(R.id.allow_microphone).setOnClickListener {
            requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), 1)
        }
        findViewById<Button>(R.id.choose_keyboard).setOnClickListener {
            getSystemService(InputMethodManager::class.java).showInputMethodPicker()
        }

        // Tapping the test field while another keyboard is active brings up the chooser, so
        // nobody has to hunt for their keyboard's switch button.
        val tryField = findViewById<EditText>(R.id.try_field)
        val offerDicte = {
            if (keyboardEnabled() && !keyboardSelected()) {
                tryField.postDelayed({ getSystemService(InputMethodManager::class.java).showInputMethodPicker() }, 350)
            }
        }
        tryField.setOnFocusChangeListener { _, focused -> if (focused) offerDicte() }
        tryField.setOnClickListener { offerDicte() }

        bindSwitch(R.id.auto_start, prefs.autoStart) { prefs.autoStart = it }
        bindSwitch(R.id.auto_return, prefs.autoReturn) { prefs.autoReturn = it }
        bindSwitch(R.id.trailing_space, prefs.trailingSpace) { prefs.trailingSpace = it }
        bindSwitch(R.id.keep_history, prefs.keepHistory) { prefs.keepHistory = it }
        bindSwitch(R.id.lip_data, prefs.lipData) { prefs.lipData = it }
        findViewById<Button>(R.id.lip_export).setOnClickListener {
            val save = Intent(Intent.ACTION_CREATE_DOCUMENT)
                .addCategory(Intent.CATEGORY_OPENABLE)
                .setType("application/zip")
                .putExtra(Intent.EXTRA_TITLE, "dicte-lips.zip")
            startActivityForResult(save, SAVE_LIPS)
        }
        findViewById<Button>(R.id.lip_clear).setOnClickListener { button ->
            // Two taps: the first one arms the button.
            if (button.tag == true) {
                LipData.clear(this)
                button.tag = false
                (button as Button).setText(R.string.clear_all)
                showLipData()
            } else {
                button.tag = true
                (button as Button).setText(R.string.tap_again)
                button.postDelayed({
                    button.tag = false
                    button.setText(R.string.clear_all)
                }, 3000)
            }
        }
        bindSwitch(R.id.verb_zwnj, prefs.verbZwnj) { prefs.verbZwnj = it }
        bindSwitch(R.id.suffix_zwnj, prefs.suffixZwnj) { prefs.suffixZwnj = it }
        bindSwitch(R.id.persian_punctuation, prefs.persianPunctuation) { prefs.persianPunctuation = it }
        bindSwitch(R.id.persian_digits, prefs.persianDigits) { prefs.persianDigits = it }

        findViewById<Button>(R.id.add_rule).setOnClickListener { addRule() }
        findViewById<Button>(R.id.clear_history).setOnClickListener { button ->
            // Two taps: the first one arms the button.
            if (button.tag == true) {
                history.clear()
                button.tag = false
                (button as Button).setText(R.string.clear_all)
                showHistory()
            } else {
                button.tag = true
                (button as Button).setText(R.string.tap_again)
                button.postDelayed({
                    button.tag = false
                    button.setText(R.string.clear_all)
                }, 3000)
            }
        }

        // ---- your voice
        findViewById<Button>(R.id.record_voice).setOnClickListener {
            if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
                requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), 1)
            } else {
                Voice.record(this) { showVoice() }
            }
        }
        findViewById<Button>(R.id.delete_voice).setOnClickListener {
            Voice.delete(this)
            showVoice()
        }
        val onlyMine = findViewById<Spinner>(R.id.only_mine)
        onlyMine.adapter = ArrayAdapter(
            this, R.layout.spinner_item,
            listOf(getString(R.string.off), getString(R.string.normal), getString(R.string.strict)),
        ).apply { setDropDownViewResource(android.R.layout.simple_spinner_dropdown_item) }
        onlyMine.setSelection(prefs.onlyMine.coerceIn(0, 2))
        onlyMine.onItemSelectedListener = object : AdapterView.OnItemSelectedListener {
            override fun onItemSelected(parent: AdapterView<*>?, view: View?, position: Int, id: Long) {
                if (position == prefs.onlyMine) return
                prefs.onlyMine = position
                // Needs the user's voice: offer to record it straight away.
                if (position > 0 && !Voice.recorded(this@MainActivity)) findViewById<Button>(R.id.record_voice).performClick()
            }

            override fun onNothingSelected(parent: AdapterView<*>?) {}
        }
        findViewById<EditText>(R.id.my_name).apply {
            setText(prefs.myName)
            addTextChangedListener(object : TextWatcher {
                override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
                override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {}
                override fun afterTextChanged(s: Editable?) {
                    prefs.myName = s?.toString()?.trim().orEmpty()
                }
            })
        }

        // ---- transcribing a file
        bindSwitch(R.id.file_speakers, prefs.fileSpeakers) { prefs.fileSpeakers = it }
        findViewById<Button>(R.id.choose_file).setOnClickListener {
            val pick = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = "*/*"
                putExtra(Intent.EXTRA_MIME_TYPES, arrayOf("audio/*", "video/mp4", "video/webm", "application/ogg"))
            }
            startActivityForResult(pick, PICK_AUDIO)
        }
        findViewById<Button>(R.id.cancel_file).setOnClickListener {
            if (FileJob.handle != 0L) Native.fileCancel(FileJob.handle)
        }

        Engine.observe(onEngine)
        Engine.ensureLoaded(this)
        showRules()
    }

    private val poller = Handler(Looper.getMainLooper())
    private val poll = object : Runnable {
        override fun run() {
            if (pollFile()) poller.postDelayed(this, 400)
        }
    }

    override fun onPause() {
        poller.removeCallbacks(poll)
        super.onPause()
    }

    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        val uri = data?.data
        if (requestCode == PICK_AUDIO && resultCode == RESULT_OK && uri != null) startFile(uri)
        if (requestCode == SAVE_LIPS && resultCode == RESULT_OK && uri != null) exportLips(uri)
    }

    // ---- lip data

    private fun showLipData() {
        val (count, bytes) = LipData.size(this)
        findViewById<TextView>(R.id.lip_status).text =
            if (count == 0) getString(R.string.lip_none)
            else getString(R.string.lip_status, count, bytes / (1024f * 1024f))
        val has = if (count == 0) View.GONE else View.VISIBLE
        findViewById<View>(R.id.lip_export).visibility = has
        findViewById<View>(R.id.lip_clear).visibility = has
    }

    /** Writes the kept mouth pictures to the place the user picked. */
    private fun exportLips(uri: Uri) {
        val status = findViewById<TextView>(R.id.lip_status)
        status.setText(R.string.lip_exporting)
        Thread {
            val done = try {
                contentResolver.openOutputStream(uri)?.use { LipData.export(this, it) } ?: -1
            } catch (e: Exception) {
                -1
            }
            poller.post {
                if (done < 0) status.setText(R.string.lip_export_failed) else status.text = getString(R.string.lip_exported, done)
            }
        }.start()
    }

    // ---- your voice

    private fun showVoice() {
        val recorded = Voice.recorded(this)
        findViewById<TextView>(R.id.voice_status).text = if (recorded) {
            getString(R.string.voice_recorded_on, DateUtils.formatDateTime(this, Voice.file(this).lastModified(), DateUtils.FORMAT_SHOW_DATE))
        } else {
            getString(R.string.voice_not_recorded)
        }
        findViewById<Button>(R.id.record_voice).setText(if (recorded) R.string.voice_record_again else R.string.voice_record)
        findViewById<View>(R.id.delete_voice).visibility = if (recorded) View.VISIBLE else View.GONE
    }

    // ---- transcribing a file

    private val persianDigits get() = prefs.persianDigits || resources.configuration.layoutDirection == View.LAYOUT_DIRECTION_RTL

    /** "Speaker {n}" for the native side, with the number in the interface's digits. */
    private fun speakerTemplate() = getString(R.string.tr_speaker_template)

    private fun startFile(uri: Uri) {
        val state = Engine.state as? Engine.State.Ready ?: return
        if (FileJob.handle != 0L) return
        var name = "recording"
        contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
            if (c.moveToFirst()) name = c.getString(0) ?: name
        }
        // Native code reads real files: copy the recording into the cache, keeping its extension
        // (it tells the decoder the format).
        // Keep the right to read the recording later, to play it back with its transcript.
        val source = runCatching {
            contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
            uri.toString()
        }.getOrDefault("")
        val ext = name.substringAfterLast('.', "m4a").lowercase(Locale.ROOT).take(5)
        val copy = File(cacheDir, "recording.$ext")
        showFile(true, getString(R.string.file_copying), 0)
        Thread {
            val ok = runCatching {
                contentResolver.openInputStream(uri)!!.use { input -> copy.outputStream().use { input.copyTo(it) } }
            }.isSuccess
            runOnUiThread {
                if (!ok) {
                    showFile(false, getString(R.string.file_failed, name), 0)
                    return@runOnUiThread
                }
                val me = prefs.myName.ifBlank { getString(R.string.me) }
                FileJob.title = name
                FileJob.path = copy
                FileJob.source = source
                FileJob.handle = Native.fileStart(
                    state.handle, copy.absolutePath, name, fileLanguages(state.handle), prefs.keywords, prefs.encodedRules,
                    prefs.writingFlags, prefs.fileSpeakers, Voice.file(this).path, me, speakerTemplate(),
                )
                poller.post(poll)
            }
        }.start()
    }

    /** Checks the running job; returns whether to keep polling. */
    private fun pollFile(): Boolean {
        val job = FileJob.handle
        if (job == 0L) return false
        val state = Native.filePoll(job)
        val parts = state.split('\t', limit = 4)
        when (parts[0]) {
            "R" -> {
                val done = parts.getOrNull(1)?.toDoubleOrNull() ?: 0.0
                val total = parts.getOrNull(2)?.toDoubleOrNull() ?: 0.0
                val text = if (parts.getOrNull(3) == "1") getString(R.string.file_speakers_step)
                else if (total > 0) getString(R.string.file_progress, (done * 100 / total).toInt(), Transcripts.clock(total, persianDigits))
                else getString(R.string.file_working)
                showFile(true, text, if (total > 0) (done * 1000 / total).toInt() else 0)
                return true
            }
            "D" -> {
                // Speaker numbers in the interface's digits.
                val json = org.json.JSONObject(state.substringAfter('\t'))
                if (persianDigits) json.optJSONArray("speakers")?.let { names ->
                    for (i in 0 until names.length()) names.put(i, names.getString(i).map { if (it in '0'..'9') '۰' + (it - '0') else it }.joinToString(""))
                }
                json.put("source", FileJob.source)
                val id = Transcripts.add(this, json.toString())
                // With history off only the transcript just made stays (to read and export), until the next.
                Transcripts.trim(this, maxCount = if (prefs.keepHistory) Int.MAX_VALUE else 1)
                finishJob()
                showFile(false, "", 0)
                showTranscripts()
                startActivity(Intent(this, TranscriptActivity::class.java).putExtra(TranscriptActivity.EXTRA_ID, id))
            }
            else -> {
                val message = parts.getOrNull(1).orEmpty()
                finishJob()
                showFile(false, if (message == "cancelled") getString(R.string.file_cancelled) else getString(R.string.file_failed, message), 0)
            }
        }
        return false
    }

    private fun finishJob() {
        Native.fileFree(FileJob.handle)
        FileJob.handle = 0L
        FileJob.path?.delete()
        FileJob.path = null
    }

    private fun showFile(running: Boolean, status: String, progress: Int) {
        findViewById<View>(R.id.choose_file).isEnabled = !running
        findViewById<View>(R.id.cancel_file).visibility = if (running) View.VISIBLE else View.GONE
        findViewById<ProgressBar>(R.id.file_progress).apply {
            visibility = if (running) View.VISIBLE else View.GONE
            this.progress = progress
        }
        findViewById<TextView>(R.id.file_status).apply {
            text = status
            visibility = if (status.isEmpty()) View.GONE else View.VISIBLE
        }
    }

    private fun showTranscripts() {
        val list = findViewById<LinearLayout>(R.id.transcripts)
        list.removeAllViews()
        val all = Transcripts.list(this)
        findViewById<View>(R.id.transcripts_empty).visibility = if (all.isEmpty()) View.VISIBLE else View.GONE
        for ((id, t) in all) {
            val row = LayoutInflater.from(this).inflate(R.layout.item_transcript, list, false)
            row.findViewById<TextView>(R.id.title).text = t.optString("title")
            val meta = mutableListOf(
                DateUtils.getRelativeDateTimeString(this, t.optLong("created") * 1000, DateUtils.MINUTE_IN_MILLIS, DateUtils.WEEK_IN_MILLIS, 0).toString(),
                Transcripts.clock(t.optDouble("duration", 0.0), persianDigits),
                getString(R.string.tr_words, Transcripts.words(t)),
            )
            val speakers = t.optJSONArray("speakers")?.length() ?: 0
            if (speakers > 0) meta += getString(R.string.tr_speaker_count, speakers)
            row.findViewById<TextView>(R.id.meta).text = meta.joinToString("  ·  ")
            row.setOnClickListener {
                startActivity(Intent(this, TranscriptActivity::class.java).putExtra(TranscriptActivity.EXTRA_ID, id))
            }
            row.findViewById<View>(R.id.delete).setOnClickListener {
                Transcripts.delete(this, id)
                showTranscripts()
            }
            list.addView(row)
        }
    }

    override fun onResume() {
        super.onResume()
        showSteps()
        showHistory()
        showVoice()
        showTranscripts()
        showLipData()
        if (FileJob.handle != 0L) poller.post(poll)
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        // The keyboard picker is a dialog over this screen; refresh when it closes.
        if (hasFocus) showSteps()
    }

    override fun onDestroy() {
        Engine.removeObserver(onEngine)
        history.close()
        super.onDestroy()
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        showSteps()
    }

    companion object {
        private const val PICK_AUDIO = 7
        private const val SAVE_LIPS = 8
    }

    // ---- set-up steps

    private fun keyboardEnabled() = getSystemService(InputMethodManager::class.java)
        .enabledInputMethodList.any { it.packageName == packageName }

    private fun keyboardSelected() =
        Settings.Secure.getString(contentResolver, Settings.Secure.DEFAULT_INPUT_METHOD)?.startsWith("$packageName/") == true

    private fun showSteps() {
        val microphone = checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED
        step(R.id.step_keyboard, R.id.enable_keyboard, keyboardEnabled())
        step(R.id.step_microphone, R.id.allow_microphone, microphone)
        step(R.id.step_choose, R.id.choose_keyboard, keyboardSelected())
    }

    /** A finished step shows a check mark and loses its button. */
    private fun step(label: Int, button: Int, done: Boolean) {
        val text = findViewById<TextView>(label)
        text.setCompoundDrawablesRelativeWithIntrinsicBounds(if (done) R.drawable.ic_check else R.drawable.ic_dot, 0, 0, 0)
        text.alpha = if (done) 0.6f else 1f
        findViewById<View>(button).visibility = if (done) View.GONE else View.VISIBLE
    }

    // ---- settings

    private fun bindSwitch(id: Int, value: Boolean, save: (Boolean) -> Unit) {
        findViewById<Switch>(id).apply {
            isChecked = value
            setOnCheckedChangeListener { _, checked -> save(checked) }
        }
    }

    private fun languageName(code: String): String {
        val name = Locale.forLanguageTag(code.replace('_', '-')).getDisplayLanguage(Locale.getDefault())
        return if (name.isBlank()) code else name.replaceFirstChar { it.titlecase(Locale.getDefault()) }
    }

    private fun fillLanguages() {
        val spinner = findViewById<Spinner>(R.id.language)
        val names = listOf(getString(R.string.automatic)) + languages.map { languageName(it) }
        spinner.adapter = ArrayAdapter(this, R.layout.spinner_item, names).apply {
            setDropDownViewResource(android.R.layout.simple_spinner_dropdown_item)
        }
        spinner.setSelection(languages.indexOf(prefs.language) + 1)
        spinner.onItemSelectedListener = object : AdapterView.OnItemSelectedListener {
            override fun onItemSelected(parent: AdapterView<*>?, view: View?, position: Int, id: Long) {
                prefs.language = languages.getOrNull(position - 1) ?: ""
            }

            override fun onNothingSelected(parent: AdapterView<*>?) {}
        }
    }

    /** The languages to transcribe a file in (files have their own setting; by default Persian). */
    private fun fileLanguages(engine: Long): String = Native.fileLanguages(engine, prefs.fileLanguage ?: "*", prefs.language)

    private fun fillFileLanguages() {
        val engine = (Engine.state as? Engine.State.Ready)?.handle ?: return
        val spinner = findViewById<Spinner>(R.id.file_language)
        val names = listOf(getString(R.string.automatic_slower)) + languages.map { languageName(it) }
        spinner.adapter = ArrayAdapter(this, R.layout.spinner_item, names).apply {
            setDropDownViewResource(android.R.layout.simple_spinner_dropdown_item)
        }
        val shown = languages.indexOf(fileLanguages(engine).split(',').firstOrNull { it.isNotBlank() }) + 1
        spinner.setSelection(shown)
        spinner.onItemSelectedListener = object : AdapterView.OnItemSelectedListener {
            override fun onItemSelected(parent: AdapterView<*>?, view: View?, position: Int, id: Long) {
                // the default stays the default until the user picks something else
                if (position != shown || prefs.fileLanguage != null) prefs.fileLanguage = languages.getOrNull(position - 1) ?: ""
            }

            override fun onNothingSelected(parent: AdapterView<*>?) {}
        }
    }

    // ---- dictionary

    private fun addRule() {
        val from = findViewById<EditText>(R.id.rule_from)
        val to = findViewById<EditText>(R.id.rule_to)
        if (from.text.isBlank() || to.text.isBlank()) return
        prefs.rules = prefs.rules + Rule(from.text.toString().trim(), to.text.toString().trim())
        from.text.clear()
        to.text.clear()
        showRules()
    }

    private fun showRules() {
        val list = findViewById<LinearLayout>(R.id.rules)
        list.removeAllViews()
        val rules = prefs.rules
        findViewById<View>(R.id.rules_empty).visibility = if (rules.isEmpty()) View.VISIBLE else View.GONE
        rules.forEachIndexed { index, rule ->
            val row = LayoutInflater.from(this).inflate(R.layout.item_rule, list, false)
            row.findViewById<TextView>(R.id.from).text = rule.from
            row.findViewById<TextView>(R.id.to).text = rule.to
            row.findViewById<View>(R.id.delete).setOnClickListener {
                prefs.rules = prefs.rules.filterIndexed { i, _ -> i != index }
                showRules()
            }
            list.addView(row)
        }
    }

    // ---- history

    private fun appLabel(packageName: String): String = try {
        packageManager.getApplicationLabel(packageManager.getApplicationInfo(packageName, 0)).toString()
    } catch (e: PackageManager.NameNotFoundException) {
        packageName
    }

    private fun showHistory() {
        val list = findViewById<LinearLayout>(R.id.history)
        list.removeAllViews()
        val entries = history.list()
        findViewById<View>(R.id.history_empty).visibility = if (entries.isEmpty()) View.VISIBLE else View.GONE
        findViewById<View>(R.id.clear_history).visibility = if (entries.isEmpty()) View.GONE else View.VISIBLE
        for (entry in entries) {
            val row = LayoutInflater.from(this).inflate(R.layout.item_history, list, false)
            row.findViewById<TextView>(R.id.text).text = entry.text
            val meta = mutableListOf(
                DateUtils.getRelativeDateTimeString(this, entry.time, DateUtils.MINUTE_IN_MILLIS, DateUtils.WEEK_IN_MILLIS, 0).toString()
            )
            if (entry.app.isNotEmpty()) meta += appLabel(entry.app)
            if (entry.language.isNotEmpty()) meta += entry.language.uppercase()
            row.findViewById<TextView>(R.id.meta).text = meta.joinToString("  ·  ")
            row.findViewById<View>(R.id.copy).setOnClickListener {
                getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("Dicte", entry.text))
            }
            row.findViewById<View>(R.id.delete).setOnClickListener {
                history.delete(entry.id)
                showHistory()
            }
            list.addView(row)
        }
    }
}
