import SwiftUI

struct WalletSettingsTrustedVerifiers: Hashable {}

/// CA certificates the wallet trusts for verifiers that authenticate with X.509
/// (`x509_san_dns`, `x509_hash`). A request whose `x5c` chain leads to one of
/// them is authenticated. An `x509_hash` request must chain to one of them. An
/// `x509_san_dns` request with a valid chain that leads to none of them, also
/// while the list is empty, is accepted only when its response goes to the host
/// its certificate names, and the verifier is shown as unverified (OpenID4VP 1.0
/// §5.9.3). An invalid or expired chain is rejected.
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
                    "Verifiers that sign their requests with an X.509 certificate (x509_san_dns, x509_hash) are checked against the CA certificates listed here. To trust a verifier, tap \"+ New Certificate\" and pick its CA certificate (a PEM or DER file). An x509_hash verifier must chain to one of them. An x509_san_dns verifier with a valid certificate chain that doesn't lead to one of them, or any x509_san_dns verifier while the list is empty, is accepted only when its response goes to the host its certificate names, and is shown as unverified. Any other X.509 verifier, and any expired or otherwise invalid chain, is rejected.",
                emptyMessage:
                    "No trusted verifiers. An x509_san_dns verifier with a valid certificate chain is shown as unverified, or rejected when its response goes to another host. An x509_hash verifier is rejected."
            )
        }
        .navigationBarBackButtonHidden(true)
    }
}
