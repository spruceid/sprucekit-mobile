package com.spruceid.mobile.sdk.ble

import com.spruceid.mobile.sdk.byteArrayToHex
import io.mockk.unmockkAll
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

class BleLoggerTest {
    private lateinit var logged: List<String>

    @Before
    fun setUp() {
        logged = mockAndroidLog()
    }

    @After
    fun tearDown() = unmockkAll()

    @Test
    fun redactsHexWithAndWithoutPrefix() {
        val bytes = byteArrayOf(0x01, 0x23, 0x45, 0x67, 0x89.toByte())

        BleLogger("test").d("with ${byteArrayToHex(bytes)}, without 0123456789")

        assertEquals(listOf("test with [REDACTED], without [REDACTED]"), logged)
    }

    @Test
    fun redactsBluetoothAddresses() {
        BleLogger("test").i("connected to 5A:0B:1C:2D:3E:4F.")

        assertEquals(listOf("test connected to [ADDRESS]."), logged)
    }

    @Test
    fun redactsWholeUuids() {
        BleLogger("test").i("service 6f1d2c3b-1234-4abc-8def-0123456789ab")

        assertEquals(listOf("test service [UUID]"), logged)
    }

    @Test
    fun redactsExceptionsAndKeepsTheirStackTrace() {
        val cause = IllegalStateException("read 0x0123456789abcdef")
        val error = BleException.ConnectionException("lost 5A:0B:1C:2D:3E:4F", cause)

        BleLogger("test").e("connection failed", error)

        val line = logged.single()
        assertTrue(line, "ConnectionException: lost [ADDRESS]" in line)
        assertTrue(line, "IllegalStateException: read [REDACTED]" in line)
        assertTrue(line, "at ${BleLoggerTest::class.java.name}" in line)
    }

    @Test
    fun keepsSizesAndStates() {
        BleLogger("test").i("Transitioning from IDLE to CONNECTING, 4096 bytes, MTU 515")

        assertEquals(
            listOf("test Transitioning from IDLE to CONNECTING, 4096 bytes, MTU 515"),
            logged
        )
    }
}
