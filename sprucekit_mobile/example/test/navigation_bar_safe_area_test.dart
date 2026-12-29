import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:example/widgets/navigation_bar_safe_area.dart';

void main() {
  Future<double> childBottom(
    WidgetTester tester, {
    required EdgeInsets gestures,
  }) async {
    const child = Key('child');
    await tester.pumpWidget(
      MaterialApp(
        home: MediaQuery(
          data: MediaQueryData(
            padding: const EdgeInsets.only(bottom: 48),
            systemGestureInsets: gestures,
          ),
          child: const NavigationBarSafeArea(
            child: SizedBox.expand(key: child),
          ),
        ),
      ),
    );
    return tester.getBottomLeft(find.byKey(child)).dy;
  }

  testWidgets('the child stays above a bar with buttons', (tester) async {
    final bottom = await childBottom(tester, gestures: EdgeInsets.zero);
    expect(bottom, 600 - 48);
  }, variant: TargetPlatformVariant.only(TargetPlatform.android));

  testWidgets('the child keeps the full height with gesture navigation', (
    tester,
  ) async {
    final bottom = await childBottom(
      tester,
      gestures: const EdgeInsets.symmetric(horizontal: 30),
    );
    expect(bottom, 600);
  }, variant: TargetPlatformVariant.only(TargetPlatform.android));

  testWidgets('the child keeps the full height on iOS', (tester) async {
    final bottom = await childBottom(tester, gestures: EdgeInsets.zero);
    expect(bottom, 600);
  }, variant: TargetPlatformVariant.only(TargetPlatform.iOS));
}
