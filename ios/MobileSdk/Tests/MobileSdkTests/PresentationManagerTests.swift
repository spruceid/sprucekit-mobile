import CryptoKit
import SpruceIDMobileSdkRs
import XCTest

@testable import MobileSdk

final class PresentationManagerTests: XCTestCase {
    /// For the tests that let the engagement timeout fire, or check that it doesn't. Every step before that has to fit
    /// in it, also on a slow runner.
    private static let engagementTimeout: TimeInterval = 3
    private static let guardThatTimesOut = PreSessionGuard(engagementTimeout: engagementTimeout)
    /// Limit for an event that has to happen. A wait ends as soon as the event arrives, so this only has to be longer
    /// than a slow runner needs.
    private static let eventTimeout: TimeInterval = 30

    func testTerminateWhileConnectedSignalsEndAndNotifies() throws {
        let session = try connectedSession()

        let dismissed = session.delegate.expect(.requestDismissed)
        session.wrapper.terminate(notify: true)
        wait(for: [dismissed], timeout: Self.eventTimeout)

        XCTAssertEqual(session.transport.signalEndCount, 1)
        XCTAssertEqual(session.delegate.states.filter { $0 == .requestDismissed }.count, 1)
    }

    func testTerminateWhileConnectingNotifies() throws {
        let session = try connectingSession()

        let dismissed = session.delegate.expect(.requestDismissed)
        session.wrapper.terminate(notify: true)
        wait(for: [dismissed], timeout: Self.eventTimeout)
    }

