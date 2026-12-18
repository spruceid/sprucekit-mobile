import Foundation
import SpruceIDMobileSdk
import SpruceIDMobileSdkRs

#if canImport(IdentityDocumentServices)
import IdentityDocumentServices
#endif

/// DC API Adapter for iOS
///
/// Handles registering mDoc credentials with iOS IdentityDocumentProvider (iOS 26+), and the
/// copies that the DC API extension reads from the App Group.
class DcApiAdapter: DcApi {

    private let credentialPackAdapter: CredentialPackAdapter
    private var registeredCredentials: [String: RegisteredCredentialInfo] = [:]
    private let lock = NSLock()

    /// Registrations, copies and scope change together: a register that reads the scope must
    /// not interleave with a scope change, or it could put a departed user's credentials back.
    /// Each call waits for the one before it.
    private var lastCall: Task<Void, Never>?
    private let callLock = NSLock()

    private static let appGroupIdKey = "com.spruceid.sprucekit_mobile.dcapi.appGroupId"

    /// Prefix of the scope that holds the DC API copies, and that `DcApiActiveScope` holds. The
    /// app's own packs are never under it, so removing a copy never removes one of them.
    private static let copyScopePrefix = "dcapi-"

    private static func copyScope(_ scope: String) -> String { "\(copyScopePrefix)\(scope)" }

    private static func isCopyScope(_ scope: String) -> Bool { scope.hasPrefix(copyScopePrefix) }

    init(credentialPackAdapter: CredentialPackAdapter) {
        self.credentialPackAdapter = credentialPackAdapter
    }

    func syncCredentialsToAppGroup(
        appGroupId: String,
        packIds: [String],
        completion: @escaping (Result<DcApiResult, Error>) -> Void
    ) {
        // registerCredentials copies the packs to the App Group of setActiveScope.
        completion(.success(DcApiSuccess(
            message: "Sync not needed, registerCredentials copies the packs"
        )))
    }

    /// Checks the roots with the SDK parser that `Oid4vp.createHolder` and `Oid4vpMdoc.initialize`
    /// use, as on Android, and stores nothing: the DC API extension handles ISO 18013-7 Annex C
    /// requests, which don't use trusted verifier roots.
    func setTrustedVerifierRoots(
        trustedVerifierRoots: [String],
        completion: @escaping (Result<DcApiResult, Error>) -> Void
    ) {
        Task {
            do {
                _ = try Oid4vp180137(
                    credentials: [],
                    keystore: DeviceKeyStore(),
                    trustedVerifierRoots: trustedVerifierRoots
                )
            } catch {
                completion(.success(DcApiError(
                    message: "Invalid trusted verifier roots: \(oid4vpErrorMessage(error))"
                )))
                return
            }
            completion(.success(DcApiSuccess(
                message: "Trusted verifier roots checked; not stored on iOS (the extension handles Annex C requests)"
            )))
        }
    }

    func registerCredentials(
        packIds: [String],
        walletName: String?,
        completion: @escaping (Result<DcApiResult, Error>) -> Void
    ) {
        // walletName is only used on Android. iOS shows the app name from the extension's
        // Info.plist.
        serial(completion, failure: "Failed to register credentials") { [self] in
            // The DC API extension loads the packs from the App Group, under the active scope, so
            // it only ever sees the signed in user's copies. Once the app uses a scope, a missing
            // one means no user: clear the picker and copy nothing.
            let appGroupId = activeAppGroupId()
            let scope = DcApiActiveScope.get(appGroupId: appGroupId)
            if scope == nil && DcApiActiveScope.isRequired(appGroupId: appGroupId) {
                try await replaceRegistrations(keeping: [])
                setRegistered([])
                return DcApiError(message: "No active scope, the registered credentials were cleared")
            }

            let packs = packIds.compactMap { credentialPackAdapter.getNativePack(packId: $0) }
            if packs.count < packIds.count {
                print("DcApiAdapter: \(packIds.count - packs.count) packs were not found")
            }

            // Copies that are not in the new set go first.
            if let appGroupId, let scope {
                let storageManager = StorageManager(appGroupId: appGroupId)
                if Self.isCopyScope(scope) {
                    await removeCopies(
                        storageManager: storageManager,
                        scope: scope,
                        keep: Set(packs.map { $0.id })
                    )
                }
                for pack in packs {
                    do {
                        try await pack.save(storageManager: storageManager, scope: scope)
                    } catch {
                        print("DcApiAdapter: failed to save pack \(pack.id): \(type(of: error))")
                    }
                }
            }

            // The call replaces everything registered before, so an empty list clears the
            // system picker.
            let mdocs = packs.flatMap { pack in
                pack.list().compactMap { credential -> (id: String, docType: String)? in
                    guard let mdoc = credential.asMsoMdoc() else { return nil }
                    return (credential.id(), mdoc.doctype())
                }
            }
            try await replaceRegistrations(keeping: Set(mdocs.map { $0.id }))
            for pack in packs {
                do {
                    try await pack.registerUnregisteredIDProviderDocuments()
                } catch {
                    print("DcApiAdapter: failed to register pack \(pack.id): \(type(of: error))")
                }
            }

            setRegistered(mdocs)
            return DcApiSuccess(message: "Registered \(mdocs.count) credentials")
        }
    }

