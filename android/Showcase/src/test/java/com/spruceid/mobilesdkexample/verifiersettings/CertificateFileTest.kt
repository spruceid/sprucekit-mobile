package com.spruceid.mobilesdkexample.verifiersettings

import com.spruceid.mobilesdkexample.viewmodels.DEFAULT_TRUST_ANCHOR_IACA_SPRUCEID_HACI_PROD
import com.spruceid.mobilesdkexample.viewmodels.DEFAULT_TRUST_ANCHOR_IACA_SPRUCEID_HACI_STAGING
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test
import java.util.Base64

class CertificateFileTest {
    private val prod = DEFAULT_TRUST_ANCHOR_IACA_SPRUCEID_HACI_PROD.content
    private val staging = DEFAULT_TRUST_ANCHOR_IACA_SPRUCEID_HACI_STAGING.content

    /** The DER bytes of each certificate in [pem]. */
    private fun der(pem: String): List<ByteArray> =
        Regex("-----BEGIN CERTIFICATE-----(.*?)-----END CERTIFICATE-----", RegexOption.DOT_MATCHES_ALL)
            .findAll(pem)
            .map { Base64.getMimeDecoder().decode(it.groupValues[1]) }
            .toList()

    private fun assertSameCertificates(expected: String, actual: String) {
        val expectedDer = der(expected)
        val actualDer = der(actual)
        assertEquals(expectedDer.size, actualDer.size)
        expectedDer.zip(actualDer).forEach { (e, a) -> assertEquals(e.toList(), a.toList()) }
    }

    @Test
    fun pemIsStoredAsPem() {
        val pem = certificateFileToPem(prod.toByteArray())
        assertSameCertificates(prod, pem)
        assert(pem.startsWith("-----BEGIN CERTIFICATE-----\n"))
        assert(pem.endsWith("-----END CERTIFICATE-----\n"))
    }

    @Test
    fun pemWithSeveralCertificatesKeepsThemAll() {
        val bundle = "$prod\n$staging\n"
        val pem = certificateFileToPem(bundle.toByteArray())
        assertEquals(2, der(pem).size)
        assertSameCertificates(bundle, pem)
    }

    @Test
    fun derIsConvertedToPem() {
        val pem = certificateFileToPem(der(prod).single())
        assertSameCertificates(prod, pem)
    }

    @Test
    fun textThatIsNotACertificateIsRefused() {
        val e = assertThrows(CertificateFileException::class.java) {
            certificateFileToPem("Error reading file: no such file".toByteArray())
        }
        assertEquals("The file is not an X.509 certificate (PEM or DER).", e.message)
    }

    @Test
    fun emptyFileIsRefused() {
        for (empty in listOf(ByteArray(0), " \n\t".toByteArray())) {
            val e = assertThrows(CertificateFileException::class.java) {
                certificateFileToPem(empty)
            }
            assertEquals("The file is empty.", e.message)
        }
    }
}
