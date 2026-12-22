package com.spruceid.sprucekit_mobile

import android.content.Context
import android.widget.Toast
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Checkbox
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.spruceid.mobile.sdk.dcapi.Activity as DcApiActivity
import com.spruceid.mobile.sdk.rs.DcApiException
import com.spruceid.mobile.sdk.rs.FieldId180137
import com.spruceid.mobile.sdk.rs.RequestMatch180137
import com.spruceid.mobile.sdk.rs.VerifierAuthentication
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * Activity that handles DC API credential requests from browsers.
 *
 * This activity is launched by the system when a website requests credentials
 * via the Digital Credentials API. It shows a consent UI allowing the user
 * to select which fields to share.
 *
 * To use this activity, add the following to your app's AndroidManifest.xml:
 *
 * ```xml
 * <activity
 *     android:name="com.spruceid.sprucekit_mobile.GetCredentialActivity"
 *     android:exported="true"
 *     android:theme="@android:style/Theme.Translucent.NoTitleBar">
 *     <intent-filter>
 *         <action android:name="androidx.credentials.registry.provider.action.GET_CREDENTIAL" />
 *         <action android:name="androidx.identitycredentials.action.GET_CREDENTIALS" />
 *         <category android:name="android.intent.category.DEFAULT" />
 *     </intent-filter>
 * </activity>
 * ```
 *
 * The trusted verifier roots are the ones the app last stored with
 * `DcApi.setTrustedVerifierRoots`, read on each request. A verifier that signs its requests with
 * X.509 (`x509_san_dns`, `x509_hash`) and does not chain to one of them is shown as unverified,
 * and one whose certificate chain is invalid or expired is refused. The texts are the
 * `sprucekit_dc_api_*` string resources, which an app can override.
 *
 * To replace the UI, extend this class, override [ConsentView] and [LoadingView], and declare the
 * subclass in the manifest instead. Show the origin and, for
 * [VerifierAuthentication.X509_UNVERIFIED], a warning.
 */
open class GetCredentialActivity : DcApiActivity() {

    /** The roots stored by `DcApi.setTrustedVerifierRoots`; needs neither Flutter nor the plugin. */
    override suspend fun trustedVerifierRoots(): List<String> =
        storedTrustedVerifierRoots(applicationContext)

    /** The website only gets an unknown error, so tell the user when the verifier was refused. */
    override fun onRequestFailed(error: Exception) {
        if (isUntrustedVerifierError(error)) {
            Toast.makeText(
                applicationContext,
                getString(R.string.sprucekit_dc_api_untrusted_verifier),
                Toast.LENGTH_LONG
            ).show()
        }
    }

    @Composable
    override fun ConsentView(
        match: RequestMatch180137,
        origin: String,
        verifierAuthentication: VerifierAuthentication,
        onContinue: (List<FieldId180137>) -> Unit,
        onCancel: () -> Unit
    ) {
        val requestedFields = match.requestedFields()
        val selectedFields = remember {
            mutableStateListOf<FieldId180137>().apply {
                // Pre-select all required fields
                addAll(requestedFields.filter { it.required }.map { it.id })
            }
        }

        Column(
            modifier = Modifier
                .fillMaxWidth()
                .background(Color.White)
                .padding(16.dp)
        ) {
            // The header scrolls with the fields, so a long one stays readable.
            LazyColumn(
                modifier = Modifier
                    .weight(1f, fill = false)
                    .fillMaxWidth()
            ) {
                item {
                    Text(
                        text = "Share Information",
                        style = MaterialTheme.typography.titleLarge,
                        fontWeight = FontWeight.Bold
                    )

                    Spacer(modifier = Modifier.height(8.dp))

                    Text(
                        text = "\"$origin\" is requesting the following information:",
                        style = MaterialTheme.typography.bodyMedium,
                        color = Color.Gray
                    )

                    val unverified = when (verifierAuthentication) {
                        VerifierAuthentication.X509_UNVERIFIED -> true
                        VerifierAuthentication.X509_TRUSTED_CHAIN,
                        VerifierAuthentication.NOT_X509 -> false
                    }
                    if (unverified) {
                        Spacer(modifier = Modifier.height(8.dp))
                        Text(
                            text = stringResource(R.string.sprucekit_dc_api_unverified_verifier),
                            style = MaterialTheme.typography.bodySmall,
                            color = Color(0xFFB45309)
                        )
                    }

                    Spacer(modifier = Modifier.height(16.dp))
                }
                items(requestedFields) { field ->
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(vertical = 4.dp),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Checkbox(
                            checked = selectedFields.contains(field.id),
                            onCheckedChange = { checked ->
                                if (checked) {
                                    if (!selectedFields.contains(field.id)) {
                                        selectedFields.add(field.id)
                                    }
                                } else {
                                    // Don't allow unchecking required fields
                                    if (!field.required) {
                                        selectedFields.remove(field.id)
                                    }
                                }
                            },
                            enabled = !field.required
                        )
                        Column {
                            Text(
                                text = field.displayableName,
                                style = MaterialTheme.typography.bodyMedium
                            )
                            if (field.required) {
                                Text(
                                    text = "Required",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = Color.Red
                                )
                            }
                        }
                    }
                }
            }

            Spacer(modifier = Modifier.height(16.dp))

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                OutlinedButton(
                    onClick = onCancel,
                    modifier = Modifier.weight(1f)
                ) {
                    Text("Cancel")
                }

                Button(
                    onClick = { onContinue(selectedFields.toList()) },
                    modifier = Modifier.weight(1f),
                    colors = ButtonDefaults.buttonColors(
                        containerColor = MaterialTheme.colorScheme.primary
                    )
                ) {
                    Text("Share")
                }
            }
        }
    }

    @Composable
    override fun LoadingView() {
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .padding(60.dp)
                .background(Color.White),
            contentAlignment = Alignment.Center
        ) {
            Column(
                horizontalAlignment = Alignment.CenterHorizontally
            ) {
                CircularProgressIndicator(
                    modifier = Modifier.size(48.dp),
                    color = MaterialTheme.colorScheme.primary
                )
                Text(
                    text = "Loading...",
                    modifier = Modifier.padding(top = 16.dp),
                    style = MaterialTheme.typography.bodyMedium
                )
            }
        }
    }
}

/**
 * Whether [error] is the SDK refusing the verifier of an X.509 request: the request is not
 * signed, or its certificate chain is not valid. Cancelling on the consent screen and other
 * failures do not match.
 */
internal fun isUntrustedVerifierError(error: Throwable): Boolean =
    error is DcApiException.UntrustedVerifier

/** Reads the roots in [TrustedVerifierRootsStore] off the main thread. Never throws. */
internal suspend fun storedTrustedVerifierRoots(context: Context): List<String> =
    withContext(Dispatchers.IO) { TrustedVerifierRootsStore(context).read() }
