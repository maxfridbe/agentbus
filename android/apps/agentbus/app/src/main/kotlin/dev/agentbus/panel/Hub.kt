package dev.agentbus.panel

import android.content.Context
import android.os.Build
import org.json.JSONObject
import java.io.File
import java.util.concurrent.ConcurrentHashMap

/** The app's files: the bus file, this phone's name, a history for each space. */
object Hub {
    /** set by the screen while it is up: something arrived */
    @Volatile var changed: (() -> Unit)? = null

    /** why a space's bus does not answer (no entry when it does) */
    val trouble = ConcurrentHashMap<Boolean, String>()

    private fun configFile(c: Context) = File(c.filesDir, "bus.json")

    fun config(c: Context): Config? = try {
        Config.parse(configFile(c).readText())
    } catch (e: Exception) {
        null
    }

    /** the bus file's fields, "" where there is none yet */
    fun fields(c: Context): JSONObject = try {
        JSONObject(configFile(c).readText())
    } catch (e: Exception) {
        JSONObject()
    }

    fun import(c: Context, text: String) {
        Config.parse(text) // refuses a file that is not one
        configFile(c).writeText(text)
        // a work-only login keeps nothing of the personal space
        if (config(c)?.workOnly == true) log(c, false).delete()
    }

    private fun prefs(c: Context) = c.getSharedPreferences("panel", Context.MODE_PRIVATE)

    fun clean(name: String) = name.lowercase().replace(Regex("[^a-z0-9-]+"), "-").trim('-').take(32)

    fun host(c: Context): String = prefs(c).getString("host", null) ?: clean(Build.MODEL ?: "").ifEmpty { "phone" }

    fun setHost(c: Context, name: String) = prefs(c).edit().putString("host", clean(name)).apply()

    fun work(c: Context): Boolean = config(c)?.workOnly == true || prefs(c).getBoolean("work", false)

    fun setWork(c: Context, work: Boolean) = prefs(c).edit().putBoolean("work", work).apply()

    private fun log(c: Context, work: Boolean) = File(c.filesDir, if (work) "work.jsonl" else "personal.jsonl")

    @Synchronized
    fun entries(c: Context, work: Boolean): List<Entry> {
        val f = log(c, work)
        return if (f.exists()) f.readLines().takeLast(500).mapNotNull { Entry.parse(it) } else emptyList()
    }

    @Synchronized
    fun add(c: Context, work: Boolean, e: Entry) {
        log(c, work).appendText(e.json() + "\n")
        changed?.invoke()
    }

    /** A delivery kept: its file beside the history, a line in it */
    fun keep(c: Context, work: Boolean, d: Delivery): Entry {
        var path = ""
        if (d.fileName.isNotEmpty()) {
            val safe = d.fileName.substringAfterLast('/').replace(Regex("[^A-Za-z0-9._-]"), "_").takeLast(80)
            val dir = File(c.filesDir, "files").apply { mkdirs() }
            path = File(dir, "${d.ts}-${sha256(d.body).take(8)}-$safe").apply { writeBytes(d.body) }.path
        }
        val text = d.body.decodeToString()
        val body = when {
            d.fileName.isEmpty() -> text
            '\u0000' in text || '�' in text -> "(file ${d.fileName}, ${d.body.size} bytes)"
            else -> text.take(20000)
        }
        val e = Entry(d.ts, d.from, d.to, body, path, d.fileName)
        add(c, work, e)
        return e
    }
}
