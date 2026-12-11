package com.spruceid.mobile.sdk.ble

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Tests the peripheral server mode rules for centrals that fail before a session is established
 * ([PreSessionController] over [PreSessionGuard]), with a fake transport and a fake clock.
 */
class PreSessionControllerTest {

    private val scheduler = FakeScheduler()
    private val transport = FakeTransport()
    private val events = RecordingEvents()
    private val controller = PreSessionController(
        transport = transport,
        events = events,
        scheduler = scheduler,
    )

    /** A stray central sends a bad SessionEstablishment; the real reader then succeeds. */
    @Test
    fun strayCentralIsDroppedAndTheRealReaderSucceeds() {
        controller.onCentralStarted()
        assertTrue(controller.requestFailed(Exception("undecryptable")))

        assertEquals(1, transport.drops)
        assertEquals(listOf(dropped(1, "The request could not be processed: undecryptable")), events.updates)
        assertTrue(events.ended.isEmpty())

        controller.onCentralStarted()
        controller.established()

        scheduler.advanceBy(PreSessionGuard.ENGAGEMENT_TIMEOUT_MS)
        assertTrue(events.ended.isEmpty())
    }

    /** A central that writes State 0x01 and then disconnects is dropped too. */
    @Test
    fun centralLostBeforeEstablishmentIsDropped() {
        controller.onCentralStarted()

        assertTrue(controller.onCentralLost("disconnected before a session was established"))

        // The transport already lost that central: the controller does not drop it again.
        assertEquals(0, transport.drops)
        assertEquals(
            listOf(dropped(1, "The central disconnected before a session was established")),
            events.updates,
        )
        assertTrue(events.ended.isEmpty())
    }

    /** The third failed attempt ends the session with a clear error. */
    @Test
    fun thirdFailureEndsTheSession() {
        assertTrue(controller.requestFailed(Exception("one")))
        assertTrue(controller.onCentralLost("disconnected before a session was established"))
        assertFalse(controller.requestFailed(Exception("three")))

        assertEquals(1, transport.drops)
        assertEquals(2, events.updates.size)
        assertEquals(1, events.ended.size)
        val message = events.ended.single().message!!
        assertTrue(message, message.contains("3 failed attempts"))
        assertTrue(message, message.contains("three"))
    }

    /** No session 60 s after the first central started: the session ends. */
    @Test
    fun engagementTimeoutEndsTheSession() {
        controller.onCentralStarted()
        scheduler.advanceBy(PreSessionGuard.ENGAGEMENT_TIMEOUT_MS - 1)
        assertTrue(events.ended.isEmpty())

        scheduler.advanceBy(1)

        assertEquals(1, events.ended.size)
        assertTrue(events.ended.single().message!!.contains("60 s"))
        // Later failures do nothing more.
        assertFalse(controller.requestFailed(Exception("late")))
        assertEquals(1, events.ended.size)
    }

    /** The timeout runs from the first central, not from each one. */
    @Test
    fun timeoutIsNotRestartedByLaterCentrals() {
        controller.onCentralStarted()
        scheduler.advanceBy(40_000)
        controller.requestFailed(Exception("bad"))
        controller.onCentralStarted()
        scheduler.advanceBy(20_000)

        assertEquals(1, events.ended.size)
        assertEquals(1, scheduler.scheduled)
    }

    /** The timeout does not run before any central started. */
    @Test
    fun noTimeoutWithoutACentral() {
        scheduler.advanceBy(10 * PreSessionGuard.ENGAGEMENT_TIMEOUT_MS)

        assertTrue(events.ended.isEmpty())
    }

    /** After the session is established, a failure ends it with that failure (9.1.1.4). */
    @Test
    fun failureAfterEstablishmentEndsTheSession() {
        controller.onCentralStarted()
        controller.established()
        val error = Exception("decryption failed")

        assertFalse(controller.requestFailed(error))

        assertEquals(0, transport.drops)
        assertEquals(listOf(error), events.ended)
    }

    /**
     * After the session is established, a lost connection is not a drop (8.3.3.1.1.8). The
     * transport's own handling (disconnected) applies; the controller reports no extra error.
     */
    @Test
    fun lostConnectionAfterEstablishmentIsNotADrop() {
        controller.onCentralStarted()
        controller.established()

        assertFalse(controller.onCentralLost("disconnected before a session was established"))

        assertTrue(events.updates.isEmpty())
        assertTrue(events.ended.isEmpty())
    }

    /** Stopping the session cancels the timeout. */
    @Test
    fun stopCancelsTheTimeout() {
        controller.onCentralStarted()
        controller.stop()
        scheduler.advanceBy(PreSessionGuard.ENGAGEMENT_TIMEOUT_MS)

        assertTrue(events.ended.isEmpty())
    }

