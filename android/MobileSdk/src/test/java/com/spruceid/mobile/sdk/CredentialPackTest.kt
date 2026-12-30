package com.spruceid.mobile.sdk

import com.spruceid.mobile.sdk.ble.mockAndroidLog
import com.spruceid.mobile.sdk.rs.Credential
import com.spruceid.mobile.sdk.rs.CredentialDecodingException
import com.spruceid.mobile.sdk.rs.CredentialFormat
import com.spruceid.mobile.sdk.rs.ParsedCredential
import com.spruceid.mobile.sdk.rs.VdcCollection
import com.spruceid.mobile.sdk.rs.VdcCollectionException
import com.spruceid.mobile.toolkit.StorageManagerException
import com.spruceid.mobile.toolkit.StorageManagerInterface
import io.mockk.coEvery
import io.mockk.coVerify
import io.mockk.every
import io.mockk.mockk
import io.mockk.mockkObject
import io.mockk.unmockkAll
import io.mockk.verify
import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import org.junit.After
import org.junit.Before
import org.junit.Test
import org.junit.Assert.*
import java.util.UUID
import kotlin.coroutines.cancellation.CancellationException

class CredentialPackTest {
    /** In-memory storage whose `get` throws [StorageManagerException.CouldNotDecryptValue] for [undecryptable] keys. */
    private class FakeStorage(
        val entries: MutableMap<String, ByteArray> = mutableMapOf(),
        val undecryptable: Set<String> = emptySet(),
        /** Keys whose `get` fails without reading the value, as storage that is not available yet. */
        val unavailable: MutableSet<String> = mutableSetOf(),
        val addFails: Boolean = false,
        val listFails: Boolean = false,
        val listCancelled: Boolean = false,
        val listOrder: List<String>? = null,
        /** When true, `remove` returns without removing, as a storage whose delete fails quietly. */
        val removeIgnored: Boolean = false,
        /** Called after each `add`, to change the storage between two steps of an operation. */
        val onAdd: (String) -> Unit = {},
    ) : StorageManagerInterface {
        val gets = mutableListOf<String>()
        private val undecryptableNow = undecryptable.toMutableSet()

        override suspend fun add(key: String, value: ByteArray) {
            if (addFails) throw Exception("cannot write")
            entries[key] = value
            onAdd(key)
        }

        override suspend fun get(key: String): ByteArray? {
            gets.add(key)
            if (key in undecryptableNow) throw StorageManagerException.CouldNotDecryptValue()
            if (key in unavailable) throw Exception("storage not available")
            return entries[key]
        }

        override suspend fun list(): List<String> {
            if (listCancelled) throw CancellationException("cancelled")
            if (listFails) throw Exception("cannot list stored objects")
            val stored = entries.keys.toList() + undecryptableNow + unavailable
            return listOrder?.filter { it in stored } ?: stored
        }

        override suspend fun remove(key: String) {
            if (removeIgnored) return
            entries.remove(key)
            undecryptableNow.remove(key)
            unavailable.remove(key)
        }
    }

    private fun packBytes(id: UUID, credentials: List<String>): ByteArray =
        JSONObject(mapOf("id" to id.toString(), "credentials" to credentials))
            .toString().toByteArray()

    @Before
    fun setUp() {
        mockAndroidLog()
    }

    @After
    fun tearDown() {
        unmockkAll()
    }

    @Test
    fun constructContentsFromUuidAndCredentials() {
        val uuid = UUID.randomUUID()
        val credentialId = UUID.randomUUID().toString()
        val credentials = listOf(credentialId)
        val packContents = CredentialPackContents(uuid, credentials)

        try {
            assertEquals(uuid, packContents.id)
            assertEquals(credentials, packContents.credentials)
        } catch (e: Exception) {
            e.printStackTrace()
            throw e
        }
    }

    @Test
    fun constructContentsFromBytes() {
        val uuid = UUID.randomUUID()
        val credentials = listOf(UUID.randomUUID().toString(), UUID.randomUUID().toString())

        val packContents = CredentialPackContents(packBytes(uuid, credentials))

        assertEquals(uuid, packContents.id)
        assertEquals(credentials, packContents.credentials)
    }

