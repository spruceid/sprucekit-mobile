package com.spruceid.sprucekit_mobile

import com.spruceid.mobile.sdk.rs.ItemsRequest
import com.spruceid.mobile.sdk.rs.ReaderAuthentication
import com.spruceid.mobile.sdk.rs.ReaderAuthenticationStatus
import io.mockk.every
import io.mockk.mockk
import io.mockk.unmockkAll
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import kotlin.test.AfterTest
import kotlin.test.BeforeTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertNull
import kotlin.test.assertTrue

@OptIn(ExperimentalCoroutinesApi::class)
class MdlPresentationAdapterTest {
    private val updates = mutableListOf<MdlPresentationStateUpdate>()
    private val states get() = updates.map { it.state }
    private lateinit var adapter: MdlPresentationAdapter

    @BeforeTest
    fun setUp() {
        // The adapter sends state updates to Dart from Dispatchers.Main.
        Dispatchers.setMain(UnconfinedTestDispatcher())
        val flutterCallback = mockk<MdlPresentationCallback>()
        every { flutterCallback.onStateChange(any(), any()) } answers {
            updates.add(firstArg<MdlPresentationStateUpdate>())
        }
        adapter = MdlPresentationAdapter(mockk(relaxed = true), mockk(relaxed = true))
        adapter.setCallback(flutterCallback)
        adapter.presentation = mockk(relaxed = true)
    }

    @AfterTest
    fun tearDown() {
        Dispatchers.resetMain()
        unmockkAll()
    }

    /**
     * An app can end the session as soon as it sees SUCCESS, so SUCCESS must wait for the
     * transport to write the last chunk. submitNamespaces only queues the response.
     */
    @Test
    fun `success comes from the transport, not from submitNamespaces`() {
        var result: Result<MdlPresentationResult>? = null
        adapter.submitNamespaces(
            mapOf("org.iso.18013.5.1.mDL" to mapOf("org.iso.18013.5.1" to listOf("family_name")))
        ) { result = it }

        assertIs<MdlPresentationSuccess>(result?.getOrNull())
        assertEquals(listOf(MdlPresentationState.SENDING_RESPONSE), states)

        // The SDK's BLE session updates while the transport writes the chunks.
        val chunks = 18
        for (curr in 1 until chunks) {
            adapter.handleStateUpdate(mapOf("uploadProgress" to mapOf("curr" to curr, "max" to chunks)))
        }
        assertEquals(listOf(MdlPresentationState.SENDING_RESPONSE), states)

        adapter.handleStateUpdate(mapOf("success" to ""))
        assertEquals(
            listOf(MdlPresentationState.SENDING_RESPONSE, MdlPresentationState.SUCCESS),
            states
        )
    }

    /** The reader leaves while the user looks at the request. */
    @Test
    fun `a disconnect before the response is reported once`() {
        adapter.handleStateUpdate(mapOf("selectNamespaces" to request))
        adapter.handleStateUpdate(mapOf("disconnected" to ""))
        adapter.handleStateUpdate(mapOf("disconnected" to ""))

        assertEquals(
            listOf(MdlPresentationState.SELECTING_NAMESPACES, MdlPresentationState.READER_DISCONNECTED),
            states
        )
    }

    @Test
    fun `a disconnect does not replace the outcome of the session`() {
        val outcomes = mapOf(
            "success" to MdlPresentationState.SUCCESS,
            "timeout" to MdlPresentationState.TIMEOUT,
            "error" to MdlPresentationState.ERROR,
        )
        for ((key, state) in outcomes) {
            adapter.handleStateUpdate(mapOf(key to ""))
            adapter.handleStateUpdate(mapOf("disconnected" to ""))
            assertEquals(state, states.last())
        }
    }

    private val request = listOf(
        ItemsRequest(
            docType = "org.iso.18013.5.1.mDL",
            namespaces = mapOf("org.iso.18013.5.1" to mapOf("given_name" to false))
        )
    )

    /** The SDK sends the request and the reader's identity in one update. */
    @Test
    fun `a verified reader is reported with its name`() {
        adapter.handleStateUpdate(
            mapOf(
                "selectNamespaces" to request,
                "readerName" to "Test Reader",
                "readerAuthentication" to ReaderAuthentication(
                    status = ReaderAuthenticationStatus.VALID,
                    commonName = "Test Reader",
                    errors = null
                ),
            )
        )

        val update = updates.single()
        assertEquals(MdlPresentationState.SELECTING_NAMESPACES, update.state)
        assertEquals("org.iso.18013.5.1.mDL", update.itemsRequests?.single()?.docType)
        assertEquals("Test Reader", update.readerName)
        assertEquals(MdlReaderAuthenticationStatus.VALID, update.readerAuthentication)
        assertNull(update.readerAuthenticationErrors)
    }

