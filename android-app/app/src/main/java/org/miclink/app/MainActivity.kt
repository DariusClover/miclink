package org.miclink.app

import android.Manifest
import android.app.Activity
import android.bluetooth.BluetoothManager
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
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.EditText
import android.widget.RadioGroup
import android.widget.Spinner
import android.widget.TextView
import android.widget.Toast
import org.miclink.core.ConnectionState
import org.miclink.core.getStats
import org.miclink.core.protocolVersion
import org.miclink.core.setMuted

class MainActivity : Activity() {
    private lateinit var mode: RadioGroup
    private lateinit var devices: Spinner
    private var addresses = emptyList<String>()
    private val bluetooth get() = mode.checkedRadioButtonId == R.id.bluetooth
    private val canConnect get() = Build.VERSION.SDK_INT < 31 ||
        checkSelfPermission(Manifest.permission.BLUETOOTH_CONNECT) == PackageManager.PERMISSION_GRANTED

    private lateinit var host: EditText
    private lateinit var port: EditText
    private lateinit var toggle: Button
    private lateinit var stats: TextView
    private lateinit var mute: Button
    private val handler = Handler(Looper.getMainLooper())
    private val refresh = object : Runnable {
        override fun run() {
            refreshState()
            handler.postDelayed(this, 500)
        }
    }

    private fun refreshState() {
        val current = getStats()
        val sender = MiclinkService.sender
        val ready = sender == null && current.connectionState in setOf(ConnectionState.IDLE, ConnectionState.DISCONNECTED)
        for (i in 0 until mode.childCount) mode.getChildAt(i).isEnabled = ready
        devices.isEnabled = ready
        host.isEnabled = ready
        port.isEnabled = ready
        toggle.isEnabled = sender != null || current.connectionState != ConnectionState.STOPPING
        toggle.text = if (ready) "Iniciar" else "Detener"
        val state = sender?.status ?: when (current.connectionState) {
            ConnectionState.IDLE -> "Detenido"
            ConnectionState.CONNECTING -> "Conectando"
            ConnectionState.STREAMING -> "Transmitiendo"
            ConnectionState.STOPPING -> "Deteniendo"
            ConnectionState.DISCONNECTED -> "Desconectado"
        }
        val active = !MiclinkService.stopping && (sender != null || current.connectionState in setOf(ConnectionState.CONNECTING, ConnectionState.STREAMING))
        mute.isEnabled = active
        mute.text = if (current.muted && active) "Activar micrófono" else "Silenciar"
        val microphone = if (!active) null else if (current.muted) "Micrófono silenciado" else "Micrófono activo"
        stats.text = listOfNotNull(state, microphone, current.lastError, "Paquetes: ${current.packetsSent}",
            "Desbordamientos: ${current.overruns}",
            "Reinicios de audio: ${current.audioRestarts}",
            if (bluetooth) null else "Reconexiones TCP: ${current.tcpReconnects}").joinToString("\n")
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(R.layout.activity_main)
        val versionName = packageManager.getPackageInfo(packageName, 0).versionName
        findViewById<TextView>(R.id.version).text = "MicLink ${versionName} · Protocolo ${protocolVersion().toInt()}"
        devices = findViewById(R.id.devices)
        mode = findViewById(R.id.mode)
        mode.setOnCheckedChangeListener { _, _ ->
            findViewById<View>(R.id.tcp).visibility = if (bluetooth) View.GONE else View.VISIBLE
            devices.visibility = if (bluetooth) View.VISIBLE else View.GONE
            if (bluetooth) {
                if (canConnect) loadDevices()
                else requestPermissions(arrayOf(Manifest.permission.BLUETOOTH_CONNECT), 2)
            }
        }
        if (MiclinkService.sender != null) mode.check(R.id.bluetooth)
        host = findViewById(R.id.host)
        port = findViewById(R.id.port)
        toggle = findViewById(R.id.toggle)
        stats = findViewById(R.id.stats)
        mute = findViewById(R.id.mute)
        mute.setOnClickListener {
            setMuted(!getStats().muted)
            refreshState()
        }
        findViewById<Button>(R.id.batterySettings).setOnClickListener {
            startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:$packageName")))
        }
        toggle.setOnClickListener {
            val idle = getStats().connectionState in setOf(ConnectionState.IDLE, ConnectionState.DISCONNECTED)
            if (MiclinkService.sender == null && idle) requestStart()
            else startService(Intent(this, MiclinkService::class.java).setAction(MiclinkService.STOP))
        }
    }

    override fun onResume() {
        super.onResume()
        if (bluetooth && canConnect) loadDevices()
        val exempt = requireNotNull(getSystemService(PowerManager::class.java)).isIgnoringBatteryOptimizations(packageName)
        findViewById<View>(R.id.batteryWarning).visibility = if (exempt) View.GONE else View.VISIBLE
    }

    private fun loadDevices() {
        val selected = MiclinkService.sender?.device?.address ?: addresses.getOrNull(devices.selectedItemPosition)
        val labels = try {
            val adapter = getSystemService(BluetoothManager::class.java)?.adapter
            val paired = adapter?.bondedDevices.orEmpty().sortedBy { it.address }
            addresses = paired.map { it.address }
            paired.map { "${it.name ?: "Equipo"} · ${it.address}" }
        } catch (_: SecurityException) {
            addresses = emptyList()
            emptyList()
        }
        devices.adapter = ArrayAdapter(this, android.R.layout.simple_spinner_dropdown_item,
            labels.ifEmpty { listOf("Activa Bluetooth y empareja el equipo en Ajustes") })
        devices.setSelection(addresses.indexOfFirst { it == selected }.coerceAtLeast(0))
    }

    private fun requestStart(asked: Boolean = false) {
        val intent = Intent(this, MiclinkService::class.java)
        if (bluetooth) {
            if (!canConnect) {
                requestPermissions(arrayOf(Manifest.permission.BLUETOOTH_CONNECT), 2)
                return
            }
            val address = addresses.getOrNull(devices.selectedItemPosition)
            if (address == null) {
                loadDevices()
                Toast.makeText(this, "Selecciona un equipo emparejado", Toast.LENGTH_LONG).show()
                return
            }
            intent.putExtra("address", address)
        } else {
            val server = host.text.toString().trim()
            val number = port.text.toString().toIntOrNull()
            if (server.isEmpty()) { host.error = "Introduce el host"; return }
            if (number == null || number !in 1..65535) { port.error = "Puerto entre 1 y 65535"; return }
            intent.putExtra("host", server).putExtra("port", number)
        }
        val missing = buildList {
            add(Manifest.permission.RECORD_AUDIO)
            if (!asked && Build.VERSION.SDK_INT >= 33) add(Manifest.permission.POST_NOTIFICATIONS)
        }.filter { checkSelfPermission(it) != PackageManager.PERMISSION_GRANTED }
        if (missing.isEmpty()) startForegroundService(intent)
        else if (!asked) requestPermissions(missing.toTypedArray(), 1)
        else Toast.makeText(this, "Concede el permiso de micrófono", Toast.LENGTH_LONG).show()
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        when (requestCode) {
            1 -> if (grantResults.isNotEmpty()) requestStart(asked = true)
            2 -> if (canConnect) loadDevices() else {
                mode.check(R.id.usb)
                Toast.makeText(this, "Bluetooth requiere permiso de dispositivos cercanos", Toast.LENGTH_LONG).show()
            }
        }
    }

    override fun onStart() { super.onStart(); refresh.run() }
    override fun onStop() { handler.removeCallbacks(refresh); super.onStop() }
}
