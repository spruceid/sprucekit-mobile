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
            write(sanitize(message)) { Log.v(tag, it) }
        }
    }

    /**
     * Log debug message
     */
    fun d(message: String) {
        if (config.logLevel.ordinal >= BleConfiguration.LogLevel.DEBUG.ordinal) {
            write(sanitize(message)) { Log.d(tag, it) }
        }
    }

    /**
     * Log info message
     */
    fun i(message: String) {
        if (config.logLevel.ordinal >= BleConfiguration.LogLevel.INFO.ordinal) {
            write(sanitize(message)) { Log.i(tag, it) }
        }
    }

    /**
     * Log warning message
     */
    fun w(message: String, throwable: Throwable? = null) {
        if (config.logLevel.ordinal >= BleConfiguration.LogLevel.WARN.ordinal) {
            val text = if (throwable != null) {
                "$message\n${throwable.stackTraceToString()}"
            } else {
                message
            }
            write(sanitize(text)) { Log.w(tag, it) }
        }
    }

    /**
     * Log error message
     */
    fun e(message: String, throwable: Throwable? = null) {
        if (config.logLevel.ordinal >= BleConfiguration.LogLevel.ERROR.ordinal) {
            val text = if (throwable != null) {
                "$message\n${throwable.stackTraceToString()}"
            } else {
                message
            }
            write(sanitize(text)) { Log.e(tag, it) }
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
     * Writes [text] as one log entry, or as several when it is longer than [MAX_ENTRY_BYTES], so
     * that logcat does not cut the end of a long stack trace.
     */
    private inline fun write(text: String, log: (String) -> Unit) {
        if (text.length * 3 <= MAX_ENTRY_BYTES || utf8Size(text) <= MAX_ENTRY_BYTES) {
            log(text)
        } else {
            entries(text).forEach(log)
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
        /** The size of one log entry: logcat keeps about 4 KB of tag and message. */
        internal const val MAX_ENTRY_BYTES = 4000

        /**
         * Splits [text] into entries of at most [MAX_ENTRY_BYTES] bytes in UTF-8. An entry ends at
         * a line break where it can; a line longer than one entry is split between characters.
         */
        internal fun entries(text: String): List<String> {
            val entries = mutableListOf<String>()
            val entry = StringBuilder()
            var entrySize = 0
            fun flush() {
                if (entry.isNotEmpty()) entries += entry.toString()
                entry.clear()
                entrySize = 0
            }
            for (line in text.split('\n')) {
                val separator = if (entry.isEmpty()) 0 else 1
                val lineSize = utf8Size(line)
                if (entrySize + separator + lineSize <= MAX_ENTRY_BYTES) {
                    if (separator == 1) entry.append('\n')
                    entry.append(line)
                    entrySize += separator + lineSize
                    continue
                }
                flush()
                if (lineSize <= MAX_ENTRY_BYTES) {
                    entry.append(line)
                    entrySize = lineSize
                    continue
                }
                var index = 0
                while (index < line.length) {
                    val codePoint = line.codePointAt(index)
                    val charCount = Character.charCount(codePoint)
                    val size = utf8Size(line.substring(index, index + charCount))
                    if (entrySize + size > MAX_ENTRY_BYTES) flush()
                    entry.append(line, index, index + charCount)
                    entrySize += size
                    index += charCount
                }
            }
            flush()
            return entries
        }

        private fun utf8Size(text: String) = text.toByteArray(Charsets.UTF_8).size

        private val loggers = mutableMapOf<String, BleLogger>()

        /**
         * Get or create a logger instance
         */
        fun getInstance(tag: String): BleLogger {
            return loggers.getOrPut(tag) { BleLogger(tag) }
        }
    }
}