    /// The transport holds the wrapper, like the BLE managers do, so only terminating the session breaks the cycle.
    func testTerminateReleasesSession() throws {
        weak var weakWrapper: MdocProximityPresentationManager.DelegateWrapper?
        weak var weakTransport: FakeTransport?
        try autoreleasepool {
            let session = try connectedSession()
            weakWrapper = session.wrapper
            weakTransport = session.transport
            let dismissed = session.delegate.expect(.requestDismissed)
            session.wrapper.terminate(notify: true)
            wait(for: [dismissed], timeout: Self.eventTimeout)
        }

        let released = expectation(description: "session released")
        DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(1500)) {
            if weakWrapper == nil && weakTransport == nil { released.fulfill() }
        }
        wait(for: [released], timeout: Self.eventTimeout)
    }

    func testSilencedSessionDoesNotNotify() throws {
        let session = try connectedSession()

        let anyState = session.delegate.expectAny()
        anyState.isInverted = true
        session.wrapper.terminate(notify: false)
        session.transport.callback?.required(action: .turnOnBluetooth)
        wait(for: [anyState], timeout: 0.5)

        XCTAssertEqual(session.transport.signalEndCount, 1)
    }

    func testReaderDisconnectAfterTerminateIsIgnored() throws {
        let session = try connectedSession()
        let dismissed = session.delegate.expect(.requestDismissed)
        session.wrapper.terminate(notify: true)
        wait(for: [dismissed], timeout: Self.eventTimeout)

        let anyState = session.delegate.expectAny()
        anyState.isInverted = true
        session.wrapper.centralDidUpdate(state: .disconnected)
        session.wrapper.centralDidUpdate(state: .error)
        wait(for: [anyState], timeout: 0.5)
    }

    // MARK: - Peripheral server mode: centrals that fail before the session is established

    /// A stray central sends garbage after State 0x01: it is dropped, and the real reader then succeeds.
    func testStrayCentralIsDroppedAndTheRealReaderSucceeds() throws {
        let session = try peripheralConnectingSession()
        try peripheralConnect(session)

        let dropped = session.delegate.expectDrop()
        let connectingAgain = session.delegate.expect { if case .connecting = $0 { true } else { false } }
        session.transport.deliver(Data([0xDE, 0xAD]))
        wait(for: [dropped, connectingAgain], timeout: Self.eventTimeout)

        XCTAssertEqual(session.transport.dropCount, 1)
        XCTAssertEqual(session.delegate.drops.map(\.count), [1])
        XCTAssertFalse(session.delegate.states.contains(.error))

        try peripheralConnect(session)
        let received = session.delegate.expect { if case .receivedRequest = $0 { true } else { false } }
        session.transport.deliver(try readerRequest(session))
        wait(for: [received], timeout: Self.eventTimeout)

        XCTAssertEqual(session.transport.dropCount, 1)
        XCTAssertTrue(session.delegate.failures.isEmpty)
    }

    /// The third failed attempt ends the session with a reason.
    func testThirdFailedAttemptEndsTheSession() throws {
        let session = try peripheralConnectingSession()
        for _ in 0 ..< 2 {
            try peripheralConnect(session)
            let dropped = session.delegate.expectDrop()
            session.transport.deliver(Data([0x00]))
            wait(for: [dropped], timeout: Self.eventTimeout)
        }

        try peripheralConnect(session)
        let failed = session.delegate.expect(.error)
        session.transport.deliver(Data([0x00]))
        wait(for: [failed], timeout: Self.eventTimeout)

        XCTAssertEqual(session.transport.dropCount, 2)
        XCTAssertEqual(session.delegate.failures.count, 1)
        XCTAssertTrue(session.delegate.failures[0].contains("3 failed attempts"), session.delegate.failures[0])
    }

    /// A central that writes State 0x01 and then State 0x02 is dropped; the session is not over.
    func testEndBeforeTheSessionDropsTheCentral() throws {
        let session = try peripheralConnectingSession()
        try peripheralConnect(session)

        let dropped = session.delegate.expectDrop()
        session.wrapper.peripheralDidUpdate(state: .disconnected)
        wait(for: [dropped], timeout: Self.eventTimeout)

        XCTAssertEqual(session.transport.dropCount, 1)
        XCTAssertFalse(session.delegate.states.contains(.readerDisconnected))
    }

    /// A central that goes away (unsubscribes) before the session is established is dropped.
    func testCentralLostBeforeTheSessionIsDropped() throws {
        let session = try peripheralConnectingSession()
        try peripheralConnect(session)

        let dropped = session.delegate.expectDrop()
        session.wrapper.peripheralDidUpdate(state: .centralLost)
        wait(for: [dropped], timeout: Self.eventTimeout)

        XCTAssertTrue(session.delegate.drops[0].reason.contains("went away"))
    }

    /// No session within the engagement timeout: the session ends with a reason.
    func testEngagementTimeoutEndsTheSession() throws {
        let session = try peripheralConnectingSession(preSession: Self.guardThatTimesOut)
        try peripheralConnect(session)

        let failed = session.delegate.expect(.error)
        wait(for: [failed], timeout: Self.eventTimeout)

        XCTAssertTrue(session.delegate.failures[0].contains("No session was established"))
    }

    /// The engagement timeout stops once the session is established.
    func testEstablishedSessionDoesNotTimeOut() throws {
        let session = try peripheralConnectingSession(preSession: Self.guardThatTimesOut)
        let request = try readerRequest(session)
        try peripheralConnect(session)
        let received = session.delegate.expect { if case .receivedRequest = $0 { true } else { false } }
        session.transport.deliver(request)
        wait(for: [received], timeout: Self.eventTimeout)

        let failed = session.delegate.expect(.error)
        failed.isInverted = true
        wait(for: [failed], timeout: Self.engagementTimeout + 1)
    }

    /// After the session is established, errors end it (ISO/IEC 18013-5 9.1.1.4) and a lost connection is not a drop.
    func testFailureAfterTheSessionIsEstablishedEndsIt() throws {
        let session = try peripheralConnectingSession()
        try peripheralConnect(session)
        let received = session.delegate.expect { if case .receivedRequest = $0 { true } else { false } }
        session.transport.deliver(try readerRequest(session))
        wait(for: [received], timeout: Self.eventTimeout)

        let failed = session.delegate.expect(.error)
        session.transport.deliver(Data([0x00]))
        wait(for: [failed], timeout: Self.eventTimeout)

        XCTAssertEqual(session.transport.dropCount, 0)
        XCTAssertTrue(session.delegate.drops.isEmpty)
    }

    func testDisconnectAfterTheSessionIsEstablishedIsNotADrop() throws {
        let session = try peripheralConnectingSession()
        try peripheralConnect(session)
        let received = session.delegate.expect { if case .receivedRequest = $0 { true } else { false } }
        session.transport.deliver(try readerRequest(session))
        wait(for: [received], timeout: Self.eventTimeout)

        let disconnected = session.delegate.expect(.readerDisconnected)
        session.wrapper.peripheralDidUpdate(state: .disconnected)
        wait(for: [disconnected], timeout: Self.eventTimeout)

        XCTAssertEqual(session.transport.dropCount, 0)
    }

    // MARK: - Dual mode: a stray on the peripheral server, the real reader on the central client

    /// The stray is dropped, then the real reader connects through the central client and its request is handled.
    func testDualModeReaderConnectsAfterTheStrayIsDropped() throws {
        let session = try dualConnectingSession()
        try peripheralConnect(session.wrapper, session.delegate)

        let dropped = session.delegate.expectDrop()
        let connectingAgain = session.delegate.expect { if case .connecting = $0 { true } else { false } }
        session.peripheral.deliver(Data([0xDE, 0xAD]))
        wait(for: [dropped, connectingAgain], timeout: Self.eventTimeout)

        let connected = session.delegate.expect(.connected)
        session.wrapper.centralDidUpdate(state: .connected)
        wait(for: [connected], timeout: Self.eventTimeout)

        let received = session.delegate.expect { if case .receivedRequest = $0 { true } else { false } }
        session.central.deliver(try readerRequest(session.delegate))
        wait(for: [received], timeout: Self.eventTimeout)

        try assertRespondsOnTheCentralClient(session)
    }

    /// The real reader connects through the central client while the stray on the peripheral server is still
    /// pre-session: the reader goes on, and the stray can no longer change the session.
    func testDualModeReaderConnectsWhileTheStrayIsPreSession() throws {
        let session = try dualConnectingSession()
        try peripheralConnect(session.wrapper, session.delegate)

        let connectedCount = session.delegate.states.filter { $0 == .connected }.count
        session.wrapper.centralDidUpdate(state: .connected)
        let received = session.delegate.expect { if case .receivedRequest = $0 { true } else { false } }
        session.central.deliver(try readerRequest(session.delegate))
        wait(for: [received], timeout: Self.eventTimeout)
        XCTAssertEqual(session.delegate.states.filter { $0 == .connected }.count, connectedCount + 1)

        // The stray's late garbage and disconnect.
        let anyState = session.delegate.expectAny()
        anyState.isInverted = true
        session.peripheral.deliver(Data([0xDE, 0xAD]))
        session.wrapper.peripheralDidUpdate(state: .disconnected)
        wait(for: [anyState], timeout: 0.5)
        XCTAssertTrue(session.delegate.failures.isEmpty)

        try assertRespondsOnTheCentralClient(session)
    }

    /// The central client takes over from a pre-session central on the peripheral server: the session lets go of
    /// the peripheral server transport, so it is deinitialized (a `PeripheralManager` then sends State `0x02` and
    /// stops advertising).
    func testDualModeTakeoverReleasesThePeripheralServer() throws {
        let mdoc = try generateTestMdl(keyManager: InMemoryKeyStore(), keyAlias: "test")
        let delegate = RecordingDelegate()
        let wrapper = MdocProximityPresentationManager.DelegateWrapper(
            delegate: delegate,
            mdoc: mdoc,
            engagement: .QRCode
        )
        let central = FakeTransport()
        central.callback = wrapper.callback(for: .centralClient)
        weak var released: FakeTransport?
        do {
            let peripheral = FakeTransport()
            peripheral.callback = wrapper.callback(for: .peripheralServer)
            released = peripheral
            wrapper.set(bleCentral: central)
            wrapper.set(blePeripheral: peripheral)
        }
        wrapper.ready()
        let connecting = delegate.expect { if case .connecting = $0 { true } else { false } }
        wrapper.centralDidUpdate(state: .scanning(CentralClientDetails(serviceUuid: UUID().uuidString)))
        wrapper.peripheralDidUpdate(state: .ready(PeripheralServerDetails(
            serviceUuid: UUID().uuidString,
            bleDeviceAddress: nil
        )))
        wait(for: [connecting], timeout: Self.eventTimeout)
        try peripheralConnect(wrapper, delegate)
        XCTAssertNotNil(released)

        let connected = delegate.expect(.connected)
        wrapper.centralDidUpdate(state: .connected)
        wait(for: [connected], timeout: Self.eventTimeout)
        XCTAssertNil(released)
    }

    /// The central client takes over from a pre-session central on the peripheral server, and no request comes: the
    /// engagement timeout still ends the session, says why, and releases the transports.
    func testDualModeTakeoverKeepsTheEngagementTimeout() throws {
        let mdoc = try generateTestMdl(keyManager: InMemoryKeyStore(), keyAlias: "test")
        let delegate = RecordingDelegate()
        let wrapper = MdocProximityPresentationManager.DelegateWrapper(
            delegate: delegate,
            mdoc: mdoc,
            engagement: .QRCode,
            preSessionGuard: Self.guardThatTimesOut
        )
        weak var releasedCentral: FakeTransport?
        weak var releasedPeripheral: FakeTransport?
        do {
            let central = FakeTransport()
            let peripheral = FakeTransport()
            central.callback = wrapper.callback(for: .centralClient)
            peripheral.callback = wrapper.callback(for: .peripheralServer)
            releasedCentral = central
            releasedPeripheral = peripheral
            wrapper.set(bleCentral: central)
            wrapper.set(blePeripheral: peripheral)
        }
        wrapper.ready()
        let connecting = delegate.expect { if case .connecting = $0 { true } else { false } }
        wrapper.centralDidUpdate(state: .scanning(CentralClientDetails(serviceUuid: UUID().uuidString)))
        wrapper.peripheralDidUpdate(state: .ready(PeripheralServerDetails(
            serviceUuid: UUID().uuidString,
            bleDeviceAddress: nil
        )))
        wait(for: [connecting], timeout: Self.eventTimeout)
        try peripheralConnect(wrapper, delegate)

        let failed = delegate.expect(.error)
        wrapper.centralDidUpdate(state: .connected)
        wait(for: [failed], timeout: Self.eventTimeout)

        XCTAssertTrue(delegate.failures.first?.contains("No session was established") == true)
        XCTAssertNil(releasedCentral)
        XCTAssertNil(releasedPeripheral)
    }

    /// The central client takes over and its reader disconnects before a request: that ends the session, and the
    /// engagement timeout does not report a second end.
    func testDualModeDisconnectAfterTheTakeoverStopsTheEngagementTimeout() throws {
        let session = try dualConnectingSession(preSession: Self.guardThatTimesOut)
        try peripheralConnect(session.wrapper, session.delegate)
        session.wrapper.centralDidUpdate(state: .connected)
        let disconnected = session.delegate.expect(.readerDisconnected)
        session.wrapper.centralDidUpdate(state: .disconnected)
        wait(for: [disconnected], timeout: Self.eventTimeout)

        let failed = session.delegate.expect(.error)
        failed.isInverted = true
        wait(for: [failed], timeout: Self.engagementTimeout + 1)
        XCTAssertTrue(session.delegate.failures.isEmpty)
    }

    /// The stray is dropped, the reader connects through the central client, and no request comes: the engagement
    /// timeout started by the stray still ends the session.
    func testDualModeCentralClientAfterADropKeepsTheEngagementTimeout() throws {
        let session = try dualConnectingSession(preSession: Self.guardThatTimesOut)
        try peripheralConnect(session.wrapper, session.delegate)
        let dropped = session.delegate.expectDrop()
        session.peripheral.deliver(Data([0xDE, 0xAD]))
        wait(for: [dropped], timeout: Self.eventTimeout)

        let failed = session.delegate.expect(.error)
        session.wrapper.centralDidUpdate(state: .connected)
        wait(for: [failed], timeout: Self.eventTimeout)

        XCTAssertTrue(session.delegate.failures.first?.contains("No session was established") == true)
    }

    /// The central client takes over and its reader's request is accepted: the engagement timeout stops.
    func testDualModeRequestOnTheCentralClientStopsTheEngagementTimeout() throws {
        let session = try dualConnectingSession(preSession: Self.guardThatTimesOut)
        let request = try readerRequest(session.delegate)
        try peripheralConnect(session.wrapper, session.delegate)
        session.wrapper.centralDidUpdate(state: .connected)
        let received = session.delegate.expect { if case .receivedRequest = $0 { true } else { false } }
        session.central.deliver(request)
        wait(for: [received], timeout: Self.eventTimeout)

        let failed = session.delegate.expect(.error)
        failed.isInverted = true
        wait(for: [failed], timeout: Self.engagementTimeout + 1)
        XCTAssertTrue(session.delegate.failures.isEmpty)
    }

    /// The central client fails while a central on the peripheral server is pre-session: only the central client is
    /// given up. The stray is then dropped and the peripheral server waits for the reader.
    func testDualModeCentralClientFailureKeepsThePeripheralServer() throws {
        let session = try dualConnectingSession()
        try peripheralConnect(session.wrapper, session.delegate)

        let anyState = session.delegate.expectAny()
        anyState.isInverted = true
        session.wrapper.centralDidUpdate(state: .error)
        wait(for: [anyState], timeout: 0.5)

        let dropped = session.delegate.expectDrop()
        let connectingAgain = session.delegate.expect { if case .connecting = $0 { true } else { false } }
        session.peripheral.deliver(Data([0xDE, 0xAD]))
        wait(for: [dropped, connectingAgain], timeout: Self.eventTimeout)

        // The released central client no longer counts.
        let noConnect = session.delegate.expect(.connected)
        noConnect.isInverted = true
        session.wrapper.centralDidUpdate(state: .connected)
        wait(for: [noConnect], timeout: 0.5)

        let received = session.delegate.expect { if case .receivedRequest = $0 { true } else { false } }
        try peripheralConnect(session.wrapper, session.delegate)
        session.peripheral.deliver(try readerRequest(session.delegate))
        wait(for: [received], timeout: Self.eventTimeout)
    }

    /// Established via the central client: late updates and messages from the peripheral server change nothing.
    func testDualModeEstablishedViaCentralClientIgnoresThePeripheralServer() throws {
        let session = try dualConnectingSession()
        let connected = session.delegate.expect(.connected)
        session.wrapper.centralDidUpdate(state: .connected)
        wait(for: [connected], timeout: Self.eventTimeout)
        let received = session.delegate.expect { if case .receivedRequest = $0 { true } else { false } }
        session.central.deliver(try readerRequest(session.delegate))
        wait(for: [received], timeout: Self.eventTimeout)

        let anyState = session.delegate.expectAny()
        anyState.isInverted = true
        session.wrapper.peripheralDidUpdate(state: .connected)
        session.peripheral.deliver(Data([0xDE, 0xAD]))
        session.wrapper.peripheralDidUpdate(state: .centralLost)
        session.wrapper.peripheralDidUpdate(state: .disconnected)
        session.wrapper.peripheralDidUpdate(state: .error)
        wait(for: [anyState], timeout: 0.5)
        XCTAssertTrue(session.delegate.drops.isEmpty)
        XCTAssertEqual(session.peripheral.dropCount, 0)

        try assertRespondsOnTheCentralClient(session)
    }

    /// Established via the peripheral server: late updates and messages from the central client change nothing.
    func testDualModeEstablishedViaPeripheralServerIgnoresTheCentralClient() throws {
        let session = try dualConnectingSession()
        try peripheralConnect(session.wrapper, session.delegate)
        let received = session.delegate.expect { if case .receivedRequest = $0 { true } else { false } }
        session.peripheral.deliver(try readerRequest(session.delegate))
        wait(for: [received], timeout: Self.eventTimeout)

        let anyState = session.delegate.expectAny()
        anyState.isInverted = true
        session.wrapper.centralDidUpdate(state: .connected)
        session.central.deliver(Data([0xDE, 0xAD]))
        session.wrapper.centralDidUpdate(state: .disconnected)
        session.wrapper.centralDidUpdate(state: .error)
        wait(for: [anyState], timeout: 0.5)

        let dismissed = session.delegate.expect(.requestDismissed)
        session.wrapper.terminate(notify: true)
        wait(for: [dismissed], timeout: Self.eventTimeout)
        XCTAssertEqual(session.peripheral.signalEndCount, 1)
        XCTAssertEqual(session.central.signalEndCount, 0)
    }

    // MARK: - Session setup

    /// A reader trust anchor that does not parse ends the session, and the delegate is told why.
    func testUnreadableReaderTrustAnchorSaysWhy() throws {
        let mdoc = try generateTestMdl(keyManager: InMemoryKeyStore(), keyAlias: "test")
        let delegate = RecordingDelegate()
        let wrapper = MdocProximityPresentationManager.DelegateWrapper(
            delegate: delegate,
            mdoc: mdoc,
            engagement: .QRCode,
            readerTrustAnchors: ["not a certificate"]
        )
        let transport = FakeTransport()
        transport.callback = wrapper.callback(for: .centralClient)
        wrapper.set(bleCentral: transport)
        wrapper.ready()

        let failed = delegate.expect(.error)
        wrapper.centralDidUpdate(state: .scanning(CentralClientDetails(serviceUuid: UUID().uuidString)))
        wait(for: [failed], timeout: Self.eventTimeout)

        XCTAssertEqual(delegate.failures.count, 1)
        XCTAssertTrue(delegate.failures.first?.contains("reader trust anchor") == true, "\(delegate.failures)")
    }

    // MARK: - Helpers

    private struct DualSession {
        let wrapper: MdocProximityPresentationManager.DelegateWrapper
        let delegate: RecordingDelegate
        let central: FakeTransport
        let peripheral: FakeTransport
    }

    /// Both transports are ready (the QR offers both BLE modes).
    private func dualConnectingSession(preSession: PreSessionGuard = PreSessionGuard()) throws -> DualSession {
        let mdoc = try generateTestMdl(keyManager: InMemoryKeyStore(), keyAlias: "test")
        let delegate = RecordingDelegate()
        let wrapper = MdocProximityPresentationManager.DelegateWrapper(
            delegate: delegate,
            mdoc: mdoc,
            engagement: .QRCode,
            preSessionGuard: preSession
        )
        let central = FakeTransport()
        let peripheral = FakeTransport()
        central.callback = wrapper.callback(for: .centralClient)
        peripheral.callback = wrapper.callback(for: .peripheralServer)
        wrapper.set(bleCentral: central)
        wrapper.set(blePeripheral: peripheral)
        wrapper.ready()

        let connecting = delegate.expect { if case .connecting = $0 { true } else { false } }
        wrapper.centralDidUpdate(state: .scanning(CentralClientDetails(serviceUuid: UUID().uuidString)))
        wrapper.peripheralDidUpdate(state: .ready(PeripheralServerDetails(
            serviceUuid: UUID().uuidString,
            bleDeviceAddress: nil
        )))
        wait(for: [connecting], timeout: Self.eventTimeout)
        return DualSession(wrapper: wrapper, delegate: delegate, central: central, peripheral: peripheral)
    }

    /// The session talks to the central-client reader: ending it signals the end there, not on the peripheral.
    private func assertRespondsOnTheCentralClient(_ session: DualSession) throws {
        let dismissed = session.delegate.expect(.requestDismissed)
        session.wrapper.terminate(notify: true)
        wait(for: [dismissed], timeout: Self.eventTimeout)
        XCTAssertEqual(session.central.signalEndCount, 1)
        XCTAssertEqual(session.peripheral.signalEndCount, 0)
    }

    private func peripheralConnect(
        _ wrapper: MdocProximityPresentationManager.DelegateWrapper,
        _ delegate: RecordingDelegate
    ) throws {
        let connected = delegate.expect(.connected)
        wrapper.peripheralDidUpdate(state: .connected)
        wait(for: [connected], timeout: Self.eventTimeout)
    }

    private struct Session {
        let wrapper: MdocProximityPresentationManager.DelegateWrapper
        let delegate: RecordingDelegate
        let transport: FakeTransport
    }

    private func connectingSession() throws -> Session {
        let mdoc = try generateTestMdl(keyManager: InMemoryKeyStore(), keyAlias: "test")
        let delegate = RecordingDelegate()
        let wrapper = MdocProximityPresentationManager.DelegateWrapper(
            delegate: delegate,
            mdoc: mdoc,
            engagement: .QRCode
        )
        let transport = FakeTransport()
        transport.callback = wrapper.callback(for: .centralClient)
        wrapper.set(bleCentral: transport)
        wrapper.ready()

        let connecting = delegate.expect { if case .connecting = $0 { true } else { false } }
        wrapper.centralDidUpdate(state: .scanning(CentralClientDetails(serviceUuid: UUID().uuidString)))
        wait(for: [connecting], timeout: Self.eventTimeout)
        return Session(wrapper: wrapper, delegate: delegate, transport: transport)
    }

    private func peripheralConnectingSession(preSession: PreSessionGuard = PreSessionGuard()) throws -> Session {
        let mdoc = try generateTestMdl(keyManager: InMemoryKeyStore(), keyAlias: "test")
        let delegate = RecordingDelegate()
        let wrapper = MdocProximityPresentationManager.DelegateWrapper(
            delegate: delegate,
            mdoc: mdoc,
            engagement: .QRCode,
            preSessionGuard: preSession
        )
        let transport = FakeTransport()
        transport.callback = wrapper.callback(for: .peripheralServer)
        wrapper.set(blePeripheral: transport)
        wrapper.ready()

        let connecting = delegate.expect { if case .connecting = $0 { true } else { false } }
        wrapper.peripheralDidUpdate(state: .ready(PeripheralServerDetails(
            serviceUuid: UUID().uuidString,
            bleDeviceAddress: nil
        )))
        wait(for: [connecting], timeout: Self.eventTimeout)
        return Session(wrapper: wrapper, delegate: delegate, transport: transport)
    }

    /// A central writes State 0x01 to the peripheral.
    private func peripheralConnect(_ session: Session) throws {
        let connected = session.delegate.expect(.connected)
        session.wrapper.peripheralDidUpdate(state: .connected)
        wait(for: [connected], timeout: Self.eventTimeout)
    }

    /// The SessionEstablishment a real reader sends after scanning the session's QR code.
    private func readerRequest(_ session: Session) throws -> Data {
        try readerRequest(session.delegate)
    }

    private func readerRequest(_ delegate: RecordingDelegate) throws -> Data {
        let qrPayload = delegate.states.compactMap { state -> Data? in
            if case let .connecting(qrPayload: data) = state { data } else { nil }
        }.last
        let qrCode = try XCTUnwrap(qrPayload.flatMap { String(data: $0, encoding: .ascii) })
        let reader = try establishSession(
            handover: ReaderHandover.newQr(qr: qrCode),
            requestedItems: ["org.iso.18013.5.1.mDL": ["org.iso.18013.5.1": ["given_name": false]]],
            trustAnchorRegistry: nil
        )
        return reader.request
    }

    private func connectedSession() throws -> Session {
        let session = try connectingSession()
        let connected = session.delegate.expect(.connected)
        session.wrapper.centralDidUpdate(state: .connected)
        wait(for: [connected], timeout: Self.eventTimeout)
        return session
    }
}

