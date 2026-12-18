package com.spruceid.mobile.sdk.ble

import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGattCharacteristic
import android.bluetooth.BluetoothGattServer
import android.bluetooth.BluetoothProfile
import android.content.Context
import io.mockk.every
import io.mockk.mockk
import io.mockk.unmockkAll
import io.mockk.verify
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test
import java.util.UUID

/**
 * Tests [GattServer.dropCurrentCentral] in the Holder role: a central that wrote State 0x01 and
 * then failed is dropped, and the real reader can then connect and send its request. The test
 * drives the GATT server callbacks that Android would call, against a mocked
 * [BluetoothGattServer].
 */
class GattServerDropCentralTest {

    private val context = mockk<Context>(relaxed = true)
    private val server = mockk<BluetoothGattServer>(relaxed = true)
    private val stray = device("00:00:00:00:00:01")
    private val reader = device("00:81:2A:8E:7D:00")
    private val callback = RecordingCallback()

    @Before
    fun setUp() {
        mockAndroidLog()
        BleConnectionStateMachine.resetInstance(BleConnectionStateMachineInstanceType.SERVER)
        every { context.applicationContext } returns context
        BleConnectionStateMachine.getInstance(BleConnectionStateMachineInstanceType.SERVER)
            .start(mockk(relaxed = true), context)
        every { server.connect(any(), any()) } returns true
    }

    @After
    fun tearDown() {
        BleConnectionStateMachine.resetInstance(BleConnectionStateMachineInstanceType.SERVER)
        unmockkAll()
    }

    /** Before the drop, the reader is locked out by the stray central. */
    @Test
    fun readerIsIgnoredWhileTheStrayCentralIsCurrent() {
        val gattServer = gattServer()
        start(gattServer, stray)

        start(gattServer, reader)
        message(gattServer, reader, byteArrayOf(0x42))

        assertEquals(1, callback.peerConnected)
        assertEquals(0, callback.messages.size)
    }

    /** After the drop, the reader's START and request are accepted. */
    @Test
    fun readerSucceedsAfterTheStrayCentralIsDropped() {
        val gattServer = gattServer()
        connected(gattServer, stray)
        start(gattServer, stray)
        message(gattServer, stray, byteArrayOf(0x66))
        assertEquals(1, callback.messages.size)

        gattServer.dropCurrentCentral()

        verify(exactly = 1) { server.cancelConnection(stray) }
        verify(exactly = 0) { server.close() }

        connected(gattServer, reader)
        start(gattServer, reader)
        message(gattServer, reader, byteArrayOf(0x01, 0x02))

        assertEquals(2, callback.peerConnected)
        assertEquals(2, callback.messages.size)
        assertArrayEquals(byteArrayOf(0x01, 0x02), callback.messages.last())
    }

    /** A partial message from the dropped central does not leak into the reader's request. */
    @Test
    fun dropClearsAPartialMessage() {
        val gattServer = gattServer()
        gattServer.bluetoothGattServerCallback.onMtuChanged(stray, 185)
        start(gattServer, stray)
        chunk(gattServer, stray, byteArrayOf(0x01, 0x66, 0x66))

        gattServer.dropCurrentCentral()
        start(gattServer, reader)
        message(gattServer, reader, byteArrayOf(0x07))

        assertArrayEquals(byteArrayOf(0x07), callback.messages.single())
    }

    /**
     * A central that sends part of a message and then disconnects does not leak it into the
     * reader's request. The callback clears the server on disconnect, as the holder does when it
     * keeps advertising.
     */
    @Test
    fun disconnectClearsAPartialMessage() {
        val gattServer = gattServer()
        callback.onDisconnected = { gattServer.clearAfterPeerDisconnected() }
        gattServer.bluetoothGattServerCallback.onMtuChanged(stray, 185)
        connected(gattServer, stray)
        start(gattServer, stray)
        chunk(gattServer, stray, byteArrayOf(0x01, 0x66, 0x66))

        disconnected(gattServer, stray)
        assertEquals(1, callback.peerDisconnected)

        connected(gattServer, reader)
        start(gattServer, reader)
        message(gattServer, reader, byteArrayOf(0x07, 0x08))

        assertEquals(2, callback.peerConnected)
        assertArrayEquals(byteArrayOf(0x07, 0x08), callback.messages.single())
    }

