package dev.agentbus.panel

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import kotlin.concurrent.thread

/** Keeps the panel's process, and so its inbox, while the app is in the background. */
class BusService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(NotificationChannel("bus", "Connected to the bus", NotificationManager.IMPORTANCE_MIN))
        val open = PendingIntent.getActivity(this, 0, Intent(this, PanelActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        val stop = PendingIntent.getService(this, 1, Intent(this, BusService::class.java).setAction("stop"), PendingIntent.FLAG_IMMUTABLE)
        val note = Notification.Builder(this, "bus").setSmallIcon(R.drawable.small).setContentTitle("Agent bus").setContentIntent(open)
            .addAction(Notification.Action.Builder(null, "Disconnect", stop).build()).build()
        if (Build.VERSION.SDK_INT >= 34) startForeground(1, note, ServiceInfo.FOREGROUND_SERVICE_TYPE_REMOTE_MESSAGING) else startForeground(1, note)
        Bridge.get(this)
        if (intent?.action == "stop") {
            // the phone's queues go with it, so nothing lists a panel that is not there
            thread {
                Native.leave()
                Runtime.getRuntime().exit(0)
            }
            stopForeground(STOP_FOREGROUND_REMOVE)
            return START_NOT_STICKY
        }
        return START_STICKY
    }
}
