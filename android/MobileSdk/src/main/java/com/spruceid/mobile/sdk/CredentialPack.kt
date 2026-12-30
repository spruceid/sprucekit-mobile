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
import com.spruceid.mobile.toolkit.StorageManagerException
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
 * credentials, [unloadedCredentialIds] the others, and [removeUnloadedCredentials] drops the
 * ones that are broken for good.
 */
class CredentialPack {
    private val id: UUID
    private val credentials: MutableList<ParsedCredential>

    /** Ids of the credentials in the stored pack that could not be loaded, as found by `load`. */
    private var unloaded: List<Uuid>

    constructor() {
        id = UUID.randomUUID()
        credentials = mutableListOf()
        unloaded = emptyList()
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
        this.unloaded = unloadedCredentialIds
    }

    fun id(): UUID {
        return this.id
    }

    /**
     * Ids of the credentials that are in the stored pack but could not be read or parsed when it
     * was loaded, without duplicates and without the ids in [list]. Empty for a pack that was not
     * loaded from storage.
     *
     * A failure can be temporary (storage that is not available yet) or permanent (a corrupt or
     * unsupported entry). Loading the pack again shows which ids still fail.
     */
    val unloadedCredentialIds: List<Uuid>
        get() {
            val loaded = list().map { it.id() }.toSet()
            return unloaded.distinct().filter { it !in loaded }
        }

