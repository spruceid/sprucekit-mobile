import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:sprucekit_mobile/sprucekit_mobile.dart';

/// Trusted verifier roots and verifier authentication across the Pigeon
/// channels of `Oid4vp`, `Oid4vpMdoc` and `DcApi`: the roots reach the host
/// message, and every authentication case and result survives the codec.
///
/// The host platform is faked at the channel layer, so these cover the Dart
/// surface only (codec, channel wiring).
void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  const rootA =
      '-----BEGIN CERTIFICATE-----\nMIIBroot-a\n-----END CERTIFICATE-----\n';
  const rootB =
      '-----BEGIN CERTIFICATE-----\nMIIBroot-b\n-----END CERTIFICATE-----\n';

  /// Installs a fake host handler that records each message sent on
  /// [channelName] and replies with [reply], removed again after the test.
  List<List<Object?>> captureHost(
    String channelName,
    MessageCodec<Object?> codec,
    Object reply,
  ) {
    final messages = <List<Object?>>[];
    final channel = BasicMessageChannel<Object?>(channelName, codec);
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockDecodedMessageHandler<Object?>(channel, (message) async {
          messages.add(message! as List<Object?>);
          return <Object?>[reply];
        });
    addTearDown(
      () => TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockDecodedMessageHandler<Object?>(channel, null),
    );
    return messages;
  }

  group('Oid4vp.createHolder', () {
    const channel = 'dev.flutter.pigeon.sprucekit_mobile.Oid4vp.createHolder';

    Future<List<Object?>> send(List<String>? roots, {bool omit = false}) async {
      final messages = captureHost(
        channel,
        Oid4vp.pigeonChannelCodec,
        Oid4vpSuccess(message: 'ok'),
      );
      final api = Oid4vp();
      final result = omit
          ? await api.createHolder(['pack-1'], ['did:example:1'], 'key-1', null)
          : await api.createHolder(
              ['pack-1'],
              ['did:example:1'],
              'key-1',
              null,
              trustedVerifierRoots: roots,
            );
      expect(result, isA<Oid4vpSuccess>());
      expect(messages, hasLength(1));
      final args = messages.single;
      expect(args.sublist(0, 4), [
        ['pack-1'],
        ['did:example:1'],
        'key-1',
        null,
      ]);
      return args;
    }

    test('sends the roots as the last argument, in order', () async {
      final args = await send([rootA, rootB]);
      expect(args, hasLength(5));
      expect(args[4], [rootA, rootB]);
    });

    test('sends null when the roots are omitted', () async {
      final args = await send(null, omit: true);
      expect(args, hasLength(5));
      expect(args[4], isNull);
    });

    test('sends null when the roots are null', () async {
      final args = await send(null);
      expect(args[4], isNull);
    });

    test('sends an empty list as an empty list', () async {
      final args = await send([]);
      expect(args[4], isEmpty);
      expect(args[4], isNotNull);
    });

    test('passes an error result through', () async {
      captureHost(
        channel,
        Oid4vp.pigeonChannelCodec,
        Oid4vpError(message: 'Invalid trusted verifier roots: bad'),
      );
      final result = await Oid4vp().createHolder(
        ['pack-1'],
        [],
        'key-1',
        null,
        trustedVerifierRoots: ['not a pem'],
      );
      expect(result, isA<Oid4vpError>());
      expect(
        (result as Oid4vpError).message,
        'Invalid trusted verifier roots: bad',
      );
    });
  });

  group('Oid4vpMdoc.initialize', () {
    const channel = 'dev.flutter.pigeon.sprucekit_mobile.Oid4vpMdoc.initialize';

    Future<List<Object?>> send(List<String>? roots, {bool omit = false}) async {
      final messages = captureHost(
        channel,
        Oid4vpMdoc.pigeonChannelCodec,
        Oid4vpMdocSuccess(message: 'ok'),
      );
      final api = Oid4vpMdoc();
      final result = omit
          ? await api.initialize(['pack-1'])
          : await api.initialize(['pack-1'], trustedVerifierRoots: roots);
      expect(result, isA<Oid4vpMdocSuccess>());
      expect(messages, hasLength(1));
      expect(messages.single[0], ['pack-1']);
      return messages.single;
    }

    test('sends the roots as the last argument, in order', () async {
      final args = await send([rootA, rootB]);
      expect(args, hasLength(2));
      expect(args[1], [rootA, rootB]);
    });

    test('sends null when the roots are omitted', () async {
      final args = await send(null, omit: true);
      expect(args, hasLength(2));
      expect(args[1], isNull);
    });

    test('sends null when the roots are null', () async {
      final args = await send(null);
      expect(args[1], isNull);
    });

    test('sends an empty list as an empty list', () async {
      final args = await send([]);
      expect(args[1], isEmpty);
      expect(args[1], isNotNull);
    });
  });

  group('PermissionRequestInfo.verifierAuthentication', () {
    for (final authentication in Oid4vpVerifierAuthentication.values) {
      test('$authentication round-trips through the Oid4vp codec', () {
        final result = HandleAuthRequestSuccess(
          credentials: [],
          info: PermissionRequestInfo(
            clientId: 'x509_san_dns:verifier.example',
            isMultiCredentialSelection: false,
            isMultiCredentialMatching: false,
            verifierAuthentication: authentication,
          ),
        );
        final codec = Oid4vp.pigeonChannelCodec;
        final decoded =
            codec.decodeMessage(codec.encodeMessage(result))
                as HandleAuthRequestSuccess;
        expect(decoded.info.verifierAuthentication, authentication);
        expect(decoded, equals(result));
      });
    }

    test('reaches handleAuthorizationRequest callers', () async {
      captureHost(
        'dev.flutter.pigeon.sprucekit_mobile.Oid4vp.handleAuthorizationRequest',
        Oid4vp.pigeonChannelCodec,
        HandleAuthRequestSuccess(
          credentials: [],
          info: PermissionRequestInfo(
            clientId: 'x509_san_dns:verifier.example',
            isMultiCredentialSelection: false,
            isMultiCredentialMatching: false,
            verifierAuthentication: Oid4vpVerifierAuthentication.x509Unverified,
          ),
        ),
      );
      final result = await Oid4vp().handleAuthorizationRequest(
        'openid4vp://?request_uri=https://verifier.example/request',
        [],
      );
      expect(
        (result as HandleAuthRequestSuccess).info.verifierAuthentication,
        Oid4vpVerifierAuthentication.x509Unverified,
      );
    });
  });

  group('Oid4vpMdocRequestInfo.verifierAuthentication', () {
    for (final authentication in Oid4vpMdocVerifierAuthentication.values) {
      test('$authentication round-trips through the Oid4vpMdoc codec', () {
        final result = ProcessRequestSuccess(
          info: Oid4vpMdocRequestInfo(
            requestedBy: 'verifier.example',
            matches: [],
            verifierAuthentication: authentication,
            responseHost: 'response.example',
          ),
        );
        final codec = Oid4vpMdoc.pigeonChannelCodec;
        final decoded =
            codec.decodeMessage(codec.encodeMessage(result))
                as ProcessRequestSuccess;
        expect(decoded.info.verifierAuthentication, authentication);
        expect(decoded.info.responseHost, 'response.example');
        expect(decoded, equals(result));
      });
    }

    test('reaches processRequest callers', () async {
      captureHost(
        'dev.flutter.pigeon.sprucekit_mobile.Oid4vpMdoc.processRequest',
        Oid4vpMdoc.pigeonChannelCodec,
        ProcessRequestSuccess(
          info: Oid4vpMdocRequestInfo(
            requestedBy: 'x509_san_dns:verifier.example',
            matches: [],
            verifierAuthentication:
                Oid4vpMdocVerifierAuthentication.x509TrustedChain,
          ),
        ),
      );
      final result = await Oid4vpMdoc().processRequest(
        'mdoc-openid4vp://?request_uri=https://verifier.example/request',
      );
      expect(
        (result as ProcessRequestSuccess).info.verifierAuthentication,
        Oid4vpMdocVerifierAuthentication.x509TrustedChain,
      );
    });
  });
  group('DcApi.setTrustedVerifierRoots', () {
    const channel =
        'dev.flutter.pigeon.sprucekit_mobile.DcApi.setTrustedVerifierRoots';

    test('sends the roots, in order', () async {
      final messages = captureHost(
        channel,
        DcApi.pigeonChannelCodec,
        DcApiSuccess(message: 'stored'),
      );
      final result = await DcApi().setTrustedVerifierRoots([rootA, rootB]);
      expect((result as DcApiSuccess).message, 'stored');
      expect(messages, [
        [
          [rootA, rootB],
        ],
      ]);
    });

    test('sends an empty list as an empty list', () async {
      final messages = captureHost(
        channel,
        DcApi.pigeonChannelCodec,
        DcApiSuccess(),
      );
      expect(await DcApi().setTrustedVerifierRoots([]), isA<DcApiSuccess>());
      expect(messages, hasLength(1));
      expect(messages.single, hasLength(1));
      expect(messages.single.single, isEmpty);
    });

    test('passes an error result through', () async {
      const text =
          'Invalid trusted verifier roots: trusted verifier root 0 is empty';
      captureHost(channel, DcApi.pigeonChannelCodec, DcApiError(message: text));
      final result = await DcApi().setTrustedVerifierRoots(['']);
      expect((result as DcApiError).message, text);
    });
  });
}
