import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:sprucekit_mobile/sprucekit_mobile.dart';

/// `allowMissingIssFor` of `Oid4vci.acceptOffer`, as the host receives it. The
/// host is faked at the pigeon channel; the checks themselves are tested in
/// the Rust crate.
void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  late List<Object?> received;

  setUp(() {
    final channel = BasicMessageChannel<Object?>(
      'dev.flutter.pigeon.sprucekit_mobile.Oid4vci.acceptOffer',
      Oid4vci.pigeonChannelCodec,
    );
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    messenger.setMockDecodedMessageHandler<Object?>(channel, (message) async {
      received = message! as List<Object?>;
      return <Object?>[
        OfferSession(
          sessionId: 'session-1',
          metadata: ParsedOfferMetadata(
            issuerId: 'https://issuer.example',
            credentialConfigurationIds: const ['PID'],
            grantType: GrantType.authorizationCode,
          ),
        ),
      ];
    });
    addTearDown(
      () => messenger.setMockDecodedMessageHandler<Object?>(channel, null),
    );
  });

  Future<void> acceptOffer({List<String>? allowMissingIssFor}) =>
      Oid4vci().acceptOffer(
        'openid-credential-offer://issuer.example/offer',
        'client-id',
        'key-id',
        DidMethod.jwk,
        'wallet://callback',
        const [Oid4vciVersion.v1],
        allowMissingIssFor: allowMissingIssFor,
      );

  test('allows no issuer by default', () async {
    await acceptOffer();
    expect(received.last, isNull);
  });

  test('passes the listed issuers unchanged', () async {
    await acceptOffer(allowMissingIssFor: ['https://issuer.example']);
    expect(received.last, ['https://issuer.example']);
  });
}
