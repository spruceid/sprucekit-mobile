import Foundation
import LocalAuthentication
import SpruceIDMobileSdkRs

/// Entrypoint to mdoc close proximity presentation.
///
/// Dropping this class or calling `.disconnect()` will ensure that the underlying transmission services are cleaned up.
public class MdocProximityPresentationManager {
    private let mdoc: Mdoc, delegate: Delegate, engagement: DeviceEngagement, transmissionModes: [TransmissionOption]
    private let readerTrustAnchors: [String]?

    private var handle: DelegateWrapper?

    /// Authentication context used to sign the response.
    ///
    /// If the mdoc's device key was generated with a `UserAuthenticationPolicy`, set this before
    /// approving the request to the policy's `makeContext()`, evaluated with the policy's
    /// `evaluationPolicy`, so the signature doesn't prompt again. When nil, the system prompts on
    /// its own for protected keys.
    public var authenticationContext: LAContext? {
        didSet { handle?.authenticationContext = authenticationContext }
    }

    // TODO: Support multiple mdocs (requires changes in isomdl).
    public init(
        mdoc: Mdoc,
        delegate: Delegate,
        engagement: DeviceEngagement = .QRCode,
        /// List of enabled Transmission modes.
        transmissionModes: [TransmissionOption] = [
            .bleMdocCentralMode(L2CAPUsage.disableL2CAP),
            .bleMdocPeripheralMode(L2CAPUsage.disableL2CAP)
        ],
        authenticationContext: LAContext? = nil,
        /// PEM-encoded reader CA certificates to authenticate the reader's request against (ISO/IEC 18013-5 9.1.4).
        /// If `nil` or empty, reader authentication is reported as unchecked.
        readerTrustAnchors: [String]? = nil
    ) {
        self.mdoc = mdoc
        self.delegate = delegate
        self.engagement = engagement
        self.transmissionModes = transmissionModes
        self.authenticationContext = authenticationContext
        self.readerTrustAnchors = readerTrustAnchors
        reset()
    }

    /// Restart the transaction from scratch using the original parameters.
    public func reset() {
        handle?.terminate(notify: false)
        handle = nil
        if transmissionModes.isEmpty {
            print("at least one transmission mode must be provided")
            delegate.connectionState(changedTo: .error)
            return
        }

        var central: CentralManager?
        var peripheral: PeripheralManager?
        let handle = DelegateWrapper(
            delegate: delegate,
            mdoc: mdoc,
            engagement: engagement,
            readerTrustAnchors: readerTrustAnchors
        )
        handle.authenticationContext = authenticationContext

        switch engagement {
        case .QRCode:
            for mode in transmissionModes {
                switch mode {
                case let .bleMdocCentralMode(l2capUsage):
                    if central != nil {
                        print("multiple .bleMdocCentralMode instances provided, ignoring all but the first")
                        break
                    }
                    central = CentralManager(mdoc: handle, l2capUsage)
                case let .bleMdocPeripheralMode(l2capUsage):
                    if peripheral != nil {
                        print("multiple .bleMdocPeripheralMode instances provided, ignoring all but the first")
                        break
                    }
                    peripheral = PeripheralManager(mdoc: handle, l2capUsage)
                }
            }
        case let .NFC(carrier):
            // NFC static handover is BLE central-client-mode only, on the UUID fixed by the handover.
            var l2capUsage: L2CAPUsage = .disableL2CAP
            var hasCentralMode = false
            for mode in transmissionModes {
                if case let .bleMdocCentralMode(usage) = mode {
                    l2capUsage = usage
                    hasCentralMode = true
                    break
                }
            }
            if !hasCentralMode {
                print("NFC engagement forces BLE mdoc central client mode; ignoring the provided transmission modes")
            }
            central = CentralManager(mdoc: handle, serviceUuid: carrier.getUuid(), l2capUsage)
        }

        handle.set(bleCentral: central)
        handle.set(blePeripheral: peripheral)
        handle.ready()

        self.handle = handle
    }

    /// Begin a graceful disconnection from the reader. The transport signals the end of the session to the reader, and
    /// the delegate is notified with `.requestDismissed`.
    public func disconnect() {
        handle?.terminate(notify: true)
        handle = nil
    }

    /// This delegate is updated to the state of the transaction.
    public protocol Delegate {
        /// The connection state has updated.
        func connectionState(changedTo: State)
    }

    /// A wrapper of the UI delegate that receives callbacks from the transport(s), and handles transport multiplexing
    /// and presentation-session-level state management.
    class DelegateWrapper: NSObject & TransportCallback {
        private let inner: Delegate
        private let mdoc: Mdoc
        private let engagement: DeviceEngagement
        private let readerTrustAnchors: [String]?
        var authenticationContext: LAContext?

