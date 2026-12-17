package com.spruceid.mobile.sdk.ble

import android.bluetooth.BluetoothManager
import android.content.Context
import android.util.Log
import kotlinx.coroutines.flow.MutableStateFlow
import java.lang.ref.WeakReference
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

enum class BleConnectionStateMachineInstanceType {
    CLIENT,
    SERVER
}
/**
 * Thread-safe dual-instance (dualton) state machine for managing BLE connections and preventing invalid state transitions.
 *
 * This class provides two separate instances:
 * - One for acting as a **Central Client** (scanning, connecting)
 * - One for acting as a **Peripheral Server** (advertising)
 *
 * This separation allows simultaneous operation in both roles, enabling use cases such as scanning while advertising.
 */
class BleConnectionStateMachine private constructor() {

    companion object {
        @Volatile
        private var CLIENT_INSTANCE: BleConnectionStateMachine? = null

        @Volatile
        private var SERVER_INSTANCE: BleConnectionStateMachine? = null

        fun getInstance(type: BleConnectionStateMachineInstanceType= BleConnectionStateMachineInstanceType.CLIENT): BleConnectionStateMachine {
            return when (type) {
                BleConnectionStateMachineInstanceType.SERVER -> SERVER_INSTANCE ?: synchronized(this) {
                    SERVER_INSTANCE ?: BleConnectionStateMachine().also { SERVER_INSTANCE = it }
                }
                BleConnectionStateMachineInstanceType.CLIENT -> CLIENT_INSTANCE ?: synchronized(this) {
                    CLIENT_INSTANCE ?: BleConnectionStateMachine().also { CLIENT_INSTANCE = it }
                }
            }
        }

        /**
         * Reset the singleton instance (mainly for testing)
         */
        fun resetInstance(type: BleConnectionStateMachineInstanceType) {
            synchronized(this) {
                when (type) {
                    BleConnectionStateMachineInstanceType.CLIENT -> CLIENT_INSTANCE = null
                    BleConnectionStateMachineInstanceType.SERVER -> SERVER_INSTANCE = null
                }
            }
        }

    }

    enum class State {
        IDLE,
        SCANNING,
        CONNECTING,
        CONNECTED,
        DISCONNECTING,
        DISCONNECTED,
        ERROR
    }

    data class ConnectionState(
        val state: State = State.IDLE,
        val errorMessage: String? = null,
        val errorType: BleErrorClassifier.ErrorType? = null,
        val timestamp: Long = System.currentTimeMillis()
    )

    private val _connectionState = MutableStateFlow(ConnectionState())
    val connectionState: StateFlow<ConnectionState> = _connectionState.asStateFlow()
    var logger = BleLogger.getInstance("BleConnectionStateMachine")

    private val stateLock = Any()

    // Store BluetoothManager and Context instances
    private var _bluetoothManager: BluetoothManager? = null
    private var _contextRef: WeakReference<Context>? = null
    private var _originalAdapterName: String = ""

    // Termination callback for sending 0x02 signal per ISO 18013-5
    private var terminationCallback: (() -> Unit)? = null

    // Incremented by every start(), guarded by stateLock. See [startGeneration].
    private var generation = 0L

    /**
     * Initialize or update the BluetoothManager and Context
     * Uses WeakReference for ApplicationContext to prevent memory leaks
     */
    @androidx.annotation.RequiresPermission(android.Manifest.permission.BLUETOOTH_CONNECT)
    fun start(manager: BluetoothManager, context: Context) {
        startGeneration(manager, context)
    }

    /**
     * [start], and return the generation it began. A transport passes it to [transitionToIf] and
     * [forceTransitionToIf] when it ends, so that it never changes the state of a transport that
     * started after it.
     */
    @androidx.annotation.RequiresPermission(android.Manifest.permission.BLUETOOTH_CONNECT)
    internal fun startGeneration(manager: BluetoothManager, context: Context): Long {
        synchronized(stateLock) {
            _bluetoothManager = manager
            _contextRef = WeakReference(context.applicationContext)
            _originalAdapterName = manager.adapter.name
            generation += 1
            forceTransitionTo(State.IDLE)
            return generation
        }
    }

    /** [transitionTo], if no [start] happened since the one that returned [generation]. */
    internal fun transitionToIf(generation: Long, newState: State): Boolean =
        synchronized(stateLock) { generation == this.generation && transitionTo(newState) }

    /** [forceTransitionTo], if no [start] happened since the one that returned [generation]. */
    internal fun forceTransitionToIf(generation: Long, newState: State) {
        synchronized(stateLock) { if (generation == this.generation) forceTransitionTo(newState) }
    }

    /**
     * Get the stored BluetoothManager
     * @throws IllegalStateException if BluetoothManager has not been initialized
     */
    fun getBluetoothManager(): BluetoothManager {
        synchronized(stateLock) {
            return _bluetoothManager
                ?: throw IllegalStateException("BluetoothManager has not been initialized. Call setBluetoothManager() first.")
        }
    }

    /**
     * Get the stored Context
     * @throws IllegalStateException if Context has not been initialized or has been garbage collected
     */
    fun getContext(): Context {
        synchronized(stateLock) {
            return _contextRef?.get()
                ?: throw IllegalStateException("Context has not been initialized or has been garbage collected. Call setBluetoothManager() first.")
        }
    }

