import SwiftUI

struct WalletSettingsTrustedVerifiers: Hashable {}

/// CA certificates the wallet trusts for verifiers that authenticate with X.509
/// (`x509_san_dns`, `x509_hash`). A request whose `x5c` chain leads to one of
/// them is authenticated. A verifier with a valid chain that leads to none of
/// them, also while the list is empty, is shown as unverified. An invalid or
/// expired chain is rejected, and so is an `x509_san_dns` request whose response
/// goes to another host than its certificate names (OpenID4VP 1.0 §5.9.3).
struct WalletSettingsTrustedVerifiersView: View {
    @Binding var path: NavigationPath

    func onBack() {
        path.removeLast()
    }

    var body: some View {
        VStack {
            VerifierSettingsTrustedCertificatesHeader(
                title: "Trusted Verifiers",
                onBack: onBack
            )
            VerifierSettingsTrustedCertificatesBody(
                store: TrustedCertificatesDataStore.trustedVerifiers,
                explanation:
                    "Verifiers that sign their requests with an X.509 certificate (x509_san_dns, x509_hash) are checked against the CA certificates listed here. To trust a verifier, tap \"+ New Certificate\" and pick its CA certificate (a PEM or DER file). A verifier with a valid certificate chain that doesn't lead to one of them is shown as unverified, and you decide whether to share. An expired or otherwise invalid chain is rejected, and so is an x509_san_dns verifier whose response goes to another host than its certificate names.",
                emptyMessage:
                    "No trusted verifiers. A verifier with a valid X.509 certificate chain is shown as unverified."
            )
        }
        .navigationBarBackButtonHidden(true)
    }
}
