import SwiftUI

struct WalletSettingsTrustedVerifiers: Hashable {}

/// CA certificates the wallet trusts for verifiers that authenticate with X.509
/// (`x509_san_dns`, `x509_hash`). A request whose `x5c` chain leads to one of
/// them is authenticated. Otherwise, also while the list is empty, a request is
/// accepted only when its response goes to the host its certificate names, and
/// the verifier is shown as unverified (OpenID4VP 1.0 §5.9.3).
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
                    "Verifiers that sign their requests with an X.509 certificate (x509_san_dns, x509_hash) are checked against the CA certificates listed here. To trust a verifier, tap \"+ New Certificate\" and pick its CA certificate (a PEM file). A verifier whose certificate doesn't chain to one of them, or any verifier while the list is empty, is accepted only when its response goes to the host its certificate names, and is shown as unverified; otherwise it is rejected.",
                emptyMessage:
                    "No trusted verifiers. Verifiers that sign requests with X.509 are shown as unverified, or rejected when their response goes to another host."
            )
        }
        .navigationBarBackButtonHidden(true)
    }
}