    /** Clearing after a disconnect leaves a central that already started alone. */
    @Test
    fun clearAfterDisconnectKeepsANewCentralsMessage() {
        val gattServer = gattServer()
        gattServer.bluetoothGattServerCallback.onMtuChanged(reader, 185)
        start(gattServer, reader)
        chunk(gattServer, reader, byteArrayOf(0x01, 0x07))

        gattServer.clearAfterPeerDisconnected()
        message(gattServer, reader, byteArrayOf(0x08))

        assertArrayEquals(byteArrayOf(0x07, 0x08), callback.messages.single())
    }

    /** Once dropped, the stray's writes are ignored while the reader is current. */
    @Test
    fun droppedCentralIsIgnoredWhileTheReaderIsCurrent() {
        val gattServer = gattServer()
        start(gattServer, stray)
        gattServer.dropCurrentCentral()
        start(gattServer, reader)

        message(gattServer, stray, byteArrayOf(0x66))
        end(gattServer, stray)

        assertEquals(0, callback.messages.size)
        assertEquals(0, callback.terminations)
    }

    /** The disconnect that follows a drop is not reported as the reader disconnecting. */
    @Test
    fun disconnectAfterDropIsNotReported() {
        val gattServer = gattServer()
        connected(gattServer, stray)
        start(gattServer, stray)

        gattServer.dropCurrentCentral()
        disconnected(gattServer, stray)

        assertEquals(0, callback.peerDisconnected)
    }

    /** State 0x02 from a central that never wrote 0x01 cannot end anything. */
    @Test
    fun endWithoutACurrentCentralIsIgnored() {
        val gattServer = gattServer()

        end(gattServer, stray)

        assertEquals(0, callback.terminations)
    }

    /** Dropping with no current central does nothing. */
    @Test
    fun dropWithoutACurrentCentralDoesNothing() {
        val gattServer = gattServer()

        gattServer.dropCurrentCentral()

        verify(exactly = 0) { server.cancelConnection(any()) }
    }

    /**
     * A reader that negotiated its MTU while another central was current keeps that MTU once the
     * other central is dropped: its chunks are checked against it and the response uses it.
     */
    @Test
    fun readerKeepsTheMtuItNegotiatedBeforeTheDrop() {
        val gattServer = gattServer()
        val sent = server2Client(gattServer)
        connected(gattServer, stray)
        start(gattServer, stray)
        mtu(gattServer, stray, 185)
        connected(gattServer, reader)
        mtu(gattServer, reader, 247)

        gattServer.dropCurrentCentral()
        start(gattServer, reader)
        chunk(gattServer, reader, byteArrayOf(0x01) + ByteArray(243))
        message(gattServer, reader, byteArrayOf(0x07))

        send(gattServer, ByteArray(1000))

        assertEquals(247 - 3, sent.first().size)
        assertEquals(emptyList<String>(), callback.errors)
        assertEquals(1, callback.messages.size)
    }

    /** Another device's MTU exchange does not change the chunk size for the current central. */
    @Test
    fun anotherDevicesMtuDoesNotChangeTheCurrentCentrals() {
        val gattServer = gattServer()
        val sent = server2Client(gattServer)
        connected(gattServer, reader)
        start(gattServer, reader)
        mtu(gattServer, reader, 185)
        connected(gattServer, stray)
        mtu(gattServer, stray, 515)

        send(gattServer, ByteArray(1000))

        assertEquals(185 - 3, sent.first().size)
    }

