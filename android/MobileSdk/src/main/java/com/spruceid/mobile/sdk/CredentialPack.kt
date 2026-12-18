package com.spruceid.mobile.sdk

import android.util.Log
import com.spruceid.mobile.sdk.rs.CredentialDecodingException
import com.spruceid.mobile.sdk.rs.CredentialEncodingException
import com.spruceid.mobile.sdk.rs.Cwt
import com.spruceid.mobile.sdk.rs.IetfSdJwtVc
import com.spruceid.mobile.sdk.rs.IssuanceServiceClient
import com.spruceid.mobile.sdk.rs.JsonVc
import com.spruceid.mobile.sdk.rs.JwtVc
import com.spruceid.mobile.sdk.rs.Mdoc
import com.spruceid.mobile.sdk.rs.ParsedCredential
import com.spruceid.mobile.toolkit.StorageManagerInterface
import com.spruceid.mobile.sdk.rs.Uuid
import com.spruceid.mobile.sdk.rs.Vcdm2SdJwt
import com.spruceid.mobile.sdk.rs.VdcCollection
import com.spruceid.mobile.sdk.rs.VdcCollectionException
import com.spruceid.mobile.sdk.rs.WalletServiceClient
import org.json.JSONException
import org.json.JSONObject
import java.util.UUID
import kotlin.coroutines.cancellation.CancellationException

/**
 * A collection of ParsedCredentials with methods to interact with all instances.
 *
 * A CredentialPack is a semantic grouping of Credentials for display in the wallet. For example,
 * the CredentialPack could represent:
 * - multiple copies of the same credential (for one-time use),
 * - different encodings of the same credential (JwtVC & JsonVC),
 * - multiple instances of the same credential type (vehicle title credentials for more than 1
 *   vehicle).
 *
 * A pack loaded from storage remembers the ids of the credentials it could not load, and keeps
 * them when it is saved or removes them when it is removed. [list] shows only the loaded
 * credentials.
 */
class CredentialPack {
    private val id: UUID
    private val credentials: MutableList<ParsedCredential>

    /** Ids of the credentials in the stored pack that could not be loaded. */
    private val unloadedCredentialIds: List<Uuid>

    constructor() {
        id = UUID.randomUUID()
        credentials = mutableListOf()
        unloadedCredentialIds = emptyList()
    }

    constructor(id: UUID, credentialsArray: MutableList<ParsedCredential>) :
            this(id, credentialsArray, emptyList())

    internal constructor(
        id: UUID,
        credentialsArray: MutableList<ParsedCredential>,
        unloadedCredentialIds: List<Uuid>
    ) {
        this.id = id
        this.credentials = credentialsArray
        this.unloadedCredentialIds = unloadedCredentialIds
    }

    fun id(): UUID {
        return this.id
    }

    /**
     * Try to add a credential and throws a ParsingException if not possible
     */
    @Throws(ParsingException::class)
    fun tryAddRawCredential(rawCredential: String): List<ParsedCredential> {
        try {
            return this.addJsonVc(JsonVc.newFromJson(rawCredential))
        } catch (_: Exception) {
        }

        try {
            return this.addSdJwt(Vcdm2SdJwt.newFromCompactSdJwt(rawCredential))
        } catch (_: Exception) {
        }

        try {
            return this.addDcSdJwt(IetfSdJwtVc.newFromCompactSdJwt(rawCredential))
        } catch (_: Exception) {
        }

        try {
            return this.addJwtVc(JwtVc.newFromCompactJws(rawCredential))
        } catch (_: Exception) {
        }

        try {
            return this.addCwt(Cwt.newFromBase10(rawCredential))
        } catch (_: Exception) {
        }

        throw ParsingException(
            message = "The credential format is not supported. Credential = $rawCredential",
            cause = null
        )
    }