    @Test
    fun constructContentsFromInvalidJsonThrowsLoadingException() {
        assertThrows(LoadingException::class.java) {
            CredentialPackContents("not json".toByteArray())
        }
    }

    @Test
    fun constructContentsWithoutCredentialsThrowsLoadingException() {
        val bytes = JSONObject(mapOf("id" to UUID.randomUUID().toString()))
            .toString().toByteArray()

        val e = assertThrows(LoadingException::class.java) { CredentialPackContents(bytes) }
        assertTrue(e.message!!.contains("credentials"))
    }

    @Test
    fun listPacksSkipsEntriesThatFailToLoad() {
        val good1 = UUID.randomUUID()
        val good2 = UUID.randomUUID()
        val storage = FakeStorage(
            entries = mutableMapOf(
                "CredentialPack:$good1" to packBytes(good1, listOf("a")),
                "CredentialPack:$good2" to packBytes(good2, listOf("b", "c")),
                "CredentialPack:${UUID.randomUUID()}" to "{not json".toByteArray(),
            ),
            undecryptable = setOf("CredentialPack:${UUID.randomUUID()}"),
        )

        val packs = runBlocking { CredentialPack.listPacks(storage) }

        assertEquals(setOf(good1, good2), packs.map { it.id }.toSet())
        assertEquals(2, packs.size)
    }

    @Test
    fun listPacksSkipsBadEntriesListedBeforeGoodOnes() {
        val good = UUID.randomUUID()
        val badJson = "CredentialPack:${UUID.randomUUID()}"
        val undecryptable = "CredentialPack:${UUID.randomUUID()}"
        val goodKey = "CredentialPack:$good"
        val storage = FakeStorage(
            entries = mutableMapOf(
                badJson to "{not json".toByteArray(),
                goodKey to packBytes(good, listOf("a")),
            ),
            undecryptable = setOf(undecryptable),
            listOrder = listOf(undecryptable, badJson, goodKey),
        )

        val packs = runBlocking { CredentialPack.listPacks(storage) }

        assertEquals(listOf(good), packs.map { it.id })
    }

    @Test
    fun listPacksPropagatesCancellation() {
        val storage = FakeStorage(listCancelled = true)

        assertThrows(CancellationException::class.java) {
            runBlocking { CredentialPack.listPacks(storage) }
        }
    }

    @Test
    fun listPacksFiltersByScope() {
        val unscoped = UUID.randomUUID()
        val scopedA = UUID.randomUUID()
        val scopedB = UUID.randomUUID()
        val storage = FakeStorage(
            entries = mutableMapOf(
                "CredentialPack:$unscoped" to packBytes(unscoped, listOf()),
                "user-a-CredentialPack:$scopedA" to packBytes(scopedA, listOf()),
                "user-b-CredentialPack:$scopedB" to packBytes(scopedB, listOf()),
                // Not a pack: must be ignored rather than parsed.
                UUID.randomUUID().toString() to "credential".toByteArray(),
            ),
            undecryptable = setOf("user-a-CredentialPack:${UUID.randomUUID()}"),
        )

        val unscopedPacks = runBlocking { CredentialPack.listPacks(storage) }
        val scopeAPacks = runBlocking { CredentialPack.listPacks(storage, "a") }
        val scopeBPacks = runBlocking { CredentialPack.listPacks(storage, "b") }

        assertEquals(listOf(unscoped), unscopedPacks.map { it.id })
        assertEquals(listOf(scopedA), scopeAPacks.map { it.id })
        assertEquals(listOf(scopedB), scopeBPacks.map { it.id })
    }

    @Test
    fun listPacksThrowsLoadingExceptionWhenListFails() {
        val storage = FakeStorage(listFails = true)

        assertThrows(LoadingException::class.java) {
            runBlocking { CredentialPack.listPacks(storage) }
        }
    }

