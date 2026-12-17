package com.spruceid.sprucekit_mobile

import android.util.Log
import com.spruceid.mobile.sdk.rs.DcApiException
import com.spruceid.mobile.sdk.rs.Draft18Oid4vpException
import com.spruceid.mobile.sdk.rs.InProgressRequest180137
import com.spruceid.mobile.sdk.rs.Mdoc
import com.spruceid.mobile.sdk.rs.Oid4vp180137
import com.spruceid.mobile.sdk.rs.Oid4vp180137Exception
import com.spruceid.mobile.sdk.rs.Oid4vpException
import com.spruceid.mobile.sdk.rs.Oid4vpFacadeException
import com.spruceid.mobile.sdk.rs.Oid4vpHolder
import com.spruceid.mobile.sdk.rs.Oid4vpSession
import com.spruceid.mobile.sdk.rs.ParsedCredential
import com.spruceid.mobile.sdk.rs.RequestMatch180137
import com.spruceid.mobile.sdk.rs.VerifierAuthentication
import io.mockk.coEvery
import io.mockk.every
import io.mockk.mockk
import io.mockk.mockkStatic
import io.mockk.unmockkAll
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.test.AfterTest
import kotlin.test.BeforeTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertTrue

/**
 * Trusted verifier roots and verifier authentication in [Oid4vpAdapter] and [Oid4vpMdocAdapter]:
 * the roots from Dart reach the SDK constructor unchanged, each SDK authentication case maps to its
 * Pigeon case, and a constructor error reaches Dart as an error result with the SDK's text.
 */
class VerifierRootsAdapterTest {
    private val roots = listOf(
        "-----BEGIN CERTIFICATE-----\nMIIBroot-a\n-----END CERTIFICATE-----\n",
        "-----BEGIN CERTIFICATE-----\nMIIBroot-b\n-----END CERTIFICATE-----\n",
    )

    private val credentialPackAdapter = mockk<CredentialPackAdapter>()

    @BeforeTest
    fun setUp() {
        // The adapters log failures; android.util.Log is a stub on the JVM.
        mockkStatic(Log::class)
        every { Log.e(any(), any(), any()) } returns 0
        val mdoc = mockk<Mdoc>()
        val credential = mockk<ParsedCredential>()
        every { credential.asMsoMdoc() } returns mdoc
        every { credentialPackAdapter.getNativeCredentials("pack-1") } returns listOf(credential)
    }

    @AfterTest
    fun tearDown() {
        unmockkAll()
    }

    private fun <T> await(call: ((Result<T>) -> Unit) -> Unit): T = runBlocking {
        val result = CompletableDeferred<T>()
        call { result.complete(it.getOrThrow()) }
        withTimeout(5_000) { result.await() }
    }

    private class Recorded<T> {
        var calls = 0
        var roots: List<String>? = listOf("not called")
        var value: T? = null
    }

    private fun oid4vpAdapter(
        recorded: Recorded<Oid4vpHolder>,
        failure: Exception? = null,
    ) = Oid4vpAdapter(
        context = mockk(relaxed = true),
        credentialPackAdapter = credentialPackAdapter,
        newSigner = { mockk(relaxed = true) },
        holderFactory = { _, _, _, _, _, _, trustedVerifierRoots ->
            recorded.calls++
            recorded.roots = trustedVerifierRoots
            failure?.let { throw it }
            mockk<Oid4vpHolder>().also { recorded.value = it }
        },
    )

    private fun mdocAdapter(
        recorded: Recorded<Oid4vp180137>,
        failure: Exception? = null,
    ) = Oid4vpMdocAdapter(
        context = mockk(relaxed = true),
        credentialPackAdapter = credentialPackAdapter,
        newHandler = { _, _, trustedVerifierRoots ->
            recorded.calls++
            recorded.roots = trustedVerifierRoots
            failure?.let { throw it }
            mockk<Oid4vp180137>().also { recorded.value = it }
        },
    )

    private fun createHolder(adapter: Oid4vpAdapter, roots: List<String>?) =
        await { cb -> adapter.createHolder(listOf("pack-1"), emptyList(), "key-1", null, roots, cb) }

