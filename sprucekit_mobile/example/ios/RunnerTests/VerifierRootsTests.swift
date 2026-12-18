import CryptoKit
import Foundation
import Security
import SpruceIDMobileSdk
import SpruceIDMobileSdkRs
import XCTest

@testable import sprucekit_mobile

/// Trusted verifier roots through the plugin's `Oid4vpAdapter` and `Oid4vpMdocAdapter`, against
/// the real SDK: requests signed with X.509 by a `verifier.example` certificate, passed by value,
/// and the verifier authentication or error each one gets. Also: a request whose holder or
/// handler ended while it ran is dropped, and `DcApi.setTrustedVerifierRoots` checks the roots on
/// iOS and stores nothing.
///
/// The certificates are test certificates generated for these tests (P-256, valid until 2126):
/// `TestPki.ca` issued `TestPki.leaf`; `TestPki.otherCa` has the same name and another key.
@MainActor
final class VerifierRootsTests: XCTestCase {
    private static let mdlKeyAlias = "sprucekit-mobile-tests/verifier-roots/mdl"
    private static let holderKeyId = "sprucekit-mobile-tests/verifier-roots/holder"

    private var packAdapter: CredentialPackAdapter!
    private var packId: String!

    override func setUpWithError() throws {
        try super.setUpWithError()
        XCTAssertTrue(KeyManager.generateSigningKey(id: Self.mdlKeyAlias))
        let mdoc = try generateTestMdl(keyManager: DeviceKeyStore(), keyAlias: Self.mdlKeyAlias)
        let pack = SpruceIDMobileSdk.CredentialPack(
            id: UUID(), credentials: [ParsedCredential.newMsoMdoc(mdoc: mdoc)])
        packAdapter = CredentialPackAdapter()
        packId = pack.id.uuidString
        packAdapter.storePack(packId: packId, pack: pack)
    }

    override func tearDown() {
        for id in [Self.mdlKeyAlias, Self.holderKeyId] {
            let query: [String: Any] = [
                kSecClass as String: kSecClassKey,
                kSecAttrApplicationTag as String: Data(id.utf8),
            ]
            SecItemDelete(query as CFDictionary)
        }
        super.tearDown()
    }

    // MARK: - openid4vp:// (Oid4vpAdapter)

    func testOid4vpTrustedCa() async throws {
        let adapter = try await holder(roots: [TestPki.ca])
        let sanDns = try await handle(adapter, TestPki.oid4vpUrl(.sanDns))
        XCTAssertEqual(try authentication(sanDns), .x509TrustedChain)
        let hash = try await handle(adapter, TestPki.oid4vpUrl(.hash))
        XCTAssertEqual(try authentication(hash), .x509TrustedChain)
    }

    func testOid4vpNoRoots() async throws {
        for roots in [nil, [String]()] {
            let adapter = try await holder(roots: roots)
            let sanDns = try await handle(adapter, TestPki.oid4vpUrl(.sanDns))
            XCTAssertEqual(try authentication(sanDns), .x509Unverified, "roots: \(String(describing: roots))")
            let hash = try await handle(adapter, TestPki.oid4vpUrl(.hash))
            assertRefused(hash, "openid4vp x509_hash, roots: \(String(describing: roots))")
        }
    }

    func testOid4vpOtherCa() async throws {
        let adapter = try await holder(roots: [TestPki.otherCa])
        let sanDns = try await handle(adapter, TestPki.oid4vpUrl(.sanDns))
        XCTAssertEqual(try authentication(sanDns), .x509Unverified)
        let hash = try await handle(adapter, TestPki.oid4vpUrl(.hash))
        assertRefused(hash, "openid4vp x509_hash, other CA")
    }