    @Test
    fun loadMissingPackReturnsNull() {
        val storage = FakeStorage()

        assertNull(runBlocking { CredentialPack.load(storage, UUID.randomUUID()) })
    }

    @Test
    fun loadUndecryptablePackThrowsLoadingException() {
        val id = UUID.randomUUID()
        val storage = FakeStorage(undecryptable = setOf("CredentialPack:$id"))

        val e = assertThrows(LoadingException::class.java) {
            runBlocking { CredentialPack.load(storage, id) }
        }
        assertTrue(e.cause is StorageManagerException.CouldNotDecryptValue)
    }

    @Test
    fun loadMalformedPackThrowsLoadingException() {
        val id = UUID.randomUUID()
        val storage = FakeStorage(
            entries = mutableMapOf("CredentialPack:$id" to "{not json".toByteArray())
        )

        assertThrows(LoadingException::class.java) {
            runBlocking { CredentialPack.load(storage, id) }
        }
    }

    private fun parsedCredential(credentialId: String): ParsedCredential =
        mockk(relaxUnitFun = true) { every { id() } returns credentialId }

    @Test
    fun publicConstructorsHaveNoUnloadedCredentials() {
        val id = UUID.randomUUID()
        val pack = CredentialPack(id, mutableListOf(parsedCredential("a")))

        assertEquals(listOf("a"), pack.intoContents().credentials)
        assertEquals(listOf<String>(), CredentialPack().intoContents().credentials)
    }

    @Test
    fun contentsListLoadedThenUnloadedCredentialsWithoutDuplicates() {
        val id = UUID.randomUUID()
        val pack = CredentialPack(
            id,
            mutableListOf(parsedCredential("b"), parsedCredential("a")),
            listOf("d", "a", "c", "d"),
        )

        val contents = pack.intoContents()

        assertEquals(id, contents.id)
        assertEquals(listOf("b", "a", "d", "c"), contents.credentials)
        // The loaded list is unchanged: it shows the loaded credentials only.
        assertEquals(listOf("b", "a"), pack.list().map { it.id() })
    }

    @Test
    fun savedManifestKeepsUnloadedCredentials() {
        val id = UUID.randomUUID()
        val storage = FakeStorage()
        val pack = CredentialPack(id, mutableListOf(parsedCredential("a")), listOf("b", "a"))

        runBlocking { pack.intoContents().save(storage, "alice") }

        val saved = CredentialPackContents(storage.entries["user-alice-CredentialPack:$id"]!!)
        assertEquals(listOf("a", "b"), saved.credentials)
    }

    @Test
    fun wipeWipesEveryCredential() {
        val first = mockk<ParsedCredential>(relaxUnitFun = true) { every { id() } returns "a" }
        val second = mockk<ParsedCredential>(relaxUnitFun = true) { every { id() } returns "b" }
        val pack = CredentialPack(UUID.randomUUID(), mutableListOf(first, second))

        pack.wipe()

        verify(exactly = 1) { first.wipe() }
        verify(exactly = 1) { second.wipe() }
    }

    @Test
    fun removeUnscopedKeepsCredentialsThatAScopedPackUses() {
        val copy = UUID.randomUUID()
        val stale = UUID.randomUUID()
        val scoped = UUID.randomUUID()
        val storage = FakeStorage(
            mutableMapOf(
                "CredentialPack:$copy" to packBytes(copy, listOf("shared", "orphan")),
                "CredentialPack:$stale" to packBytes(stale, listOf("stale")),
                "user-a-CredentialPack:$scoped" to packBytes(scoped, listOf("shared")),
            )
        )
        val deleted = mutableListOf<String>()

        val removed = runBlocking { CredentialPack.removeUnscoped(storage) { deleted += it } }

        assertEquals(2, removed)
        assertEquals(listOf("orphan", "stale"), deleted.sorted())
        assertEquals(setOf("user-a-CredentialPack:$scoped"), storage.entries.keys)
    }

