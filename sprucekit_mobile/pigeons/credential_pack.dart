import 'package:pigeon/pigeon.dart';

@ConfigurePigeon(
  PigeonOptions(
    dartOut: 'lib/pigeon/credential_pack.g.dart',
    dartOptions: DartOptions(),
    kotlinOut:
        'android/src/main/kotlin/com/spruceid/sprucekit_mobile/CredentialPack.g.kt',
    kotlinOptions: KotlinOptions(
      errorClassName: 'CredentialPackFlutterError',
      package: 'com.spruceid.sprucekit_mobile',
    ),
    swiftOut:
        'ios/sprucekit_mobile/Sources/sprucekit_mobile/CredentialPack.g.swift',
    swiftOptions: SwiftOptions(errorClassName: 'CredentialPackPigeonError'),
    dartPackageName: 'sprucekit_mobile',
  ),
)
/// Credential status from status list
enum CredentialStatus {
  valid,
  revoked,
  suspended,
  unknown,
  invalid,
  undefined,
  pending,
  ready,
}

/// Credential format type
enum CredentialFormat {
  jwtVc,
  jsonVc,
  sdJwt,
  dcSdJwt,
  msoMdoc,
  cwt,
  opticalBarcode,
}

/// A parsed credential with its metadata
class ParsedCredentialData {
  /// Unique identifier for this credential
  String id;

  /// The credential format
  CredentialFormat format;

  /// Raw credential data as string
  String rawCredential;

  /// `MsoMdoc.doctype()` for mdoc credentials. Null otherwise.
  /// E.g. `"org.iso.18013.5.1.mDL"`, `"org.iso.23220.photoID.1"`.
  String? doctype;

  /// `DcSdJwt.vct()` for IETF SD-JWT VC credentials. Null otherwise.
  /// E.g. `"eu.europa.ec.eudi.pid.1"`.
  String? vct;

  ParsedCredentialData({
    required this.id,
    required this.format,
    required this.rawCredential,
    this.doctype,
    this.vct,
  });
}

/// Stateless preview of a parsed credential, used to render claims BEFORE
/// the user has agreed to persist the credential into their wallet.
///
/// Unlike [ParsedCredentialData], this preview is not bound to a stored
/// credential pack and carries the full claims map inline so callers can
/// render it without a follow-up `getCredentialClaims` lookup.
class ParsedCredentialPreview {
  /// The credential format.
  CredentialFormat format;

  /// `MsoMdoc.doctype()` for mdoc credentials. Null otherwise.
  String? doctype;

  /// `DcSdJwt.vct()` for IETF SD-JWT VC credentials. Null otherwise.
  String? vct;

  /// JSON-encoded string of the credential claims. For mdoc, keys preserve
  /// the namespace path (e.g. `"org.iso.18013.5.1.given_name"`). Mirrors the
  /// shape returned by `getCredentialClaims` so callers can decode it the
  /// same way.
  String claimsJson;

  ParsedCredentialPreview({
    required this.format,
    required this.doctype,
    required this.vct,
    required this.claimsJson,
  });
}

/// The result of the issuer signature examination of an issued credential.
enum IssuedSignatureState {
  /// The issuer signature is correct for the issuer key.
  verified,

  /// The signature is not correct, or the payload is malformed.
  invalid,

  /// The wallet is unable to validate the signature: the format or the method
  /// that finds the issuer key is not supported, or the issuer key lookup
  /// failed (DID resolution or the issuer metadata fetch).
  unsupported,
}

/// What `verifyIssuedCredential` found out about an issued credential.
///
/// If [signature] is not [IssuedSignatureState.verified], the booleans are
/// false and [signerName] and [signerAnchorSubject] are null. [validityError]
/// is then null too, except for an ldp_vc whose validity period check stops
/// before the proof check.
class IssuedCredentialVerificationData {
  /// The result of the issuer signature examination.
  IssuedSignatureState signature;

  /// Why the signature is invalid or unsupported. Null if it is verified.
  String? signatureReason;

  /// The certificate chain of the signer ends at one of the trust anchors.
  bool signerTrusted;

  /// The signer is the `credential_issuer` of the credential offer.
  bool issuerMatchesOffer;

  /// A display name for the signer.
  String? signerName;

  /// The subject of the trust anchor that the chain of the signer ends at.
  String? signerAnchorSubject;

  /// `expired` or `not yet valid` if the credential is outside its validity
  /// period.
  String? validityError;

