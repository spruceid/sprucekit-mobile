import Flutter
import SpruceIDMobileSdkRs
import UIKit
import XCTest

@testable import sprucekit_mobile

/// The reader fields that the mDL presentation adapter sends to Dart.
class MdlPresentationAdapterReaderTests: XCTestCase {

  func testAVerifiedReaderIsReportedWithItsName() {
    let reader = MdlPresentationAdapter.readerFields(
      ReaderAuthentication(status: .valid, commonName: "Test Reader", errors: nil)
    )

    XCTAssertEqual(reader.status, .valid)
    XCTAssertEqual(reader.name, "Test Reader")
    XCTAssertNil(reader.errors)
  }

  /// "Unknown Reader" is the SDK's display fallback, not a name to pass on to Dart.
  func testAnUncheckedReaderIsReportedWithoutAName() {
    let reader = MdlPresentationAdapter.readerFields(
      ReaderAuthentication(
        status: .unchecked,
        commonName: nil,
        errors: "org.iso.18013.5.1.mDL: no reader trust anchors were configured"
      )
    )

    XCTAssertEqual(reader.status, .unchecked)
    XCTAssertNil(reader.name)
    XCTAssertEqual(reader.errors, "org.iso.18013.5.1.mDL: no reader trust anchors were configured")
  }

  func testAnInvalidReaderIsReportedWithoutAName() {
    let reader = MdlPresentationAdapter.readerFields(
      ReaderAuthentication(
        status: .invalid,
        commonName: nil,
        errors: "org.iso.18013.5.1.mDL: untrusted chain"
      )
    )

    XCTAssertEqual(reader.status, .invalid)
    XCTAssertNil(reader.name)
    XCTAssertEqual(reader.errors, "org.iso.18013.5.1.mDL: untrusted chain")
  }

  /// A valid outcome can have no name, when two requests for the presented doc type are signed
  /// by different readers.
  func testAVerifiedReaderWithoutANameIsReportedWithoutOne() {
    let reader = MdlPresentationAdapter.readerFields(
      ReaderAuthentication(status: .valid, commonName: nil, errors: nil)
    )

    XCTAssertEqual(reader.status, .valid)
    XCTAssertNil(reader.name)
  }

  func testAMissingOutcomeIsUnchecked() {
    let reader = MdlPresentationAdapter.readerFields(nil)

    XCTAssertEqual(reader.status, .unchecked)
    XCTAssertNil(reader.name)
    XCTAssertNil(reader.errors)
  }

  /// The session parses the anchors only once Bluetooth is ready, after the initialize call
  /// returned, so the adapter checks them first.
  func testAMalformedReaderTrustAnchorFailsTheStart() {
    XCTAssertNil(MdlPresentationAdapter.invalidReaderTrustAnchors(nil))
    XCTAssertNil(MdlPresentationAdapter.invalidReaderTrustAnchors([]))

    let error = MdlPresentationAdapter.invalidReaderTrustAnchors(["not a certificate"])

    XCTAssertTrue(
      error?.message.hasPrefix(
        "Invalid reader trust anchors: Could not build the reader trust anchor registry: "
      ) ?? false,
      String(describing: error?.message)
    )
  }
}