    func testOid4vpInvalidPem() async throws {
        let adapter = try await holder(roots: [TestPki.ca])
        for (roots, expected) in [
            (["not a pem"], "Invalid trusted verifier roots: trusted verifier root 0 is not a PEM certificate"),
            ([TestPki.ca, ""], "Invalid trusted verifier roots: trusted verifier root 1 is empty"),
        ] {
            let result = await createHolder(adapter, roots: roots)
            let message = try XCTUnwrap(result as? sprucekit_mobile.Oid4vpError).message
            record("createHolder \(roots.count) root(s): \(message)")
            XCTAssertTrue(message.hasPrefix(expected), message)
            // The holder set up before with good roots is gone.
            let after = try await handle(adapter, TestPki.oid4vpUrl(.sanDns))
            XCTAssertEqual(
                (after as? HandleAuthRequestError)?.message,
                "Holder not initialized. Call createHolder first.")
        }
    }

    // MARK: - mdoc-openid4vp:// (Oid4vpMdocAdapter)

    func testMdocTrustedCa() async throws {
        let adapter = try await mdocHandler(roots: [TestPki.ca])
        let sanDns = await process(adapter, TestPki.mdocUrl(.sanDns))
        XCTAssertEqual(try mdocAuthentication(sanDns), .x509TrustedChain)
        let hash = await process(adapter, TestPki.mdocUrl(.hash))
        XCTAssertEqual(try mdocAuthentication(hash), .x509TrustedChain)
    }

    func testMdocNoRoots() async throws {
        for roots in [nil, [String]()] {
            let adapter = try await mdocHandler(roots: roots)
            let sanDns = await process(adapter, TestPki.mdocUrl(.sanDns))
            XCTAssertEqual(try mdocAuthentication(sanDns), .x509Unverified, "roots: \(String(describing: roots))")
            let hash = await process(adapter, TestPki.mdocUrl(.hash))
            assertMdocRefused(hash, "mdoc x509_hash, roots: \(String(describing: roots))")
        }
    }

    func testMdocOtherCa() async throws {
        let adapter = try await mdocHandler(roots: [TestPki.otherCa])
        let sanDns = await process(adapter, TestPki.mdocUrl(.sanDns))
        XCTAssertEqual(try mdocAuthentication(sanDns), .x509Unverified)
        let hash = await process(adapter, TestPki.mdocUrl(.hash))
        assertMdocRefused(hash, "mdoc x509_hash, other CA")
    }

    func testMdocInvalidPem() async throws {
        let adapter = try await mdocHandler(roots: [TestPki.ca])
        for (roots, expected) in [
            (["not a pem"], "trusted verifier root 0 is not a PEM certificate"),
            ([TestPki.ca, ""], "trusted verifier root 1 is empty"),
        ] {
            let result = await initialize(adapter, roots: roots)
            let message = try XCTUnwrap(result as? Oid4vpMdocError).message
            record("initialize \(roots.count) root(s): \(message)")
            XCTAssertTrue(message.hasPrefix(expected), message)
            let after = await process(adapter, TestPki.mdocUrl(.sanDns))
            XCTAssertEqual(
                (after as? ProcessRequestError)?.message,
                "Handler not initialized. Call initialize first.")
        }
    }

    // MARK: - A request on an ended holder or handler

    func testOid4vpRequestOnEndedHolderIsDropped() async throws {
        let adapter = try await holder(roots: [TestPki.ca])
        let packId: String = packId
        let replaced = expectation(description: "createHolder in the hook")
        adapter.requestStartedHook = {
            adapter.createHolder(
                credentialPackIds: [packId], trustedDids: [], keyId: Self.holderKeyId,
                contextMap: nil, trustedVerifierRoots: [TestPki.ca]
            ) { result in
                XCTAssertTrue((try? result.get()) is Oid4vpSuccess)
                replaced.fulfill()
            }
        }
        let onReplaced = try await handle(adapter, TestPki.oid4vpUrl(.sanDns))
        XCTAssertEqual((onReplaced as? HandleAuthRequestError)?.message, sessionEndedMessage)
        await fulfillment(of: [replaced], timeout: 10)
        // The request matches the test mDL, so a stored session would have requirements.
        XCTAssertTrue(try adapter.getCredentialRequirements().isEmpty)

        adapter.requestStartedHook = { try? adapter.cancel() }
        let onCancelled = try await handle(adapter, TestPki.oid4vpUrl(.sanDns))
        XCTAssertEqual((onCancelled as? HandleAuthRequestError)?.message, sessionEndedMessage)

        adapter.requestStartedHook = nil
        let after = try await handle(adapter, TestPki.oid4vpUrl(.sanDns))
        XCTAssertEqual(
            (after as? HandleAuthRequestError)?.message,
            "Holder not initialized. Call createHolder first.")
    }

