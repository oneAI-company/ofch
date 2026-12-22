import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'package:oneai_harness_mobile/main.dart';
import 'package:oneai_harness_mobile/models/models.dart';
import 'package:oneai_harness_mobile/screens/voice_screen.dart';
import 'package:oneai_harness_mobile/services/relay_client.dart';
import 'package:oneai_harness_mobile/services/voice_director_service.dart';
import 'package:oneai_harness_mobile/theme.dart';

void main() {
  test('parsePairingInput handles raw 6-char codes and QR deep links', () {
    final p1 = parsePairingInput('abc123');
    expect(p1, isNotNull);
    expect(p1!.code, 'ONE-ABC123');
    expect(p1.relayUrl, isNull);

    final p2 = parsePairingInput('ONE-XYZ789');
    expect(p2, isNotNull);
    expect(p2!.code, 'ONE-XYZ789');

    final p3 = parsePairingInput(
      'oneai://pair?relay=https://relay.oneai.company/&code=one-k9m2p4',
    );
    expect(p3, isNotNull);
    expect(p3!.code, 'ONE-K9M2P4');
    expect(p3.relayUrl, 'https://relay.oneai.company');

    expect(parsePairingInput('not-valid'), isNull);
    // Security: reject plaintext HTTP / non-HTTPS relay downgrade in scanned QR codes
    expect(
      parsePairingInput('oneai://pair?relay=http://evil.attacker.com&code=ONE-K9M2P4', allowDebugLoopback: false),
      isNull,
    );
    expect(validateRelayUrl('http://evil.attacker.com', allowDebugLoopback: false), isNull);
    expect(validateRelayUrl('javascript:alert(1)', allowDebugLoopback: false), isNull);
    expect(validateRelayUrl('https://relay.example.com/', allowDebugLoopback: false), 'https://relay.example.com');
    expect(isCustomRelayUrl('https://relay.example.com'), isTrue);
    expect(isCustomRelayUrl(kDefaultRelayUrl), isFalse);
  });

  test('RelayClient migrates legacy plaintext SharedPreferences token into encrypted TokenVault', () async {
    SharedPreferences.setMockInitialValues({
      'oneai_token': 'legacy-jwt-secret',
      'oneai_host_id': 'mac-1234',
      'oneai_relay_url': kDefaultRelayUrl,
    });
    final vault = MemoryTokenVault();
    final client = RelayClient(tokenVault: vault);
    await client.init();

    // Token moved into secure vault and scrubbed from plaintext SharedPreferences
    expect(await vault.read('oneai_token'), 'legacy-jwt-secret');
    final prefs = await SharedPreferences.getInstance();
    expect(prefs.getString('oneai_token'), isNull);
    expect(client.isPaired, isTrue);

    await client.unpair();
    expect(await vault.read('oneai_token'), isNull);
    client.dispose();
  });

  test('ThreadSummary parses steps, timers, and history cleanly', () {
    final thr = ThreadSummary.fromJson({
      'id': 'thr-1',
      'project_id': 'proj-1',
      'project_name': 'my-app',
      'title': 'Check prod deploy',
      'status': 'waiting',
      'model': 'gemini-2.5-pro',
      'effort': 'auto',
      'workspace_mode': 'worktree',
      'branch': 'oneai/task-1',
      'turns': 3,
      'cost_usd': 0.042,
      'max_cost_usd': 1.0,
      'ctx_tokens': 4200,
      'cache_pct': 82.0,
      'steps': [
        {'title': 'Build image', 'status': 'done'},
        {'title': 'Verify rollout', 'status': 'in_progress'},
      ],
      'timers': [
        {
          'id': 'tmr-1',
          'thread_id': 'thr-1',
          'kind': 'once',
          'label': 'Wait 2m',
          'prompt': 'Check status',
          'wake_at_ms': 1800000000000,
          'status': 'armed',
        },
      ],
    });
    expect(thr.isWaiting, isTrue);
    expect(thr.steps.length, 2);
    expect(thr.steps.first.status, 'done');
    expect(thr.timers.length, 1);
  });

  testWidgets('Unpaired app boots to PairScreen with QR and code input', (WidgetTester tester) async {
    FlutterSecureStorage.setMockInitialValues({});
    SharedPreferences.setMockInitialValues({});
    await tester.pumpWidget(const OneAiHarnessMobileApp());
    await tester.pumpAndSettle();

    expect(find.text('Pair with your Mac Harness'), findsOneWidget);
    expect(find.text('Scan QR code'), findsOneWidget);
    expect(find.text('Connect with code'), findsOneWidget);
    expect(find.byType(TextField), findsOneWidget);
  });

  testWidgets('VoiceScreen renders Voice Director orb, controls, and toggles cleanly', (WidgetTester tester) async {
    final relay = RelayClient();
    final voice = VoiceDirectorService(relay: relay);

    await tester.pumpWidget(
      MaterialApp(
        theme: buildOneAiTheme(Brightness.light),
        home: VoiceScreen(voice: voice),
      ),
    );
    await tester.pump();

    expect(find.text('Voice Director'), findsOneWidget);
    expect(find.text('Start voice · Aoede'), findsOneWidget);
    expect(find.text('Auto-report On'), findsOneWidget);

    await tester.tap(find.text('Auto-report On'));
    await tester.pump();
    expect(find.text('Auto-report Off'), findsOneWidget);

    voice.dispose();
    relay.dispose();
  });
}
