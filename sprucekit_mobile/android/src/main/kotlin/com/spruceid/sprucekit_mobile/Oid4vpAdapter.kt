package com.spruceid.sprucekit_mobile

import android.content.Context
import com.spruceid.mobile.sdk.KeyManager
import com.spruceid.mobile.sdk.UserAuthenticationRequiredException
import com.spruceid.mobile.sdk.UserAuthenticationUnavailableException
import com.spruceid.mobile.sdk.rs.DidMethod
import com.spruceid.mobile.sdk.rs.DidMethodUtils
import com.spruceid.mobile.sdk.rs.DynamicCredentialProvider
import com.spruceid.mobile.sdk.rs.DynamicCredentialOffer as RsDynamicCredentialOffer
import com.spruceid.mobile.sdk.rs.Oid4vpException
import com.spruceid.mobile.sdk.rs.Oid4vpFacadeException
import com.spruceid.mobile.sdk.rs.Oid4vpHolder
import com.spruceid.mobile.sdk.rs.Oid4vpPresentableCredential
import com.spruceid.mobile.sdk.rs.Oid4vpPresentationSigner
import com.spruceid.mobile.sdk.rs.Oid4vpSession
import com.spruceid.mobile.sdk.rs.ParsedCredential
import com.spruceid.mobile.sdk.rs.PresentationException
import com.spruceid.mobile.sdk.rs.VerifierAuthentication
import com.spruceid.mobile.sdk.rs.Oid4vpVersion as RsOid4vpVersion
import com.spruceid.mobile.sdk.rs.Oid4vpResponseOptions as RsResponseOptions
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch

/**
 * Signer implementation for OID4VP presentation
 */
class Oid4vpSigner(private val keyId: String) : Oid4vpPresentationSigner {
    private val keyManager = KeyManager()
    private val didJwk = DidMethodUtils(DidMethod.JWK)

    // Only the fallback/legacy key is created on demand; a per-credential key
    // must already exist from issuance, else it can't match the cnf binding.
    // Creating the fallback key with the current policy throws
    // UserAuthenticationUnavailableException when the device can't satisfy the policy.
    private fun ensureKey(keyId: String): String {
        val mayGenerate = keyId.isEmpty() || keyId == this.keyId
        val resolvedId = if (mayGenerate) this.keyId.ifEmpty { DEFAULT_KEY_ID } else keyId
        if (!keyManager.keyExists(resolvedId)) {
            require(mayGenerate) {
                "No signing key for per-credential kid '$resolvedId'; it must exist from issuance"
            }
            keyManager.generateSigningKey(
                id = resolvedId,
                userAuthentication = DeviceKeyAuthState.policy
            )
        }
        return resolvedId
    }

    /**
     * Creates the fallback/legacy key if it doesn't exist yet.
     *
     * [Oid4vpAdapter.createHolder] calls this before handing the signer to Rust: Rust calls the
     * non-throwing [jwk], [did] and [verificationMethod] before [sign], and an exception thrown
     * there makes the Rust side panic, so a protected key that can't be created must fail here.
     * @throws UserAuthenticationUnavailableException if the device can't satisfy the policy.
     */
    fun prepareFallbackKey() {
        ensureKey(keyId)
    }

    // Backs jwk, did and verificationMethod, which the Rust callback interface declares as
    // non-throwing. The fallback key already exists (prepareFallbackKey), so this fails for a
    // missing per-credential key, a key deleted since createHolder, or a keystore error.
    private fun jwkFor(keyId: String): String {
        val resolvedId = try {
            ensureKey(keyId)
        } catch (e: Exception) {
            throw IllegalStateException("Oid4vpSigner: no usable key for kid '$keyId': ${e.message}", e)
        }
        return keyManager.getJwk(resolvedId)?.toString()
            ?: throw IllegalStateException("Oid4vpSigner: no public key for kid '$resolvedId'")
    }

