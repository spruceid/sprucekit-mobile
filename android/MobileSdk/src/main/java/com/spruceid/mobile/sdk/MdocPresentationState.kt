package com.spruceid.mobile.sdk

import com.spruceid.mobile.sdk.rs.ItemsRequest
import com.spruceid.mobile.sdk.rs.ReaderAuthentication

/**
 * The state of an ISO 18013-5 proximity presentation, to drive the UI of the holder.
 *
 * QR and NFC share these states. The names are those of `MdocProximityPresentationManager.State`
 * in the Swift SDK. [MdocPresentationTracker] produces them, and
 * [CredentialsViewModel.presentationState] exposes them.
 *
 * The usual order is:
 *  - QR: [Initializing], [Connecting]
 *  - NFC: [WaitingForTap], [Exchanging], [ConnectingViaNfc]
 *  - then for both: [Connected], [ReceivedRequest], [SendingResponse], [SentResponse]
 *
 * [SentResponse], [Timeout], [ReaderDisconnected], [NfcUnavailable] and [Error] end the
 * presentation.
 */
sealed class MdocPresentationState {
    /** No presentation: none started yet, or the user canceled. */
    data object Uninitialized : MdocPresentationState()

    /** QR: the transports start. */
    data object Initializing : MdocPresentationState()

    /** QR: show [qrPayload] and wait for the reader. */
    data class Connecting(val qrPayload: String) : MdocPresentationState()

    /**
     * NFC: ask the user to hold the phone on the reader.
     *
     * @property tapLost true after a tap that ended before the handover was complete. Ask the
     *   user to hold the phone still.
     */
    data class WaitingForTap(val tapLost: Boolean = false) : MdocPresentationState()

    /** NFC: the phone is on the reader and the handover is in progress. */
    data object Exchanging : MdocPresentationState()

    /** NFC: the handover is complete and the phone connects to the reader over BLE. */
    data object ConnectingViaNfc : MdocPresentationState()

    /** The reader is connected and did not send its request yet. */
    data object Connected : MdocPresentationState()

    /** The reader sent its request. Ask the user which items to share. */
    data class ReceivedRequest(
        val items: List<ItemsRequest>,
        val readerAuthentication: ReaderAuthentication?,
    ) : MdocPresentationState()

    /** The response is on its way. [progress] goes from 0.0 to 1.0. */
    data class SendingResponse(val progress: Double) : MdocPresentationState()

    /** The phone sent the full response. This does not mean that the reader accepted it. */
    data object SentResponse : MdocPresentationState()

    /** No reader connected in time. */
    data object Timeout : MdocPresentationState()

    /** The reader disconnected before it had the full response. */
    data object ReaderDisconnected : MdocPresentationState()

    /** NFC was turned off during the wait for the tap. */
    data object NfcUnavailable : MdocPresentationState()

    /** The presentation failed. */
    data class Error(val message: String) : MdocPresentationState()

    /** True if the presentation has its outcome. */
    val isFinal: Boolean
        get() = when (this) {
            SentResponse, Timeout, ReaderDisconnected, NfcUnavailable, is Error -> true
            else -> false
        }
}
