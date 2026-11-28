package io.github.afzali.dicte

import android.app.Activity
import android.app.AlertDialog
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.media.MediaPlayer
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.text.format.DateUtils
import android.view.Gravity
import android.view.View
import android.widget.AdapterView
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.CheckBox
import android.widget.EditText
import android.widget.HorizontalScrollView
import android.widget.ImageButton
import android.widget.LinearLayout
import android.widget.SeekBar
import android.widget.Spinner
import android.widget.TextView
import org.json.JSONArray
import org.json.JSONObject

/**
 * One transcript: read it in either direction, with or without times and speaker names; correct
 * a paragraph, name a speaker, change who said something; copy, share or delete it.
 */
class TranscriptActivity : Activity() {
    private lateinit var prefs: Prefs
    private lateinit var id: String
    private lateinit var transcript: JSONObject

    /** The recording, when the file it came from can still be opened. */
    private var player: MediaPlayer? = null
    private var ready = false
    private var playing = -1 // paragraph being played
    private val rows = mutableListOf<View>()
    private val ticker = Handler(Looper.getMainLooper())
    private val tick = object : Runnable {
        override fun run() {
            updatePlayer()
            ticker.postDelayed(this, 250)
        }
    }

    private val colors = intArrayOf(
        0xFF7C6CF6.toInt(), 0xFF2FB67C.toInt(), 0xFFE0921A.toInt(), 0xFF3B8EEA.toInt(),
        0xFFF0566A.toInt(), 0xFFB45CE6.toInt(), 0xFF22A9A9.toInt(), 0xFFD9774A.toInt(),
    )

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(R.layout.activity_transcript)
        prefs = Prefs(this)
        id = intent.getStringExtra(EXTRA_ID) ?: return finish()
        transcript = Transcripts.load(this, id) ?: return finish()

        bind(R.id.show_times, prefs.showTimes) { prefs.showTimes = it }
        bind(R.id.show_names, prefs.showNames) { prefs.showNames = it }
        bind(R.id.show_marks, prefs.showMarks) { prefs.showMarks = it }

        val direction = findViewById<Spinner>(R.id.direction)
        direction.adapter = ArrayAdapter(
            this, R.layout.spinner_item,
            listOf(getString(R.string.tr_auto), getString(R.string.tr_rtl), getString(R.string.tr_ltr)),
        ).apply { setDropDownViewResource(android.R.layout.simple_spinner_dropdown_item) }
        direction.setSelection(transcript.optInt("direction", 0).coerceIn(0, 2))
        direction.onItemSelectedListener = object : AdapterView.OnItemSelectedListener {
            override fun onItemSelected(parent: AdapterView<*>?, view: View?, position: Int, rowId: Long) {
                if (position != transcript.optInt("direction", 0)) change { it.put("direction", position) }
            }

            override fun onNothingSelected(parent: AdapterView<*>?) {}
        }

