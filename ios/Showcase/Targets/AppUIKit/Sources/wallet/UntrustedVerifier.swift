import SpruceIDMobileSdkRs
import SwiftUI

/// Shown when a request is rejected because the verifier's X.509 certificate
/// (`x509_san_dns`, `x509_hash`) does not chain to a trusted verifier.
let UNTRUSTED_VERIFIER_HINT =
    "This verifier signs its requests with an X.509 certificate that doesn't chain to any certificate in Wallet settings > Trusted Verifiers. To accept it, add the verifier's CA certificate (PEM) there."

/// Shown on the consent screen when the verifier uses X.509 but its
/// certificate does not chain to a trusted verifier (or the Trusted Verifiers
/// list is empty), and the SDK accepted it because the response goes to the
/// host the certificate names.
let UNVERIFIED_VERIFIER_NOTE =
    "Unverified verifier: its X.509 certificate was not checked against a trusted root. To check it, add the verifier's CA in Wallet settings > Trusted Verifiers."

/// Whether `error` is the SDK rejecting an X.509 verifier whose chain does not
/// lead to a trusted verifier certificate. Matches on the openid4vp error text
/// ("no trusted root is a valid issuer of the certificate chain", "chain's
/// self-signed root is not in the trusted roots list", "no trusted roots are
/// configured"), so it needs re-checking when the SDK's validator changes.
func isUntrustedVerifierError(_ error: Error) -> Bool {
    "\(error) \(error.localizedDescription)".lowercased()
        .contains("trusted root")
}

/// The error details to show, with `UNTRUSTED_VERIFIER_HINT` first when it applies.
func oid4vpErrorDetails(_ error: Error) -> String {
    isUntrustedVerifierError(error)
        ? "\(UNTRUSTED_VERIFIER_HINT)\n\n\(error)"
        : error.localizedDescription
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
