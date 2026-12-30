# sprucekit_mobile

Flutter plugin for the SpruceKit Mobile SDKs. It bridges the iOS and Android
SDKs over Pigeon platform channels. See the [example app](./example) for
every API in use, and [CLAUDE.md](./CLAUDE.md) for the layout and the
generation commands.

## Installation

Add the plugin from pub.dev:

```bash
flutter pub add sprucekit_mobile
```

To use a release that is not on pub.dev, add the plugin as a git
dependency in the `pubspec.yaml` of your app:

```yaml
dependencies:
  sprucekit_mobile:
    git:
      url: https://github.com/spruceid/sprucekit-mobile
      path: sprucekit_mobile
      ref: 0.26.1
```

Set `ref` to a release tag. Between releases, the plugin on `main` can use
SDK APIs that are not in the pinned SDK release, and the iOS build then
fails.

Releases before the plugin moved to `sprucekit_mobile/` use
`path: flutter`. With the old path on a new release, `flutter pub get`
fails with `Could not find a file named "flutter/pubspec.yaml"`.

## Android installation

The plugin depends on the SpruceKit Mobile SDK from
`https://maven.spruceid.com`. Your app resolves this dependency with its own
repositories, so add the repository to `android/build.gradle.kts` (or to
`android/settings.gradle.kts` if your app uses
`dependencyResolutionManagement`):

```kotlin
allprojects {
    repositories {
        google()
        mavenCentral()
        maven {
            url = uri("https://maven.spruceid.com")
            content { includeGroupByRegex("com\\.spruceid\\..*") }
        }
    }
}
```

Without it, the build fails with `Could not find com.spruceid.mobile.sdk:mobilesdk`.

## iOS installation

The plugin supports Swift Package Manager and CocoaPods. Flutter selects
one from your app settings. Flutter 3.47 uses Swift Package Manager by
default.

- **Swift Package Manager:** the plugin gets the SpruceKit Mobile SDK from
  the GitHub release with exactly the plugin version. Your app needs no
  setup for the SDK.
- **CocoaPods:** the plugin depends on the `SpruceIDMobileSdk` pod at the
  same version.

### Upgrade from a release with CocoaPods only

With Swift Package Manager, the plugin does not come from your Podfile.

1. In `pubspec.yaml`, change `path: flutter` to `path: sprucekit_mobile`
   and set `ref` to the new release tag.
2. Remove the `SpruceIDMobileSdk`, `SpruceIDMobileSdkRs` and
   `SpruceIDMobileSdkRsRustFramework` pods from your Podfile. If they stay,
   the build fails with `Redefinition of module 'MobileSdkRsFFI'`.
3. Run `flutter clean`. Without it, the build can fail with an error that
   `MobileSdkRsFFI.h` "has been modified since the module file" was built.
4. Flutter can print a notice that your project uses a non-standard
   Podfile. If other plugins still use CocoaPods, keep the Podfile. The
   build works with the notice. If no pods are left, you can remove
   CocoaPods from the app with `pod deintegrate`.
5. If an app extension uses the SDK, add the package
   `https://github.com/spruceid/sprucekit-mobile` to the extension in
   Xcode. Use exactly the plugin version, because the plugin pins that
   version.

To keep CocoaPods, add this to the `pubspec.yaml` of your app:

```yaml
flutter:
  config:
    enable-swift-package-manager: false
```

## Reader authentication (mDL presentation)

A reader can sign its request with a reader certificate (ISO 18013-5 9.1.4).
To check that signature, pass the reader CA certificates you trust, PEM
encoded, when you start the presentation:

```dart
await MdlPresentation().initializeQrPresentation(
  packId,
  credentialId,
  readerTrustAnchors: [readerCaPem],
);
```

`initializeNfcPresentation` takes the same parameter. The SDK ships no reader
CA certificates: per ISO 18013-5 9.3.3 they come from the issuing authority.
A certificate that does not parse makes the presentation fail to start.

The `selectingNamespaces` update carries the result next to `itemsRequests`:

| Field | Meaning |
|---|---|
| `readerAuthentication` | `valid`: the request is signed by a reader certificate that chains to one of your trust anchors. `invalid`: the request is signed, but the signature or the chain did not verify. `unchecked`: the reader did not sign the request, or you gave no trust anchors. |
| `readerName` | The common name of the reader certificate. Null unless `readerAuthentication` is `valid`. |
| `readerAuthenticationErrors` | Why the result is not `valid`, for logs and support. Do not show it as the reader's identity. |

The result is informational. The SDK does not remove requested items when the
reader is not authenticated, because ISO 18013-5 7.2.1 does not allow an mDL
to require reader authentication for mandatory data elements. The wallet
decides what to show, for example a warning for an `invalid` or `unchecked`
reader.

## NFC tap-to-share (Android)

