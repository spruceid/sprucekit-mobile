package com.spruceid.mobile.sdk

import com.spruceid.mobile.sdk.MdocPresentationState.Connected
import com.spruceid.mobile.sdk.MdocPresentationState.Connecting
import com.spruceid.mobile.sdk.MdocPresentationState.ConnectingViaNfc
import com.spruceid.mobile.sdk.MdocPresentationState.Exchanging
import com.spruceid.mobile.sdk.MdocPresentationState.Initializing
import com.spruceid.mobile.sdk.MdocPresentationState.NfcUnavailable
import com.spruceid.mobile.sdk.MdocPresentationState.ReaderDisconnected
import com.spruceid.mobile.sdk.MdocPresentationState.ReceivedRequest
import com.spruceid.mobile.sdk.MdocPresentationState.SendingResponse
import com.spruceid.mobile.sdk.MdocPresentationState.SentResponse
import com.spruceid.mobile.sdk.MdocPresentationState.Timeout
import com.spruceid.mobile.sdk.MdocPresentationState.Uninitialized
import com.spruceid.mobile.sdk.MdocPresentationState.WaitingForTap
import com.spruceid.mobile.sdk.ble.BleSessionUpdates
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class MdocPresentationTrackerTest {

    private val tracker = MdocPresentationTracker()
    private val state get() = tracker.state.value
    private val request = mapOf<String, Any>("selectNamespaces" to emptyList<Any>())

    /** Each step of a tap, in order. */
    @Test
    fun nfcPresentation() {
        tracker.startNfc()
        assertEquals(WaitingForTap(), state)
        tracker.tapStarted()
        assertEquals(Exchanging, state)
        tracker.carrierNegotiated()
        assertEquals(ConnectingViaNfc, state)
        assertSharedSteps()
    }

    /** Each step of a QR scan, in order. */
    @Test
    fun qrPresentation() {
        tracker.startQr()
        assertEquals(Initializing, state)
        tracker.update(mapOf("engagingQRCode" to "mdoc:abc"))
        assertEquals(Connecting("mdoc:abc"), state)
        assertSharedSteps()
    }

    private fun assertSharedSteps() {
        tracker.update(BleSessionUpdates.connected())
        assertEquals(Connected, state)
        tracker.update(request)
        assertEquals(ReceivedRequest(emptyList(), null), state)
        tracker.responseSubmitted()
        assertEquals(SendingResponse(0.0), state)
        tracker.update(BleSessionUpdates.uploadProgress(1, 4))
        assertEquals(SendingResponse(0.25), state)
        tracker.update(BleSessionUpdates.success())
        assertEquals(SentResponse, state)
    }

    @Test
    fun aLostTapWaitsForTheNextOne() {
        tracker.startNfc()
        tracker.tapStarted()
        tracker.tapEnded()
        assertEquals(WaitingForTap(tapLost = true), state)
        tracker.tapStarted()
        assertEquals(Exchanging, state)
    }

    /** Some readers tap again after a complete handover, and the phone always leaves the reader. */
    @Test
    fun nfcEventsAfterTheHandoverHaveNoEffect() {
        tracker.startNfc()
        tracker.tapStarted()
        tracker.carrierNegotiated()
        tracker.tapEnded()
        tracker.tapStarted()
        tracker.nfcTurnedOff()
        assertEquals(ConnectingViaNfc, state)
        tracker.update(BleSessionUpdates.connected())
        tracker.carrierNegotiated()
        assertEquals(Connected, state)
    }

    @Test
    fun nfcTurnedOffEndsTheWait() {
        tracker.startNfc()
        tracker.nfcTurnedOff()
        assertEquals(NfcUnavailable, state)
    }

    @Test
    fun aDisconnectBeforeTheConnectionIsAnError() {
        tracker.startNfc()
        tracker.tapStarted()
        tracker.carrierNegotiated()
        tracker.update(BleSessionUpdates.disconnected())
        assertTrue(state is MdocPresentationState.Error)
    }

    @Test
    fun aDisconnectBeforeTheFullResponseIsReported() {
        tracker.startQr()
        tracker.update(BleSessionUpdates.connected())
        tracker.update(request)
        tracker.responseSubmitted()
        tracker.update(BleSessionUpdates.disconnected())
        assertEquals(ReaderDisconnected, state)
    }

    /** The reader disconnects at the normal close, and late errors can follow each outcome. */
    @Test
    fun theFirstOutcomeStays() {
        listOf(BleSessionUpdates.timeout(), BleSessionUpdates.error("first")).forEach { outcome ->
            tracker.startQr()
            tracker.update(outcome)
            val first = state
            tracker.update(BleSessionUpdates.disconnected())
            tracker.update(BleSessionUpdates.error("second"))
            tracker.update(BleSessionUpdates.connected())
            assertEquals(first, state)
        }
        tracker.startQr()
        tracker.update(BleSessionUpdates.timeout())
        assertEquals(Timeout, state)
    }

    /** The holder keeps advertising after it drops a stray central, so the QR code is still good. */
    @Test
    fun aDroppedCentralShowsTheQrCodeAgain() {
        tracker.startQr()
        tracker.update(mapOf("engagingQRCode" to "mdoc:abc"))
        tracker.update(BleSessionUpdates.connected())
        tracker.update(BleSessionUpdates.centralDropped(1, "stray"))
        assertEquals(Connecting("mdoc:abc"), state)
    }

    @Test
    fun aCanceledPresentationIgnoresLateUpdates() {
        tracker.startQr()
        tracker.reset()
        tracker.update(BleSessionUpdates.connected())
        tracker.update(BleSessionUpdates.disconnected())
        tracker.update(BleSessionUpdates.error("late"))
        tracker.update(BleSessionUpdates.timeout())
        assertEquals(Uninitialized, state)
    }
}
