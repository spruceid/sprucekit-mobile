import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:path_provider/path_provider.dart';
import 'package:sprucekit_mobile/sprucekit_mobile.dart';

/// The verifier root certificates (PEM) the OID4VP and OID4VP mDoc demos
/// trust, kept in a JSON file in the app support directory. The Android DC
/// API activity gets the same list through [DcApi.setTrustedVerifierRoots].
class VerifierRootsStore {
  /// Gives the stored roots to the DC API. Run at every app start, because
  /// the Android activity runs without Flutter and reads only what was set.
  static Future<void> syncToDcApi() async {
    try {
      final result = await DcApi().setTrustedVerifierRoots(await load());
      if (result is DcApiError) {
        debugPrint('DC API trusted verifier roots not set: ${result.message}');
      }
    } catch (e) {
      debugPrint('DC API trusted verifier roots not set: ${e.runtimeType}');
    }
  }

  static Future<File> _file() async {
    final dir = await getApplicationSupportDirectory();
    return File('${dir.path}/verifier_roots.json');
  }

  static Future<List<String>> load() async {
    final file = await _file();
    if (!await file.exists()) return [];
    return List<String>.from(jsonDecode(await file.readAsString()) as List);
  }

  static Future<void> save(List<String> roots) async {
    final file = await _file();
    await file.parent.create(recursive: true);
    await file.writeAsString(jsonEncode(roots));
  }
}

/// App bar action that opens [VerifierRootsScreen].
class VerifierRootsAction extends StatelessWidget {
  const VerifierRootsAction({super.key});

  @override
  Widget build(BuildContext context) {
    return IconButton(
      icon: const Icon(Icons.verified),
      tooltip: 'Trusted verifiers',
      onPressed: () => Navigator.push(
        context,
        MaterialPageRoute(builder: (_) => const VerifierRootsScreen()),
      ),
    );
  }
}

/// Add, list and remove the trusted verifier root certificates.
class VerifierRootsScreen extends StatefulWidget {
  const VerifierRootsScreen({super.key});

  @override
  State<VerifierRootsScreen> createState() => _VerifierRootsScreenState();
}

class _VerifierRootsScreenState extends State<VerifierRootsScreen> {
  List<String>? _roots;

  @override
  void initState() {
    super.initState();
    VerifierRootsStore.load().then((roots) => setState(() => _roots = roots));
  }

  /// Stores [roots] for the DC API first: it checks the certificates on
  /// Android and iOS, and a list it refuses is not saved for the other demos
  /// either.
  Future<void> _update(List<String> roots) async {
    final result = await DcApi().setTrustedVerifierRoots(roots);
    if (result is DcApiError) {
      if (!mounted) return;
      ScaffoldMessenger.of(
        context,
      ).showSnackBar(SnackBar(content: Text(result.message)));
      return;
    }
    await VerifierRootsStore.save(roots);
    if (!mounted) return;
    setState(() => _roots = roots);
  }

  Future<void> _add() async {
    final controller = TextEditingController();
    final pem = await showDialog<String>(
      context: context,
      builder: (context) => AlertDialog(
        title: const Text('Add verifier CA'),
        content: TextField(
          controller: controller,
          maxLines: 8,
          decoration: const InputDecoration(
            hintText: '-----BEGIN CERTIFICATE-----',
            border: OutlineInputBorder(),
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context),
            child: const Text('Cancel'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(context, controller.text.trim()),
            child: const Text('Add'),
          ),
        ],
      ),
    );
    if (pem == null || pem.isEmpty) return;
    await _update([...?_roots, pem]);
  }

  /// The first line of the certificate body, to tell entries apart.
  String _label(String pem) {
    final body = pem
        .split('\n')
        .map((line) => line.trim())
        .firstWhere(
          (line) => line.isNotEmpty && !line.startsWith('-----'),
          orElse: () => pem,
        );
    return body.length > 32 ? '${body.substring(0, 32)}…' : body;
  }

