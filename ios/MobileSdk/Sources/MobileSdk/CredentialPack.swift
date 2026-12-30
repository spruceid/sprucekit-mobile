import CryptoKit
import Foundation
import SpruceIDMobileSdkRs

#if canImport(IdentityDocumentServices)
import IdentityDocumentServices
#endif

/// Controls the `invalidationDate` supplied to iOS IdentityDocumentServices when
/// an mdoc is registered for presentation over the Digital Credentials API.
public enum MdocInvalidationPolicy: Sendable {
    /// Set `invalidationDate` to the credential's MSO `validUntil`. Expired
    /// credentials are evicted by the OS and disappear from the picker. This is
    /// the default, and is backwards-compatible with previous SDK versions.
    case credentialExpiry
    /// Do not set an `invalidationDate` (`nil`). The credential remains in the
    /// picker after its natural expiry; the wallet is responsible for managing credential
    /// lifecycle.
    case never
}

/// A collection of ParsedCredentials with methods to interact with all instances.
///
/// A CredentialPack is a semantic grouping of Credentials for display in the wallet. For example,
/// the CredentialPack could represent:
/// - multiple copies of the same credential (for one-time use),
/// - different encodings of the same credential (JwtVC & JsonVC),
/// - multiple instances of the same credential type (vehicle title credentials for more than 1 vehicle).
///
/// A pack loaded from storage remembers the ids of the credentials it could not load, and keeps
/// them when it is saved or removes them when it is removed. `list()` shows only the loaded
/// credentials, `unloadedCredentialIds` the others, and `removeUnloadedCredentials` drops the ones
/// that are broken for good.
public class CredentialPack {
    /// Document types that are registered with the system identity document provider for
    /// presentation over the Digital Credentials API.
    ///
    /// A doctype must also be listed in the host app's
    /// `com.apple.developer.identity-document-services.document-provider.mobile-document-types`
    /// entitlement, otherwise registration fails.
    public static let idProviderDocumentTypes: Set<String> = [
        "org.iso.18013.5.1.mDL",
        "org.iso.23220.photoid.1"
    ]

    public let id: UUID
    private var credentials: [ParsedCredential]
    /// Ids of the credentials in the stored pack that could not be loaded, as found by `load`.
    private var unloaded: [Uuid]

    /// Initialize an empty CredentialPack.
    public init() {
        id = UUID()
        credentials = []
        unloaded = []
    }

    /// Initialize a CredentialPack from existing credentials.
    public init(id: UUID, credentials: [ParsedCredential]) {
        self.id = id
        self.credentials = credentials
        self.unloaded = []
    }

    /// Initialize a loaded CredentialPack that remembers the credentials it could not load.
    init(id: UUID, credentials: [ParsedCredential], unloadedCredentialIds: [Uuid]) {
        self.id = id
        self.credentials = credentials
        self.unloaded = unloadedCredentialIds
    }

    /// Ids of the credentials that are in the stored pack but could not be read or parsed when it
    /// was loaded, without duplicates and without the ids in `list()`. Empty for a pack that was
    /// not loaded from storage.
    ///
    /// A failure can be temporary (storage that is not available yet, such as a locked device) or
    /// permanent (a corrupt or unsupported entry). Loading the pack again shows which ids still fail.
    public var unloadedCredentialIds: [Uuid] {
        var seen = Set(credentials.map { credential in credential.id() })
        return unloaded.filter { credentialId in seen.insert(credentialId).inserted }
    }

    /// True when `unloadedCredentialIds` is not empty: the pack loaded only partially.
    public var hasUnloadedCredentials: Bool {
        !unloadedCredentialIds.isEmpty
    }

    /// Add a JwtVc to the CredentialPack.
    public func addJwtVc(jwtVc: JwtVc) -> [ParsedCredential] {
        credentials.append(ParsedCredential.newJwtVcJson(jwtVc: jwtVc))
        return credentials
    }

    /**
     * Try to add a credential and throws a ParsingException if not possible
     */
    public func tryAddRawCredential(rawCredential: String) throws
        -> [ParsedCredential] {
        if let credentials = try? addJwtVc(
            jwtVc: JwtVc.newFromCompactJws(jws: rawCredential)
        ) {
            return credentials
        } else if let credentials = try? addJsonVc(
            jsonVc: JsonVc.newFromJson(utf8JsonString: rawCredential)
        ) {
            return credentials
        } else if let credentials = try? addSdJwt(
            sdJwt: Vcdm2SdJwt.newFromCompactSdJwt(input: rawCredential)
        ) {
            return credentials
        } else if let credentials = try? addDcSdJwt(
            dcSdJwt: IetfSdJwtVc.newFromCompactSdJwt(input: rawCredential)
        ) {
            return credentials
        } else if let credentials = try? addCwt(
            cwt: Cwt.newFromBase10(payload: rawCredential)
        ) {
            return credentials
        } else {
            throw CredentialPackError.credentialParsing(
                reason: "Couldn't parse credential: \(rawCredential)"
            )
        }
    }

    /**
     * Try to add a credential, binding it to the provided per-credential key
     * alias, and throws a ParsingException if not possible.
     */
    public func tryAddRawCredential(rawCredential: String, keyAlias: String) throws
        -> [ParsedCredential] {
        if let credentials = try? addJwtVc(
            jwtVc: JwtVc.newFromCompactJwsWithKey(jws: rawCredential, keyAlias: keyAlias)
        ) {
            return credentials
        } else if let credentials = try? addJsonVc(
            jsonVc: JsonVc.newFromJsonWithKey(utf8JsonString: rawCredential, keyAlias: keyAlias)
        ) {
            return credentials
        } else if let credentials = try? addSdJwt(
            sdJwt: Vcdm2SdJwt.newFromCompactSdJwtWithKey(input: rawCredential, keyAlias: keyAlias)
        ) {
            return credentials
        } else if let credentials = try? addDcSdJwt(
            dcSdJwt: IetfSdJwtVc.newFromCompactSdJwtWithKey(input: rawCredential, keyAlias: keyAlias)
        ) {
            return credentials
        } else if let credentials = try? addCwt(
            cwt: Cwt.newFromBase10(payload: rawCredential)
        ) {
            return credentials
        } else {
            throw CredentialPackError.credentialParsing(
                reason: "Couldn't parse credential: \(rawCredential)"
            )
        }
    }