    /**
     * Try to add a credential, binding it to the provided per-credential key
     * alias, and throws a ParsingException if not possible.
     *
     * The alias is threaded into the format-specific `*WithKey` constructors so
     * the stored credential's `key_alias` is the same key used to sign its
     * presentation (KB-JWT / VP token). CWT is issuer-signed and has no holder
     * key, so it is parsed without an alias.
     */
    @Throws(ParsingException::class)
    fun tryAddRawCredential(rawCredential: String, keyAlias: String): List<ParsedCredential> {
        try {
            return this.addJsonVc(JsonVc.newFromJsonWithKey(rawCredential, keyAlias))
        } catch (_: Exception) {
        }

        try {
            return this.addSdJwt(Vcdm2SdJwt.newFromCompactSdJwtWithKey(rawCredential, keyAlias))
        } catch (_: Exception) {
        }

        try {
            return this.addDcSdJwt(IetfSdJwtVc.newFromCompactSdJwtWithKey(rawCredential, keyAlias))
        } catch (_: Exception) {
        }

        try {
            return this.addJwtVc(JwtVc.newFromCompactJwsWithKey(rawCredential, keyAlias))
        } catch (_: Exception) {
        }

        try {
            return this.addCwt(Cwt.newFromBase10(rawCredential))
        } catch (_: Exception) {
        }

        throw ParsingException(
            message = "The credential format is not supported. Credential = $rawCredential",
            cause = null
        )
    }

    /**
     * Try to add a raw mDoc and throws a ParsingException if not possible
     */
    @Throws(ParsingException::class)
    fun tryAddRawMdoc(rawCredential: String, keyAlias: String): List<ParsedCredential> {
        val keyManager = KeyManager()
        if (!keyManager.keyExists(keyAlias)) {
            keyManager.generateSigningKey(keyAlias)
        }

        try {
            return this.addMdoc(Mdoc.fromStringifiedDocument(rawCredential, keyAlias))
        } catch (_: Exception) {
        }

        try {
            return this.addMdoc(
                Mdoc.newFromBase64urlEncodedIssuerSigned(
                    rawCredential,
                    keyAlias
                )
            )
        } catch (_: Exception) {
        }

        throw ParsingException(
            message = "The mdoc format is not supported. Credential = $rawCredential",
            cause = null
        )
    }

    /**
     * Replaced by [tryAddAnyFormatWithKey], which binds the alias to every
     * format rather than to mdoc alone.
     */
    @Deprecated(
        message = "Renamed to tryAddAnyFormatWithKey, whose keyAlias binds every format, not " +
            "just mdoc. Pass the key matching the credential's cnf, or null to store keyless.",
        replaceWith = ReplaceWith("tryAddAnyFormatWithKey(rawCredential, mdocKeyAlias)"),
        level = DeprecationLevel.ERROR
    )
    @Throws(ParsingException::class)
    @Suppress("UNUSED_PARAMETER")
    fun tryAddAnyFormat(rawCredential: String, mdocKeyAlias: String): List<ParsedCredential> =
        throw ParsingException(
            message = "tryAddAnyFormat was replaced by tryAddAnyFormatWithKey.",
            cause = null
        )