        findViewById<Button>(R.id.copy).setOnClickListener {
            getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("Dicte", text(false)))
        }
        findViewById<Button>(R.id.apply_dictionary).setOnClickListener { applyDictionary() }
        findViewById<Button>(R.id.share_text).setOnClickListener { share(false) }
        findViewById<Button>(R.id.share_md).setOnClickListener { share(true) }
        findViewById<Button>(R.id.save_nepi).setOnClickListener {
            // the user picks where the file goes (Downloads, Drive…); written in onActivityResult
            val name = transcript.optString("title").substringBeforeLast('.').ifBlank { "transcript" }
            startActivityForResult(
                Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
                    addCategory(Intent.CATEGORY_OPENABLE)
                    type = "application/json"
                    putExtra(Intent.EXTRA_TITLE, "$name.nepi.json")
                },
                SAVE_NEPI,
            )
        }
        findViewById<Button>(R.id.delete).setOnClickListener { button ->
            if (button.tag == true) {
                Transcripts.delete(this, id)
                finish()
            } else {
                button.tag = true
                (button as Button).setText(R.string.tap_again)
                button.postDelayed({
                    button.tag = false
                    button.setText(R.string.delete)
                }, 3000)
            }
        }
        render()
        openPlayer()
    }

    override fun onPause() {
        player?.takeIf { it.isPlaying }?.pause()
        ticker.removeCallbacks(tick)
        super.onPause()
    }

    override fun onResume() {
        super.onResume()
        if (player != null) ticker.post(tick)
    }

    override fun onDestroy() {
        player?.release()
        player = null
        super.onDestroy()
    }

    // ---- playing the recording

    private fun openPlayer() {
        val source = transcript.optString("source")
        if (source.isEmpty()) return
        val p = MediaPlayer()
        try {
            p.setDataSource(this, Uri.parse(source))
        } catch (e: Exception) {
            p.release()
            return // the file is gone or no longer readable
        }
        p.setOnPreparedListener {
            ready = true
            updatePlayer()
        }
        p.setOnErrorListener { _, _, _ ->
            findViewById<View>(R.id.player).visibility = View.GONE
            true
        }
        p.prepareAsync()
        player = p
        findViewById<View>(R.id.player).visibility = View.VISIBLE
        findViewById<ImageButton>(R.id.play_pause).setOnClickListener { play(-1) }
        findViewById<SeekBar>(R.id.seek).setOnSeekBarChangeListener(object : SeekBar.OnSeekBarChangeListener {
            override fun onProgressChanged(bar: SeekBar?, progress: Int, fromUser: Boolean) {
                if (fromUser && ready) p.seekTo((progress.toLong() * p.duration / 1000).toInt())
            }

            override fun onStartTrackingTouch(bar: SeekBar?) {}
            override fun onStopTrackingTouch(bar: SeekBar?) {}
        })
        ticker.post(tick)
        render()
    }

    /** Plays from the start of a paragraph, or (with -1) pauses or resumes. */
    private fun play(index: Int) {
        val p = player ?: return
        if (!ready) return
        if (index >= 0) {
            p.seekTo((paragraphs().getJSONObject(index).optDouble("start", 0.0) * 1000).toInt())
            p.start()
        } else if (p.isPlaying) {
            p.pause()
        } else {
            p.start()
        }
        updatePlayer()
    }

    private fun updatePlayer() {
        val p = player ?: return
        if (!ready) return
        val position = p.currentPosition / 1000.0
        val duration = p.duration / 1000.0
        findViewById<ImageButton>(R.id.play_pause).setImageResource(if (p.isPlaying) R.drawable.ic_pause else R.drawable.ic_play)
        if (duration > 0) findViewById<SeekBar>(R.id.seek).progress = (position * 1000 / duration).toInt()
        findViewById<TextView>(R.id.clock).text = Transcripts.clock(position, persianDigits) + " / " + Transcripts.clock(duration, persianDigits)
        // the paragraph the position falls in
        val list = paragraphs()
        var current = -1
        if (p.isPlaying || position > 0) {
            for (i in 0 until list.length()) if (list.getJSONObject(i).optDouble("start", 0.0) <= position + 0.05) current = i
        }
        if (current != playing) {
            rows.getOrNull(playing)?.setBackgroundResource(android.R.drawable.list_selector_background)
            rows.getOrNull(current)?.setBackgroundColor(Color.argb(38, 0x7C, 0x6C, 0xF6))
            playing = current
        }
    }

    // ---- correcting words

    /** Replaces whole-word occurrences (a half-space counts as part of a word). */
    private fun replaceWord(text: String, from: String, to: String): String {
        if (from.isEmpty()) return text
        return Regex("(?<![\\p{L}\\p{N}\u200c])${Regex.escape(from)}(?![\\p{L}\\p{N}\u200c])").replace(text) { to }
    }

    private fun remember(from: String, to: String) {
        if (prefs.rules.none { it.from == from }) prefs.rules = prefs.rules + Rule(from, to)
    }

    /** Applies every dictionary rule to the whole transcript. */
    private fun applyDictionary() {
        val rules = prefs.rules
        if (rules.isEmpty()) return
        change { t ->
            val list = t.getJSONArray("paragraphs")
            for (i in 0 until list.length()) {
                val p = list.getJSONObject(i)
                var text = p.optString("text")
                for (r in rules) text = replaceWord(text, r.from, r.to)
                p.put("text", text)
            }
        }
    }

    /** The unsure words of a paragraph: (word, suggestion or null, confidence or NaN). */
    private fun checks(p: JSONObject): List<Triple<String, String?, Double>> {
        val check = p.optJSONArray("check") ?: return emptyList()
        return (0 until check.length()).mapNotNull { k ->
            when (val c = check.opt(k)) {
                is JSONObject -> Triple(c.optString("word"), c.optString("suggestion").takeIf { !c.isNull("suggestion") && it.isNotEmpty() }, c.optDouble("confidence"))
                is JSONArray -> Triple(c.optString(0), c.optString(1).takeIf { !c.isNull(1) && it.isNotEmpty() }, Double.NaN)
                else -> null
            }
        }.filter { it.first.isNotEmpty() && replaceWord(p.optString("text"), it.first, "\u0000") != p.optString("text") }
    }

    private fun bind(view: Int, value: Boolean, save: (Boolean) -> Unit) {
        findViewById<CheckBox>(view).apply {
            isChecked = value
            setOnCheckedChangeListener { _, checked ->
                save(checked)
                render()
            }
        }
    }

    private val persianDigits get() = prefs.persianDigits || resources.configuration.layoutDirection == View.LAYOUT_DIRECTION_RTL

    private fun digits(text: String) = if (persianDigits) text.map { if (it in '0'..'9') '۰' + (it - '0') else it }.joinToString("") else text

    private fun flags(markdown: Boolean) = (if (prefs.showTimes) 1 else 0) or (if (prefs.showNames) 2 else 0) or
        (if (prefs.showMarks) 4 else 0) or (if (markdown) 8 else 0) or (if (prefs.persianDigits) 16 else 0)

    private fun text(markdown: Boolean) = Native.writeTranscript(transcript.toString(), flags(markdown))

    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        val uri = data?.data
        if (requestCode != SAVE_NEPI || resultCode != RESULT_OK || uri == null) return
        val version = runCatching { packageManager.getPackageInfo(packageName, 0).versionName }.getOrNull() ?: ""
        val json = Native.writeNepi(transcript.toString(), flags(false), "Dicte $version".trim())
        val ok = runCatching {
            contentResolver.openOutputStream(uri, "wt")!!.use { it.write(json.toByteArray()) }
        }.isSuccess
        android.widget.Toast.makeText(this, if (ok) R.string.tr_saved else R.string.tr_save_failed, android.widget.Toast.LENGTH_SHORT).show()
    }

    private fun share(markdown: Boolean) {
        val send = Intent(Intent.ACTION_SEND).apply {
            type = if (markdown) "text/markdown" else "text/plain"
            putExtra(Intent.EXTRA_SUBJECT, transcript.optString("title"))
            putExtra(Intent.EXTRA_TEXT, text(markdown))
        }
        startActivity(Intent.createChooser(send, null))
    }

    /** Changes the transcript, saves it and shows it again. */
    private fun change(edit: (JSONObject) -> Unit) {
        edit(transcript)
        Transcripts.save(this, id, transcript)
        render()
    }

    private fun speakers(): JSONArray = transcript.optJSONArray("speakers") ?: JSONArray()

    private fun paragraphs(): JSONArray = transcript.optJSONArray("paragraphs") ?: JSONArray()

    private fun render() {
        val density = resources.displayMetrics.density
        val dp = { v: Int -> (v * density).toInt() }
        findViewById<TextView>(R.id.title).text = transcript.optString("title")
        val names = speakers()
        val meta = mutableListOf(
            DateUtils.formatDateTime(this, transcript.optLong("created") * 1000, DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_SHOW_TIME),
            Transcripts.clock(transcript.optDouble("duration", 0.0), persianDigits),
            getString(R.string.tr_words, Transcripts.words(transcript)),
        )
        if (names.length() > 0) meta += getString(R.string.tr_speaker_count, names.length())
        findViewById<TextView>(R.id.meta).text = meta.joinToString("  ·  ")
        findViewById<View>(R.id.show_names).visibility = if (names.length() > 0) View.VISIBLE else View.GONE

        // speaker chips: tap to rename
        val bar = findViewById<LinearLayout>(R.id.speakers)
        bar.removeAllViews()
        findViewById<View>(R.id.speakers_bar).visibility = if (names.length() > 0) View.VISIBLE else View.GONE
        for (i in 0 until names.length()) {
            bar.addView(chip("${names.getString(i)}  ✎", i) { rename(i) }, LinearLayout.LayoutParams(-2, -2).apply { marginEnd = dp(6) })
        }

        val direction = transcript.optInt("direction", 0)
        val list = findViewById<LinearLayout>(R.id.paragraphs)
        list.removeAllViews()
        rows.clear()
        playing = -1
        val paragraphs = paragraphs()
        for (i in 0 until paragraphs.length()) {
            val p = paragraphs.getJSONObject(i)
            val raw = p.optString("text")
            val rtl = when (direction) {
                1 -> true
                2 -> false
                else -> raw.firstOrNull { it.isLetter() }?.let { Character.getDirectionality(it) == Character.DIRECTIONALITY_RIGHT_TO_LEFT_ARABIC || Character.getDirectionality(it) == Character.DIRECTIONALITY_RIGHT_TO_LEFT } ?: false
            }
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                setPadding(dp(14), dp(10), dp(14), dp(10))
                layoutDirection = if (rtl) View.LAYOUT_DIRECTION_RTL else View.LAYOUT_DIRECTION_LTR
                isClickable = true
                setBackgroundResource(android.R.drawable.list_selector_background)
                setOnClickListener { edit(i) }
            }
            val speaker = if (p.isNull("speaker")) -1 else p.optInt("speaker", -1)
            val showName = prefs.showNames && speaker in 0 until names.length()
            if (showName || prefs.showTimes || player != null) {
                val head = LinearLayout(this).apply {
                    orientation = LinearLayout.HORIZONTAL
                    gravity = Gravity.CENTER_VERTICAL
                }
                if (player != null) head.addView(ImageButton(this).apply {
                    setImageResource(R.drawable.ic_play)
                    setColorFilter(getColor(R.color.muted))
                    background = null
                    contentDescription = getString(R.string.tr_play)
                    setOnClickListener { play(i) }
                }, LinearLayout.LayoutParams(dp(32), dp(32)).apply { marginEnd = dp(4) })
                if (showName) head.addView(chip(names.getString(speaker), speaker) { assign(i) }, LinearLayout.LayoutParams(-2, -2).apply { marginEnd = dp(8) })
                if (prefs.showTimes) head.addView(TextView(this, null, 0, R.style.Hint).apply {
                    text = Transcripts.clock(p.optDouble("start", 0.0), persianDigits)
                    textSize = 12f
                }, LinearLayout.LayoutParams(-2, -2))
                row.addView(head)
            }
            row.addView(TextView(this, null, 0, R.style.Body).apply {
                text = if (prefs.showMarks) marked(p) else raw
                textSize = 16f
                textDirection = if (rtl) View.TEXT_DIRECTION_RTL else View.TEXT_DIRECTION_LTR
                textAlignment = View.TEXT_ALIGNMENT_VIEW_START
            }, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(4) })
            list.addView(row)
            rows += row
        }
    }

    /** The paragraph with its unsure words marked: «word (?)». */
    private fun marked(p: JSONObject): String {
        var text = p.optString("text")
        for ((word, _, _) in checks(p)) {
            val at = Regex("(?<![\\p{L}\\p{N}‌])${Regex.escape(word)}(?![\\p{L}\\p{N}‌])").find(text) ?: continue
            val q = if (word.any { it in '؀'..'ۿ' }) "؟" else "?"
            text = text.substring(0, at.range.last + 1) + " ($q)" + text.substring(at.range.last + 1)
        }
        return text
    }

    private fun chip(label: String, index: Int, onClick: () -> Unit): TextView {
        val density = resources.displayMetrics.density
        val color = colors[index.coerceAtLeast(0) % colors.size]
        return TextView(this).apply {
            text = label
            textSize = 12.5f
            setTypeface(typeface, Typeface.BOLD)
            setTextColor(color)
            setPadding((10 * density).toInt(), (3 * density).toInt(), (10 * density).toInt(), (3 * density).toInt())
            background = GradientDrawable().apply {
                cornerRadius = 12 * density
                setColor(Color.argb(46, Color.red(color), Color.green(color), Color.blue(color)))
            }
            setOnClickListener { onClick() }
        }
    }

    private fun field(value: String, multiLine: Boolean): EditText = EditText(this, null, 0, R.style.Field).apply {
        // Built without the theme's EditText style, so it must be made touchable by hand.
        isFocusable = true
        isFocusableInTouchMode = true
        isClickable = true
        isLongClickable = true
        isCursorVisible = true
        inputType = android.text.InputType.TYPE_CLASS_TEXT or
            (if (multiLine) android.text.InputType.TYPE_TEXT_FLAG_MULTI_LINE else 0)
        setText(value)
        textDirection = View.TEXT_DIRECTION_FIRST_STRONG
        if (multiLine) {
            minLines = 4
            gravity = Gravity.TOP or Gravity.START
        } else {
            isSingleLine = true
        }
    }

    private fun padded(view: View): View {
        val pad = (20 * resources.displayMetrics.density).toInt()
        return LinearLayout(this).apply {
            setPadding(pad, pad / 2, pad, 0)
            addView(view, LinearLayout.LayoutParams(-1, -2))
        }
    }

    private fun edit(index: Int) {
        val p = paragraphs().optJSONObject(index) ?: return
        val dp = { v: Int -> (v * resources.displayMetrics.density).toInt() }
        val input = field(p.optString("text"), true)
        val from = field("", false).apply { hint = getString(R.string.tr_fix_from) }
        val to = field("", false).apply { hint = getString(R.string.tr_fix_to) }
        val rememberIt = CheckBox(this, null, 0, R.style.Body).apply {
            layoutParams = LinearLayout.LayoutParams(-2, -2)
            setText(R.string.tr_remember)
            isChecked = true
        }
        val body = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        if (player != null) body.addView(Button(this, null, 0, R.style.Button).apply {
            setText(R.string.tr_play)
            setOnClickListener { play(index) }
        }, LinearLayout.LayoutParams(-2, -2).apply { bottomMargin = dp(8) })
        body.addView(input, LinearLayout.LayoutParams(-1, -2))
        // the words the recogniser was unsure of: tap one to correct it
        val unsure = checks(p)
        if (prefs.showMarks && unsure.isNotEmpty()) {
            body.addView(TextView(this, null, 0, R.style.Hint).apply { setText(R.string.tr_unsure_hint) }, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(10) })
            val chips = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
            for ((word, suggestion, confidence) in unsure) {
                val hint = when {
                    suggestion != null -> " → $suggestion"
                    !confidence.isNaN() -> " " + digits("${(confidence * 100).toInt()}") + (if (persianDigits) "٪" else "%")
                    else -> " ?"
                }
                chips.addView(chip(word + hint, 2) {
                    from.setText(word)
                    to.setText(suggestion ?: word)
                    to.requestFocus()
                    to.setSelection(to.text.length)
                }, LinearLayout.LayoutParams(-2, -2).apply { marginEnd = dp(6) })
            }
            body.addView(HorizontalScrollView(this).apply {
                isHorizontalScrollBarEnabled = false
                addView(chips)
            }, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(4) })
        }
        // correcting one word, here or everywhere, and remembering it
        body.addView(TextView(this, null, 0, R.style.Hint).apply { setText(R.string.tr_fix_title) }, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(12) })
        val pair = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            addView(from, LinearLayout.LayoutParams(0, -2, 1f))
            addView(TextView(context).apply {
                text = if (layoutDirection == View.LAYOUT_DIRECTION_RTL) " ← " else " → "
                setTextColor(getColor(R.color.muted))
            })
            addView(to, LinearLayout.LayoutParams(0, -2, 1f))
        }
        body.addView(pair, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(4) })
        body.addView(rememberIt)
        val apply = { everywhere: Boolean ->
            val a = from.text.toString().trim()
            val b = to.text.toString().trim()
            if (a.isNotEmpty() && b.isNotEmpty() && a != b) {
                if (rememberIt.isChecked) remember(a, b)
                if (everywhere) change { t ->
                    val list = t.getJSONArray("paragraphs")
                    for (i in 0 until list.length()) list.getJSONObject(i).put("text", replaceWord(list.getJSONObject(i).optString("text"), a, b))
                }
                input.setText(replaceWord(input.text.toString(), a, b))
            }
        }
        body.addView(LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            addView(Button(context, null, 0, R.style.Button).apply {
                setText(R.string.tr_fix_here)
                setOnClickListener { apply(false) }
            })
            addView(Button(context, null, 0, R.style.Button).apply {
                setText(R.string.tr_fix_everywhere)
                setOnClickListener { apply(true) }
            }, LinearLayout.LayoutParams(-2, -2).apply { marginStart = dp(8) })
        })
        AlertDialog.Builder(this)
            .setTitle(R.string.tr_edit)
            .setView(android.widget.ScrollView(this).apply { addView(padded(body)) })
            .setPositiveButton(R.string.save) { _, _ ->
                val text = input.text.toString().trim()
                change { t ->
                    val list = t.getJSONArray("paragraphs")
                    if (text.isEmpty()) {
                        list.remove(index)
                    } else {
                        list.getJSONObject(index).put("text", text)
                    }
                }
            }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    private fun rename(speaker: Int) {
        val input = field(speakers().optString(speaker), false)
        AlertDialog.Builder(this)
            .setTitle(R.string.tr_rename)
            .setMessage(R.string.tr_rename_hint)
            .setView(padded(input))
            .setPositiveButton(R.string.save) { _, _ ->
                val name = input.text.toString().trim()
                if (name.isNotEmpty()) change { it.getJSONArray("speakers").put(speaker, name) }
            }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    /** Gives a paragraph to another speaker, or to a new one. */
    private fun assign(index: Int) {
        val names = speakers()
        val options = (0 until names.length()).map { names.getString(it) } + getString(R.string.tr_new_speaker)
        AlertDialog.Builder(this)
            .setTitle(R.string.tr_who)
            .setItems(options.toTypedArray()) { _, which ->
                change { t ->
                    val list = t.getJSONArray("speakers")
                    val speaker = if (which >= list.length()) {
                        val others = list.length() - (if (t.isNull("me") || !t.has("me")) 0 else 1)
                        list.put(getString(R.string.tr_speaker_template).replace("{n}", digits((others + 1).toString())))
                        list.length() - 1
                    } else {
                        which
                    }
                    t.getJSONArray("paragraphs").getJSONObject(index).put("speaker", speaker)
                }
            }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    companion object {
        const val EXTRA_ID = "id"
        private const val SAVE_NEPI = 11
    }
}
