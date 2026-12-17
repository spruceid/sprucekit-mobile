import Foundation
import SpruceIDMobileSdk
import SpruceIDMobileSdkRs

/// Error thrown by `Oid4vciJwsSigner`. Its description is the message.
///
/// `JwsSignatureError` is a flat error, which uniffi can't lift when a Swift callback throws it
/// (the Rust side panics). Rust receives any other error as `JwsSignatureError::Other` with the
/// error's description (`String(describing:)`), so the signer throws this type instead.
struct Oid4vciSignerError: Error, CustomStringConvertible {
    let description: String
}

/// JWS Signer implementation using KeyManager for OID4VCI proof of possession
class Oid4vciJwsSigner: JwsSigner, @unchecked Sendable {
    private let keyId: String
    private let jwk: Jwk

    init(keyId: String, jwk: Jwk) {
        self.keyId = keyId
        self.jwk = jwk
    }

    func fetchInfo() async throws -> JwsSignerInfo {
        do {
            return try await jwk.fetchInfo()
        } catch {
            throw Oid4vciSignerError(description: "Failed to read signer info: \(error)")
        }
    }

    // Throws only Oid4vciSignerError (see there). An authentication failure keeps the
    // "User authentication required" (retry) or "User authentication unavailable" marker, which
    // reaches Dart inside the error message.
    func signBytes(signingBytes: Data) async throws -> Data {
        let signature: [UInt8]
        do {
            signature = try KeyManager.signPayloadThrowing(
                id: keyId, payload: [UInt8](signingBytes),
                context: DeviceKeyAuthState.shared.currentContext())
        } catch let error as UserAuthenticationError {
            throw Oid4vciSignerError(description: error.message)
        } catch {
            throw Oid4vciSignerError(description: "Failed to sign: \(error)")
        }
        do {
            return try decodeDerSignature(signatureDer: Data(signature))
        } catch {
            throw Oid4vciSignerError(description: "Invalid signature: \(error)")
        }
    }
}

// MARK: - Session Registry

private actor Oid4vciSessionRegistry {
    final class SessionContext {
        let resolvedOffer: Oid4vciFacadeResolvedOffer
        var tokenState: Oid4vciFacadeCredentialTokenState
        let signer: Oid4vciJwsSigner
        let clientId: String
        let keyId: String
        let httpClient: Oid4vciAsyncHttpClient
        let redirectUrl: String?
        var waitingForAuthCode: Oid4vciFacadeWaitingForAuthorizationCode?

        init(
            resolvedOffer: Oid4vciFacadeResolvedOffer,
            tokenState: Oid4vciFacadeCredentialTokenState,
            signer: Oid4vciJwsSigner,
            clientId: String,
            keyId: String,
            httpClient: Oid4vciAsyncHttpClient,
            redirectUrl: String?,
            waitingForAuthCode: Oid4vciFacadeWaitingForAuthorizationCode? = nil
        ) {
            self.resolvedOffer = resolvedOffer
            self.tokenState = tokenState
            self.signer = signer
            self.clientId = clientId
            self.keyId = keyId
            self.httpClient = httpClient
            self.redirectUrl = redirectUrl
            self.waitingForAuthCode = waitingForAuthCode
        }
    }

    private var sessions: [String: SessionContext] = [:]

    func insert(id: String, ctx: SessionContext) { sessions[id] = ctx }
    func get(id: String) -> SessionContext? { sessions[id] }
    func remove(id: String) { sessions.removeValue(forKey: id) }
}

// MARK: - Adapter

/// OID4VCI Pigeon Adapter for iOS
///
/// Handles OpenID for Verifiable Credential Issuance flow
class Oid4vciAdapter: Oid4vci {

    private let registry = Oid4vciSessionRegistry()

    // MARK: Protocol methods

    func parseOffer(
        credentialOffer: String,
        supportedVersions: [Oid4vciVersion],
        completion: @escaping (Result<ParsedOfferMetadata, Error>) -> Void
    ) {
        Task {
            do {
                let httpClient = Oid4vciAsyncHttpClient()
                let client = facadeClient(clientId: "parse-offer-only", supportedVersions: supportedVersions)
                let offerUrl = normalizeOfferUrl(credentialOffer)
                let resolved = try await client.resolveOfferUrl(
                    httpClient: httpClient,
                    credentialOfferUrl: offerUrl
                )
                completion(.success(buildParsedOfferMetadata(resolved: resolved)))
            } catch {
                completion(.failure(error))
            }
        }
    }