        private let backgroundQueue = DispatchQueue(
            label: "com.spruceid.mobilesdk.mdoc.proximity.presentationmanager",
            qos: .userInitiated,
        )

        private var lastExternalState: State = .initializing
        /// Set when the session is replaced, so that its late state changes do not reach the delegate.
        private var silenced = false
        private var state: InternalState = .initializing(Initializing()) {
            didSet {
                let state: State
                switch self.state {
                case .initializing:
                    state = .initializing
                case let .connecting(connecting):
                    switch engagement {
                    case .QRCode:
                        do {
                            guard let data = try connecting.session.getQrHandover().data(using: .ascii) else {
                                print("failed to parse QR code")
                                self.state = .error
                                return
                            }
                            state = .connecting(qrPayload: data)
                        } catch {
                            // Should be unreachable - get_qr_handover() only returns Err if the session mutex
                            // is poisoned, which should never be able to happen.
                            print("failed to obtain QR code")
                            self.state = .error
                            return
                        }
                    case .NFC:
                        state = .connectingViaNfc
                    }
                case .connected:
                    state = .connected
                case .sentResponse:
                    state = .sentResponse
                case .requestDismissed:
                    state = .requestDismissed
                case .readerDisconnected:
                    state = .readerDisconnected
                case .error:
                    state = .error
                }
                if silenced { return }
                inner.connectionState(changedTo: state)
            }
        }

        init(delegate: Delegate, mdoc: Mdoc, engagement: DeviceEngagement, readerTrustAnchors: [String]? = nil) {
            inner = delegate
            self.mdoc = mdoc
            self.engagement = engagement
            self.readerTrustAnchors = readerTrustAnchors
            backgroundQueue.suspend()
        }

        func set(bleCentral: Transport?) {
            guard case let .initializing(initializing) = state else {
                return
            }
            initializing.bleCentral = bleCentral
        }

        func set(blePeripheral: Transport?) {
            guard case let .initializing(initializing) = state else {
                return
            }
            initializing.blePeripheral = blePeripheral
        }

        func ready() {
            backgroundQueue.resume()
            guard case let .initializing(initializing) = state else { return }
            if initializing.noTransportsLeft() {
                print("at least one transmission method must be enabled")
                state = .error
            }
        }

        func expectedIdent() -> Data? {
            switch state {
            case let .connecting(connecting):
                connecting.session.getBleIdent()
            case let .connected(connected):
                connected.session.getBleIdent()
            default:
                nil
            }
        }

        func centralDidUpdate(state: CentralManager.State) {
            backgroundQueue.async {
                switch state {
                case .initializing:
                    break
                case let .scanning(details):
                    guard case let .initializing(initializing) = self.state else { return }
                    initializing.centralDetails = details
                    if initializing.allTransportsReady() { self.setupSession(initializing) }
                case .connecting:
                    break
                case .connected:
                    guard case let .connecting(connecting) = self.state,
                          let bleCentral = connecting.bleCentral
                    else {
                        return
                    }
                    self.state = .connected(Connected(transport: bleCentral, session: connecting.session))
                case .disconnected:
                    switch self.state {
                    case .requestDismissed, .sentResponse, .readerDisconnected, .error:
                        break
                    default:
                        self.state = .readerDisconnected
                    }
                case .error:
                    switch self.state {
                    case let .connecting(connecting):
                        connecting.bleCentral = nil
                        if connecting.noTransportsLeft() { self.state = .error }
                    case .requestDismissed, .sentResponse, .readerDisconnected, .error:
                        break
                    default:
                        self.state = .error
                    }
                }
            }
        }

        func peripheralDidUpdate(state: PeripheralManager.State) {
            backgroundQueue.async {
                switch state {
                case .initializing:
                    break
                case let .ready(details):
                    guard case let .initializing(initializing) = self.state else { return }
                    initializing.peripheralDetails = details
                    if initializing.allTransportsReady() { self.setupSession(initializing) }
                case .connected:
                    guard case let .connecting(connecting) = self.state,
                          let blePeripheral = connecting.blePeripheral
                    else {
                        return
                    }
                    self.state = .connected(Connected(transport: blePeripheral, session: connecting.session))
                case .disconnected:
                    switch self.state {
                    case .requestDismissed, .sentResponse, .readerDisconnected, .error:
                        break
                    default:
                        self.state = .readerDisconnected
                    }
                case .error:
                    switch self.state {
                    case let .connecting(connecting):
                        connecting.blePeripheral = nil
                        if connecting.noTransportsLeft() { self.state = .error }
                    case .requestDismissed, .sentResponse, .readerDisconnected, .error:
                        break
                    default:
                        self.state = .error
                    }
                }
            }
        }

