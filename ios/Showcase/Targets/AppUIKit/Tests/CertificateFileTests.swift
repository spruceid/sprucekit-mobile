import Foundation
import XCTest

@testable import AppUIKit

final class CertificateFileTests: XCTestCase {
    private let prod = DEFAULT_TRUST_ANCHOR_IACA_SPRUCEID_HACI_PROD.1
    private let staging = DEFAULT_TRUST_ANCHOR_IACA_SPRUCEID_HACI_STAGING.1

    /// The DER bytes of each certificate in `pem`.
    private func der(_ pem: String) -> [Data] {
        let regex = try! NSRegularExpression(
            pattern: "-----BEGIN CERTIFICATE-----(.*?)-----END CERTIFICATE-----",
            options: [.dotMatchesLineSeparators])
        return regex.matches(in: pem, range: NSRange(pem.startIndex..., in: pem)).map {
            let body = pem[Range($0.range(at: 1), in: pem)!].filter { !$0.isWhitespace }
            return Data(base64Encoded: String(body))!
        }
    }

    private func assertRefused(
        _ data: Data, as expected: CertificateFileError, line: UInt = #line
    ) {
        XCTAssertThrowsError(try certificateFileToPem(data), line: line) { error in
            XCTAssertEqual(error as? CertificateFileError, expected, line: line)
        }
    }

    func testPemIsStoredAsPem() throws {
        let pem = try certificateFileToPem(Data(prod.utf8))
        XCTAssertEqual(der(pem), der(prod))
        XCTAssertTrue(pem.hasPrefix("-----BEGIN CERTIFICATE-----\n"))
        XCTAssertTrue(pem.hasSuffix("-----END CERTIFICATE-----\n"))
        XCTAssertFalse(pem.contains("\r"))
    }

    func testPemWithSeveralCertificatesKeepsThemAll() throws {
        let bundle = "\(prod)\n\(staging)\n"
        let pem = try certificateFileToPem(Data(bundle.utf8))
        XCTAssertEqual(der(pem).count, 2)
        XCTAssertEqual(der(pem), der(bundle))
    }

    func testDerIsConvertedToPem() throws {
        let pem = try certificateFileToPem(der(prod)[0])
        XCTAssertEqual(der(pem), der(prod))
    }

    func testTextThatIsNotACertificateIsRefused() {
        assertRefused(Data("Error reading file: no such file".utf8), as: .notACertificate)
        assertRefused(
            Data("-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n".utf8),
            as: .notACertificate)
        assertRefused(
            Data("-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n".utf8),
            as: .notACertificate)
        assertRefused(Data([0x30, 0x03, 0x02, 0x01, 0x00]), as: .notACertificate)
    }

    func testEmptyFileIsRefused() {
        assertRefused(Data(), as: .empty)
        assertRefused(Data(" \n\t".utf8), as: .empty)
    }
}