    private fun initialize(adapter: Oid4vpMdocAdapter, roots: List<String>?) =
        await { cb -> adapter.initialize(listOf("pack-1"), roots, cb) }

    @Test
    fun `createHolder passes the exact roots to the SDK`() {
        for (given in listOf(roots, emptyList(), null)) {
            val recorded = Recorded<Oid4vpHolder>()
            assertIs<Oid4vpSuccess>(createHolder(oid4vpAdapter(recorded), given))
            assertEquals(1, recorded.calls)
            assertEquals(given, recorded.roots)
        }
    }

    @Test
    fun `initialize passes the exact roots to the SDK`() {
        for (given in listOf(roots, emptyList(), null)) {
            val recorded = Recorded<Oid4vp180137>()
            assertIs<Oid4vpMdocSuccess>(initialize(mdocAdapter(recorded), given))
            assertEquals(1, recorded.calls)
            assertEquals(given, recorded.roots)
        }
    }

    @Test
    fun `a bad root fails createHolder with the SDK text`() {
        val sdkText = "trusted verifier root 0 is not a PEM certificate: PEM error"
        val recorded = Recorded<Oid4vpHolder>()
        val adapter = oid4vpAdapter(
            recorded,
            failure = Oid4vpFacadeException.V1(Oid4vpException.InvalidTrustedVerifierRoots(sdkText))
        )
        val error = assertIs<Oid4vpError>(createHolder(adapter, listOf("not a pem")))
        assertEquals("Invalid trusted verifier roots: $sdkText", error.message)
        assertEquals(listOf("not a pem"), recorded.roots)
    }

    @Test
    fun `a bad root fails initialize with the SDK text`() {
        val sdkText = "trusted verifier root 0 is empty"
        val recorded = Recorded<Oid4vp180137>()
        val adapter = mdocAdapter(recorded, failure = Oid4vp180137Exception.Initialization(sdkText))
        val error = assertIs<Oid4vpMdocError>(initialize(adapter, listOf("")))
        assertEquals(sdkText, error.message)
        assertEquals(listOf(""), recorded.roots)
    }

    @Test
    fun `a failed createHolder leaves no earlier holder in use`() {
        val sdkText = "trusted verifier root 0 is empty"
        var fail = false
        val adapter = Oid4vpAdapter(
            context = mockk(relaxed = true),
            credentialPackAdapter = credentialPackAdapter,
            newSigner = { mockk(relaxed = true) },
            holderFactory = { _, _, _, _, _, _, _ ->
                if (fail) throw Oid4vpFacadeException.V1(Oid4vpException.InvalidTrustedVerifierRoots(sdkText))
                mockk<Oid4vpHolder>()
            },
        )
        assertIs<Oid4vpSuccess>(createHolder(adapter, roots))
        fail = true
        val error = assertIs<Oid4vpError>(createHolder(adapter, listOf("")))
        assertEquals("Invalid trusted verifier roots: $sdkText", error.message)

        val request = await { cb ->
            adapter.handleAuthorizationRequest("openid4vp://?request_uri=https://verifier.example/r", emptyList(), cb)
        }
        assertEquals(
            "Holder not initialized. Call createHolder first.",
            assertIs<HandleAuthRequestError>(request).message
        )
    }

    @Test
    fun `a failed initialize leaves no earlier handler in use`() {
        val sdkText = "trusted verifier root 0 is not a PEM certificate: PEM error"
        var fail = false
        val adapter = Oid4vpMdocAdapter(
            context = mockk(relaxed = true),
            credentialPackAdapter = credentialPackAdapter,
            newHandler = { _, _, _ ->
                if (fail) throw Oid4vp180137Exception.Initialization(sdkText)
                mockk<Oid4vp180137>()
            },
        )
        assertIs<Oid4vpMdocSuccess>(initialize(adapter, roots))
        fail = true
        val error = assertIs<Oid4vpMdocError>(initialize(adapter, listOf("not a pem")))
        assertEquals(sdkText, error.message)

        val request = await { cb -> adapter.processRequest("mdoc-openid4vp://?request_uri=https://verifier.example/r", cb) }
        assertEquals(
            "Handler not initialized. Call initialize first.",
            assertIs<ProcessRequestError>(request).message
        )
    }