    // Throws only Oid4vpFacadeException, the type the Rust callback interface declares: any other
    // throwable crossing the callback makes the Rust side panic. An authentication failure keeps
    // the "User authentication required" (retry) or "User authentication unavailable" marker.
    override suspend fun sign(keyId: String, payload: ByteArray): ByteArray {
        val message = try {
            return keyManager.signPayload(ensureKey(keyId), payload)
                ?: throw IllegalStateException("no signing key")
        } catch (e: UserAuthenticationRequiredException) {
            e.message ?: UserAuthenticationRequiredException.MESSAGE_PREFIX
        } catch (e: UserAuthenticationUnavailableException) {
            e.message ?: UserAuthenticationUnavailableException.MESSAGE_PREFIX
        } catch (e: Exception) {
            "Failed to sign payload: $e"
        }
        throw Oid4vpFacadeException.V1(Oid4vpException.Presentation(PresentationException.Signing(message)))
    }

    override fun algorithm(): String = "ES256"

    override suspend fun verificationMethod(keyId: String): String = didJwk.vmFromJwk(jwkFor(keyId))

    override fun did(keyId: String): String = didJwk.didFromJwk(jwkFor(keyId))

    override fun jwk(keyId: String): String = jwkFor(keyId)

    override fun cryptosuite(): String = "ecdsa-rdfc-2019"

    private companion object {
        const val DEFAULT_KEY_ID = "default_signing_key"
    }
}

/** Creates the SDK holder; [Oid4vpAdapter] takes another one in tests. */
internal fun interface Oid4vpHolderFactory {
    suspend fun create(
        credentials: List<ParsedCredential>,
        trustedDids: List<String>,
        signer: Oid4vpPresentationSigner,
        keyId: String,
        contextMap: Map<String, String>?,
        providers: List<DynamicCredentialProvider>,
        trustedVerifierRoots: List<String>?
    ): Oid4vpHolder
}

/** The error for a request overtaken by `createHolder`, `cancel`, `denyPermission` or a newer request. */
internal const val SESSION_ENDED_MESSAGE =
    "The request was cancelled or replaced by a later call"

/** Maps the SDK's verifier authentication to the Pigeon enum. */
internal fun pigeonVerifierAuthentication(
    authentication: VerifierAuthentication
): Oid4vpVerifierAuthentication = when (authentication) {
    VerifierAuthentication.X509_TRUSTED_CHAIN -> Oid4vpVerifierAuthentication.X509TRUSTED_CHAIN
    VerifierAuthentication.X509_UNVERIFIED -> Oid4vpVerifierAuthentication.X509UNVERIFIED
    VerifierAuthentication.NOT_X509 -> Oid4vpVerifierAuthentication.NOT_X509
}

/**
 * OID4VP Pigeon Adapter for Android
 *
 * Handles OpenID for Verifiable Presentation flow.
 *
 * Backed by the version-agnostic OID4VP facade (`Oid4vpHolder` /
 * `Oid4vpSession`), which negotiates OID4VP 1.0 or Draft 18 per request.
 * The negotiated version is chosen by the `mode` passed to
 * `handleAuthorizationRequest`.
 */