    /**
     * Try to add a raw mDoc with specified keyAlias
     */
    public func tryAddRawMdoc(
        rawCredential: String,
        keyAlias: String,
        invalidationPolicy: MdocInvalidationPolicy = .credentialExpiry
    ) async throws -> [ParsedCredential] {
        if let credentials = try? await addMDoc(
            mdoc: Mdoc.fromStringifiedDocument(
                stringifiedDocument: rawCredential,
                keyAlias: keyAlias
            ),
            invalidationPolicy: invalidationPolicy
        ) {
            return credentials
        } else if let credentials = try? await addMDoc(
            mdoc: Mdoc.newFromBase64urlEncodedIssuerSigned(
                base64urlEncodedIssuerSigned: rawCredential,
                keyAlias: keyAlias
            ),
            invalidationPolicy: invalidationPolicy
        ) {
            return credentials
        } else {
            throw CredentialPackError.credentialParsing(
                reason:
                    "The mdoc format is not supported. Credential = \(rawCredential)"
            )
        }
    }

    /**
     * Try to add a credential in any supported format (standard credential or mdoc),
     * optionally binding it to a per-credential key alias.
     *
     * When `keyAlias` is non-nil it is applied to every format so the stored
     * credential's `key_alias` is the key used to sign its presentation. Pass the
     * same key used to sign the OID4VCI proof at issuance, so it matches the
     * credential's `cnf`. The key must ALREADY EXIST: a missing alias throws
     * rather than minting a fresh key, because a freshly-generated key cannot
     * match a `cnf` fixed at issuance — the credential would store fine but could
     * never present successfully.
     *
     * BREAKING CHANGE: this replaces `tryAddAnyFormat(rawCredential:mdocKeyAlias:)`,
     * whose alias bound mdoc credentials only, so migrating callers must pass an
     * alias matching each credential's holder binding or the presentation will
     * fail verification.
     *
     * When `keyAlias` is nil the credential is stored without a per-credential key
     * (`key_alias == None`) and presents via the shared/fallback key — valid only
     * for issuer-signed non-mdoc formats. mdoc is device-bound and has no keyless
     * form, so a nil alias for an mdoc payload is rejected.
     *
     * @param rawCredential The raw credential data as a string
     * @param keyAlias The per-credential key alias (must already exist), or nil to store keyless
     * @return List of parsed credentials
     * @throws CredentialPackError if the credential cannot be parsed in any supported
     *   format, or if `keyAlias` is non-nil but no key exists for it
     */
    public func tryAddAnyFormatWithKey(rawCredential: String, keyAlias: String? = nil)
        async throws -> [ParsedCredential] {
        guard let keyAlias else {
            do {
                return try tryAddRawCredential(rawCredential: rawCredential)
            } catch {
                throw CredentialPackError.credentialParsing(
                    reason:
                        "The credential format is not supported. Credential = \(rawCredential). " +
                        "(If this is an mdoc, it is device-bound and requires the key alias " +
                        "provisioned at issuance — pass a non-nil keyAlias.)"
                )
            }
        }
        if !KeyManager.keyExists(id: keyAlias) {
            throw CredentialPackError.credentialParsing(
                reason:
                    "No signing key exists for alias '\(keyAlias)'. A per-credential key must " +
                    "already exist from issuance so it matches the credential's cnf binding; " +
                    "minting one here would produce a credential that can never present."
            )
        }
        do {
            return try tryAddRawCredential(rawCredential: rawCredential, keyAlias: keyAlias)
        } catch {
            // If that fails, try specifically as an mdoc with the provided keyAlias
            do {
                return try await tryAddRawMdoc(
                    rawCredential: rawCredential,
                    keyAlias: keyAlias
                )
            } catch {
                throw CredentialPackError.credentialParsing(
                    reason:
                        "The credential format is not supported in any format. Credential = \(rawCredential)"
                )
            }
        }
    }

    /**
     * Replaced by `tryAddAnyFormatWithKey(rawCredential:keyAlias:)`, which binds
     * the alias to every format rather than to mdoc alone.
     */
    @available(
        *, unavailable,
        renamed: "tryAddAnyFormatWithKey(rawCredential:keyAlias:)",
        message: "keyAlias now binds every format, not just mdoc; pass the key matching the credential's cnf."
    )
    public func tryAddAnyFormat(rawCredential: String, mdocKeyAlias: String)
        async throws -> [ParsedCredential] {
        fatalError("tryAddAnyFormat was replaced by tryAddAnyFormatWithKey")
    }

    /// Add a Cwt to the CredentialPack
    public func addCwt(cwt: Cwt) -> [ParsedCredential] {
        credentials.append(ParsedCredential.newCwt(cwt: cwt))
        return credentials
    }

    /// Add a JsonVc to the CredentialPack.
    public func addJsonVc(jsonVc: JsonVc) -> [ParsedCredential] {
        credentials.append(ParsedCredential.newLdpVc(jsonVc: jsonVc))
        return credentials
    }

    /// Add an SD-JWT to the CredentialPack.
    public func addSdJwt(sdJwt: Vcdm2SdJwt) -> [ParsedCredential] {
        credentials.append(ParsedCredential.newSdJwt(sdJwtVc: sdJwt))
        return credentials
    }

    public func addDcSdJwt(dcSdJwt: IetfSdJwtVc) -> [ParsedCredential] {
        credentials.append(ParsedCredential.newDcSdJwt(dcSdJwt: dcSdJwt))
        return credentials
    }

    #if canImport(IdentityDocumentServices)
        /// Resolve the `invalidationDate` to register for an mdoc, given a policy.
        @available(iOS 26.0, *)
        private static func resolveInvalidationDate(
            for mdoc: Mdoc,
            policy: MdocInvalidationPolicy
        ) throws -> Date? {
            switch policy {
            case .never:
                return nil
            case .credentialExpiry:
                let dateFormatter = ISO8601DateFormatter()
                let isoDateString = try mdoc.invalidationDate()
                // remove unsupported milliseconds
                let trimmedIsoString = isoDateString.replacingOccurrences(
                    of: "\\.\\d+",
                    with: "",
                    options: .regularExpression)
                guard let dateUntil = dateFormatter.date(from: trimmedIsoString) else {
                    throw CredentialPackError.idService(
                        reason: NSError(
                            domain: "CredentialPack",
                            code: -1,
                            userInfo: [
                                NSLocalizedDescriptionKey: "Failed to parse invalidation date"
                            ]
                        )
                    )
                }
                return dateUntil
            }
        }

