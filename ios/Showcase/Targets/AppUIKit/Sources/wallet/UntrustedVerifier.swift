import SpruceIDMobileSdkRs
import SwiftUI

/// Shown when a request is rejected because the SDK doesn't trust the
/// verifier's X.509 certificate (`x509_san_dns`, `x509_hash`).
let UNTRUSTED_VERIFIER_HINT =
    "This verifier's X.509 certificate isn't trusted: the request isn't signed, the certificate chain isn't valid (for example, it has expired), or it doesn't chain to any certificate in Wallet settings > Trusted Verifiers and the response goes to another host. If you trust this verifier, add its CA certificate there."

/// Shown when a certificate in Wallet settings > Trusted Verifiers can't be used.
let INVALID_TRUSTED_VERIFIER_ROOTS_HINT =
    "A certificate in Wallet settings > Trusted Verifiers isn't a valid PEM certificate, so no request can be checked. Delete it there and add the verifier's CA certificate again."

/// Shown on the consent screen when the verifier uses X.509 but its
/// certificate does not chain to a trusted verifier (or the Trusted Verifiers
/// list is empty), and the SDK accepted it because the response goes to the
/// host the certificate names.
let UNVERIFIED_VERIFIER_NOTE =
    "Unverified verifier: its X.509 certificate was not checked against a trusted root. To check it, add the verifier's CA in Wallet settings > Trusted Verifiers."

/// Whether `error` is the SDK rejecting an X.509 verifier as untrusted: the
/// `UntrustedVerifier` case of the error of each OID4VP entry point.
func isUntrustedVerifierError(_ error: Error) -> Bool {
    if let error = error as? Oid4vpFacadeError, case .UntrustedVerifier = error { return true }
    if let error = error as? Oid4vpError, case .UntrustedVerifier = error { return true }
    if let error = error as? Draft18Oid4vpError, case .UntrustedVerifier = error { return true }
    if let error = error as? Oid4vp180137FacadeError, case .UntrustedVerifier = error { return true }
    if let error = error as? Oid4vp180137Error, case .UntrustedVerifier = error { return true }
    if let error = error as? DcApiError, case .UntrustedVerifier = error { return true }
    return false
}

/// Whether `error` is the SDK refusing the trusted verifier roots it was given.
func isInvalidTrustedVerifierRootsError(_ error: Error) -> Bool {
    if let error = error as? Oid4vpFacadeError, case .V1(.InvalidTrustedVerifierRoots) = error {
        return true
    }
    if let error = error as? Oid4vpError, case .InvalidTrustedVerifierRoots = error { return true }
    if let error = error as? Oid4vp180137FacadeError, case .Initialization = error { return true }
    if let error = error as? Oid4vp180137Error, case .Initialization = error { return true }
    if let error = error as? DcApiError, case .InvalidTrustedVerifierRoots = error { return true }
    return false
}

/// The error title for a failed request, or `defaultTitle` when no specific
/// one applies.
func oid4vpErrorTitle(_ error: Error, defaultTitle: String = "No matching credential(s)") -> String {
    if isInvalidTrustedVerifierRootsError(error) { return "Invalid trusted verifier roots" }
    if isUntrustedVerifierError(error) { return "Untrusted verifier" }
    return defaultTitle
}

/// The error details to show, with the matching hint first when one applies.
func oid4vpErrorDetails(_ error: Error) -> String {
    if isInvalidTrustedVerifierRootsError(error) {
        return "\(INVALID_TRUSTED_VERIFIER_ROOTS_HINT)\n\n\(error)"
    }
    if isUntrustedVerifierError(error) {
        return "\(UNTRUSTED_VERIFIER_HINT)\n\n\(error)"
    }
    return error.localizedDescription
}

/// Whether the verifier uses X.509 without a validated chain. Sharing stays
/// allowed, but the consent screen says the verifier is unverified.
func isUnverifiedVerifier(_ authentication: VerifierAuthentication) -> Bool {
    authentication == .x509Unverified
}

/// `UNVERIFIED_VERIFIER_NOTE`, under the "<verifier> is requesting…" title.
struct UnverifiedVerifierNote: View {
    var body: some View {
        Text(UNVERIFIED_VERIFIER_NOTE)
            .font(.customFont(font: .inter, style: .medium, size: .p))
            .foregroundColor(Color("ColorYellow700"))
            .multilineTextAlignment(.center)
            .padding(.top, 8)
    }
}
