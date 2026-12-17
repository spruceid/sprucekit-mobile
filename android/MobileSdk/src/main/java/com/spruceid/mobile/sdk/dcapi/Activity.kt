package com.spruceid.mobile.sdk.dcapi


import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.os.Bundle
import android.util.Log
import androidx.activity.compose.setContent
import androidx.biometric.BiometricManager.Authenticators.BIOMETRIC_STRONG
import androidx.biometric.BiometricManager.Authenticators.DEVICE_CREDENTIAL
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.material3.Card
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.ui.Modifier
import androidx.credentials.DigitalCredential
import androidx.credentials.ExperimentalDigitalCredentialApi
import androidx.credentials.GetCredentialResponse
import androidx.credentials.GetDigitalCredentialOption
import androidx.credentials.exceptions.GetCredentialUnknownException
import androidx.credentials.provider.PendingIntentHandler
import androidx.credentials.registry.provider.selectedCredentialSet
import androidx.fragment.app.FragmentActivity;
import androidx.lifecycle.lifecycleScope
import com.google.android.gms.identitycredentials.Credential
import com.google.android.gms.identitycredentials.IntentHelper
import com.spruceid.mobile.sdk.CredentialPack
import com.spruceid.mobile.sdk.KeyManager
import com.spruceid.mobile.sdk.authenticateUser
import com.spruceid.mobile.sdk.rs.FieldId180137
import com.spruceid.mobile.sdk.rs.RequestMatch180137
import com.spruceid.mobile.sdk.rs.VerifierAuthentication
import com.spruceid.mobile.sdk.rs.handleDcApiRequest
import com.spruceid.mobile.sdk.StorageManager
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import org.json.JSONObject
import kotlin.coroutines.cancellation.CancellationException

/** To be triggered by a GetCredential intent to handle a Digital Credentials "get" request.
 *
 * To alter the user experience you may override [LoadingView] and [ConsentView]. To check
 * verifiers that sign requests with X.509, override [trustedVerifierRoots].
 *
 * Currently only supports the [CredentialPack] format through the [StorageManager].
 *
 * See the below snippet for an example of how to register the intent in your AndroidManifest.xml.
 *
 *         <activity
 *             android:name=".Activity"
 *             android:exported="true"
 *             android:theme="@android:style/Theme.Translucent.NoTitleBar">
 *             <intent-filter>
 *                 <action android:name="androidx.credentials.registry.provider.action.GET_CREDENTIAL" />
 *                 <action android:name="androidx.identitycredentials.action.GET_CREDENTIALS" />
 *                 <category android:name="android.intent.category.DEFAULT" />
 *             </intent-filter>
 *         </activity>
 *
 * The activity is exported, so any app can start it. Only the system credential selector may:
 * [isTrustedCaller] refuses every other caller before the request is read, since a request built
 * by another app can carry a forged calling app and origin.
 *
 * @param allowedAuthenticators set the allowed authenticators for approving the transaction. By
 * default, `BIOMETRIC_STRONG` or `DEVICE_CREDENTIAL` are allowed. Consider using only
 * `BIOMETRIC_STRONG` for high-assurance use-cases.
 */