    /**
     * Try to add a credential in any supported format (standard credential or mdoc),
     * optionally binding it to a per-credential key alias.
     *
     * When [keyAlias] is non-null it is applied to every format so the stored
     * credential's `key_alias` is the key used to sign its presentation. Pass
     * the same key used to sign the OID4VCI proof at issuance, so it matches the
     * credential's `cnf`. The key must ALREADY EXIST: a missing alias throws
     * rather than minting a fresh key, because a freshly-generated key cannot
     * match a `cnf` fixed at issuance — the credential would store fine but could
     * never present successfully.
     *
     * BREAKING CHANGE: this replaces `tryAddAnyFormat(rawCredential, mdocKeyAlias)`,
     * whose alias bound mdoc credentials only, so migrating callers must pass an
     * alias matching each credential's holder binding or the presentation will
     * fail verification.
     *
     * When [keyAlias] is null the credential is stored without a per-credential
     * key (`key_alias == None`) and presents via the shared/fallback key — this
     * is only valid for issuer-signed non-mdoc formats. mdoc is device-bound and
     * has no keyless form (its MSO commits to a specific device key), so a null
     * alias for an mdoc payload is rejected.
     *
     * @param rawCredential The raw credential data as a string
     * @param keyAlias The per-credential key alias (must already exist), or null to store keyless
     * @return List of parsed credentials
     * @throws ParsingException if the credential cannot be parsed in any supported
     *   format, or if [keyAlias] is non-null but no key exists for it
     */
    @Throws(ParsingException::class)
    fun tryAddAnyFormatWithKey(
        rawCredential: String,
        keyAlias: String? = null
    ): List<ParsedCredential> {
        if (keyAlias == null) {
            return try {
                tryAddRawCredential(rawCredential)
            } catch (e: Exception) {
                throw ParsingException(
                    message = "The credential format is not supported. Credential = $rawCredential. " +
                        "(If this is an mdoc, it is device-bound and requires the key alias " +
                        "provisioned at issuance — pass a non-null keyAlias.)",
                    cause = e
                )
            }
        }
        val keyManager = KeyManager()
        if (!keyManager.keyExists(keyAlias)) {
            throw ParsingException(
                message = "No signing key exists for alias '$keyAlias'. A per-credential key must " +
                    "already exist from issuance so it matches the credential's cnf binding.",
                cause = null
            )
        }
        try {
            return tryAddRawCredential(rawCredential, keyAlias)
        } catch (e: Exception) {
            try {
                return tryAddRawMdoc(rawCredential, keyAlias)
            } catch (innerE: Exception) {
                throw ParsingException(
                    message = "The credential format is not supported in any format. Credential = $rawCredential",
                    cause = innerE
                )
            }
        }
    }

    /**
     * Add a JwtVc to the CredentialPack.
     */
    fun addJwtVc(jwtVc: JwtVc): List<ParsedCredential> {
        credentials.add(ParsedCredential.newJwtVcJson(jwtVc))
        return credentials
    }

    /**
     * Add a JsonVc to the CredentialPack.
     */
    fun addJsonVc(jsonVc: JsonVc): List<ParsedCredential> {
        credentials.add(ParsedCredential.newLdpVc(jsonVc))
        return credentials
    }

    /**
     * Add an Mdoc to the CredentialPack.
     */
    fun addMdoc(mdoc: Mdoc): List<ParsedCredential> {
        credentials.add(ParsedCredential.newMsoMdoc(mdoc))
        return credentials
    }

    /**
     * Add a SD-JWT to the CredentialPack.
     */
    fun addSdJwt(sdJwt: Vcdm2SdJwt): List<ParsedCredential> {
        credentials.add(ParsedCredential.newSdJwt(sdJwt))
        return credentials
    }

    /**
     * Add an IETF SD-JWT VC (dc+sd-jwt) to the CredentialPack.
     */
    fun addDcSdJwt(dcSdJwt: IetfSdJwtVc): List<ParsedCredential> {
        credentials.add(ParsedCredential.newDcSdJwt(dcSdJwt))
        return credentials
    }

    /**
     * Add a CWT to the CredentialPack.
     */
    fun addCwt(cwt: Cwt): List<ParsedCredential> {
        credentials.add(ParsedCredential.newCwt(cwt))
        return credentials
    }