    func runIssuance(
        credentialOffer: String,
        clientId: String,
        redirectUrl: String,
        keyId: String,
        didMethod: DidMethod,
        contextMap: [String: String]?,
        supportedVersions: [Oid4vciVersion],
        completion: @escaping (Result<Oid4vciResult, any Error>) -> Void
    ) {
        Task {
            do {
                let result = try await performIssuance(
                    credentialOffer: credentialOffer,
                    keyId: keyId,
                    supportedVersions: supportedVersions
                )
                completion(.success(result))
            } catch let error as SpruceIDMobileSdkRs.Oid4vciError {
                completion(.success(
                    presentationRequiredResult(error)
                        ?? Oid4vciError(message: error.localizedDescription)
                ))
            } catch {
                completion(.success(Oid4vciError(message: error.localizedDescription)))
            }
        }
    }

    func acceptOffer(
        credentialOffer: String,
        clientId: String,
        keyId: String,
        didMethod: DidMethod,
        redirectUrl: String?,
        supportedVersions: [Oid4vciVersion],
        allowMissingIssFor: [String]?,
        completion: @escaping (Result<OfferSession, Error>) -> Void
    ) {
        Task {
            do {
                let httpClient = Oid4vciAsyncHttpClient()
                let signer = try buildJwsSigner(keyId: keyId)
                let derivedClientId = try derivedClientId(keyId: keyId)
                let oid4vciClient = facadeClient(
                    clientId: derivedClientId,
                    supportedVersions: supportedVersions,
                    allowMissingIssFor: allowMissingIssFor ?? []
                )
                let offerUrl = normalizeOfferUrl(credentialOffer)
                let resolved = try await oid4vciClient.resolveOfferUrl(
                    httpClient: httpClient,
                    credentialOfferUrl: offerUrl
                )
                let tokenState = try await oid4vciClient.acceptOffer(
                    httpClient: httpClient,
                    credentialOffer: resolved
                )
                let sessionId = UUID().uuidString
                let ctx = Oid4vciSessionRegistry.SessionContext(
                    resolvedOffer: resolved,
                    tokenState: tokenState,
                    signer: signer,
                    clientId: derivedClientId,
                    keyId: keyId,
                    httpClient: httpClient,
                    redirectUrl: redirectUrl
                )
                await registry.insert(id: sessionId, ctx: ctx)
                completion(.success(OfferSession(
                    sessionId: sessionId,
                    metadata: buildParsedOfferMetadata(resolved: resolved)
                )))
            } catch {
                completion(.failure(error))
            }
        }
    }

    func continueWithTxCode(
        sessionId: String,
        txCode: String,
        completion: @escaping (Result<Oid4vciResult, Error>) -> Void
    ) {
        Task {
            guard let ctx = await registry.get(id: sessionId) else {
                completion(.success(Oid4vciError(message: "session not found")))
                return
            }
            guard case .requiresTxCode(let txState) = ctx.tokenState else {
                await registry.remove(id: sessionId)
                completion(.success(Oid4vciError(message: "session not in tx_code state")))
                return
            }
            do {
                let token = try await txState.proceed(httpClient: ctx.httpClient, txCode: txCode)
                let credentials = try await exchangeCredentialWithToken(ctx: ctx, token: token)
                await registry.remove(id: sessionId)
                completion(.success(Oid4vciSuccess(credentials: credentials)))
            } catch let error as SpruceIDMobileSdkRs.Oid4vciError {
                await registry.remove(id: sessionId)
                completion(.success(
                    presentationRequiredResult(error)
                        ?? Oid4vciError(message: error.localizedDescription)
                ))
            } catch {
                await registry.remove(id: sessionId)
                completion(.success(Oid4vciError(message: error.localizedDescription)))
            }
        }
    }

    func buildAuthorizationUrl(
        sessionId: String,
        completion: @escaping (Result<String?, Error>) -> Void
    ) {
        Task {
            guard let ctx = await registry.get(id: sessionId) else {
                completion(.success(nil))
                return
            }
            guard let redirect = ctx.redirectUrl, !redirect.isEmpty else {
                completion(.success(nil))
                return
            }
            guard case .requiresAuthorizationCode(let authState) = ctx.tokenState else {
                completion(.success(nil))
                return
            }
            do {
                let waiting = try await authState.proceed(httpClient: ctx.httpClient, redirectUrl: redirect)
                ctx.waitingForAuthCode = waiting
                completion(.success(waiting.redirectUrl()))
            } catch {
                completion(.success(nil))
            }
        }
    }

