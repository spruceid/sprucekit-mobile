import XCTest

@testable import MobileSdk

final class PreSessionGuardTests: XCTestCase {

    func testFailuresBeforeTheCapDropTheCentral() {
        var preSession = PreSessionGuard()

        XCTAssertEqual(preSession.centralFailed("one"), .dropCentral(count: 1, reason: "one"))
        XCTAssertEqual(preSession.centralFailed("two"), .dropCentral(count: 2, reason: "two"))
        XCTAssertEqual(preSession.droppedCount, 2)
        XCTAssertTrue(preSession.isWaiting)
    }

    func testThirdFailureEndsTheSession() {
        var preSession = PreSessionGuard()
        _ = preSession.centralFailed("one")
        _ = preSession.centralFailed("two")

        guard case let .endSession(message, afterEstablishment) = preSession.centralFailed("three") else {
            return XCTFail("expected the session to end")
        }
        XCTAssertFalse(afterEstablishment)
        XCTAssertTrue(message.contains("3 failed attempts"), message)
        XCTAssertTrue(message.contains("three"), message)
        XCTAssertEqual(preSession.centralFailed("four"), .alreadyEnded)
    }

    func testFailureAfterEstablishmentEndsTheSession() {
        var preSession = PreSessionGuard()
        preSession.established()

        XCTAssertEqual(preSession.centralFailed("bad"), .endSession(message: "bad", afterEstablishment: true))
        XCTAssertNil(preSession.timedOut())
    }

    func testTimeoutEndsAWaitingSessionOnce() {
        var preSession = PreSessionGuard()
        _ = preSession.centralFailed("one")

        let message = preSession.timedOut()

        XCTAssertEqual(message, "No session was established within 60 s (1 central(s) dropped)")
        XCTAssertNil(preSession.timedOut())
        XCTAssertEqual(preSession.centralFailed("late"), .alreadyEnded)
    }

    func testTimeoutDoesNotApplyAfterEstablishment() {
        var preSession = PreSessionGuard()
        preSession.established()

        XCTAssertNil(preSession.timedOut())
        XCTAssertTrue(preSession.isEstablished)
    }

    func testDefaultsMatchTheSpecBounds() {
        // ISO/IEC 18013-5 8.2.3: at least 30 s between engagement and SessionEstablishment.
        XCTAssertGreaterThanOrEqual(PreSessionGuard.defaultEngagementTimeout, 30)
        XCTAssertEqual(PreSessionGuard.defaultEngagementTimeout, 60)
        XCTAssertEqual(PreSessionGuard.defaultMaxFailures, 3)
    }
}