    /**
     * Get all status from all credentials async
     */
    suspend fun getStatusListsAsync(hasConnection: Boolean): Map<Uuid, CredentialStatusList> {
        val res = mutableMapOf<Uuid, CredentialStatusList>()
        credentials.forEach { credential ->
            val credentialId = credential.id()

            credential.asSdJwt()?.let {
                if (hasConnection) {
                    try {
                        val status = it.status()
                        res[credentialId] = CredentialStatusList.VALID
                        status.forEach {
                            if (it.isRevoked()) {
                                res[credentialId] = CredentialStatusList.REVOKED
                                return@forEach
                            } else if (it.isSuspended()) {
                                res[credentialId] = CredentialStatusList.SUSPENDED
                            }
                        }
                    } catch (_: Exception) {
                        res[credentialId] = CredentialStatusList.UNDEFINED
                    }
                } else {
                    res[credentialId] = CredentialStatusList.UNKNOWN
                }
            }
            credential.asJsonVc()?.let {
                if (hasConnection) {
                    try {
                        val status = it.status()
                        if (status.isRevoked()) {
                            res[credentialId] = CredentialStatusList.REVOKED
                        } else if (status.isSuspended()) {
                            res[credentialId] = CredentialStatusList.SUSPENDED
                        } else {
                            res[credentialId] = CredentialStatusList.VALID
                        }
                    } catch (_: Exception) {
                        res[credentialId] = CredentialStatusList.UNDEFINED
                    }
                } else {
                    res[credentialId] = CredentialStatusList.UNKNOWN
                }
            }
            credential.asCwt()?.let {
                try {
                    val status = it.status()
                    when (status.toInt()) {
                        0 -> res[credentialId] = CredentialStatusList.VALID
                        1 -> res[credentialId] = CredentialStatusList.INVALID
                        2 -> res[credentialId] = CredentialStatusList.REVOKED
                        else -> res[credentialId] = CredentialStatusList.UNDEFINED
                    }
                } catch (_: Exception) {
                    res[credentialId] = CredentialStatusList.UNDEFINED
                }
            }
            credential.asDcSdJwt()?.let {
                res[credentialId] = CredentialStatusList.UNDEFINED
            }
        }
        return res
    }

    /**
     *  Find claims from all credentials in this CredentialPack.
     */
    fun findCredentialClaims(claimNames: List<String>): Map<String, JSONObject> =
        this.list()
            .map { credential ->
                val claims = getCredentialClaims(credential, claimNames)
                return@map Pair(credential.id(), claims)
            }
            .toMap()
    /**
     * Find credential claims from a specific credential.
     */
    fun getCredentialClaims(credential: ParsedCredential, claimNames: List<String>): JSONObject {
        val claims: JSONObject
        val mdoc = credential.asMsoMdoc()
        val jwtVc = credential.asJwtVc()
        val jsonVc = credential.asJsonVc()
        val sdJwt = credential.asSdJwt()
        val dcSdJwt = credential.asDcSdJwt()
        val cwt = credential.asCwt()

        if (mdoc != null) {
            claims = if (claimNames.isNotEmpty()) {
                mdoc.jsonEncodedDetailsFiltered(claimNames)
            } else {
                mdoc.jsonEncodedDetailsAll()
            }
        } else if (jwtVc != null) {
            claims = if (claimNames.isNotEmpty()) {
                jwtVc.credentialClaimsFiltered(claimNames)
            } else {
                jwtVc.credentialClaims()
            }
        } else if (jsonVc != null) {
            claims = if (claimNames.isNotEmpty()) {
                jsonVc.credentialClaimsFiltered(claimNames)
            } else {
                jsonVc.credentialClaims()
            }
        } else if (cwt != null) {
            claims = if (claimNames.isNotEmpty()) {
                cwt.credentialClaimsFiltered(claimNames)
            } else {
                cwt.credentialClaims()
            }
        } else if (sdJwt != null) {
            claims = if (claimNames.isNotEmpty()) {
                sdJwt.credentialClaimsFiltered(claimNames)
            } else {
                sdJwt.credentialClaims()
            }
        } else if (dcSdJwt != null) {
            claims = if (claimNames.isNotEmpty()) {
                dcSdJwt.credentialClaimsFiltered(claimNames)
            } else {
                dcSdJwt.credentialClaims()
            }
        } else {
            var type: String
            try {
                type = credential.intoGenericForm().type
            } catch (e: Error) {
                type = "unknown"
            }
            Log.e("sprucekit", "unsupported credential type: $type")
            claims = JSONObject()
        }
        return claims
    }


    /**
     * Get credentials by id.
     */
    fun getCredentialsByIds(credentialsIds: List<String>): List<ParsedCredential> =
        this.list().filter { credential -> credentialsIds.contains(credential.id()) }


    /**
     * Get a credential by id.
     */
    fun getCredentialById(credentialId: String): ParsedCredential? =
        this.list().find { credential -> credential.id() == credentialId }


    /**
     * List all of the credentials in the CredentialPack.
     */
    fun list(): List<ParsedCredential> = this.credentials