    func testMdocRequestOnEndedHandlerIsDropped() async throws {
        let adapter = try await mdocHandler(roots: [TestPki.ca])
        let packId: String = packId
        let replaced = expectation(description: "initialize in the hook")
        adapter.requestStartedHook = {
            adapter.initialize(credentialPackIds: [packId], trustedVerifierRoots: [TestPki.ca]) { result in
                XCTAssertTrue((try? result.get()) is Oid4vpMdocSuccess)
                replaced.fulfill()
            }
        }
        let onReplaced = await process(adapter, TestPki.mdocUrl(.sanDns))
        XCTAssertEqual((onReplaced as? ProcessRequestError)?.message, handlerEndedMessage)
        await fulfillment(of: [replaced], timeout: 10)
        let submit = await withCheckedContinuation { continuation in
            adapter.submitResponse(matchIndex: 0, approvedFieldIds: []) {
                continuation.resume(returning: try! $0.get())
            }
        }
        XCTAssertEqual(
            (submit as? Oid4vpMdocError)?.message, "No active request. Call processRequest first.")

        adapter.requestStartedHook = { try? adapter.cancel() }
        let onCancelled = await process(adapter, TestPki.mdocUrl(.sanDns))
        XCTAssertEqual((onCancelled as? ProcessRequestError)?.message, handlerEndedMessage)

        adapter.requestStartedHook = nil
        let after = await process(adapter, TestPki.mdocUrl(.sanDns))
        XCTAssertEqual(
            (after as? ProcessRequestError)?.message, "Handler not initialized. Call initialize first.")
    }

    /// A newer request arrives before the older one is stored: the older one is dropped, and the
    /// newer one becomes the session.
    func testOlderRequestDoesNotReplaceNewerOne() async throws {
        let oid4vp = try await holder(roots: [TestPki.ca])
        let newerOid4vp = expectation(description: "newer OID4VP request")
        oid4vp.requestStartedHook = { [unowned oid4vp] in
            oid4vp.requestStartedHook = nil
            oid4vp.handleAuthorizationRequest(
                url: TestPki.oid4vpUrl(.sanDns), supportedVersions: [.v1]
            ) { result in
                XCTAssertTrue((try? result.get()) is HandleAuthRequestSuccess)
                newerOid4vp.fulfill()
            }
        }
        let olderOid4vp = try await handle(oid4vp, TestPki.oid4vpUrl(.sanDns))
        XCTAssertEqual((olderOid4vp as? HandleAuthRequestError)?.message, sessionEndedMessage)
        await fulfillment(of: [newerOid4vp], timeout: 10)
        XCTAssertFalse(try oid4vp.getCredentialRequirements().isEmpty)

        let mdoc = try await mdocHandler(roots: [TestPki.ca])
        let newerMdoc = expectation(description: "newer mdoc request")
        mdoc.requestStartedHook = { [unowned mdoc] in
            mdoc.requestStartedHook = nil
            mdoc.processRequest(url: TestPki.mdocUrl(.sanDns)) { result in
                XCTAssertTrue((try? result.get()) is ProcessRequestSuccess)
                newerMdoc.fulfill()
            }
        }
        let olderMdoc = await process(mdoc, TestPki.mdocUrl(.sanDns))
        XCTAssertEqual((olderMdoc as? ProcessRequestError)?.message, handlerEndedMessage)
        await fulfillment(of: [newerMdoc], timeout: 10)
    }

