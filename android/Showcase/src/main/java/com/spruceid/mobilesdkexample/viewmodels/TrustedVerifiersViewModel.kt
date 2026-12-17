package com.spruceid.mobilesdkexample.viewmodels

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import com.spruceid.mobilesdkexample.db.TrustedVerifierCertificates
import com.spruceid.mobilesdkexample.db.TrustedVerifierCertificatesRepository
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import javax.inject.Inject

/**
 * Wallet side: CA certificates of the verifiers this wallet trusts for X.509
 * client authentication (`x509_san_dns`, `x509_hash`). A request whose `x5c`
 * chain leads to one of them is authenticated. An `x509_san_dns` request with a
 * valid chain that leads to none of them, also while the list is empty, is
 * accepted only when its response goes to the host its certificate names, and
 * the verifier is shown as unverified (OpenID4VP 1.0 §5.9.3). The SDK rejects
 * every other X.509 request: an `x509_hash` one without a listed CA, an
 * `x509_san_dns` one whose response goes to another host, and any invalid or
 * expired chain.
 * Separate from [TrustedCertificatesViewModel], which holds the IACA roots the
 * verifier side uses for mdoc issuers.
 */
@HiltViewModel
class TrustedVerifiersViewModel @Inject constructor(
    private val trustedVerifierCertificatesRepository: TrustedVerifierCertificatesRepository
) : ViewModel() {
    private val _trustedVerifiers = MutableStateFlow(listOf<TrustedVerifierCertificates>())
    val trustedVerifiers = _trustedVerifiers.asStateFlow()

    init {
        viewModelScope.launch(Dispatchers.IO) {
            _trustedVerifiers.value = trustedVerifierCertificatesRepository.getCertificates()
        }
    }

    /**
     * PEM certificates to pass as `trustedVerifierRoots`, read from the database. `null` while
     * the list is empty. The SDK treats an empty list like no roots.
     */
    fun trustedVerifierRoots(): List<String>? =
        trustedVerifierCertificatesRepository.getCertificates().map { it.content }.ifEmpty { null }

    // The database calls run on Dispatchers.IO: the settings screen calls these
    // from its UI coroutine scope.
    suspend fun saveCertificate(certificate: TrustedVerifierCertificates) =
        withContext(Dispatchers.IO) {
            trustedVerifierCertificatesRepository.insertCertificate(certificate)
            _trustedVerifiers.value = trustedVerifierCertificatesRepository.getCertificates()
        }

    fun deleteCertificate(id: Long) {
        viewModelScope.launch(Dispatchers.IO) {
            trustedVerifierCertificatesRepository.deleteCertificate(id = id)
            _trustedVerifiers.value = trustedVerifierCertificatesRepository.getCertificates()
        }
    }
}
