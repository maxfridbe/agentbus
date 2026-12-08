package dev.agentbus.panel

import android.Manifest
import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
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
        recognizer?.destroy()
        recognizer = null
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

    private var recognizer: SpeechRecognizer? = null

    /** Why listening in place failed, once it has: from then on TALK uses the phone's own speech dialog */
    private var inPlaceError: Int? = null

    private fun dialog() {
        try {
            startActivityForResult(asked(), 4)
        } catch (e: ActivityNotFoundException) {
            val why = inPlaceError?.let { "error $it: " } ?: ""
            heard(false, "${why}this phone has no speech to text")
        }
    }

    private fun asked() = Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH).putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)

    /** What was heard, or why nothing was, handed to the panel */
    private fun heard(ok: Boolean, text: String) {
        Native.heard(ok, text)
        if (!ok) Toast.makeText(this, text, Toast.LENGTH_LONG).show()
        Bridge.get(this).wake()
    }

    /**
     * TALK: the phone's speech to text, listening in place (its own dialog when it offers no service to do that, or the
     * service fails). The words go on the line, to be read before they are sent.
     */
    fun voice(start: Boolean) {
        if (!start) {
            recognizer?.stopListening()
            return
        }
        if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            heard(false, "allow the microphone, then press TALK again")
            requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), 5)
            return
        }
        if (inPlaceError != null || !SpeechRecognizer.isRecognitionAvailable(this)) {
            dialog()
            return
        }
        recognizer?.destroy()
        recognizer = SpeechRecognizer.createSpeechRecognizer(this).apply {
            setRecognitionListener(object : RecognitionListener {
                override fun onResults(results: Bundle) {
                    heard(true, results.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull() ?: "")
                }

                override fun onError(error: Int) {
                    when (error) {
                        SpeechRecognizer.ERROR_NO_MATCH, SpeechRecognizer.ERROR_SPEECH_TIMEOUT -> heard(true, "")
                        SpeechRecognizer.ERROR_NETWORK, SpeechRecognizer.ERROR_NETWORK_TIMEOUT -> heard(false, "speech to text needs the network")
                        else -> {
                            inPlaceError = error
                            recognizer?.destroy()
                            recognizer = null
                            dialog()
                        }
                    }
                }

                override fun onReadyForSpeech(params: Bundle?) {}
                override fun onBeginningOfSpeech() {}
                override fun onRmsChanged(rmsdB: Float) {}
                override fun onBufferReceived(buffer: ByteArray?) {}
                override fun onEndOfSpeech() {}
                override fun onPartialResults(partialResults: Bundle?) {}
                override fun onEvent(eventType: Int, params: Bundle?) {}
            })
            startListening(asked())
        }
    }

    /** A bus file from the phone's own files */
    fun pick() {
        startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), 6)
    }

    /** A file that came on the bus: saved where the user says */
    fun save(path: String) {
        saving = path
        val name = File(path).name.replace(Regex("^\\d+-[0-9a-f]{8}-"), "")
        startActivityForResult(Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*").putExtra(Intent.EXTRA_TITLE, name), 2)
    }

    @Deprecated("speech and the file pickers")
    override fun onActivityResult(request: Int, result: Int, data: Intent?) {
        if (request == 4) {
            heard(true, data?.getStringArrayListExtra(RecognizerIntent.EXTRA_RESULTS)?.firstOrNull() ?: "")
            return
        }
        if (result != RESULT_OK) return
        val uri = data?.data ?: return
        if (request == 2) {
            runCatching { contentResolver.openOutputStream(uri)!!.use { it.write(File(saving).readBytes()) } }
                .onFailure { Toast.makeText(this, "not saved: ${it.message}", Toast.LENGTH_LONG).show() }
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