    /// Whether the setup ends before or after `cancel`, nothing is left set up.
    func testCancelDuringSetupLeavesNothingSetUp() async throws {
        let packId: String = packId
        let oid4vp = Oid4vpAdapter(credentialPackAdapter: packAdapter)
        let created = expectation(description: "createHolder ended")
        oid4vp.createHolder(
            credentialPackIds: [packId], trustedDids: [], keyId: Self.holderKeyId,
            contextMap: nil, trustedVerifierRoots: [TestPki.ca]
        ) { _ in created.fulfill() }
        try oid4vp.cancel()
        await fulfillment(of: [created], timeout: 10)
        let request = try await handle(oid4vp, TestPki.oid4vpUrl(.sanDns))
        XCTAssertEqual(
            (request as? HandleAuthRequestError)?.message,
            "Holder not initialized. Call createHolder first.")

        let mdoc = Oid4vpMdocAdapter(credentialPackAdapter: packAdapter)
        let initialized = expectation(description: "initialize ended")
        mdoc.initialize(credentialPackIds: [packId], trustedVerifierRoots: [TestPki.ca]) { _ in
            initialized.fulfill()
        }
        try mdoc.cancel()
        await fulfillment(of: [initialized], timeout: 10)
        let mdocRequest = await process(mdoc, TestPki.mdocUrl(.sanDns))
        XCTAssertEqual(
            (mdocRequest as? ProcessRequestError)?.message,
            "Handler not initialized. Call initialize first.")
    }

    // MARK: - DcApi.setTrustedVerifierRoots

    func testDcApiSetTrustedVerifierRootsChecksAndStoresNothing() async throws {
        let adapter = DcApiAdapter(credentialPackAdapter: packAdapter)
        let directories: [FileManager.SearchPathDirectory] = [
            .applicationSupportDirectory, .documentDirectory, .libraryDirectory,
        ]
        func snapshot() -> [String] {
            directories.flatMap { directory -> [String] in
                guard let url = FileManager.default.urls(for: directory, in: .userDomainMask).first,
                    let items = FileManager.default.enumerator(atPath: url.path)
                else { return [] }
                return items.compactMap { $0 as? String }.filter { !$0.hasPrefix("Caches") }
            }.sorted()
        }
        func set(_ roots: [String]) async -> DcApiResult {
            await withCheckedContinuation { continuation in
                adapter.setTrustedVerifierRoots(trustedVerifierRoots: roots) {
                    continuation.resume(returning: try! $0.get())
                }
            }
        }
        let before = snapshot()
        let defaultsBefore = UserDefaults.standard.dictionaryRepresentation().keys.sorted()
        for roots in [[TestPki.ca], []] {
            let result = await set(roots)
            let success = try XCTUnwrap(result as? DcApiSuccess, "\(roots.count) root(s)")
            XCTAssertNotNil(success.message)
        }
        for (roots, expected) in [
            (["not a pem"], "Invalid trusted verifier roots: trusted verifier root 0 is not a PEM certificate"),
            ([TestPki.ca, ""], "Invalid trusted verifier roots: trusted verifier root 1 is empty"),
        ] {
            let result = await set(roots)
            let error = try XCTUnwrap(result as? sprucekit_mobile.DcApiError, "\(roots)")
            record("setTrustedVerifierRoots \(roots.count) root(s): \(error.message)")
            XCTAssertTrue(error.message.hasPrefix(expected), error.message)
        }
        XCTAssertEqual(snapshot(), before)
        XCTAssertEqual(UserDefaults.standard.dictionaryRepresentation().keys.sorted(), defaultsBefore)
        XCTAssertTrue(try adapter.getRegisteredCredentials().isEmpty)
    }

    // MARK: - Error text

    func testRefusedVerifierReadsAsTheSdkWordsIt() {
        let chain = "no trusted root is a valid issuer of the certificate chain"
        let refusals: [Error] = [
            Oid4vpFacadeError.UntrustedVerifier(chain),
            Oid4vpFacadeError.V1(SpruceIDMobileSdkRs.Oid4vpError.UntrustedVerifier(chain)),
            Oid4vpFacadeError.Draft18(Draft18Oid4vpError.UntrustedVerifier(chain)),
        ]
        for refusal in refusals {
            XCTAssertEqual(oid4vpErrorMessage(refusal), "The verifier is not trusted: \(chain)")
        }
        XCTAssertEqual(oid4vpErrorMessage(Oid4vp180137Error.UntrustedVerifier(chain)), chain)
    }

    // MARK: - Helpers

    /// Keeps an error text in the test results, as an activity.
    private func record(_ text: String) {
        XCTContext.runActivity(named: "error text: \(text)") { _ in }
    }

