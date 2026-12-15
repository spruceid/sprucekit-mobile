package com.spruceid.mobile.sdk.ble

import android.Manifest
import android.bluetooth.BluetoothAdapter
import android.bluetooth.le.AdvertiseSettings
import android.content.Context
import android.util.Log
import androidx.annotation.RequiresPermission
import com.spruceid.mobile.sdk.BLESessionStateDelegate
import java.util.*

/**
 * Lets the presentation decide what happens to a central before a session is established, in
 * peripheral server mode. See [PreSessionGuard].
 */
interface PeripheralCentralListener {
    /** A central wrote State `0x01` (or opened L2CAP), and the holder now talks to it. */
    fun onCentralStarted()

    /**
     * The current central disconnected or wrote State `0x02` ([reason] says which). Return true
     * to keep advertising for another central, false to end the transport.
     */
    fun onCentralLost(reason: String): Boolean
}

/** Builds the GATT server and the advertiser of a [TransportBlePeripheralServerHolder]. */
internal interface PeripheralServerParts {
    fun gattServer(callback: GattServerCallback, serviceUUID: UUID): GattServer
    fun advertiser(callback: BlePeripheralCallback, serviceUUID: UUID): BlePeripheral

    object Android : PeripheralServerParts {
        override fun gattServer(callback: GattServerCallback, serviceUUID: UUID) =
            GattServer(callback, serviceUUID, false)

        override fun advertiser(callback: BlePeripheralCallback, serviceUUID: UUID) =
            BlePeripheral(callback, serviceUUID)
    }
}

/**
 * The responsibility of this class is to advertise data and be available for connection. AKA Holder.
 * 18013-5 section 8.3.3.1.1.4 Table 12.
 */