    /**
     * End of life call: zeroizes the raw encodings of every credential in this pack, see
     * `ParsedCredential.wipe()` for what each format wipes.
     *
     * Call it when the pack is no longer needed, for example after [remove] or on sign out, and do
     * not use the pack after. The credentials are shared objects, so a presentation or another
     * pack that holds one of them sees it wiped too. The pack is not changed in storage.
     *
     * JWT VC and LDP VC credentials keep the full credential (the compact JWS or the raw JSON, and
     * the parsed claims) in memory until they are dropped. After the wipe, CWT and optical barcode
     * credentials that are not already in the VdcCollection cannot be saved: [save] throws.
     */
    fun wipe() {
        list().forEach { it.wipe() }
    }

    /**
     * Persists the CredentialPack in the StorageManager, and persists all Credentials in the
     * VdcCollection.
     *
     * If a Credential already exists in the VdcCollection (matching on id), then
     * it will be skipped without updating.
     *
     * The ids of credentials that could not be loaded with this pack stay in the saved pack, so
     * a temporary loading failure does not drop them. They are not saved again to the
     * VdcCollection.
     *
     * @param scope Optional isolation scope. When non-null, the pack is stored under a
     *   scope-prefixed key so `loadPacks`/`listPacks` filtered by the same scope only enumerate
     *   matching packs. Credentials in the VdcCollection are NOT scoped (they remain in the shared
     *   namespace keyed by UUID).
     */
    @Throws(SavingException::class)
    suspend fun save(storage: StorageManagerInterface, scope: String? = null) {
        val vdcCollection = VdcCollection(storage)
        try {
            list().forEach {
                val stored = vdcCollection.get(it.id())
                if (stored == null) {
                    Log.d(
                        "sprucekit", "Saving credential '${it.id()}' " +
                                "to the VdcCollection"
                    )
                    // The FFI call copies the payload into Rust, so this copy can be zeroed.
                    val credential = it.intoGenericForm()
                    try {
                        vdcCollection.add(credential)
                    } finally {
                        credential.payload.fill(0)
                    }
                } else {
                    stored.payload.fill(0)
                    Log.d(
                        "sprucekit", "Skipped saving credential '${it.id()}' " +
                                "to the VdcCollection as it already exists"
                    )
                }
            }
        } catch (e: CredentialEncodingException) {
            throw SavingException("failed to encode a credential for the VdcCollection", e)
        } catch (e: VdcCollectionException) {
            throw SavingException("failed to store credentials in VdcCollection", e)
        }

        intoContents().save(storage, scope)
    }

    /**
     * Remove this CredentialPack from the StorageManager.
     *
     * Credentials that are in this pack __are__ removed from the VdcCollection, including the
     * ones that could not be loaded with this pack.
     *
     * @param scope Must match the scope used at save time.
     */
    @Throws(SavingException::class)
    suspend fun remove(storage: StorageManagerInterface, scope: String? = null) {
        intoContents().remove(storage, scope)
    }

    /** The loaded credentials' ids, then the ids of those that could not be loaded. */
    internal fun intoContents(): CredentialPackContents =
        CredentialPackContents(id, (list().map { it.id() } + unloadedCredentialIds).distinct())

