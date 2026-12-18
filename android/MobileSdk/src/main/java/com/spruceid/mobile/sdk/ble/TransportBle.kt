package com.spruceid.mobile.sdk.ble

import android.Manifest
import android.util.Log
import androidx.annotation.RequiresPermission
import com.spruceid.mobile.sdk.BLESessionStateDelegate
import java.util.*

/**
 * Selects the type of BLE transport option to use. 18013-5 section 8.3.3.1.1.
 */
class TransportBle {

    private val logger = BleLogger.getInstance("TransportBle")

    internal lateinit var transportBleCentralClient: TransportBleCentralClient
    internal lateinit var transportBlePeripheralServerHolder: TransportBlePeripheralServerHolder
    internal lateinit var transportBlePeripheralServerReader: TransportBlePeripheralServerReader

    /** Builds the Holder peripheral server's GATT server and advertiser. */
    internal var peripheralServerParts: PeripheralServerParts = PeripheralServerParts.Android

    // Held while a transport starts and while the transports are terminated, so that a terminate
    // during initialize releases what initialize started, and nothing starts after a terminate.
    private val lifecycleLock = Any()
    private var terminated = false

    /**
     * Initializes one of the transport modes (Central Client/Peripheral Server).
     */
    @RequiresPermission(Manifest.permission.BLUETOOTH_CONNECT)
    fun initialize(
        application: String,
        serviceUUID: UUID,
        deviceRetrievalOption: String,
        ident: ByteArray,
        updateRequestData: ((data: ByteArray) -> Boolean)? = null,
        callback: BLESessionStateDelegate?,
        encodedEDeviceKeyBytes: ByteArray,
        peripheralCentralListener: PeripheralCentralListener? = null,
    ) {
        synchronized(lifecycleLock) {
            if (terminated) {
                logger.w("Not starting a BLE transport that was already terminated")
                return
            }
            start(
                application,
                serviceUUID,
                deviceRetrievalOption,
                ident,
                updateRequestData,
                callback,
                encodedEDeviceKeyBytes,
                peripheralCentralListener,
            )
        }
    }

    @RequiresPermission(Manifest.permission.BLUETOOTH_CONNECT)
    private fun start(
        application: String,
        serviceUUID: UUID,
        deviceRetrievalOption: String,
        ident: ByteArray,
        updateRequestData: ((data: ByteArray) -> Boolean)?,
        callback: BLESessionStateDelegate?,
        encodedEDeviceKeyBytes: ByteArray,
        peripheralCentralListener: PeripheralCentralListener?,
    ) {

        /**
         * Transport Central Client Holder or Reader
         */
        if (deviceRetrievalOption == "Central") {
            logger.d("Selecting Transport Central Client $application")
            // Release any previous central-client instance before replacing the field —
            // once overwritten nothing else references it, so its still-registered scan
            // callback could never be stopped and would accumulate.
            if (this::transportBleCentralClient.isInitialized) {
                try {
                    transportBleCentralClient.hardReset()
                } catch (e: Exception) {
                    logger.e("Error resetting previous central client", e)
                }
            }
            if (application == "Holder" && updateRequestData != null) {
                // Holder as Central: receives request, sends response
                transportBleCentralClient = TransportBleCentralClient(
                    application,
                    serviceUUID,
                    updateRequestData,
                    callback,
                    null  // No requestData for Holder
                )
                transportBleCentralClient.connect(ident)
            } else if (application == "Reader") {
                // Reader as Central: sends request, receives response
                transportBleCentralClient = TransportBleCentralClient(
                    application,
                    serviceUUID,
                    null,  // No updateRequestData callback for Reader
                    callback,
                    encodedEDeviceKeyBytes  // The mDL request to send
                )
                transportBleCentralClient.connect(ident)
            }
        }

        /**
         * Transport Peripheral Server Holder
         */
        if (deviceRetrievalOption == "Peripheral" && application == "Holder") {
            logger.d("Selecting Peripheral Server Holder")

            transportBlePeripheralServerHolder = TransportBlePeripheralServerHolder(
                application, serviceUUID, updateRequestData, callback, peripheralCentralListener,
                peripheralServerParts,
            )
            transportBlePeripheralServerHolder.start()
        }

        /**
         * Transport Peripheral Server Reader
         */
        if (deviceRetrievalOption == "Peripheral" && application == "Reader") {
            logger.d("Selecting Peripheral Server Reader")

            transportBlePeripheralServerReader = TransportBlePeripheralServerReader(
                callback, application, serviceUUID
            )
            transportBlePeripheralServerReader.start(ident, encodedEDeviceKeyBytes)
        }
    }

    /**
     * For sending the mDL based on initialized transport option.
     */
    fun send(payload: ByteArray) {
        logger.logDataTransfer("Sending", payload.size)

        if (this::transportBleCentralClient.isInitialized) {
            transportBleCentralClient.send(payload)
        }

        if (this::transportBlePeripheralServerHolder.isInitialized) {
            transportBlePeripheralServerHolder.send(payload)
        }
    }

    /**
     * Holder in peripheral server mode: drop the current central and keep advertising.
     */
    fun dropCentral() {
        if (this::transportBlePeripheralServerHolder.isInitialized) {
            transportBlePeripheralServerHolder.dropCentral()
        }
    }

    /**
     * Terminates BLE transports based on what is initialized.
     */
    fun terminate() = synchronized(lifecycleLock) {
        logger.i("Terminating BLE transport")
        terminated = true

        try {
            if (this::transportBleCentralClient.isInitialized) {
                transportBleCentralClient.disconnect()
            }

            if (this::transportBlePeripheralServerHolder.isInitialized) {
                transportBlePeripheralServerHolder.stop()
            }

            if (this::transportBlePeripheralServerReader.isInitialized) {
                transportBlePeripheralServerReader.stop()
            }
        } catch (e: Exception) {
            logger.e("Error during transport termination", e)
        }
    }

    /**
     * Terminates and resets all connections to ensure a clean state.
     */
    fun hardReset() {
        logger.w("Performing hard reset of BLE transport")

        try {
            if (this::transportBleCentralClient.isInitialized) {
                transportBleCentralClient.hardReset()
            }

            if (this::transportBlePeripheralServerHolder.isInitialized) {
                transportBlePeripheralServerHolder.hardReset()
            }

            if (this::transportBlePeripheralServerReader.isInitialized) {
                transportBlePeripheralServerReader.hardReset()
            }
        } catch (e: Exception) {
            logger.e("Error during hard reset", e)
        }
    }
}