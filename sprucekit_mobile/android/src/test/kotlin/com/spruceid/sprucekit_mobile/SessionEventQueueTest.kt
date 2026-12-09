package com.spruceid.sprucekit_mobile

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlin.test.Test
import kotlin.test.assertEquals

@OptIn(ExperimentalCoroutinesApi::class)
class SessionEventQueueTest {
    /**
     * The reason the queue exists: verifying a response suspends, and the
     * events the transport reports meanwhile (a disconnect, say) must not be
     * handled before the verification result.
     */
    @Test
    fun `an event that suspends holds back the events posted after it`() = runTest {
        val handled = mutableListOf<String>()
        val verification = CompletableDeferred<Unit>()
        val queue = SessionEventQueue(backgroundScope)

        queue.post {
            verification.await()
            handled += "response"
        }
        queue.post { handled += "disconnected" }
        runCurrent()

        assertEquals(emptyList(), handled, "nothing may overtake the suspended event")

        verification.complete(Unit)
        runCurrent()

        assertEquals(listOf("response", "disconnected"), handled)
    }

    @Test
    fun `an event that throws does not stop the session`() = runTest {
        val handled = mutableListOf<String>()
        val errors = mutableListOf<Throwable>()
        val queue = SessionEventQueue(backgroundScope) { errors += it }

        queue.post { error("boom") }
        queue.post { handled += "next" }
        runCurrent()

        assertEquals(listOf("next"), handled)
        assertEquals(1, errors.size)
    }

    /** A cancelled session must not report a result that finishes later. */
    @Test
    fun `closing drops a suspended event and everything after it`() = runTest {
        val handled = mutableListOf<String>()
        val verification = CompletableDeferred<Unit>()
        val queue = SessionEventQueue(backgroundScope)

        queue.post {
            verification.await()
            handled += "response"
        }
        queue.post { handled += "disconnected" }
        runCurrent()

        queue.close()
        verification.complete(Unit)
        queue.post { handled += "late" }
        runCurrent()

        assertEquals(emptyList(), handled)
    }
}
