package com.spruceid.sprucekit_mobile

import android.content.Context
import android.util.Log
import com.spruceid.mobile.sdk.KeyManager
import com.spruceid.mobile.sdk.rs.ApprovedResponse180137
import com.spruceid.mobile.sdk.rs.InProgressRequest180137
import com.spruceid.mobile.sdk.rs.Mdoc
import com.spruceid.mobile.sdk.rs.Oid4vp180137
import com.spruceid.mobile.sdk.rs.RequestMatch180137
import com.spruceid.mobile.sdk.rs.VerifierAuthentication
import com.spruceid.mobile.toolkit.KeyStore
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch

/** The error for a request overtaken by `initialize`, `cancel` or a newer request. */
internal const val HANDLER_ENDED_MESSAGE =
    "The request was cancelled or replaced by a later call"

/** Maps the SDK's verifier authentication to the Pigeon enum. */
internal fun pigeonMdocVerifierAuthentication(
    authentication: VerifierAuthentication
): Oid4vpMdocVerifierAuthentication = when (authentication) {
    VerifierAuthentication.X509_TRUSTED_CHAIN -> Oid4vpMdocVerifierAuthentication.X509TRUSTED_CHAIN
    VerifierAuthentication.X509_UNVERIFIED -> Oid4vpMdocVerifierAuthentication.X509UNVERIFIED
    VerifierAuthentication.NOT_X509 -> Oid4vpMdocVerifierAuthentication.NOT_X509
}

/**
 * OID4VP mDoc (ISO 18013-7) Pigeon Adapter for Android
 *
 * Handles OpenID for Verifiable Presentation with mDoc credentials
 */
