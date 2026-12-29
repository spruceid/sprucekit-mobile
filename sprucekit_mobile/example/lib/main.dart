import 'package:flutter/material.dart';

import 'demos/credential_pack_demo.dart';
import 'demos/dc_api_demo.dart';
import 'demos/mdl_reader_demo.dart';
import 'demos/mdl_share_demo.dart';
import 'demos/oid4vci_demo.dart';
import 'demos/oid4vp_demo.dart';
import 'demos/vcalm_demo.dart';
import 'demos/oid4vp_mdoc_demo.dart';
import 'demos/credential_pdf_demo.dart';
import 'demos/scanner_demo.dart';
import 'widgets/navigation_bar_safe_area.dart';
import 'widgets/verifier_roots.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  // Before any other DC API setup: the Android DC API activity reads the
  // roots stored by this call.
  await VerifierRootsStore.syncToDcApi();
  runApp(const MyApp());
}

class MyApp extends StatelessWidget {
  const MyApp({super.key});

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'SpruceKit Mobile Examples',
      theme: ThemeData(
        colorScheme: ColorScheme.fromSeed(
          seedColor: Colors.green,
          error: Colors.red.shade700,
        ),
        useMaterial3: true,
      ),
      builder: (context, child) => NavigationBarSafeArea(child: child!),
      home: const HomeScreen(),
    );
  }
}

class HomeScreen extends StatelessWidget {
  const HomeScreen({super.key});

  @override
  Widget build(BuildContext context) {
    final demos = [
      ('OID4VCI Issuance', Icons.badge, const Oid4vciDemo()),
      ('OID4VP', Icons.verified_user, const Oid4vpDemo()),
      ('VCALM', Icons.sync_alt, const VcalmDemo()),
      ('OID4VP mDoc', Icons.credit_card, const Oid4vpMdocDemo()),
      ('Share mDL', Icons.share, const MdlShareDemo()),
      ('Read mDL', Icons.contactless, const MdlReaderDemo()),
      ('DC API', Icons.web, const DcApiDemo()),
      ('Credential Pack', Icons.folder, const CredentialPackDemo()),
      ('Credential PDF', Icons.picture_as_pdf, const CredentialPdfDemo()),
      ('Scanner', Icons.qr_code_scanner, const ScannerDemo()),
    ];

    return Scaffold(
      appBar: AppBar(title: const Text('SpruceKit Mobile Examples')),
      body: ListView.separated(
        itemCount: demos.length,
        separatorBuilder: (context, index) => const Divider(height: 1),
        itemBuilder: (context, index) {
          final (title, icon, screen) = demos[index];
          return ListTile(
            leading: Icon(icon),
            title: Text(title),
            trailing: const Icon(Icons.chevron_right),
            onTap: () => Navigator.push(
              context,
              MaterialPageRoute(builder: (_) => screen),
            ),
          );
        },
      ),
    );
  }
}