        @available(iOS 26.0, *)
        private func addMDocToIDProvider(
            mdoc: Mdoc,
            invalidationPolicy: MdocInvalidationPolicy
        ) async throws {
            if Self.idProviderDocumentTypes.contains(mdoc.doctype()) {
                let store = IdentityDocumentProviderRegistrationStore()
                do {
                    let invalidationDate = try Self.resolveInvalidationDate(
                        for: mdoc,
                        policy: invalidationPolicy
                    )
                    let registration = MobileDocumentRegistration(
                        mobileDocumentType: mdoc.doctype(),
                        supportedAuthorityKeyIdentifiers: [],  // TODO
                        documentIdentifier: mdoc.id(),
                        invalidationDate: invalidationDate
                    )
                    try await store.addRegistration(registration)
                } catch IdentityDocumentProviderRegistrationStore.RegistrationError.notAuthorized {
                    print(
                        "Device not authorized to use id document store, did the user disable document registration?"
                    )
                } catch {
                    throw CredentialPackError.idService(
                        reason: error
                    )
                }
            }
        }
    #endif

    public func registerUnregisteredIDProviderDocuments(
        invalidationPolicy: MdocInvalidationPolicy = .credentialExpiry
    ) async throws {
        #if canImport(IdentityDocumentServices)
        if #available(iOS 26.0, *) {
            // checking first that there are any potential mdocs to add to the id provider
            // to avoid the authorization popup if not necessary
            var mdocs: [Mdoc] = []
            for credential in self.credentials {
                guard let mdoc = credential.asMsoMdoc() else { continue }
                if Self.idProviderDocumentTypes.contains(mdoc.doctype()) {
                    mdocs.append(mdoc)
                }
            }
            if mdocs.isEmpty {
                return
            }
            let store = IdentityDocumentProviderRegistrationStore()
            var storedRegistrations: [any IdentityDocumentRegistration]
            do {
                storedRegistrations = try await store.registrations
            } catch IdentityDocumentProviderRegistrationStore.RegistrationError.notAuthorized {
                // fetching registrations before the app has been authorized by user to use the id provider
                // (which happens at the time of registration of a credential) results in this error
                storedRegistrations = []
            } catch {
                throw CredentialPackError.idService(
                    reason: error
                )
            }
            for mdoc in mdocs {
                let matchingRegistration = storedRegistrations.first { storedRegistration in
                    storedRegistration.documentIdentifier == mdoc.id()
                }
                if matchingRegistration == nil {
                    try await self.addMDocToIDProvider(
                        mdoc: mdoc,
                        invalidationPolicy: invalidationPolicy
                    )
                }
            }
        }
        #endif
    }

    /// Add an Mdoc to the CredentialPack.
    public func addMDoc(
        mdoc: Mdoc,
        invalidationPolicy: MdocInvalidationPolicy = .credentialExpiry
    ) async throws -> [ParsedCredential] {
        #if canImport(IdentityDocumentServices)
        if #available(iOS 26.0, *) {
            try await self.addMDocToIDProvider(
                mdoc: mdoc, invalidationPolicy: invalidationPolicy)
        }
        #endif
        credentials.append(ParsedCredential.newMsoMdoc(mdoc: mdoc))
        return credentials
    }

    /// Get all status from all credentials async
    public func getStatusListsAsync(hasConnection: Bool) async -> [Uuid:
        CredentialStatusList] {
        var res = [Uuid: CredentialStatusList]()
        for credential in credentials {
            let credentialId = credential.id()
            if let cred = credential.asJsonVc() {
                if hasConnection {
                    do {
                        let status = try await cred.status()
                        if status.isRevoked() {
                            res[credentialId] = CredentialStatusList.revoked
                        } else if status.isSuspended() {
                            res[credentialId] = CredentialStatusList.suspended
                        } else {
                            res[credentialId] = CredentialStatusList.valid
                        }
                    } catch {
                        res[credentialId] = CredentialStatusList.undefined
                    }
                } else {
                    res[credentialId] = CredentialStatusList.unknown
                }
            } else if let cred = credential.asSdJwt() {
                if hasConnection {
                    do {
                        let status = try await cred.status()
                        res[credentialId] = CredentialStatusList.valid
                        for credentialStatus in status {
                            if credentialStatus.isRevoked() {
                                res[credentialId] = CredentialStatusList.revoked
                                break
                            } else if credentialStatus.isSuspended() {
                                res[credentialId] =
                                    CredentialStatusList.suspended
                            }
                        }
                    } catch {
                        res[credentialId] = CredentialStatusList.undefined
                    }
                } else {
                    res[credentialId] = CredentialStatusList.unknown
                }
            } else if let cred = credential.asCwt() {
                if hasConnection {
                    do {
                        let status = try await cred.status()
                        switch status {
                        case 0:
                            res[credentialId] = CredentialStatusList.valid
                        case 1:
                            res[credentialId] = CredentialStatusList.suspended
                        case 2:
                            res[credentialId] = CredentialStatusList.revoked
                        default:
                            res[credentialId] = CredentialStatusList.undefined
                        }
                    } catch {
                        res[credentialId] = CredentialStatusList.undefined
                    }
                } else {
                    res[credentialId] = CredentialStatusList.unknown
                }
            } else if credential.asDcSdJwt() != nil {
                // IETF SD-JWT VC (dc+sd-jwt) - status checking not yet implemented
                res[credentialId] = CredentialStatusList.undefined
            }
        }

        return res
    }

    /// Find credential claims from all credentials in this CredentialPack.
    public func findCredentialClaims(claimNames: [String]) -> [Uuid: [String:
        GenericJSON]] {
        Dictionary(
            uniqueKeysWithValues: list()
                .map { credential in
                    let claims: [String: GenericJSON] =
                        getCredentialClaims(credential: credential, claimNames: claimNames)
                    return (credential.id(), claims)
                }
        )
    }

    /// Find credential claims from a specific credential.
    public func getCredentialClaims(credential: ParsedCredential, claimNames: [String]) -> [String: GenericJSON] {

        if let mdoc = credential.asMsoMdoc() {
            if claimNames.isEmpty {
                return mdoc.jsonEncodedDetails()
            } else {
                return mdoc.jsonEncodedDetails(
                    containing: claimNames
                )
            }
        } else if let jwtVc = credential.asJwtVc() {
            if claimNames.isEmpty {
                return jwtVc.credentialClaims()
            } else {
                return jwtVc.credentialClaims(
                    containing: claimNames
                )
            }
        } else if let cwt = credential.asCwt() {
            if claimNames.isEmpty {
                return cwt.credentialClaims()
            } else {
                return cwt.credentialClaims(
                    containing: claimNames
                )
            }
        } else if let jsonVc = credential.asJsonVc() {
            if claimNames.isEmpty {
                return jsonVc.credentialClaims()
            } else {
                return jsonVc.credentialClaims(
                    containing: claimNames
                )
            }
        } else if let sdJwt = credential.asSdJwt() {
            if claimNames.isEmpty {
                return sdJwt.credentialClaims()
            } else {
                return sdJwt.credentialClaims(
                    containing: claimNames
                )
            }
        } else if let dcSdJwt = credential.asDcSdJwt() {
            if claimNames.isEmpty {
                return dcSdJwt.credentialClaims()
            } else {
                return dcSdJwt.credentialClaims(
                    containing: claimNames
                )
            }
        } else {
            var type: String
            do {
                type = try credential.intoGenericForm().type
            } catch {
                type = "unknown"
            }
            print("unsupported credential type: \(type)")
            return [:]
        }

    }

    /// Get credentials by id.
    public func get(credentialsIds: [Uuid]) -> [ParsedCredential] {
        return credentials.filter {
            credentialsIds.contains($0.id())
        }
    }

    /// Get a credential by id.
    public func get(credentialId: Uuid) -> ParsedCredential? {
        return credentials.first(where: { $0.id() == credentialId })
    }

    /// List all of the credentials in the CredentialPack.
    public func list() -> [ParsedCredential] {
        return credentials
    }

    /// End of life call: zeroizes the raw encodings of every credential in this pack, see
    /// `ParsedCredential.wipe()` for what each format wipes.
    ///
    /// Call it when the pack is no longer needed, for example after `remove(storageManager:scope:)`
    /// or on sign out, and do not use the pack after. The credentials are shared objects, so a
    /// presentation or another pack that holds one of them sees it wiped too. The pack is not
    /// changed in storage.
    ///
    /// JWT VC and LDP VC credentials keep the full credential (the compact JWS or the raw JSON, and
    /// the parsed claims) in memory until they are dropped. After the wipe, CWT and optical barcode
    /// credentials that are not already in the VdcCollection cannot be saved: `save` throws.
    public func wipe() {
        credentials.forEach { $0.wipe() }
    }

    /// Persists the CredentialPack in the StorageManager, and persists all credentials in the VdcCollection.
    ///
    /// If a credential already exists in the VdcCollection (matching on id), then it will be skipped without updating.
    ///
    /// The ids of credentials that could not be loaded with this pack stay in the saved pack, so a temporary
    /// loading failure does not drop them. They are not saved again to the VdcCollection.
    ///
    /// - Parameter scope: Optional isolation scope. When non-nil, the pack is stored under a
    ///   scope-prefixed key so `loadAll`/`list` filtered by the same scope only enumerate matching packs.
    ///   Credentials in the VdcCollection are NOT scoped (they remain in the shared namespace keyed by UUID).
    public func save(storageManager: StorageManagerInterface, scope: String? = nil) async throws {
        let vdcCollection = VdcCollection(engine: storageManager)
        for credential in list() {
            do {
                if var stored = try await vdcCollection.get(id: credential.id()) {
                    stored.payload.zeroize()
                } else {
                    // The FFI call copies the payload into Rust, so this copy can be zeroed.
                    var generic = try credential.intoGenericForm()
                    defer { generic.payload.zeroize() }
                    try await vdcCollection.add(credential: generic)
                }
            } catch {
                throw CredentialPackError.credentialStorage(
                    id: credential.id(),
                    reason: error
                )
            }
        }

        try await self.intoContents().save(storageManager: storageManager, scope: scope)
    }

    /// Remove this CredentialPack from the StorageManager.
    ///
    /// Credentials that are in this pack __are__ removed from the VdcCollection, including the ones that could
    /// not be loaded with this pack.
    ///
    /// - Parameter scope: Must match the scope used at save time (see `save(storageManager:scope:)`).
    public func remove(storageManager: StorageManagerInterface, scope: String? = nil) async throws {
        #if canImport(IdentityDocumentServices)
        if #available(iOS 26.0, *) {
            let store = IdentityDocumentProviderRegistrationStore()
            do {
                let storedRegistrations = try await store.registrations
                for credential in self.credentials {
                    guard let mdoc = credential.asMsoMdoc() else { continue }
                    if Self.idProviderDocumentTypes.contains(mdoc.doctype()) {
                        let matchingRegistration = storedRegistrations.first { storedRegistration in
                            storedRegistration.documentIdentifier == mdoc.id()
                        }
                        guard let documentIdentifier = matchingRegistration?.documentIdentifier else {
                            continue
                        }
                        try await store.removeRegistration(forDocumentIdentifier: documentIdentifier)
                    }
                }
                // A credential that could not be loaded can't be checked for its doctype, but a
                // registration uses the credential id as its document identifier.
                for credentialId in self.unloaded {
                    let isRegistered = storedRegistrations.contains { storedRegistration in
                        storedRegistration.documentIdentifier == credentialId
                    }
                    if isRegistered {
                        try await store.removeRegistration(forDocumentIdentifier: credentialId)
                    }
                }
            } catch {
                print("Failed to remove document from document store: \(error)")
            }
        }
        #endif
        try await self.intoContents().remove(storageManager: storageManager, scope: scope)
    }

    /// Drops credentials that are broken for good from this pack: removes their ids from the stored
    /// pack and deletes their VdcCollection entries. The loaded credentials and the rest of the pack
    /// are kept.
    ///
    /// Only the given ids that are in `unloadedCredentialIds` are considered, so the app decides what
    /// goes, for example after asking the user. Each one is read again first, and removed only when
    /// it is gone from the VdcCollection, or its stored bytes were read but cannot be decrypted,
    /// decoded or parsed. An id that loads now, or whose read fails for another reason (storage that
    /// is not available yet, such as a locked device), stays in the pack and in
    /// `unloadedCredentialIds`: load the pack again to use a credential that loads now.
    ///
    /// The stored pack is read again, and only the removed ids are taken out of it. Changes to this
    /// pack that are not saved yet, such as an added credential, stay in memory and are not
    /// written. Another CredentialPack instance for the same stored pack that saves later writes its
    /// own list of ids, which can put removed ids back: load the pack again after a cleanup rather
    /// than saving an instance loaded before it.
    ///
    /// The stored pack is saved before the entries are deleted. Each entry is read again just before
    /// its delete and kept if it reads now. A delete that fails, or that leaves the entry stored, is
    /// logged. Either way the entry stays, and no pack lists it. On iOS 26, a removed credential's
    /// identity document registration is removed too.
    ///
    /// The SDK does not lock the storage. Don't run this while the same pack or its credentials are
    /// saved elsewhere (another task, or an app extension that shares the storage): the stored pack
    /// is read and then written, so a pack saved in between loses its change.
    ///
    /// - Parameters:
    ///   - credentialIds: The ids to drop, from `unloadedCredentialIds`.
    ///   - scope: Must match the scope used at save time.
    /// - Returns: The ids that were removed from the pack.
    /// - Throws: `CredentialPackError.storage` if the stored pack could not be read again (or is no
    ///   longer stored) or could not be saved. The pack is then unchanged.
    @discardableResult
    public func removeUnloadedCredentials(
        storageManager: StorageManagerInterface,
        credentialIds: [Uuid],
        scope: String? = nil
    ) async throws -> [Uuid] {
        let vdcCollection = VdcCollection(engine: storageManager)
        let requested = Set(credentialIds)
        var removed: [Uuid] = []
        var toDelete: [Uuid] = []
        for credentialId in unloadedCredentialIds where requested.contains(credentialId) {
            switch try await Self.recheck(vdcCollection: vdcCollection, credentialId: credentialId) {
            case .missing:
                removed.append(credentialId)
            case .broken:
                removed.append(credentialId)
                toDelete.append(credentialId)
            case .keep:
                break
            }
        }
        if removed.isEmpty { return removed }

        let removedSet = Set(removed)
        let stored = try await storedContents(storageManager: storageManager, scope: scope)
        try await CredentialPackContents(
            id: id,
            credentials: stored.credentials.filter { credentialId in !removedSet.contains(credentialId) }
        ).save(storageManager: storageManager, scope: scope)
        unloaded.removeAll { credentialId in removedSet.contains(credentialId) }
        for credentialId in toDelete {
            try await Self.deleteIfStillBroken(vdcCollection: vdcCollection, credentialId: credentialId)
        }
        await Self.removeRegistrations(documentIdentifiers: removed)
        return removed
    }

    /// Deletes a credential that the recheck found broken, if it still is: an entry stored again since
    /// then is kept. The storage may return from a delete without deleting, so the delete is checked.
    private static func deleteIfStillBroken(vdcCollection: VdcCollection, credentialId: Uuid) async throws {
        guard try await recheck(vdcCollection: vdcCollection, credentialId: credentialId) == .broken else {
            print("kept credential '\(credentialId)': it changed after the recheck")
            return
        }
        do {
            try await vdcCollection.delete(id: credentialId)
        } catch {
            try rethrowIfCancelled(error)
            print("failed to remove credential '\(credentialId)': \(errorType(error))")
            return
        }
        if try await recheck(vdcCollection: vdcCollection, credentialId: credentialId) != .missing {
            print("credential '\(credentialId)' is still stored after removing it")
        }
    }

    /// Reads this pack's stored contents, so that a cleanup edits what is stored.
    private func storedContents(
        storageManager: StorageManagerInterface,
        scope: String?
    ) async throws -> CredentialPackContents {
        let stored: Data?
        do {
            stored = try await storageManager.get(key: CredentialPackContents.storageKey(id: id, scope: scope))
        } catch {
            try rethrowIfCancelled(error)
            throw CredentialPackError.storage(reason: error)
        }
        guard var data = stored else {
            throw CredentialPackError.storage(reason: CredentialPackError.notStored)
        }
        defer { data.zeroize() }
        do {
            return try CredentialPackContents(fromBytes: data)
        } catch {
            throw CredentialPackError.storage(reason: error)
        }
    }

    private enum Recheck { case missing, broken, keep }

    /// Reads a credential again. `broken` means the stored bytes were read and are unusable, which
    /// reading again does not change; any other read failure may pass, so the credential is kept.
    private static func recheck(vdcCollection: VdcCollection, credentialId: Uuid) async throws -> Recheck {
        var credential: SpruceIDMobileSdkRs.Credential
        do {
            guard let stored = try await vdcCollection.get(id: credentialId) else { return .missing }
            credential = stored
        } catch VdcCollectionError.DeserializeFailed {
            return .broken
        } catch VdcCollectionError.LoadFailed(StorageManagerError.CouldNotDecryptValue) {
            return .broken
        } catch {
            try rethrowIfCancelled(error)
            return .keep
        }
        defer { credential.payload.zeroize() }
        do {
            // The parsed credential is not used, so its decoded claims are wiped at once.
            try ParsedCredential.parseFromCredential(credential: credential).wipe()
            return .keep
        } catch is CredentialDecodingError {
            return .broken
        } catch {
            try rethrowIfCancelled(error)
            return .keep
        }
    }

    /// Removes the identity document registrations of credentials that are no longer stored. A
    /// registration uses the credential id as its document identifier.
    private static func removeRegistrations(documentIdentifiers: [Uuid]) async {
        #if canImport(IdentityDocumentServices)
        if #available(iOS 26.0, *) {
            let store = IdentityDocumentProviderRegistrationStore()
            do {
                let registered = Set(try await store.registrations.map { registration in
                    registration.documentIdentifier
                })
                for documentIdentifier in documentIdentifiers where registered.contains(documentIdentifier) {
                    try await store.removeRegistration(forDocumentIdentifier: documentIdentifier)
                }
            } catch {
                print("Failed to remove document from document store: \(error)")
            }
        }
        #endif
    }

    /// Lists the ids of the stored packs under the given scope that cannot be read or parsed: the
    /// packs that `CredentialPackContents.list` and `loadAll` skip. An id is the part of the storage
    /// key after the pack prefix, normally the pack's UUID.
    ///
    /// A pack can fail for a while (storage that is not available yet, such as a locked device) or
    /// for good. See `removeUnreadablePack` to delete one that is broken for good.
    ///
    /// - Throws: `CredentialPackError.listing` if the storage cannot be listed.
    public static func listUnreadablePacks(
        storageManager: StorageManagerInterface,
        scope: String? = nil
    ) async throws -> [String] {
        let prefix = CredentialPackContents.storagePrefix(scope: scope)
        let files: [Key]
        do {
            files = try await storageManager.list()
        } catch {
            try rethrowIfCancelled(error)
            throw CredentialPackError.listing(reason: error)
        }
        var unreadable: [String] = []
        for file in files where CredentialPackContents.matches(key: file, prefix: prefix, scope: scope) {
            if case .unreadable = try await readPack(storageManager: storageManager, key: file) {
                unreadable.append(String(file.dropFirst(prefix.count)))
            }
        }
        return unreadable
    }

    /// Deletes a stored pack file under the given scope that is broken for good.
    ///
    /// Only a pack that the storage lists under the scope is considered. It is read again first, and
    /// deleted only when its bytes were read but cannot be decrypted or parsed. A pack that reads
    /// now, is not listed, or whose read fails for another reason (storage that is not available
    /// yet, such as a locked device) is kept. The credentials the pack listed cannot be known, so
    /// their VdcCollection entries stay.
    ///
    /// - Parameters:
    ///   - packId: An id from `listUnreadablePacks`.
    ///   - scope: Must match the scope used at save time.
    /// - Returns: True if the pack file was deleted.
    /// - Throws: `CredentialPackError.listing` if the storage cannot be listed, and
    ///   `CredentialPackError.removing` if the pack file could not be deleted or is still listed
    ///   after the delete.
    @discardableResult
    public static func removeUnreadablePack(
        storageManager: StorageManagerInterface,
        packId: String,
        scope: String? = nil
    ) async throws -> Bool {
        let key = CredentialPackContents.storagePrefix(scope: scope) + packId
        guard try await isListed(storageManager: storageManager, key: key) else { return false }
        guard case .unreadable(broken: true) = try await readPack(storageManager: storageManager, key: key)
        else { return false }
        do {
            try await storageManager.remove(key: key)
        } catch {
            try rethrowIfCancelled(error)
            throw CredentialPackError.removing(reason: error)
        }
        // A storage can return from `remove` without deleting (the bundled one ignores delete
        // errors), so the delete is checked.
        let stillListed: Bool
        do {
            stillListed = try await isListed(storageManager: storageManager, key: key)
        } catch CredentialPackError.listing(let reason) {
            throw CredentialPackError.removing(reason: reason)
        }
        if stillListed {
            throw CredentialPackError.removing(reason: CredentialPackError.stillStored)
        }
        return true
    }

    private static func isListed(storageManager: StorageManagerInterface, key: Key) async throws -> Bool {
        do {
            return try await storageManager.list().contains(key)
        } catch {
            try rethrowIfCancelled(error)
            throw CredentialPackError.listing(reason: error)
        }
    }

    private enum PackRead {
        case readable, missing
        /// `broken`: the bytes were read and cannot be decrypted or parsed.
        case unreadable(broken: Bool)
    }

    private static func readPack(storageManager: StorageManagerInterface, key: Key) async throws -> PackRead {
        var data: Data
        do {
            guard let stored = try await storageManager.get(key: key) else { return .missing }
            data = stored
        } catch StorageManagerError.CouldNotDecryptValue {
            return .unreadable(broken: true)
        } catch {
            try rethrowIfCancelled(error)
            return .unreadable(broken: false)
        }
        defer { data.zeroize() }
        do {
            _ = try CredentialPackContents(fromBytes: data)
            return .readable
        } catch {
            return .unreadable(broken: true)
        }
    }

    /// Loads all CredentialPacks from the StorageManager.
    ///
    /// A pack that fails to load is logged and skipped, so one bad pack does not hide the others;
    /// `listUnreadablePacks` lists them. A pack that loads with some credentials missing reports them
    /// in `unloadedCredentialIds`.
    ///
    /// - Parameter scope: When non-nil, returns only packs saved under this scope.
    public static func loadAll(storageManager: StorageManagerInterface, scope: String? = nil)
        async throws -> [CredentialPack] {
        let vdcCollection = VdcCollection(engine: storageManager)
        var packs: [CredentialPack] = []
        for contents in try await CredentialPackContents.list(storageManager: storageManager, scope: scope) {
            do {
                packs.append(try await contents.load(vdcCollection: vdcCollection))
            } catch {
                try rethrowIfCancelled(error)
                print("skipping CredentialPack '\(contents.id)' that could not be loaded: \(errorType(error))")
            }
        }
        return packs
    }

    /// Loads a single CredentialPack by id from the StorageManager.
    ///
    /// - Parameter scope: Must match the scope used at save time.
    /// - Returns: The loaded pack, or nil if no pack with that id exists under the given scope.
    public static func load(
        storageManager: StorageManagerInterface,
        id: UUID,
        scope: String? = nil
    ) async throws -> CredentialPack? {
        let key = CredentialPackContents.storageKey(id: id, scope: scope)
        guard var data = try await storageManager.get(key: key) else { return nil }
        defer { data.zeroize() }
        let contents = try CredentialPackContents(fromBytes: data)
        return try await contents.load(
            vdcCollection: VdcCollection(engine: storageManager)
        )
    }

    /// Removes the CredentialPacks under scope whose id is not in keep.
    ///
    /// Unlike `remove(storageManager:scope:)`, a credential that another stored pack lists, under
    /// any scope, stays, and ID Provider registrations are not changed. If another pack cannot be
    /// read, every credential stays.
    ///
    /// - Parameter scope: When nil, removes only packs saved without a scope.
    /// - Returns: The number of packs removed.
    @discardableResult
    public static func removeKeepingSharedCredentials(
        storageManager: StorageManagerInterface,
        scope: String?,
        keep: Set<UUID> = []
    ) async throws -> Int {
        try await CredentialPackContents.removeKeepingSharedCredentials(
            storageManager: storageManager,
            scope: scope,
            keep: keep
        )
    }

    /// The loaded credentials' ids, then the ids of those that could not be loaded.
    private func intoContents() -> CredentialPackContents {
        var seen = Set<Uuid>()
        return CredentialPackContents(
            id: self.id,
            credentials: (self.credentials.map { credential in credential.id() } + self.unloaded)
                .filter { credentialId in seen.insert(credentialId).inserted }
        )
    }
}

