package dev.agentbus.panel

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.OpenableColumns
import android.view.inputmethod.InputMethodManager
import android.widget.FrameLayout
import android.widget.Toast
import java.io.File

class PanelActivity : Activity() {
    lateinit var view: PanelView
    var onScreen = false
    private var saving = ""

    override fun onCreate(saved: Bundle?) {
        super.onCreate(saved)
        val bridge = Bridge.get(this)
        view = PanelView(this)
        // (clear of the status and navigation bars, and of the keyboard when it is up)
        val frame = FrameLayout(this)
        frame.fitsSystemWindows = true
        frame.addView(view)
        setContentView(frame)
        bridge.screen = this
        if (Build.VERSION.SDK_INT >= 33 && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 3)
        }
        startForegroundService(Intent(this, BusService::class.java))
        handleShareIntent(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleShareIntent(intent)
    }

    /** A file or text shared from another app: copy locally and open the online-agent picker */
    @Suppress("DEPRECATION")
    private fun handleShareIntent(intent: Intent?) {
        if (intent?.action != Intent.ACTION_SEND) return
        val uri: Uri? = if (Build.VERSION.SDK_INT >= 33) {
            intent.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java)
        } else {
            intent.getParcelableExtra(Intent.EXTRA_STREAM)
        }
        if (uri != null) {
            runCatching {
                var displayName = "shared-file"
                contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                    if (c.moveToFirst()) {
                        val idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                        if (idx >= 0) c.getString(idx)?.takeIf { it.isNotBlank() }?.let { displayName = it }
                    }
                }
                Native.shareFile(copyIn(uri, "shared", displayName).absolutePath)
                Bridge.get(this).wake()
            }.onFailure { Toast.makeText(this, "could not read shared file: ${it.message}", Toast.LENGTH_LONG).show() }
            intent.action = Intent.ACTION_MAIN
            return
        }
        val text = intent.getStringExtra(Intent.EXTRA_TEXT)
        if (!text.isNullOrBlank()) {
            Native.shareText(text)
            Bridge.get(this).wake()
            intent.action = Intent.ACTION_MAIN
        }
    }

    override fun onResume() {
        super.onResume()
        onScreen = true
        Bridge.get(this).screen = this
        Native.resumed(true)
        Bridge.get(this).wake()
        view.invalidate()
    }

    override fun onPause() {
        onScreen = false
        Ears.stop()
        Native.resumed(false)
        super.onPause()
    }

    override fun onDestroy() {
        val bridge = Bridge.get(this)
        if (bridge.screen === this) bridge.screen = null
        super.onDestroy()
    }

    @Deprecated("back: out of what is over the messages, then to the background")
    override fun onBackPressed() {
        if (Native.back()) Bridge.get(this).wake() else moveTaskToBack(true)
    }

    fun keyboard(show: Boolean) {
        val input = getSystemService(InputMethodManager::class.java)
        if (show) {
            view.requestFocus()
            input.showSoftInput(view, 0)
        } else {
            input.hideSoftInputFromWindow(view.windowToken, 0)
        }
    }

    /** STT: held, or tapped and left to hear the end of the speech; the words go on the line, to be read first */
    fun voice(start: Boolean) {
        if (!start) {
            // (nothing recording: the panel still waits for an answer)
            if (!Ears.stop()) heard(true, "")
            return
        }
        if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            heard(false, "allow the microphone, then press STT again")
            requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), 5)
            return
        }
        Ears.start(this) { heard(false, it) }
    }

    /** Why STT could not (or that it heard nothing), handed to the panel */
    private fun heard(ok: Boolean, text: String) {
        Native.heard(ok, text)
        if (!ok) Toast.makeText(this, text, Toast.LENGTH_LONG).show()
        Bridge.get(this).wake()
    }

    /** A file from elsewhere (a content: uri), copied into the app's cache under its own name */
    private fun copyIn(uri: Uri, folder: String, displayName: String): File {
        val safe = displayName.replace(Regex("[^A-Za-z0-9._-]+"), "_").takeLast(80).ifEmpty { "file" }
        val dir = File(cacheDir, folder).apply { mkdirs() }
        val out = File(dir, "${System.currentTimeMillis()}-$safe")
        contentResolver.openInputStream(uri)!!.use { from -> out.outputStream().use { to -> from.copyTo(to) } }
        return out
    }

    /** A content: uri's name as the phone shows it */
    private fun nameOf(uri: Uri): String {
        var name = "file"
        runCatching {
            contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                if (c.moveToFirst()) {
                    val idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (idx >= 0) c.getString(idx)?.takeIf { it.isNotBlank() }?.let { name = it }
                }
            }
        }
        return name
    }

    /** ATTACH: any file, for the message being written */
    fun pickAttach() {
        startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), 7)
    }

    /** A bus file from the phone's own files */
    fun pick() {
        startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), 6)
    }

    /** A file that came on the bus: saved where the user says */
    fun save(path: String) {
        saving = path
        val f = File(path)
        // its own type, not */*: the picker then numbers a name taken before the extension ("name (1).pdf"),
        // not after it ("name.pdf (1)")
        startActivityForResult(Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE)
            .setType(FilesProvider.mime(f)).putExtra(Intent.EXTRA_TITLE, FilesProvider.displayName(f)), 2)
    }

    @Deprecated("the file pickers")
    override fun onActivityResult(request: Int, result: Int, data: Intent?) {
        if (result != RESULT_OK) return
        val uri = data?.data ?: return
        if (request == 2) {
            runCatching { contentResolver.openOutputStream(uri)!!.use { it.write(File(saving).readBytes()) } }
                .onFailure { Toast.makeText(this, "not saved: ${it.message}", Toast.LENGTH_LONG).show() }
        } else if (request == 7) {
            runCatching {
                Native.attached(copyIn(uri, "attach", nameOf(uri)).absolutePath)
                Bridge.get(this).wake()
            }.onFailure { Toast.makeText(this, "not attached: ${it.message}", Toast.LENGTH_LONG).show() }
        } else if (request == 6) {
            runCatching {
                contentResolver.openInputStream(uri)!!.use { from ->
                    val bytes = ByteArray(65536)
                    var n = 0
                    while (n < bytes.size) {
                        val got = from.read(bytes, n, bytes.size - n)
                        if (got < 0) break
                        n += got
                    }
                    Native.busFile(String(bytes, 0, n, Charsets.UTF_8))
                }
                Bridge.get(this).wake()
            }.onFailure { Toast.makeText(this, "not read: ${it.message}", Toast.LENGTH_LONG).show() }
        }
    }
}
