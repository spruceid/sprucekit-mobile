package com.spruceid.mobile.sdk

import com.spruceid.mobile.sdk.rs.ItemsRequest
import com.spruceid.mobile.sdk.rs.ReaderAuthentication
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * Turns the NFC hooks and the raw [BLESessionStateDelegate] updates of one holder into a
 * [MdocPresentationState].
 *
 * [CredentialsViewModel] feeds the BLE updates itself. An app with its own
 * [com.spruceid.mobile.sdk.nfc.BaseNfcPresentationService] calls [tapStarted], [tapEnded] and
 * [carrierNegotiated] from the hooks of that service.
 *
 * Each call applies only in the states where it makes sense, so a late or repeated event does not
 * move the state back. After a final state, only a new start or [reset] changes it.
 *
 * Safe to call from every thread.
 */
class MdocPresentationTracker {
    private val lock = Any()
    private val _state = MutableStateFlow<MdocPresentationState>(MdocPresentationState.Uninitialized)
    val state: StateFlow<MdocPresentationState> = _state.asStateFlow()

    // The QR code to show again after a stray central was dropped.
    private var qrPayload: String? = null

    /** A QR presentation starts. */
    fun startQr() = start(MdocPresentationState.Initializing)

    /** An NFC presentation starts and the phone answers reader taps. */
    fun startNfc() = start(MdocPresentationState.WaitingForTap())

    /** The presentation was canceled. */
    fun reset() = start(MdocPresentationState.Uninitialized)

    /** A reader sent its first NFC command. */
    fun tapStarted() = move { current ->
        MdocPresentationState.Exchanging.takeIf { current is MdocPresentationState.WaitingForTap }
    }

    /** The phone left the reader. Without a complete handover, the user must tap again. */
    fun tapEnded() = move { current ->
        MdocPresentationState.WaitingForTap(tapLost = true)
            .takeIf { current == MdocPresentationState.Exchanging }
    }

    /** The NFC handover is complete. */
    fun carrierNegotiated() = move { current ->
        MdocPresentationState.ConnectingViaNfc.takeIf {
            current == MdocPresentationState.Uninitialized || current.isBeforeCarrier()
        }
    }

    /** The user turned NFC off. */
    fun nfcTurnedOff() = move { current ->
        MdocPresentationState.NfcUnavailable.takeIf { current.isBeforeCarrier() }
    }

    /** The user approved the request and the response is queued. */
    fun responseSubmitted() = move { current ->
        MdocPresentationState.SendingResponse(0.0)
            .takeIf { current is MdocPresentationState.ReceivedRequest }
    }

    /** The presentation cannot continue. */
    fun failed(message: String?) = move { current ->
        MdocPresentationState.Error(message ?: "Unknown error")
            .takeIf { current != MdocPresentationState.Uninitialized }
    }

    /** An update from [BLESessionStateDelegate.update]. Unknown keys have no effect. */
    fun update(update: Map<String, Any>) {
        when {
            "engagingQRCode" in update -> move { current ->
                val payload = update["engagingQRCode"] as String
                qrPayload = payload
                MdocPresentationState.Connecting(payload)
                    .takeIf { current == MdocPresentationState.Initializing }
            }

            "connected" in update -> move { current ->
                MdocPresentationState.Connected.takeIf { current.isBeforeConnection() }
            }

            "centralDropped" in update -> move { current ->
                qrPayload?.let { MdocPresentationState.Connecting(it) }
                    .takeIf { current == MdocPresentationState.Connected }
            }

            "selectNamespaces" in update -> move { current ->
                @Suppress("UNCHECKED_CAST")
                MdocPresentationState.ReceivedRequest(
                    update["selectNamespaces"] as List<ItemsRequest>,
                    update["readerAuthentication"] as? ReaderAuthentication,
                ).takeIf { current.isBeforeConnection() || current == MdocPresentationState.Connected }
            }

            "uploadProgress" in update -> move { current ->
                val progress = progressOf(update["uploadProgress"])
                MdocPresentationState.SendingResponse(progress).takeIf {
                    current is MdocPresentationState.SendingResponse && progress > current.progress
                }
            }

            "success" in update -> move { current ->
                MdocPresentationState.SentResponse
                    .takeIf { current is MdocPresentationState.SendingResponse }
            }

            "timeout" in update -> move { current ->
                MdocPresentationState.Timeout.takeIf { current != MdocPresentationState.Uninitialized }
            }

            "disconnected" in update -> move { current ->
                when {
                    current == MdocPresentationState.Uninitialized -> null
                    current.isBeforeConnection() -> MdocPresentationState.Error(CONNECTION_FAILED)
                    else -> MdocPresentationState.ReaderDisconnected
                }
            }

            "error" in update -> failed((update["error"] as? Throwable)?.message ?: update["error"].toString())
        }
    }

    private fun start(state: MdocPresentationState) = synchronized(lock) {
        qrPayload = null
        _state.value = state
    }

    /** Applies [next] unless the state is final. [next] returns null to keep the current state. */
    private fun move(next: (MdocPresentationState) -> MdocPresentationState?) {
        synchronized(lock) {
            val current = _state.value
            if (!current.isFinal) next(current)?.let { _state.value = it }
        }
    }

    private fun MdocPresentationState.isBeforeCarrier() =
        this is MdocPresentationState.WaitingForTap || this == MdocPresentationState.Exchanging

    private fun MdocPresentationState.isBeforeConnection() =
        this == MdocPresentationState.Initializing ||
            this is MdocPresentationState.Connecting ||
            this == MdocPresentationState.ConnectingViaNfc

    private fun progressOf(value: Any?): Double {
        val chunks = value as? Map<*, *> ?: return 0.0
        val current = (chunks["curr"] as? Number)?.toDouble() ?: return 0.0
        val max = (chunks["max"] as? Number)?.toDouble() ?: return 0.0
        return if (max > 0) (current / max).coerceIn(0.0, 1.0) else 0.0
    }

    private companion object {
        const val CONNECTION_FAILED = "Could not connect to the reader. Please try again."
    }
}