    @Test
    fun removeUnscopedKeepsEveryCredentialWhenAScopedPackCannotBeRead() {
        val copy = UUID.randomUUID()
        val scoped = UUID.randomUUID()
        val storage = FakeStorage(
            mutableMapOf("CredentialPack:$copy" to packBytes(copy, listOf("orphan"))),
            undecryptable = setOf("user-a-CredentialPack:$scoped"),
        )
        val deleted = mutableListOf<String>()

        val removed = runBlocking { CredentialPack.removeUnscoped(storage) { deleted += it } }

        assertEquals(1, removed)
        assertEquals(emptyList<String>(), deleted)
        assertTrue(storage.entries.isEmpty())
    }

    @Test
    fun removeUnscopedRemovesAnUnreadablePack() {
        val copy = UUID.randomUUID()
        val storage = FakeStorage(
            mutableMapOf("CredentialPack:$copy" to "not json".toByteArray())
        )

        val removed = runBlocking { CredentialPack.removeUnscoped(storage) { } }

        assertEquals(1, removed)
        assertTrue(storage.entries.isEmpty())
    }

    @Test
    fun removeKeepingSharedCredentialsKeepsTheCredentialsOfThePacksOfTheApp() {
        // DC API copies that share their credentials with the app's packs.
        val unscopedCopy = UUID.randomUUID()
        val scopedCopy = UUID.randomUUID()
        val unscoped = UUID.randomUUID()
        val scoped = UUID.randomUUID()
        val storage = FakeStorage(
            mutableMapOf(
                "user-dcapi-a-CredentialPack:$unscopedCopy" to
                    packBytes(unscopedCopy, listOf("unscoped", "orphan")),
                "user-dcapi-a-CredentialPack:$scopedCopy" to packBytes(scopedCopy, listOf("scoped")),
                "CredentialPack:$unscoped" to packBytes(unscoped, listOf("unscoped")),
                "user-a-CredentialPack:$scoped" to packBytes(scoped, listOf("scoped")),
            )
        )
        val deleted = mutableListOf<String>()

        val removed = runBlocking {
            CredentialPack.removeKeepingSharedCredentials(storage, "dcapi-a", emptySet()) {
                deleted += it
            }
        }

        assertEquals(2, removed)
        assertEquals(listOf("orphan"), deleted)
        assertEquals(
            setOf("CredentialPack:$unscoped", "user-a-CredentialPack:$scoped"),
            storage.entries.keys,
        )
    }

    @Test
    fun removeKeepingSharedCredentialsKeepsThePacksToKeep() {
        val kept = UUID.randomUUID()
        val stale = UUID.randomUUID()
        val storage = FakeStorage(
            mutableMapOf(
                "user-dcapi-a-CredentialPack:$kept" to packBytes(kept, listOf("shared", "kept")),
                "user-dcapi-a-CredentialPack:$stale" to packBytes(stale, listOf("shared", "stale")),
            )
        )
        val deleted = mutableListOf<String>()

        val removed = runBlocking {
            CredentialPack.removeKeepingSharedCredentials(storage, "dcapi-a", setOf(kept)) {
                deleted += it
            }
        }

        assertEquals(1, removed)
        assertEquals(listOf("stale"), deleted)
        assertEquals(setOf("user-dcapi-a-CredentialPack:$kept"), storage.entries.keys)
    }

    @Test
    fun removeKeepingSharedCredentialsKeepsEveryCredentialWhenAnotherPackCannotBeRead() {
        val copy = UUID.randomUUID()
        val unscoped = UUID.randomUUID()
        val storage = FakeStorage(
            mutableMapOf("user-dcapi-a-CredentialPack:$copy" to packBytes(copy, listOf("orphan"))),
            undecryptable = setOf("CredentialPack:$unscoped"),
        )
        val deleted = mutableListOf<String>()

        val removed = runBlocking {
            CredentialPack.removeKeepingSharedCredentials(storage, "dcapi-a", emptySet()) {
                deleted += it
            }
        }

        assertEquals(1, removed)
        assertEquals(emptyList<String>(), deleted)
        assertTrue(storage.entries.isEmpty())
    }