    /** True when [unloadedCredentialIds] is not empty: the pack loaded only partially. */
    val hasUnloadedCredentials: Boolean
        get() = unloadedCredentialIds.isNotEmpty()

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
                    Log.d("sprucekit", "saving a credential to the VdcCollection")
                    // The FFI call copies the payload into Rust, so this copy can be zeroed.
                    val credential = it.intoGenericForm()
                    try {
                        vdcCollection.add(credential)
                    } finally {
                        credential.payload.fill(0)
                    }
                } else {
                    stored.payload.fill(0)
                    Log.d("sprucekit", "skipped a credential that is already in the VdcCollection")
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

    /**
     * Drops credentials that are broken for good from this pack: removes their ids from the
     * stored pack and deletes their VdcCollection entries. The loaded credentials and the rest of
     * the pack are kept.
     *
     * Only the given ids that are in [unloadedCredentialIds] are considered, so the app decides
     * what goes, for example after asking the user. Each one is read again first, and removed
     * only when it is gone from the VdcCollection, or its stored bytes were read but cannot be
     * decrypted, decoded or parsed. An id that loads now, or whose read fails for another reason
     * (storage that is not available yet, such as a locked device), stays in the pack and in
     * [unloadedCredentialIds]: load the pack again to use a credential that loads now.
     *
     * The stored pack is read again, and only the removed ids are taken out of it. Changes to
     * this pack that are not saved yet, such as an added credential, stay in memory and are not
     * written. Another CredentialPack instance for the same stored pack that saves later writes
     * its own list of ids, which can put removed ids back: load the pack again after a cleanup
     * rather than saving an instance loaded before it.
     *
     * The stored pack is saved before the entries are deleted. Each entry is read again just
     * before its delete and kept if it reads now. A delete that fails, or that leaves the entry
     * stored, is logged. Either way the entry stays, and no pack lists it.
     *
     * The SDK does not lock the storage. Don't run this while the same pack or its credentials
     * are saved elsewhere (another thread, or another process that shares the storage): the
     * stored pack is read and then written, so a pack saved in between loses its change.
     *
     * @param credentialIds The ids to drop, from [unloadedCredentialIds].
     * @param scope Must match the scope used at save time.
     * @return The ids that were removed from the pack.
     * @throws SavingException if the stored pack could not be read again (or is no longer
     *   stored) or could not be saved. The pack is then unchanged.
     */
    @Throws(SavingException::class)
    suspend fun removeUnloadedCredentials(
        storage: StorageManagerInterface,
        credentialIds: List<Uuid>,
        scope: String? = null
    ): List<Uuid> = removeUnloadedCredentials(storage, VdcCollection(storage), credentialIds, scope)

    @Throws(SavingException::class)
    internal suspend fun removeUnloadedCredentials(
        storage: StorageManagerInterface,
        vdcCollection: VdcCollection,
        credentialIds: List<Uuid>,
        scope: String?
    ): List<Uuid> {
        val requested = credentialIds.toSet()
        val removed = mutableListOf<Uuid>()
        val toDelete = mutableListOf<Uuid>()
        for (credentialId in unloadedCredentialIds.filter { it in requested }) {
            when (recheck(vdcCollection, credentialId)) {
                Recheck.MISSING -> removed.add(credentialId)
                Recheck.BROKEN -> {
                    removed.add(credentialId)
                    toDelete.add(credentialId)
                }
                Recheck.KEEP -> {}
            }
        }
        if (removed.isEmpty()) return removed

        val stored = readStoredContents(storage, scope)
        CredentialPackContents(id, stored.credentials.filter { it !in removed }).save(storage, scope)
        unloaded = unloaded.filter { it !in removed }
        toDelete.forEach { deleteIfStillBroken(vdcCollection, it) }
        return removed
    }

    /**
     * Deletes a credential that the recheck found broken, if it still is: an entry stored again
     * since then is kept. The storage may return from a delete without deleting, so the delete is
     * checked.
     */
    private suspend fun deleteIfStillBroken(vdcCollection: VdcCollection, credentialId: Uuid) {
        if (recheck(vdcCollection, credentialId) != Recheck.BROKEN) {
            Log.w("sprucekit", "kept a credential that changed after the recheck")
            return
        }
        try {
            vdcCollection.delete(credentialId)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            Log.w("sprucekit", "failed to remove a credential: ${e.javaClass.name}")
            return
        }
        if (recheck(vdcCollection, credentialId) != Recheck.MISSING) {
            Log.w("sprucekit", "a credential is still stored after removing it")
        }
    }

    /** Reads this pack's stored contents, so that a cleanup edits what is stored. */
    private suspend fun readStoredContents(
        storage: StorageManagerInterface,
        scope: String?
    ): CredentialPackContents {
        val bytes = try {
            storage.get(CredentialPackContents.storageKey(id, scope))
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            throw SavingException("unable to read the stored CredentialPack", e)
        } ?: throw SavingException(
            "unable to read the stored CredentialPack",
            IllegalStateException("the CredentialPack is not stored")
        )
        return try {
            CredentialPackContents(bytes)
        } catch (e: LoadingException) {
            throw SavingException("unable to read the stored CredentialPack", e)
        }
    }

    private enum class Recheck { MISSING, BROKEN, KEEP }

    /**
     * Reads a credential again. BROKEN means the stored bytes were read and are unusable, which
     * reading again does not change; any other read failure may pass, so the credential is kept.
     */
    private suspend fun recheck(vdcCollection: VdcCollection, credentialId: Uuid): Recheck {
        val credential = try {
            vdcCollection.get(credentialId) ?: return Recheck.MISSING
        } catch (e: CancellationException) {
            throw e
        } catch (e: VdcCollectionException.DeserializeFailed) {
            return Recheck.BROKEN
        } catch (e: VdcCollectionException.LoadFailed) {
            return if (e.v1 is StorageManagerException.CouldNotDecryptValue) Recheck.BROKEN else Recheck.KEEP
        } catch (e: Exception) {
            return Recheck.KEEP
        }
        return try {
            // The parsed credential is not used, so its decoded claims are wiped at once.
            ParsedCredential.parseFromCredential(credential).wipe()
            Recheck.KEEP
        } catch (e: CredentialDecodingException) {
            Recheck.BROKEN
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            Recheck.KEEP
        } finally {
            credential.payload.fill(0)
        }
    }

    /** The loaded credentials' ids, then the ids of those that could not be loaded. */
    internal fun intoContents(): CredentialPackContents =
        CredentialPackContents(id, (list().map { it.id() } + unloaded).distinct())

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
                        // Don't log the key: a scoped key embeds the scope, which can identify
                        // the user.
                        Log.w(
                            "sprucekit", "skipping a CredentialPack that could not be read:" +
                                    " ${e.javaClass.name}"
                        )
                        null
                    }
                }
        }

        /**
         * Lists the ids of the stored packs under the given scope that cannot be read or parsed:
         * the packs that [listPacks] and [loadPacks] skip. An id is the part of the storage key
         * after the pack prefix, normally the pack's UUID.
         *
         * A pack can fail for a while (storage that is not available yet) or for good. See
         * [removeUnreadablePack] to delete one that is broken for good.
         *
         * @throws LoadingException if the storage cannot be listed.
         */
        @Throws(LoadingException::class)
        suspend fun listUnreadablePacks(
            storage: StorageManagerInterface,
            scope: String? = null
        ): List<String> {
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
                .filter { readPack(storage, it) is PackRead.Unreadable }
                .map { it.removePrefix(prefix) }
        }

        /**
         * Deletes a stored pack file under the given scope that is broken for good.
         *
         * Only a pack that the storage lists under the scope is considered. It is read again
         * first, and deleted only when its bytes were read but cannot be decrypted or parsed. A
         * pack that reads now, is not listed, or whose read fails for another reason (storage
         * that is not available yet, such as a locked device, or a Keystore error) is kept. The
         * credentials the pack listed cannot be known, so their VdcCollection entries stay.
         *
         * @param packId An id from [listUnreadablePacks].
         * @param scope Must match the scope used at save time.
         * @return True if the pack file was deleted.
         * @throws SavingException if the storage could not be listed, or the pack file is still
         *   listed after the delete.
         */
        @Throws(SavingException::class)
        suspend fun removeUnreadablePack(
            storage: StorageManagerInterface,
            packId: String,
            scope: String? = null
        ): Boolean {
            val key = CredentialPackContents.storagePrefix(scope) + packId
            if (!isListed(storage, key)) return false
            val read = readPack(storage, key)
            if (read !is PackRead.Unreadable || !read.broken) return false
            try {
                storage.remove(key)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                throw SavingException("unable to remove CredentialPack", e)
            }
            // A storage can return from `remove` without deleting (the bundled one does when the
            // file system refuses), so the delete is checked.
            if (isListed(storage, key)) {
                throw SavingException(
                    "unable to remove CredentialPack",
                    IllegalStateException("the CredentialPack is still stored after removing it")
                )
            }
            return true
        }

        private suspend fun isListed(storage: StorageManagerInterface, key: String): Boolean =
            try {
                key in storage.list()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                throw SavingException("unable to list stored objects", e)
            }

        private sealed class PackRead {
            object Readable : PackRead()
            object Missing : PackRead()

            /** [broken]: the bytes were read and cannot be decrypted or parsed. */
            class Unreadable(val broken: Boolean) : PackRead()
        }

        private suspend fun readPack(storage: StorageManagerInterface, key: String): PackRead {
            val bytes = try {
                storage.get(key) ?: return PackRead.Missing
            } catch (e: CancellationException) {
                throw e
            } catch (e: StorageManagerException.CouldNotDecryptValue) {
                return PackRead.Unreadable(broken = true)
            } catch (e: Exception) {
                return PackRead.Unreadable(broken = false)
            }
            return try {
                CredentialPackContents(bytes)
                PackRead.Readable
            } catch (e: LoadingException) {
                PackRead.Unreadable(broken = true)
            }
        }

        /**
         * Loads all CredentialPacks under the given scope.
         *
         * A pack that fails to load is logged and skipped; [listUnreadablePacks] lists them. A
         * pack that loads with some credentials missing reports them in
         * [CredentialPack.unloadedCredentialIds].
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
                            "sprucekit", "skipping a CredentialPack that could not be loaded:" +
                                    " ${e.javaClass.name}"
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
                            Log.w("sprucekit", "failed to remove a credential: ${e.javaClass.name}")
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
                            "sprucekit", "a credential could not be loaded from storage:" +
                                    " ${e.javaClass.name}"
                        )
                        unloadedCredentialIds.add(it)
                        return@mapNotNull null
                    }
                    if (credential == null) {
                        Log.w("sprucekit", "a credential of a pack could not be found")
                        return@mapNotNull null
                    }
                    try {
                        return@mapNotNull ParsedCredential.parseFromCredential(credential)
                    } catch (e: CredentialDecodingException) {
                        Log.w("sprucekit", "failed to parse a credential as a known variant")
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
                vdcCollection.delete(it)
            } catch (e: Exception) {
                Log.w("sprucekit", "failed to remove a credential: ${e.javaClass.name}")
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
