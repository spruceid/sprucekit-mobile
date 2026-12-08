package com.spruceid.sprucekit_mobile

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch

/**
 * Runs the events of one reader session one at a time, in the order they were
 * posted, on [scope].
 *
 * An event may suspend, for example to verify a response on another
 * dispatcher. The events posted after it wait until it is done, so a session
 * is handled in the order the transport reported it even though the thread is
 * free in between. Each session has its own queue: a slow event in a session
 * that was cancelled does not hold back the next session.
 */
internal class SessionEventQueue(
    scope: CoroutineScope,
    private val onError: (Throwable) -> Unit = {},
) {
    private val events = Channel<suspend () -> Unit>(Channel.UNLIMITED)

    private val job = scope.launch {
        for (event in events) {
            try {
                event()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Throwable) {
                onError(e)
            }
        }
    }

    /** Add an event to the end of the session. Does nothing once closed. */
    fun post(event: suspend () -> Unit) {
        events.trySend(event)
    }

    /** Drop the events that have not started and stop taking new ones. */
    fun close() {
        events.close()
        job.cancel()
    }
}