    func continueWithAuthorizationResponse(
        sessionId: String,
        callbackUrl: String,
        completion: @escaping (Result<Oid4vciResult, Error>) -> Void
    ) {
        Task {
            guard let ctx = await registry.get(id: sessionId) else {
                completion(.success(Oid4vciError(message: "session not found")))
                return
            }
            guard let waiting = ctx.waitingForAuthCode else {
                await registry.remove(id: sessionId)
                completion(.success(Oid4vciError(message: "session not awaiting authorization code")))
                return
            }
            do {
                let token = try await waiting.proceedWithCallbackUrl(httpClient: ctx.httpClient, callbackUrl: callbackUrl)
                let credentials = try await exchangeCredentialWithToken(ctx: ctx, token: token)
                await registry.remove(id: sessionId)
                completion(.success(Oid4vciSuccess(credentials: credentials)))
            } catch let error as SpruceIDMobileSdkRs.Oid4vciError {
                await registry.remove(id: sessionId)
                completion(.success(
                    presentationRequiredResult(error)
                        ?? Oid4vciError(message: error.localizedDescription)
                ))
            } catch {
                await registry.remove(id: sessionId)
                completion(.success(Oid4vciError(message: error.localizedDescription)))
            }
        }
    }

    func releaseSession(
        sessionId: String,
        completion: @escaping (Result<Void, Error>) -> Void
    ) {
        Task {
            await registry.remove(id: sessionId)
            completion(.success(()))
        }
    }

    // MARK: - Helpers

    /// Returns the pigeon result for `PresentationRequired`, nil for other
    /// variants. The SDK error is a uniffi flat error: the payload is the
    /// verbatim OID4VP authorization_request JSON. The SDK enum must stay
    /// qualified as `SpruceIDMobileSdkRs.Oid4vciError` — it collides with the
    /// pigeon class `Oid4vciError`.
    private func presentationRequiredResult(
        _ error: SpruceIDMobileSdkRs.Oid4vciError
    ) -> Oid4vciResult? {
        guard case let .PresentationRequired(message) = error else { return nil }
        return message.isEmpty
            ? Oid4vciError(message: "presentation required (missing authorization_request)")
            : Oid4vciPresentationRequired(authorizationRequestJson: message)
    }

    private func normalizeOfferUrl(_ credentialOffer: String) -> String {
        credentialOffer.starts(with: "openid-credential-offer://")
            ? credentialOffer
            : "openid-credential-offer://\(credentialOffer)"
    }

    /// Build the compatibility facade restricted to the caller-selected
    /// versions. An empty set means auto: prefer OID4VCI 1.0 (final) and
    /// transparently retry the legacy draft format when the issuer rejects the
    /// v1 request with a 400.
    private func facadeClient(
        clientId: String,
        supportedVersions: [Oid4vciVersion],
        allowMissingIssFor: [String] = []
    ) -> Oid4vciFacadeClient {
        Oid4vciFacadeClient.newAllowingMissingIss(
            clientId: clientId,
            supportedVersions: rustVersions(supportedVersions),
            credentialIssuers: allowMissingIssFor
        )
    }

    private func rustVersions(
        _ versions: [Oid4vciVersion]
    ) -> [SpruceIDMobileSdkRs.Oid4vciVersion] {
        versions.map { version in
            switch version {
            case .v1: return .v1
            case .legacy: return .legacy
            }
        }
    }

    // Throws when a protected key can't be created (no passcode, or no biometrics enrolled when
    // the policy doesn't allow the passcode), so Dart gets an error instead of a crash.
    private func buildJwsSigner(keyId: String) throws -> Oid4vciJwsSigner {
        let jwk = try KeyManager.getOrInsertJwk(
            id: keyId, userAuthentication: DeviceKeyAuthState.shared.policy)
        let didUrl = generateDidJwkUrl(jwk: jwk)
        jwk.setKid(kid: didUrl.description)
        return Oid4vciJwsSigner(keyId: keyId, jwk: jwk)
    }

    private func derivedClientId(keyId: String) throws -> String {
        let jwk = try KeyManager.getOrInsertJwk(
            id: keyId, userAuthentication: DeviceKeyAuthState.shared.policy)
        let didUrl = generateDidJwkUrl(jwk: jwk)
        return didUrl.did().description
    }

    private func buildParsedOfferMetadata(resolved: Oid4vciFacadeResolvedOffer) -> ParsedOfferMetadata {
        let rsGrantType: SpruceIDMobileSdkRs.GrantType = resolved.grantType()
        let grantType: GrantType
        switch rsGrantType {
        case .preAuthCodeNoTxCode:
            grantType = .preAuthCodeNoTxCode
        case .preAuthCodeWithTxCode:
            grantType = .preAuthCodeWithTxCode
        case .authorizationCode:
            grantType = .authorizationCode
        }
        return ParsedOfferMetadata(
            issuerId: resolved.credentialIssuer(),
            issuerDisplayName: resolved.issuerDisplayName(),
            credentialConfigurationIds: resolved.credentialConfigurationIds(),
            grantType: grantType,
            txCode: buildTxCodeMetadata(resolved: resolved)
        )
    }

