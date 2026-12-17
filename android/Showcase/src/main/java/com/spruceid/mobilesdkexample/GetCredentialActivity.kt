package com.spruceid.mobilesdkexample;

import android.widget.Toast
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import app.rive.runtime.kotlin.RiveAnimationView
import com.spruceid.mobile.sdk.rs.FieldId180137
import com.spruceid.mobile.sdk.rs.RequestMatch180137
import com.spruceid.mobile.sdk.rs.VerifierAuthentication
import com.spruceid.mobilesdkexample.db.AppDatabase
import com.spruceid.mobilesdkexample.utils.INVALID_TRUSTED_VERIFIER_ROOTS_HINT
import com.spruceid.mobilesdkexample.utils.UNTRUSTED_VERIFIER_HINT
import com.spruceid.mobilesdkexample.utils.isInvalidTrustedVerifierRootsError
import com.spruceid.mobilesdkexample.utils.isUntrustedVerifierError
import com.spruceid.mobilesdkexample.utils.isUnverifiedVerifier
import com.spruceid.mobilesdkexample.wallet.MdocFieldSelector
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import com.spruceid.mobile.sdk.dcapi.Activity as DcApiActivity

class GetCredentialActivity : DcApiActivity() {
    // Same list as Wallet settings > Trusted Verifiers, `null` while it is empty (the SDK treats
    // `null` and an empty list alike).
    override suspend fun trustedVerifierRoots(): List<String>? =
        withContext(Dispatchers.IO) {
            AppDatabase.getDatabase(applicationContext)
                .trustedVerifierCertificatesDao()
                .getAllCertificates()
                .map { it.content }
                .ifEmpty { null }
        }

    // The website only gets an unknown error, so explain a rejected verifier or an unusable
    // Trusted Verifiers list here.
    override fun onRequestFailed(error: Exception) {
        val hint = when {
            isInvalidTrustedVerifierRootsError(error) -> INVALID_TRUSTED_VERIFIER_ROOTS_HINT
            isUntrustedVerifierError(error) -> UNTRUSTED_VERIFIER_HINT
            else -> return
        }
        Toast.makeText(applicationContext, hint, Toast.LENGTH_LONG).show()
    }

    @Composable
    override fun ConsentView(
        match: RequestMatch180137,
        origin: String,
        verifierAuthentication: VerifierAuthentication,
        onContinue: (List<FieldId180137>) -> Unit,
        onCancel: () -> Unit
    ) {
        MdocFieldSelector(
            match = match,
            onContinue = { onContinue(it.approvedFields) },
            onCancel = onCancel,
            modifier = Modifier,
            origin = origin,
            unverifiedVerifier = isUnverifiedVerifier(verifierAuthentication)
        )
    }

    @Composable
    override fun LoadingView() {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(60.dp),
            horizontalAlignment = Alignment.CenterHorizontally
        ) {
            AndroidView(
                modifier = Modifier.size(60.dp),
                factory = { context ->
                    RiveAnimationView(context).also {
                        it.setRiveResource(
                            resId = R.raw.loading_spinner,
                        )
                    }
                },
            )
        }
    }
}