    @Test
    fun `a request started on a replaced holder does not become the session`() {
        val started = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val firstHolder = mockk<Oid4vpHolder>()
        coEvery { firstHolder.startWithSupportedVersions(any(), any()) } coAnswers {
            started.complete(Unit)
            release.await()
            mockk<Oid4vpSession>(relaxed = true)
        }
        val holders = ArrayDeque(listOf(firstHolder, mockk<Oid4vpHolder>()))
        val adapter = Oid4vpAdapter(
            context = mockk(relaxed = true),
            credentialPackAdapter = credentialPackAdapter,
            newSigner = { mockk(relaxed = true) },
            holderFactory = { _, _, _, _, _, _, _ -> holders.removeFirst() },
        )
        assertIs<Oid4vpSuccess>(createHolder(adapter, roots))

        val result = CompletableDeferred<HandleAuthRequestResult>()
        adapter.handleAuthorizationRequest("openid4vp://?request_uri=https://verifier.example/r", emptyList()) {
            result.complete(it.getOrThrow())
        }
        runBlocking { withTimeout(5_000) { started.await() } }
        assertIs<Oid4vpSuccess>(createHolder(adapter, emptyList()))
        release.complete(Unit)

        val error = assertIs<HandleAuthRequestError>(runBlocking { withTimeout(5_000) { result.await() } })
        assertEquals(SESSION_ENDED_MESSAGE, error.message)
        val deny = assertIs<Oid4vpError>(await { cb -> adapter.denyPermission(cb) })
        assertEquals("No active OID4VP session", deny.message)
    }

    @Test
    fun `cancel during createHolder leaves no holder`() {
        val started = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val adapter = Oid4vpAdapter(
            context = mockk(relaxed = true),
            credentialPackAdapter = credentialPackAdapter,
            newSigner = { mockk(relaxed = true) },
            holderFactory = { _, _, _, _, _, _, _ ->
                started.complete(Unit)
                release.await()
                mockk<Oid4vpHolder>()
            },
        )
        val result = CompletableDeferred<Oid4vpResult>()
        adapter.createHolder(listOf("pack-1"), emptyList(), "key-1", null, roots) {
            result.complete(it.getOrThrow())
        }
        runBlocking { withTimeout(5_000) { started.await() } }
        adapter.cancel()
        release.complete(Unit)

        assertIs<Oid4vpError>(runBlocking { withTimeout(5_000) { result.await() } })
        val request = await { cb -> adapter.handleAuthorizationRequest("openid4vp://?a=b", emptyList(), cb) }
        assertEquals(
            "Holder not initialized. Call createHolder first.",
            assertIs<HandleAuthRequestError>(request).message
        )
    }

    @Test
    fun `cancel during initialize leaves no handler`() {
        val started = CountDownLatch(1)
        val release = CountDownLatch(1)
        val adapter = Oid4vpMdocAdapter(
            context = mockk(relaxed = true),
            credentialPackAdapter = credentialPackAdapter,
            newHandler = { _, _, _ ->
                started.countDown()
                release.await(5, TimeUnit.SECONDS)
                mockk<Oid4vp180137>()
            },
        )
        val result = CompletableDeferred<Oid4vpMdocResult>()
        adapter.initialize(listOf("pack-1"), roots) { result.complete(it.getOrThrow()) }
        assertTrue(started.await(5, TimeUnit.SECONDS))
        adapter.cancel()
        release.countDown()

        assertIs<Oid4vpMdocError>(runBlocking { withTimeout(5_000) { result.await() } })
        val request = await { cb -> adapter.processRequest("mdoc-openid4vp://?a=b", cb) }
        assertEquals(
            "Handler not initialized. Call initialize first.",
            assertIs<ProcessRequestError>(request).message
        )
    }