    private func createHolder(_ adapter: Oid4vpAdapter, roots: [String]?) async -> Oid4vpResult {
        await withCheckedContinuation { continuation in
            adapter.createHolder(
                credentialPackIds: [packId], trustedDids: [], keyId: Self.holderKeyId,
                contextMap: nil, trustedVerifierRoots: roots
            ) { continuation.resume(returning: try! $0.get()) }
        }
    }

    private func holder(roots: [String]?) async throws -> Oid4vpAdapter {
        let adapter = Oid4vpAdapter(credentialPackAdapter: packAdapter)
        let result = await createHolder(adapter, roots: roots)
        XCTAssertTrue(result is Oid4vpSuccess, "\(result)")
        return adapter
    }

    private func handle(_ adapter: Oid4vpAdapter, _ url: String) async throws -> HandleAuthRequestResult {
        await withCheckedContinuation { continuation in
            // OID4VP 1.0 only: version detection does not read a Request Object passed by value.
            adapter.handleAuthorizationRequest(url: url, supportedVersions: [.v1]) {
                continuation.resume(returning: try! $0.get())
            }
        }
    }

    private func authentication(_ result: HandleAuthRequestResult) throws -> Oid4vpVerifierAuthentication {
        if let error = result as? HandleAuthRequestError {
            XCTFail(error.message)
        }
        return try XCTUnwrap(result as? HandleAuthRequestSuccess).info.verifierAuthentication
    }

    private func assertRefused(_ result: HandleAuthRequestResult, _ label: String) {
        guard let error = result as? HandleAuthRequestError else {
            return XCTFail("\(label): accepted")
        }
        record("handleAuthorizationRequest \(label): \(error.message)")
        XCTAssertTrue(error.message.contains("trusted root"), "\(label): \(error.message)")
        XCTAssertFalse(error.message.contains("SpruceIDMobileSdkRs."), error.message)
    }

    private func initialize(_ adapter: Oid4vpMdocAdapter, roots: [String]?) async -> Oid4vpMdocResult {
        await withCheckedContinuation { continuation in
            adapter.initialize(credentialPackIds: [packId], trustedVerifierRoots: roots) {
                continuation.resume(returning: try! $0.get())
            }
        }
    }

    private func mdocHandler(roots: [String]?) async throws -> Oid4vpMdocAdapter {
        let adapter = Oid4vpMdocAdapter(credentialPackAdapter: packAdapter)
        let result = await initialize(adapter, roots: roots)
        XCTAssertTrue(result is Oid4vpMdocSuccess, "\(result)")
        return adapter
    }

    private func process(_ adapter: Oid4vpMdocAdapter, _ url: String) async -> ProcessRequestResult {
        await withCheckedContinuation { continuation in
            adapter.processRequest(url: url) { continuation.resume(returning: try! $0.get()) }
        }
    }

    private func mdocAuthentication(_ result: ProcessRequestResult) throws -> Oid4vpMdocVerifierAuthentication {
        if let error = result as? ProcessRequestError {
            XCTFail(error.message)
        }
        return try XCTUnwrap(result as? ProcessRequestSuccess).info.verifierAuthentication
    }

    private func assertMdocRefused(_ result: ProcessRequestResult, _ label: String) {
        guard let error = result as? ProcessRequestError else {
            return XCTFail("\(label): accepted")
        }
        record("processRequest \(label): \(error.message)")
        XCTAssertTrue(error.message.contains("trusted root"), "\(label): \(error.message)")
        XCTAssertFalse(error.message.contains("SpruceIDMobileSdkRs."), error.message)
    }
}

/// Test certificates and signed Request Objects for a verifier at `verifier.example`.
private enum TestPki {
    enum ClientId {
        case sanDns, hash
    }

