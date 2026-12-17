package com.spruceid.sprucekit_mobile

import com.spruceid.mobile.sdk.rs.Draft18Oid4vpException
import com.spruceid.mobile.sdk.rs.Oid4vp180137Exception
import com.spruceid.mobile.sdk.rs.Oid4vpException
import com.spruceid.mobile.sdk.rs.Oid4vpFacadeException

/**
 * The text Dart gets for an OID4VP or 18013-7 error.
 *
 * UniFFI exceptions report their fields as `v1=<value>`, and a wrapped exception as its class
 * name, so `localizedMessage` of a bad trusted verifier root reads
 * `v1=com.spruceid.mobile.sdk.rs.Oid4vpException$InvalidTrustedVerifierRoots: v1=…`. This
 * unwraps the errors an app is expected to show and gives them the SDK's own wording; the
 * variants without fields would otherwise have no text at all.
 */
internal fun oid4vpErrorMessage(e: Throwable, fallback: String): String = when (e) {
    is Oid4vpFacadeException.V1 -> oid4vpErrorMessage(e.v1, fallback)
    is Oid4vpFacadeException.Draft18 -> oid4vpErrorMessage(e.v1, fallback)
    is Oid4vpFacadeException.UnsupportedRequest -> "Unsupported OID4VP request shape."
    is Oid4vpFacadeException.VersionMismatch ->
        "Version-specific OID4VP values were mixed in a single operation."
    is Oid4vpFacadeException.ConflictingVersions -> "Draft 13 and Draft 18 cannot both be supported."
    is Oid4vpFacadeException.RequestParsing -> "Failed to parse OID4VP request: ${e.v1}"
    is Oid4vpFacadeException.UntrustedVerifier -> "The verifier is not trusted: ${e.v1}"
    is Oid4vpException.UntrustedVerifier -> "The verifier is not trusted: ${e.v1}"
    is Draft18Oid4vpException.UntrustedVerifier -> "The verifier is not trusted: ${e.v1}"
    is Oid4vpException.InvalidTrustedVerifierRoots -> "Invalid trusted verifier roots: ${e.v1}"
    is Oid4vpException.RequestValidation -> "Failed to validate the OID4VP Request: ${e.v1}"
    is Draft18Oid4vpException.RequestValidation -> "Failed to validate the OID4VP Request: ${e.v1}"
    is Oid4vp180137Exception.Initialization -> e.v1
    is Oid4vp180137Exception.InvalidRequest -> e.v1
    is Oid4vp180137Exception.ResponseProcessing -> e.v1
    is Oid4vp180137Exception.UntrustedVerifier -> e.v1
    else -> e.localizedMessage?.takeIf { it.isNotEmpty() } ?: fallback
}