/// Metadata for a CredentialPack, as loaded from the StorageManager.
public struct CredentialPackContents {
    private static let basePrefix = "CredentialPack:"
    private let idKey = "id"
    private let credentialsKey = "credentials"

    /// Compose the storage prefix for a given scope. Unscoped (`nil`) returns the legacy
    /// "CredentialPack:" prefix; scoped returns "user-{scope}-CredentialPack:".
    internal static func storagePrefix(scope: String?) -> String {
        guard let scope = scope else { return basePrefix }
        return "user-\(scope)-\(basePrefix)"
    }

    /// Compose the storage key for a pack id under an optional scope.
    /// Uses `-` (not `/`) as separator to match Android and avoid subdir creation.
    internal static func storageKey(id: UUID, scope: String?) -> String {
        "\(storagePrefix(scope: scope))\(id)"
    }
    public let id: UUID
    let credentials: [Uuid]

    public init(id: UUID, credentials: [Uuid]) {
        self.id = id
        self.credentials = credentials
    }

    public init(fromBytes data: Data) throws {
        let json: [String: GenericJSON]
        do {
            json = try JSONDecoder().decode(
                [String: GenericJSON].self,
                from: data
            )
        } catch {
            throw CredentialPackError.contentsNotJSON(reason: error)
        }

        switch json[idKey] {
        case .string(let id):
            guard let id = UUID(uuidString: id) else {
                throw CredentialPackError.idNotUUID(id: id)
            }
            self.id = id
        case nil:
            throw CredentialPackError.idMissingFromContents
        default:
            throw CredentialPackError.idNotString(value: json[idKey]!)

        }

        switch json[credentialsKey] {
        case .array(let credentialIds):
            self.credentials = try credentialIds.map { id in
                switch id {
                case .string(let id):
                    id
                default:
                    throw CredentialPackError.credentialIdNotString(value: id)
                }
            }
        case nil:
            throw CredentialPackError.credentialIdsMissingFromContents
        default:
            throw CredentialPackError.credentialIdsNotArray(
                value: json[credentialsKey]!
            )
        }
    }

