package com.spruceid.mobile.sdk.ble

/**
 * Decides what happens when a central fails in peripheral server mode before a session is
 * established, so that a stray or hostile central cannot end the presentation for the real
 * reader.
 *
 * The holder cannot tell centrals apart in peripheral server mode: the Ident characteristic is
 * only checked by the mdoc in central client mode (ISO/IEC 18013-5 8.3.3.1.1.3). Any central that
 * writes State `0x01` first becomes the one the holder talks to, so a bad SessionEstablishment
 * from it must not end the session for the real reader.
 *
 * - Before the session is established, a failure drops that central and the holder keeps
 *   advertising. The real reader can still connect.
 * - At most [maxFailures] attempts fail: the failure that reaches it ends the session instead
 *   of dropping the central.
 * - The session ends if it is not established [engagementTimeoutMs] after the first central
 *   wrote State `0x01` (8.2.3 asks for at least 30 s if a time-out is implemented).
 * - Once the session is established, every failure ends it (9.1.1.4). A lost connection then
 *   also ends it (8.3.3.1.1.8).
 *
 * "Established" means a SessionEstablishment was accepted and its request was handed to the app.
 * Before that, the holder has sent nothing and no reader holds the session keys, so accepting
 * another central is a fresh start of data retrieval for the same engagement, not the
 * re-establishment that 8.3.3.1.1.8 forbids.
 *
 * Thread-safe: GATT callbacks, the request handler and the timer call it from different threads.
 */
internal class PreSessionGuard(
    private val listener: Listener,
    private val maxFailures: Int = MAX_FAILURES,
    private val engagementTimeoutMs: Long = ENGAGEMENT_TIMEOUT_MS,
    private val scheduler: Scheduler = Scheduler.default(),
) {

    /** What to do with the central after a failure. */
    sealed class Outcome {
        /** Drop the central and keep advertising. [count] centrals were dropped so far. */
        data class DropCentral(val count: Int, val reason: String) : Outcome()

        /**
         * End the session with [message]. [afterEstablishment] is true when the failure came
         * after the session was established, so [message] is the failure itself.
         */
        data class EndSession(val message: String, val afterEstablishment: Boolean) : Outcome()

        /** The session already ended. Nothing to do. */
        object AlreadyEnded : Outcome()

        /** The failure is from an attempt that was already dropped. Nothing to do. */
        object StaleAttempt : Outcome()
    }

    interface Listener {
        /** The session was not established in time. End it with [message]. */
        fun onEngagementTimeout(message: String)
    }

    /** Runs a task after a delay. Injected so that tests control time. */
    fun interface Scheduler {
        fun schedule(delayMs: Long, task: () -> Unit): Cancellable

        companion object {
            /** The shared BLE timer thread. */
            fun default(): Scheduler = Scheduler { delayMs, task ->
                val future = BleThreadPool.getInstance().scheduleDelayed(delayMs, task)
                Cancellable { future.cancel(false) }
            }
        }
    }

    fun interface Cancellable {
        fun cancel()
    }

    private enum class Phase { WAITING, ESTABLISHED, ENDED }

    private var phase = Phase.WAITING
    private var dropped = 0
    private var timer: Cancellable? = null

    /** Number of centrals dropped so far. */
    val droppedCount: Int
        @Synchronized get() = dropped

    /** Whether a session was established. */
    val isEstablished: Boolean
        @Synchronized get() = phase == Phase.ESTABLISHED

    /**
     * The current attempt: changes each time a central is dropped. A request handler reads it
     * before it processes a request, and passes it to [established] or [centralFailed], so that
     * the result of a central dropped in the meantime is discarded.
     */
    val currentAttempt: Int
        @Synchronized get() = dropped

    /** A central wrote State `0x01`. The first one starts the engagement timeout. */
    @Synchronized
    fun centralStarted() {
        if (phase != Phase.WAITING || timer != null) return
        timer = scheduler.schedule(engagementTimeoutMs) { timedOut() }
    }

    /**
     * The current central failed for [reason]: a bad request, a disconnect, or an early end.
     * [attempt] is the [currentAttempt] the failure belongs to, or null for the current one.
     */
    @Synchronized
    fun centralFailed(reason: String, attempt: Int? = null): Outcome {
        if (phase == Phase.ENDED) return Outcome.AlreadyEnded
        if (attempt != null && attempt != dropped) return Outcome.StaleAttempt
        if (phase == Phase.ESTABLISHED) {
            end()
            return Outcome.EndSession(reason, afterEstablishment = true)
        }
        if (dropped + 1 >= maxFailures) {
            end()
            return Outcome.EndSession(
                "Ending the session after $maxFailures failed attempts to establish it. " +
                    "Last failure: $reason",
                afterEstablishment = false,
            )
        }
        dropped += 1
        return Outcome.DropCentral(dropped, reason)
    }

    /**
     * A request was accepted. Stops the engagement timeout and returns true if the session is
     * now established. Returns false, and changes nothing, if the session already ended or
     * [attempt] (see [currentAttempt]) is no longer the current one: the request must then be
     * discarded. A null [attempt] accepts any.
     */
    @Synchronized
    fun established(attempt: Int? = null): Boolean {
        if (attempt != null && attempt != dropped) return false
        when (phase) {
            Phase.ENDED -> return false
            Phase.ESTABLISHED -> return true
            Phase.WAITING -> {}
        }
        phase = Phase.ESTABLISHED
        cancelTimer()
        return true
    }

    /** The session ended for another reason. Stops the engagement timeout. */
    @Synchronized
    fun stop() {
        end()
    }

    private fun timedOut() {
        val message = synchronized(this) {
            if (phase != Phase.WAITING) return
            end()
            "No session was established within ${engagementTimeoutMs / 1000} s " +
                "($dropped central(s) dropped)"
        }
        listener.onEngagementTimeout(message)
    }

    private fun end() {
        phase = Phase.ENDED
        cancelTimer()
    }

    private fun cancelTimer() {
        timer?.cancel()
        timer = null
    }

    companion object {
        /** Failed attempts before the session ends. The ones before the last drop the central. */
        const val MAX_FAILURES = 3

        /** Time from the first State `0x01` to an established session. */
        const val ENGAGEMENT_TIMEOUT_MS = 60_000L
    }
}