    /** The older request ends last; its verifier must not get the answer meant for the newer one. */
    @Test
    fun `an older Oid4vp request does not replace a newer one`() {
        val started = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val newer = mockk<Oid4vpSession>(relaxed = true)
        val holder = mockk<Oid4vpHolder>()
        coEvery { holder.startWithSupportedVersions(match { "older" in it }, any()) } coAnswers {
            started.complete(Unit)
            release.await()
            mockk<Oid4vpSession>(relaxed = true)
        }
        coEvery { holder.startWithSupportedVersions(match { "newer" in it }, any()) } returns newer
        coEvery { newer.denyPermission() } returns "https://newer.example/denied"
        val adapter = Oid4vpAdapter(
            context = mockk(relaxed = true),
            credentialPackAdapter = credentialPackAdapter,
            newSigner = { mockk(relaxed = true) },
            holderFactory = { _, _, _, _, _, _, _ -> holder },
        )
        assertIs<Oid4vpSuccess>(createHolder(adapter, roots))

        val older = CompletableDeferred<HandleAuthRequestResult>()
        adapter.handleAuthorizationRequest("openid4vp://older", emptyList()) { older.complete(it.getOrThrow()) }
        runBlocking { withTimeout(5_000) { started.await() } }
        await { cb -> adapter.handleAuthorizationRequest("openid4vp://newer", emptyList(), cb) }
        release.complete(Unit)

        val error = assertIs<HandleAuthRequestError>(runBlocking { withTimeout(5_000) { older.await() } })
        assertEquals(SESSION_ENDED_MESSAGE, error.message)
        val deny = assertIs<Oid4vpSuccess>(await { cb -> adapter.denyPermission(cb) })
        assertEquals("https://newer.example/denied", deny.redirectUrl)
    }

    @Test
    fun `an older mdoc request does not replace a newer one`() {
        val started = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val match = mockk<RequestMatch180137>(relaxed = true)
        val newer = mockk<InProgressRequest180137>(relaxed = true)
        every { newer.matches() } returns listOf(match)
        every { newer.verifierAuthentication() } returns VerifierAuthentication.X509_TRUSTED_CHAIN
        coEvery { newer.respond(any()) } returns "https://newer.example/done"
        val handler = mockk<Oid4vp180137>()
        coEvery { handler.processRequest(match { "older" in it }) } coAnswers {
            started.complete(Unit)
            release.await()
            mockk<InProgressRequest180137>(relaxed = true)
        }
        coEvery { handler.processRequest(match { "newer" in it }) } returns newer
        val adapter = Oid4vpMdocAdapter(
            context = mockk(relaxed = true),
            credentialPackAdapter = credentialPackAdapter,
            newHandler = { _, _, _ -> handler },
        )
        assertIs<Oid4vpMdocSuccess>(initialize(adapter, roots))

        val older = CompletableDeferred<ProcessRequestResult>()
        adapter.processRequest("mdoc-openid4vp://older") { older.complete(it.getOrThrow()) }
        runBlocking { withTimeout(5_000) { started.await() } }
        assertIs<ProcessRequestSuccess>(await { cb -> adapter.processRequest("mdoc-openid4vp://newer", cb) })
        release.complete(Unit)

        val error = assertIs<ProcessRequestError>(runBlocking { withTimeout(5_000) { older.await() } })
        assertEquals(HANDLER_ENDED_MESSAGE, error.message)
        val submit = assertIs<Oid4vpMdocSuccess>(await { cb -> adapter.submitResponse(0, emptyList(), cb) })
        assertEquals("https://newer.example/done", submit.redirectUrl)
    }

