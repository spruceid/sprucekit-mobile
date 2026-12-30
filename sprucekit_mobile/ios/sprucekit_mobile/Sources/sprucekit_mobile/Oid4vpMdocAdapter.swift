import Foundation
import SpruceIDMobileSdk
import SpruceIDMobileSdkRs

/// The error for a request overtaken by `initialize`, `cancel` or a newer request.
let handlerEndedMessage = "The request was cancelled or replaced by a later call"

/// Maps the SDK's verifier authentication to the Pigeon enum.
func pigeonMdocVerifierAuthentication(
    _ authentication: VerifierAuthentication
) -> Oid4vpMdocVerifierAuthentication {
    switch authentication {
    case .x509TrustedChain: return .x509TrustedChain
    case .x509Unverified: return .x509Unverified
    case .notX509: return .notX509
    }
}

/// OID4VP mDoc (ISO 18013-7) Pigeon Adapter for iOS
///
/// Handles OpenID for Verifiable Presentation with mDoc credentials
class Oid4vpMdocAdapter: Oid4vpMdoc {

    private let credentialPackAdapter: CredentialPackAdapter
    private let lock = NSLock()

    // Session state
    private var handler: Oid4vp180137?
    private var request: InProgressRequest180137?
    private var matches: [RequestMatch180137] = []
    private var keyManager: DeviceKeyStore?
    /// Moves on with every `initialize` and `cancel`, and every request on a handler. Work that
    /// started at an earlier value must not install its handler or request. A request without a
    /// handler fails and leaves an `initialize` in progress alone.
    private var generation = 0
    /// Called in `processRequest` after the request was processed and before it is stored.
    /// Tests use it to end the handler at that point.
    var requestStartedHook: (() -> Void)?

    init(credentialPackAdapter: CredentialPackAdapter) {
        self.credentialPackAdapter = credentialPackAdapter
    }

    func initialize(
        credentialPackIds: [String],
        trustedVerifierRoots: [String]?,
        completion: @escaping (Result<Oid4vpMdocResult, any Error>) -> Void
    ) {
        // Drop the old handler first, so a failed call leaves no handler (with other trusted
        // verifier roots) in use, and an earlier call that ends later can't install its own.
        let started = clearHandler()
        Task {
            do {
                // Get mDoc credentials from packs
                var mdocs: [Mdoc] = []
                for packId in credentialPackIds {
                    let packCredentials = credentialPackAdapter.getNativeCredentials(packId: packId)
                    for credential in packCredentials {
                        if let mdoc = credential.asMsoMdoc() {
                            mdocs.append(mdoc)
                        }
                    }
                }

                if mdocs.isEmpty {
                    completion(.success(Oid4vpMdocError(message: "No mDoc credentials found in provided packs")))
                    return
                }

                // Key store that signs with the DeviceKeyAuth context current at signing time
                let keyMgr = DeviceKeyStore()

                // Create the handler
                let newHandler = try Oid4vp180137(
                    credentials: mdocs,
                    keystore: keyMgr,
                    trustedVerifierRoots: trustedVerifierRoots
                )

                lock.lock()
                let current = started == generation
                if current {
                    self.handler = newHandler
                    self.keyManager = keyMgr
                }
                lock.unlock()
                guard current else {
                    completion(.success(Oid4vpMdocError(message: "Cancelled or replaced by a later initialize call")))
                    return
                }

                completion(.success(Oid4vpMdocSuccess(message: "Handler initialized with \(mdocs.count) mDoc(s)")))
            } catch {
                completion(.success(Oid4vpMdocError(message: oid4vpErrorMessage(error))))
            }
        }
    }

    func processRequest(
        url: String,
        completion: @escaping (Result<ProcessRequestResult, any Error>) -> Void
    ) {
        // Taken here, not in the task, so the last call from Dart is the newest request.
        lock.lock()
        let currentHandler = self.handler
        if currentHandler != nil {
            generation += 1
        }
        let started = generation
        lock.unlock()
        Task {
            do {
                guard let handler = currentHandler else {
                    completion(.success(ProcessRequestError(message: "Handler not initialized. Call initialize first.")))
                    return
                }

                // Process the request
                let inProgressRequest = try await handler.processRequest(url: url)
                let requestMatches = inProgressRequest.matches()

                requestStartedHook?()

                // A request that was overtaken must not become the active one: the app would
                // submit to another verifier than the one it shows.
                lock.lock()
                guard started == generation else {
                    lock.unlock()
                    completion(.success(ProcessRequestError(message: handlerEndedMessage)))
                    return
                }
                self.request = inProgressRequest
                self.matches = requestMatches
                lock.unlock()

                if requestMatches.isEmpty {
                    completion(.success(ProcessRequestError(
                        message: "No matching credentials found for this verification request"
                    )))
                    return
                }

                // Convert to Pigeon types
                let matchesData = requestMatches.enumerated().map { (index, match) -> RequestMatch180137Data in
                    let fieldsData = match.requestedFields().map { field -> RequestedField180137Data in
                        RequestedField180137Data(
                            id: field.id,
                            displayableName: field.displayableName,
                            displayableValue: field.displayableValue,
                            selectivelyDisclosable: field.selectivelyDisclosable,
                            intentToRetain: field.intentToRetain,
                            required: field.required,
                            purpose: field.purpose
                        )
                    }
                    return RequestMatch180137Data(
                        index: Int64(index),
                        credentialId: match.credentialId(),
                        requestedFields: fieldsData
                    )
                }

                let info = Oid4vpMdocRequestInfo(
                    requestedBy: inProgressRequest.requestedBy(),
                    matches: matchesData,
                    verifierAuthentication: pigeonMdocVerifierAuthentication(
                        inProgressRequest.verifierAuthentication()),
                    responseHost: inProgressRequest.responseHost()
                )

                completion(.success(ProcessRequestSuccess(info: info)))
            } catch {
                completion(.success(ProcessRequestError(message: oid4vpErrorMessage(error))))
            }
        }
    }

    func submitResponse(
        matchIndex: Int64,
        approvedFieldIds: [String],
        completion: @escaping (Result<Oid4vpMdocResult, any Error>) -> Void
    ) {
        Task {
            do {
                lock.lock()
                guard let request = self.request else {
                    lock.unlock()
                    completion(.success(Oid4vpMdocError(message: "No active request. Call processRequest first.")))
                    return
                }

                guard matchIndex >= 0 && matchIndex < matches.count else {
                    lock.unlock()
                    completion(.success(Oid4vpMdocError(message: "Invalid match index")))
                    return
                }

                let selectedMatch = matches[Int(matchIndex)]
                lock.unlock()

                // Create approved response
                let approvedResponse = ApprovedResponse180137(
                    credentialId: selectedMatch.credentialId(),
                    approvedFields: approvedFieldIds
                )

                // Submit and get redirect URL
                let redirectUrl = try await request.respond(approvedResponse: approvedResponse)

                completion(.success(Oid4vpMdocSuccess(
                    message: "Presentation submitted successfully",
                    redirectUrl: redirectUrl
                )))
            } catch {
                completion(.success(Oid4vpMdocError(message: oid4vpErrorMessage(error))))
            }
        }
    }

    func cancel() throws {
        clearHandler()
    }

    /// Clears the handler and its state, and ends the setup or request in progress. Returns the
    /// new generation.
    @discardableResult
    private func clearHandler() -> Int {
        lock.lock()
        defer { lock.unlock() }
        generation += 1
        handler = nil
        request = nil
        matches = []
        keyManager = nil
        return generation
    }
}
