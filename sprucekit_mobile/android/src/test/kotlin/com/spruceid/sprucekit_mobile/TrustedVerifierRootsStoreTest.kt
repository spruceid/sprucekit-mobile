package com.spruceid.sprucekit_mobile

import android.content.Context
import android.util.Log
import com.spruceid.mobile.sdk.rs.Oid4vp180137Exception
import io.mockk.coEvery
import io.mockk.every
import io.mockk.mockk
import io.mockk.mockkStatic
import io.mockk.unmockkAll
import io.mockk.verify
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.io.path.createTempDirectory
import kotlin.test.AfterTest
import kotlin.test.BeforeTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertTrue

/**
 * [TrustedVerifierRootsStore], `DcApi.setTrustedVerifierRoots` on Android, and the
 * [GetCredentialActivity] hook that reads the stored roots.
 */
class TrustedVerifierRootsStoreTest {
    private val rootA = "-----BEGIN CERTIFICATE-----\nMIIBroot-a\n-----END CERTIFICATE-----\n"
    private val rootB = "-----BEGIN CERTIFICATE-----\nMIIBroot-b\n-----END CERTIFICATE-----\n"

    private lateinit var directory: File

    @BeforeTest
    fun setUp() {
        // android.util.Log is a stub on the JVM.
        mockkStatic(Log::class)
        every { Log.w(any<String>(), any<String>()) } returns 0
        every { Log.e(any(), any()) } returns 0
        directory = createTempDirectory("roots").toFile()
    }

    @AfterTest
    fun tearDown() {
        unmockkAll()
        directory.deleteRecursively()
    }

    private fun storeFile() = File(directory, TrustedVerifierRootsStore.FILE_NAME)

    /** Fails like the SDK parser: an empty entry or one that is not a PEM certificate. */
    private fun sdkLikeCheck(roots: List<String>) {
        roots.forEachIndexed { index, root ->
            if (root.isBlank()) throw Oid4vp180137Exception.Initialization("trusted verifier root $index is empty")
            if (!root.contains("BEGIN CERTIFICATE")) {
                throw Oid4vp180137Exception.Initialization(
                    "trusted verifier root $index is not a PEM certificate: PEM error"
                )
            }
        }
    }

    private fun adapter(check: (List<String>) -> Unit = ::sdkLikeCheck) = DcApiAdapter(
        context = mockk(relaxed = true),
        credentialPackAdapter = mockk(),
        rootsStore = { TrustedVerifierRootsStore(directory) },
        checkRoots = check,
    )

    private fun set(adapter: DcApiAdapter, roots: List<String>): DcApiResult = runBlocking {
        val result = CompletableDeferred<DcApiResult>()
        adapter.setTrustedVerifierRoots(roots) { result.complete(it.getOrThrow()) }
        withTimeout(5_000) { result.await() }
    }

    @Test
    fun `each write replaces the whole list`() {
        val store = TrustedVerifierRootsStore(directory)
        store.write(listOf(rootA, rootB))
        assertEquals(listOf(rootA, rootB), store.read())
        store.write(listOf(rootB))
        assertEquals(listOf(rootB), store.read())
    }

    @Test
    fun `an empty list clears the stored roots`() {
        val store = TrustedVerifierRootsStore(directory)
        store.write(listOf(rootA))
        store.write(emptyList())
        assertEquals(emptyList(), store.read())
    }

    @Test
    fun `a missing file reads as no roots`() {
        assertEquals(emptyList(), TrustedVerifierRootsStore(directory).read())
        assertEquals(emptyList(), TrustedVerifierRootsStore(File(directory, "absent")).read())
    }

    @Test
    fun `a corrupt or truncated file reads as no roots and logs no content`() {
        val store = TrustedVerifierRootsStore(directory)
        store.write(listOf(rootA))
        val valid = storeFile().readBytes()
        for (corrupt in listOf(
            "garbage $rootA".toByteArray(),
            valid.copyOf(valid.size - 3),
            valid + byteArrayOf(1),
            ByteArray(0),
        )) {
            storeFile().writeBytes(corrupt)
            assertEquals(emptyList(), store.read())
        }
        verify(exactly = 4) { Log.w(any<String>(), match<String> { "BEGIN" !in it && "MIIB" !in it }) }
    }