private final class FakeTransport: Transport {
    /// Held strongly, like the BLE managers hold their participant.
    var callback: TransportCallback?
    private(set) var signalEndCount = 0
    private(set) var dropCount = 0

    func send(message _: Data) -> Bool { true }

    func signalEnd() { signalEndCount += 1 }

    func dropCentral() { dropCount += 1 }

    /// A message arrives from the transport.
    func deliver(_ message: Data) { callback?.received(message: message) }
}

private final class RecordingDelegate: MdocProximityPresentationManager.Delegate {
    private typealias Matcher = (MdocProximityPresentationManager.State) -> Bool
    private typealias Waiter = (expectation: XCTestExpectation, matches: Matcher)

    private let lock = NSLock()
    private var recorded: [MdocProximityPresentationManager.State] = []
    private var waiters: [Waiter] = []
    private var recordedDrops: [(count: Int, reason: String)] = []
    private var recordedFailures: [String] = []
    private var dropWaiters: [XCTestExpectation] = []

    var drops: [(count: Int, reason: String)] {
        lock.lock()
        defer { lock.unlock() }
        return recordedDrops
    }

    var failures: [String] {
        lock.lock()
        defer { lock.unlock() }
        return recordedFailures
    }

    func expectDrop() -> XCTestExpectation {
        let expectation = XCTestExpectation(description: "central dropped")
        lock.lock()
        dropWaiters.append(expectation)
        lock.unlock()
        return expectation
    }

