package com.spruceid.mobilesdkexample.verifiersettings

import java.io.ByteArrayInputStream
import java.security.cert.CertificateException
import java.security.cert.CertificateFactory
import java.util.Base64

/** Why a picked file can't be stored as a trusted certificate. */
class CertificateFileException(message: String) : Exception(message)

/**
 * Reads a certificate file as the certificate lists store it: one or more PEM certificates.
 *
 * [bytes] may hold PEM certificates (one or several) or one DER certificate, as `.pem`, `.crt` and
 * `.cer` files do. Each certificate is parsed and written out again as PEM, so only certificates
 * are stored.
 *
 * @throws CertificateFileException when [bytes] is empty or holds no X.509 certificate.
 */
fun certificateFileToPem(bytes: ByteArray): String {
    if (bytes.all { it.toInt().toChar().isWhitespace() }) {
        throw CertificateFileException("The file is empty.")
    }
    val certificates = try {
        CertificateFactory.getInstance("X.509")
            .generateCertificates(ByteArrayInputStream(bytes))
    } catch (e: CertificateException) {
        null
    }
    if (certificates.isNullOrEmpty()) {
        throw CertificateFileException("The file is not an X.509 certificate (PEM or DER).")
    }
    val encoder = Base64.getMimeEncoder(64, "\n".toByteArray())
    return certificates.joinToString("") { certificate ->
        "-----BEGIN CERTIFICATE-----\n" +
                encoder.encodeToString(certificate.encoded) +
                "\n-----END CERTIFICATE-----\n"
    }
}