    /// Loads all of the credentials from the VdcCollection for this CredentialPack.
    ///
    /// A credential that is missing from the VdcCollection, or that cannot be loaded or parsed, is
    /// logged and skipped: the pack is returned with the remaining credentials. The pack remembers
    /// the ids of the credentials that could not be loaded or parsed (not the missing ones): saving
    /// the pack keeps them, and removing the pack removes them.
    public func load(vdcCollection: VdcCollection) async throws
        -> CredentialPack {
        var credentials: [ParsedCredential] = []
        var unloadedCredentialIds: [Uuid] = []
        for credentialId in self.credentials {
            do {
                guard
                    var credential = try await vdcCollection.get(
                        id: credentialId
                    )
                else {
                    print(
                        "skipping credential '\(credentialId)' of CredentialPack '\(id)': not in the VdcCollection"
                    )
                    continue
                }
                // Parsing copies the payload into Rust, so this copy is no longer needed.
                defer { credential.payload.zeroize() }
                credentials.append(
                    try ParsedCredential.parseFromCredential(
                        credential: credential
                    )
                )
            } catch {
                try rethrowIfCancelled(error)
                print(
                    "skipping credential '\(credentialId)' of CredentialPack '\(id)' that could not be loaded: "
                        + errorType(error)
                )
                unloadedCredentialIds.append(credentialId)
            }
        }

        return CredentialPack(id: self.id, credentials: credentials, unloadedCredentialIds: unloadedCredentialIds)
    }