    /** "Unknown Reader" is the SDK's display fallback, not a name to pass on to Dart. */
    @Test
    fun `an unchecked reader is reported without a name`() {
        adapter.handleStateUpdate(
            mapOf(
                "selectNamespaces" to request,
                "readerName" to "Unknown Reader",
                "readerAuthentication" to ReaderAuthentication(
                    status = ReaderAuthenticationStatus.UNCHECKED,
                    commonName = null,
                    errors = "org.iso.18013.5.1.mDL: no reader trust anchors were configured"
                ),
            )
        )

        val update = updates.single()
        assertEquals(MdlPresentationState.SELECTING_NAMESPACES, update.state)
        assertNull(update.readerName)
        assertEquals(MdlReaderAuthenticationStatus.UNCHECKED, update.readerAuthentication)
        assertEquals(
            "org.iso.18013.5.1.mDL: no reader trust anchors were configured",
            update.readerAuthenticationErrors
        )
    }

    @Test
    fun `an invalid reader is reported without a name`() {
        adapter.handleStateUpdate(
            mapOf(
                "selectNamespaces" to request,
                "readerName" to "Unknown Reader",
                "readerAuthentication" to ReaderAuthentication(
                    status = ReaderAuthenticationStatus.INVALID,
                    commonName = null,
                    errors = "org.iso.18013.5.1.mDL: untrusted chain"
                ),
            )
        )

        val update = updates.single()
        assertNull(update.readerName)
        assertEquals(MdlReaderAuthenticationStatus.INVALID, update.readerAuthentication)
        assertEquals("org.iso.18013.5.1.mDL: untrusted chain", update.readerAuthenticationErrors)
    }

    private val requestUpdate = mapOf<String, Any>("selectNamespaces" to emptyList<ItemsRequest>())

    /** `step` has the detail, and the deprecated `state` keeps its values. */
    @Test
    fun `each update carries the step next to the state`() {
        adapter.tracker.startQr()
        adapter.handleStateUpdate(mapOf("engagingQRCode" to "mdoc:abc"))
        adapter.handleStateUpdate(mapOf("connected" to ""))
        adapter.handleStateUpdate(mapOf("centralDropped" to mapOf("count" to 1, "reason" to "stray")))
        adapter.handleStateUpdate(mapOf("connected" to ""))
        adapter.handleStateUpdate(requestUpdate)
        adapter.handleStateUpdate(mapOf("disconnected" to ""))

        assertEquals(
            listOf(
                MdlPresentationState.ENGAGING_QR_CODE to MdlPresentationStep.ENGAGING_QR_CODE,
                MdlPresentationState.CONNECTED to MdlPresentationStep.CONNECTED,
                MdlPresentationState.ENGAGING_QR_CODE to MdlPresentationStep.ENGAGING_QR_CODE,
                MdlPresentationState.CONNECTED to MdlPresentationStep.CONNECTED,
                MdlPresentationState.SELECTING_NAMESPACES to MdlPresentationStep.SELECTING_NAMESPACES,
                MdlPresentationState.READER_DISCONNECTED to MdlPresentationStep.READER_DISCONNECTED,
            ),
            updates.map { it.state to it.step },
        )
        assertEquals("mdoc:abc", updates[2].qrCodeUri)
    }

    /** A large response has many chunks, and Dart gets an update for each visible change only. */
    @Test
    fun `progress goes to Dart without one update per chunk`() {
        adapter.tracker.startQr()
        adapter.handleStateUpdate(requestUpdate)
        adapter.submitNamespaces(
            mapOf("org.iso.18013.5.1.mDL" to mapOf("org.iso.18013.5.1" to listOf("family_name")))
        ) {}
        updates.clear()
        val chunks = 1000
        for (curr in 1 until chunks) {
            adapter.handleStateUpdate(mapOf("uploadProgress" to mapOf("curr" to curr, "max" to chunks)))
        }

        val progress = updates.map { it.progress!! }
        assertEquals(progress.sorted(), progress)
        assertTrue(progress.size in 50..100, "got ${progress.size} updates")
        assertTrue(updates.all {
            it.state == MdlPresentationState.SENDING_RESPONSE && it.step == MdlPresentationStep.SENDING_RESPONSE
        })
    }

    /** The tap changes the step only. `state` and `nfcPhase` still say that the phone waits. */
    @Test
    fun `a lost tap returns to waiting`() {
        adapter.tracker.startNfc()
        adapter.nfcListener.onTapStarted()
        adapter.nfcListener.onTapEnded()

        assertEquals(
            listOf(MdlPresentationStep.EXCHANGING to null, MdlPresentationStep.WAITING_FOR_TAP to true),
            updates.map { it.step to it.nfcTapLost },
        )
        assertEquals(1, updates.map { it.state to it.nfcPhase }.distinct().size)
    }
}
