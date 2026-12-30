package com.spruceid.mobile.sdk

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The SDK logs exception classes, not exception messages or stack traces: a message can quote
 * a request, a response or a credential. `ble/` logs through `BleLogger`, which redacts its text,
 * so this test skips it.
 */
class LogLinesTest {
    @Test
    fun logLinesWriteNoExceptionText() {
        val sources = File("src/main/java").walkTopDown()
            .filter { it.isFile && it.extension == "kt" && it.parentFile.name != "ble" }
            .toList()
        assertTrue("no sources found", sources.isNotEmpty())

        val offending = sources.flatMap { file ->
            file.readLines().mapIndexedNotNull { index, line ->
                if (WRITES_EXCEPTION_TEXT.any { it.containsMatchIn(line) }) {
                    "${file.path}:${index + 1}: ${line.trim()}"
                } else {
                    null
                }
            }
        }

        assertEquals(emptyList<String>(), offending)
    }

    private companion object {
        private const val LOG_CALL = """\bLog\.[vdiwe]\("""
        private const val EXCEPTION = """(?:e|t|ex|err|error|throwable|exception)"""

        val WRITES_EXCEPTION_TEXT = listOf(
            Regex("""$LOG_CALL.*\.(?:message|localizedMessage)\b"""),
            Regex("""$LOG_CALL.*\b$EXCEPTION\.toString\(\)"""),
            Regex("""$LOG_CALL.*\$\{?$EXCEPTION\b(?!\.)"""),
            Regex("""$LOG_CALL.*,\s*$EXCEPTION\)\s*$"""),
            Regex("""\.printStackTrace\("""),
        )
    }
}
