package com.spruceid.mobilesdkexample.utils

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.spruceid.mobile.sdk.rs.VerifierAuthentication
import com.spruceid.mobilesdkexample.ui.theme.ColorYellow700
import com.spruceid.mobilesdkexample.ui.theme.Inter

/**
 * Shown when a request is rejected because the verifier's X.509 certificate
 * (`x509_san_dns`, `x509_hash`) does not chain to a trusted verifier.
 */
const val UNTRUSTED_VERIFIER_HINT =
    "This verifier signs its requests with an X.509 certificate that doesn't chain to any certificate in Wallet settings > Trusted Verifiers. " +
            "To accept it, add the verifier's CA certificate (PEM) there."

/**
 * Shown on the consent screen when the verifier uses X.509 but its certificate does not chain to a
 * trusted verifier (or the Trusted Verifiers list is empty), and the SDK accepted it because the
 * response goes to the host the certificate names.
 */
const val UNVERIFIED_VERIFIER_NOTE =
    "Unverified verifier: its X.509 certificate was not checked against a trusted root. " +
            "To check it, add the verifier's CA in Wallet settings > Trusted Verifiers."

/**
 * Whether [e] is the SDK rejecting an X.509 verifier whose chain does not lead to a trusted
 * verifier certificate. Matches on the openid4vp error text ("no trusted root is a valid issuer
 * of the certificate chain", "chain's self-signed root is not in the trusted roots list", "no
 * trusted roots are configured"), so it needs re-checking when the SDK's validator changes.
 */
fun isUntrustedVerifierError(e: Throwable): Boolean =
    "$e ${e.message}".lowercase().contains("trusted root")

/** The error details to show, with [UNTRUSTED_VERIFIER_HINT] first when it applies. */
fun oid4vpErrorDetails(e: Throwable): String =
    if (isUntrustedVerifierError(e)) "$UNTRUSTED_VERIFIER_HINT\n\n${e.localizedMessage ?: e}"
    else e.localizedMessage ?: e.toString()

/**
 * Whether the verifier uses X.509 without a validated chain. Sharing stays allowed, but the
 * consent screen says the verifier is unverified.
 */
fun isUnverifiedVerifier(authentication: VerifierAuthentication): Boolean =
    authentication == VerifierAuthentication.X509_UNVERIFIED

/** [UNVERIFIED_VERIFIER_NOTE], under the "<verifier> is requesting…" title. */
@Composable
fun UnverifiedVerifierNote() {
    Text(
        text = UNVERIFIED_VERIFIER_NOTE,
        fontFamily = Inter,
        fontWeight = FontWeight.Medium,
        fontSize = 14.sp,
        color = ColorYellow700,
        textAlign = TextAlign.Center,
        modifier = Modifier
            .fillMaxWidth()
            .padding(bottom = 12.dp)
    )
}