  @override
  Widget build(BuildContext context) {
    final roots = _roots;
    return Scaffold(
      appBar: AppBar(title: const Text('Trusted Verifiers')),
      floatingActionButton: FloatingActionButton(
        onPressed: roots == null ? null : _add,
        tooltip: 'Add verifier CA',
        child: const Icon(Icons.add),
      ),
      body: roots == null
          ? const Center(child: CircularProgressIndicator())
          : ListView(
              padding: const EdgeInsets.all(16),
              children: [
                const Text(
                  'A verifier that signs its requests with an X.509 '
                  'certificate is shown as verified only when the certificate '
                  'chains to one of these CA certificates. Used by the OID4VP '
                  'and OID4VP mDoc demos, and by the DC API on Android.',
                ),
                const SizedBox(height: 16),
                if (roots.isEmpty)
                  const Text('No verifier CA certificates.')
                else
                  ...roots.asMap().entries.map(
                    (entry) => Card(
                      child: ListTile(
                        leading: const Icon(Icons.verified_user),
                        title: Text('CA ${entry.key + 1}'),
                        subtitle: Text(
                          _label(entry.value),
                          style: const TextStyle(fontFamily: 'monospace'),
                        ),
                        trailing: IconButton(
                          icon: const Icon(Icons.delete),
                          tooltip: 'Remove',
                          onPressed: () =>
                              _update([...roots]..removeAt(entry.key)),
                        ),
                      ),
                    ),
                  ),
              ],
            ),
    );
  }
}

/// How the verifier of a request was authenticated, for display.
enum VerifierAuthenticationState { trusted, unverified, notX509 }

VerifierAuthenticationState verifierState(Oid4vpVerifierAuthentication value) {
  return switch (value) {
    Oid4vpVerifierAuthentication.x509TrustedChain =>
      VerifierAuthenticationState.trusted,
    Oid4vpVerifierAuthentication.x509Unverified =>
      VerifierAuthenticationState.unverified,
    Oid4vpVerifierAuthentication.notX509 => VerifierAuthenticationState.notX509,
  };
}

VerifierAuthenticationState mdocVerifierState(
  Oid4vpMdocVerifierAuthentication value,
) {
  return switch (value) {
    Oid4vpMdocVerifierAuthentication.x509TrustedChain =>
      VerifierAuthenticationState.trusted,
    Oid4vpMdocVerifierAuthentication.x509Unverified =>
      VerifierAuthenticationState.unverified,
    Oid4vpMdocVerifierAuthentication.notX509 =>
      VerifierAuthenticationState.notX509,
  };
}

/// The name in a Client Identifier: the host for `x509_san_dns:<host>`, and the
/// identifier as it is for any other prefix.
String verifierName(String clientId) {
  const prefix = 'x509_san_dns:';
  return clientId.startsWith(prefix)
      ? clientId.substring(prefix.length)
      : clientId;
}

/// One line on the consent screen saying how the verifier was authenticated.
class VerifierAuthenticationBanner extends StatelessWidget {
  const VerifierAuthenticationBanner({super.key, required this.state});

  final VerifierAuthenticationState state;

  @override
  Widget build(BuildContext context) {
    final (icon, color, text) = switch (state) {
      VerifierAuthenticationState.trusted => (
        Icons.verified,
        Colors.green.shade700,
        'Verified: the certificate chains to a trusted verifier CA.',
      ),
      VerifierAuthenticationState.unverified => (
        Icons.warning_amber,
        Colors.orange.shade800,
        'Unverified verifier: its certificate does not chain to a trusted '
            'verifier CA. It is named by the host its response goes to.',
      ),
      VerifierAuthenticationState.notX509 => (
        Icons.info_outline,
        Colors.grey.shade700,
        'Not X.509: this verifier does not use a certificate.',
      ),
    };
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Icon(icon, color: color, size: 20),
        const SizedBox(width: 8),
        Expanded(
          child: Text(text, style: TextStyle(color: color)),
        ),
      ],
    );
  }
}