    // Credentials that could not be loaded: what the app sees, and cleanup.

    /**
     * A VdcCollection for the ids in [StoredPack]: "good" loads; "undecryptable" and "garbled"
     * have stored bytes that cannot be decrypted or decoded; "unparseable" decodes but does not
     * parse; "unavailable" fails to read while [unavailable] holds it, then loads.
     */
    private class StoredPack {
        val good = UUID.randomUUID().toString()
        val undecryptable = UUID.randomUUID().toString()
        val garbled = UUID.randomUUID().toString()
        val unparseable = UUID.randomUUID().toString()
        val unavailable = UUID.randomUUID().toString()
        val packId: UUID = UUID.randomUUID()
        val ids = listOf(good, undecryptable, garbled, unparseable, unavailable)
        val deleted = mutableListOf<String>()
        /** Ids stored again with a good credential since the load. */
        val storedAgain = mutableSetOf<String>()
        var unavailableNow = true

        private fun stored(id: String, payload: String) =
            Credential(id, CredentialFormat.JwtVcJson, "VehicleTitleCredential", payload.toByteArray(), null)

        private fun lookup(id: String): Credential? = when (id) {
            in deleted -> null
            in storedAgain -> stored(id, "good")
            good -> stored(id, "good")
            undecryptable -> throw VdcCollectionException.LoadFailed(StorageManagerException.CouldNotDecryptValue())
            garbled -> throw VdcCollectionException.DeserializeFailed()
            unparseable -> stored(id, "bad")
            unavailable -> if (unavailableNow) {
                throw VdcCollectionException.LoadFailed(StorageManagerException.InternalException())
            } else {
                stored(id, "good")
            }
            else -> null
        }

        val vdcCollection: VdcCollection = mockk()

        init {
            coEvery { vdcCollection.get(any()) } answers { lookup(firstArg()) }
            coEvery { vdcCollection.delete(any()) } answers { deleted.add(firstArg()); Unit }
        }
    }

    /** Parses only "good" payloads. Returns the credentials it parsed, in order. */
    private fun mockParsing(): List<ParsedCredential> {
        val parsed = mutableListOf<ParsedCredential>()
        mockkObject(ParsedCredential.Companion)
        every { ParsedCredential.parseFromCredential(any()) } answers {
            val credential = firstArg<Credential>()
            if (credential.payload.decodeToString() != "good") {
                throw CredentialDecodingException.JwtVc(mockk())
            }
            parsedCredential(credential.id).also { parsed.add(it) }
        }
        return parsed
    }

    private suspend fun loadStored(storage: FakeStorage, stored: StoredPack): CredentialPack =
        CredentialPackContents(storage.entries["user-alice-CredentialPack:${stored.packId}"]!!)
            .load(stored.vdcCollection)

    @Test
    fun partiallyLoadedPackReportsUnloadedCredentials() = runBlocking {
        mockParsing()
        val stored = StoredPack()
        val storage = FakeStorage(
            entries = mutableMapOf("user-alice-CredentialPack:${stored.packId}" to packBytes(stored.packId, stored.ids))
        )

        val pack = loadStored(storage, stored)

        assertEquals(listOf(stored.good), pack.list().map { it.id() })
        assertTrue(pack.hasUnloadedCredentials)
        assertEquals(
            listOf(stored.undecryptable, stored.garbled, stored.unparseable, stored.unavailable),
            pack.unloadedCredentialIds
        )
    }

    @Test
    fun unloadedCredentialIdsHaveNoDuplicatesAndNoLoadedIds() {
        val pack = CredentialPack(UUID.randomUUID(), mutableListOf(parsedCredential("a")), listOf("b", "a", "b"))

        assertEquals(listOf("b"), pack.unloadedCredentialIds)
        assertFalse(CredentialPack().hasUnloadedCredentials)
        assertFalse(CredentialPack(UUID.randomUUID(), mutableListOf(parsedCredential("a"))).hasUnloadedCredentials)
    }

