package com.spruceid.mobile.sdk.ble

import android.util.Log
import io.mockk.every
import io.mockk.mockkStatic

/**
 * Stubs [Log] for JVM tests of code that logs, directly or through [BleLogger]. Undo with
 * `unmockkAll()`.
 *
 * @return the lines logged since, with the message and stack trace of a logged exception, as
 * logcat shows them.
 */
internal fun mockAndroidLog(): List<String> {
    val lines = mutableListOf<String>()
    fun record(args: List<Any?>): Int {
        lines += args.joinToString(" ") { if (it is Throwable) it.stackTraceToString() else "$it" }
        return 0
    }
    mockkStatic(Log::class)
    every { Log.v(any(), any()) } answers { record(args) }
    every { Log.d(any(), any()) } answers { record(args) }
    every { Log.i(any(), any()) } answers { record(args) }
    every { Log.w(any(), any<String>()) } answers { record(args) }
    every { Log.w(any(), any<String>(), any()) } answers { record(args) }
    every { Log.e(any(), any()) } answers { record(args) }
    every { Log.e(any(), any(), any()) } answers { record(args) }
    return lines
}