  IssuedCredentialVerificationData({
    required this.signature,
    this.signatureReason,
    required this.signerTrusted,
    required this.issuerMatchesOffer,
    this.signerName,
    this.signerAnchorSubject,
    this.validityError,
  });
}

/// A credential pack with its credentials
class CredentialPackData {
  /// Unique identifier for this pack
  String id;

  /// List of credentials in this pack
  List<ParsedCredentialData> credentials;

  CredentialPackData({required this.id, required this.credentials});
}

/// Result types for credential operations
sealed class CredentialOperationResult {}

/// Operation succeeded
class CredentialOperationSuccess implements CredentialOperationResult {
  int? unused;
}

/// Operation failed with error message
class CredentialOperationError implements CredentialOperationResult {
  String message;

  CredentialOperationError({required this.message});
}

/// Result of adding a credential
sealed class AddCredentialResult {}

/// Adding credential succeeded
class AddCredentialSuccess implements AddCredentialResult {
  /// The updated list of credentials in the pack
  List<ParsedCredentialData> credentials;

  AddCredentialSuccess({required this.credentials});
}

/// Adding credential failed
class AddCredentialError implements AddCredentialResult {
  String message;

  AddCredentialError({required this.message});
}

/// CredentialPack management API
///
/// Manages collections of credentials with parsing and storage capabilities
@HostApi()
abstract class CredentialPack {
  /// Create a new empty credential pack
  ///
  /// @return The pack ID
  String createPack();

  /// Get a credential pack by ID
  ///
  /// @param packId The pack identifier
  /// @return The credential pack data, or null if not found
  CredentialPackData? getPack(String packId);

  /// Add a raw credential to a pack (auto-detects format)
  ///
  /// Tries to parse the credential as: JWT VC, JSON VC, SD-JWT, or CWT
  ///
  /// @param packId The pack identifier
  /// @param rawCredential The raw credential string
  /// @return AddCredentialResult with updated credentials or error
  @async
  AddCredentialResult addRawCredential(String packId, String rawCredential);

  /// Parse a raw credential payload into a stateless preview, without
  /// persisting it. Used by issuance flows to render claims before the user
  /// agrees to add the credential to their wallet.
  ///
  /// @param rawCredential The raw credential payload (compact JWS for JWT-VC
  ///   / SD-JWT, JSON for ldp_vc, base64url-encoded CBOR for mdoc).
  /// @param format The credential format.
  /// @return A preview containing the parsed claims. The native side passes
  ///   a throwaway key alias internally; the credential is never bound to
  ///   any device key during parsing.
  @async
  ParsedCredentialPreview parseRawCredential(
    String rawCredential,
    CredentialFormat format,
  );

  /// Verify a credential that an issuer sent through OID4VCI, before the
  /// wallet stores it.
  ///
  /// The method examines the issuer signature, the trust chain of the signer
  /// to [trustAnchorsPem], and whether the signer is [expectedIssuer]. It
  /// returns a report and does not fail for an invalid credential.
  ///
  /// @param format The credential format.
  /// @param payload The credential payload, in the encoding of
  ///   [parseRawCredential] (compact JWS for JWT-VC / SD-JWT, JSON for ldp_vc,
  ///   base64url-encoded CBOR IssuerSigned for mdoc).
  /// @param expectedIssuer The `credential_issuer` of the credential offer.
  /// @param trustAnchorsPem The IACA or root certificates, one PEM
  ///   certificate in each string.
  /// @return The verification report.
  @async
  IssuedCredentialVerificationData verifyIssuedCredential(
    CredentialFormat format,
    String payload,
    String expectedIssuer,
    List<String> trustAnchorsPem,
  );

  /// Add a raw mDoc credential to a pack
  ///
  /// @param packId The pack identifier
  /// @param rawCredential The raw mDoc credential
  /// @param keyAlias The key alias to use for the mDoc
  /// @return AddCredentialResult with updated credentials or error
  @async
  AddCredentialResult addRawMdoc(
    String packId,
    String rawCredential,
    String keyAlias,
  );