    @Test
    fun removeUnloadedCredentialsDropsBrokenOnesAndKeepsTheRest() = runBlocking {
        mockParsing()
        val stored = StoredPack()
        val storage = FakeStorage(
            entries = mutableMapOf("user-alice-CredentialPack:${stored.packId}" to packBytes(stored.packId, stored.ids))
        )
        val pack = loadStored(storage, stored)

        val removed = pack.removeUnloadedCredentials(
            storage, stored.vdcCollection, pack.unloadedCredentialIds, "alice"
        )

        // A read that fails without reading the stored bytes may pass later, so it is kept.
        assertEquals(listOf(stored.undecryptable, stored.garbled, stored.unparseable), removed)
        assertEquals(listOf(stored.unavailable), pack.unloadedCredentialIds)
        assertEquals(listOf(stored.undecryptable, stored.garbled, stored.unparseable), stored.deleted)
        coVerify(exactly = 0) { stored.vdcCollection.delete(stored.good) }
        coVerify(exactly = 0) { stored.vdcCollection.delete(stored.unavailable) }

        val saved = CredentialPackContents(storage.entries["user-alice-CredentialPack:${stored.packId}"]!!)
        assertEquals(listOf(stored.good, stored.unavailable), saved.credentials)

        // Once the storage is available, a reload shows a clean pack.
        stored.unavailableNow = false
        val reloaded = loadStored(storage, stored)
        assertEquals(listOf(stored.good, stored.unavailable), reloaded.list().map { it.id() })
        assertFalse(reloaded.hasUnloadedCredentials)
    }

    @Test
    fun removeUnloadedCredentialsOnlyTouchesRequestedUnloadedIds() = runBlocking {
        mockParsing()
        val stored = StoredPack()
        val original = packBytes(stored.packId, stored.ids)
        val storage = FakeStorage(entries = mutableMapOf("user-alice-CredentialPack:${stored.packId}" to original))
        val pack = loadStored(storage, stored)

        val removed = pack.removeUnloadedCredentials(
            storage, stored.vdcCollection, listOf(stored.good, UUID.randomUUID().toString()), "alice"
        )
        assertEquals(listOf<String>(), removed)
        assertTrue(stored.deleted.isEmpty())
        assertSame(original, storage.entries["user-alice-CredentialPack:${stored.packId}"])

        val onlyOne = pack.removeUnloadedCredentials(
            storage, stored.vdcCollection, listOf(stored.garbled), "alice"
        )
        assertEquals(listOf(stored.garbled), onlyOne)
        assertEquals(listOf(stored.undecryptable, stored.unparseable, stored.unavailable), pack.unloadedCredentialIds)
    }

    @Test
    fun removeUnloadedCredentialsKeepsOneThatLoadsNow() = runBlocking {
        mockParsing()
        val stored = StoredPack()
        val storage = FakeStorage(
            entries = mutableMapOf("user-alice-CredentialPack:${stored.packId}" to packBytes(stored.packId, stored.ids))
        )
        val pack = loadStored(storage, stored)
        stored.unavailableNow = false

        val removed = pack.removeUnloadedCredentials(
            storage, stored.vdcCollection, listOf(stored.unavailable), "alice"
        )

        assertEquals(listOf<String>(), removed)
        assertEquals(listOf(stored.unavailable), pack.unloadedCredentialIds.filter { it == stored.unavailable })
        assertTrue(stored.deleted.isEmpty())
    }

    @Test
    fun removeUnloadedCredentialsLeavesPackUnchangedWhenSaveFails() = runBlocking {
        mockParsing()
        val stored = StoredPack()
        val entries = mutableMapOf("user-alice-CredentialPack:${stored.packId}" to packBytes(stored.packId, stored.ids))
        val pack = loadStored(FakeStorage(entries = entries), stored)
        val before = pack.unloadedCredentialIds

        assertThrows(SavingException::class.java) {
            runBlocking {
                pack.removeUnloadedCredentials(
                    FakeStorage(entries = entries, addFails = true), stored.vdcCollection, before, "alice"
                )
            }
        }

        assertEquals(before, pack.unloadedCredentialIds)
        assertTrue(stored.deleted.isEmpty())
    }