    /**
     * Get the stored Context
     */
    fun getAdapterName(): String {
        synchronized(stateLock) {
            return _originalAdapterName
        }
    }

    /**
     * Valid state transitions map
     */
    private val validTransitions = mapOf(
        State.IDLE to setOf(State.SCANNING, State.CONNECTING),
        State.SCANNING to setOf(State.CONNECTING, State.IDLE, State.ERROR),
        State.CONNECTING to setOf(State.CONNECTED, State.DISCONNECTED, State.ERROR),
        // intentionally allows CONNECTED -> CONNECTED due to duplicate events being fired
        State.CONNECTED to setOf(State.DISCONNECTING, State.DISCONNECTED, State.ERROR, State.CONNECTED),
        State.DISCONNECTING to setOf(State.DISCONNECTED, State.ERROR),
        State.DISCONNECTED to setOf(State.IDLE, State.SCANNING, State.CONNECTING),
        State.ERROR to setOf(State.IDLE, State.DISCONNECTED)
    )

    /**
     * Attempt to transition to a new state
     * @return true if transition was successful, false otherwise
     */
    fun transitionTo(newState: State, error: String? = null): Boolean {
        synchronized(stateLock) {
            val current = _connectionState.value.state
            logger.i("Transitioning from $current to ${newState.name}")
            val allowedTransitions = validTransitions[current] ?: emptySet()
            if (newState == State.ERROR || newState == State.DISCONNECTING) {
                try {
                    _bluetoothManager!!.adapter.name = _originalAdapterName
                } catch (error: SecurityException) {
                    logger.e(
                        "Unable to return adapter's name to previous name. $error"
                    )
                }
            }

            if (newState in allowedTransitions) {
                _connectionState.value = ConnectionState(
                    state = newState,
                    errorMessage = if (newState == State.ERROR) error else null,
                    timestamp = System.currentTimeMillis()
                )
                return true
            }

            return false
        }
    }

    /**
     * Force transition to a state (use carefully, mainly for recovery)
     */
    fun forceTransitionTo(newState: State) {
        synchronized(stateLock) {
            _connectionState.value = ConnectionState(
                state = newState,
                errorMessage = if (newState == State.ERROR) _connectionState.value.errorMessage else null,
                timestamp = System.currentTimeMillis()
            )
        }
    }

    /**
     * Get current state
     */
    fun getState(): State = _connectionState.value.state

    /**
     * Check if in a specific state
     */
    fun isInState(state: State): Boolean = _connectionState.value.state == state

    /**
     * Check if transition is valid from current state
     */
    fun canTransitionTo(state: State): Boolean {
        val current = _connectionState.value.state
        val allowedTransitions = validTransitions[current] ?: emptySet()
        return state in allowedTransitions
    }

    /**
     * Get error message if in error state
     */
    fun getErrorMessage(): String? = _connectionState.value.errorMessage

    /**
     * Reset to idle state
     */
    fun reset() {
        synchronized(stateLock) {
            _connectionState.value = ConnectionState(
                state = State.IDLE,
                errorMessage = null,
                timestamp = System.currentTimeMillis()
            )
        }
    }

    /**
     * Check if in terminal state (requires reset to continue)
     */
    fun isInTerminalState(): Boolean {
        return _connectionState.value.state in setOf(State.ERROR, State.DISCONNECTED)
    }

    /**
     * Set termination callback for sending ISO 18013-5 session termination (0x02)
     */
    fun setTerminationCallback(callback: () -> Unit) {
        synchronized(stateLock) {
            terminationCallback = callback
        }
    }

    /**
     * Clear termination callback
     */
    fun clearTerminationCallback() {
        synchronized(stateLock) {
            terminationCallback = null
        }
    }

    /**
     * Enhanced error transition with automatic termination handling per ISO 18013-5
     * Classifies error and triggers session termination (0x02) if required
     *
     * @param error The exception/error that occurred
     * @param context Additional context about the error
     */
    fun transitionToError(error: Throwable, context: String = ""): Boolean {
        val errorType = BleErrorClassifier.classifyError(error, context)

        synchronized(stateLock) {
            val current = _connectionState.value.state
            val allowedTransitions = validTransitions[current] ?: emptySet()

            if (State.ERROR in allowedTransitions) {
                _connectionState.value = ConnectionState(
                    state = State.ERROR,
                    errorMessage = error.message ?: "Unknown error",
                    errorType = errorType,
                    timestamp = System.currentTimeMillis()
                )

                // Send session termination (0x02) if error is terminal per ISO 18013-5
                if (errorType == BleErrorClassifier.ErrorType.TERMINAL) {
                    terminationCallback?.invoke()
                }

                return true
            }

            return false
        }
    }

    /**
     * Get error type from current state if in error state
     */
    fun getErrorType(): BleErrorClassifier.ErrorType? = _connectionState.value.errorType

    /**
     * Check if current error requires session termination
     */
    fun isCurrentErrorTerminal(): Boolean {
        return _connectionState.value.errorType == BleErrorClassifier.ErrorType.TERMINAL
    }

    /**
     * Check if current error is recoverable
     */
    fun isCurrentErrorRecoverable(): Boolean {
        return _connectionState.value.errorType == BleErrorClassifier.ErrorType.RECOVERABLE
    }
}
