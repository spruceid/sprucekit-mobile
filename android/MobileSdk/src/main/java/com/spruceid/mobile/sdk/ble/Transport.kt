package com.spruceid.mobile.sdk.ble

import android.Manifest
import android.bluetooth.BluetoothManager
import android.content.Context
import androidx.annotation.RequiresPermission
import com.spruceid.mobile.sdk.BLESessionStateDelegate
import java.util.*

/**
 * BLE Transport Layer Implementation for ISO 18013-5 mDL (Mobile Driver's License)
 *
 * This class implements the BLE transport protocol as specified in ISO 18013-5:
 * - Section 6.3.2.5 Table 2: Transport Protocol Selection
 * - Section 8.3.3: BLE Data Retrieval Protocol
 * - Section 8.3.3.1.1: BLE Transport Layer
 *
 * Responsibilities:
 * - Manages BLE connection state machine (IDLE → SCANNING → CONNECTING → CONNECTED → DISCONNECTED)
 * - Coordinates between GATT Client/Server roles for Reader/Holder interactions
 * - Handles transport-specific session management and termination
 * - Provides unified interface for BLE operations regardless of device role
 *
 * @see ISO 18013-5 Section 8.3.3.1.1.4 for detailed BLE protocol specification
 */
class Transport(
    val bluetoothManager: BluetoothManager,
    val context: Context,
    private val config: BleConfiguration = BleConfiguration(),
    private val stateMachineType: BleConnectionStateMachineInstanceType = BleConnectionStateMachineInstanceType.CLIENT
) {

    private val logger = BleLogger.getInstance("Transport")
    private val retryManager = BleRetryManager(config, logger)
    private val threadPool = BleThreadPool.getInstance(config)
    val stateMachine = BleConnectionStateMachine.getInstance(stateMachineType)

    internal val transportBLE: TransportBle = TransportBle()

    private var callback: BLESessionStateDelegate? = null

    // Guards [terminated] and [generation], so that initialize and terminate see each other.
    private val lifecycleLock = Any()
    private var terminated = false

    /** The state machine generation this transport started, or null before [initialize]. */
    private var generation: Long? = null

    /**
     * Initialize BLE Transport according to ISO 18013-5 Section 8.3.3.1.1
     *
     * Implements transport layer initialization for mDL data retrieval:
     * - Section 8.3.3.1.1.4: BLE transport method selection based on device role
     * - Section 8.3.3.1.1.3: Device engagement and ident value validation
     * - Table 11/12: Reader/Holder role-specific BLE configurations
     *
     * @param application "Reader" or "Holder" - defines device role per ISO 18013-5
     * @param serviceUUID BLE GATT service UUID for mDL communication
     * @param deviceRetrieval "BLE" - transport method selection (future: NFC, WiFi Aware)
     * @param deviceRetrievalOption "Central" or "Peripheral" - BLE role per Table 11/12
     * @param ident Identifier value for reader validation (Section 8.3.3.1.1.3)
     * @param updateRequestData Callback for processing incoming data requests
     * @param callback Delegate for BLE session state updates
     * @param encodedEDeviceKeyBytes Encoded device key for reader authentication
     * @param peripheralCentralListener Holder in peripheral server mode: decides whether a central
     *   that goes away before a session is established is dropped (see [PreSessionGuard])
     */
    @RequiresPermission(Manifest.permission.BLUETOOTH_CONNECT)
    fun initialize(
        application: String,
        serviceUUID: UUID,
        deviceRetrieval: String,
        deviceRetrievalOption: String,
        ident: ByteArray,
        updateRequestData: ((data: ByteArray) -> Boolean)? = null,
        callback: BLESessionStateDelegate?,
        encodedEDeviceKeyBytes: ByteArray = ByteArray(0),
        peripheralCentralListener: PeripheralCentralListener? = null,
    ) {
        logger.i("Initializing transport: $deviceRetrieval/$deviceRetrievalOption")
        this.callback = callback

        /**
         * ISO 18013-5 Section 6.3.2.5 Table 2: Transport Protocol Selection
         *
         * Supported Device Retrieval Methods:
         * - BLE: Bluetooth Low Energy (implemented - Section 8.3.3)
         * - NFC: Near Field Communication (future implementation)
         * - Wi-Fi Aware: Wi-Fi Neighbor Awareness Networking (future implementation)
         *
         * Current implementation focuses on BLE as primary transport method
         * for mDL Reader-Holder communication as specified in Section 8.3.3.1.1
         */
        if (deviceRetrieval == "BLE") {
            logger.d("Selecting BLE Retrieval per ISO 18013-5 Section 8.3.3")

            synchronized(lifecycleLock) {
                if (terminated) {
                    logger.w("Not initializing a transport that was already terminated")
                    return
                }
                generation = stateMachine.startGeneration(bluetoothManager, context)
            }
            // Use thread pool for initialization with retry manager
            threadPool.launchIO {
                val result = retryManager.executeWithRetryAndTimeout(
                    "BLE transport initialization",
                    config.connectionTimeoutMs
                ) {
                    transportBLE.initialize(
                        application,
                        serviceUUID,
                        deviceRetrievalOption,
                        ident,
                        updateRequestData,
                        callback,
                        encodedEDeviceKeyBytes,
                        peripheralCentralListener
                    )
                }

                result.fold(
                    onSuccess = {
                        logger.i("BLE transport initialized successfully")
                    },
                    onFailure = { e ->
                        logger.e("Failed to initialize BLE transport after retries", e)
                        callback?.update(mapOf("error" to (e.message ?: "Unknown error")))
                    }
                )
            }
        }

        /**
         * Server Retrieval
         *
         * WebAPI
         * OIDC
         */
    }

    /**
     * Send mDL data via BLE transport - ISO 18013-5 Section 8.3.3.1.1.6
     *
     * Transmits the mobile driving license data to the reader device using
     * the established BLE connection. Data is sent according to the protocol
     * specified in Section 8.3.3.1.1.6 for BLE data transmission.
     *
     * @param payload mDL response data encoded as per ISO 18013-5
     */
    fun send(payload: ByteArray) {
        // Check state before sending
        if (!stateMachine.isInState(BleConnectionStateMachine.State.CONNECTED)) {
            val message = "Cannot send data - not connected (state: ${stateMachine.getState()})"
            logger.w(message)
            callback?.update(BleSessionUpdates.error(message))
            return
        }

        logger.logDataTransfer("Sending", payload.size)
        transportBLE.send(payload)
    }

    /**
     * Holder in peripheral server mode: drop the current central and keep advertising, for a
     * central that failed before a session was established (see [PreSessionGuard]).
     */
    fun dropCentral() {
        if (synchronized(lifecycleLock) { terminated }) return
        logger.i("Dropping the current central")
        transportBLE.dropCentral()
    }

    /**
     * Terminate BLE Transport Session - ISO 18013-5 Section 8.3.3.1.1.7
     *
     * Performs orderly session termination as specified in Section 8.3.3.1.1.7:
     * - Sends transport-specific session termination message
     * - Properly disconnects BLE GATT connections
     * - Transitions state machine to DISCONNECTED state
     *
     * Releases the transport in every state: while advertising or scanning, after a central was
     * dropped, after an error, and while [initialize] is still running (the transport is then
     * released as soon as it started). Only the first call does anything.
     *
     * The state machine is shared by every transport of the same type. It is changed, and the
     * adapter name restored, only if no other transport started on it since this one.
     */
    fun terminate() {
        val started = synchronized(lifecycleLock) {
            if (terminated) {
                logger.d("Transport already terminated")
                return
            }
            terminated = true
            generation
        }
        logger.i("Terminating transport")

        // Also restores the adapter name, from any state.
        started?.let { stateMachine.transitionToIf(it, BleConnectionStateMachine.State.DISCONNECTING) }
        transportBLE.terminate()
        started?.let {
            if (!stateMachine.transitionToIf(it, BleConnectionStateMachine.State.DISCONNECTED)) {
                stateMachine.forceTransitionToIf(it, BleConnectionStateMachine.State.DISCONNECTED)
            }
        }
    }
}
