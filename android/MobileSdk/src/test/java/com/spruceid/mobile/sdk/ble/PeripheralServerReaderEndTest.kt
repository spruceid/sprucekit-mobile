package com.spruceid.mobile.sdk.ble

import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothManager
import android.content.Context
import io.mockk.every
import io.mockk.mockk
import io.mockk.unmockkAll
import io.mockk.verify
import org.junit.After
import org.junit.Before
import org.junit.Test
import java.util.UUID

/** Ending a reader in peripheral server mode stops advertising and closes its GATT server. */
class PeripheralServerReaderEndTest {

    private val context = mockk<Context>(relaxed = true)
    private val manager = mockk<BluetoothManager>(relaxed = true)
    private val advertiser = mockk<BlePeripheral>(relaxed = true)
    private val gattServer = mockk<GattServer>(relaxed = true)
    private val stateMachine
        get() = BleConnectionStateMachine.getInstance(BleConnectionStateMachineInstanceType.SERVER)

    @Before
    fun setUp() {
        mockAndroidLog()
        BleConnectionStateMachine.resetInstance(BleConnectionStateMachineInstanceType.SERVER)
        every { context.applicationContext } returns context
        every { manager.adapter } returns mockk<BluetoothAdapter>(relaxed = true)
    }

    @After
    fun tearDown() {
        BleConnectionStateMachine.resetInstance(BleConnectionStateMachineInstanceType.SERVER)
        unmockkAll()
    }

    @Test
    fun endingAConnectedReaderReleasesIt() = assertReleasedFrom(
        BleConnectionStateMachine.State.CONNECTING,
        BleConnectionStateMachine.State.CONNECTED,
    )

    @Test
    fun endingAReaderWithoutAHolderReleasesIt() =
        assertReleasedFrom(BleConnectionStateMachine.State.CONNECTING)

    @Test
    fun endingAReaderThatDidNotStartDoesNotThrow() {
        TransportBlePeripheralServerReader(null, "Reader", UUID.randomUUID()).stop()
    }

    /** The state machine goes through [states], then the reader ends as in [Transport.terminate]. */
    private fun assertReleasedFrom(vararg states: BleConnectionStateMachine.State) {
        val reader = TransportBlePeripheralServerReader(null, "Reader", UUID.randomUUID())
        reader.set("blePeripheral", advertiser)
        reader.set("gattServer", gattServer)
        stateMachine.start(manager, context)
        states.forEach { stateMachine.transitionTo(it) }
        stateMachine.transitionTo(BleConnectionStateMachine.State.DISCONNECTING)

        TransportBle().apply { transportBlePeripheralServerReader = reader }.terminate()

        verify(exactly = 1) { advertiser.stopAdvertise() }
        verify(exactly = 1) { gattServer.stop() }
    }

    private fun TransportBlePeripheralServerReader.set(field: String, value: Any) =
        javaClass.getDeclaredField(field).apply { isAccessible = true }.set(this, value)
}