class TransportBlePeripheralServerHolder internal constructor(
    private var application: String,
    private var serviceUUID: UUID,
    private var updateRequestData: ((data: ByteArray) -> Boolean)?,
    private var callback: BLESessionStateDelegate?,
    private val centralListener: PeripheralCentralListener?,
    private val parts: PeripheralServerParts,
) {
    constructor(
        application: String,
        serviceUUID: UUID,
        updateRequestData: ((data: ByteArray) -> Boolean)?,
        callback: BLESessionStateDelegate? = null,
        centralListener: PeripheralCentralListener? = null,
    ) : this(application, serviceUUID, updateRequestData, callback, centralListener, PeripheralServerParts.Android)

    private val stateMachine = BleConnectionStateMachine.getInstance(BleConnectionStateMachineInstanceType.SERVER)
    // Lazy initialization to avoid accessing state machine before it's started
    private val bluetoothAdapter: BluetoothAdapter by lazy {
        stateMachine.getBluetoothManager().adapter
    }
    private var logger = BleLogger.getInstance("TransportBlePeripheralServerHolder")

    // Forwards session lifecycle to the host delegate (see BleSessionEmitter).
    private val emitter = BleSessionEmitter(callback)

    private lateinit var blePeripheral: BlePeripheral
    private lateinit var gattServer: GattServer

    // Set once the server stops serving; checked under [lifecycleLock] before advertising again.
    private val lifecycleLock = Any()
    private var stopped = false

    /**
     * Sets up peripheral with GATT server mode.
     */
    @RequiresPermission(Manifest.permission.BLUETOOTH_CONNECT)
    fun start() {
        // Transition to connecting state
        if (!stateMachine.transitionTo(BleConnectionStateMachine.State.CONNECTING)) {
            logger.w(
                "Failed to transition to CONNECTING state"
            )
        }

        /**
         * BLE Peripheral callback.
         */
        val blePeripheralCallback: BlePeripheralCallback = object : BlePeripheralCallback() {
            override fun onStartSuccess(settingsInEffect: AdvertiseSettings) {
                logger.d("blePeripheralCallback.onStartSuccess")
            }

            override fun onStartFailure(errorCode: Int) {
                val reason = "Advertise failed (code=$errorCode)"
                logger.e(reason)
                stateMachine.transitionTo(
                    BleConnectionStateMachine.State.ERROR,
                    reason,
                )
                emitter.error(reason)
            }

            override fun onError(error: Throwable) {
                logger.e("Peripheral error: ${error.message}")
                stateMachine.transitionTo(
                    BleConnectionStateMachine.State.ERROR,
                    error.message,
                )
                emitter.error(error.message)
            }

            override fun onState(state: String) {
                logger.d(state)
            }
        }

        /**
         * GATT server callback.
         */
        val gattServerCallback: GattServerCallback = object : GattServerCallback() {
            override fun onPeerConnected() {
                logger.d(
                    "Peer Connected"
                )
                // Transition to connected state
                if (!stateMachine.transitionTo(BleConnectionStateMachine.State.CONNECTED)) {
                    logger.w(
                        "Failed to transition to CONNECTED state"
                    )
                }
                emitter.connected()
                centralListener?.onCentralStarted()
            }

            override fun onPeerDisconnected() {
                logger.d(
                    "Peer Disconnected"
                )
                if (keepAdvertisingAfter("disconnected before a session was established")) {
                    gattServer.clearAfterPeerDisconnected()
                    return
                }
                // Transition to disconnected state
                stateMachine.transitionTo(BleConnectionStateMachine.State.DISCONNECTED)
                stopServing()
                emitter.disconnected()
            }

            override fun onMessageSendProgress(progress: Int, max: Int) {
                logger.d(
                    "progress:$progress max:$max"
                )

                blePeripheral.stopAdvertise()
                emitter.sendProgress(progress, max)
            }

            override fun onTransportSpecificSessionTermination() {
                if (keepAdvertisingAfter("ended before a session was established")) {
                    gattServer.dropCurrentCentral()
                    return
                }
                // Transition to disconnected state on termination
                stateMachine.transitionTo(BleConnectionStateMachine.State.DISCONNECTED)
                stopServing()
                emitter.disconnected()
            }

            override fun onMessageReceived(data: ByteArray) {
                logger.d("Received request data: ${data.size} bytes")
                // Forward the request data to IsoMdlPresentation
                updateRequestData?.invoke(data)
            }

            override fun onLog(message: String) {
                logger.d(message)
            }

            override fun onState(state: String) {
                logger.d(state)
            }
        }

        /**
         * Setting up device name for easier identification after connection - too large to be in
         * advertisement data.
         */
        try {
            if (bluetoothAdapter.name != null) {
                bluetoothAdapter.name = "mDL $application Device"
            }
        } catch (error: SecurityException) {
            logger.e(error.toString())
        }

        gattServer = parts.gattServer(gattServerCallback, serviceUUID)

        blePeripheral = parts.advertiser(blePeripheralCallback, serviceUUID)
        try {
            blePeripheral.advertise()
            gattServer.start(null)
        } catch (error: Exception) {
            logger.e(error.toString())
            stateMachine.transitionTo(BleConnectionStateMachine.State.ERROR, error.message)
            throw error
        }
    }

    /**
     * Ask [centralListener] whether to keep advertising after the current central went away.
     * If so, the server waits for another central.
     */
    private fun keepAdvertisingAfter(reason: String): Boolean {
        if (centralListener?.onCentralLost(reason) != true) return false
        prepareForNextCentral()
        return true
    }

    /**
     * Drop the current central and keep advertising, so that another central can connect. For a
     * central that failed before a session was established.
     */
    fun dropCentral() {
        gattServer.dropCurrentCentral()
        prepareForNextCentral()
    }

    private fun prepareForNextCentral() {
        synchronized(lifecycleLock) {
            // The session may have ended while the central was dropped.
            if (stopped) return
            // CONNECTED or DISCONNECTED -> CONNECTING, so that the next central can become CONNECTED.
            if (!stateMachine.isInState(BleConnectionStateMachine.State.CONNECTING)) {
                if (stateMachine.isInState(BleConnectionStateMachine.State.CONNECTED)) {
                    stateMachine.transitionTo(BleConnectionStateMachine.State.DISCONNECTED)
                }
                stateMachine.transitionTo(BleConnectionStateMachine.State.CONNECTING)
            }
            // Some controllers stop connectable advertising once a central connects.
            blePeripheral.stopAdvertise()
            blePeripheral.advertise()
        }
    }

    /**
     * For sending the mDL.
     */
    fun send(payload: ByteArray) {
        gattServer.sendMessage(payload)
    }

    /**
     * Signal the end to the current central, stop advertising and close the GATT server, whatever
     * the state, also if [start] did not complete. The caller ([Transport.terminate]) updates the
     * state machine.
     */
    fun stop() {
        try {
            if (this::gattServer.isInitialized) gattServer.sendTransportSpecificTermination()
        } finally {
            stopServing()
        }
        logger.i("Resources cleaned up successfully")
    }

    /**
     * Stop advertising and close the GATT server, each even if the other fails. No central can
     * connect afterwards.
     */
    private fun stopServing() {
        synchronized(lifecycleLock) { stopped = true }
        try {
            if (this::blePeripheral.isInitialized) blePeripheral.stopAdvertise()
        } finally {
            if (this::gattServer.isInitialized) gattServer.stop()
        }
    }

    /**
     * Terminates and resets all connections to ensure a clean state.
     */
    fun hardReset() {
        blePeripheral.stopAdvertise()
        gattServer.stop()
        gattServer.reset()

        // Force reset to idle state
        stateMachine.reset()
    }
}