        func required(action: RequiredAction) {
            if silenced { return }
            inner.connectionState(changedTo: .action(required: action))
        }

        private func setupSession(_ initializing: Initializing) {
            let engagementData: DeviceEngagementData
            let peripheralServerMode: PeripheralServerDetails?
            switch engagement {
            case .QRCode:
                engagementData = .qr
                peripheralServerMode = initializing.peripheralDetails
            case let .NFC(carrier):
                engagementData = .nfc(carrier)
                peripheralServerMode = nil
            }

            let session: MdlPresentationSession
            do {
                session = try initializeMdlPresentationFromBytes(
                    mdoc: mdoc,
                    centralClientMode: initializing.centralDetails,
                    peripheralServerMode: peripheralServerMode,
                    engagement: engagementData,
                    readerTrustAnchors: readerTrustAnchors,
                )
            } catch {
                print("unexpected error preparing the session: \(error.localizedDescription)")
                state = .error
                return
            }

            state = .connecting(Connecting(
                session: session,
                bleCentral: initializing.bleCentral,
                blePeripheral: initializing.blePeripheral,
            ))
        }

        func received(bytesSoFar: Int, outOfTotalBytes: Int?) {
            guard case .connected = state else { return }
            inner.connectionState(changedTo: .receivingRequest(
                bytesSoFar: bytesSoFar,
                outOfTotalBytes: outOfTotalBytes
            ))
        }

        func received(message: Data) {
            guard case let .connected(connected) = state else { return }
            let request: [ItemsRequest]
            do {
                request = try connected.session.handleRequest(request: message)
            } catch {
                print("message parsing failed: \(error)")
                state = .error
                return
            }
            let readerName = try? connected.session.readerName()
            let readerAuthentication = try? connected.session.readerAuthentication()
            inner.connectionState(changedTo: .receivedRequest(
                request: Request(
                    items: request,
                    readerName: readerName,
                    readerAuthentication: readerAuthentication,
                    responder: self
                )
            ))
        }

        fileprivate func approve(items: [String: [String: [String]]]) {
            let authenticationContext = self.authenticationContext
            backgroundQueue.async {
                guard case let .connected(connected) = self.state else {
                    print("ignoring an approved response while in an invalid state: \(self.state)")
                    return
                }

                let payload: Data
                do {
                    payload = try connected.session.generateResponse(permittedItems: items)
                } catch {
                    print("response generation failed: \(error)")
                    self.state = .error
                    return
                }

                let signature: Data
                do {
                    signature = try KeyManager(context: authenticationContext)
                        .getSigningKey(alias: self.mdoc.keyAlias())
                        .sign(payload: payload)
                } catch {
                    print("response signing failed: \(error)")
                    self.state = .error
                    return
                }

                let response: Data
                do {
                    response = try connected.session.submitResponse(signature: signature)
                } catch {
                    print("response generation failed: \(error)")
                    self.state = .error
                    return
                }

                if !connected.transport.send(message: response) {
                    print("response sending failed")
                    self.state = .error
                }
            }
        }

        fileprivate func dismissRequest() {
            terminate(notify: true)
        }

        /// End the session. This releases the transports, which signal the end of the session to the reader.
        func terminate(notify: Bool) {
            // Set before the dispatch, so that callbacks which do not run on the background queue are also silenced.
            if !notify { silenced = true }
            backgroundQueue.async {
                switch self.state {
                case .initializing, .connecting:
                    self.state = .requestDismissed
                case let .connected(connected):
                    connected.transport.signalEnd()
                    self.state = .requestDismissed
                    // Short pause to keep the transport from being deinitialized while the reader receives the end.
                    DispatchQueue.main.asyncAfter(deadline: .now() + .seconds(1)) {
                        print("Closing connection (\(type(of: connected.transport))) after session termination")
                    }
                case .sentResponse, .requestDismissed, .readerDisconnected, .error:
                    break
                }
            }
        }

        func sent(bytesSoFar: Int, outOfTotalBytes: Int) {
            guard case .connected = state else { return }
            inner.connectionState(changedTo: .sendingResponse(
                bytesSoFar: bytesSoFar,
                outOfTotalBytes: outOfTotalBytes
            ))
        }

        func sent() {
            guard case let .connected(connected) = state else { return }
            state = .sentResponse
            // Short pause to keep the transport from being deinitialized while the reader receives the response.
            DispatchQueue.main.asyncAfter(deadline: .now() + .seconds(1)) {
                print("Closing connection (\(type(of: connected.transport))) after successful submission")
            }
        }
    }

