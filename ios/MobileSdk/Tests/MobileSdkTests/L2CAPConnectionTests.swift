import XCTest

@testable import MobileSdk

/// Tests the delayed delivery of an L2CAP message: data is delivered once no more has arrived for a moment, and a
/// connection closed in the meantime (a dropped central) delivers nothing.
final class L2CAPConnectionTests: XCTestCase {

    func testBufferedDataIsDelivered() {
        let connection = RecordingConnection()
        let delivered = expectation(description: "delivered")
        connection.onReceived = { delivered.fulfill() }

        connection.receive(Data([0x01, 0x02, 0x03]))
        wait(for: [delivered], timeout: 2)

        XCTAssertEqual(connection.messages, [Data([0x01, 0x02, 0x03])])
    }

    /// The central is dropped while its message waits for delivery: the message never reaches the delegate, so it
    /// cannot be handled against the next central's connection.
    func testClosedConnectionDeliversNothing() {
        let connection = RecordingConnection()
        let delivered = expectation(description: "delivered")
        delivered.isInverted = true
        connection.onReceived = { delivered.fulfill() }

        connection.receive(Data([0x01, 0x02, 0x03]))
        connection.close()
        wait(for: [delivered], timeout: 1.5)

        XCTAssertTrue(connection.messages.isEmpty)
    }

    private final class RecordingConnection: BLEInternalL2CAPConnection, @unchecked Sendable {
        var messages: [Data] = []
        var onReceived: () -> Void = {}

        /// Feed `data` as if it arrived on the channel's input stream.
        func receive(_ data: Data) {
            let input = InputStream(data: data)
            input.open()
            stream(input, handle: .hasBytesAvailable)
        }

        override func streamReceivedData(_ message: Data) {
            messages.append(message)
            onReceived()
        }
    }
}