    companion object {
        /**
         * Clears all stored CredentialPacks under the given scope.
         *
         * @param scope When null, clears only legacy unscoped packs. When non-null, clears only that scope's packs.
         */
        suspend fun clearPacks(storage: StorageManagerInterface, scope: String? = null) {
            try {
                val prefix = CredentialPackContents.storagePrefix(scope)
                storage.list()
                    .filter { CredentialPackContents.matches(it, prefix, scope) }
                    .forEach { storage.remove(it) }
            } catch (e: Exception) {
                throw ClearingException("unable to clear CredentialPacks", e)
            }
        }

        /**
         * List all CredentialPacks under the given scope.
         *
         * These can then be individually loaded. For eager loading of all packs, see `loadPacks`.
         *
         * A pack that cannot be read or parsed is logged and skipped, so one bad entry does not
         * hide the others. Only a failure to list the storage throws.
         */
        @Throws(LoadingException::class)
        suspend fun listPacks(storage: StorageManagerInterface, scope: String? = null): List<CredentialPackContents> {
            val prefix = CredentialPackContents.storagePrefix(scope)
            val keys: List<String>
            try {
                keys = storage.list()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                throw LoadingException("unable to list CredentialPacks", e)
            }
            return keys
                .filter { CredentialPackContents.matches(it, prefix, scope) }
                .mapNotNull { key ->
                    try {
                        storage.get(key)?.let { CredentialPackContents(it) }
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        // Log the pack id only: a scoped key embeds the scope, which can
                        // identify the user.
                        val packId = key.substringAfter(CredentialPackContents.STORAGE_PREFIX)
                        Log.w(
                            "sprucekit", "skipping CredentialPack '$packId' that could not be" +
                                    " loaded: ${e.javaClass.name}"
                        )
                        null
                    }
                }
        }

        /**
         * Loads all CredentialPacks under the given scope.
         *
         * A pack that fails to load is logged and skipped.
         *
         * @param scope When non-null, returns only packs saved under this scope.
         */
        suspend fun loadPacks(storage: StorageManagerInterface, scope: String? = null): List<CredentialPack> {
            val vdcCollection = VdcCollection(storage)
            return listPacks(storage, scope)
                .mapNotNull {
                    try {
                        it.load(vdcCollection)
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        Log.w(
                            "sprucekit", "skipping CredentialPack '${it.id}' that could not be" +
                                    " loaded: ${e.javaClass.name}"
                        )
                        null
                    }
                }
        }

        /**
         * Removes every CredentialPack saved without a scope.
         *
         * Credentials are shared between packs by id, so a credential that a scoped pack still
         * lists stays in storage. Only the unscoped packs and the credentials no scoped pack
         * uses are removed. If a scoped pack cannot be read, every credential stays, since that
         * pack could list any of them.
         *
         * @return The number of packs removed.
         */
        suspend fun removeUnscoped(storage: StorageManagerInterface): Int =
            removeKeepingSharedCredentials(storage, scope = null)

        internal suspend fun removeUnscoped(
            storage: StorageManagerInterface,
            deleteCredential: suspend (Uuid) -> Unit,
        ): Int = removeKeepingSharedCredentials(storage, null, emptySet(), deleteCredential)

        /**
         * Removes the CredentialPacks under [scope] whose id is not in [keep].
         *
         * Unlike [remove], a credential that another stored pack lists, under any scope, stays.
         * If another pack cannot be read, every credential stays.
         *
         * @param scope When null, removes only packs saved without a scope.
         * @return The number of packs removed.
         */
        suspend fun removeKeepingSharedCredentials(
            storage: StorageManagerInterface,
            scope: String?,
            keep: Set<UUID> = emptySet(),
        ): Int {
            val vdcCollection = VdcCollection(storage)
            return removeKeepingSharedCredentials(storage, scope, keep) { vdcCollection.delete(it) }
        }

        internal suspend fun removeKeepingSharedCredentials(
            storage: StorageManagerInterface,
            scope: String?,
            keep: Set<UUID>,
            deleteCredential: suspend (Uuid) -> Unit,
        ): Int {
            val keys = storage.list()
            val prefix = CredentialPackContents.storagePrefix(scope)
            val keptKeys = keep.map { CredentialPackContents.storageKey(it, scope) }.toSet()
            val removedKeys = keys.filter {
                CredentialPackContents.matches(it, prefix, scope) && it !in keptKeys
            }
            if (removedKeys.isEmpty()) return 0
            val removedKeySet = removedKeys.toSet()

            var keepEveryCredential = false
            val otherCredentials = mutableSetOf<Uuid>()
            for (key in keys) {
                if (key in removedKeySet || !CredentialPackContents.isPackKey(key)) continue
                try {
                    storage.get(key)?.let { otherCredentials += CredentialPackContents(it).credentials }
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    keepEveryCredential = true
                }
            }

            for (key in removedKeys) {
                val credentials = try {
                    storage.get(key)?.let { CredentialPackContents(it).credentials } ?: emptyList()
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    emptyList()
                }
                if (!keepEveryCredential) {
                    for (credential in credentials) {
                        if (credential in otherCredentials) continue
                        try {
                            deleteCredential(credential)
                        } catch (e: CancellationException) {
                            throw e
                        } catch (e: Exception) {
                            Log.w("sprucekit", "failed to remove Credential '$credential': $e")
                        }
                    }
                }
                storage.remove(key)
            }
            return removedKeys.size
        }

        /**
         * Loads a single CredentialPack by id under the given scope.
         *
         * @param scope Must match the scope used at save time.
         * @return The loaded pack, or null if no pack with that id exists under the given scope.
         */
        @Throws(LoadingException::class)
        suspend fun load(
            storage: StorageManagerInterface,
            id: UUID,
            scope: String? = null
        ): CredentialPack? {
            val key = CredentialPackContents.storageKey(id, scope)
            val contents: CredentialPackContents
            try {
                val bytes = storage.get(key) ?: return null
                contents = CredentialPackContents(bytes)
            } catch (e: LoadingException) {
                throw e
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                throw LoadingException("unable to load CredentialPack '$id'", e)
            }
            val vdcCollection = VdcCollection(storage)
            return contents.load(vdcCollection)
        }
    }
}

