package com.spruceid.mobile.sdk.dcapi

import com.spruceid.mobile.sdk.ble.mockAndroidLog
import io.mockk.unmockkAll
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** The activity logs the steps of a request, never its contents. */
class ActivityLoggingTest {
    private lateinit var logged: List<String>

    @Before
    fun setUp() {
        logged = mockAndroidLog()
    }

    @After
    fun tearDown() = unmockkAll()

    private fun parse(protocol: String, data: String) = Activity.parseOid4vpRequestJson(
        """{"requests":[{"protocol":$protocol,"data":$data}]}"""
    )

    private fun assertContentsNotLogged() {
        assertTrue("nothing was logged", logged.isNotEmpty())
        assertEquals(emptyList<String>(), logged.filter { CONTENTS in it || CONTENTS_NUMBER in it })
    }

    @Test
    fun validRequest() {
        val parsed = parse("\"openid4vp-v1-unsigned\"", """{"nonce":"$CONTENTS"}""")

        assertEquals(1, parsed.size)
        assertContentsNotLogged()
    }

    @Test
    fun unsupportedProtocol() {
        assertTrue(parse("\"$CONTENTS\"", "{}").isEmpty())
        assertContentsNotLogged()
    }

    /** The exception for a protocol that is not a string contains its value. */
    @Test
    fun malformedRequest() {
        assertTrue(parse(CONTENTS_NUMBER, "{}").isEmpty())
        assertContentsNotLogged()
    }

    @Test
    fun malformedData() {
        val parsed = parse("\"openid4vp-v1-signed\"", "\"$CONTENTS\"")

        assertEquals(CONTENTS, parsed.single().requestData)
        assertContentsNotLogged()
    }

    private companion object {
        const val CONTENTS = "test-request-contents"
        const val CONTENTS_NUMBER = "20261214"
    }
}