    @Test
    fun `an unreadable file reads as no roots`() {
        storeFile().mkdirs() // a directory where the file should be
        assertEquals(emptyList(), TrustedVerifierRootsStore(directory).read())
    }

    @Test
    fun `a new store on the same directory reads the stored list`() {
        TrustedVerifierRootsStore(directory).write(listOf(rootA, rootB))
        assertEquals(listOf(rootA, rootB), TrustedVerifierRootsStore(directory).read())
        assertEquals(listOf(storeFile().name), directory.list()!!.toList())
    }

    @Test
    fun `setTrustedVerifierRoots stores the checked list`() {
        val adapter = adapter()
        assertIs<DcApiSuccess>(set(adapter, listOf(rootA, rootB)))
        assertEquals(listOf(rootA, rootB), TrustedVerifierRootsStore(directory).read())
        assertIs<DcApiSuccess>(set(adapter, emptyList()))
        assertEquals(emptyList(), TrustedVerifierRootsStore(directory).read())
    }

    @Test
    fun `an invalid root fails and keeps the stored list`() {
        val adapter = adapter()
        assertIs<DcApiSuccess>(set(adapter, listOf(rootA)))

        val notPem = assertIs<DcApiError>(set(adapter, listOf(rootB, "not a pem")))
        assertEquals(
            "Invalid trusted verifier roots: trusted verifier root 1 is not a PEM certificate: PEM error",
            notPem.message
        )
        val empty = assertIs<DcApiError>(set(adapter, listOf("")))
        assertEquals("Invalid trusted verifier roots: trusted verifier root 0 is empty", empty.message)

        assertEquals(listOf(rootA), TrustedVerifierRootsStore(directory).read())
    }

    /** The first call is still checking its list when the second one arrives. */
    @Test
    fun `overlapping calls are stored in call order`() {
        val firstIsChecking = CountDownLatch(1)
        val release = CountDownLatch(1)
        val adapter = adapter(check = { roots ->
            if (roots == listOf(rootA)) {
                firstIsChecking.countDown()
                release.await(5, TimeUnit.SECONDS)
            }
        })
        val done = CountDownLatch(2)
        adapter.setTrustedVerifierRoots(listOf(rootA)) { done.countDown() }
        assertTrue(firstIsChecking.await(5, TimeUnit.SECONDS))
        adapter.setTrustedVerifierRoots(listOf(rootB)) { done.countDown() }
        // Time for the second call to overtake the first, if it could.
        assertFalse(done.await(200, TimeUnit.MILLISECONDS))
        release.countDown()
        assertTrue(done.await(5, TimeUnit.SECONDS))
        assertEquals(listOf(rootB), TrustedVerifierRootsStore(directory).read())
    }

    @Test
    fun `a root too large to read back fails and keeps the stored list`() {
        val adapter = adapter(check = {})
        assertIs<DcApiSuccess>(set(adapter, listOf(rootA)))
        val tooLarge = "x".repeat(TrustedVerifierRootsStore.MAX_ROOT_BYTES + 1)
        assertIs<DcApiError>(set(adapter, listOf(tooLarge)))
        assertEquals(listOf(rootA), TrustedVerifierRootsStore(directory).read())
    }

    @Test
    fun `a failed write is an error result`() {
        val adapter = DcApiAdapter(
            context = mockk(relaxed = true),
            credentialPackAdapter = mockk(),
            rootsStore = { TrustedVerifierRootsStore(File(storeFile(), "below-a-file")) },
            checkRoots = {},
        )
        storeFile().writeText("a file, so the store directory can't be created")
        val error = assertIs<DcApiError>(set(adapter, listOf(rootA)))
        assertEquals("Failed to store the trusted verifier roots", error.message)
    }

    @Test
    fun `the activity hook returns what the store holds`() {
        val context = mockk<Context>()
        every { context.noBackupFilesDir } returns directory
        val activity = mockk<GetCredentialActivity>()
        every { activity.applicationContext } returns context
        coEvery { activity.trustedVerifierRoots() } coAnswers { callOriginal() }

        assertEquals(emptyList(), runBlocking { activity.trustedVerifierRoots() })
        TrustedVerifierRootsStore(directory).write(listOf(rootA, rootB))
        assertEquals(listOf(rootA, rootB), runBlocking { activity.trustedVerifierRoots() })
        assertTrue(runBlocking { storedTrustedVerifierRoots(context) } == listOf(rootA, rootB))
    }
}
