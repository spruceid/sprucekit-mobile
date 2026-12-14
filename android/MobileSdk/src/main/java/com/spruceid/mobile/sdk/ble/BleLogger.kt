package com.spruceid.mobile.sdk.ble

import android.util.Log

/**
 * Secure logger for BLE operations that sanitizes sensitive data
 */
class BleLogger(
    private val tag: String,
    private val config: BleConfiguration = BleConfiguration()
) {

    /**
     * Log verbose message
     */
    fun v(message: String) {
        if (config.logLevel.ordinal >= BleConfiguration.LogLevel.VERBOSE.ordinal) {
            Log.v(tag, sanitize(message))
        }
    }

    /**
     * Log debug message
     */
    fun d(message: String) {
        if (config.logLevel.ordinal >= BleConfiguration.LogLevel.DEBUG.ordinal) {
            Log.d(tag, sanitize(message))
        }
    }

    /**
     * Log info message
     */
    fun i(message: String) {
        if (config.logLevel.ordinal >= BleConfiguration.LogLevel.INFO.ordinal) {
            Log.i(tag, sanitize(message))
        }
    }

    /**
     * Log warning message
     */
    fun w(message: String, throwable: Throwable? = null) {
        if (config.logLevel.ordinal >= BleConfiguration.LogLevel.WARN.ordinal) {
            if (throwable != null) {
                Log.w(tag, sanitize("$message\n${throwable.stackTraceToString()}"))
            } else {
                Log.w(tag, sanitize(message))
            }
        }
    }

    /**
     * Log error message
     */
    fun e(message: String, throwable: Throwable? = null) {
        if (config.logLevel.ordinal >= BleConfiguration.LogLevel.ERROR.ordinal) {
            if (throwable != null) {
                Log.e(tag, sanitize("$message\n${throwable.stackTraceToString()}"))
            } else {
                Log.e(tag, sanitize(message))
            }
        }
    }

    /**
     * Log data transfer (sanitizes payload data)
     */
    fun logDataTransfer(direction: String, size: Int, mode: String = "GATT") {
        if (config.logLevel.ordinal >= BleConfiguration.LogLevel.DEBUG.ordinal) {
            Log.d(tag, "$direction $size bytes via $mode")
        }
    }

    /**
     * Sanitize message to remove potentially sensitive data
     */
    private fun sanitize(message: String): String {
        if (config.logSensitiveData) {
            return message
        }

        // Remove potential identifiers (UUIDs) first: their parts are hex strings too
        var sanitized = message.replace(
            Regex("[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}"),
            "[UUID]"
        )

        // Remove Bluetooth device addresses
        sanitized = sanitized.replace(
            Regex("\\b(?:[0-9a-fA-F]{2}:){5}[0-9a-fA-F]{2}\\b"),
            "[ADDRESS]"
        )

        // Remove hex strings (potential keys/credentials), with or without the 0x prefix
        sanitized = sanitized.replace(Regex("\\b(?:0x)?[0-9a-fA-F]{8,}\\b"), "[REDACTED]")

        // Remove byte array contents
        sanitized = sanitized.replace(Regex("\\[[-0-9, ]+\\]"), "[REDACTED]")

        return sanitized
    }

    companion object {
        private val loggers = mutableMapOf<String, BleLogger>()

        /**
         * Get or create a logger instance
         */
        fun getInstance(tag: String): BleLogger {
            return loggers.getOrPut(tag) { BleLogger(tag) }
        }
    }
}