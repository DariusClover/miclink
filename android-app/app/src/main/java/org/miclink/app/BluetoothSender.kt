package org.miclink.app

import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothSocket
import org.miclink.core.ConnectionState
import org.miclink.core.getStats
import org.miclink.core.miclinkUuid
import org.miclink.core.pollEncodedChunk
import org.miclink.core.startExternalStream
import org.miclink.core.stopStream
import java.io.IOException
import java.util.UUID
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

class BluetoothSender(
    val device: BluetoothDevice,
    private val onFailure: (Exception) -> Unit
) : Thread("miclink-rfcomm") {
    private val cancelled = CountDownLatch(1)
    @Volatile private var socket: BluetoothSocket? = null
    @Volatile var status = "Conectando por Bluetooth"
        private set

    fun cancel() {
        cancelled.countDown()
        // close also unblocks a pending connect or write.
        try { socket?.close() } catch (_: IOException) {}
    }

    override fun run() {
        try {
            sendAudio(UUID.fromString(miclinkUuid()))
        } catch (error: Exception) {
            if (cancelled.count != 0L) onFailure(error)
        }
    }

    private fun sendAudio(uuid: UUID) {
        var delay = 250L
        while (cancelled.count != 0L) {
            try {
                status = "Conectando a ${device.address}"
                device.createRfcommSocketToServiceRecord(uuid).use { connection ->
                    socket = connection
                    if (cancelled.count == 0L) return
                    connection.connect()
                    val output = connection.outputStream
                    if (cancelled.count == 0L) return
                    startExternalStream()
                    try {
                        while (cancelled.count != 0L) {
                            val chunk = pollEncodedChunk(100u)
                            if (chunk == null) {
                                if (getStats().connectionState == ConnectionState.DISCONNECTED)
                                    throw IOException("Captura interrumpida")
                                continue
                            }
                            output.write(chunk)
                            delay = 250L
                            status = "Transmitiendo por Bluetooth"
                        }
                    } finally {
                        stopStream()
                    }
                }
            } catch (error: IOException) {
                status = "Reconectando en $delay ms · ${error.message}"
            } finally {
                socket = null
            }
            if (cancelled.await(delay, TimeUnit.MILLISECONDS)) return
            while (getStats().connectionState == ConnectionState.STOPPING) {
                if (cancelled.await(20, TimeUnit.MILLISECONDS)) return
            }
            delay = (delay * 2).coerceAtMost(5000L)
        }
    }
}
