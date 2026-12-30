import Foundation
import SpruceIDMobileSdkRs

/// The text Dart gets for an OID4VP or 18013-7 error.
///
/// The `localizedDescription` of a UniFFI error is `String(reflecting:)`, so a bad trusted
/// verifier root reads
/// `SpruceIDMobileSdkRs.Oid4vpFacadeError.V1(SpruceIDMobileSdkRs.Oid4vpError.InvalidTrustedVerifierRoots("…"))`.
/// This unwraps the errors an app is expected to show and gives them the SDK's own wording; the
/// variants without fields would otherwise read as their type name.
func oid4vpErrorMessage(_ error: Error) -> String {
    switch error {
    case Oid4vpFacadeError.V1(let inner):
        return oid4vpErrorMessage(inner)
    case Oid4vpFacadeError.Draft18(let inner):
        return oid4vpErrorMessage(inner)
    case Oid4vpFacadeError.UnsupportedRequest:
        return "Unsupported OID4VP request shape."
    case Oid4vpFacadeError.VersionMismatch:
        return "Version-specific OID4VP values were mixed in a single operation."
    case Oid4vpFacadeError.ConflictingVersions:
        return "Draft 13 and Draft 18 cannot both be supported."
    case Oid4vpFacadeError.RequestParsing(let message):
        return "Failed to parse OID4VP request: \(message)"
    case Oid4vpFacadeError.UntrustedVerifier(let message),
        SpruceIDMobileSdkRs.Oid4vpError.UntrustedVerifier(let message),
        Draft18Oid4vpError.UntrustedVerifier(let message):
        return "The verifier is not trusted: \(message)"
    case SpruceIDMobileSdkRs.Oid4vpError.InvalidTrustedVerifierRoots(let message):
        return "Invalid trusted verifier roots: \(message)"
    case SpruceIDMobileSdkRs.Oid4vpError.RequestValidation(let message),
        Draft18Oid4vpError.RequestValidation(let message):
        return "Failed to validate the OID4VP Request: \(message)"
    case Oid4vp180137Error.Initialization(let message),
        Oid4vp180137Error.InvalidRequest(let message),
        Oid4vp180137Error.ResponseProcessing(let message),
        Oid4vp180137Error.UntrustedVerifier(let message):
        return message
    default:
        return error.localizedDescription
    }
}
