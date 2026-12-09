package com.spruceid.mobile.sdk

import android.bluetooth.BluetoothManager
import android.content.Context
import android.util.Log
import com.spruceid.mobile.sdk.ble.BleConnectionStateMachineInstanceType
import com.spruceid.mobile.sdk.ble.Transport
import com.spruceid.mobile.sdk.rs.MdlReaderResponseData
import com.spruceid.mobile.sdk.rs.MdlReaderResponseException
import com.spruceid.mobile.sdk.rs.MdlSessionManager
import com.spruceid.mobile.sdk.rs.MdocCertificateProfiles
import com.spruceid.mobile.sdk.rs.VerifiedDocument
import com.spruceid.mobile.sdk.rs.establishSession
import com.spruceid.mobile.sdk.rs.ReaderHandover
import java.util.UUID
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * @param requestedItems data elements to request, keyed by document type, then namespace, then
 *   element identifier. One `DocRequest` is built per document type, so a reader can ask for
 *   several credentials in one exchange. At least one document type is required: a request
 *   naming none is answered with nothing rather than an error.
 * @param certificateProfiles certificate validation rules per doctype. Null validates every
 *   doctype under the ISO/IEC 18013-5 mDL profile, which is the behaviour every caller had
 *   before this was configurable. Supplying a map also means a doctype absent from it is
 *   refused rather than validated under a guess, so it must cover every doctype in
 *   [requestedItems].
 */
class IsoMdlReader(
    val callback: BLESessionStateDelegate,
    handover: ReaderHandover,
    requestedItems: Map<String, Map<String, Map<String, Boolean>>>,
    trustAnchorRegistry: List<String>?,
    platformBluetooth: BluetoothManager,
    context: Context,
    private val certificateProfiles: Map<String, MdocCertificateProfiles>? = null
) {
    private lateinit var session: MdlSessionManager
    private lateinit var bleManager: Transport

    constructor(
        callback: BLESessionStateDelegate,
        uri: String,
        requestedItems: Map<String, Map<String, Map<String, Boolean>>>,
        trustAnchorRegistry: List<String>?,
        platformBluetooth: BluetoothManager,
        context: Context,
        certificateProfiles: Map<String, MdocCertificateProfiles>? = null,
    ) : this(
        callback,
        ReaderHandover.newQr(uri),
        requestedItems,
        trustAnchorRegistry,
        platformBluetooth,
        context,
        certificateProfiles,
    )

    init {
        try {
            val sessionData =
                establishSession(handover, requestedItems, trustAnchorRegistry)

            session = sessionData.state
            try {
                val peripheralDetails = session.blePeripheralServerDetails()
                val centralDetails = session.bleCentralClientDetails()

                when {
                    centralDetails.isNotEmpty() -> {
                        Log.d("IsoMdlReader", "HOLDER AS CENTRAL AND READER AS PERIPHERAL")
                        // Primary: Prefer mdoc Central Client mode per ISO 18013-5 Section 8.3.3.1.1.4
                        // "If the mdoc indicates during device engagement that it supports both modes,
                        // the mdoc reader should select the mdoc central client mode."
                        // Holder connects as Central → Reader advertises as Peripheral
                        // Create Transport with SERVER instance for Reader's Peripheral mode
                        bleManager = Transport(platformBluetooth, context, stateMachineType = BleConnectionStateMachineInstanceType.SERVER)
                        bleManager.initialize(
                            "Reader",
                            UUID.fromString(centralDetails.first().serviceUuid),
                            "BLE",
                            "Peripheral",
                            sessionData.bleIdent,
                            null,
                            callback,
                            sessionData.request
                        )
                    }
                    peripheralDetails.isNotEmpty() -> {
                        Log.d("IsoMdlReader", "HOLDER AS PERIPHERAL AND READER AS CENTRAL")
                        // Fallback: Holder as Peripheral Server
                        // Reader connects as Central → Holder advertises as Peripheral
                        // Create Transport with CLIENT instance for Reader's Central mode
                        bleManager = Transport(platformBluetooth, context, stateMachineType = BleConnectionStateMachineInstanceType.CLIENT)
                        bleManager.initialize(
                            "Reader",
                            UUID.fromString(peripheralDetails.first().serviceUuid),
                            "BLE",
                            "Central",
                            sessionData.bleIdent,
                            ::updateResponseData,
                            callback,
                            sessionData.request
                        )
                    }

                    else -> throw IllegalStateException("No BLE transport options in Device Engagement")
                }
            } catch (e: SecurityException) {
                Log.e("IsoMdlReader", "SecurityException during BLE initialization: ${e.message}", e)
                callback.update(mapOf("error" to "Bluetooth permission denied: ${e.message}"))
            }

        } catch (e: Exception) {
            Log.e("IsoMdlReader.constructor", "Error during initialization: ${e.message}", e)
            callback.update(mapOf("error" to (e.message ?: "Unknown initialization error")))
        }
    }

    /**
     * Verifies the holder's response and returns the documents that passed.
     *
     * Blocking: verification can fetch certificate revocation lists over the network, for up
     * to several seconds per CRL URL. Never call this on the main thread or from a
     * [BLESessionStateDelegate] callback, which runs on the BLE thread. Use [verifyResponse].
     */
    fun handleResponse(response: ByteArray): List<VerifiedDocument> {
        try {
            val responseData =
                com.spruceid.mobile.sdk.rs.handleResponse(session, response, certificateProfiles)
            return responseData.documents
        } catch (e: MdlReaderResponseException) {
            throw e
        }
    }

    /**
     * Verifies the holder's response.
     *
     * Blocking: verification can fetch certificate revocation lists over the network, for up
     * to several seconds per CRL URL. Never call this on the main thread or from a
     * [BLESessionStateDelegate] callback, which runs on the BLE thread. Use [verifyResponse].
     */
    fun handleMdlReaderResponseData(response: ByteArray): MdlReaderResponseData {
        try {
            val data =
                com.spruceid.mobile.sdk.rs.handleResponse(session, response, certificateProfiles)
            // Diagnostic: surface what handleResponse produced so a capture can
            // tell "empty/failed parse" from "parsed but unverified". `errors`
            // is the JSON-encoded per-category error map from isomdl. `warnings`
            // lists checks that could not be completed (for example an
            // unreachable CRL) on documents that otherwise verified.
            Log.d(
                "IsoMdlReader",
                "handleResponse: verified=${data.documents.map { it.docType }}, " +
                    "failed=${data.failedDocTypes}, " +
                    "warnings=${data.warnings}, " +
                    "errors=${data.errors}"
            )
            return data
        } catch (e: MdlReaderResponseException) {
            Log.e("IsoMdlReader", "handleResponse failed", e)
            throw e
        }
    }

    /**
     * Verifies the holder's response on [Dispatchers.IO], as [handleMdlReaderResponseData] does,
     * without blocking the caller. Safe to start from a [BLESessionStateDelegate] callback:
     * launch it in a coroutine there, and the BLE thread is released at once.
     *
     * @throws MdlReaderResponseException if the response cannot be processed at all. A
     *   response whose documents fail verification is not an exception: those failures are in
     *   the returned [MdlReaderResponseData].
     */
    suspend fun verifyResponse(response: ByteArray): MdlReaderResponseData =
        withContext(Dispatchers.IO) { handleMdlReaderResponseData(response) }

    private fun updateResponseData(data: ByteArray): Boolean {
        // Handle mDL response when Reader is Central (Client)
        val response = handleMdlReaderResponseData(data)
        callback.update(mapOf("mdl" to response))
        return true
    }
}