    static let ca = """
        -----BEGIN CERTIFICATE-----
        MIIBaTCCAQ+gAwIBAgIBATAKBggqhkjOPQQDAjAbMRkwFwYDVQQDDBBUZXN0IFZl
        cmlmaWVyIENBMCAXDTI2MTIxNDE4MTYxMloYDzIxMjYxMTIwMTgxNjEyWjAbMRkw
        FwYDVQQDDBBUZXN0IFZlcmlmaWVyIENBMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcD
        QgAEfdq9mzwPIPCR/lolwamllLAZYr/ZqELBhZx08QWk5PuY0dBcPstQYLjjlVr1
        tW/5l/MhZd/oYRFsNysZEzcWd6NCMEAwDwYDVR0TAQH/BAUwAwEB/zAOBgNVHQ8B
        Af8EBAMCAQYwHQYDVR0OBBYEFCzVlMUSf3dS4W3KFqC+slKdCARGMAoGCCqGSM49
        BAMCA0gAMEUCIQCjyX1an7M89O9KUdYZRfNu07PeyhaKsDzhPIHpuuQUsQIgG5/e
        Bzg0UD9QQC6itz7daeOuHcleUehg2Kp/kwYl5zg=
        -----END CERTIFICATE-----

        """

    static let otherCa = """
        -----BEGIN CERTIFICATE-----
        MIIBajCCAQ+gAwIBAgIBATAKBggqhkjOPQQDAjAbMRkwFwYDVQQDDBBUZXN0IFZl
        cmlmaWVyIENBMCAXDTI2MTIxNDE4MTYxMloYDzIxMjYxMTIwMTgxNjEyWjAbMRkw
        FwYDVQQDDBBUZXN0IFZlcmlmaWVyIENBMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcD
        QgAE8ZK7NsD61d7Nr67ZFeEogq+IniXLQMIWqQGedpG1jPvZZzaeJVUCc8xMgqhd
        T9M9WndW/YZyzQb0euLJ3tS4q6NCMEAwDwYDVR0TAQH/BAUwAwEB/zAOBgNVHQ8B
        Af8EBAMCAQYwHQYDVR0OBBYEFITeN3iKC/eP6+oAjQgR/UbwoSaZMAoGCCqGSM49
        BAMCA0kAMEYCIQCFNb3EhjKkbuBEdeJo2eBLbD+A3gNwnbG3Wq+iHvLFKgIhAN51
        KtBFzQX0ETR5HXzZdwTD+lmMmg/QF6DCWzXOYjSN
        -----END CERTIFICATE-----

        """

    /// Issued by `ca` for `verifier.example`.
    static let leaf = """
        -----BEGIN CERTIFICATE-----
        MIIBpDCCAUqgAwIBAgIBAjAKBggqhkjOPQQDAjAbMRkwFwYDVQQDDBBUZXN0IFZl
        cmlmaWVyIENBMCAXDTI2MTIxNDE4MTYxMloYDzIxMjYxMTIwMTgxNjEyWjAbMRkw
        FwYDVQQDDBB2ZXJpZmllci5leGFtcGxlMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcD
        QgAEI+isqEhgNDWf14N7M2q45VvZ3LaswxeWhTlVK1W8lJhZmV1i7uSCY/LXAj4q
        +DV/4OUkV7PIqD49Ju7MiqsAqaN9MHswDAYDVR0TAQH/BAIwADAOBgNVHQ8BAf8E
        BAMCB4AwGwYDVR0RBBQwEoIQdmVyaWZpZXIuZXhhbXBsZTAdBgNVHQ4EFgQUxXn9
        kb8Ok4koKdwVEcd5JIW/fb0wHwYDVR0jBBgwFoAULNWUxRJ/d1LhbcoWoL6yUp0I
        BEYwCgYIKoZIzj0EAwIDSAAwRQIgC/TFy0bWU+05nlmzlrakS8FKF2N2wHsc5991
        e7bzFdwCIQCEosW4wMCewea1sPZnMs5e40ErLYXvmhk7gYgOCGN1qQ==
        -----END CERTIFICATE-----
        """

    /// The private scalar of `leaf`'s P-256 key, generated for these tests only.
    static let leafKeyScalar = "8eb858d0f66c070c542b32b96698668b9f425875e8d117d0ce72dc04211acc1d"

    static var leafDer: Data {
        let body = leaf.split(separator: "\n").filter { !$0.hasPrefix("-----") }.joined()
        return Data(base64Encoded: body)!
    }

