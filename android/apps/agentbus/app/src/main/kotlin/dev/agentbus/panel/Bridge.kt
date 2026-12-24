package dev.agentbus.panel

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.media.AudioAttributes
import android.media.MediaPlayer
import android.media.SoundPool
import android.os.Build
import android.os.Handler
import android.os.Looper
import java.io.File

/** What the panel asks of the phone. One for the process, whether the screen is up or only the service. */
class Bridge private constructor(private val app: Context) {
    private val main = Handler(Looper.getMainLooper())

    /** the screen, while there is one */
    var screen: PanelActivity? = null

    private val sounds = SoundPool.Builder().setMaxStreams(4)
        .setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_ASSISTANCE_SONIFICATION).build()).build()
    private val loaded = HashMap<String, Int>()
    private val volumes = HashMap<Int, Float>()

    private val tick = object : Runnable {
        override fun run() {
            main.removeCallbacks(this)
            if (Native.tick()) screen?.view?.postInvalidateOnAnimation()
            val wait = Native.wait()
            if (wait >= 0) main.postDelayed(this, maxOf(wait, 16))
        }
    }

    init {
        sounds.setOnLoadCompleteListener { pool, id, status ->
            if (status == 0) volumes[id]?.let { pool.play(id, it, it, 1, 0, 1f) }
        }
    }

    private fun start() {
        // the LCARS face, where fontconfig finds it
        val fonts = File(app.filesDir, "fonts").apply { mkdirs() }
        for (name in app.assets.list("fonts") ?: emptyArray()) {
            val out = File(fonts, name)
            if (!out.exists()) app.assets.open("fonts/$name").use { from -> out.outputStream().use { from.copyTo(it) } }
        }
        val model = (Build.MODEL ?: "").lowercase().replace(Regex("[^a-z0-9]+"), "-").trim('-').take(32)
        Native.init(this, app.filesDir.path, app.cacheDir.path, model.ifEmpty { "phone" })
        wake()
    }

    // ---- called by the panel (from any thread) ----

    fun wake() {
        main.post(tick)
    }

    fun clipboard(): String =
        app.getSystemService(ClipboardManager::class.java).primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(app)?.toString() ?: ""

    fun copy(text: String) {
        app.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("agent bus", text))
    }

    fun play(path: String, volume: Float) {
        main.post {
            val id = loaded[path]
            if (id == null) {
                val new = sounds.load(path, 1)
                loaded[path] = new
                volumes[new] = volume
            } else {
                volumes[id] = volume
                sounds.play(id, volume, volume, 1, 0, 1f)
            }
        }
    }

    /** the voice's player: one piece at a time, on the media stream (its own volume, apart from the sounds) */
    private var voicePlayer: MediaPlayer? = null
    private val voiceLock = Any()

    /** Plays one piece of the voice from the start (called from the voice's thread, which waits on voicePlaying) */
    fun voicePlay(path: String, volume: Float): Boolean = synchronized(voiceLock) {
        voicePlayer?.release()
        voicePlayer = null
        try {
            val p = MediaPlayer()
            p.setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA)
                .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH).build())
            p.setDataSource(path)
            p.prepare()
            p.setVolume(volume, volume)
            p.start()
            voicePlayer = p
            true
        } catch (e: Exception) {
            false
        }
    }

    /** sound played in the viewer (an MP3, a video's sound): decoded by the panel, handed over as a WAV */
    private var mediaPlayer: MediaPlayer? = null

    fun mediaPlay(path: String) = synchronized(voiceLock) {
        mediaPlayer?.release()
        mediaPlayer = null
        try {
            val p = MediaPlayer()
            p.setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA)
                .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build())
            p.setDataSource(path)
            p.prepare()
            p.start()
            mediaPlayer = p
        } catch (e: Exception) {}
    }

    fun mediaStop() = synchronized(voiceLock) {
        try { mediaPlayer?.stop() } catch (e: Exception) {}
        mediaPlayer?.release()
        mediaPlayer = null
    }

    fun voicePlaying(): Boolean = synchronized(voiceLock) {
        try { voicePlayer?.isPlaying == true } catch (e: Exception) { false }
    }

    fun voiceStop() = synchronized(voiceLock) {
        try { voicePlayer?.stop() } catch (e: Exception) {}
        voicePlayer?.release()
        voicePlayer = null
    }

    fun voice(on: Boolean) {
        main.post { screen?.voice(on) }
    }

    fun pick() {
        main.post { screen?.pick() }
    }

    fun pickAttach() {
        main.post { screen?.pickAttach() }
    }

    fun keyboard(show: Boolean) {
        main.post { screen?.keyboard(show) }
    }

    /** A file to another app: the share sheet, with a read grant on its content URI */
    fun share(path: String) {
        main.post {
            val f = File(path)
            val send = Intent(Intent.ACTION_SEND).setType(FilesProvider.mime(f))
                .putExtra(Intent.EXTRA_STREAM, FilesProvider.uri(path))
                .putExtra(Intent.EXTRA_TITLE, FilesProvider.displayName(f))
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            send.clipData = ClipData.newRawUri(FilesProvider.displayName(f), FilesProvider.uri(path))
            val chooser = Intent.createChooser(send, null)
            val s = screen
            if (s != null) s.startActivity(chooser) else app.startActivity(chooser.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        }
    }

    /** A message's text to another app: the share sheet, as plain text (its subject: who it is from) */
    fun shareText(subject: String, text: String) {
        main.post {
            val send = Intent(Intent.ACTION_SEND).setType("text/plain")
                .putExtra(Intent.EXTRA_TEXT, text)
                .putExtra(Intent.EXTRA_SUBJECT, subject)
                .putExtra(Intent.EXTRA_TITLE, subject)
            val chooser = Intent.createChooser(send, null)
            val s = screen
            if (s != null) s.startActivity(chooser) else app.startActivity(chooser.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        }
    }

    /** A file (a picture) onto the clipboard as a content URI: apps that paste pictures take it */
    fun copyFile(path: String) {
        main.post {
            val f = File(path)
            val clip = ClipData(FilesProvider.displayName(f), arrayOf(FilesProvider.mime(f)), ClipData.Item(FilesProvider.uri(path)))
            app.getSystemService(ClipboardManager::class.java).setPrimaryClip(clip)
        }
    }

    /** OPEN: an app that shows the file (the system's chooser), with a read grant on its content URI */
    fun open(path: String) {
        main.post {
            val f = File(path)
            val view = Intent(Intent.ACTION_VIEW).setDataAndType(FilesProvider.uri(path), FilesProvider.mime(f))
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            val chooser = Intent.createChooser(view, null)
            val s = screen
            runCatching { if (s != null) s.startActivity(chooser) else app.startActivity(chooser.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }
        }
    }

    /** A link from a message, in the browser */
    fun openUrl(url: String) {
        main.post {
            val view = Intent(Intent.ACTION_VIEW, android.net.Uri.parse(url))
            val s = screen
            runCatching { if (s != null) s.startActivity(view) else app.startActivity(view.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }
        }
    }

    /** SAVE: where the user says (the picker) */
    fun save(path: String) {
        main.post { screen?.save(path) }
    }

    fun hide() {
        main.post { screen?.moveTaskToBack(true) }
    }

    fun restart() {
        main.post {
            val intent = Intent.makeRestartActivityTask(app.packageManager.getLaunchIntentForPackage(app.packageName)!!.component)
            app.startActivity(intent)
            Runtime.getRuntime().exit(0)
        }
    }

    /** A message arrived: a notification, unless the panel is on screen */
    fun tell(title: String, body: String) {
        main.post {
            if (screen?.onScreen == true) return@post
            val manager = app.getSystemService(NotificationManager::class.java)
            manager.createNotificationChannel(NotificationChannel("messages", "Messages", NotificationManager.IMPORTANCE_HIGH))
            val open = PendingIntent.getActivity(app, 0, Intent(app, PanelActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
            val note = Notification.Builder(app, "messages").setSmallIcon(R.drawable.small).setContentTitle(title).setContentText(body)
                .setStyle(Notification.BigTextStyle().bigText(body)).setContentIntent(open).setAutoCancel(true).build()
            manager.notify(2 + (title.hashCode() and 0xffff), note)
        }
    }

    companion object {
        private var one: Bridge? = null

        /** The panel, started on first use (main thread) */
        fun get(context: Context): Bridge = one ?: Bridge(context.applicationContext).also {
            one = it
            it.start()
        }
    }
}