`MdlPresentation.initializeNfcPresentation` presents an mDL after a reader
tap, with ISO 18013-5 static handover and the data exchange over BLE. The
feature is opt-in. The plugin ships the pieces, and your app declares the
service:

- The plugin manifest adds `android.permission.NFC` and `uses-feature`
  entries for `android.hardware.nfc` and `android.hardware.nfc.hce` with
  `required="false"`, so the app still installs on phones without NFC.
- The plugin ships the `HostApduService` class,
  `com.spruceid.sprucekit_mobile.NfcPresentationService`, and the AID
  resource `@xml/sprucekit_nfc_hce_service` for the mdoc AID `A0000002480400`.
- Your app declares the service. Without it, `isNfcPresentationAvailable`
  is false, `initializeNfcPresentation` returns an error that says so, and QR
  engagement works as before.

### Enable NFC tap-to-share in your app

Add this under `<application>` in `android/app/src/main/AndroidManifest.xml`.
The [example app](./example/android/app/src/main/AndroidManifest.xml) has it.

```xml
<service
    android:name="com.spruceid.sprucekit_mobile.NfcPresentationService"
    android:exported="true"
    android:permission="android.permission.BIND_NFC_SERVICE">
    <intent-filter>
        <action android:name="android.nfc.cardemulation.action.HOST_APDU_SERVICE" />
    </intent-filter>
    <meta-data
        android:name="android.nfc.cardemulation.host_apdu_service"
        android:resource="@xml/sprucekit_nfc_hce_service" />
</service>
```

The service runs the handover only while the app is in the foreground and a
tap is armed. At any other time it answers a reader with "file not found", so
the reader does not wait on the phone. The AID resource sets
`requireDeviceUnlock="true"`, so a locked phone stays silent.

If your app already ships its own mdoc HCE service, keep one. Two services on
the same AID make Android show a chooser on every tap.

### Service description strings

Android shows the service description in the AID chooser. The plugin ships
English defaults. Override them in your app's `res/values/strings.xml`, and
add `res/values-xx/strings.xml` for other languages:

```xml
<string name="sprucekit_nfc_hce_service_desc">Share a mobile document with a tap</string>
<string name="sprucekit_nfc_hce_group_desc">ISO 18013-5 mobile document</string>
```

### Reading the state

Each `MdlPresentationStateUpdate` has a `step`, with the same values for QR
and NFC, so a wallet needs one `switch` for both. The usual order is:

- NFC: `waitingForTap`, `exchanging`, `connecting`
- QR: `initializing`, `engagingQrCode`
- then for both: `connected`, `selectingNamespaces`, `sendingResponse`,
  `success`

The native SDKs report the same steps under these names:

| Step | Dart `MdlPresentationStep` | Kotlin `MdocPresentationState` | Swift `MdocProximityPresentationManager.State` |
|---|---|---|---|
| No presentation | `uninitialized` | `Uninitialized` | none (`requestDismissed` after a cancel) |
| NFC: hold the phone on the reader | `waitingForTap` (`nfcTapLost`) | `WaitingForTap(tapLost)` | none |
| NFC: the handover is in progress | `exchanging` | `Exchanging` | none |
| NFC: the phone connects over BLE | `connecting` | `ConnectingViaNfc` | `connectingViaNfc` |
| QR: Bluetooth starts | `initializing` | `Initializing` | `initializing` |
| QR: show the code | `engagingQrCode` (`qrCodeUri`) | `Connecting(qrPayload)` | `connecting(qrPayload:)` |
| The reader connected | `connected` | `Connected` | `connected`, `receivingRequest` |
| Ask the user what to share | `selectingNamespaces` (`itemsRequests`) | `ReceivedRequest(items, ...)` | `receivedRequest(request:)` |
| The response is on its way | `sendingResponse` (`progress`) | `SendingResponse(progress)` | `sendingResponse(bytesSoFar:outOfTotalBytes:)` |
| The full response was sent | `success` | `SentResponse` | `sentResponse` |
| No reader connected in time | `timeout` (Android) | `Timeout` | none |
| The reader left too early | `readerDisconnected` | `ReaderDisconnected` | `readerDisconnected` |
| NFC was turned off | `nfcUnavailable` | `NfcUnavailable` | none |
| Failure | `error` | `Error(message)` | `error` |
| Bluetooth is off or not allowed | `bluetoothRequired`, `bluetoothAuthorizationRequired` (iOS) | none | `action(required:)` |

`success` means that the phone sent the full response. It does not mean that
the reader accepted it.

`state`, `nfcPhase` and the getters `isWaitingForNfcTap`, `isConnectingViaNfc`
and `isNfcUnavailable` are deprecated. They keep their values, and `step`
replaces them.

`getNfcAvailability` tells the wallet whether a tap can start, and the reason
when it cannot:

