import SpruceIDMobileSdkRs
import XCTest

@testable import MobileSdk

/// In-memory `StorageManagerInterface` that can be told to fail on `get` for some keys,
/// to list keys it does not hold, or to fail `list()` altogether.
private final class FakeStorageManager: StorageManagerInterface, @unchecked Sendable {
    struct InjectedError: Error {}

    private let lock = NSLock()
    private var keys: [Key] = []
    private var values: [Key: Value] = [:]
    private var getErrors: [Key: Error] = [:]
    private var listError: Error?
    private var removeIgnored = false
    private var gotKeys: [Key] = []
    private var addHook: ((Key) -> Void)?

    private func sync<T>(_ body: () throws -> T) rethrows -> T {
        lock.lock()
        defer { lock.unlock() }
        return try body()
    }

    func add(key: Key, value: Value) async throws {
        try sync {
            if let storedAddError {
                throw storedAddError
            }
            if values[key] == nil {
                keys.append(key)
            }
            values[key] = value
        }
        sync { addHook }?(key)
    }

    /// Calls `hook` after each `add`, to change the storage between two steps of an operation.
    func afterAdd(_ hook: @escaping (Key) -> Void) {
        sync { addHook = hook }
    }

    func get(key: Key) async throws -> Value? {
        try sync {
            gotKeys.append(key)
            if let error = getErrors[key] {
                throw error
            }
            return values[key]
        }
    }

    func list() async throws -> [Key] {
        try sync {
            if let listError {
                throw listError
            }
            return keys
        }
    }

    func remove(key: Key) async throws {
        sync {
            if removeIgnored { return }
            keys.removeAll { $0 == key }
            values[key] = nil
        }
    }

    /// Makes `remove` return without removing, as a storage whose delete fails quietly.
    func ignoreRemove() {
        sync { removeIgnored = true }
    }

    /// Stores `value` under `key` without listing it.
    func addUnlisted(key: Key, value: Value) {
        sync { values[key] = value }
    }

    /// The keys `get` was called with, in order.
    var gets: [Key] {
        sync { gotKeys }
    }

    /// Lists `key`, but makes `get` throw `error` for it.
    func addFailingGet(key: Key, error: Error = InjectedError()) {
        sync {
            keys.append(key)
            getErrors[key] = error
        }
    }

    /// Makes `get` throw for a key that is already stored, without changing what is listed.
    func failGet(key: Key, error: Error = InjectedError()) {
        sync { getErrors[key] = error }
    }

    /// Makes `get` read a key normally again.
    func restoreGet(key: Key) {
        sync { getErrors[key] = nil }
    }

    func value(key: Key) -> Value? {
        sync { values[key] }
    }

    /// Makes `add` throw.
    var addError: Error? {
        get { sync { storedAddError } }
        set { sync { storedAddError = newValue } }
    }
    private var storedAddError: Error?

    func contains(key: Key) -> Bool {
        sync { keys.contains(key) }
    }

    /// Lists `key`, but makes `get` return nil for it.
    func addListedOnly(key: Key) {
        sync { keys.append(key) }
    }

    func failList(with error: Error) {
        sync { listError = error }
    }
}

final class CredentialPackLoadingTests: XCTestCase {
    // A JWT VC (`rust/tests/examples/vvt.jwt`). Parsing does not verify the signature.
    // swiftlint:disable:next line_length
    private let jwtVc = "eyJhbGciOiJFUzI1NiIsImtpZCI6ImRpZDp3ZWI6cWEub3BlbmNyZWQub3JnI3pEbmFleVU5Z2lIS1FYQVhZcTFjNWMyWE5XOGtRUGExWjN1TGM5NEtLQ05Hem5UYTMifQ.eyJpc3MiOiJkaWQ6d2ViOnFhLm9wZW5jcmVkLm9yZyIsImp0aSI6InVybjp1dWlkOjg2N2NiY2RiLWE5MGQtNDQxNy1iNWRlLTI1OGMzOGViN2ZhMSIsIm5iZiI6MTcyMzMxMDkyMywiZXhwIjoxNzU0ODQ2OTIzLCJ2YyI6eyJAY29udGV4dCI6WyJodHRwczovL3d3dy53My5vcmcvMjAxOC9jcmVkZW50aWFscy92MSIsImh0dHBzOi8vdzNpZC5vcmcvdnZ0L3YxcmMyIl0sInR5cGUiOlsiVmVyaWZpYWJsZUNyZWRlbnRpYWwiLCJWZWhpY2xlVGl0bGVDcmVkZW50aWFsIl0sImlkIjoidXJuOnV1aWQ6ODY3Y2JjZGItYTkwZC00NDE3LWI1ZGUtMjU4YzM4ZWI3ZmExIiwiaXNzdWFuY2VEYXRlIjoiMjAyNC0wOC0xMFQxNzoyODo0M1oiLCJleHBpcmF0aW9uRGF0ZSI6IjIwMjUtMDgtMTBUMTc6Mjg6NDNaIiwiY3JlZGVudGlhbFN1YmplY3QiOnsidHlwZSI6IlZlaGljbGVUaXRsZSIsIm93bmVyIjpbeyJ0eXBlIjoiUGVyc29uIiwibmFtZSI6IlRFU1RNT0UgTklORVRIUkVFIiwiaGFzQ2VydGlmaWNhdGlvbiI6eyJ0eXBlIjoiQ2VydGlmaWNhdGlvbiIsImFib3V0IjoiRHJpdmVyJ3MgTGljZW5zZSBOdW1iZXIiLCJjZXJ0aWZpY2F0aW9uSWRlbnRpZmljYXRpb24iOiJJODg4MjY5MyJ9fV0sInZlaGljbGUiOnsidHlwZSI6IlZlaGljbGUiLCJ2ZWhpY2xlSWRlbnRpZmljYXRpb25OdW1iZXIiOiJNVVkzVkdGNjRTQlg0Njg1NiJ9LCJwcm92ZW5hbmNlUmVzb3VyY2UiOiJodHRwczovL2NhZG1pdW0tdWF0LmRtdi5jYS5nb3YvZ3FsIzI1MjY2MzgifSwiaXNzdWVyIjoiZGlkOndlYjpxYS5vcGVuY3JlZC5vcmcifX0.6wSNhBWUcq9o0BfHTKQV-emmcVhYD40-vcBGOyYxFh63rsvdhfTf-Z_nOZehohPnYl1djII92MlwX9fdYciYxQ"

