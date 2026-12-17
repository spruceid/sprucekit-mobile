import 'package:pigeon/pigeon.dart';

@ConfigurePigeon(
  PigeonOptions(
    dartOut: 'lib/pigeon/dc_api.g.dart',
    dartOptions: DartOptions(),
    kotlinOut:
        'android/src/main/kotlin/com/spruceid/sprucekit_mobile/DcApi.g.kt',
    kotlinOptions: KotlinOptions(
      errorClassName: 'DcApiFlutterError',
      package: 'com.spruceid.sprucekit_mobile',
    ),
    swiftOut: 'ios/sprucekit_mobile/Sources/sprucekit_mobile/DcApi.g.swift',
    swiftOptions: SwiftOptions(errorClassName: 'DcApiPigeonError'),
    dartPackageName: 'sprucekit_mobile',
  ),
)
/// Result of DC API operations
sealed class DcApiResult {}

/// Operation succeeded
class DcApiSuccess implements DcApiResult {
  String? message;

  DcApiSuccess({this.message});
}

/// Operation failed with error
class DcApiError implements DcApiResult {
  String message;

  DcApiError({required this.message});
}

/// Information about a registered credential
class RegisteredCredentialInfo {
  /// Credential ID
  String credentialId;

  /// Document type (e.g., "org.iso.18013.5.1.mDL")
  String docType;

  /// Whether the credential is currently registered with the system
  bool isRegistered;

  RegisteredCredentialInfo({
    required this.credentialId,
    required this.docType,
    required this.isRegistered,
  });
}

/// Digital Credentials API
///
/// Provides functionality for integrating with platform-specific Digital
/// Credentials APIs (iOS IdentityDocumentProvider, Android CredentialManager).
///
/// This API handles:
/// - Syncing credentials to shared storage (App Groups) for extension access
/// - Registering/unregistering mDoc credentials with the platform
///
/// Note: The actual DC API request handling is done by a native App Extension
/// (iOS) or Activity (Android) that reads credentials from shared storage.
@HostApi()
abstract class DcApi {
  /// Sync credentials to App Group shared storage
  ///
  /// This makes credentials accessible to the DC API Extension which runs
  /// in a separate process and cannot access the main app's storage.
  ///
  /// On iOS: Writes encrypted credential data to the App Group container
  /// On Android: Not needed (CredentialManager handles this differently)
  ///
  /// @param appGroupId The App Group identifier (e.g., "group.com.example.app")
  /// @param packIds List of credential pack IDs to sync
  /// @return DcApiResult indicating success or error
  @async
  DcApiResult syncCredentialsToAppGroup(
    String appGroupId,
    List<String> packIds,
  );

  /// Register mDoc credentials with the platform's identity provider
  ///
  /// On iOS 26+: Registers with IdentityDocumentProviderRegistrationStore
  /// On Android: Registers with CredentialManager registry
  ///
  /// This makes the credentials appear in the system's credential picker
  /// when a website requests credentials via the DC API.
  ///
  /// @param packIds List of credential pack IDs containing mDocs to register
  /// @param walletName Optional name to display for the wallet in credential selection UI
  /// @return DcApiResult indicating success or error
  @async
  DcApiResult registerCredentials(List<String> packIds, String? walletName);

  /// Unregister credentials from the platform's identity provider
  ///
  /// Removes the credentials from the system's credential picker.
  ///
  /// @param credentialIds List of credential IDs to unregister
  /// @return DcApiResult indicating success or error
  @async
  DcApiResult unregisterCredentials(List<String> credentialIds);

  /// Set the PEM CA certificates of the verifiers that the Android DC API
  /// activity (`GetCredentialActivity`) trusts for requests signed with X.509
  /// (`x509_san_dns`, `x509_hash`).
  ///
  /// The activity is started by the system without Flutter, so it reads the
  /// list this call stores in the app's private storage (not backed up).
  ///
  /// - Each call replaces the whole stored list. An empty list clears it.
  /// - The certificates are checked first. An entry that is empty or not a
  ///   PEM certificate returns [DcApiError] and keeps the stored list as it
  ///   was. An entry may hold several certificates.
  /// - [DcApiSuccess] means the list is stored.
  /// - Call it on every app start, before the rest of the DC API setup, with
  ///   the same roots as `Oid4vp.createHolder` and `Oid4vpMdoc.initialize`.
  ///   A root removed in an app update stays trusted by the activity until
  ///   the app has run this call once.
  /// - Without a stored list, no certificate is trusted: an `x509_san_dns`
  ///   verifier is shown as unverified, and an X.509 request that needs a
  ///   trusted chain is refused.
  ///
  /// On iOS: checks the certificates in the same way, stores nothing, and
  /// returns [DcApiSuccess] or [DcApiError]. The iOS extension handles
  /// ISO 18013-7 Annex C requests, which don't use these roots.
  ///
  /// @param trustedVerifierRoots PEM CA certificates
  /// @return DcApiResult indicating success or error
  @async
  DcApiResult setTrustedVerifierRoots(List<String> trustedVerifierRoots);

  /// Get information about registered credentials
  ///
  /// @return List of registered credential info
  List<RegisteredCredentialInfo> getRegisteredCredentials();

  /// Check if DC API is supported on this platform/version
  ///
  /// @return true if DC API is available (iOS 26+ or Android 14+)
  bool isSupported();
}
