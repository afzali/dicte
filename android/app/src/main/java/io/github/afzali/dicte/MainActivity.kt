package io.github.afzali.dicte

import android.Manifest
import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Bundle
import android.provider.Settings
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
import android.widget.TextView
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

        Engine.observe(onEngine)
        Engine.ensureLoaded(this)
        showRules()
    }

    override fun onResume() {
        super.onResume()
        showSteps()
        showHistory()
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
