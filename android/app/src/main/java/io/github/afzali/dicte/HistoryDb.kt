package io.github.afzali.dicte

import android.content.ContentValues
import android.content.Context
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteOpenHelper

data class HistoryEntry(
    val id: Long,
    /** Milliseconds since the epoch. */
    val time: Long,
    val text: String,
    /** Package name of the app the text was typed into. */
    val app: String,
    val language: String,
    val durationMs: Long,
)

/** Everything that was dictated, in a private database on the device. Audio is never stored. */
class HistoryDb(context: Context) : SQLiteOpenHelper(context.applicationContext, "history.db", null, 1) {
    override fun onCreate(db: SQLiteDatabase) {
        db.execSQL(
            """CREATE TABLE entries (
                   id INTEGER PRIMARY KEY AUTOINCREMENT,
                   time INTEGER NOT NULL,
                   text TEXT NOT NULL,
                   app TEXT NOT NULL DEFAULT '',
                   language TEXT NOT NULL DEFAULT '',
                   duration_ms INTEGER NOT NULL DEFAULT 0
               )"""
        )
    }

    override fun onUpgrade(db: SQLiteDatabase, oldVersion: Int, newVersion: Int) {}

    fun add(text: String, app: String, language: String, durationMs: Long) {
        writableDatabase.insert("entries", null, ContentValues().apply {
            put("time", System.currentTimeMillis())
            put("text", text)
            put("app", app)
            put("language", language)
            put("duration_ms", durationMs)
        })
    }

    /** Newest first. */
    fun list(limit: Int = 200): List<HistoryEntry> {
        val out = mutableListOf<HistoryEntry>()
        readableDatabase.query(
            "entries", arrayOf("id", "time", "text", "app", "language", "duration_ms"),
            null, null, null, null, "time DESC, id DESC", limit.toString(),
        ).use { c ->
            while (c.moveToNext()) {
                out += HistoryEntry(c.getLong(0), c.getLong(1), c.getString(2), c.getString(3), c.getString(4), c.getLong(5))
            }
        }
        return out
    }

    fun delete(id: Long) {
        writableDatabase.delete("entries", "id = ?", arrayOf(id.toString()))
    }

    fun clear() {
        writableDatabase.delete("entries", null, null)
    }
}
