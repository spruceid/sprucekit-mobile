package com.spruceid.mobile.sdk.ble

import java.util.concurrent.atomic.AtomicBoolean

/**
 * Implemented by the host delegate of a [TransportBleCentralClient] when the link of that
 * transport is not the only path to the session.
 */
internal interface CentralLinkListener {
    /**
     * The link ended or failed.
     *
     * @return true if this ends the session and the host must know. False if another transport
     *   can still establish the session.
     */
    fun onCentralLinkEnded(): Boolean
}

/**
 * Reports the end of a GATT client session to the host, once.
 *
 * The peer ends a session with the transport-specific session termination (0x02 on the State
 * characteristic, ISO 18013-5 section 8.3.3.1.1.7), with a disconnect, or with both. A setup
 * error ends it too. The first of these is the outcome. After [finished], they are the normal
 * close of the session and are not reported.
 *
 * The BLE callbacks run on binder threads, so the state is atomic.
 */
internal class CentralSessionEnd(
    private val emitter: BleSessionEmitter,
    private val isReader: Boolean,
    private val listener: CentralLinkListener? = null,
) {
    private val connected = AtomicBoolean(false)
    private val ended = AtomicBoolean(false)

    /** The peer accepted the connection and the session started. */
    fun peerConnected() {
        connected.set(true)
    }

    /** The session has its outcome, or this side ends it. */
    fun finished() {
        ended.set(true)
    }

    /** The peer sent the session termination or disconnected. */
    fun peerEnded() {
        if (!connected.get()) {
            failed()
            return
        }
        end {
            emitter.disconnected()
            if (isReader) emitter.sessionEnded()
        }
    }

    /**
     * The session cannot continue because of a GATT error. Apps show the message to the user, so
     * it has no technical detail. [GattClient] logs the cause.
     */
    fun failed() {
        val peer = if (isReader) "holder" else "reader"
        val message = if (connected.get()) {
            "The connection to the $peer was lost. Please try again."
        } else {
            "Could not connect to the $peer. Please try again."
        }
        end { emitter.error(message) }
    }

    private fun end(report: () -> Unit) {
        if (!ended.compareAndSet(false, true)) return
        if (listener?.onCentralLinkEnded() == false) return
        report()
    }
}