    @Test
    fun unreadablePacksAreListedAndOnlyBrokenOnesRemoved() = runBlocking {
        val good = UUID.randomUUID()
        val undecryptable = UUID.randomUUID()
        val notJson = UUID.randomUUID()
        val unavailable = UUID.randomUUID()
        val storage = FakeStorage(
            entries = mutableMapOf(
                "CredentialPack:$good" to packBytes(good, listOf()),
                "CredentialPack:$notJson" to "{not json".toByteArray(),
                "user-alice-CredentialPack:${UUID.randomUUID()}" to "{not json".toByteArray(),
            ),
            undecryptable = setOf("CredentialPack:$undecryptable"),
            unavailable = mutableSetOf("CredentialPack:$unavailable"),
        )

        val unreadable = CredentialPack.listUnreadablePacks(storage)
        assertEquals(
            setOf(undecryptable, notJson, unavailable).map { it.toString() }.toSet(),
            unreadable.toSet()
        )
        assertEquals(1, CredentialPack.listUnreadablePacks(storage, "alice").size)

        assertTrue(CredentialPack.removeUnreadablePack(storage, notJson.toString()))
        assertFalse(storage.entries.containsKey("CredentialPack:$notJson"))
        assertFalse(CredentialPack.removeUnreadablePack(storage, unavailable.toString()))
        assertFalse(CredentialPack.removeUnreadablePack(storage, good.toString()))
        assertTrue(storage.entries.containsKey("CredentialPack:$good"))
        assertFalse(CredentialPack.removeUnreadablePack(storage, UUID.randomUUID().toString()))
        assertTrue(CredentialPack.removeUnreadablePack(storage, undecryptable.toString()))
    }

    @Test
    fun removeUnloadedCredentialsDoesNotStoreUnsavedChanges() = runBlocking {
        mockParsing()
        every { ParsedCredential.newJwtVcJson(any()) } returns parsedCredential("unsaved")
        val stored = StoredPack()
        val key = "user-alice-CredentialPack:${stored.packId}"
        val storage = FakeStorage(entries = mutableMapOf(key to packBytes(stored.packId, stored.ids)))
        val pack = loadStored(storage, stored)
        pack.addJwtVc(mockk())

        pack.removeUnloadedCredentials(storage, stored.vdcCollection, listOf(stored.garbled), "alice")

        // The stored pack loses the removed id only: it does not list a credential that was never saved.
        assertEquals(stored.ids - stored.garbled, CredentialPackContents(storage.entries[key]!!).credentials)
        assertEquals(listOf(stored.good), loadStored(storage, stored).list().map { it.id() })
        // The pack in memory keeps its unsaved credential.
        assertEquals(listOf(stored.good, "unsaved"), pack.list().map { it.id() })
    }

    @Test
    fun removeUnloadedCredentialsKeepsIdsSavedSinceTheLoad() = runBlocking {
        mockParsing()
        val stored = StoredPack()
        val key = "user-alice-CredentialPack:${stored.packId}"
        val storage = FakeStorage(entries = mutableMapOf(key to packBytes(stored.packId, stored.ids)))
        val pack = loadStored(storage, stored)
        val savedLater = UUID.randomUUID().toString()
        storage.entries[key] = packBytes(stored.packId, stored.ids + savedLater)

        pack.removeUnloadedCredentials(storage, stored.vdcCollection, listOf(stored.garbled), "alice")

        assertEquals(
            stored.ids - stored.garbled + savedLater,
            CredentialPackContents(storage.entries[key]!!).credentials
        )
    }

