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
import com.spruceid.mobile.sdk.rs.DcApiException
import com.spruceid.mobile.sdk.rs.Draft18Oid4vpException
import com.spruceid.mobile.sdk.rs.Oid4vp180137Exception
import com.spruceid.mobile.sdk.rs.Oid4vp180137FacadeException
import com.spruceid.mobile.sdk.rs.Oid4vpException
import com.spruceid.mobile.sdk.rs.Oid4vpFacadeException
import com.spruceid.mobile.sdk.rs.VerifierAuthentication
import com.spruceid.mobilesdkexample.ui.theme.ColorYellow700
import com.spruceid.mobilesdkexample.ui.theme.Inter

/**
 * Shown when a request is rejected because the SDK doesn't trust the verifier's X.509 certificate
 * (`x509_san_dns`, `x509_hash`).
 */
const val UNTRUSTED_VERIFIER_HINT =
    "This verifier's X.509 certificate isn't trusted: the request isn't signed, the certificate chain isn't valid (for example, it has expired), " +
            "or it doesn't chain to any certificate in Wallet settings > Trusted Verifiers and the response goes to another host. " +
            "If you trust this verifier, add its CA certificate there."

/** Shown when a certificate in Wallet settings > Trusted Verifiers can't be used. */
const val INVALID_TRUSTED_VERIFIER_ROOTS_HINT =
    "A certificate in Wallet settings > Trusted Verifiers isn't a valid PEM certificate, so no request can be checked. " +
            "Delete it there and add the verifier's CA certificate again."

/**
 * Shown on the consent screen when the verifier uses X.509 but its certificate does not chain to a
 * trusted verifier (or the Trusted Verifiers list is empty), and the SDK accepted it because the
 * response goes to the host the certificate names.
 */
const val UNVERIFIED_VERIFIER_NOTE =
    "Unverified verifier: its X.509 certificate was not checked against a trusted root. " +
            "To check it, add the verifier's CA in Wallet settings > Trusted Verifiers."

/** [e] and the exceptions that caused it. */
private fun causes(e: Throwable): Sequence<Throwable> = generateSequence(e) { it.cause }

/**
 * Whether [e] is the SDK rejecting an X.509 verifier as untrusted: the `UntrustedVerifier` case of
 * the error of each OID4VP entry point.
 */
fun isUntrustedVerifierError(e: Throwable): Boolean = causes(e).any {
    it is Oid4vpFacadeException.UntrustedVerifier ||
            it is Oid4vpException.UntrustedVerifier ||
            it is Draft18Oid4vpException.UntrustedVerifier ||
            it is Oid4vp180137FacadeException.UntrustedVerifier ||
            it is Oid4vp180137Exception.UntrustedVerifier ||
            it is DcApiException.UntrustedVerifier
}

/** Whether [e] is the SDK refusing the trusted verifier roots it was given. */
fun isInvalidTrustedVerifierRootsError(e: Throwable): Boolean = causes(e).any {
    it is Oid4vpException.InvalidTrustedVerifierRoots ||
            (it is Oid4vpFacadeException.V1 && it.v1 is Oid4vpException.InvalidTrustedVerifierRoots) ||
            it is Oid4vp180137FacadeException.Initialization ||
            it is Oid4vp180137Exception.Initialization ||
            it is DcApiException.InvalidTrustedVerifierRoots
}

/** The error title for a failed request, or [default] when no specific one applies. */
fun oid4vpErrorTitle(e: Throwable, default: String = "No matching credential(s)"): String = when {
    isInvalidTrustedVerifierRootsError(e) -> "Invalid trusted verifier roots"
    isUntrustedVerifierError(e) -> "Untrusted verifier"
    else -> default
}

/** The error details to show, with the matching hint first when one applies. */
fun oid4vpErrorDetails(e: Throwable): String {
    val message = e.localizedMessage ?: e.toString()
    return when {
        isInvalidTrustedVerifierRootsError(e) -> "$INVALID_TRUSTED_VERIFIER_ROOTS_HINT\n\n$message"
        isUntrustedVerifierError(e) -> "$UNTRUSTED_VERIFIER_HINT\n\n$message"
        else -> message
    }
}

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