    func centralDropped(count: Int, reason: String) {
        lock.lock()
        recordedDrops.append((count, reason))
        let waiting = dropWaiters
        dropWaiters.removeAll()
        lock.unlock()
        waiting.forEach { $0.fulfill() }
    }

    func sessionFailed(reason: String) {
        lock.lock()
        recordedFailures.append(reason)
        lock.unlock()
    }

    var states: [MdocProximityPresentationManager.State] {
        lock.lock()
        defer { lock.unlock() }
        return recorded
    }

    func expect(_ state: MdocProximityPresentationManager.State) -> XCTestExpectation {
        expect { $0 == state }
    }

    func expectAny() -> XCTestExpectation {
        expect { _ in true }
    }

    func expect(where matches: @escaping (MdocProximityPresentationManager.State) -> Bool) -> XCTestExpectation {
        let expectation = XCTestExpectation(description: "delegate state")
        lock.lock()
        waiters.append((expectation, matches))
        lock.unlock()
        return expectation
    }

    func connectionState(changedTo state: MdocProximityPresentationManager.State) {
        lock.lock()
        recorded.append(state)
        let matched = waiters.filter { $0.matches(state) }
        waiters.removeAll { $0.matches(state) }
        lock.unlock()
        matched.forEach { $0.expectation.fulfill() }
    }
}

private final class InMemoryKeyStore: KeyStore, @unchecked Sendable {
    private let key = InMemorySigningKey()

    func getSigningKey(alias _: KeyAlias) throws -> SigningKey { key }
}

private final class InMemorySigningKey: SigningKey, @unchecked Sendable {
    private let privateKey = P256.Signing.PrivateKey()

    func jwk() throws -> String {
        // x963 representation: 0x04 || x || y
        let point = privateKey.publicKey.x963Representation
        let xCoordinate = base64url(point[1..<33])
        let yCoordinate = base64url(point[33..<65])
        return #"{"kty":"EC","crv":"P-256","x":"\#(xCoordinate)","y":"\#(yCoordinate)"}"#
    }

    func sign(payload: Data) throws -> Data {
        try privateKey.signature(for: payload).rawRepresentation
    }

    private func base64url(_ data: Data) -> String {
        data.base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }
}
