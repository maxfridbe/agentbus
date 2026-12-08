package dev.agentbus.panel

import android.Manifest
import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.speech.RecognizerIntent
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

    /** TALK: the phone's speech to text; what it hears goes on the line, to be read before it is sent */
    fun voice() {
        try {
            startActivityForResult(Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH).putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM), 4)
        } catch (e: ActivityNotFoundException) {
            Toast.makeText(this, "this phone has no speech input; the keyboard's microphone may work", Toast.LENGTH_LONG).show()
        }
    }

    /** A file that came on the bus: saved where the user says */
    fun save(path: String) {
        saving = path
        val name = File(path).name.replace(Regex("^\\d+-[0-9a-f]{8}-"), "")
        startActivityForResult(Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*").putExtra(Intent.EXTRA_TITLE, name), 2)
    }

    @Deprecated("speech and the file picker")
    override fun onActivityResult(request: Int, result: Int, data: Intent?) {
        if (result != RESULT_OK) return
        if (request == 4) {
            data?.getStringArrayListExtra(RecognizerIntent.EXTRA_RESULTS)?.firstOrNull()?.let { Native.text(it, false) }
        } else if (request == 2) {
            val uri = data?.data ?: return
            runCatching { contentResolver.openOutputStream(uri)!!.use { it.write(File(saving).readBytes()) } }
                .onFailure { Toast.makeText(this, "not saved: ${it.message}", Toast.LENGTH_LONG).show() }
        }
    }
}
