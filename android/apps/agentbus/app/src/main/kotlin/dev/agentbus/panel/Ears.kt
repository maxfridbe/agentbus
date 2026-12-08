package dev.agentbus.panel

import android.annotation.SuppressLint
import android.app.Activity
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.widget.Toast
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest

/**
 * TALK's microphone and speech model. The words are made on the phone (widget/src/ears.rs, Whisper `base`, as sttme
 * runs it on Linux); the model is fetched once, on the first TALK, and checked against its hash.
 */
object Ears {
    private const val MODEL = "ggml-base.bin"
    private const val FROM = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/$MODEL"
    private const val HASH = "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe"
    private val main = Handler(Looper.getMainLooper())

    @Volatile private var recording = false
    @Volatile private var fetching = false

    /** whisper.cpp here is built for arm64 with the dot product instructions: an older processor would crash on it */
    private fun able() = Build.SUPPORTED_ABIS.firstOrNull() != "arm64-v8a" ||
        runCatching { File("/proc/cpuinfo").readText().contains("asimddp") }.getOrDefault(true)

    /** Stop recording: false when nothing was */
    fun stop(): Boolean {
        val was = recording
        recording = false
        return was
    }

    @SuppressLint("MissingPermission") // (asked for by the caller)
    fun start(screen: Activity, cannot: (String) -> Unit) {
        val model = File(screen.filesDir, MODEL)
        if (!able()) return cannot("this phone's processor is too old for speech to text")
        if (!model.exists()) {
            fetch(screen, model)
            return cannot("getting the speech model (148 MB, once): press TALK again when it has arrived")
        }
        if (recording) return
        val size = maxOf(AudioRecord.getMinBufferSize(16000, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT), 16000)
        val mic = AudioRecord(MediaRecorder.AudioSource.VOICE_RECOGNITION, 16000, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT, size)
        if (mic.state != AudioRecord.STATE_INITIALIZED) {
            mic.release()
            return cannot("the microphone would not open")
        }
        Native.listen()
        recording = true
        mic.startRecording()
        Thread {
            val frame = ShortArray(320)
            var n = 0
            while (recording) {
                var got = 0
                while (got < frame.size) {
                    val more = mic.read(frame, got, frame.size - got)
                    if (more <= 0) break
                    got += more
                }
                if (got < frame.size) break
                val copy = frame.copyOf()
                val draw = ++n % 2 == 0
                main.post {
                    if (Native.audio(copy)) recording = false
                    if (draw) Bridge.get(screen).wake()
                }
            }
            recording = false
            runCatching { mic.stop() }
            mic.release()
            // (after the frames already posted)
            main.post {
                Native.listened(model.path)
                Bridge.get(screen).wake()
            }
        }.start()
    }

    private fun fetch(screen: Activity, model: File) {
        if (fetching) return
        fetching = true
        val bridge = Bridge.get(screen)
        // (a folded phone's status line is a few letters wide: how it ended is also said in a popup)
        fun say(text: String, popup: Boolean = false) {
            main.post {
                if (popup) Toast.makeText(screen.applicationContext, text, Toast.LENGTH_LONG).show()
                Native.say(text)
                bridge.wake()
            }
        }
        Thread {
            val part = File(model.path + ".part")
            try {
                val http = URL(FROM).openConnection() as HttpURLConnection
                http.connectTimeout = 15000
                http.readTimeout = 30000
                if (http.responseCode != 200) error("the server answered ${http.responseCode}")
                val total = http.contentLengthLong
                val hash = MessageDigest.getInstance("SHA-256")
                var done = 0L
                var shown = -1L
                http.inputStream.use { from ->
                    part.outputStream().use { to ->
                        val buffer = ByteArray(1 shl 16)
                        while (true) {
                            val got = from.read(buffer)
                            if (got < 0) break
                            to.write(buffer, 0, got)
                            hash.update(buffer, 0, got)
                            done += got
                            val percent = if (total > 0) done * 100 / total else 0
                            if (percent != shown) {
                                shown = percent
                                say("$percent% of the speech model")
                            }
                        }
                    }
                }
                if (hash.digest().joinToString("") { "%02x".format(it) } != HASH) error("it arrived damaged")
                if (!part.renameTo(model)) error("it could not be saved")
                say("speech model ready: press TALK", true)
            } catch (e: Exception) {
                part.delete()
                say("no speech model: ${e.message}", true)
            } finally {
                fetching = false
            }
        }.start()
    }
}
