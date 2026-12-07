package dev.agentbus.panel

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import kotlin.concurrent.thread

/** Reads this phone's inbox in each space while the app is in the background too, and says when something arrives. */
class BusService : Service() {
    @Volatile private var run = 0
    private var bus: Bus? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(NotificationChannel("bus", "Connected to the bus", NotificationManager.IMPORTANCE_MIN))
        manager.createNotificationChannel(NotificationChannel("messages", "Messages", NotificationManager.IMPORTANCE_HIGH))
        val stop = PendingIntent.getService(this, 1, Intent(this, BusService::class.java).setAction("stop"), PendingIntent.FLAG_IMMUTABLE)
        val note = Notification.Builder(this, "bus")
            .setSmallIcon(R.drawable.small)
            .setContentTitle("Agent bus: panel.${Hub.host(this)}")
            .setContentIntent(open())
            .addAction(Notification.Action.Builder(null, "Disconnect", stop).build())
            .build()
        if (Build.VERSION.SDK_INT >= 34) startForeground(1, note, ServiceInfo.FOREGROUND_SERVICE_TYPE_REMOTE_MESSAGING) else startForeground(1, note)
        val config = Hub.config(this)
        if (intent?.action == "stop" || config == null) {
            val leaving = bus
            run++
            // its queues go with it, so nothing lists a phone that is not there
            if (leaving != null) thread { for (w in leaving.config.spaces) runCatching { leaving.leave(w) } }
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
            return START_NOT_STICKY
        }
        val mine = ++run
        val b = Bus(config, Hub.host(this))
        bus = b
        thread { follow(b, mine) }
        return START_STICKY
    }

    override fun onDestroy() {
        run++
        super.onDestroy()
    }

    private fun open() = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)

    private fun follow(bus: Bus, mine: Int) {
        val ready = mutableSetOf<Boolean>()
        while (run == mine) {
            for (work in bus.config.spaces) {
                try {
                    if (work !in ready) {
                        bus.declare(work)
                        ready.add(work)
                    }
                    for (d in bus.receive(work)) {
                        val e = Hub.keep(this, work, d)
                        if (Hub.changed == null) tell(e, work)
                    }
                    trouble(work, "")
                } catch (e: Exception) {
                    ready.remove(work) // declared anew: the queue or the node went away
                    trouble(work, e.message ?: e.javaClass.simpleName)
                }
            }
            // quick while the screen is up, gentle otherwise
            Thread.sleep(if (Hub.changed != null) 1000 else 4000)
        }
    }

    private fun trouble(work: Boolean, why: String) {
        val before = if (why.isEmpty()) Hub.trouble.remove(work) else Hub.trouble.put(work, why)
        if ((before ?: "") != why) Hub.changed?.invoke()
    }

    private fun tell(e: Entry, work: Boolean) {
        val note = Notification.Builder(this, "messages")
            .setSmallIcon(R.drawable.small)
            .setContentTitle((if (work) "WORK · " else "") + shortName(e.from))
            .setContentText(e.body.take(200))
            .setStyle(Notification.BigTextStyle().bigText(e.body.take(1000)))
            .setContentIntent(open())
            .setAutoCancel(true)
            .build()
        getSystemService(NotificationManager::class.java).notify(2 + (e.from.hashCode() and 0xffff), note)
    }

    companion object {
        fun start(c: Context) = c.startForegroundService(Intent(c, BusService::class.java))
        fun stop(c: Context) = c.startForegroundService(Intent(c, BusService::class.java).setAction("stop"))
    }
}

/** agent.claude.node1.qwen4-port -> "qwen4-port · claude on node1" */
fun shortName(n: String): String {
    val p = n.split('.')
    return when {
        n == EVERYONE -> "everyone"
        p.size >= 4 && p[0] == "agent" -> "${p.drop(3).joinToString(".")} · ${p[1]} on ${p[2]}"
        p.size == 2 && p[0] == "panel" -> "panel on ${p[1]}"
        else -> n
    }
}