/**
 * Metadata for a CredentialPack, as loaded from the StorageManager.
 */
class CredentialPackContents {
    companion object {
        internal const val STORAGE_PREFIX = "CredentialPack:"
        private const val ID_KEY = "id"
        private const val CREDENTIALS_KEY = "credentials"

        /**
         * Compose the storage prefix for a given scope. Unscoped (`null`) returns the legacy
         * "CredentialPack:" prefix; scoped returns "user-{scope}-CredentialPack:".
         */
        internal fun storagePrefix(scope: String?): String =
            if (scope != null) "user-$scope-$STORAGE_PREFIX" else STORAGE_PREFIX

        /**
         * Compose the storage key for a pack id under an optional scope.
         * Uses `-` (not `/`) as separator because Android openFileOutput forbids path separators.
         */
        internal fun storageKey(id: UUID, scope: String?): String =
            "${storagePrefix(scope)}$id"

        /**
         * Prefix match with legacy-mode exclusion of scoped keys.
         * When scope is null we want only "CredentialPack:..." and must reject "user-X-CredentialPack:..."
         * since the latter also starts with the base prefix when comparing substrings.
         */
        internal fun matches(key: String, prefix: String, scope: String?): Boolean {
            if (!key.startsWith(prefix)) return false
            if (scope == null && key.startsWith("user-")) return false
            return true
        }

        /** Whether [key] is the key of a CredentialPack, under any scope or none. */
        internal fun isPackKey(key: String): Boolean =
            key.startsWith(STORAGE_PREFIX) ||
                (key.startsWith("user-") && key.contains("-$STORAGE_PREFIX"))
    }

    val id: UUID
    val credentials: List<Uuid>

    @Throws(LoadingException::class)
    constructor(byteArray: ByteArray) {
        val json: JSONObject
        try {
            json = JSONObject(byteArray.decodeToString())
        } catch (e: JSONException) {
            throw LoadingException("CredentialPack contents are not a valid JSON object", e)
        }

        try {
            id = UUID.fromString(json.getString(ID_KEY))
        } catch (e: JSONException) {
            throw LoadingException("'$ID_KEY' does not exist, or is not a String", e)
        } catch (e: IllegalArgumentException) {
            throw LoadingException("'$ID_KEY' is not a valid UUID", e)
        }

        try {
            val array = json.getJSONArray(CREDENTIALS_KEY)
            credentials = List(array.length(), { array.getString(it) })
        } catch (e: JSONException) {
            throw LoadingException("'$CREDENTIALS_KEY' does not exist, or is not an array of Strings", e)
        } catch (e: IllegalArgumentException) {
            throw LoadingException("'$CREDENTIALS_KEY' is not a valid array", e)
        }
    }

