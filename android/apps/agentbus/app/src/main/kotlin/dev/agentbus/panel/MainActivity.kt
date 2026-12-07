package dev.agentbus.panel

import android.Manifest
import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.ClipboardManager
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.BitmapFactory
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.speech.RecognizerIntent
import android.text.Editable
import android.text.InputType
import android.text.TextWatcher
import android.view.Gravity
import android.view.View
import android.view.inputmethod.InputMethodManager
import android.widget.CheckBox
import android.widget.EditText
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.text.DateFormat
import java.util.Date
import kotlin.concurrent.thread

private val AMBER = Color.parseColor("#F4AE62")
private val BLUE = Color.parseColor("#839ED0")
private val LILAC = Color.parseColor("#B8A0DE")
private val PINK = Color.parseColor("#D888AF")
private val GREEN = Color.parseColor("#78C598")
private val ORANGE = Color.parseColor("#E87D44")
private val RED = Color.parseColor("#DF696A")
private val IDLE = Color.parseColor("#6A6874")
private val SURFACE = Color.parseColor("#10131B")
private val TEXT = Color.parseColor("#F0EEE8")
private val TARGETS = intArrayOf(AMBER, LILAC, PINK, GREEN, ORANGE, BLUE)

/** The panel on a phone: who there is, then the conversation with one of them. */
class MainActivity : Activity() {
    private val ui = Handler(Looper.getMainLooper())
    private var bus: Bus? = null
    private var online: List<String>? = null
    private var chat: String? = null
    private var setup = false
    private var draft = ""
    private var note = ""
    private var saving = ""
    private var osk = false
    private var keys = false
    /** the open conversation's parts: refreshed where they are, so typing and pasting are not interrupted */
    private var messages: LinearLayout? = null
    private var scroll: ScrollView? = null
    private var status: TextView? = null
    private var line: EditText? = null
    private var shownKey = ""

    private val refresh = object : Runnable {
        override fun run() {
            val b = bus ?: return
            val work = Hub.work(this@MainActivity)
            thread {
                val found = runCatching { b.inboxes(work) }.getOrNull()
                ui.post {
                    if (work == Hub.work(this@MainActivity) && found != online) {
                        online = found
                        if (chat == null && !setup) draw()
                    }
                }
            }
            ui.postDelayed(this, 5000)
        }
    }