    /** A device that disconnects is forgotten: if it comes back, it negotiates its MTU again. */
    @Test
    fun mtuIsForgottenWhenItsDeviceDisconnects() {
        val gattServer = gattServer()
        val sent = server2Client(gattServer)
        connected(gattServer, reader)
        mtu(gattServer, reader, 185)
        disconnected(gattServer, reader)

        connected(gattServer, reader)
        start(gattServer, reader)
        send(gattServer, ByteArray(1000))

        assertEquals(BleConfiguration().defaultMtu - 3, sent.first().size)
    }

    private fun gattServer(): GattServer {
        val gattServer = GattServer(callback, UUID.randomUUID())
        gattServer.gattServer = server
        return gattServer
    }

    private fun device(address: String): BluetoothDevice {
        val device = mockk<BluetoothDevice>(relaxed = true)
        every { device.address } returns address
        return device
    }

    private fun mtu(gattServer: GattServer, device: BluetoothDevice, mtu: Int) {
        gattServer.bluetoothGattServerCallback.onMtuChanged(device, mtu)
    }

    /** Records the chunks the server notifies on Server2Client. */
    private fun server2Client(gattServer: GattServer): List<ByteArray> {
        val chunks = mutableListOf<ByteArray>()
        val characteristic = mockk<BluetoothGattCharacteristic>(relaxed = true)
        every { characteristic.setValue(capture(chunks)) } returns true
        every { server.notifyCharacteristicChanged(any(), any(), any()) } returns true
        gattServer.characteristicServer2Client = characteristic
        return chunks
    }

    private fun send(gattServer: GattServer, payload: ByteArray) {
        BleConnectionStateMachine.getInstance(BleConnectionStateMachineInstanceType.SERVER)
            .forceTransitionTo(BleConnectionStateMachine.State.CONNECTED)
        gattServer.sendMessage(payload)
    }

    private fun connected(gattServer: GattServer, device: BluetoothDevice) {
        gattServer.bluetoothGattServerCallback.onConnectionStateChange(
            device, 0, BluetoothProfile.STATE_CONNECTED
        )
    }

    private fun disconnected(gattServer: GattServer, device: BluetoothDevice) {
        gattServer.bluetoothGattServerCallback.onConnectionStateChange(
            device, 0, BluetoothProfile.STATE_DISCONNECTED
        )
    }

    private fun start(gattServer: GattServer, device: BluetoothDevice) {
        write(gattServer, device, BleConstants.Holder.STATE_UUID, byteArrayOf(0x01))
    }

    private fun end(gattServer: GattServer, device: BluetoothDevice) {
        write(gattServer, device, BleConstants.Holder.STATE_UUID, byteArrayOf(0x02))
    }

    /** A whole message in one final chunk. */
    private fun message(gattServer: GattServer, device: BluetoothDevice, payload: ByteArray) {
        chunk(gattServer, device, byteArrayOf(0x00) + payload)
    }

    private fun chunk(gattServer: GattServer, device: BluetoothDevice, value: ByteArray) {
        write(gattServer, device, BleConstants.Holder.CLIENT_TO_SERVER_UUID, value)
    }

    private fun write(gattServer: GattServer, device: BluetoothDevice, uuid: UUID, value: ByteArray) {
        val characteristic = mockk<BluetoothGattCharacteristic>(relaxed = true)
        every { characteristic.uuid } returns uuid
        gattServer.bluetoothGattServerCallback.onCharacteristicWriteRequest(
            device, 1, characteristic, false, false, 0, value
        )
    }

    private class RecordingCallback : GattServerCallback() {
        var peerConnected = 0
        var peerDisconnected = 0
        var terminations = 0
        val messages = mutableListOf<ByteArray>()
        val errors = mutableListOf<String>()
        var onDisconnected: () -> Unit = {}

        override fun onPeerConnected() {
            peerConnected += 1
        }

        override fun onPeerDisconnected() {
            peerDisconnected += 1
            onDisconnected()
        }

        override fun onTransportSpecificSessionTermination() {
            terminations += 1
        }

        override fun onMessageReceived(data: ByteArray) {
            messages += data
        }

        override fun onError(error: Throwable) {
            errors += error.message.orEmpty()
        }
    }
}
