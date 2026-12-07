package dev.agentbus.panel

import android.Manifest
import android.app.Activity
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
import android.text.InputType
import android.view.Gravity
import android.view.View
import android.widget.EditText
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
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
    private var typing = false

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
        Hub.changed = { ui.post { if (!setup) draw() } }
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
            setup && bus != null -> setup = false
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
        typing = currentFocus is EditText
        val root = column()
        root.fitsSystemWindows = true
        when {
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
        root.add(row(*(spaces + (button("Setup", LILAC, 4) { setup = true; draw() } to 0f)).toTypedArray()))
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
            button("‹ Back", BLUE, 4) { chat = null; draw() } to 0f,
            button(shortName(to) + if (off) " · offline" else "", if (off) RED else AMBER, 4) {} to 1f,
        ))
        val messages = column()
        val shown = Hub.entries(this, work).filter { to == EVERYONE || it.from == to || (it.from == b.me && it.to == to) }.takeLast(100)
        for (e in shown) messages.add(bubble(e, e.from == b.me), 8)
        if (shown.isEmpty()) messages.add(label("nothing yet", 14f, IDLE))
        val scroll = ScrollView(this).apply { addView(messages) }
        root.addView(scroll, LinearLayout.LayoutParams(-1, 0, 1f))
        scroll.post { scroll.fullScroll(View.FOCUS_DOWN) }
        Hub.trouble[work]?.let { root.add(label(it, 13f, AMBER)) }
        if (note.isNotEmpty()) root.add(label(note, 13f, AMBER))
        val input = EditText(this).apply {
            setText(draft)
            setSelection(draft.length)
            hint = "message"
            setTextColor(TEXT)
            setHintTextColor(IDLE)
            background = fill(SURFACE, 12)
            setPadding(dp(12), dp(10), dp(12), dp(10))
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE or InputType.TYPE_TEXT_FLAG_CAP_SENTENCES
            maxLines = 5
            addTextChangedListener(object : android.text.TextWatcher {
                override fun afterTextChanged(s: android.text.Editable?) { draft = s.toString() }
                override fun beforeTextChanged(s: CharSequence?, a: Int, c: Int, d: Int) {}
                override fun onTextChanged(s: CharSequence?, a: Int, c: Int, d: Int) {}
            })
        }
        root.add(row(input to 1f, button("Send", if (off) IDLE else GREEN) { send(b, work, to) } to 0f))
        // a message arriving redraws: keep the keyboard on the line
        if (typing || draft.isNotEmpty()) input.requestFocus()
    }

    private fun send(b: Bus, work: Boolean, to: String) {
        val text = draft.trim()
        if (text.isEmpty()) return
        note = "sending..."
        draw()
        thread {
            val sent = runCatching { b.publish(work, to, text) }
            ui.post {
                if (sent.getOrDefault(0) > 0) {
                    note = ""
                    draft = ""
                    Hub.add(this, work, Entry(System.currentTimeMillis() / 1000, b.me, to, text))
                } else {
                    note = "not sent: " + (sent.exceptionOrNull()?.message ?: "nobody is there")
                }
                draw()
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

    private fun drawSetup(root: LinearLayout) {
        val version = packageManager.getPackageInfo(packageName, 0).versionName
        root.add(label("AGENT BUS  ·  VERSION $version", 18f, AMBER), 12)
        root.add(label("This phone is on the bus as panel.<name>:", 14f, TEXT), 16)
        val name = EditText(this).apply {
            setText(Hub.host(this@MainActivity))
            setTextColor(TEXT)
            background = fill(SURFACE, 12)
            setPadding(dp(12), dp(10), dp(12), dp(10))
            inputType = InputType.TYPE_CLASS_TEXT
        }
        root.add(name)
        root.add(label("The bus file comes from your own machine (setup.sh phone). The phone must reach the nodes: the same LAN, or Tailscale.", 14f, TEXT), 16)
        root.add(button(if (bus == null) "Import bus file" else "Import another bus file", BLUE) {
            Hub.setHost(this, name.text.toString())
            startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), 1)
        }, 12)
        if (bus != null) {
            root.add(button("Done", GREEN) {
                // a new name: leave under the old one first
                if (Hub.clean(name.text.toString()) != Hub.host(this)) BusService.stop(this)
                Hub.setHost(this, name.text.toString())
                setup = false
                ui.postDelayed({ connect() }, 500)
            })
            root.add(button("Disconnect and close", RED) {
                BusService.stop(this)
                finishAndRemoveTask()
            }, 24)
        }
        if (note.isNotEmpty()) root.add(label(note, 14f, AMBER), 12)
    }

    @Deprecated("the system's file pickers")
    override fun onActivityResult(request: Int, result: Int, data: Intent?) {
        val uri = data?.data
        if (result != RESULT_OK || uri == null) return
        try {
            if (request == 1) {
                val text = contentResolver.openInputStream(uri)!!.use { it.readBytes().decodeToString() }
                Hub.import(this, text)
                note = ""
                online = null
                chat = null
                connect()
            } else if (request == 2) {
                contentResolver.openOutputStream(uri)!!.use { it.write(File(saving).readBytes()) }
            }
        } catch (e: Exception) {
            note = "that did not work: ${e.message}"
            draw()
        }
    }
}
