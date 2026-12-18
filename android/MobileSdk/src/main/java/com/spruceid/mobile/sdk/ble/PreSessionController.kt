package com.spruceid.mobile.sdk.ble

/**
 * Applies the [PreSessionGuard] decisions of a holder presentation to its peripheral transport and
 * to the app: drops a central, reports the drop, or ends the session with a clear error.
 */
internal class PreSessionController(
    private val transport: CentralDropper,
    private val events: Events,
    maxFailures: Int = PreSessionGuard.MAX_FAILURES,
    engagementTimeoutMs: Long = PreSessionGuard.ENGAGEMENT_TIMEOUT_MS,
    scheduler: PreSessionGuard.Scheduler = PreSessionGuard.Scheduler.default(),
) : PeripheralCentralListener {

    /** The peripheral transport, as far as dropping a central goes. */
    fun interface CentralDropper {
        fun dropCentral()
    }

    /** Where the outcome goes: the app callback, and the end of the session. */
    interface Events {
        /** Report a state update to the app (a dropped central). */
        fun update(state: Map<String, Any>)

        /** End the session: terminate the transports and report [error] to the app. */
        fun end(error: Exception)
    }

    private val guard = PreSessionGuard(
        listener = object : PreSessionGuard.Listener {
            override fun onEngagementTimeout(message: String) {
                events.end(Exception(message))
            }
        },
        maxFailures = maxFailures,
        engagementTimeoutMs = engagementTimeoutMs,
        scheduler = scheduler,
    )

    override fun onCentralStarted() {
        guard.centralStarted()
    }

    /**
     * The central disconnected or wrote State `0x02`. The transport drops it itself if this
     * returns true. After the session was established, the transport's usual handling applies
     * (8.3.3.1.1.8): this returns false and ends nothing itself.
     */
    override fun onCentralLost(reason: String): Boolean =
        when (val outcome = guard.centralFailed("The central $reason")) {
            is PreSessionGuard.Outcome.DropCentral -> {
                events.update(BleSessionUpdates.centralDropped(outcome.count, outcome.reason))
                true
            }

            is PreSessionGuard.Outcome.EndSession -> {
                if (!outcome.afterEstablishment) events.end(Exception(outcome.message))
                false
            }

            PreSessionGuard.Outcome.AlreadyEnded -> false

            // Not reachable: no attempt is passed, the lost central is always the current one.
            PreSessionGuard.Outcome.StaleAttempt -> false
        }

    /**
     * The attempt a request belongs to. Read it before processing a request from the peripheral
     * transport, and pass it to [established] or [requestFailed].
     */
    val currentAttempt: Int get() = guard.currentAttempt

    /**
     * The request from the peripheral transport's central could not be processed. Returns true
     * if the central was dropped and the session goes on, false if the session was ended.
     *
     * If [attempt] is no longer current (that central was already dropped, for example because
     * it disconnected while its request was processed), nothing happens and this returns true.
     */
    fun requestFailed(error: Exception, attempt: Int? = null): Boolean =
        when (val outcome = guard.centralFailed("The request could not be processed: ${error.message}", attempt)) {
            is PreSessionGuard.Outcome.DropCentral -> {
                transport.dropCentral()
                events.update(BleSessionUpdates.centralDropped(outcome.count, outcome.reason))
                true
            }

            is PreSessionGuard.Outcome.EndSession -> {
                events.end(if (outcome.afterEstablishment) error else Exception(outcome.message, error))
                false
            }

            PreSessionGuard.Outcome.AlreadyEnded -> false

            PreSessionGuard.Outcome.StaleAttempt -> true
        }

    /**
     * A request was accepted. Returns true if the session is now established, false if the
     * request must be discarded: the session already ended (engagement timeout, too many
     * failures, or stopped), or [attempt] is no longer current. Decided under the same lock as
     * the timeout and the drops, so a request is never accepted after either of them.
     */
    fun established(attempt: Int? = null): Boolean = guard.established(attempt)

    /** The session ended for another reason. */
    fun stop() {
        guard.stop()
    }

    /** Number of centrals dropped so far. */
    val droppedCount: Int get() = guard.droppedCount
}