    /// The session state. This is intended to be used to directly drive the UI.
    public enum State: Equatable {
        /// Preparing the system transport(s) to connect to the reader.
        case initializing
        /// An action must be performed by the app or user to continue.
        case action(required: RequiredAction)
        /// Attempting to establish a connection with the reader.
        case connecting(qrPayload: Data)
        /// Awaiting the reader; engagement was delivered over NFC, so there's no QR payload.
        case connectingViaNfc
        /// The reader has connected.
        case connected
        /// Receiving a request from the reader.
        case receivingRequest(bytesSoFar: Int, outOfTotalBytes: Int?)
        /// Finished receiving a request from the reader.
        case receivedRequest(request: Request)
        /// Sending the response to the reader.
        case sendingResponse(bytesSoFar: Int, outOfTotalBytes: Int)
        /// Finished sending the response to the reader.
        case sentResponse
        /// The request to share was dismissed by the user.
        case requestDismissed
        /// The reader disconnected unexpectedly.
        case readerDisconnected
        /// An unrecoverable error occurred.
        case error
    }

    /// A request for mdoc presentation from a reader.
    ///
    /// Use `approve()` to transmit the response.
    public class Request: Equatable {

        /// The requested items.
        public let items: [ItemsRequest]
        /// The reader's common name if reader authentication is `.valid`, otherwise "Unknown Reader".
        public let readerName: String?
        /// The outcome of ISO/IEC 18013-5 reader authentication for this request. Informational: the requested
        /// items are not filtered on it (ISO/IEC 18013-5 7.2.1). `.unchecked` means the reader did not sign the
        /// request or no reader trust anchors were given.
        public let readerAuthentication: ReaderAuthentication?
        private let responder: DelegateWrapper?

        fileprivate init(
            items: [ItemsRequest],
            readerName: String?,
            readerAuthentication: ReaderAuthentication?,
            responder: DelegateWrapper
        ) {
            self.items = items
            self.readerName = readerName
            self.readerAuthentication = readerAuthentication
            self.responder = responder
        }

        /// Public init for SwiftUI previews and testing
        public init(items: [ItemsRequest], readerName: String?, readerAuthentication: ReaderAuthentication? = nil) {
            self.items = items
            self.readerName = readerName
            self.readerAuthentication = readerAuthentication
            self.responder = nil
        }

        /// Approve the supplied items for sharing with the reader.
        ///
        /// The nested dictionaries are structured as follows: `doctype -> namespace -> element identifier`.
        public consuming func approve(items: [String: [String: [String]]]) {
            responder?.approve(items: items)
        }

        /// Dismiss the request.
        public consuming func dismiss() {
            responder?.dismissRequest()
        }

        public static func == (lhs: Request, rhs: Request) -> Bool {
            lhs.items == rhs.items && lhs.readerName == rhs.readerName
                && lhs.readerAuthentication == rhs.readerAuthentication
        }
    }

    private enum InternalState {
        /// Preparing the system transport(s) to connect to the reader.
        case initializing(Initializing)
        /// Attempting to establish a connection with the reader.
        case connecting(Connecting)
        /// The reader has connected.
        case connected(Connected)
        /// Finished sending the response to the reader.
        case sentResponse
        /// The request to share was dismissed by the user.
        case requestDismissed
        /// The reader disconnected unexpectedly.
        case readerDisconnected
        /// An unrecoverable error occurred.
        case error
    }

    private class Initializing {
        var bleCentral: Transport?
        var centralDetails: CentralClientDetails?
        var blePeripheral: Transport?
        var peripheralDetails: PeripheralServerDetails?

        func all() -> [Transport] {
            [bleCentral, blePeripheral].compactMap { $0 }
        }

        func allTransportsReady() -> Bool {
            if bleCentral != nil && centralDetails == nil {
                return false
            }
            if blePeripheral != nil && peripheralDetails == nil {
                return false
            }
            return true
        }

        func noTransportsLeft() -> Bool {
            bleCentral == nil && blePeripheral == nil
        }
    }

    private class Connecting {
        let session: MdlPresentationSession
        var bleCentral: Transport?
        var blePeripheral: Transport?

        init(session: MdlPresentationSession, bleCentral: Transport?, blePeripheral: Transport?) {
            self.session = session
            self.bleCentral = bleCentral
            self.blePeripheral = blePeripheral
        }

        func noTransportsLeft() -> Bool {
            bleCentral == nil && blePeripheral == nil
        }
    }

    private class Connected {
        let transport: Transport
        let session: MdlPresentationSession

        init(transport: Transport, session: MdlPresentationSession) {
            self.transport = transport
            self.session = session
        }
    }

    public enum DeviceEngagement {
        /// Engage using a QR code.
        case QRCode
        /// Engage using NFC static handover (ISO 18013-5). The carrier (BLE UUID + ephemeral keys) comes
        /// from an `ApduHandoverDriver` driven by the platform NFC/SE layer; BLE is central-client-mode only.
        case NFC(NegotiatedCarrierInfo)
    }
}