    @Test
    fun `a request started on a cancelled handler does not become the active request`() {
        val started = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val handler = mockk<Oid4vp180137>()
        coEvery { handler.processRequest(any()) } coAnswers {
            started.complete(Unit)
            release.await()
            mockk<InProgressRequest180137>(relaxed = true)
        }
        val adapter = Oid4vpMdocAdapter(
            context = mockk(relaxed = true),
            credentialPackAdapter = credentialPackAdapter,
            newHandler = { _, _, _ -> handler },
        )
        assertIs<Oid4vpMdocSuccess>(initialize(adapter, roots))

        val result = CompletableDeferred<ProcessRequestResult>()
        adapter.processRequest("mdoc-openid4vp://?request_uri=https://verifier.example/r") {
            result.complete(it.getOrThrow())
        }
        runBlocking { withTimeout(5_000) { started.await() } }
        adapter.cancel()
        release.complete(Unit)

        val error = assertIs<ProcessRequestError>(runBlocking { withTimeout(5_000) { result.await() } })
        assertEquals(HANDLER_ENDED_MESSAGE, error.message)
        val submit = assertIs<Oid4vpMdocError>(await { cb -> adapter.submitResponse(0, emptyList(), cb) })
        assertEquals("No active request. Call processRequest first.", submit.message)
    }

    @Test
    fun `each SDK authentication maps to its Oid4vp case`() {
        val expected = mapOf(
            VerifierAuthentication.X509_TRUSTED_CHAIN to Oid4vpVerifierAuthentication.X509TRUSTED_CHAIN,
            VerifierAuthentication.X509_UNVERIFIED to Oid4vpVerifierAuthentication.X509UNVERIFIED,
            VerifierAuthentication.NOT_X509 to Oid4vpVerifierAuthentication.NOT_X509,
        )
        assertEquals(VerifierAuthentication.entries.toSet(), expected.keys)
        for ((sdk, pigeon) in expected) {
            assertEquals(pigeon, pigeonVerifierAuthentication(sdk))
        }
    }

    @Test
    fun `each SDK authentication maps to its Oid4vpMdoc case`() {
        val expected = mapOf(
            VerifierAuthentication.X509_TRUSTED_CHAIN to Oid4vpMdocVerifierAuthentication.X509TRUSTED_CHAIN,
            VerifierAuthentication.X509_UNVERIFIED to Oid4vpMdocVerifierAuthentication.X509UNVERIFIED,
            VerifierAuthentication.NOT_X509 to Oid4vpMdocVerifierAuthentication.NOT_X509,
        )
        assertEquals(VerifierAuthentication.entries.toSet(), expected.keys)
        for ((sdk, pigeon) in expected) {
            assertEquals(pigeon, pigeonMdocVerifierAuthentication(sdk))
        }
    }

    @Test
    fun `refused requests read as the SDK words them`() {
        val chain = "no trusted root is a valid issuer of the certificate chain"
        for (refusal in listOf(
            Oid4vpFacadeException.UntrustedVerifier(chain),
            Oid4vpFacadeException.V1(Oid4vpException.UntrustedVerifier(chain)),
            Oid4vpFacadeException.Draft18(Draft18Oid4vpException.UntrustedVerifier(chain)),
        )) {
            assertEquals("The verifier is not trusted: $chain", oid4vpErrorMessage(refusal, "fallback"))
        }
        assertEquals(chain, oid4vpErrorMessage(Oid4vp180137Exception.UntrustedVerifier(chain), "fallback"))
        assertEquals(
            "Failed to validate the OID4VP Request: invalid nonce",
            oid4vpErrorMessage(
                Oid4vpFacadeException.V1(Oid4vpException.RequestValidation("invalid nonce")),
                "fallback"
            )
        )
        assertEquals(
            "Unsupported OID4VP request shape.",
            oid4vpErrorMessage(Oid4vpFacadeException.UnsupportedRequest(), "fallback")
        )
        assertEquals("fallback", oid4vpErrorMessage(Exception(), "fallback"))
    }

    @Test
    fun `untrusted verifier errors are told apart from other failures`() {
        for (text in listOf(
            "no trusted roots are configured",
            "the x509_san_dns certificate chain is not valid: certificate is expired",
            "an x509_san_dns request must be a signed Request Object, so the verifier of this unsigned request is not trusted",
        )) {
            assertTrue(isUntrustedVerifierError(DcApiException.UntrustedVerifier(text)), text)
        }
        assert(!isUntrustedVerifierError(DcApiException.InvalidRequest("no trusted root is a valid issuer")))
        assert(!isUntrustedVerifierError(Exception("user cancelled on the consent screen")))
        assert(!isUntrustedVerifierError(Exception("biometric authentication failed")))
    }
}
