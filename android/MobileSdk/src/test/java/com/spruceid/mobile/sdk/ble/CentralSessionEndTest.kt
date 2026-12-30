package com.spruceid.mobile.sdk.ble

import com.spruceid.mobile.sdk.BLESessionStateDelegate
import org.junit.Assert.assertEquals
import org.junit.Test

class CentralSessionEndTest {

    private val updates = mutableListOf<String>()
    private val errors = mutableListOf<Any?>()
    private val emitter = BleSessionEmitter(object : BLESessionStateDelegate() {
        override fun update(state: Map<String, Any>) {
            updates += state.keys
            state["error"]?.let { errors += it }
        }

        override fun error(error: Exception) {}
    })

    /** The termination and the disconnect of one session are one end. */
    @Test
    fun holderReportsTheReaderLeavingOnce() {
        val end = CentralSessionEnd(emitter, isReader = false)
        end.peerConnected()
        end.peerEnded()
        end.peerEnded()
        assertEquals(listOf("disconnected"), updates)
    }

    @Test
    fun readerAlsoReportsTheSessionEnd() {
        val end = CentralSessionEnd(emitter, isReader = true)
        end.peerConnected()
        end.peerEnded()
        assertEquals(listOf("disconnected", "sessionEnded"), updates)
    }

    @Test
    fun aDisconnectBeforeTheSessionStartedIsAnError() {
        CentralSessionEnd(emitter, isReader = false).peerEnded()
        assertEquals(listOf("error"), updates)
    }

    /** Apps show this text to the user. */
    @Test
    fun theErrorTellsTheUserWhichConnectionFailed() {
        CentralSessionEnd(emitter, isReader = false).failed()
        CentralSessionEnd(emitter, isReader = true).failed()
        CentralSessionEnd(emitter, isReader = false).apply { peerConnected() }.failed()
        assertEquals(
            listOf<Any?>(
                "Could not connect to the reader. Please try again.",
                "Could not connect to the holder. Please try again.",
                "The connection to the reader was lost. Please try again.",
            ),
            errors,
        )
    }

    /** The disconnect that follows an error must not replace it. */
    @Test
    fun theFirstOutcomeWins() {
        val end = CentralSessionEnd(emitter, isReader = false)
        end.peerConnected()
        end.failed()
        end.peerEnded()
        assertEquals(listOf("error"), updates)
    }

    @Test
    fun nothingIsReportedAfterTheSessionFinished() {
        val end = CentralSessionEnd(emitter, isReader = false)
        end.peerConnected()
        end.finished()
        end.peerEnded()
        end.failed()
        assertEquals(emptyList<String>(), updates)
    }

    /** In dual mode the reader can still connect to the peripheral transport. */
    @Test
    fun nothingIsReportedWhileAnotherTransportCanEstablishTheSession() {
        val otherTransport = object : CentralLinkListener {
            override fun onCentralLinkEnded() = false
        }
        CentralSessionEnd(emitter, isReader = false, otherTransport).failed()
        assertEquals(emptyList<String>(), updates)
    }
}
