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
 * them is authenticated. Otherwise, also while the list is empty, a request is
 * accepted only when its response goes to the host its certificate names, and
 * the verifier is shown as unverified (OpenID4VP 1.0 §5.9.3).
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
            explanation = "Verifiers that sign their requests with an X.509 certificate (x509_san_dns, x509_hash) are checked against the CA certificates listed here. To trust a verifier, tap \"+ New Certificate\" and pick its CA certificate (a PEM or DER file). A verifier whose certificate doesn't chain to one of them, or any verifier while the list is empty, is accepted only when its response goes to the host its certificate names, and is shown as unverified; otherwise it is rejected.",
            emptyMessage = "No trusted verifiers. Verifiers that sign requests with X.509 are shown as unverified, or rejected when their response goes to another host."
        )
    }
}
