package org.miclink.app

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.provider.Settings
import android.view.View
import android.widget.Button
import android.widget.EditText
import android.widget.TextView
import android.widget.Toast
import org.miclink.core.ConnectionState
import org.miclink.core.getStats

class MainActivity : Activity() {
    private lateinit var host: EditText
    private lateinit var port: EditText
    private lateinit var toggle: Button
    private lateinit var stats: TextView
    private val handler = Handler(Looper.getMainLooper())
    private val refresh = object : Runnable {
        override fun run() {
            val current = getStats()
            val ready = current.connectionState in setOf(ConnectionState.IDLE, ConnectionState.DISCONNECTED)
            host.isEnabled = ready
            port.isEnabled = ready
            toggle.isEnabled = current.connectionState != ConnectionState.STOPPING
            toggle.text = if (ready) "Iniciar" else "Detener"
            val state = when (current.connectionState) {
                ConnectionState.IDLE -> "Detenido"
                ConnectionState.CONNECTING -> "Conectando"
                ConnectionState.STREAMING -> "Transmitiendo"
                ConnectionState.STOPPING -> "Deteniendo"
                ConnectionState.DISCONNECTED -> "Desconectado"
            }
            stats.text = listOfNotNull(state, current.lastError, "Paquetes enviados: ${current.packetsSent}",
                "Desbordamientos: ${current.overruns}",
                "Reinicios de audio: ${current.audioRestarts}",
                "Reconexiones TCP: ${current.tcpReconnects}").joinToString("\n")
            handler.postDelayed(this, 500)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(R.layout.activity_main)
        host = findViewById(R.id.host)
        port = findViewById(R.id.port)
        toggle = findViewById(R.id.toggle)
        stats = findViewById(R.id.stats)
        findViewById<Button>(R.id.batterySettings).setOnClickListener {
            startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:$packageName")))
        }
        toggle.setOnClickListener {
            when (getStats().connectionState) {
                ConnectionState.IDLE, ConnectionState.DISCONNECTED -> requestStart()
                else -> startService(Intent(this, MiclinkService::class.java).setAction(MiclinkService.STOP))
            }
        }
    }

    override fun onResume() {
        super.onResume()
        val exempt = requireNotNull(getSystemService(PowerManager::class.java)).isIgnoringBatteryOptimizations(packageName)
        findViewById<View>(R.id.batteryWarning).visibility = if (exempt) View.GONE else View.VISIBLE
    }

    private fun requiredPermissions() = buildList {
        add(Manifest.permission.RECORD_AUDIO)
        if (Build.VERSION.SDK_INT >= 33) add(Manifest.permission.POST_NOTIFICATIONS)
    }

    private fun requestStart() {
        val server = host.text.toString().trim()
        val number = port.text.toString().toIntOrNull()
        if (server.isEmpty()) { host.error = "Introduce el host"; return }
        if (number == null || number !in 1..65535) { port.error = "Puerto entre 1 y 65535"; return }
        val missing = requiredPermissions().filter { checkSelfPermission(it) != PackageManager.PERMISSION_GRANTED }
        if (missing.isNotEmpty()) {
            requestPermissions(missing.toTypedArray(), 1)
            return
        }
        startForegroundService(Intent(this, MiclinkService::class.java)
            .putExtra("host", server).putExtra("port", number))
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode != 1) return
        if (grantResults.isNotEmpty() && requiredPermissions().all { checkSelfPermission(it) == PackageManager.PERMISSION_GRANTED }) {
            requestStart()
        } else {
            Toast.makeText(this, "Concede los permisos solicitados para iniciar la captura", Toast.LENGTH_LONG).show()
        }
    }

    override fun onStart() { super.onStart(); refresh.run() }
    override fun onStop() { handler.removeCallbacks(refresh); super.onStop() }
}