internal class Oid4vpMdocAdapter(
    private val context: Context,
    private val credentialPackAdapter: CredentialPackAdapter,
    /** Creates the SDK handler from the mDocs, key store and trusted verifier roots. */
    private val newHandler: (List<Mdoc>, KeyStore, List<String>?) -> Oid4vp180137 =
        { mdocs, keyStore, trustedVerifierRoots -> Oid4vp180137(mdocs, keyStore, trustedVerifierRoots) }
) : Oid4vpMdoc {

    // Session state
    private var handler: Oid4vp180137? = null
    private var request: InProgressRequest180137? = null
    private var matches: List<RequestMatch180137> = emptyList()
    private var keyManager: KeyManager? = null

    /**
     * Moves on with every `initialize` and `cancel`, and every request on a handler. Work that
     * started at an earlier value must not install its handler or request. A request without a
     * handler fails and leaves an `initialize` in progress alone.
     */
    private var generation = 0L

    override fun initialize(
        credentialPackIds: List<String>,
        trustedVerifierRoots: List<String>?,
        callback: (Result<Oid4vpMdocResult>) -> Unit
    ) {
        // Drop the old handler first, so a failed call leaves no handler (with other trusted
        // verifier roots) in use, and an earlier call that ends later can't install its own.
        val started = synchronized(this) {
            cancel()
            generation
        }
        CoroutineScope(Dispatchers.IO).launch {
            try {
                // Get mDoc credentials from packs
                val mdocs = mutableListOf<Mdoc>()
                for (packId in credentialPackIds) {
                    val packCredentials = credentialPackAdapter.getNativeCredentials(packId)
                    for (credential in packCredentials) {
                        val mdoc = credential.asMsoMdoc()
                        if (mdoc != null) {
                            mdocs.add(mdoc)
                        }
                    }
                }

                if (mdocs.isEmpty()) {
                    callback(Result.success(Oid4vpMdocError("No mDoc credentials found in provided packs")))
                    return@launch
                }

                // Create KeyManager instance
                val keyMgr = KeyManager()

                // Create the handler
                val newHandler = newHandler(mdocs, keyMgr, trustedVerifierRoots)

                val current = synchronized(this@Oid4vpMdocAdapter) {
                    (started == generation).also {
                        if (it) {
                            this@Oid4vpMdocAdapter.handler = newHandler
                            this@Oid4vpMdocAdapter.keyManager = keyMgr
                        }
                    }
                }
                if (!current) {
                    callback(Result.success(Oid4vpMdocError("Cancelled or replaced by a later initialize call")))
                    return@launch
                }

                callback(Result.success(Oid4vpMdocSuccess("Handler initialized with ${mdocs.size} mDoc(s)")))
            } catch (e: Exception) {
                Log.e("Oid4vpMdocAdapter", "Failed to initialize handler", e)
                callback(Result.success(Oid4vpMdocError(oid4vpErrorMessage(e, "Failed to initialize handler"))))
            }
        }
    }

    override fun processRequest(
        url: String,
        callback: (Result<ProcessRequestResult>) -> Unit
    ) {
        // Taken here, not in the coroutine, so the last call from Dart is the newest request.
        val (currentHandler, started) = synchronized(this) {
            if (handler != null) generation++
            handler to generation
        }
        CoroutineScope(Dispatchers.IO).launch {
            try {
                if (currentHandler == null) {
                    callback(Result.success(ProcessRequestError("Handler not initialized. Call initialize first.")))
                    return@launch
                }

                // Process the request
                val inProgressRequest = currentHandler.processRequest(url)
                val requestMatches = inProgressRequest.matches()

                // A request that was overtaken must not become the active one: the app would
                // submit to another verifier than the one it shows.
                val current = synchronized(this@Oid4vpMdocAdapter) {
                    (started == generation).also {
                        if (it) {
                            this@Oid4vpMdocAdapter.request = inProgressRequest
                            this@Oid4vpMdocAdapter.matches = requestMatches
                        }
                    }
                }
                if (!current) {
                    callback(Result.success(ProcessRequestError(HANDLER_ENDED_MESSAGE)))
                    return@launch
                }

                if (requestMatches.isEmpty()) {
                    callback(Result.success(ProcessRequestError(
                        "No matching credentials found for this verification request"
                    )))
                    return@launch
                }

                // Convert to Pigeon types
                val matchesData = requestMatches.mapIndexed { index, match ->
                    val fieldsData = match.requestedFields().map { field ->
                        RequestedField180137Data(
                            id = field.id,
                            displayableName = field.displayableName,
                            displayableValue = field.displayableValue,
                            selectivelyDisclosable = field.selectivelyDisclosable,
                            intentToRetain = field.intentToRetain,
                            required = field.required,
                            purpose = field.purpose
                        )
                    }
                    RequestMatch180137Data(
                        index = index.toLong(),
                        credentialId = match.credentialId().toString(),
                        requestedFields = fieldsData
                    )
                }

                val info = Oid4vpMdocRequestInfo(
                    requestedBy = inProgressRequest.requestedBy(),
                    matches = matchesData,
                    verifierAuthentication = pigeonMdocVerifierAuthentication(
                        inProgressRequest.verifierAuthentication()
                    ),
                    responseHost = inProgressRequest.responseHost()
                )

                callback(Result.success(ProcessRequestSuccess(info)))
            } catch (e: Exception) {
                Log.e("Oid4vpMdocAdapter", "Failed to process request", e)
                callback(Result.success(ProcessRequestError(oid4vpErrorMessage(e, "Failed to process request"))))
            }
        }
    }

    override fun submitResponse(
        matchIndex: Long,
        approvedFieldIds: List<String>,
        callback: (Result<Oid4vpMdocResult>) -> Unit
    ) {
        CoroutineScope(Dispatchers.IO).launch {
            try {
                val currentRequest = synchronized(this@Oid4vpMdocAdapter) { request }
                val currentMatches = synchronized(this@Oid4vpMdocAdapter) { matches }

                if (currentRequest == null) {
                    callback(Result.success(Oid4vpMdocError("No active request. Call processRequest first.")))
                    return@launch
                }

                if (matchIndex < 0 || matchIndex >= currentMatches.size) {
                    callback(Result.success(Oid4vpMdocError("Invalid match index")))
                    return@launch
                }

                val selectedMatch = currentMatches[matchIndex.toInt()]

                // Create approved response
                val approvedResponse = ApprovedResponse180137(
                    selectedMatch.credentialId(),
                    approvedFieldIds
                )

                // Submit and get redirect URL
                val redirectUrl = currentRequest.respond(approvedResponse)

                callback(Result.success(Oid4vpMdocSuccess(
                    message = "Presentation submitted successfully",
                    redirectUrl = redirectUrl
                )))
            } catch (e: Exception) {
                Log.e("Oid4vpMdocAdapter", "Failed to submit response", e)
                callback(Result.success(Oid4vpMdocError(oid4vpErrorMessage(e, "Failed to submit response"))))
            }
        }
    }

    override fun cancel() {
        synchronized(this) {
            generation++
            handler = null
            request = null
            matches = emptyList()
            keyManager = null
        }
    }
}