open class Activity(val allowedAuthenticators: Int = BIOMETRIC_STRONG or DEVICE_CREDENTIAL) :
    FragmentActivity() {
    private val storageManager by lazy { StorageManager(application) }
    /** The [scope] read when the request arrived. */
    private var requestScope: String? = null

    private var activityState: MutableStateFlow<ActivityState> =
        MutableStateFlow(ActivityState.Processing())

    /**
     * A view that is shown within the bottom sheet during processing.
     *
     * By default, no loading view is shown.
     *
     * To change this behaviour, override [LoadingView].
     */
    @Composable
    open fun LoadingView() {
    }

    /**
     * A view that is shown within the bottom sheet during presentation, allowing a user to consent
     * to individual fields.
     *
     * By default, no consent view is shown, and all requested fields are submitted.
     *
     * To change this behaviour, override [ConsentView].
     */
    @Composable
    open fun ConsentView(
        match: RequestMatch180137,
        origin: String,
        onContinue: (List<FieldId180137>) -> Unit,
        onCancel: () -> Unit
    ) {
        onContinue(match.requestedFields().map { it.id })
    }

    /**
     * Elements to return in DeviceSigned, as a CBOR map of namespace to element identifier to
     * value. Only requested elements the credential does not hold are used.
     *
     * Called after consent. Returns null by default.
     */
    open suspend fun deviceSignedElements(match: RequestMatch180137, origin: String): ByteArray? =
        null

    /**
     * Whether [callingPackage], the app that started this activity as the system reports it, may
     * send it a request.
     *
     * By default only the system credential selector of Google Play services qualifies: the
     * package must be in [trustedCallerPackages] and installed as a system app, so an app that
     * takes one of those names on a device without them is still refused.
     *
     * Override to accept another selector. [isSystemApp] is available to keep the system app
     * requirement.
     */
    open fun isTrustedCaller(callingPackage: String?): Boolean =
        isTrustedCaller(callingPackage, trustedCallerPackages, ::isSystemApp)

    /**
     * The storage scope to load credential packs from. Defaults to [ActiveScope], which is null
     * until the app sets it; null loads the packs saved without a scope.
     */
    open val scope: String?
        get() = ActiveScope.get(this)

    /**
     * Whether a request needs a [scope]. Defaults to [ActiveScope.isRequired]: once the app has
     * set a scope, no scope means that no user is signed in, and every request is refused.
     */
    open val scopeRequired: Boolean
        get() = ActiveScope.isRequired(this)

    /** Whether [packageName] is installed as a system app. */
    protected fun isSystemApp(packageName: String): Boolean = try {
        val info = packageManager.getApplicationInfo(packageName, 0)
        (info.flags and ApplicationInfo.FLAG_SYSTEM) != 0
    } catch (_: PackageManager.NameNotFoundException) {
        false
    }

    /**
     * The consent view, with how the verifier was authenticated.
     *
     * [VerifierAuthentication.X509_UNVERIFIED] means the verifier signed the request with an
     * X.509 certificate (`x509_san_dns`) that does not chain to [trustedVerifierRoots] (or there
     * are none), and was accepted only because its expected origins are on the host the
     * certificate names. Show such a verifier as unverified.
     *
     * By default, this calls the [ConsentView] without [verifierAuthentication]. Override this one
     * instead to show the verifier's authentication.
     */
    @Composable
    open fun ConsentView(
        match: RequestMatch180137,
        origin: String,
        verifierAuthentication: VerifierAuthentication,
        onContinue: (List<FieldId180137>) -> Unit,
        onCancel: () -> Unit
    ) {
        ConsentView(match, origin, onContinue, onCancel)
    }

    /**
     * PEM CA certificates of the verifiers this wallet trusts for requests signed with X.509
     * (`x509_san_dns`, `x509_hash`). A request whose `x5c` chain leads to one of them is
     * authenticated. Otherwise, and when this returns `null` (the default) or an empty list, an
     * `x509_san_dns` request is accepted only when every expected origin is on the host its
     * certificate names, and is reported as [VerifierAuthentication.X509_UNVERIFIED] to
     * [ConsentView]; any other X.509 request is rejected (OpenID4VP 1.0 §5.9.3). Unsigned
     * requests are unaffected.
     *
     * To trust verifiers, override [trustedVerifierRoots]. It is called once per request, on the
     * main thread: move any storage access to a background dispatcher.
     */
    open suspend fun trustedVerifierRoots(): List<String>? = null

    /**
     * Called on the main thread when responding to a request fails, before the activity tries
     * the next request or finishes. The calling website only receives an unknown error, so
     * override this to tell the user what went wrong (for example, that the verifier is not
     * trusted).
     *
     * By default, nothing is shown.
     */
    open fun onRequestFailed(error: Exception) {
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        if (!isTrustedCaller(callingPackage)) {
            Log.w(TAG, "refusing a request from an untrusted caller: $callingPackage")
            setResult(RESULT_CANCELED)
            finish()
            return
        }

        // Read once, so a sign-out during the request cannot switch the packs it loads.
        requestScope = scope
        if (scopeRequired && requestScope == null) {
            Log.w(TAG, "refusing a request while no user is signed in")
            setResult(RESULT_CANCELED)
            finish()
            return
        }

        activityState = MutableStateFlow(ActivityState.Processing())

        this.setContent {
            val state = activityState.collectAsState().value
            when (state) {
                is ActivityState.Processing -> BottomSheet { LoadingView() }
                is ActivityState.RequestingConsent -> BottomSheet {
                    ConsentView(
                        state.match,
                        verifierAuthentication = state.verifierAuthentication,
                        onContinue = {
                            state.consent.value = ConsentOutcome.Approved(it)
                        },
                        onCancel = { state.consent.value = ConsentOutcome.Cancelled() },
                        origin = state.origin,
                    )
                }

                is ActivityState.Authenticating -> {}
            }
        }

        Log.d(TAG, "onCreate")

        lifecycleScope.launch {
            val requests: List<OpenID4VPRequest>
            try {
                // On cold start the combo ID map is empty. Load persisted packs
                // to rebuild it so processIntent can resolve short IDs.
                Registry.ensureComboIdMap(CredentialPack.loadPacks(storageManager, requestScope))

                requests = processIntent();
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                Log.w(TAG, "an error occurred while processing the intent", e)
                val resultData = Intent()
                PendingIntentHandler.setGetCredentialException(
                    resultData, GetCredentialUnknownException()
                )
                setResult(RESULT_OK, resultData)
                finish()
                return@launch
            }

            for (request in requests) {
                try {
                    respond(request)
                    return@launch
                } catch (e: Exception) {
                    Log.w(TAG, "an error occurred while responding to a request", e)
                    onRequestFailed(e)
                    Log.i(TAG, "attempting to respond to the next request")
                }
            }

            val resultData = Intent()
            Log.w(TAG, "failed to successfully respond to any request")
            PendingIntentHandler.setGetCredentialException(
                resultData, GetCredentialUnknownException()
            )
            setResult(RESULT_OK, resultData)
            finish()
        }
    }

    @OptIn(ExperimentalDigitalCredentialApi::class)
    private fun processIntent(): List<OpenID4VPRequest> {
        val request = PendingIntentHandler.retrieveProviderGetCredentialRequest(intent)
            ?: throw Exception("missing request")

        val selectedCredentialSet = request.selectedCredentialSet
            ?: throw Exception("selectedCredentialSet not available")

        Log.d(TAG, "credentialSetId: ${selectedCredentialSet.credentialSetId}")

        val credentials = selectedCredentialSet.credentials
        if (credentials.isEmpty()) {
            throw Exception("selectedCredentialSet has no credentials")
        }

        // Use the first credential (for now we support single credential selection)
        val selectedCred = credentials.first()
        Log.d(TAG, "credentialId: ${selectedCred.credentialId}")
        Log.d(TAG, "metadata: ${selectedCred.metadata}")

        // credentialId is our combo ID (packId~credId)
        val comboId = Registry.idsFromComboId(selectedCred.credentialId)
        val credentialPackId = comboId.first
        val credentialId = comboId.second

        // Extract dcql_cred_id from metadata
        val metadata = selectedCred.metadata
        var dcqlCredId = if (metadata != null) {
            try {
                val metadataJson = JSONObject(metadata)
                metadataJson.optString("dcql_cred_id", "")
            } catch (e: Exception) {
                Log.w(TAG, "Failed to parse metadata as JSON: $metadata")
                ""
            }
        } else {
            ""
        }
        Log.d(TAG, "dcqlCredId from metadata: $dcqlCredId")

        // TODO: Support requests originating from apps.
        val origin =
            request.callingAppInfo.getOrigin(Registry.defaultTrustedApps)?.substringBefore(":443")
                ?: throw Exception("unknown origin")
        Log.d(TAG, "origin: $origin")

        return request.credentialOptions.mapNotNull { option ->
            if (option is GetDigitalCredentialOption) {
                option
            } else {
                Log.d(TAG, "unsupported option: $option")
                null
            }
        }.map { option -> option.requestJson }
            .flatMap { requestJson -> parseOid4vpRequestJson(requestJson) }
            .map { parsed ->
                Log.d(TAG, "openid4vp request: ${JSONObject(parsed.requestData)}")
                // Use the extracted dcql_cred_id if we don't have one from the entry metadata
                val effectiveDcqlCredId = if (dcqlCredId.isEmpty() && parsed.dcqlCredId != null) {
                    parsed.dcqlCredId
                } else {
                    dcqlCredId
                }
                OpenID4VPRequest(
                    credentialPackId,
                    credentialId,
                    origin,
                    parsed.requestData,
                    effectiveDcqlCredId,
                    parsed.protocol
                )
            }

    }

    @OptIn(ExperimentalDigitalCredentialApi::class)
    private suspend fun respond(request: OpenID4VPRequest) {
        Log.i(TAG, "  Looking for packId: ${request.credentialPackId}")
        Log.i(TAG, "  Looking for credentialId: ${request.credentialId}")

        val allPacks = CredentialPack.loadPacks(storageManager, requestScope)
        Log.i(TAG, "  Found ${allPacks.size} packs in storage:")
        allPacks.forEach { p ->
            Log.i(TAG, "    Pack ID: ${p.id()}")
            p.list().forEach { c ->
                val m = c.asMsoMdoc()
                val adminNum = m?.details()?.get("org.iso.18013.5.1")?.find { it.identifier == "administrative_number" }?.value
                Log.i(TAG, "      Cred ID: ${c.id()}, admin_num: $adminNum")
            }
        }

        val pack = allPacks.firstOrNull { it.id().toString() == request.credentialPackId }
        Log.i(TAG, "  Pack found: ${pack != null}")

        val credential = pack?.getCredentialById(request.credentialId)

        val mdoc = credential?.asMsoMdoc() ?: throw Exception("selected credential not found")

        val responder =
            handleDcApiRequest(
                request.dcqlCredId,
                mdoc,
                request.origin,
                request.oid4vpRequestJson,
                trustedVerifierRoots()
            )
        val origin = responder.getOrigin()

        val consent: MutableStateFlow<ConsentOutcome?> = MutableStateFlow(null)
        activityState.value = ActivityState.RequestingConsent(
            responder.getMatch(),
            consent,
            origin,
            responder.verifierAuthentication()
        )

        val consentOutcome = consent.filterNotNull().first()
        val approvedFields = when (consentOutcome) {
            is ConsentOutcome.Cancelled -> throw Exception("user cancelled on the consent screen")
            is ConsentOutcome.Approved -> consentOutcome.approvedFields
        }
        val deviceSigned = deviceSignedElements(responder.getMatch(), origin)

        // Authenticate before signing, so the prompt gates the signature itself and a device key
        // generated with a UserAuthenticationPolicy is authorized when it signs.
        activityState.value = ActivityState.Authenticating()

        val authenticated = authenticateUser(
            this@Activity,
            title = "Verify your identity",
            subtitle = "Approve transmission of your data to $origin",
            allowedAuthenticators = allowedAuthenticators,
        )
        if (!authenticated) {
            throw Exception("biometric authentication failed")
        }

        val openid4vpResponse = responder.respond(KeyManager(), approvedFields, deviceSigned)

        var data: JSONObject
        try {
            data = JSONObject(openid4vpResponse)
        } catch (_: Exception) {
            // OpenID4VP response wasn't a JSON object, so is a JWE and can be inserted directly.
            data = JSONObject().put("response", openid4vpResponse)
        }
        val response = JSONObject().put("protocol", request.protocol).put("data", data).toString()

        Log.d(TAG, "Legacy: $data")
        Log.d(TAG, "Modern: $response")

        val resultData = Intent()

        // This is a temporary solution until Chrome migrate to use
        // the top level DC DigitalCredential json structure.
        // Long term, this should be replaced by a simple
        // `PendingIntentHandler.setGetCredentialResponse(intent, DigitalCredential(response.responseJson))` call.
        IntentHelper.setGetCredentialResponse(
            resultData,
            com.google.android.gms.identitycredentials.GetCredentialResponse(
                Credential(
                    DigitalCredential.TYPE_DIGITAL_CREDENTIAL, Bundle().apply {
                        putByteArray("identityToken", data.toString().toByteArray())
                    })
            )
        )
        PendingIntentHandler.setGetCredentialResponse(
            resultData, GetCredentialResponse(DigitalCredential(response))
        )

        setResult(RESULT_OK, resultData)
        finish()
    }

    private data class OpenID4VPRequest(
        val credentialPackId: String,
        val credentialId: String,
        val origin: String,
        val oid4vpRequestJson: String,
        val dcqlCredId: String,
        val protocol: String
    )

    private sealed class ConsentOutcome {
        class Approved(val approvedFields: List<FieldId180137>) : ConsentOutcome()
        class Cancelled : ConsentOutcome()
    }

    private sealed class ActivityState() {
        class Processing() : ActivityState()
        class RequestingConsent(
            val match: RequestMatch180137,
            val consent: MutableStateFlow<ConsentOutcome?>,
            val origin: String,
            val verifierAuthentication: VerifierAuthentication
        ) : ActivityState()

        class Authenticating : ActivityState()
    }

    @Composable
    private fun BottomSheet(content: @Composable (ColumnScope.() -> Unit)) {
        Column(modifier = Modifier.fillMaxHeight(), verticalArrangement = Arrangement.Bottom) {
            Card {
                content()
            }
        }
    }

    companion object {
        /** The package of the system credential selector on devices with Google Play services. */
        const val GOOGLE_PLAY_SERVICES = "com.google.android.gms"

        /** The callers [isTrustedCaller] accepts by default. */
        val trustedCallerPackages: Set<String> = setOf(GOOGLE_PLAY_SERVICES)

        /**
         * Whether [callingPackage] is one of [trusted] and a system app according to
         * [isSystemApp]. A caller the system does not report, as when the activity was started
         * without asking for a result, is refused.
         */
        internal fun isTrustedCaller(
            callingPackage: String?,
            trusted: Set<String>,
            isSystemApp: (String) -> Boolean,
        ): Boolean = callingPackage != null && callingPackage in trusted &&
            isSystemApp(callingPackage)

        // Supported OpenID4VP v1.0 protocols
        private val SUPPORTED_PROTOCOLS = setOf(
            "openid4vp-v1-unsigned",    // v1.0 unsigned
            "openid4vp-v1-signed"       // v1.0 signed
        )

        /**
         * Parsed OID4VP request data from DC API.
         */
        private data class ParsedOid4vpRequest(
            val requestData: String,
            val dcqlCredId: String?,
            val protocol: String
        )

        /**
         * Parse OID4VP request JSON and extract request data.
         */
        private fun parseOid4vpRequestJson(requestJson: String): List<ParsedOid4vpRequest> {
            try {
                val request = JSONObject(requestJson)
                Log.d(TAG, "request: $request")

                val requests = request.optJSONArray("requests")

                if (requests != null) {
                    return List(requests.length()) { requests[it] as JSONObject }.mapNotNull {
                        val protocol = it.getString("protocol")
                        if (protocol in SUPPORTED_PROTOCOLS) {
                            // For v1.0, data might be a JSON object or string
                            val data = it.opt("data")
                            val requestData = when (data) {
                                is String -> data
                                is JSONObject -> data.toString()
                                else -> null
                            }
                            if (requestData != null) {
                                val dcqlCredId = extractDcqlCredentialId(requestData)
                                ParsedOid4vpRequest(requestData, dcqlCredId, protocol)
                            } else {
                                null
                            }
                        } else {
                            Log.d(TAG, "unsupported protocol: $protocol")
                            null
                        }
                    }
                }

                Log.d(TAG, "failed to match request to an expected format")
                return emptyList()
            } catch (e: Exception) {
                Log.e(TAG, "an error occurred while parsing the DC-API request", e)
                return emptyList()
            }
        }

        /**
         * Extract the first credential ID from a DCQL query in the request.
         * The DCQL query structure is: { "dcql_query": { "credentials": [{ "id": "..." }] } }
         */
        private fun extractDcqlCredentialId(requestData: String): String? {
            return try {
                val json = JSONObject(requestData)
                val dcqlQuery = json.optJSONObject("dcql_query") ?: return null
                val credentials = dcqlQuery.optJSONArray("credentials") ?: return null
                if (credentials.length() > 0) {
                    credentials.getJSONObject(0).optString("id", null)
                } else {
                    null
                }
            } catch (e: Exception) {
                Log.d(TAG, "could not extract dcql_credential_id: ${e.message}")
                null
            }
        }

        private const val TAG = "dcapi.Activity"
    }
}