    private func savePack(
        _ storage: FakeStorageManager,
        credentials: [Uuid] = [],
        scope: String? = nil
    ) async throws -> UUID {
        let contents = CredentialPackContents(id: UUID(), credentials: credentials)
        try await contents.save(storageManager: storage, scope: scope)
        return contents.id
    }

    private func key(scope: String?) -> String {
        CredentialPackContents.storageKey(id: UUID(), scope: scope)
    }

    // MARK: - CredentialPackContents.list

    func testListSkipsBadEntriesBeforeAndAfterGoodOnes() async throws {
        let storage = FakeStorageManager()
        storage.addFailingGet(key: key(scope: nil))
        let first = try await savePack(storage)
        try await storage.add(key: key(scope: nil), value: Data("not json".utf8))
        let second = try await savePack(storage)
        try await storage.add(key: key(scope: nil), value: Data(#"{"id":"not-a-uuid","credentials":[]}"#.utf8))
        storage.addListedOnly(key: key(scope: nil))

        let packs = try await CredentialPackContents.list(storageManager: storage)

        XCTAssertEqual(packs.map(\.id), [first, second])
    }

    func testListOnlyBadEntriesReturnsEmpty() async throws {
        let storage = FakeStorageManager()
        storage.addFailingGet(key: key(scope: "alice"))
        storage.addListedOnly(key: key(scope: "alice"))

        let packs = try await CredentialPackContents.list(storageManager: storage, scope: "alice")

        XCTAssertTrue(packs.isEmpty)
    }

    func testListFiltersByScope() async throws {
        let storage = FakeStorageManager()
        let unscoped = try await savePack(storage)
        storage.addFailingGet(key: key(scope: "alice"))
        let alice = try await savePack(storage, scope: "alice")
        try await storage.add(key: key(scope: "alice"), value: Data("not json".utf8))
        let bob = try await savePack(storage, scope: "bob")
        try await storage.add(key: "unrelated", value: Data("not json".utf8))

        let unscopedPacks = try await CredentialPackContents.list(storageManager: storage)
        let alicePacks = try await CredentialPackContents.list(storageManager: storage, scope: "alice")
        let bobPacks = try await CredentialPackContents.list(storageManager: storage, scope: "bob")

        XCTAssertEqual(unscopedPacks.map(\.id), [unscoped])
        XCTAssertEqual(alicePacks.map(\.id), [alice])
        XCTAssertEqual(bobPacks.map(\.id), [bob])
    }

    func testListFailureThrowsListing() async throws {
        let storage = FakeStorageManager()
        _ = try await savePack(storage)
        storage.failList(with: FakeStorageManager.InjectedError())

        do {
            _ = try await CredentialPackContents.list(storageManager: storage)
            XCTFail("expected list to throw")
        } catch CredentialPackError.listing(let reason) {
            XCTAssertTrue(reason is FakeStorageManager.InjectedError)
        }
    }

    func testListRethrowsCancellation() async throws {
        let storage = FakeStorageManager()
        storage.failList(with: CancellationError())

        do {
            _ = try await CredentialPackContents.list(storageManager: storage)
            XCTFail("expected list to throw")
        } catch is CancellationError {
            // Expected: cancellation is not wrapped in CredentialPackError.listing.
        }
    }

    func testListFailureInCancelledTaskThrowsCancellation() async throws {
        let storage = FakeStorageManager()
        storage.failList(with: FakeStorageManager.InjectedError())

        let task = Task {
            withUnsafeCurrentTask { $0?.cancel() }
            return try await CredentialPackContents.list(storageManager: storage)
        }

        do {
            _ = try await task.value
            XCTFail("expected list to throw")
        } catch is CancellationError {
            // Expected: a list failure in a cancelled task surfaces as the cancellation.
        }
    }

    // MARK: - CredentialPack.loadAll

    func testLoadAllSkipsMissingCredentialAndLoadsOtherPacks() async throws {
        let storage = FakeStorageManager()
        let broken = try await savePack(storage, credentials: [UUID().uuidString])
        let empty = try await savePack(storage)
        storage.addFailingGet(key: key(scope: nil))

        let packs = try await CredentialPack.loadAll(storageManager: storage)

        XCTAssertEqual(packs.map(\.id), [broken, empty])
        XCTAssertTrue(packs.allSatisfy { $0.list().isEmpty })
    }

    func testLoadAllKeepsGoodCredentialAndSkipsMissingAndUnparseableOnes() async throws {
        let storage = FakeStorageManager()
        let vdcCollection = VdcCollection(engine: storage)

        let good = ParsedCredential.newJwtVcJson(jwtVc: try JwtVc.newFromCompactJws(jws: jwtVc))
        try await vdcCollection.add(credential: try good.intoGenericForm())

        let unparseableId = UUID().uuidString
        try await vdcCollection.add(
            credential: Credential(
                id: unparseableId,
                format: .jwtVcJson,
                type: "VehicleTitleCredential",
                payload: Data("not a jws".utf8),
                keyAlias: nil
            )
        )

        let pack = try await savePack(
            storage,
            credentials: [UUID().uuidString, good.id(), unparseableId],
            scope: "alice"
        )
        let other = try await savePack(storage, scope: "alice")

        let packs = try await CredentialPack.loadAll(storageManager: storage, scope: "alice")

        XCTAssertEqual(packs.map(\.id), [pack, other])
        XCTAssertEqual(packs.first?.list().map { $0.id() }, [good.id()])

        // Loading one pack skips the same credentials.
        let single = try await CredentialPack.load(storageManager: storage, id: pack, scope: "alice")
        XCTAssertEqual(single?.list().map { $0.id() }, [good.id()])
    }

    func testLoadSinglePackStillThrowsOnBadContents() async throws {
        let storage = FakeStorageManager()
        let id = UUID()
        try await storage.add(
            key: CredentialPackContents.storageKey(id: id, scope: nil),
            value: Data("not json".utf8)
        )

        do {
            _ = try await CredentialPack.load(storageManager: storage, id: id)
            XCTFail("expected load to throw")
        } catch CredentialPackError.contentsNotJSON {
            // Expected.
        }

        let missing = try await CredentialPack.load(storageManager: storage, id: UUID())
        XCTAssertNil(missing)
    }

    // MARK: - Credentials that could not be loaded

    /// The VdcCollection's storage key for a credential (`rust/src/vdc_collection.rs`).
    private func credentialKey(_ id: Uuid) -> Key {
        "Credential.\(id.lowercased())"
    }

    private struct StoredPack {
        let pack: UUID
        let good: Uuid
        let throwing: Uuid
        let unparseable: Uuid
    }

    /// Stores a good credential, one whose `get` throws, and one that does not parse, then a
    /// pack listing an absent credential and those three.
    private func savePackWithBadCredentials(_ storage: FakeStorageManager) async throws -> StoredPack {
        let vdcCollection = VdcCollection(engine: storage)

        let good = ParsedCredential.newJwtVcJson(jwtVc: try JwtVc.newFromCompactJws(jws: jwtVc))
        try await vdcCollection.add(credential: try good.intoGenericForm())

        let throwing = UUID().uuidString
        try await vdcCollection.add(
            credential: Credential(
                id: throwing,
                format: .jwtVcJson,
                type: "VehicleTitleCredential",
                payload: Data(jwtVc.utf8),
                keyAlias: nil
            )
        )
        storage.failGet(key: credentialKey(throwing))

        let unparseable = UUID().uuidString
        try await vdcCollection.add(
            credential: Credential(
                id: unparseable,
                format: .jwtVcJson,
                type: "VehicleTitleCredential",
                payload: Data("not a jws".utf8),
                keyAlias: nil
            )
        )

        let pack = try await savePack(
            storage,
            credentials: [UUID().uuidString, good.id(), throwing, unparseable],
            scope: "alice"
        )
        return StoredPack(pack: pack, good: good.id(), throwing: throwing, unparseable: unparseable)
    }

    func testSaveKeepsCredentialsThatCouldNotBeLoaded() async throws {
        let storage = FakeStorageManager()
        let stored = try await savePackWithBadCredentials(storage)

        let packs = try await CredentialPack.loadAll(storageManager: storage, scope: "alice")
        XCTAssertEqual(packs.map(\.id), [stored.pack])
        XCTAssertEqual(packs.first?.list().map { $0.id() }, [stored.good])

        try await packs.first?.save(storageManager: storage, scope: "alice")

        let contents = try await CredentialPackContents.list(storageManager: storage, scope: "alice")
        XCTAssertEqual(contents.map(\.id), [stored.pack])
        // The absent credential is dropped; the others stay, loaded first.
        XCTAssertEqual(contents.first?.credentials, [stored.good, stored.throwing, stored.unparseable])
    }

    func testRemoveDeletesCredentialsThatCouldNotBeLoaded() async throws {
        let storage = FakeStorageManager()
        let stored = try await savePackWithBadCredentials(storage)

        let pack = try await CredentialPack.load(storageManager: storage, id: stored.pack, scope: "alice")
        try await pack?.remove(storageManager: storage, scope: "alice")

        for credential in [stored.good, stored.throwing, stored.unparseable] {
            XCTAssertFalse(storage.contains(key: credentialKey(credential)), "credential '\(credential)' not removed")
        }
        XCTAssertFalse(storage.contains(key: CredentialPackContents.storageKey(id: stored.pack, scope: "alice")))
    }

    func testSaveListsUnloadedCredentialsAfterLoadedOnesWithoutDuplicates() async throws {
        let storage = FakeStorageManager()
        let good = ParsedCredential.newJwtVcJson(jwtVc: try JwtVc.newFromCompactJws(jws: jwtVc))
        let unloaded = UUID().uuidString
        let pack = CredentialPack(
            id: UUID(),
            credentials: [good],
            unloadedCredentialIds: [unloaded, good.id(), unloaded]
        )

        try await pack.save(storageManager: storage)

        let contents = try await CredentialPackContents.list(storageManager: storage)
        XCTAssertEqual(contents.first?.credentials, [good.id(), unloaded])
        // Only the loaded credential is written to the VdcCollection.
        XCTAssertTrue(storage.contains(key: credentialKey(good.id())))
        XCTAssertFalse(storage.contains(key: credentialKey(unloaded)))
    }

    // MARK: - Partial loads and cleanup

    /// A pack listing a good credential, one whose read fails without reading the bytes
    /// (`throwing`, as a locked device), one that does not parse, one whose stored bytes do not
    /// decode, and one whose stored value cannot be decrypted.
    private struct PartialPack {
        let stored: StoredPack
        let garbled: Uuid
        let undecryptable: Uuid
    }

    private func savePartialPack(_ storage: FakeStorageManager) async throws -> PartialPack {
        let stored = try await savePackWithBadCredentials(storage)
        let garbled = UUID().uuidString
        try await storage.add(key: credentialKey(garbled), value: Data("not cbor".utf8))
        let undecryptable = UUID().uuidString
        try await storage.add(key: credentialKey(undecryptable), value: Data("sealed".utf8))
        storage.failGet(key: credentialKey(undecryptable), error: StorageManagerError.CouldNotDecryptValue)
        let contents = try await CredentialPackContents.list(storageManager: storage, scope: "alice")
        let ids = try XCTUnwrap(contents.first).credentials + [garbled, undecryptable]
        try await CredentialPackContents(id: stored.pack, credentials: ids)
            .save(storageManager: storage, scope: "alice")
        return PartialPack(stored: stored, garbled: garbled, undecryptable: undecryptable)
    }

    private func load(_ storage: FakeStorageManager, _ pack: UUID) async throws -> CredentialPack {
        let loaded = try await CredentialPack.load(storageManager: storage, id: pack, scope: "alice")
        return try XCTUnwrap(loaded)
    }

    func testPartiallyLoadedPackReportsUnloadedCredentials() async throws {
        let storage = FakeStorageManager()
        let partial = try await savePartialPack(storage)
        let stored = partial.stored

        let pack = try await load(storage, stored.pack)

        XCTAssertEqual(pack.list().map { $0.id() }, [stored.good])
        XCTAssertTrue(pack.hasUnloadedCredentials)
        XCTAssertEqual(
            pack.unloadedCredentialIds,
            [stored.throwing, stored.unparseable, partial.garbled, partial.undecryptable]
        )
        let all = try await CredentialPack.loadAll(storageManager: storage, scope: "alice")
        XCTAssertEqual(all.first?.unloadedCredentialIds, pack.unloadedCredentialIds)
    }

    func testUnloadedCredentialIdsHaveNoDuplicatesAndNoLoadedIds() throws {
        let good = ParsedCredential.newJwtVcJson(jwtVc: try JwtVc.newFromCompactJws(jws: jwtVc))
        let other = UUID().uuidString
        let pack = CredentialPack(id: UUID(), credentials: [good], unloadedCredentialIds: [other, good.id(), other])

        XCTAssertEqual(pack.unloadedCredentialIds, [other])
        XCTAssertFalse(CredentialPack().hasUnloadedCredentials)
        XCTAssertFalse(CredentialPack(id: UUID(), credentials: [good]).hasUnloadedCredentials)
    }

    func testRemoveUnloadedCredentialsDropsBrokenOnesAndKeepsTheRest() async throws {
        let storage = FakeStorageManager()
        let partial = try await savePartialPack(storage)
        let stored = partial.stored
        let pack = try await load(storage, stored.pack)
        let before = try await CredentialPackContents.list(storageManager: storage, scope: "alice")
        let storedIds = try XCTUnwrap(before.first).credentials

        let removed = try await pack.removeUnloadedCredentials(
            storageManager: storage,
            credentialIds: pack.unloadedCredentialIds,
            scope: "alice"
        )

        // A read that fails without reading the stored bytes may pass later, so it is kept.
        XCTAssertEqual(removed, [stored.unparseable, partial.garbled, partial.undecryptable])
        XCTAssertEqual(pack.unloadedCredentialIds, [stored.throwing])
        for credential in removed {
            XCTAssertFalse(storage.contains(key: credentialKey(credential)), "credential '\(credential)' not removed")
        }
        XCTAssertTrue(storage.contains(key: credentialKey(stored.good)))
        XCTAssertTrue(storage.contains(key: credentialKey(stored.throwing)))
        let contents = try await CredentialPackContents.list(storageManager: storage, scope: "alice")
        // Only the removed ids leave the stored pack. The id with no entry at all was never in
        // unloadedCredentialIds, so it stays, and a load drops it as before.
        XCTAssertEqual(contents.first?.credentials, storedIds.filter { !removed.contains($0) })
        XCTAssertEqual(Array(storedIds.filter { !removed.contains($0) }.dropFirst()), [stored.good, stored.throwing])

        // Once the storage is available, a reload shows a clean pack.
        storage.restoreGet(key: credentialKey(stored.throwing))
        let reloaded = try await load(storage, stored.pack)
        XCTAssertEqual(
            reloaded.list().map { $0.id().lowercased() },
            [stored.good, stored.throwing].map { $0.lowercased() }
        )
        XCTAssertFalse(reloaded.hasUnloadedCredentials)
    }

    func testRemoveUnloadedCredentialsOnlyTouchesRequestedUnloadedIds() async throws {
        let storage = FakeStorageManager()
        let partial = try await savePartialPack(storage)
        let stored = partial.stored
        let pack = try await load(storage, stored.pack)
        let key = CredentialPackContents.storageKey(id: stored.pack, scope: "alice")
        let saved = storage.value(key: key)

        let none = try await pack.removeUnloadedCredentials(
            storageManager: storage,
            credentialIds: [stored.good, UUID().uuidString],
            scope: "alice"
        )
        XCTAssertEqual(none, [])
        XCTAssertEqual(storage.value(key: key), saved)
        XCTAssertTrue(storage.contains(key: credentialKey(stored.good)))

        let one = try await pack.removeUnloadedCredentials(
            storageManager: storage,
            credentialIds: [partial.garbled],
            scope: "alice"
        )
        XCTAssertEqual(one, [partial.garbled])
        XCTAssertEqual(pack.unloadedCredentialIds, [stored.throwing, stored.unparseable, partial.undecryptable])
    }

    func testRemoveUnloadedCredentialsKeepsOneThatLoadsNow() async throws {
        let storage = FakeStorageManager()
        let partial = try await savePartialPack(storage)
        let stored = partial.stored
        let pack = try await load(storage, stored.pack)
        storage.restoreGet(key: credentialKey(stored.throwing))

        let removed = try await pack.removeUnloadedCredentials(
            storageManager: storage,
            credentialIds: [stored.throwing],
            scope: "alice"
        )

        XCTAssertEqual(removed, [])
        XCTAssertTrue(pack.unloadedCredentialIds.contains(stored.throwing))
        XCTAssertTrue(storage.contains(key: credentialKey(stored.throwing)))
    }

    func testRemoveUnloadedCredentialsLeavesPackUnchangedWhenSaveFails() async throws {
        let storage = FakeStorageManager()
        let partial = try await savePartialPack(storage)
        let pack = try await load(storage, partial.stored.pack)
        let before = pack.unloadedCredentialIds
        storage.addError = FakeStorageManager.InjectedError()

        do {
            try await pack.removeUnloadedCredentials(storageManager: storage, credentialIds: before, scope: "alice")
            XCTFail("expected removeUnloadedCredentials to throw")
        } catch CredentialPackError.storage {
            // Expected.
        }

        XCTAssertEqual(pack.unloadedCredentialIds, before)
        XCTAssertTrue(storage.contains(key: credentialKey(partial.garbled)))
    }

    func testUnreadablePacksAreListedAndOnlyBrokenOnesRemoved() async throws {
        let storage = FakeStorageManager()
        let good = try await savePack(storage)
        let notJson = UUID()
        try await storage.add(
            key: CredentialPackContents.storageKey(id: notJson, scope: nil),
            value: Data("not json".utf8)
        )
        let undecryptable = UUID()
        storage.addFailingGet(
            key: CredentialPackContents.storageKey(id: undecryptable, scope: nil),
            error: StorageManagerError.CouldNotDecryptValue
        )
        let unavailable = UUID()
        storage.addFailingGet(key: CredentialPackContents.storageKey(id: unavailable, scope: nil))
        try await storage.add(key: key(scope: "alice"), value: Data("not json".utf8))

        let unreadable = try await CredentialPack.listUnreadablePacks(storageManager: storage)
        XCTAssertEqual(unreadable, [notJson, undecryptable, unavailable].map(\.uuidString))
        let aliceUnreadable = try await CredentialPack.listUnreadablePacks(storageManager: storage, scope: "alice")
        XCTAssertEqual(aliceUnreadable.count, 1)

        var removed = try await CredentialPack.removeUnreadablePack(storageManager: storage, packId: notJson.uuidString)
        XCTAssertTrue(removed)
        XCTAssertFalse(storage.contains(key: CredentialPackContents.storageKey(id: notJson, scope: nil)))
        removed = try await CredentialPack.removeUnreadablePack(storageManager: storage, packId: unavailable.uuidString)
        XCTAssertFalse(removed)
        removed = try await CredentialPack.removeUnreadablePack(storageManager: storage, packId: good.uuidString)
        XCTAssertFalse(removed)
        removed = try await CredentialPack.removeUnreadablePack(storageManager: storage, packId: UUID().uuidString)
        XCTAssertFalse(removed)
        removed = try await CredentialPack.removeUnreadablePack(
            storageManager: storage,
            packId: undecryptable.uuidString
        )
        XCTAssertTrue(removed)

        let remaining = try await CredentialPack.listUnreadablePacks(storageManager: storage)
        XCTAssertEqual(remaining, [unavailable.uuidString])
        let packs = try await CredentialPack.loadAll(storageManager: storage)
        XCTAssertEqual(packs.map(\.id), [good])
    }

    func testRemoveUnloadedCredentialsDoesNotStoreUnsavedChanges() async throws {
        let storage = FakeStorageManager()
        let partial = try await savePartialPack(storage)
        let stored = partial.stored
        let key = CredentialPackContents.storageKey(id: stored.pack, scope: "alice")
        let listed = try await CredentialPackContents.list(storageManager: storage, scope: "alice")
        let ids = try XCTUnwrap(listed.first).credentials
        let pack = try await load(storage, stored.pack)
        let unsaved = try XCTUnwrap(pack.addJwtVc(jwtVc: try JwtVc.newFromCompactJws(jws: jwtVc)).last).id()

        try await pack.removeUnloadedCredentials(
            storageManager: storage,
            credentialIds: [partial.garbled],
            scope: "alice"
        )

        // The stored pack loses the removed id only: it does not list a credential that was never saved.
        let saved = try CredentialPackContents(fromBytes: try XCTUnwrap(storage.value(key: key)))
        XCTAssertEqual(saved.credentials, ids.filter { $0 != partial.garbled })
        XCTAssertFalse(storage.contains(key: credentialKey(unsaved)))
        let reloaded = try await load(storage, stored.pack)
        XCTAssertEqual(reloaded.list().map { $0.id() }, [stored.good])
        // The pack in memory keeps its unsaved credential.
        XCTAssertEqual(pack.list().map { $0.id() }, [stored.good, unsaved])
    }

    func testRemoveUnloadedCredentialsKeepsIdsSavedSinceTheLoad() async throws {
        let storage = FakeStorageManager()
        let partial = try await savePartialPack(storage)
        let stored = partial.stored
        let key = CredentialPackContents.storageKey(id: stored.pack, scope: "alice")
        let pack = try await load(storage, stored.pack)
        let listed = try await CredentialPackContents.list(storageManager: storage, scope: "alice")
        let ids = try XCTUnwrap(listed.first).credentials
        let savedLater = UUID().uuidString
        try await CredentialPackContents(id: stored.pack, credentials: ids + [savedLater])
            .save(storageManager: storage, scope: "alice")

        try await pack.removeUnloadedCredentials(
            storageManager: storage,
            credentialIds: [partial.garbled],
            scope: "alice"
        )

        let saved = try CredentialPackContents(fromBytes: try XCTUnwrap(storage.value(key: key)))
        XCTAssertEqual(saved.credentials, ids.filter { $0 != partial.garbled } + [savedLater])
    }

    func testRemoveUnloadedCredentialsThrowsWhenThePackIsNoLongerStored() async throws {
        let storage = FakeStorageManager()
        let partial = try await savePartialPack(storage)
        let key = CredentialPackContents.storageKey(id: partial.stored.pack, scope: "alice")
        let pack = try await load(storage, partial.stored.pack)
        let before = pack.unloadedCredentialIds
        try await storage.remove(key: key)

        do {
            try await pack.removeUnloadedCredentials(storageManager: storage, credentialIds: before, scope: "alice")
            XCTFail("expected removeUnloadedCredentials to throw")
        } catch CredentialPackError.storage {
            // Expected.
        }

        XCTAssertNil(storage.value(key: key))
        XCTAssertEqual(pack.unloadedCredentialIds, before)
        XCTAssertTrue(storage.contains(key: credentialKey(partial.garbled)))
    }

    func testRemoveUnloadedCredentialsKeepsACredentialStoredAgainBeforeTheDelete() async throws {
        let storage = FakeStorageManager()
        let partial = try await savePartialPack(storage)
        let pack = try await load(storage, partial.stored.pack)
        let other = FakeStorageManager()
        try await VdcCollection(engine: other).add(
            credential: Credential(
                id: partial.garbled,
                format: .jwtVcJson,
                type: "VehicleTitleCredential",
                payload: Data(jwtVc.utf8),
                keyAlias: nil
            )
        )
        let good = try XCTUnwrap(other.value(key: credentialKey(partial.garbled)))
        // A good credential is stored under the broken id while the cleanup saves the pack.
        storage.afterAdd { _ in storage.addUnlisted(key: self.credentialKey(partial.garbled), value: good) }

        try await pack.removeUnloadedCredentials(
            storageManager: storage,
            credentialIds: [partial.garbled],
            scope: "alice"
        )

        XCTAssertEqual(storage.value(key: credentialKey(partial.garbled)), good)
    }

    func testRemoveUnreadablePackOnlyReadsListedPacks() async throws {
        let storage = FakeStorageManager()
        let bad = UUID()
        try await storage.add(key: CredentialPackContents.storageKey(id: bad, scope: nil), value: Data("not json".utf8))
        let packId = "\(bad.uuidString)/../\(bad.uuidString)"
        let unlisted = CredentialPackContents.storagePrefix(scope: nil) + packId
        storage.addUnlisted(key: unlisted, value: Data("not json".utf8))

        let removedUnlisted = try await CredentialPack.removeUnreadablePack(storageManager: storage, packId: packId)
        XCTAssertFalse(removedUnlisted)
        XCTAssertNotNil(storage.value(key: unlisted))
        XCTAssertFalse(storage.gets.contains(unlisted))
        let removed = try await CredentialPack.removeUnreadablePack(storageManager: storage, packId: bad.uuidString)
        XCTAssertTrue(removed)
    }

    func testRemoveUnreadablePackThrowsWhenThePackIsStillStored() async throws {
        let storage = FakeStorageManager()
        let bad = UUID()
        try await storage.add(key: CredentialPackContents.storageKey(id: bad, scope: nil), value: Data("not json".utf8))
        storage.ignoreRemove()

        do {
            try await CredentialPack.removeUnreadablePack(storageManager: storage, packId: bad.uuidString)
            XCTFail("expected removeUnreadablePack to throw")
        } catch CredentialPackError.removing {
            // Expected.
        }
    }

    // MARK: - Cancellation

    func testCancellationFromPackGetPropagatesOutOfListAndLoadAll() async throws {
        let storage = FakeStorageManager()
        _ = try await savePack(storage)
        storage.addFailingGet(key: key(scope: nil), error: CancellationError())

        do {
            _ = try await CredentialPackContents.list(storageManager: storage)
            XCTFail("expected list to throw")
        } catch is CancellationError {
            // Expected.
        }

        do {
            _ = try await CredentialPack.loadAll(storageManager: storage)
            XCTFail("expected loadAll to throw")
        } catch is CancellationError {
            // Expected.
        }
    }

    func testCancelledTaskPropagatesCancellationFromFailingCredentialRead() async throws {
        let storage = FakeStorageManager()
        let credentialId = UUID().uuidString
        storage.addFailingGet(key: credentialKey(credentialId))
        _ = try await savePack(storage, credentials: [credentialId])

        let task = Task {
            withUnsafeCurrentTask { $0?.cancel() }
            return try await CredentialPack.loadAll(storageManager: storage)
        }

        do {
            _ = try await task.value
            XCTFail("expected loadAll to throw")
        } catch is CancellationError {
            // Expected: the read error is not skipped once the task is cancelled.
        }
    }

    // MARK: - CredentialPack.wipe

    func testWipeClearsTheDecodedStringsAndLeavesStorageIntact() async throws {
        let storage = FakeStorageManager()
        let pack = CredentialPack()
        let credential = try XCTUnwrap(pack.addJwtVc(jwtVc: try JwtVc.newFromCompactJws(jws: jwtVc)).first)
        try await pack.save(storageManager: storage)

        pack.wipe()

        let wiped = try XCTUnwrap(credential.asJwtVc())
        XCTAssertTrue(wiped.credentialAsJsonEncodedUtf8String().isEmpty)
        XCTAssertTrue(wiped.jwsPayloadAsJsonEncodedUtf8String().isEmpty)
        // The zero fill after save and load only touches local copies, so the stored pack loads.
        let loaded = try await CredentialPack.load(storageManager: storage, id: pack.id)
        let reloaded = try XCTUnwrap(loaded?.list().first?.asJwtVc())
        XCTAssertFalse(reloaded.credentialAsJsonEncodedUtf8String().isEmpty)
    }

    func testWipedOpticalBarcodeCredentialIsNotSaved() async throws {
        let jsonld = #"{"type":["VerifiableCredential","OpticalBarcodeCredential"],"#
            + #""credentialSubject":{"type":"MachineReadableZone"}}"#
        let credential = ParsedCredential.newOpticalBarcodeCredential(cred: try OpticalBarcodeCred(jsonld: jsonld))
        let pack = CredentialPack(id: UUID(), credentials: [credential])

        pack.wipe()

        do {
            try await pack.save(storageManager: FakeStorageManager())
            XCTFail("expected save to throw")
        } catch CredentialPackError.credentialStorage(_, let reason) {
            guard case CredentialEncodingError.Wiped = reason else {
                return XCTFail("unexpected reason \(reason)")
            }
        }
    }

    // MARK: - removeKeepingSharedCredentials

    private func addCredential(_ storage: FakeStorageManager) async throws -> Uuid {
        let id = UUID().uuidString
        try await VdcCollection(engine: storage).add(
            credential: Credential(
                id: id,
                format: .jwtVcJson,
                type: "VehicleTitleCredential",
                payload: Data(jwtVc.utf8),
                keyAlias: nil
            )
        )
        return id
    }

    func testRemoveKeepingSharedCredentialsKeepsTheCredentialsOfThePacksOfTheApp() async throws {
        let storage = FakeStorageManager()
        let unscopedCredential = try await addCredential(storage)
        let scopedCredential = try await addCredential(storage)
        let orphan = try await addCredential(storage)
        let kept = try await addCredential(storage)
        // The app's packs.
        let unscoped = try await savePack(storage, credentials: [unscopedCredential])
        let scoped = try await savePack(storage, credentials: [scopedCredential], scope: "a")
        // Their DC API copies, plus an orphan credential and a copy to keep.
        _ = try await savePack(storage, credentials: [unscopedCredential, orphan], scope: "dcapi-a")
        _ = try await savePack(storage, credentials: [scopedCredential], scope: "dcapi-a")
        let keptCopy = try await savePack(storage, credentials: [kept], scope: "dcapi-a")

        let removed = try await CredentialPack.removeKeepingSharedCredentials(
            storageManager: storage,
            scope: "dcapi-a",
            keep: [keptCopy]
        )

        XCTAssertEqual(removed, 2)
        for credential in [unscopedCredential, scopedCredential, kept] {
            XCTAssertTrue(storage.contains(key: credentialKey(credential)), "credential '\(credential)' removed")
        }
        XCTAssertFalse(storage.contains(key: credentialKey(orphan)))
        XCTAssertTrue(storage.contains(key: CredentialPackContents.storageKey(id: unscoped, scope: nil)))
        XCTAssertTrue(storage.contains(key: CredentialPackContents.storageKey(id: scoped, scope: "a")))
        let copies = try await CredentialPackContents.list(storageManager: storage, scope: "dcapi-a")
        XCTAssertEqual(copies.map(\.id), [keptCopy])
    }

    func testRemoveKeepingSharedCredentialsKeepsEveryCredentialWhenAnotherPackCannotBeRead() async throws {
        let storage = FakeStorageManager()
        let orphan = try await addCredential(storage)
        _ = try await savePack(storage, credentials: [orphan], scope: "dcapi-a")
        storage.addFailingGet(key: key(scope: nil))

        let removed = try await CredentialPack.removeKeepingSharedCredentials(
            storageManager: storage,
            scope: "dcapi-a"
        )

        XCTAssertEqual(removed, 1)
        XCTAssertTrue(storage.contains(key: credentialKey(orphan)))
        let copies = try await CredentialPackContents.list(storageManager: storage, scope: "dcapi-a")
        XCTAssertTrue(copies.isEmpty)
    }
}