    private func buildTxCodeMetadata(resolved: Oid4vciFacadeResolvedOffer) -> TxCodeMetadata? {
        guard let def = resolved.txCodeDefinition() else { return nil }
        let inputMode: TxCodeInputMode
        switch def.inputMode {
        case .numeric:
            inputMode = .numeric
        case .text:
            inputMode = .text
        }
        return TxCodeMetadata(
            inputMode: inputMode,
            length: def.length.map { Int64($0) },
            description: def.description
        )
    }

    /// Exchange every credential in the offer against the token. Loops over
    /// the offer's credential_configuration_ids and issues a fresh nonce + JWT
    /// proof per credential (the protocol requires a unique proof per request).
    private func exchangeAllCredentials(
        httpClient: Oid4vciAsyncHttpClient,
        clientId: String,
        audience: String,
        signer: Oid4vciJwsSigner,
        token: Oid4vciFacadeCredentialToken,
        configIds: [String]
    ) async throws -> [IssuedCredential] {
        var result: [IssuedCredential] = []
        for configId in configIds {
            let nonce = try await token.getNonce(httpClient: httpClient)
            let jwt = try await createJwtProof(
                issuer: clientId,
                audience: audience,
                expireInSecs: nil,
                nonce: nonce,
                signer: signer
            )
            let proofs = Proofs.jwt([jwt])
            let response = try await token.exchangeCredential(
                httpClient: httpClient,
                credential: .configuration(configId),
                proofs: proofs
            )
            switch response {
            case .deferred:
                throw NSError(
                    domain: "OID4VCI",
                    code: 1,
                    userInfo: [NSLocalizedDescriptionKey: "Deferred credentials not supported"]
                )
            case .immediate(let immediateResponse):
                result.append(contentsOf: immediateResponse.credentials.map { cred in
                    IssuedCredential(
                        payload: String(decoding: Data(cred.payload), as: UTF8.self),
                        format: formatToString(cred.format)
                    )
                })
            }
        }
        return result
    }

    private func exchangeCredentialWithToken(
        ctx: Oid4vciSessionRegistry.SessionContext,
        token: Oid4vciFacadeCredentialToken
    ) async throws -> [IssuedCredential] {
        return try await exchangeAllCredentials(
            httpClient: ctx.httpClient,
            clientId: ctx.clientId,
            audience: ctx.resolvedOffer.credentialIssuer(),
            signer: ctx.signer,
            token: token,
            configIds: ctx.resolvedOffer.credentialConfigurationIds()
        )
    }

    /// Convert native CredentialFormat enum to string for Pigeon API
    private func formatToString(_ format: SpruceIDMobileSdkRs.CredentialFormat) -> String {
        switch format {
        case .msoMdoc:
            return "mso_mdoc"
        case .jwtVcJson:
            return "jwt_vc_json"
        case .jwtVcJsonLd:
            return "jwt_vc_json-ld"
        case .ldpVc:
            return "ldp_vc"
        case .vcdm2SdJwt:
            return "vc+sd-jwt"
        case .dcSdJwt:
            return "dc+sd-jwt"
        case .cwt:
            return "cwt"
        case .opticalBarcodeCredential:
            return "optical_barcode_credential"
        case .other(let value):
            return value
        }
    }

    // MARK: - Legacy full-flow path (runIssuance wrapper)

    private func performIssuance(
        credentialOffer: String,
        keyId: String,
        supportedVersions: [Oid4vciVersion]
    ) async throws -> Oid4vciResult {
        let httpClient = Oid4vciAsyncHttpClient()
        let signer = try buildJwsSigner(keyId: keyId)
        let derivedClientId = try derivedClientId(keyId: keyId)
        let oid4vciClient = facadeClient(clientId: derivedClientId, supportedVersions: supportedVersions)
        let offerUrl = normalizeOfferUrl(credentialOffer)
        let offer = try await oid4vciClient.resolveOfferUrl(
            httpClient: httpClient,
            credentialOfferUrl: offerUrl
        )
        let credentialIssuer = offer.credentialIssuer()
        let state = try await oid4vciClient.acceptOffer(
            httpClient: httpClient,
            credentialOffer: offer
        )

        switch state {
        case .requiresAuthorizationCode(_):
            return Oid4vciError(message: "Authorization Code Grant not supported")
        case .requiresTxCode(_):
            return Oid4vciError(message: "Transaction Code not supported")
        case .ready(let credentialToken):
            let issuedCredentials = try await exchangeAllCredentials(
                httpClient: httpClient,
                clientId: derivedClientId,
                audience: credentialIssuer,
                signer: signer,
                token: credentialToken,
                configIds: offer.credentialConfigurationIds()
            )
            return Oid4vciSuccess(credentials: issuedCredentials)
        }
    }
}
