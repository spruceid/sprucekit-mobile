package com.spruceid.mobile.sdk.ble

import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothManager
import android.content.Context
import com.spruceid.mobile.sdk.BLESessionStateDelegate
import io.mockk.clearMocks
import io.mockk.every
import io.mockk.mockk
import io.mockk.unmockkAll
import io.mockk.verify
import io.mockk.verifyOrder
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import java.util.UUID
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread

/**
 * Ending a holder presentation in peripheral server mode releases the peripheral transport from
 * every state: advertising stops, the GATT server closes, and the state machine
 * leaves CONNECTING. The session ends through [PreSessionController], as in `IsoMdlPresentation`,
 * against a [Transport] whose GATT server and advertiser are mocks.
 */
class PeripheralServerEndTest {

    private val context = mockk<Context>(relaxed = true)
    private val adapter = mockk<BluetoothAdapter>(relaxed = true)
    private val manager = mockk<BluetoothManager>(relaxed = true)
    private val stateMachine
        get() = BleConnectionStateMachine.getInstance(BleConnectionStateMachineInstanceType.SERVER)

    @Before
    fun setUp() {
        mockAndroidLog()
        BleConnectionStateMachine.resetInstance(BleConnectionStateMachineInstanceType.SERVER)
        every { context.applicationContext } returns context
        every { manager.adapter } returns adapter
        every { adapter.name } returns ADAPTER_NAME
    }

    @After
    fun tearDown() {
        BleConnectionStateMachine.resetInstance(BleConnectionStateMachineInstanceType.SERVER)
        unmockkAll()
    }

    /** A central is dropped, nothing else connects, and the engagement timeout ends the session. */
    @Test
    fun timeoutAfterADropReleasesThePeripheralServer() {
        val session = startedSession()
        session.centralStarts()
        session.centralDisconnects()
        session.clearRecordedCalls()

        session.scheduler.advanceBy(PreSessionGuard.ENGAGEMENT_TIMEOUT_MS)

        assertEquals(1, session.ended.size)
        session.assertReleased()
    }

    /** A central is dropped, then the user cancels. */
    @Test
    fun cancelAfterADropReleasesThePeripheralServer() {
        val session = startedSession()
        session.centralStarts()
        session.centralDisconnects()
        session.clearRecordedCalls()

        session.cancel()

        session.assertReleased()
    }

    /** The third failed attempt is a disconnect, which ends the session. */
    @Test
    fun thirdFailureAsADisconnectReleasesThePeripheralServer() {
        val session = startedSession()
        repeat(2) {
            session.centralStarts()
            session.centralDisconnects()
        }
        session.centralStarts()
        session.clearRecordedCalls()

        session.centralDisconnects()

        assertEquals(1, session.ended.size)
        assertTrue(session.ended.single().message!!.contains("3 failed attempts"))
        session.assertReleased()
    }

    /** The user cancels before any central connected. */
    @Test
    fun cancelWithoutACentralReleasesThePeripheralServer() {
        val session = startedSession()
        session.clearRecordedCalls()

        session.cancel()

        session.assertReleased()
    }

    /** Ending the session twice releases once; a late drop does not advertise again. */
    @Test
    fun endingTwiceReleasesOnce() {
        val session = startedSession()
        session.centralStarts()
        session.cancel()
        session.clearRecordedCalls()

        session.cancel()
        session.transport.dropCentral()

        verify(exactly = 0) { session.advertiser.advertise() }
        verify(exactly = 0) { session.advertiser.stopAdvertise() }
        verify(exactly = 0) { session.gattServer.stop() }
    }

    /** Signaling the end to the central fails: advertising and the GATT server still stop. */
    @Test
    fun endingReleasesThePeripheralServerWhenSignalingFails() {
        val session = startedSession()
        session.centralStarts()
        every { session.gattServer.sendTransportSpecificTermination() } throws IllegalStateException("no link")
        session.clearRecordedCalls()

        session.cancel()

        session.assertReleased()
    }

    /** The session ends while the transport is still starting: it is released once it started. */
    @Test
    fun endingWhileStartingReleasesThePeripheralServer() {
        val starting = CountDownLatch(1)
        val proceed = CountDownLatch(1)
        val session = Session(onGattServer = {
            starting.countDown()
            proceed.await(5, TimeUnit.SECONDS)
        })
        session.initialize()
        assertTrue(starting.await(5, TimeUnit.SECONDS))

        val ending = thread { session.cancel() }
        proceed.countDown()
        ending.join(5_000)

        verifyOrder {
            session.advertiser.advertise()
            session.advertiser.stopAdvertise()
        }
        verify { session.gattServer.stop() }
    }