    func unregisterCredentials(
        credentialIds: [String],
        completion: @escaping (Result<DcApiResult, Error>) -> Void
    ) {
        serial(completion, failure: "Failed to unregister credentials") { [self] in
            for credentialId in credentialIds {
                // Unregister from iOS IdentityDocumentProvider (iOS 26+)
                if #available(iOS 26.0, *) {
                    #if canImport(IdentityDocumentServices)
                    let store = IdentityDocumentProviderRegistrationStore()
                    try await store.removeRegistration(forDocumentIdentifier: credentialId)
                    #endif
                }

                lock.lock()
                registeredCredentials.removeValue(forKey: credentialId)
                lock.unlock()
            }
            return DcApiSuccess(message: "Unregistered \(credentialIds.count) credentials")
        }
    }

    func setActiveScope(
        scope: String?,
        appGroupId: String?,
        completion: @escaping (Result<DcApiResult, Error>) -> Void
    ) {
        serial(completion, failure: "Failed to set the active scope") { [self] in
            guard let appGroupId else {
                return DcApiError(message: "An App Group is required to set the active scope")
            }
            // A scope change takes the previous user's credentials out of the picker and removes
            // their copies, in the same step, so no register can run in between.
            let next = scope.map(Self.copyScope)
            if let previous = DcApiActiveScope.get(appGroupId: appGroupId), previous != next {
                try await replaceRegistrations(keeping: [])
                setRegistered([])
                if Self.isCopyScope(previous) {
                    await removeCopies(
                        storageManager: StorageManager(appGroupId: appGroupId),
                        scope: previous,
                        keep: []
                    )
                }
            }
            guard DcApiActiveScope.set(next, appGroupId: appGroupId) else {
                return DcApiError(message: "Cannot open the defaults of App Group \(appGroupId)")
            }
            // registerCredentials copies the packs to this App Group.
            UserDefaults.standard.set(appGroupId, forKey: Self.appGroupIdKey)
            return DcApiSuccess(message: nil)
        }
    }

    func removeUnscopedCopies(completion: @escaping (Result<DcApiResult, Error>) -> Void) {
        // Earlier versions never copied packs on iOS, so none is unscoped.
        completion(.success(DcApiSuccess(message: "No unscoped copies on iOS")))
    }

    func getRegisteredCredentials() throws -> [RegisteredCredentialInfo] {
        lock.lock()
        let credentials = Array(registeredCredentials.values)
        lock.unlock()
        return credentials
    }

    func isSupported() throws -> Bool {
        if #available(iOS 26.0, *) {
            return true
        }
        return false
    }

    /// Runs body after the previous call ends, and reports a thrown error as a DcApiError.
    private func serial(
        _ completion: @escaping (Result<DcApiResult, Error>) -> Void,
        failure: String,
        _ body: @escaping () async throws -> DcApiResult
    ) {
        callLock.lock()
        let previous = lastCall
        lastCall = Task {
            await previous?.value
            let result: DcApiResult
            do {
                result = try await body()
            } catch {
                result = DcApiError(message: "\(failure): \(error.localizedDescription)")
            }
            completion(.success(result))
        }
        callLock.unlock()
    }

    /// The App Group of the last setActiveScope call, or nil when the app never set a scope.
    private func activeAppGroupId() -> String? {
        UserDefaults.standard.string(forKey: Self.appGroupIdKey)
    }

    private func setRegistered(_ mdocs: [(id: String, docType: String)]) {
        lock.lock()
        registeredCredentials.removeAll()
        for mdoc in mdocs {
            registeredCredentials[mdoc.id] = RegisteredCredentialInfo(
                credentialId: mdoc.id,
                docType: mdoc.docType,
                isRegistered: true
            )
        }
        lock.unlock()
    }

    /// Removes every registration whose document is not in documentIds.
    private func replaceRegistrations(keeping documentIds: Set<String>) async throws {
        #if canImport(IdentityDocumentServices)
        if #available(iOS 26.0, *) {
            let store = IdentityDocumentProviderRegistrationStore()
            let registrations: [any IdentityDocumentRegistration]
            do {
                registrations = try await store.registrations
            } catch IdentityDocumentProviderRegistrationStore.RegistrationError.notAuthorized {
                // Nothing can be registered before the user authorizes the app.
                return
            }
            for registration in registrations
            where !documentIds.contains(registration.documentIdentifier) {
                try await store.removeRegistration(
                    forDocumentIdentifier: registration.documentIdentifier
                )
            }
        }
        #endif
    }

    /// Removes the copies under scope not in keep. Credentials another pack lists stay.
    private func removeCopies(
        storageManager: StorageManager,
        scope: String,
        keep: Set<UUID>
    ) async {
        do {
            try await SpruceIDMobileSdk.CredentialPack.removeKeepingSharedCredentials(
                storageManager: storageManager,
                scope: scope,
                keep: keep
            )
        } catch {
            print("DcApiAdapter: failed to remove the copies: \(type(of: error))")
        }
    }
}
