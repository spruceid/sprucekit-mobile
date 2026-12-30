package com.spruceid.mobile.sdk.dcapi

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class TrustedCallerTest {
    private val trusted = Activity.trustedCallerPackages

    @Test
    fun acceptsTheSystemCredentialSelector() {
        assertTrue(
            Activity.isTrustedCaller(Activity.GOOGLE_PLAY_SERVICES, trusted) { true }
        )
    }

    @Test
    fun refusesAnotherApp() {
        assertFalse(Activity.isTrustedCaller("com.example.attacker", trusted) { true })
    }

    @Test
    fun refusesAnAppThatTakesTheSelectorNameWithoutBeingASystemApp() {
        assertFalse(
            Activity.isTrustedCaller(Activity.GOOGLE_PLAY_SERVICES, trusted) { false }
        )
    }

    @Test
    fun refusesACallerTheSystemDoesNotReport() {
        assertFalse(Activity.isTrustedCaller(null, trusted) { true })
    }

    @Test
    fun checksTheSystemAppFlagOfTheCallerItself() {
        val checked = mutableListOf<String>()
        Activity.isTrustedCaller(Activity.GOOGLE_PLAY_SERVICES, trusted) {
            checked += it
            true
        }
        assertEquals(listOf(Activity.GOOGLE_PLAY_SERVICES), checked)
    }

    @Test
    fun neverLooksUpAnUntrustedCaller() {
        val checked = mutableListOf<String>()
        Activity.isTrustedCaller("com.example.attacker", trusted) {
            checked += it
            true
        }
        assertEquals(emptyList<String>(), checked)
    }
}
