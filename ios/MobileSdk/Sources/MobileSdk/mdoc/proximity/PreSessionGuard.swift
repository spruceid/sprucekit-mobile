import Foundation

/// Decides what happens when a central fails in mdoc peripheral server mode before a session is established, so that
/// a stray or hostile central cannot end the presentation for the real reader.
///
/// The mdoc cannot tell centrals apart in peripheral server mode: the Ident characteristic is only checked by the mdoc
/// in central client mode (ISO/IEC 18013-5 8.3.3.1.1.3). Any central that writes State `0x01` first becomes the one
/// the mdoc talks to, so a bad SessionEstablishment from it must not end the session for the real reader.
///
/// - Before the session is established, a failure drops that central and the mdoc keeps advertising, so the real
///   reader can still connect.
/// - At most `maxFailures` attempts fail: the failure that reaches it ends the session instead of dropping the central.
/// - The session ends if it is not established `engagementTimeout` after the first central wrote State `0x01`
///   (8.2.3 asks for at least 30 s if a time-out is implemented). The timer itself lives in the caller.
/// - Once the session is established, every failure ends it (9.1.1.4), and so does a lost connection (8.3.3.1.1.8).
///
/// "Established" means a SessionEstablishment was accepted and its request was handed to the app. Before that, the
/// mdoc has sent nothing and no reader holds the session keys, so accepting another central is a fresh start of data
/// retrieval for the same engagement, not the re-establishment that 8.3.3.1.1.8 forbids.
struct PreSessionGuard {
    /// Failed attempts before the session ends. The ones before the last drop the central.
    static let defaultMaxFailures = 3
    /// Time from the first State `0x01` to an established session.
    static let defaultEngagementTimeout: TimeInterval = 60

    enum Outcome: Equatable {
        /// Drop the central and keep advertising. `count` centrals were dropped so far.
        case dropCentral(count: Int, reason: String)
        /// End the session with `message`. `afterEstablishment` is true when the failure came after the session was
        /// established, so `message` is the failure itself.
        case endSession(message: String, afterEstablishment: Bool)
        /// The session already ended. Nothing to do.
        case alreadyEnded
    }

    private enum Phase {
        case waiting, established, ended
    }

    let maxFailures: Int
    let engagementTimeout: TimeInterval
    private var phase = Phase.waiting
    private(set) var droppedCount = 0

    init(
        maxFailures: Int = PreSessionGuard.defaultMaxFailures,
        engagementTimeout: TimeInterval = PreSessionGuard.defaultEngagementTimeout
    ) {
        self.maxFailures = maxFailures
        self.engagementTimeout = engagementTimeout
    }

    /// Whether the session is neither established nor ended.
    var isWaiting: Bool { phase == .waiting }

    /// Whether a session was established.
    var isEstablished: Bool { phase == .established }

    /// The current central failed for `reason`: a bad request, a disconnect, or an early end.
    mutating func centralFailed(_ reason: String) -> Outcome {
        switch phase {
        case .established:
            phase = .ended
            return .endSession(message: reason, afterEstablishment: true)
        case .ended:
            return .alreadyEnded
        case .waiting:
            break
        }
        if droppedCount + 1 >= maxFailures {
            phase = .ended
            return .endSession(
                message: "Ending the session after \(maxFailures) failed attempts to establish it. "
                    + "Last failure: \(reason)",
                afterEstablishment: false
            )
        }
        droppedCount += 1
        return .dropCentral(count: droppedCount, reason: reason)
    }

    /// The session was established.
    mutating func established() {
        if phase == .waiting { phase = .established }
    }

    /// The engagement timeout fired. Returns the message to end the session with, or `nil` if it no longer applies.
    mutating func timedOut() -> String? {
        guard phase == .waiting else { return nil }
        phase = .ended
        return "No session was established within \(Int(engagementTimeout)) s "
            + "(\(droppedCount) central(s) dropped)"
    }

    /// The session ended for another reason.
    mutating func end() {
        phase = .ended
    }
}
