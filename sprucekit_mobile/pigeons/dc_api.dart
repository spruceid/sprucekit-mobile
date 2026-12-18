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
  /// The call replaces the whole registered set on Android and iOS, and an
  /// empty [packIds] clears it. Once the app has called [setActiveScope], the
  /// packs are copied, under a scope derived from the active scope, for the DC
  /// API activity (Android) or extension (iOS, in the App Group), and the copies
  /// not in [packIds] are removed. The packs that the app saves with
  /// `CredentialPack.savePack`, and their credentials, are never removed.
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

  /// Set the storage scope that DC API presentations read credentials from
  ///
  /// Call it with the signed in user's scope, such as the scope the app saves
  /// that user's credential packs under, when a user signs in, and with null
  /// when no user is signed in.
  ///
  /// The DC API copies that [registerCredentials] makes live under a copy
  /// scope derived from [scope], never under [scope] itself. A change of scope
  /// clears the registered set and removes the copies of the previous scope,
  /// on Android and iOS, so clearing the scope on sign out is enough to take
  /// the user's credentials out of the DC API. The app's own packs, and the
  /// credentials they list, stay. Calls to this method and
  /// [registerCredentials] run one at a time.
  ///
  /// On Android the DC API activity loads packs only under the copy scope of
  /// this scope. The first call makes the scope required: from then on, while
  /// no scope is set, the activity refuses every request and
  /// [registerCredentials] clears the registered set and copies nothing.
  ///
  /// On iOS the copy scope is written to the App Group [appGroupId], where the
  /// extension reads it with `DcApiActiveScope`, and [registerCredentials]
  /// copies the packs to that App Group. While no scope is set,
  /// [registerCredentials] clears the registered set and copies nothing, as
  /// on Android. A null [appGroupId] is an error.
  ///
  /// @param scope The scope of the signed in user, or null
  /// @param appGroupId The App Group identifier (iOS only)
  /// @return DcApiResult indicating success or error
  @async
  DcApiResult setActiveScope(String? scope, String? appGroupId);

  /// Remove the credential packs that earlier versions copied for the DC API
  /// without a scope
  ///
  /// Deletes every unscoped credential pack in the default storage, and each
  /// of its credentials that no scoped pack uses. Call it once after the
  /// update, only if the app keeps no packs of its own without a scope.
  ///
  /// On iOS: no-op, earlier versions made no copies.
  ///
  /// @return DcApiResult indicating success or error
  @async
  DcApiResult removeUnscopedCopies();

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
