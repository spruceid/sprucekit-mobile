import Foundation
import Security

/// Why a picked file can't be stored as a trusted certificate.
enum CertificateFileError: LocalizedError, Equatable {
    case empty
    case notACertificate

    var errorDescription: String? {
        switch self {
        case .empty:
            return "The file is empty."
        case .notACertificate:
            return "The file is not an X.509 certificate (PEM or DER)."
        }
    }
}

/// Reads a certificate file as the certificate lists store it: one or more PEM
/// certificates.
///
/// `data` may hold PEM certificates (one or several) or one DER certificate, as
/// `.pem`, `.crt` and `.cer` files do. Each certificate is parsed with
/// `SecCertificateCreateWithData` and written out again as PEM, so only
/// certificates are stored. PEM blocks of other types (keys, requests) are
/// ignored; a file with no certificate is refused.
///
/// - Throws: `CertificateFileError` when `data` is empty or holds no X.509
///   certificate.
func certificateFileToPem(_ data: Data) throws -> String {
    let text = String(data: data, encoding: .utf8)
    if data.isEmpty
        || text?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == true
    {
        throw CertificateFileError.empty
    }

    let certificates: [SecCertificate]
    if let text, text.contains("-----BEGIN ") {
        certificates = try pemCertificateBlocks(text).map { der in
            guard let certificate = SecCertificateCreateWithData(nil, der as CFData) else {
                throw CertificateFileError.notACertificate
            }
            return certificate
        }
    } else if let certificate = SecCertificateCreateWithData(nil, data as CFData) {
        certificates = [certificate]
    } else {
        certificates = []
    }
    if certificates.isEmpty {
        throw CertificateFileError.notACertificate
    }

    return certificates.map { certificate in
        let base64 = (SecCertificateCopyData(certificate) as Data)
            .base64EncodedString(options: [.lineLength64Characters, .endLineWithLineFeed])
        return "-----BEGIN CERTIFICATE-----\n\(base64)\n-----END CERTIFICATE-----\n"
    }.joined()
}

/// The DER bytes of each `CERTIFICATE` block in `pem`.
///
/// - Throws: `CertificateFileError.notACertificate` when a block is not valid
///   base64.
private func pemCertificateBlocks(_ pem: String) throws -> [Data] {
    let pattern = "-----BEGIN CERTIFICATE-----(.*?)-----END CERTIFICATE-----"
    let regex = try NSRegularExpression(
        pattern: pattern, options: [.dotMatchesLineSeparators])
    let range = NSRange(pem.startIndex..., in: pem)
    return try regex.matches(in: pem, range: range).map { match in
        guard let bodyRange = Range(match.range(at: 1), in: pem),
            let der = Data(
                base64Encoded: pem[bodyRange].filter { !$0.isWhitespace },
                options: [])
        else {
            throw CertificateFileError.notACertificate
        }
        return der
    }
}
