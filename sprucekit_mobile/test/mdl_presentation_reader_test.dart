import 'package:flutter_test/flutter_test.dart';
import 'package:sprucekit_mobile/sprucekit_mobile.dart';

/// Sends [update] through the codec the platform side uses for
/// `onStateChange`.
MdlPresentationStateUpdate roundTrip(MdlPresentationStateUpdate update) {
  const codec = MdlPresentationCallback.pigeonChannelCodec;
  return codec.decodeMessage(codec.encodeMessage(update))!
      as MdlPresentationStateUpdate;
}

void main() {
  final itemsRequests = [
    MdlItemsRequest(
      docType: 'org.iso.18013.5.1.mDL',
      namespaces: [
        MdlNamespaceRequest(
          namespace: 'org.iso.18013.5.1',
          items: [MdlNamespaceItem(name: 'given_name', intentToRetain: false)],
        ),
      ],
    ),
  ];

  group('reader identity on selectingNamespaces', () {
    test('a verified reader carries its name', () {
      final update = roundTrip(
        MdlPresentationStateUpdate(
          state: MdlPresentationState.selectingNamespaces,
          itemsRequests: itemsRequests,
          readerName: 'Test Reader',
          readerAuthentication: MdlReaderAuthenticationStatus.valid,
        ),
      );
      expect(update.itemsRequests, itemsRequests);
      expect(update.readerName, 'Test Reader');
      expect(update.readerAuthentication, MdlReaderAuthenticationStatus.valid);
      expect(update.readerAuthenticationErrors, isNull);
    });

    test('an unchecked reader has no name', () {
      final update = roundTrip(
        MdlPresentationStateUpdate(
          state: MdlPresentationState.selectingNamespaces,
          itemsRequests: itemsRequests,
          readerAuthentication: MdlReaderAuthenticationStatus.unchecked,
          readerAuthenticationErrors:
              'org.iso.18013.5.1.mDL: no reader trust anchors were configured',
        ),
      );
      expect(update.itemsRequests, itemsRequests);
      expect(update.readerName, isNull);
      expect(
        update.readerAuthentication,
        MdlReaderAuthenticationStatus.unchecked,
      );
      expect(
        update.readerAuthenticationErrors,
        'org.iso.18013.5.1.mDL: no reader trust anchors were configured',
      );
    });

    test('other states carry no reader fields', () {
      final update = roundTrip(
        MdlPresentationStateUpdate(
          state: MdlPresentationState.engagingQrCode,
          qrCodeUri: 'mdoc:abc',
        ),
      );
      expect(update.readerName, isNull);
      expect(update.readerAuthentication, isNull);
      expect(update.readerAuthenticationErrors, isNull);
    });
  });
}
