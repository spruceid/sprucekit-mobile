package com.spruceid.sprucekit_mobile

import io.mockk.every
import io.mockk.mockk
import io.mockk.unmockkAll
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import kotlin.test.AfterTest
import kotlin.test.BeforeTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull

@OptIn(ExperimentalCoroutinesApi::class)
class MdlReaderAdapterTest {
    private val updates = mutableListOf<MdlReaderStateUpdate>()
    private lateinit var adapter: MdlReaderAdapter
    private lateinit var session: SessionEventQueue

    @BeforeTest
    fun setUp() {
        Dispatchers.setMain(UnconfinedTestDispatcher())
        val flutterCallback = mockk<MdlReaderCallback>()
        every { flutterCallback.onStateChange(any(), any()) } answers {
            updates.add(firstArg<MdlReaderStateUpdate>())
        }
        adapter = MdlReaderAdapter(mockk(relaxed = true))
        adapter.setCallback(flutterCallback)
        session = SessionEventQueue(CoroutineScope(Dispatchers.Main))
        adapter.session = session
    }

    @AfterTest
    fun tearDown() {
        session.close()
        Dispatchers.resetMain()
        unmockkAll()
    }

    /** No response follows, so the reader must stop its wait. */
    @Test
    fun `the holder ending the session is an error`() = runTest {
        adapter.handleBleStateUpdate(session, mapOf("sessionEnded" to ""))

        val update = updates.single()
        assertEquals(MdlReaderState.ERROR, update.state)
        assertNotNull(update.error)
    }

    @Test
    fun `a disconnect is not progress`() = runTest {
        adapter.handleBleStateUpdate(session, mapOf("disconnected" to ""))

        assertEquals(emptyList(), updates)
    }
}