    /// Clears all CredentialPacks under the given scope.
    ///
    /// - Parameter scope: When nil, clears only legacy unscoped packs. When non-nil, clears only that scope's packs.
    public static func clear(storageManager: StorageManagerInterface, scope: String? = nil)
        async throws {
        let prefix = Self.storagePrefix(scope: scope)
        do {
            try await storageManager.list()
                .filter { file in Self.matches(key: file, prefix: prefix, scope: scope) }
                .asyncForEach { file in
                    try await storageManager.remove(key: file)
                }
        } catch {
            throw CredentialPackError.clearing(reason: error)
        }
    }

    /// Lists all CredentialPacks under the given scope.
    ///
    /// These can then be individually loaded. For eager loading of all packs, see `CredentialPack.loadAll`.
    ///
    /// A pack that cannot be read or parsed is logged and skipped, so one bad entry does not hide the
    /// others. Only a failure to list the storage throws.
    public static func list(storageManager: StorageManagerInterface, scope: String? = nil)
        async throws -> [CredentialPackContents] {
        let prefix = Self.storagePrefix(scope: scope)
        let files: [Key]
        do {
            files = try await storageManager.list()
        } catch {
            try rethrowIfCancelled(error)
            throw CredentialPackError.listing(reason: error)
        }

        var packs: [CredentialPackContents] = []
        for file in files where Self.matches(key: file, prefix: prefix, scope: scope) {
            // Log the pack id only: a scoped key embeds the scope, which can identify the user.
            let packId = file.dropFirst(prefix.count)
            do {
                guard var contents = try await storageManager.get(key: file)
                else {
                    print("skipping CredentialPack '\(packId)': listed but missing from storage")
                    continue
                }
                defer { contents.zeroize() }
                packs.append(try CredentialPackContents(fromBytes: contents))
            } catch {
                try rethrowIfCancelled(error)
                print("skipping CredentialPack '\(packId)' that could not be loaded: \(errorType(error))")
            }
        }
        return packs
    }