internal class Oid4vpAdapter(
    private val context: Context,
    private val credentialPackAdapter: CredentialPackAdapter,
    private val newSigner: (String) -> Oid4vpSigner = ::Oid4vpSigner,
    private val holderFactory: Oid4vpHolderFactory = Oid4vpHolderFactory {
            credentials, trustedDids, signer, keyId, contextMap, providers, trustedVerifierRoots ->
        Oid4vpHolder.newWithCredentialsAndProviders(
            credentials,
            trustedDids,
            signer,
            keyId,
            contextMap,
            KeyManager(),
            providers,
            trustedVerifierRoots
        )
    }
) : Oid4vp {

    // Session state
    private var holder: Oid4vpHolder? = null
    private var session: Oid4vpSession? = null

    /**
     * Resolves a Dart-side `PresentableCredentialKey` back to the live
     * `Oid4vpPresentableCredential` handle. Built from `session.credentials()`
     * in `handleAuthorizationRequest`, grouped by each credential's `matchId`
     * (the DCQL `credential_query_id` for v1, the input-descriptor id for
     * Draft 18). The same underlying credential may appear under multiple keys
     * when it satisfies multiple queries — those are distinct
     * `Oid4vpPresentableCredential` instances on the Rust side.
     */
    private var credentialsByKey: Map<PresentableCredentialKey, Oid4vpPresentableCredential> = emptyMap()

    /**
     * Dynamic credential offers for the current session, keyed by `offerId`.
     * Dart echoes ids back; these records are the authoritative ones passed
     * to the Rust session.
     */
    private var dynamicOffersById: Map<String, RsDynamicCredentialOffer> = emptyMap()

    /**
     * Moves on with every `createHolder`, `cancel` and `denyPermission`, and every request on a
     * holder. Work that started at an earlier value must not install its holder or session. A
     * request without a holder fails and leaves a `createHolder` in progress alone.
     */
    private var generation = 0L

    /**
     * Atomically removes and returns the active session while clearing its cached state, and ends
     * the setup or request in progress.
     */
    private fun clearSession(): Oid4vpSession? = synchronized(this) {
        val activeSession = session
        generation++
        holder = null
        session = null
        credentialsByKey = emptyMap()
        dynamicOffersById = emptyMap()
        activeSession
    }

    /** Maps the pigeon-facing supported versions to the Rust facade enum. */
    private fun rustVersions(versions: List<Oid4vpVersion>): List<RsOid4vpVersion> =
        versions.map { version ->
            when (version) {
                Oid4vpVersion.V1 -> RsOid4vpVersion.V1
                Oid4vpVersion.DRAFT18 -> RsOid4vpVersion.DRAFT18
                Oid4vpVersion.DRAFT13 -> RsOid4vpVersion.DRAFT13
            }
        }

    /**
     * Groups the session's presentable credentials by `matchId`, preserving
     * first-appearance order. Single source of truth for the key map, the flat
     * credential list and the grouped-by-query view.
     */
    private fun groupedByQuery(
        session: Oid4vpSession
    ): List<Pair<String, List<Oid4vpPresentableCredential>>> {
        val map = LinkedHashMap<String, MutableList<Oid4vpPresentableCredential>>()
        for (cred in session.credentials()) {
            map.getOrPut(cred.matchId()) { mutableListOf() }.add(cred)
        }
        return map.map { (qid, creds) -> qid to creds }
    }

    override fun createHolder(
        credentialPackIds: List<String>,
        trustedDids: List<String>,
        keyId: String,
        contextMap: Map<String, String>?,
        trustedVerifierRoots: List<String>?,
        callback: (Result<Oid4vpResult>) -> Unit
    ) {
        // Drop the old holder first, so a failed call leaves no holder (with other trusted
        // verifier roots) in use, and an earlier call that ends later can't install its own.
        val started = synchronized(this) {
            clearSession()
            generation
        }
        CoroutineScope(Dispatchers.IO).launch {
            try {
                // Get native credentials from packs
                val credentials = mutableListOf<ParsedCredential>()
                for (packId in credentialPackIds) {
                    val packCredentials = credentialPackAdapter.getNativeCredentials(packId)
                    credentials.addAll(packCredentials)
                }

                // Snapshot registered providers for the lifetime of this
                // holder. With providers, an empty credential pack is valid:
                // the whole response may be issued on the fly.
                val providers = SprucekitMobilePlugin.dynamicCredentialProviders.toList()

                if (credentials.isEmpty() && providers.isEmpty()) {
                    callback(Result.success(Oid4vpError(message = "No credentials found in provided packs")))
                    return@launch
                }

                // Create the fallback key now, so a protected key the device can't support fails
                // here ("User authentication unavailable") and not in the signer's non-throwing
                // callbacks.
                val signer = newSigner(keyId)
                try {
                    signer.prepareFallbackKey()
                } catch (e: Exception) {
                    callback(Result.success(Oid4vpError(message = e.message ?: e.toString())))
                    return@launch
                }

                // Create holder (version-agnostic facade)
                val newHolder = holderFactory.create(
                    credentials,
                    trustedDids,
                    signer,
                    keyId,
                    contextMap,
                    providers,
                    trustedVerifierRoots
                )

                val current = synchronized(this@Oid4vpAdapter) {
                    (started == generation).also {
                        if (it) this@Oid4vpAdapter.holder = newHolder
                    }
                }
                if (!current) {
                    callback(Result.success(Oid4vpError(message = "Cancelled or replaced by a later createHolder call")))
                    return@launch
                }

                callback(Result.success(Oid4vpSuccess(message = "Holder created successfully")))
            } catch (e: Exception) {
                callback(Result.success(Oid4vpError(message = oid4vpErrorMessage(e, "Failed to create holder"))))
            }
        }
    }

    override fun handleAuthorizationRequest(
        url: String,
        supportedVersions: List<Oid4vpVersion>,
        callback: (Result<HandleAuthRequestResult>) -> Unit
    ) {
        // Taken here, not in the coroutine, so the last call from Dart is the newest request.
        val (currentHolder, started) = synchronized(this) {
            if (holder != null) generation++
            holder to generation
        }
        CoroutineScope(Dispatchers.IO).launch {
            try {
                if (currentHolder == null) {
                    callback(Result.success(HandleAuthRequestError(
                        message = "Holder not initialized. Call createHolder first."
                    )))
                    return@launch
                }

                // Handle URL format (remove "authorize" if present, similar to Showcase)
                // A JSON authorization-request body must pass through
                // verbatim, so only munge URL-shaped inputs.
                val trimmed = url.trim()
                val processedUrl = if (trimmed.startsWith("{")) trimmed else url.replace("authorize", "")

                // Start a session, restricting negotiation to `supportedVersions`.
                val session = currentHolder.startWithSupportedVersions(processedUrl, rustVersions(supportedVersions))

                // Build (credentialId, matchId) -> credential map and the flat
                // credential list for Dart from a single source: credentials
                // grouped by their `matchId`.
                val groups = groupedByQuery(session)
                val keyMap = mutableMapOf<PresentableCredentialKey, Oid4vpPresentableCredential>()
                val credentialData = mutableListOf<PresentableCredentialData>()
                for ((qid, creds) in groups) {
                    for (cred in creds) {
                        val cid = cred.asParsedCredential().id()
                        val key = PresentableCredentialKey(
                            credentialId = cid,
                            credentialQueryId = qid
                        )
                        keyMap[key] = cred
                        credentialData.add(
                            PresentableCredentialData(
                                credentialId = cid,
                                credentialQueryId = qid,
                                selectiveDisclosable = cred.selectiveDisclosable()
                            )
                        )
                    }
                }

                // Dynamic offers from registered providers; always empty
                // for non-v1 sessions.
                val offers = session.dynamicOffers()

                // A request that was overtaken must not become the session: the app would submit
                // to another verifier than the one it shows.
                val current = synchronized(this@Oid4vpAdapter) {
                    (started == generation).also {
                        if (it) {
                            this@Oid4vpAdapter.session = session
                            this@Oid4vpAdapter.credentialsByKey = keyMap
                            // First record wins on duplicate offerIds.
                            this@Oid4vpAdapter.dynamicOffersById =
                                offers.distinctBy { it.offerId }.associateBy { it.offerId }
                        }
                    }
                }
                if (!current) {
                    callback(Result.success(HandleAuthRequestError(message = SESSION_ENDED_MESSAGE)))
                    return@launch
                }

                if (credentialData.isEmpty() && offers.isEmpty()) {
                    callback(Result.success(HandleAuthRequestError(
                        message = "No matching credentials found for this verification request"
                    )))
                    return@launch
                }

                val info = PermissionRequestInfo(
                    clientId = session.clientId(),
                    domain = session.domain(),
                    purpose = session.purpose(),
                    isMultiCredentialSelection = session.isMultiCredentialSelection(),
                    isMultiCredentialMatching = session.isMultiCredentialMatching(),
                    verifierAuthentication = pigeonVerifierAuthentication(session.verifierAuthentication())
                )

                callback(Result.success(HandleAuthRequestSuccess(
                    credentials = credentialData,
                    info = info
                )))
            } catch (e: Exception) {
                callback(Result.success(HandleAuthRequestError(
                    message = oid4vpErrorMessage(e, "Failed to handle authorization request")
                )))
            }
        }
    }

    override fun getRequestedFields(key: PresentableCredentialKey): List<RequestedFieldData> {
        val session = synchronized(this) { session } ?: return emptyList()
        val credential = synchronized(this) { credentialsByKey[key] } ?: return emptyList()

        val fields = session.requestedFields(credential)
        return fields.map { field ->
            RequestedFieldData(
                id = field.id,
                name = field.name,
                path = field.path,
                required = field.required,
                retained = field.retained,
                purpose = field.purpose,
                credentialQueryId = field.matchId,
                rawFields = field.rawFields
            )
        }
    }

    override fun submitResponse(
        selectedCredentials: List<PresentableCredentialKey>,
        selectedFieldPaths: List<List<String>>,
        options: ResponseOptions,
        callback: (Result<Oid4vpResult>) -> Unit
    ) {
        CoroutineScope(Dispatchers.IO).launch {
            try {
                val currentSession = synchronized(this@Oid4vpAdapter) { session }
                val keyMap = synchronized(this@Oid4vpAdapter) { credentialsByKey }

                if (currentSession == null) {
                    callback(Result.success(Oid4vpError(message = "Session not initialized")))
                    return@launch
                }

                // Resolve keys to live credential handles
                val resolvedCredentials = selectedCredentials.mapNotNull { keyMap[it] }

                if (resolvedCredentials.isEmpty()) {
                    callback(Result.success(Oid4vpError(message = "No valid credentials selected")))
                    return@launch
                }

                // Create response options. `shouldStripQuotes` and
                // `removeVpPathPrefix` are Draft 18-only knobs not surfaced by
                // the pigeon API; default them off.
                val responseOptions = RsResponseOptions(
                    forceArraySerialization = options.forceArraySerialization,
                    shouldStripQuotes = false,
                    removeVpPathPrefix = false
                )

                // Create and submit the permission response on the session.
                val permissionResponse = currentSession.createPermissionResponse(
                    resolvedCredentials,
                    selectedFieldPaths,
                    responseOptions
                )

                // The verifier's direct_post response may carry a redirect_uri
                // (OID4VP §8.2) sending the user back to the browser.
                val redirectUrl = currentSession.submitPermissionResponse(permissionResponse)

                callback(Result.success(Oid4vpSuccess(
                    message = "Presentation submitted successfully",
                    redirectUrl = redirectUrl
                )))
            } catch (e: Exception) {
                callback(Result.success(Oid4vpError(
                    message = oid4vpErrorMessage(e, "Failed to submit response")
                )))
            }
        }
    }

    override fun getCredentialRequirements(): List<CredentialRequirementData> {
        val session = synchronized(this) { session } ?: return emptyList()

        val requirements = session.requirements()
        return requirements.map { req ->
            // The facade encodes the requirement's credential query ids as a
            // "|"-joined string in `id`; split it back into the list. Each
            // credential carries its own `matchId`, consistent with the key map
            // built in `handleAuthorizationRequest`.
            val queryIds = req.id.split("|")
            val creds = req.credentials.map { cred ->
                PresentableCredentialData(
                    credentialId = cred.asParsedCredential().id(),
                    credentialQueryId = cred.matchId(),
                    selectiveDisclosable = cred.selectiveDisclosable()
                )
            }
            CredentialRequirementData(
                displayName = req.displayName,
                required = req.required,
                credentialQueryIds = queryIds,
                credentials = creds
            )
        }
    }

    override fun getCredentialsGroupedByQuery(): List<CredentialQueryGroupData> {
        val session = synchronized(this) { session } ?: return emptyList()

        return groupedByQuery(session).map { (qid, creds) ->
            val credentialData = creds.map { cred ->
                PresentableCredentialData(
                    credentialId = cred.asParsedCredential().id(),
                    credentialQueryId = qid,
                    selectiveDisclosable = cred.selectiveDisclosable()
                )
            }
            CredentialQueryGroupData(
                credentialQueryId = qid,
                credentials = credentialData
            )
        }
    }

    override fun getCredentialQueryIds(): List<String> {
        val session = synchronized(this) { session } ?: return emptyList()
        return groupedByQuery(session).map { it.first }
    }

    override fun getDynamicOffers(): List<DynamicOfferData> {
        val offers = synchronized(this) { dynamicOffersById }
        return offers.values.map { offer ->
            DynamicOfferData(
                offerId = offer.offerId,
                credentialQueryId = offer.credentialQueryId,
                title = offer.title
            )
        }
    }

    override fun submitResponseWithOffers(
        selectedCredentials: List<PresentableCredentialKey>,
        selectedFieldPaths: List<List<String>>,
        selectedOfferIds: List<String>,
        options: ResponseOptions,
        callback: (Result<Oid4vpResult>) -> Unit
    ) {
        CoroutineScope(Dispatchers.IO).launch {
            try {
                val currentSession = synchronized(this@Oid4vpAdapter) { session }
                val keyMap = synchronized(this@Oid4vpAdapter) { credentialsByKey }
                val offerMap = synchronized(this@Oid4vpAdapter) { dynamicOffersById }

                if (currentSession == null) {
                    callback(Result.success(Oid4vpError(message = "Session not initialized")))
                    return@launch
                }

                val resolvedCredentials = selectedCredentials.mapNotNull { keyMap[it] }
                val resolvedOffers = selectedOfferIds.mapNotNull { offerMap[it] }

                // Each offer may be selected at most once — a duplicate id
                // would be issued twice and still pass the size check below.
                if (selectedOfferIds.toSet().size != selectedOfferIds.size) {
                    callback(Result.success(Oid4vpError(
                        message = "Duplicate dynamic offer id selected"
                    )))
                    return@launch
                }

                if (resolvedOffers.size != selectedOfferIds.size) {
                    callback(Result.success(Oid4vpError(
                        message = "Unknown dynamic offer id selected"
                    )))
                    return@launch
                }

                if (resolvedCredentials.isEmpty() && resolvedOffers.isEmpty()) {
                    callback(Result.success(Oid4vpError(
                        message = "No valid credentials or offers selected"
                    )))
                    return@launch
                }

                // `shouldStripQuotes` and `removeVpPathPrefix` are Draft
                // 18-only knobs not surfaced by the pigeon API; keep off.
                val responseOptions = RsResponseOptions(
                    forceArraySerialization = options.forceArraySerialization,
                    shouldStripQuotes = false,
                    removeVpPathPrefix = false
                )

                // Selected offers are issued while creating the response.
                val permissionResponse = currentSession.createPermissionResponseWithOffers(
                    resolvedCredentials,
                    selectedFieldPaths,
                    resolvedOffers,
                    responseOptions
                )

                currentSession.submitPermissionResponse(permissionResponse)

                callback(Result.success(Oid4vpSuccess(message = "Presentation submitted successfully")))
            } catch (e: Exception) {
                callback(Result.success(Oid4vpError(
                    message = oid4vpErrorMessage(e, "Failed to submit response")
                )))
            }
        }
    }

    override fun denyPermission(callback: (Result<Oid4vpResult>) -> Unit) {
        val currentSession = clearSession()
            ?: return callback(Result.success(Oid4vpError(message = "No active OID4VP session")))

        CoroutineScope(Dispatchers.IO).launch {
            try {
                val redirectUrl = currentSession.denyPermission()
                callback(Result.success(Oid4vpSuccess(
                    message = "Permission denied",
                    redirectUrl = redirectUrl
                )))
            } catch (e: Exception) {
                callback(Result.success(Oid4vpError(
                    message = oid4vpErrorMessage(e, "Failed to notify verifier of permission denial")
                )))
            }
        }
    }

    override fun cancel() {
        clearSession()
    }
}