    /** The session ends before its transport was initialized: nothing starts afterwards. */
    @Test
    fun endingBeforeInitializeStartsNothing() {
        val session = Session()
        session.cancel()

        session.initialize()
        Thread.sleep(500)

        verify(exactly = 0) { session.advertiser.advertise() }
        verify(exactly = 0) { session.gattServer.start(any()) }
    }

    /**
     * The state machine is shared by every presentation. Ending an old presentation after a new
     * one started releases the old one's transport only.
     */
    @Test
    fun endingAnOldSessionLeavesTheNewOneAlone() {
        val old = startedSession()
        val new = startedSession()
        new.centralStarts()
        old.clearRecordedCalls()
        new.clearRecordedCalls()

        old.cancel()

        verify { old.advertiser.stopAdvertise() }
        verify { old.gattServer.stop() }
        verify(exactly = 0) { new.advertiser.stopAdvertise() }
        verify(exactly = 0) { new.gattServer.stop() }
        verify(exactly = 0) { adapter.setName(any()) }
        assertEquals(BleConnectionStateMachine.State.CONNECTED, stateMachine.getState())
    }

    /** The Bluetooth name belongs to the user, and the reader finds the holder by service UUID. */
    @Test
    fun aSessionDoesNotRenameTheDevice() {
        val session = startedSession()
        session.centralStarts()
        session.cancel()

        verify(exactly = 0) { adapter.setName(any()) }
    }

    private fun startedSession(): Session {
        val session = Session()
        session.initialize()
        verify(timeout = 5_000) { session.gattServer.start(null) }
        return session
    }

    private inner class Session(private val onGattServer: () -> Unit = {}) {
        val scheduler = FakeScheduler()
        val gattServer = mockk<GattServer>(relaxed = true)
        val advertiser = mockk<BlePeripheral>(relaxed = true)
        val ended = mutableListOf<Exception>()
        private lateinit var gattCallback: GattServerCallback

        val transport = Transport(
            manager,
            context,
            stateMachineType = BleConnectionStateMachineInstanceType.SERVER,
        )

        /** Ends the session as `IsoMdlPresentation.endSession` does. */
        private val controller = PreSessionController(
            transport = { transport.dropCentral() },
            events = object : PreSessionController.Events {
                override fun update(state: Map<String, Any>) {}

                override fun end(error: Exception) {
                    ended += error
                    transport.terminate()
                }
            },
            scheduler = scheduler,
        )

        init {
            transport.transportBLE.peripheralServerParts = object : PeripheralServerParts {
                override fun gattServer(callback: GattServerCallback, serviceUUID: UUID): GattServer {
                    gattCallback = callback
                    onGattServer()
                    return gattServer
                }

                override fun advertiser(callback: BlePeripheralCallback, serviceUUID: UUID) = advertiser
            }
        }

        fun initialize() {
            transport.initialize(
                application = "Holder",
                serviceUUID = UUID.randomUUID(),
                deviceRetrieval = "BLE",
                deviceRetrievalOption = "Peripheral",
                ident = byteArrayOf(),
                updateRequestData = { true },
                callback = object : BLESessionStateDelegate() {
                    override fun update(state: Map<String, Any>) {}

                    override fun error(error: Exception) {}
                },
                peripheralCentralListener = controller,
            )
        }

        /** A central writes State 0x01. */
        fun centralStarts() {
            gattCallback.onPeerConnected()
        }

        /** The current central disconnects; `GattServer` moves to DISCONNECTED first. */
        fun centralDisconnects() {
            stateMachine.transitionTo(BleConnectionStateMachine.State.DISCONNECTED)
            gattCallback.onPeerDisconnected()
        }

        /** The user cancels, as `IsoMdlPresentation.terminate` does. */
        fun cancel() {
            controller.stop()
            transport.terminate()
        }

        fun clearRecordedCalls() {
            clearMocks(gattServer, advertiser, adapter, answers = false)
        }

        fun assertReleased() {
            verify { advertiser.stopAdvertise() }
            verify(exactly = 0) { advertiser.advertise() }
            verify { gattServer.stop() }
            assertEquals(BleConnectionStateMachine.State.DISCONNECTED, stateMachine.getState())
        }
    }

    private companion object {
        const val ADAPTER_NAME = "Test phone"
    }
}
