package org.miclink.app

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.bluetooth.BluetoothManager
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.widget.Toast
import org.miclink.core.ConnectionState
import org.miclink.core.getStats
import org.miclink.core.startStream
import org.miclink.core.stopStream
import org.miclink.core.setMuted

class MiclinkService : Service() {
    companion object {
        const val STOP = "org.miclink.app.STOP"
        var sender: BluetoothSender? = null
            private set
        var stopping = false
            private set
        private const val CHANNEL = "microphone"
    }

    private val handler = Handler(Looper.getMainLooper())
    private var started = false
    private var notificationText = ""
    private val wakeLock by lazy {
        requireNotNull(getSystemService(PowerManager::class.java))
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "MicLink:Streaming")
            .apply { setReferenceCounted(false) }
    }

    private fun updateWakeLock(streaming: Boolean) {
        if (streaming && !wakeLock.isHeld) wakeLock.acquire()
        if (!streaming && wakeLock.isHeld) wakeLock.release()
    }

    private fun stopCapture() {
        stopping = true
        sender?.cancel()
        updateWakeLock(false)
        if (started) stopStream()
    }

    private val monitor = object : Runnable {
        override fun run() {
            if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) stopCapture()
            val current = getStats()
            val microphone = if (current.muted) "Micrófono silenciado" else "Micrófono activo"
            val reconnecting = sender?.status?.let { !it.startsWith("Transmitiendo") }
                ?: (current.connectionState == ConnectionState.CONNECTING)
            val text = when {
                stopping -> "Deteniendo"
                reconnecting -> "Reconectando · $microphone"
                else -> microphone
            }
            if (text != notificationText) {
                notificationText = text
                getSystemService(NotificationManager::class.java)?.notify(1, notification(text))
            }
            sender?.let {
                if (Build.VERSION.SDK_INT >= 31 &&
                    checkSelfPermission(Manifest.permission.BLUETOOTH_CONNECT) != PackageManager.PERMISSION_GRANTED
                ) stopCapture()
                if (it.isAlive) handler.postDelayed(this, 250) else stopSelf()
                return
            }
            val state = current.connectionState
            updateWakeLock(state == ConnectionState.STREAMING)
            when (state) {
                ConnectionState.DISCONNECTED, ConnectionState.IDLE -> stopSelf()
                else -> handler.postDelayed(this, 250)
            }
        }
    }

    private fun notification(text: String): Notification {
        val pendingFlags = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        val stop = PendingIntent.getService(this, 1, Intent(this, MiclinkService::class.java).setAction(STOP), pendingFlags)
        val show = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP), pendingFlags)
        return Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_stat_mic).setContentTitle("MicLink")
            .setContentText(text).setOngoing(true)
            .setContentIntent(show).addAction(android.R.drawable.ic_media_pause, "Detener", stop).build()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent == null || intent.action == STOP) {
            stopCapture()
            if (!started) stopSelf()
            return START_NOT_STICKY
        }
        if (started) return START_NOT_STICKY
        try {
            val manager = requireNotNull(getSystemService(NotificationManager::class.java))
            manager.createNotificationChannel(NotificationChannel(CHANNEL, "Micrófono", NotificationManager.IMPORTANCE_LOW))
            notificationText = "Micrófono activo"
            val notification = notification(notificationText)
            if (Build.VERSION.SDK_INT >= 30) {
                startForeground(1, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE)
            } else {
                startForeground(1, notification)
            }
            stopping = false
            setMuted(false)
            val address = intent.getStringExtra("address")
            if (address != null) {
                val adapter = requireNotNull(getSystemService(BluetoothManager::class.java)?.adapter)
                val device = adapter.bondedDevices.first { it.address == address }
                val worker = BluetoothSender(device) { error ->
                    handler.post {
                        Toast.makeText(this, error.message ?: "Error Bluetooth", Toast.LENGTH_LONG).show()
                    }
                }
                sender = worker
                updateWakeLock(true)
                worker.start()
            } else {
                val host = requireNotNull(intent.getStringExtra("host"))
                val port = intent.getIntExtra("port", 0)
                require(port in 1..65535)
                startStream(host, port.toUShort())
            }
            started = true
            handler.post(monitor)
        } catch (e: Exception) {
            Toast.makeText(this, e.localizedMessage ?: "Error al iniciar el servicio", Toast.LENGTH_LONG).show()
            stopSelf()
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        handler.removeCallbacks(monitor)
        stopCapture()
        sender = null
        stopping = false
        stopForeground(STOP_FOREGROUND_REMOVE)
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null
}
