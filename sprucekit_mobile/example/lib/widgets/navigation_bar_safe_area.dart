import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';

/// Keeps [child] above the Android navigation bar when the bar shows buttons.
///
/// Android draws the app behind the bar. With gesture navigation the bar is
/// only a thin handle, so the child keeps the full height.
class NavigationBarSafeArea extends StatelessWidget {
  const NavigationBarSafeArea({super.key, required this.child});

  final Widget child;

  @override
  Widget build(BuildContext context) {
    // Gesture navigation reserves the left and right edges for the back
    // gesture. Button navigation does not.
    final gestures = MediaQuery.systemGestureInsetsOf(context);
    final hasButtons =
        defaultTargetPlatform == TargetPlatform.android &&
        gestures.left == 0 &&
        gestures.right == 0;

    return ColoredBox(
      color: Theme.of(context).colorScheme.surface,
      child: SafeArea(
        left: false,
        top: false,
        right: false,
        bottom: hasButtons,
        child: child,
      ),
    );
  }
}