    override fun onCreate(saved: Bundle?) {
        super.onCreate(saved)
        if (Build.VERSION.SDK_INT >= 33 && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 3)
        }
    }

    override fun onResume() {
        super.onResume()
        Hub.changed = { ui.post { if (!setup) { if (chat != null && messages != null) refreshChat() else draw() } } }
        connect()
    }

    override fun onPause() {
        Hub.changed = null
        ui.removeCallbacks(refresh)
        super.onPause()
    }

    private fun connect() {
        val config = Hub.config(this)
        setup = config == null
        bus = config?.let { Bus(it, Hub.host(this)) }
        ui.removeCallbacks(refresh)
        if (config != null) {
            BusService.start(this)
            refresh.run()
        }
        draw()
    }

    @Deprecated("the back button: out of a conversation or the setup")
    override fun onBackPressed() {
        when {
            setup && keys -> keys = false
            setup && bus != null -> setup = false
            chat != null && osk -> osk = false
            chat != null -> chat = null
            else -> return moveTaskToBack(true).let {}
        }
        draw()
    }

    // ---- drawing -------------------------------------------------------------------------------------------------

    private fun dp(v: Int) = (v * resources.displayMetrics.density).toInt()

    private fun fill(color: Int, radius: Int) = GradientDrawable().apply {
        setColor(color)
        cornerRadius = dp(radius).toFloat()
    }

    private fun label(text: String, size: Float, color: Int) = TextView(this).apply {
        this.text = text
        textSize = size
        setTextColor(color)
    }

    private fun button(text: String, color: Int, radius: Int = 18, onClick: () -> Unit) = label(text.uppercase(), 15f, Color.BLACK).apply {
        typeface = Typeface.create("sans-serif-condensed", Typeface.BOLD)
        background = fill(color, radius)
        gravity = Gravity.CENTER
        minHeight = dp(40)
        setPadding(dp(14), dp(6), dp(14), dp(6))
        setOnClickListener { onClick() }
    }

    private fun row(vararg views: Pair<View, Float>) = LinearLayout(this).apply {
        for ((v, weight) in views) {
            addView(v, LinearLayout.LayoutParams(if (weight > 0) 0 else -2, -2, weight).apply { setMargins(dp(2), dp(2), dp(2), dp(2)) })
        }
    }

    private fun column() = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(dp(6), dp(6), dp(6), dp(6))
    }

    private fun LinearLayout.add(v: View, top: Int = 3) = addView(v, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(top) })

    private fun draw() {
        messages = null
        status = null
        line = null
        val root = column()
        root.fitsSystemWindows = true
        when {
            keys -> drawKeys(root)
            setup || bus == null -> drawSetup(root)
            chat == null -> drawList(root)
            else -> drawChat(root, chat!!)
        }
        setContentView(root)
    }

    private fun drawList(root: LinearLayout) {
        val b = bus ?: return
        val work = Hub.work(this)
        val spaces = b.config.spaces.map { w ->
            button(if (w) "Work" else "Personal", if (w != work) IDLE else if (w) ORANGE else BLUE, 4) {
                Hub.setWork(this, w)
                online = null
                connect()
            } as View to 1f
        }
        root.add(row(*(spaces + (button("Menu", LILAC, 4) { setup = true; note = ""; draw() } to 0f)).toTypedArray()))
        val now = online
        val said = Hub.trouble[work] ?: if (now == null) "reading the bus..." else ""
        if (said.isNotEmpty()) root.add(label(said, 13f, AMBER))

        // everyone, the agents, then the panels at the bottom; those gone but with history stay, in red
        val gone = if (now == null) emptyList() else Hub.entries(this, work)
            .map { if (it.from == b.me) it.to else it.from }
            .filter { isInbox(it) && it != b.me && it !in now && '*' !in it && '#' !in it }
            .distinct().sorted()
        val all = (now ?: emptyList()) + gone
        val targets = listOf(EVERYONE) + all.filter { !isPanel(it) } + all.filter { isPanel(it) }
        val list = column()
        targets.forEachIndexed { i, t ->
            val p = t.split('.')
            val name = when {
                t == EVERYONE -> "Everyone"
                isPanel(t) -> p[1]
                else -> p.drop(3).joinToString(".")
            }
            val under = when {
                t == EVERYONE -> "all inboxes"
                isPanel(t) -> "panel"
                else -> "${p[1]} · ${p[2]}"
            }
            val off = t != EVERYONE && t in gone
            list.add(button("$name\n${if (off) "offline · " else ""}$under", if (off) RED else TARGETS[i % TARGETS.size], 8) {
                chat = t
                draft = ""
                note = ""
                draw()
            }.apply { gravity = Gravity.END })
        }
        root.addView(ScrollView(this).apply { addView(list) }, LinearLayout.LayoutParams(-1, 0, 1f))
    }

    private fun drawChat(root: LinearLayout, to: String) {
        val b = bus ?: return
        val work = Hub.work(this)
        val off = to != EVERYONE && online?.contains(to) == false
        root.add(row(
            button("‹ Back", BLUE, 4) { chat = null; osk = false; draw() } to 0f,
            button(shortName(to) + if (off) " · offline" else "", if (off) RED else AMBER, 4) {} to 1f,
        ))
        messages = column()
        scroll = ScrollView(this).apply { addView(messages) }
        root.addView(scroll, LinearLayout.LayoutParams(-1, 0, 1f))
        status = label("", 13f, AMBER)
        root.add(status!!)
        val input = field(draft, "message").apply {
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE or InputType.TYPE_TEXT_FLAG_CAP_SENTENCES
            maxLines = 5
            showSoftInputOnFocus = !osk
            after { draft = it }
        }
        line = input
        root.add(row(input to 1f, button("Send", if (off) IDLE else GREEN) { send(b, work, to) } to 0f))
        root.add(row(
            button("Keys", if (osk) AMBER else LILAC, 8) { useOsk(!osk) } to 1f,
            button("Android", BLUE, 8) { systemKeyboard() } to 1f,
            button("Paste", PINK, 8) { paste(input) } to 1f,
            button("Voice", GREEN, 8) { voice() } to 1f,
        ))
        if (osk) {
            root.add(Osk(this, input))
            input.requestFocus()
        }
        shownKey = ""
        refreshChat()
    }

    /** The messages and the status line, where they are */
    private fun refreshChat() {
        val b = bus ?: return
        val to = chat ?: return
        val list = messages ?: return
        val work = Hub.work(this)
        status?.let {
            it.text = listOfNotNull(Hub.trouble[work], note.ifEmpty { null }).joinToString("\n")
            it.visibility = if (it.text.isEmpty()) View.GONE else View.VISIBLE
        }
        val shown = Hub.entries(this, work).filter { to == EVERYONE || it.from == to || (it.from == b.me && it.to == to) }.takeLast(100)
        val key = "${shown.size} ${shown.lastOrNull()?.ts} ${shown.lastOrNull()?.body}"
        if (key == shownKey) return
        shownKey = key
        list.removeAllViews()
        for (e in shown) list.add(bubble(e, e.from == b.me), 8)
        if (shown.isEmpty()) list.add(label("nothing yet", 14f, IDLE))
        val s = scroll ?: return
        // (not fullScroll: that would take the focus from the line)
        s.post { s.scrollTo(0, list.height) }
    }

    private fun keyboard() = getSystemService(InputMethodManager::class.java)

    private fun useOsk(on: Boolean) {
        osk = on
        line?.let { keyboard().hideSoftInputFromWindow(it.windowToken, 0) }
        draw()
    }

    private fun systemKeyboard() {
        if (osk) {
            osk = false
            draw()
        }
        val input = line ?: return
        input.requestFocus()
        input.post { keyboard().showSoftInput(input, 0) }
    }

    /** The clipboard's text at the cursor */
    private fun paste(input: EditText) {
        val text = clipboard()
        if (text.isEmpty()) {
            Toast.makeText(this, "nothing to paste", Toast.LENGTH_SHORT).show()
            return
        }
        val a = maxOf(0, minOf(input.selectionStart, input.selectionEnd))
        val z = maxOf(0, maxOf(input.selectionStart, input.selectionEnd))
        input.text.replace(a, z, text)
        input.requestFocus()
    }

    private fun clipboard(): String =
        getSystemService(ClipboardManager::class.java).primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(this)?.toString() ?: ""

    /** The phone's own speech to text: what it hears goes on the line, to be read before it is sent */
    private fun voice() {
        try {
            startActivityForResult(Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH).putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM), 4)
        } catch (e: ActivityNotFoundException) {
            Toast.makeText(this, "this phone has no speech input; the keyboard's microphone may work", Toast.LENGTH_LONG).show()
        }
    }

    private fun send(b: Bus, work: Boolean, to: String) {
        val text = draft.trim()
        if (text.isEmpty()) return
        note = "sending..."
        refreshChat()
        thread {
            val sent = runCatching { b.publish(work, to, text) }
            ui.post {
                if (sent.getOrDefault(0) > 0) {
                    note = ""
                    draft = ""
                    line?.setText("")
                    Hub.add(this, work, Entry(System.currentTimeMillis() / 1000, b.me, to, text))
                } else {
                    note = "not sent: " + (sent.exceptionOrNull()?.message ?: "nobody is there")
                }
                refreshChat()
            }
        }
    }

    private fun bubble(e: Entry, mine: Boolean): View {
        val box = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        val who = if (mine) "you to ${shortName(e.to)}" else shortName(e.from)
        val at = DateFormat.getDateTimeInstance(DateFormat.SHORT, DateFormat.SHORT).format(Date(e.ts * 1000))
        box.add(label("$who  ·  $at", 12f, Color.BLACK).apply {
            background = fill(if (mine) AMBER else BLUE, 10)
            setPadding(dp(10), dp(3), dp(10), dp(3))
        }, 0)
        box.add(label(e.body, 15f, TEXT).apply {
            setTextIsSelectable(true)
            background = fill(SURFACE, 10)
            setPadding(dp(10), dp(8), dp(10), dp(8))
        })
        if (e.file.isNotEmpty() && File(e.file).exists()) {
            val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            BitmapFactory.decodeFile(e.file, bounds)
            if (bounds.outWidth > 0) {
                val small = BitmapFactory.Options().apply { inSampleSize = maxOf(1, bounds.outWidth / 1000) }
                box.add(ImageView(this).apply {
                    adjustViewBounds = true
                    setImageBitmap(BitmapFactory.decodeFile(e.file, small))
                })
            }
            box.add(button("Save ${e.fileName}", LILAC) {
                saving = e.file
                startActivityForResult(Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*").putExtra(Intent.EXTRA_TITLE, e.fileName), 2)
            })
        }
        box.setPadding(if (mine) dp(40) else 0, 0, if (mine) 0 else dp(16), 0)
        return box
    }

    private fun field(value: String, hint: String) = EditText(this).apply {
        setText(value)
        setSelection(text.length)
        this.hint = hint
        textSize = 16f
        setTextColor(TEXT)
        setHintTextColor(IDLE)
        background = fill(SURFACE, 12)
        setPadding(dp(12), dp(10), dp(12), dp(10))
    }

    private fun EditText.after(changed: (String) -> Unit) = addTextChangedListener(object : TextWatcher {
        override fun afterTextChanged(s: Editable?) = changed(s.toString())
        override fun beforeTextChanged(s: CharSequence?, a: Int, c: Int, d: Int) {}
        override fun onTextChanged(s: CharSequence?, a: Int, c: Int, d: Int) {}
    })

    private fun drawSetup(root: LinearLayout) {
        val version = packageManager.getPackageInfo(packageName, 0).versionName
        root.add(label("AGENT BUS  ·  VERSION $version", 18f, AMBER), 12)
        root.add(label("This phone is on the bus as panel.<name>:", 14f, TEXT), 16)
        val name = field(Hub.host(this), "name").apply { inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS }
        root.add(name)
        root.add(label("The phone must reach the bus: the same network, or Tailscale. Give it the server and keys by hand, or as the bus file from your own machine (setup.sh phone).", 14f, TEXT), 16)
        root.add(button("Server and keys", AMBER) {
            Hub.setHost(this, name.text.toString())
            keys = true
            note = ""
            draw()
        }, 12)
        root.add(button("Import bus file", BLUE) {
            Hub.setHost(this, name.text.toString())
            startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), 1)
        })
        root.add(button("Paste bus file", LILAC) {
            Hub.setHost(this, name.text.toString())
            use(clipboard())
        })
        if (bus != null) {
            root.add(button("Done", GREEN) {
                // a new name: leave under the old one first
                if (Hub.clean(name.text.toString()) != Hub.host(this)) BusService.stop(this)
                Hub.setHost(this, name.text.toString())
                setup = false
                ui.postDelayed({ connect() }, 500)
            }, 16)
            root.add(button("Disconnect and close", RED) {
                BusService.stop(this)
                finishAndRemoveTask()
            }, 24)
        }
        if (note.isNotEmpty()) root.add(label(note, 14f, AMBER), 12)
    }

    /** A bus file's text, imported or pasted */
    private fun use(text: String) {
        try {
            Hub.import(this, text)
        } catch (e: Exception) {
            note = "that is not a bus file"
            draw()
            return
        }
        note = ""
        online = null
        chat = null
        keys = false
        connect()
    }

    /** The server, the login and the signing keys, typed or pasted */
    private fun drawKeys(root: LinearLayout) {
        val now = Hub.fields(this)
        val form = column()
        fun entry(title: String, value: String, hint: String, secret: Boolean = false): EditText {
            form.add(label(title, 13f, AMBER), 10)
            val e = field(value, hint).apply {
                inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS or
                    if (secret) InputType.TYPE_TEXT_VARIATION_PASSWORD else InputType.TYPE_TEXT_VARIATION_URI
            }
            form.add(row(e to 1f, button("Paste", PINK, 8) { clipboard().trim().let { if (it.isNotEmpty()) e.setText(it) } } to 0f))
            return e
        }
        val listed = now.optJSONArray("nodes")?.let { a -> (0 until a.length()).joinToString(" ") { a.getString(it) } } ?: ""
        val servers = entry("SERVERS (one or more, a space between)", listed, "100.x.y.z or name:15672")
        val user = entry("USER", now.optString("user"), "agents")
        val pass = entry("PASSWORD  ·  RMQ_PASS in credentials", now.optString("pass"), "password", true)
        val key = entry("SIGNING KEY  ·  signing.key", now.optString("key"), "personal", true)
        val work = entry("WORK SIGNING KEY  ·  signing.work.key, if there is one", now.optString("work_key"), "work", true)
        val only = CheckBox(this).apply {
            text = "work only (a work-only login)"
            setTextColor(TEXT)
            isChecked = now.optString("space_only") == "work"
        }
        form.add(only, 10)
        val said = label(note, 14f, AMBER)
        form.add(said, 10)
        fun text(): String {
            val nodes = JSONArray()
            servers.text.split(Regex("[\\s,]+")).filter { it.isNotEmpty() }.forEach { nodes.put(it) }
            return JSONObject().put("nodes", nodes).put("user", user.text.toString().trim()).put("pass", pass.text.toString().trim())
                .put("key", if (only.isChecked) "" else key.text.toString().trim()).put("work_key", work.text.toString().trim())
                .put("space_only", if (only.isChecked) "work" else "").toString()
        }
        form.add(button("Test and save", GREEN) {
            val typed = text()
            val config = runCatching { Config.parse(typed) }.getOrNull()
            if (config == null || config.user.isEmpty() || config.pass.isEmpty()) {
                said.text = "needed: a server, a user, a password and a signing key"
            } else {
                said.text = "trying..."
                thread {
                    val tried = runCatching { Bus(config, Hub.host(this)).check() }
                    ui.post {
                        if (tried.isSuccess) {
                            BusService.stop(this)
                            ui.postDelayed({ use(typed) }, 500)
                        } else {
                            said.text = "no: ${tried.exceptionOrNull()?.message}"
                        }
                    }
                }
            }
        }, 8)
        form.add(button("Back", BLUE) {
            keys = false
            note = ""
            draw()
        })
        root.addView(ScrollView(this).apply { addView(form) }, LinearLayout.LayoutParams(-1, 0, 1f))
    }

    @Deprecated("the system's file pickers")
    override fun onActivityResult(request: Int, result: Int, data: Intent?) {
        if (request == 4) {
            // (onResume draws the line again, with this on it)
            val heard = data?.getStringArrayListExtra(RecognizerIntent.EXTRA_RESULTS)?.firstOrNull()
            if (result == RESULT_OK && heard != null) draft = if (draft.isBlank()) heard else "${draft.trimEnd()} $heard"
            return
        }
        val uri = data?.data
        if (result != RESULT_OK || uri == null) return
        try {
            if (request == 1) {
                val text = contentResolver.openInputStream(uri)!!.use { it.readBytes().decodeToString() }
                use(text)
            } else if (request == 2) {
                contentResolver.openOutputStream(uri)!!.use { it.write(File(saving).readBytes()) }
            }
        } catch (e: Exception) {
            note = "that did not work: ${e.message}"
            draw()
        }
    }
}