  /// Add a credential in any supported format, optionally binding it to a
  /// per-credential key alias.
  ///
  /// When [keyAlias] is non-null it is applied to every format (SD-JWT VC,
  /// JWT-VC, mDoc, ...) so the stored credential's `key_alias` is the key used
  /// to sign its presentation. For per-credential unlinkability, pass the same
  /// key id used to sign the OID4VCI proof at issuance (so it matches the
  /// credential's `cnf`).
  ///
  /// When [keyAlias] is null the credential is stored without a per-credential
  /// key and presents via the shared/fallback key passed to `createHolder` —
  /// valid only for issuer-signed non-mDoc formats. An mDoc is device-bound and
  /// has no keyless form, so a null alias for an mDoc payload fails rather than
  /// binding a key that would not match its MSO.
  ///
  /// @param packId The pack identifier
  /// @param rawCredential The raw credential string
  /// @param keyAlias The per-credential key alias, or null to store keyless
  /// @return AddCredentialResult with updated credentials or error
  @async
  AddCredentialResult addAnyFormatWithKey(
    String packId,
    String rawCredential,
    String? keyAlias,
  );

  /// Get all credentials in a pack
  ///
  /// @param packId The pack identifier
  /// @return List of credentials, empty if pack not found
  List<ParsedCredentialData> listCredentials(String packId);

  /// Get credential claims
  ///
  /// @param packId The pack identifier
  /// @param credentialId The credential identifier
  /// @param claimNames Optional list of claim names to filter (empty = all claims)
  /// @return JSON string of claims, or null if not found
  String? getCredentialClaims(
    String packId,
    String credentialId,
    List<String> claimNames,
  );

  /// Resolve the status list status of each credential in a pack.
  ///
  /// Mirrors the native `CredentialPack.getStatusListsAsync`. Credentials whose
  /// status cannot be resolved (no status list, parse error) are reported as
  /// [CredentialStatus.undefined]; when [hasConnection] is false, credentials
  /// that would require a network fetch are reported as [CredentialStatus.unknown].
  ///
  /// @param packId The pack identifier
  /// @param hasConnection Whether the device currently has network connectivity
  /// @return Map of credentialId -> resolved status (empty if pack not found)
  @async
  Map<String, CredentialStatus> getStatusLists(
    String packId,
    bool hasConnection,
  );

  /// Delete a credential pack
  ///
  /// The pack's credentials are wiped in native memory after the delete, as
  /// [wipePack] does. Do not call it while a presentation that uses the pack
  /// is in progress: the credentials are shared with it and it would see them
  /// wiped.
  ///
  /// @param packId The pack identifier
  /// @param appGroupId Optional App Group ID (iOS) for persistent storage
  /// @param userHash Optional user hash for per-user isolation (null = device-global key)
  /// @return CredentialOperationResult indicating success or error
  @async
  CredentialOperationResult deletePack(
    String packId,
    String? appGroupId,
    String? userHash,
  );

  /// Drop a credential pack from memory. Storage and the VdcCollection stay
  /// as they are, so credentials that other packs share are kept.
  ///
  /// @param packId The pack identifier
  void releasePack(String packId);

  /// Wipe a credential pack: zeroizes, in native memory, the raw encodings of
  /// its credentials, then drops it from memory as [releasePack] does.
  /// Storage is not changed, so the pack can be loaded again.
  ///
  /// Call it when the pack's credentials are no longer needed, for example on
  /// sign out. Do not call it while a presentation that uses the pack is in
  /// progress: the credentials are shared with it and it would see them wiped.
  /// Data already returned to Dart, such as `rawCredential` or claims, is not
  /// wiped. mdoc and SD-JWT credentials hold their material in types that
  /// cannot be zeroized, and JWT VC and LDP VC credentials keep the full
  /// credential until they are dropped, see the native
  /// `ParsedCredential.wipe()`.
  ///
  /// @param packId The pack identifier. An unknown id does nothing.
  void wipePack(String packId);

  /// Get all credential pack IDs
  ///
  /// @return List of pack IDs (in-memory only)
  List<String> listPacks();

  /// Save a credential pack to persistent storage
  ///
  /// On iOS: Uses StorageManager with App Group for shared storage
  /// On Android: Uses StorageManager with app-private storage
  ///
  /// @param packId The pack identifier
  /// @param appGroupId Optional App Group ID (iOS only) for shared storage with extensions
  /// @param userHash Optional user hash for per-user isolation (null = device-global key)
  /// @return CredentialOperationResult indicating success or error
  @async
  CredentialOperationResult savePack(
    String packId,
    String? appGroupId,
    String? userHash,
  );