    @Test
    fun removeUnloadedCredentialsThrowsWhenThePackIsNoLongerStored() = runBlocking {
        mockParsing()
        val stored = StoredPack()
        val key = "user-alice-CredentialPack:${stored.packId}"
        val storage = FakeStorage(entries = mutableMapOf(key to packBytes(stored.packId, stored.ids)))
        val pack = loadStored(storage, stored)
        val before = pack.unloadedCredentialIds
        storage.entries.remove(key)

        assertThrows(SavingException::class.java) {
            runBlocking {
                pack.removeUnloadedCredentials(storage, stored.vdcCollection, before, "alice")
            }
        }

        assertFalse(storage.entries.containsKey(key))
        assertEquals(before, pack.unloadedCredentialIds)
        assertTrue(stored.deleted.isEmpty())
    }

    @Test
    fun removeUnloadedCredentialsWipesACredentialItParsesAgain() = runBlocking {
        val parsed = mockParsing()
        val stored = StoredPack()
        val storage = FakeStorage(
            entries = mutableMapOf("user-alice-CredentialPack:${stored.packId}" to packBytes(stored.packId, stored.ids))
        )
        val pack = loadStored(storage, stored)
        stored.unavailableNow = false

        pack.removeUnloadedCredentials(storage, stored.vdcCollection, listOf(stored.unavailable), "alice")

        val reparsed = parsed.last()
        assertEquals(stored.unavailable, reparsed.id())
        verify(exactly = 1) { reparsed.wipe() }
    }

    @Test
    fun removeUnloadedCredentialsKeepsACredentialStoredAgainBeforeTheDelete() = runBlocking {
        mockParsing()
        val stored = StoredPack()
        val key = "user-alice-CredentialPack:${stored.packId}"
        // A good credential is stored under the broken id while the cleanup saves the pack.
        val storage = FakeStorage(
            entries = mutableMapOf(key to packBytes(stored.packId, stored.ids)),
            onAdd = { stored.storedAgain.add(stored.garbled) },
        )
        val pack = loadStored(storage, stored)

        pack.removeUnloadedCredentials(storage, stored.vdcCollection, listOf(stored.garbled), "alice")

        assertTrue(stored.deleted.isEmpty())
    }

    @Test
    fun removeUnloadedCredentialsLogsADeleteThatLeavesTheEntry() = runBlocking {
        val log = mockAndroidLog()
        mockParsing()
        val stored = StoredPack()
        coEvery { stored.vdcCollection.delete(any()) } returns Unit
        val key = "user-alice-CredentialPack:${stored.packId}"
        val storage = FakeStorage(entries = mutableMapOf(key to packBytes(stored.packId, stored.ids)))
        val pack = loadStored(storage, stored)

        val removed = pack.removeUnloadedCredentials(storage, stored.vdcCollection, listOf(stored.garbled), "alice")

        assertEquals(listOf(stored.garbled), removed)
        assertEquals(1, log.count { it.contains("a credential is still stored after removing it") })
    }

    @Test
    fun removeUnreadablePackOnlyReadsListedPacks() = runBlocking {
        val bad = UUID.randomUUID()
        val unlisted = "CredentialPack:$bad/../$bad"
        val storage = FakeStorage(
            entries = mutableMapOf(
                "CredentialPack:$bad" to "{not json".toByteArray(),
                unlisted to "{not json".toByteArray(),
            ),
            listOrder = listOf("CredentialPack:$bad"),
        )

        assertFalse(CredentialPack.removeUnreadablePack(storage, "$bad/../$bad"))
        assertTrue(storage.entries.containsKey(unlisted))
        assertFalse(unlisted in storage.gets)
        assertTrue(CredentialPack.removeUnreadablePack(storage, bad.toString()))
    }

    @Test
    fun removeUnreadablePackThrowsWhenThePackIsStillStored() = runBlocking {
        val bad = UUID.randomUUID()
        val storage = FakeStorage(
            entries = mutableMapOf("CredentialPack:$bad" to "{not json".toByteArray()),
            removeIgnored = true,
        )

        assertThrows(SavingException::class.java) {
            runBlocking { CredentialPack.removeUnreadablePack(storage, bad.toString()) }
        }
        Unit
    }
}