    constructor(id: UUID, credentials: List<Uuid>) {
        this.id = id
        this.credentials = credentials
    }

    /**
     * Loads all of the credentials from the VdcCollection into a CredentialPack.
     *
     * A credential that is missing from the VdcCollection is logged and dropped. A credential
     * that cannot be loaded or parsed is logged and skipped, and the returned pack remembers its
     * id: saving the pack keeps it, and removing the pack removes it.
     */
    @Throws(LoadingException::class)
    suspend fun load(vdcCollection: VdcCollection): CredentialPack {
        val unloadedCredentialIds = mutableListOf<Uuid>()
        val credentials =
            credentials
                .mapNotNull {
                    val credential = try {
                        vdcCollection.get(it)
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        Log.w(
                            "sprucekit", "credential '$it' could not be loaded from" +
                                    " storage: ${e.javaClass.name}"
                        )
                        unloadedCredentialIds.add(it)
                        return@mapNotNull null
                    }
                    if (credential == null) {
                        Log.w(
                            "sprucekit", "credential '$it' in pack '${id}'" +
                                    " could not be found"
                        )
                        return@mapNotNull null
                    }
                    try {
                        return@mapNotNull ParsedCredential.parseFromCredential(credential)
                    } catch (e: CredentialDecodingException) {
                        Log.w(
                            "sprucekit", "failed to parse credential '${credential.id}'" +
                                    " as a known variant"
                        )
                        unloadedCredentialIds.add(it)
                        return@mapNotNull null
                    } finally {
                        // Parsing copies the payload into Rust, so this copy is no longer needed.
                        credential.payload.fill(0)
                    }
                }
                .toMutableList()

        return CredentialPack(id, credentials, unloadedCredentialIds)
    }

    @Throws(SavingException::class)
    internal suspend fun save(storage: StorageManagerInterface, scope: String? = null) {
        // The array is not zeroed after the write. It holds only ids, and a
        // StorageManagerInterface implementation may keep the array it is given (an in-memory
        // store does), so zeroing it would erase the stored pack.
        try {
            storage.add(storageKey(scope), toBytes())
        } catch (e: Exception) {
            throw SavingException("unable to store or update CredentialPack", e)
        }
    }

    @Throws(SavingException::class)
    internal suspend fun remove(storage: StorageManagerInterface, scope: String? = null) {
        val vdcCollection = VdcCollection(storage)
        credentials.forEach {
            try {
                Log.d("sprucekit", "removing Credential '$it'")
                vdcCollection.delete(it)
            } catch (e: Exception) {
                Log.w("sprucekit", "failed to remove Credential '$it': $e")
            }
        }

        try {
            storage.remove(storageKey(scope))
        } catch (e: Exception) {
            throw SavingException("unable to remove CredentialPack", e)
        }
    }

    private fun storageKey(scope: String? = null): String = storageKey(id, scope)

    private fun toBytes(): ByteArray = JSONObject(buildMap {
        put(ID_KEY, id)
        put(CREDENTIALS_KEY, credentials)
    }).toString().toByteArray()
}

class ParsingException(message: String, cause: Throwable?) : Exception(message, cause)
class LoadingException(message: String, cause: Throwable) : Exception(message, cause)
class SavingException(message: String, cause: Throwable) : Exception(message, cause)
class ClearingException(message: String, cause: Throwable) : Exception(message, cause)

enum class CredentialStatusList {
    /**
     * Valid credential
     */
    VALID,

    /**
     * Credential revoked
     */
    REVOKED,

    /**
     * Credential suspended
     */
    SUSPENDED,

    /**
     * No connection
     */
    UNKNOWN,

    /**
     * Invalid credential
     */
    INVALID,

    /**
     * Credential doesn't have status list
     */
    UNDEFINED,

    /**
     * Credential is pending approval
     */
    PENDING,

    /**
     * Credential is ready to be claimed
     */
    READY
}

fun credentialStatusListFromString(value: String): CredentialStatusList {
    return enumValues<CredentialStatusList>().find { it.name.equals(value, ignoreCase = true) }
        ?: CredentialStatusList.UNDEFINED
}
