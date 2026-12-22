package com.spruceid.mobilesdkexample.walletsettings

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.navigation.NavController
import com.spruceid.mobilesdkexample.db.TrustedVerifierCertificates
import com.spruceid.mobilesdkexample.utils.activityHiltViewModel
import com.spruceid.mobilesdkexample.verifiersettings.CertificateListItem
import com.spruceid.mobilesdkexample.verifiersettings.TrustedCertificatesListBody
import com.spruceid.mobilesdkexample.verifiersettings.VerifierSettingsTrustedCertificatesHeader
import com.spruceid.mobilesdkexample.viewmodels.TrustedVerifiersViewModel

/**
 * CA certificates the wallet trusts for verifiers that authenticate with X.509
 * (`x509_san_dns`, `x509_hash`). A request whose `x5c` chain leads to one of
 * them is authenticated. A verifier with a valid chain that leads to none of
 * them, also while the list is empty, is shown as unverified. An invalid or
 * expired chain is rejected, and so is an `x509_san_dns` request whose response
 * goes to another host than its certificate names (OpenID4VP 1.0 §5.9.3).
 */
@Composable
fun WalletSettingsTrustedVerifiersView(
    navController: NavController
) {
    val trustedVerifiersViewModel: TrustedVerifiersViewModel = activityHiltViewModel()
    val trustedVerifiers by trustedVerifiersViewModel.trustedVerifiers.collectAsState()

    Column(
        Modifier
            .padding(all = 20.dp)
            .padding(top = 20.dp)
    ) {
        VerifierSettingsTrustedCertificatesHeader(
            title = "Trusted Verifiers",
            onBack = {
                navController.popBackStack()
            }
        )
        TrustedCertificatesListBody(
            certificates = trustedVerifiers.map {
                CertificateListItem(id = it.id, name = it.name, content = it.content)
            },
            onAdd = { file ->
                trustedVerifiersViewModel.saveCertificate(
                    TrustedVerifierCertificates(
                        name = file.name,
                        content = file.content
                    )
                )
            },
            onDelete = { id -> trustedVerifiersViewModel.deleteCertificate(id) },
            explanation = "Verifiers that sign their requests with an X.509 certificate (x509_san_dns, x509_hash) are checked against the CA certificates listed here. To trust a verifier, tap \"+ New Certificate\" and pick its CA certificate (a PEM or DER file). A verifier with a valid certificate chain that doesn't lead to one of them is shown as unverified, and you decide whether to share. An expired or otherwise invalid chain is rejected, and so is an x509_san_dns verifier whose response goes to another host than its certificate names.",
            emptyMessage = "No trusted verifiers. A verifier with a valid X.509 certificate chain is shown as unverified."
        )
    }
}