    /** The timeout fires while a request is processed: its result is discarded. */
    @Test
    fun timeoutDuringARequestDiscardsTheResult() {
        controller.onCentralStarted()
        val attempt = controller.currentAttempt

        scheduler.advanceBy(PreSessionGuard.ENGAGEMENT_TIMEOUT_MS)

        assertFalse(controller.established(attempt))
        assertEquals(1, events.ended.size)
    }

    /** The timeout fires while a request is processed and the request then fails: no drop. */
    @Test
    fun timeoutDuringAFailingRequestDropsNothing() {
        controller.onCentralStarted()
        val attempt = controller.currentAttempt

        scheduler.advanceBy(PreSessionGuard.ENGAGEMENT_TIMEOUT_MS)

        assertFalse(controller.requestFailed(Exception("bad"), attempt))
        assertEquals(0, transport.drops)
        assertTrue(events.updates.isEmpty())
        assertEquals(1, events.ended.size)
    }

    /**
     * The central disconnects while its request is processed: it is dropped, its result is
     * discarded, and the next central can still establish the session.
     */
    @Test
    fun disconnectDuringARequestDiscardsTheResult() {
        controller.onCentralStarted()
        val attempt = controller.currentAttempt

        assertTrue(controller.onCentralLost("disconnected before a session was established"))

        assertFalse(controller.established(attempt))

        controller.onCentralStarted()
        val next = controller.currentAttempt
        assertTrue(controller.established(next))
        scheduler.advanceBy(PreSessionGuard.ENGAGEMENT_TIMEOUT_MS)
        assertTrue(events.ended.isEmpty())
    }

    /**
     * The central disconnects while its request is processed and the request then fails: the
     * central counts once, and the next central is not dropped for it.
     */
    @Test
    fun disconnectDuringAFailingRequestCountsOnce() {
        controller.onCentralStarted()
        val attempt = controller.currentAttempt

        assertTrue(controller.onCentralLost("disconnected before a session was established"))
        controller.onCentralStarted()

        assertTrue(controller.requestFailed(Exception("bad"), attempt))

        assertEquals(0, transport.drops)
        assertEquals(1, events.updates.size)
        assertEquals(1, controller.droppedCount)
        assertTrue(controller.established(controller.currentAttempt))
    }

    /** A stopped session accepts no request. */
    @Test
    fun noRequestIsAcceptedAfterStop() {
        controller.onCentralStarted()
        controller.stop()

        assertFalse(controller.established(controller.currentAttempt))
        assertFalse(controller.established())
    }

    /** The cap is configurable; the drop count is reported in each update. */
    @Test
    fun dropCountIsReported() {
        val controller = PreSessionController(transport, events, maxFailures = 5, scheduler = scheduler)
        repeat(4) { controller.requestFailed(Exception("bad")) }

        assertEquals(listOf(1, 2, 3, 4), events.updates.map { count(it) })
        assertEquals(4, controller.droppedCount)
        assertFalse(controller.requestFailed(Exception("bad")))
    }

    private fun dropped(count: Int, reason: String) = BleSessionUpdates.centralDropped(count, reason)

    @Suppress("UNCHECKED_CAST")
    private fun count(update: Map<String, Any>) = (update["centralDropped"] as Map<String, Any>)["count"]

    private class FakeTransport : PreSessionController.CentralDropper {
        var drops = 0

        override fun dropCentral() {
            drops += 1
        }
    }

    private class RecordingEvents : PreSessionController.Events {
        val updates = mutableListOf<Map<String, Any>>()
        val ended = mutableListOf<Exception>()

        override fun update(state: Map<String, Any>) {
            updates += state
        }

        override fun end(error: Exception) {
            ended += error
        }
    }

    /** Runs scheduled tasks when the test moves time forward. */
    private class FakeScheduler : PreSessionGuard.Scheduler {
        private class Task(val at: Long, val run: () -> Unit) {
            var cancelled = false
        }

        private var now = 0L
        private val tasks = mutableListOf<Task>()
        var scheduled = 0

        override fun schedule(delayMs: Long, task: () -> Unit): PreSessionGuard.Cancellable {
            val scheduledTask = Task(now + delayMs, task)
            tasks += scheduledTask
            scheduled += 1
            return PreSessionGuard.Cancellable { scheduledTask.cancelled = true }
        }

        fun advanceBy(ms: Long) {
            now += ms
            val due = tasks.filter { it.at <= now }
            tasks.removeAll(due)
            due.filterNot { it.cancelled }.forEach { it.run() }
        }
    }
}