| `MdlNfcAvailability` | Meaning | What the wallet shows |
|---|---|---|
| `available` | NFC is on and a tap can be armed. | The tap screen. |
| `turnedOff` | The phone supports it, but NFC is off. | A hint to turn NFC on, with the system settings. |
| `unsupportedPlatform` | iOS. | No tap option. |
| `noAdapter` | The phone has no NFC. | No tap option. |
| `noHostCardEmulation` | The phone has NFC but cannot emulate a card. | No tap option. |
| `serviceNotDeclared` | The app manifest does not declare the service. | No tap option. Fix the manifest. |

`isSupported` on the value is true for `available` and `turnedOff`, which are
the two cases where a tap option makes sense. `isNfcPresentationAvailable` is
the same as `available`. `initializeNfcPresentation` returns an error with the
reason in words when the value is not `available`.
A phone that leaves the reader before the handover finishes stays armed, so
the user taps again without a restart. The step goes back to `waitingForTap`,
with `nfcTapLost` set.

## Verifier authentication

A verifier that signs its requests with an X.509 certificate (the
`x509_san_dns` and `x509_hash` Client Identifier Prefixes) is authenticated
only when its certificate chains to a CA certificate the wallet trusts. Pass
those CA certificates as PEM strings when you set up the holder:

```dart
final roots = [caPem]; // '-----BEGIN CERTIFICATE-----…'

await Oid4vp().createHolder(packIds, trustedDids, keyId, null,
    trustedVerifierRoots: roots);
await Oid4vpMdoc().initialize(packIds, trustedVerifierRoots: roots);
```

- An entry may hold several certificates.
- Null or an empty list means that no certificate is trusted.
- An entry that is empty or is not a PEM certificate fails the call with an
  `Oid4vpError` or `Oid4vpMdocError`, and no holder or handler is left set
  up. Each call replaces the previous holder or handler, also when it fails.

Each accepted request reports how the verifier was authenticated, in
`PermissionRequestInfo.verifierAuthentication` (`handleAuthorizationRequest`)
and `Oid4vpMdocRequestInfo.verifierAuthentication` (`processRequest`):

| Value | Meaning | What the wallet shows |
|---|---|---|
| `x509TrustedChain` | The certificate chains to one of the trusted roots. | The verifier's name as authenticated. |
| `x509Unverified` | X.509, but the certificate does not chain to a trusted root, or no roots were given. The request is accepted so that the user can decide. | A warning, with the verifier as unverified, named by the host its response goes to, not by its client ID: `domain`, or for `Oid4vpMdoc` the `responseHost`. |
| `notX509` | Another Client Identifier Prefix. This value does not judge it. | What the wallet shows for that prefix. |

A request the wallet refuses is an error result
(`HandleAuthRequestError`, `ProcessRequestError`), and nothing is sent to
the verifier. An `x509_san_dns` request is refused when its `response_uri`
host is not the host its client ID names, whether or not its chain is
trusted. An `x509_hash` request may send its response to any `response_uri`.
An X.509 request that is unsigned, or whose chain is expired or otherwise
invalid, is always refused.

### Digital Credentials API (Android)

The system starts `GetCredentialActivity` without Flutter, so it can't get
the roots from Dart when a website calls. Store them with
`DcApi.setTrustedVerifierRoots` on every app start, before the rest of the
DC API setup, with the same list:

```dart
final result = await DcApi().setTrustedVerifierRoots(roots);
if (result is DcApiError) {
  // Not stored; the activity keeps the list it had.
}
```

- Each call replaces the whole stored list. An empty list clears it.
- The certificates are checked first. An entry that is empty or not a PEM
  certificate returns `DcApiError`, and the stored list stays as it was.
- `DcApiSuccess` means the list is stored, in the app's private storage,
  outside Android backups.
- The activity reads the list on each request. A root removed in an app
  update stays trusted there until the app has run this call once.
- On iOS the call checks the list in the same way and stores nothing: the
  iOS extension handles ISO 18013-7 Annex C requests, which don't use these
  roots.

Over the DC API the response goes to the calling website, which the consent
screen shows. An X.509 request is accepted from any of its
`expected_origins`, with or without a trusted chain.

To replace the consent screen, extend `GetCredentialActivity` in your app,
override `ConsentView` and `LoadingView`, and declare your class in the
manifest instead. Show the origin, and a warning for
`VerifierAuthentication.X509_UNVERIFIED`.

Without stored roots, `GetCredentialActivity` trusts no verifier
certificate. Its consent screen notes an unverified verifier, and a toast
tells the user when the SDK refused the verifier of an X.509 request. Override the texts in your app's `res/values/strings.xml`, and add
`res/values-xx/strings.xml` for other languages:

```xml
<string name="sprucekit_dc_api_unverified_verifier">Unverified verifier: its certificate does not chain to a trusted root.</string>
<string name="sprucekit_dc_api_untrusted_verifier">Nothing was shared: the verifier\'s certificate is not trusted.</string>
```