  /// Load all credential packs from persistent storage
  ///
  /// On iOS: Uses StorageManager with App Group for shared storage
  /// On Android: Uses StorageManager with app-private storage
  ///
  /// @param appGroupId Optional App Group ID (iOS only) for shared storage with extensions
  /// @param userHash Optional user hash — when non-null, enumerates only this user's packs
  /// @return List of loaded pack IDs
  @async
  List<String> loadAllPacks(String? appGroupId, String? userHash);

  /// Load a single credential pack from persistent storage by ID.
  /// Unlike loadAllPacks(), this loads only the specified pack into memory.
  ///
  /// @param packId The pack identifier (UUID string)
  /// @param appGroupId Optional App Group ID (iOS only) for shared storage
  /// @param userHash Optional user hash for per-user isolation
  /// @return CredentialOperationResult indicating success or error
  @async
  CredentialOperationResult loadPack(
    String packId,
    String? appGroupId,
    String? userHash,
  );

  /// Ids of the credentials that are in a loaded pack's storage but could not
  /// be read or parsed when it was loaded. Mirrors the native
  /// `CredentialPack.unloadedCredentialIds`.
  ///
  /// A failure can be temporary (storage that is not available yet, such as
  /// a locked device) or permanent. Loading the pack again shows which ids
  /// still fail.
  ///
  /// @param packId The pack identifier
  /// @return The ids, empty if the pack loaded fully or is not in memory
  List<String> unloadedCredentialIds(String packId);

  /// Whether a loaded pack has credentials that could not be read or parsed:
  /// [unloadedCredentialIds] is not empty.
  ///
  /// @param packId The pack identifier
  /// @return False if the pack loaded fully or is not in memory
  bool hasUnloadedCredentials(String packId);

  /// Drop credentials that are broken for good from a loaded pack: removes
  /// their ids from the stored pack and deletes their stored entries. Mirrors
  /// the native `CredentialPack.removeUnloadedCredentials`.
  ///
  /// Only the ids in [credentialIds] that are in [unloadedCredentialIds] are
  /// considered. Each one is read again first, and removed only when it is
  /// gone, or its stored bytes were read but cannot be decrypted, decoded or
  /// parsed. An id that loads now, or whose read fails for another reason
  /// (such as a locked device), is kept.
  ///
  /// The stored pack is read again and only the removed ids are taken out of
  /// it, so changes to the pack that are not saved yet are not written. Each
  /// entry is read again just before its delete and kept if it reads now. A
  /// delete that fails, or that leaves the entry stored, is logged.
  ///
  /// The SDK does not lock the storage. Don't run this while the same pack or
  /// its credentials are saved elsewhere (another call, or an app extension
  /// that shares the storage): the stored pack is read and then written, so a
  /// pack saved in between loses its change.
  ///
  /// @param packId The pack identifier
  /// @param credentialIds The ids to drop
  /// @param appGroupId Optional App Group ID (iOS only) for shared storage
  /// @param userHash Optional user hash for per-user isolation
  /// @return The ids that were removed. Fails if the pack is not in memory or
  ///   could not be saved.
  @async
  List<String> removeUnloadedCredentials(
    String packId,
    List<String> credentialIds,
    String? appGroupId,
    String? userHash,
  );

  /// Ids of the stored packs that cannot be read or parsed, which
  /// [loadAllPacks] skips. Mirrors the native
  /// `CredentialPack.listUnreadablePacks`.
  ///
  /// @param appGroupId Optional App Group ID (iOS only) for shared storage
  /// @param userHash Optional user hash — when non-null, only this user's
  ///   packs
  /// @return The pack ids. Fails if the storage cannot be listed.
  @async
  List<String> listUnreadablePacks(String? appGroupId, String? userHash);

  /// Delete a stored pack that is broken for good. Mirrors the native
  /// `CredentialPack.removeUnreadablePack`.
  ///
  /// Only a pack that the storage lists is considered. It is read again first,
  /// and deleted only when its bytes were read but cannot be decrypted or
  /// parsed. A pack that reads now, is not listed, or whose read fails for
  /// another reason (such as a locked device) is kept.
  ///
  /// @param packId A pack id from [listUnreadablePacks]
  /// @param appGroupId Optional App Group ID (iOS only) for shared storage
  /// @param userHash Optional user hash for per-user isolation
  /// @return True if the pack was deleted. Fails if it could not be deleted.
  @async
  bool removeUnreadablePack(
    String packId,
    String? appGroupId,
    String? userHash,
  );
}
