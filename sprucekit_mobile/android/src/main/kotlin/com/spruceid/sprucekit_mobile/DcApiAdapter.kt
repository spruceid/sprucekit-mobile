package com.spruceid.sprucekit_mobile

import android.app.Application
import android.content.Context
import android.os.Build
import android.util.Log
import com.spruceid.mobile.sdk.KeyManager
import com.spruceid.mobile.sdk.CredentialPack
import com.spruceid.mobile.sdk.StorageManager
import com.spruceid.mobile.sdk.dcapi.ActiveScope
import com.spruceid.mobile.sdk.dcapi.Registry
import com.spruceid.mobile.sdk.rs.Oid4vp180137
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import java.util.concurrent.ConcurrentHashMap

/**
 * DC API Adapter for Android
 *
 * Handles registering mDoc credentials with Android CredentialManager
 * for the Digital Credentials API.
 */
internal class DcApiAdapter(
    private val context: Context,
    private val credentialPackAdapter: CredentialPackAdapter,
    private val rootsStore: () -> TrustedVerifierRootsStore = { TrustedVerifierRootsStore(context) },
    /** Throws when an entry is empty or not a PEM certificate; see [checkTrustedVerifierRoots]. */
    private val checkRoots: (List<String>) -> Unit = ::checkTrustedVerifierRoots
) : DcApi {

    private val application: Application
        get() = context.applicationContext as Application

    private val registeredCredentials = ConcurrentHashMap<String, RegisteredCredentialInfo>()
    private var registry: Registry? = null
    private val storageManager by lazy { StorageManager(context) }

    /**
     * Registry, copies and scope change together: a register that reads the scope must not
     * interleave with a scope change, or it could put a departed user's credentials back.
     */
    private val mutex = Mutex()

    companion object {
        private const val TAG = "DcApiAdapter"

        /**
         * Runs `setTrustedVerifierRoots` calls one at a time, in call order, so the last one wins.
         * Shared by all adapters: an app with several Flutter engines has one stored list.
         */
        private val rootsScope = CoroutineScope(Dispatchers.IO.limitedParallelism(1))

        // Icon file name in the app's assets folder (e.g., "icon.ico")
        // Apps must provide this file in: android/app/src/main/assets/
        private const val DEFAULT_ICON = "icon.ico"

        /**
         * Prefix of the scope that holds the DC API copies, and that [ActiveScope] holds. The
         * app's own packs are never under it, so removing a copy never removes one of them.
         */
        private const val COPY_SCOPE_PREFIX = "dcapi-"

        private fun copyScope(scope: String): String = "$COPY_SCOPE_PREFIX$scope"

        private fun isCopyScope(scope: String): Boolean = scope.startsWith(COPY_SCOPE_PREFIX)
    }

    override fun syncCredentialsToAppGroup(
        appGroupId: String,
        packIds: List<String>,
        callback: (Result<DcApiResult>) -> Unit
    ) {
        // On Android, we don't use App Groups like iOS
        // Instead, CredentialManager handles credential storage and access
        // This method is a no-op on Android but returns success for API compatibility
        callback(Result.success(DcApiSuccess(
            message = "App Group sync not needed on Android (handled by CredentialManager)"
        )))
    }

    override fun registerCredentials(
        packIds: List<String>,
        walletName: String?,
        callback: (Result<DcApiResult>) -> Unit
    ) = serial(callback, "Failed to register credentials") {
        val registry = Registry(application, DEFAULT_ICON, walletName = walletName ?: "Wallet")
        this@DcApiAdapter.registry = registry

        // The DC API activity loads the packs from StorageManager, under the active scope, so it
        // only ever sees the signed in user's copies. Once the app uses a scope, a missing one
        // means no user: clear the picker and copy nothing.
        val scope = ActiveScope.get(context)
        if (scope == null && ActiveScope.isRequired(context)) {
            registry.register(emptyList())
            registeredCredentials.clear()
            return@serial DcApiError(
                message = "No active scope, the registered credentials were cleared"
            )
        }

        val nativePacks = packIds.mapNotNull { packId ->
            credentialPackAdapter.getNativePack(packId)
        }
        if (nativePacks.size < packIds.size) {
            Log.w(TAG, "${packIds.size - nativePacks.size} packs were not found")
        }

        // Copies that are not in the new set go first.
        if (scope != null && isCopyScope(scope)) {
            removeCopies(scope, keep = nativePacks.map { it.id() }.toSet())
        }
        for (pack in nativePacks) {
            try {
                pack.save(storageManager, scope)
            } catch (e: Exception) {
                Log.e(TAG, "Failed to save pack ${pack.id()} to StorageManager (${e.javaClass.simpleName})")
            }
        }

        // register() replaces everything registered before, so an empty list clears the system
        // picker.
        registry.register(nativePacks)

        registeredCredentials.clear()
        for (pack in nativePacks) {
            for (credential in pack.list()) {
                val mdoc = credential.asMsoMdoc() ?: continue
                val credentialId = credential.id()
                registeredCredentials[credentialId] = RegisteredCredentialInfo(
                    credentialId = credentialId,
                    docType = mdoc.doctype(),
                    isRegistered = true
                )
            }
        }

        DcApiSuccess(
            message = "Registered ${registeredCredentials.size} credentials with CredentialManager"
        )
    }

    override fun unregisterCredentials(
        credentialIds: List<String>,
        callback: (Result<DcApiResult>) -> Unit
    ) = serial(callback, "Failed to unregister credentials") {
        for (credentialId in credentialIds) {
            registeredCredentials.remove(credentialId)
        }

        // Android CredentialManager doesn't have a direct unregister API. registry.register()
        // replaces all previously registered credentials, so we re-register only the remaining
        // packs. After a restart no registry exists yet, and the remaining set is empty, which
        // clears the picker.
        val registry = registry
            ?: Registry(application, DEFAULT_ICON, walletName = "Wallet").also {
                this@DcApiAdapter.registry = it
            }
        val remainingPacks = credentialPackAdapter.listPacks()
            .mapNotNull { credentialPackAdapter.getNativePack(it) }
            .filter { pack ->
                pack.list().any { cred -> registeredCredentials.containsKey(cred.id()) }
            }
        registry.register(remainingPacks)

        DcApiSuccess(message = "Unregistered ${credentialIds.size} credentials")
    }

    override fun setActiveScope(
        scope: String?,
        appGroupId: String?,
        callback: (Result<DcApiResult>) -> Unit
    ) = serial(callback, "Failed to set the active scope") {
        // A scope change takes the previous user's credentials out of the picker and removes
        // their copies, in the same step, so no register can run in between.
        val previous = ActiveScope.get(context)
        val next = scope?.let(::copyScope)
        if (previous != null && previous != next) {
            val registry = registry
                ?: Registry(application, DEFAULT_ICON, walletName = "Wallet").also {
                    this@DcApiAdapter.registry = it
                }
            registry.register(emptyList())
            registeredCredentials.clear()
            if (isCopyScope(previous)) removeCopies(previous, keep = emptySet())
        }
        ActiveScope.set(context, next)
        DcApiSuccess(message = null)
    }

    override fun removeUnscopedCopies(callback: (Result<DcApiResult>) -> Unit) =
        serial(callback, "Failed to remove unscoped packs") {
            val removed = CredentialPack.removeUnscoped(storageManager)
            DcApiSuccess(message = "Removed $removed unscoped packs")
        }

    /** Runs [block] on IO, one call at a time, and reports an exception as a DcApiError. */
    private fun serial(
        callback: (Result<DcApiResult>) -> Unit,
        failure: String,
        block: suspend () -> DcApiResult
    ) {
        CoroutineScope(Dispatchers.IO).launch {
            val result = try {
                mutex.withLock { block() }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                DcApiError(message = "$failure: ${e.localizedMessage}")
            }
            callback(Result.success(result))
        }
    }

    /** Removes the copies under [scope] not in [keep]. Credentials another pack lists stay. */
    private suspend fun removeCopies(scope: String, keep: Set<java.util.UUID>) {
        val removed = CredentialPack.removeKeepingSharedCredentials(storageManager, scope, keep)
        Log.d(TAG, "Removed $removed DC API copies")
    }

    override fun setTrustedVerifierRoots(
        trustedVerifierRoots: List<String>,
        callback: (Result<DcApiResult>) -> Unit
    ) {
        rootsScope.launch {
            try {
                checkRoots(trustedVerifierRoots)
            } catch (e: Exception) {
                callback(Result.success(DcApiError(
                    message = "Invalid trusted verifier roots: " +
                        oid4vpErrorMessage(e, "a root is not a PEM certificate")
                )))
                return@launch
            }
            try {
                rootsStore().write(trustedVerifierRoots)
            } catch (e: Exception) {
                Log.e(TAG, "Failed to store the trusted verifier roots (${e.javaClass.simpleName})")
                callback(Result.success(DcApiError(
                    message = "Failed to store the trusted verifier roots"
                )))
                return@launch
            }
            callback(Result.success(DcApiSuccess(
                message = "Stored ${trustedVerifierRoots.size} trusted verifier root(s)"
            )))
        }
    }

    override fun getRegisteredCredentials(): List<RegisteredCredentialInfo> {
        return registeredCredentials.values.toList()
    }

    override fun isSupported(): Boolean {
        // DC API on Android requires API level 34 (Android 14) or higher
        return Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE
    }
}

/**
 * Checks [roots] with the SDK parser that [GetCredentialActivity]'s requests use, so a list that
 * passes here is one the activity accepts. Throws `Oid4vp180137Exception.Initialization` when an
 * entry is empty or not a PEM certificate.
 */
internal fun checkTrustedVerifierRoots(roots: List<String>) {
    Oid4vp180137(emptyList(), KeyManager(), roots).close()
}