    /// Prefix match with legacy-mode exclusion of scoped keys.
    /// When scope is nil we want only "CredentialPack:..." and must reject "user-X-CredentialPack:..."
    /// since the latter also contains the base prefix as a substring.
    static func matches(key: String, prefix: String, scope: String?) -> Bool {
        guard key.hasPrefix(prefix) else { return false }
        if scope == nil {
            return !key.hasPrefix("user-")
        }
        return true
    }

    /// Whether key is the key of a CredentialPack, under any scope or none.
    private static func isPackKey(_ key: String) -> Bool {
        key.hasPrefix(basePrefix) || (key.hasPrefix("user-") && key.contains("-\(basePrefix)"))
    }

    /// See `CredentialPack.removeKeepingSharedCredentials(storageManager:scope:keep:)`.
    static func removeKeepingSharedCredentials(
        storageManager: StorageManagerInterface,
        scope: String?,
        keep: Set<UUID>
    ) async throws -> Int {
        let keys = try await storageManager.list()
        let prefix = Self.storagePrefix(scope: scope)
        let keptKeys = Set(keep.map { Self.storageKey(id: $0, scope: scope) })
        let removedKeys = keys.filter { key in
            Self.matches(key: key, prefix: prefix, scope: scope) && !keptKeys.contains(key)
        }
        if removedKeys.isEmpty { return 0 }
        let removedKeySet = Set(removedKeys)

        var keepEveryCredential = false
        var otherCredentials = Set<Uuid>()
        for key in keys where !removedKeySet.contains(key) && Self.isPackKey(key) {
            do {
                guard var bytes = try await storageManager.get(key: key) else { continue }
                defer { bytes.zeroize() }
                otherCredentials.formUnion(try CredentialPackContents(fromBytes: bytes).credentials)
            } catch {
                try rethrowIfCancelled(error)
                keepEveryCredential = true
            }
        }

        let vdcCollection = VdcCollection(engine: storageManager)
        for key in removedKeys {
            var credentials: [Uuid] = []
            do {
                if var bytes = try await storageManager.get(key: key) {
                    defer { bytes.zeroize() }
                    credentials = try CredentialPackContents(fromBytes: bytes).credentials
                }
            } catch {
                try rethrowIfCancelled(error)
            }
            if !keepEveryCredential {
                for credential in credentials where !otherCredentials.contains(credential) {
                    do {
                        try await vdcCollection.delete(id: credential)
                    } catch {
                        print("failed to remove Credential '\(credential)' from the VdcCollection")
                    }
                }
            }
            do {
                try await storageManager.remove(key: key)
            } catch {
                throw CredentialPackError.removing(reason: error)
            }
        }
        return removedKeys.count
    }