    static func clientId(_ kind: ClientId) -> String {
        switch kind {
        case .sanDns: return "x509_san_dns:verifier.example"
        case .hash: return "x509_hash:" + base64url(Data(SHA256.hash(data: leafDer)))
        }
    }

    static let dcqlQuery: [String: Any] = [
        "credentials": [[
            "id": "mDL",
            "format": "mso_mdoc",
            "meta": ["doctype_value": "org.iso.18013.5.1.mDL"],
            "claims": [
                ["path": ["org.iso.18013.5.1", "family_name"], "intent_to_retain": false],
                ["path": ["org.iso.18013.5.1", "age_over_21"], "intent_to_retain": false],
            ],
        ]]
    ]

    /// An `openid4vp://` request with the Request Object by value.
    static func oid4vpUrl(_ kind: ClientId) -> String {
        let claims: [String: Any] = [
            "client_id": clientId(kind),
            "response_uri": "https://verifier.example/response",
            "response_type": "vp_token",
            "response_mode": "direct_post",
            "nonce": "test-nonce",
            "client_metadata": ["vp_formats_supported": ["mso_mdoc": [String: Any]()]],
            "dcql_query": dcqlQuery,
        ]
        return url(scheme: "openid4vp", kind, claims)
    }

    /// An ISO 18013-7 `mdoc-openid4vp://` request with the Request Object by value.
    static func mdocUrl(_ kind: ClientId) -> String {
        let encryptionKey = P256.KeyAgreement.PrivateKey().publicKey.rawRepresentation
        let claims: [String: Any] = [
            "client_id": clientId(kind),
            "response_uri": "https://verifier.example/response",
            "response_type": "vp_token",
            "response_mode": "direct_post.jwt",
            "nonce": "test-nonce",
            "client_metadata": [
                "jwks": ["keys": [[
                    "kty": "EC", "crv": "P-256", "alg": "ECDH-ES", "use": "enc", "kid": "enc-1",
                    "x": base64url(encryptionKey.prefix(32)),
                    "y": base64url(encryptionKey.suffix(32)),
                ]]],
                "vp_formats_supported": ["mso_mdoc": [String: Any]()],
                "encrypted_response_enc_values_supported": ["A128GCM"],
            ],
            "dcql_query": dcqlQuery,
        ]
        return url(scheme: "mdoc-openid4vp", kind, claims)
    }

    private static func url(scheme: String, _ kind: ClientId, _ claims: [String: Any]) -> String {
        var components = URLComponents()
        components.scheme = scheme
        components.host = ""
        components.queryItems = [
            URLQueryItem(name: "client_id", value: clientId(kind)),
            URLQueryItem(name: "request", value: signedRequest(claims)),
        ]
        // `URLComponents` leaves `+` and `:` in query values unescaped.
        components.percentEncodedQuery = components.percentEncodedQuery?
            .replacingOccurrences(of: "+", with: "%2B")
            .replacingOccurrences(of: ":", with: "%3A")
        return components.string!
    }

    /// A Request Object JWT with `claims`, signed by the leaf key, with the leaf in `x5c`.
    private static func signedRequest(_ claims: [String: Any]) -> String {
        let header: [String: Any] = [
            "alg": "ES256",
            "typ": "oauth-authz-req+jwt",
            "x5c": [leafDer.base64EncodedString()],
        ]
        let encode = { (object: [String: Any]) in
            base64url(try! JSONSerialization.data(withJSONObject: object, options: [.sortedKeys]))
        }
        let signingInput = "\(encode(header)).\(encode(claims))"
        let scalar = stride(from: 0, to: leafKeyScalar.count, by: 2).map { offset -> UInt8 in
            let start = leafKeyScalar.index(leafKeyScalar.startIndex, offsetBy: offset)
            return UInt8(leafKeyScalar[start..<leafKeyScalar.index(start, offsetBy: 2)], radix: 16)!
        }
        let key = try! P256.Signing.PrivateKey(rawRepresentation: scalar)
        let signature = try! key.signature(for: Data(signingInput.utf8))
        return "\(signingInput).\(base64url(signature.rawRepresentation))"
    }

    private static func base64url(_ data: Data) -> String {
        data.base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }
}