    public func save(storageManager: StorageManagerInterface, scope: String? = nil) async throws {
        // A storage manager that keeps the value shares this buffer, so copy on write leaves its
        // bytes intact and only this copy is zeroed.
        var bytes = try self.toBytes()
        defer { bytes.zeroize() }
        do {
            try await storageManager.add(key: Self.storageKey(id: self.id, scope: scope), value: bytes)
        } catch {
            throw CredentialPackError.storage(reason: error)
        }
    }

    private func toBytes() throws -> Data {
        do {
            let json = [
                idKey: GenericJSON.string(self.id.uuidString),
                credentialsKey: GenericJSON.array(
                    self.credentials.map { id in
                        GenericJSON.string(id)
                    }
                )
            ]

            return try JSONEncoder().encode(json)
        } catch {
            throw CredentialPackError.contentsEncoding(reason: error)
        }
    }

    /// Remove this CredentialPack from the StorageManager.
    ///
    /// Credentials that are in this pack __are__ removed from the VdcCollection.
    public func remove(storageManager: StorageManagerInterface, scope: String? = nil) async throws {
        let vdcCollection = VdcCollection(engine: storageManager)
        await self.credentials.asyncForEach { credential in
            do {
                try await vdcCollection.delete(id: credential)
            } catch {
                print(
                    "failed to remove Credential '\(credential)' from the VdcCollection"
                )
            }
        }

        do {
            try await storageManager.remove(key: Self.storageKey(id: self.id, scope: scope))
        } catch {
            throw CredentialPackError.removing(reason: error)
        }
    }
}

/// Rethrows when the current task was cancelled, so that skipping a bad entry never hides a cancellation.
private func rethrowIfCancelled(_ error: Error) throws {
    if error is CancellationError {
        throw error
    }
    try Task.checkCancellation()
}

/// Describes an error for logging by its type, plus the enum case when the case has associated
/// values. The associated values themselves are never logged: they may hold storage keys or
/// credential contents.
private func errorType(_ error: Error) -> String {
    let type = String(reflecting: Swift.type(of: error))
    let mirror = Mirror(reflecting: error)
    guard mirror.displayStyle == .enum, let label = mirror.children.first?.label else { return type }
    return "\(type).\(label)"
}

enum CredentialPackError: Error, Sendable {
    /// Failed to list CredentialPackContents from storage.
    case listing(reason: Error)
    /// Failed to clear CredentialPacks from storage.
    case clearing(reason: Error)
    /// Failed to remove CredentialPackContents from storage.
    case removing(reason: Error)
    /// Failed to save CredentialPackContents to storage.
    case storage(reason: Error)
    /// Failed to store a new credential when saving a CredentialPack.
    case credentialStorage(id: Uuid, reason: Error)
    /// Could not interpret the file payload as JSON when loading a CredentialPackContents from storage.
    case contentsNotJSON(reason: Error)
    /// Failed to encode CredentialPackContents as JSON.
    case contentsEncoding(reason: Error)
    /// The ID is missing from the CredentialPackContents when loading from storage.
    case idMissingFromContents
    /// The CredentialPackContents ID could not be parsed as a JSON String when loading from storage.
    case idNotString(value: GenericJSON)
    /// The CredentialPackContents ID could not be parsed as a UUID when loading from storage.
    case idNotUUID(id: String)
    /// The credential IDs are missing from the CredentialPackContents when loading from storage.
    case credentialIdsMissingFromContents
    /// The CredentialPackContents credential IDs could not be parsed as a JSON Array when loading from storage.
    case credentialIdsNotArray(value: GenericJSON)
    /// A CredentialPackContents credential ID could not be parsed as a JSON String when loading from storage.
    case credentialIdNotString(value: GenericJSON)
    /// The raw credential could not be parsed.
    case credentialParsing(reason: String)
    /// Failed to add identity document to store
    case idService(reason: Error)
    /// The CredentialPack is not in storage.
    case notStored
    /// The CredentialPack is still in storage after it was removed.
    case stillStored
}

public enum CredentialStatusList: String {
    init?(from string: String) {
        self.init(rawValue: string.uppercased())
    }

    /// Valid credential
    case valid = "VALID"
    /// Credential revoked
    case revoked = "REVOKED"
    /// Credential suspended
    case suspended = "SUSPENDED"
    /// No connection
    case unknown = "UNKNOWN"
    /// Invalid credential
    case invalid = "INVALID"
    /// Credential doesn't have status list
    case undefined = "UNDEFINED"
    /// Credential is pending approval
    case pending = "PENDING"
    /// Credential is ready to be claimed
    case ready = "READY"
}
