import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'package:oneai_harness_mobile/services/relay_client.dart';
import 'package:oneai_harness_mobile/services/voice_director_service.dart';

/// Relay stub that can hold back the config response or the voice socket handshake.
class _Relay {
  _Relay(this.server) {
    server.listen(_handle);
  }

  final HttpServer server;
  final configAsked = Completer<void>();
  final socketAsked = Completer<void>();
  Completer<void>? holdConfig;
  Completer<void>? holdSocket;
  int voiceInits = 0;

  Future<void> _handle(HttpRequest req) async {
    final path = req.uri.path;
    if (path == '/ws/remote/voice') {
      if (!socketAsked.isCompleted) socketAsked.complete();
      await holdSocket?.future;
      final ws = await WebSocketTransformer.upgrade(req);
      ws.listen((_) {
        voiceInits++;
        ws.add(jsonEncode({'setupComplete': {}}));
      });
      return;
    }
    if (path.startsWith('/ws/')) {
      (await WebSocketTransformer.upgrade(req)).listen((_) {});
      return;
    }
    if (path.endsWith('/voice/config')) {
      if (!configAsked.isCompleted) configAsked.complete();
      await holdConfig?.future;
    }
    req.response.headers.contentType = ContentType.json;
    req.response.write(jsonEncode({'data': []}));
    await req.response.close();
  }
}

void main() {
  late _Relay relay;
  late RelayClient client;
  late VoiceDirectorService voice;

  setUp(() async {
    relay = _Relay(await HttpServer.bind('127.0.0.1', 0));
    SharedPreferences.setMockInitialValues({
      'oneai_host_id': 'mac-1',
      'oneai_relay_url': 'http://127.0.0.1:${relay.server.port}',
    });
    final vault = MemoryTokenVault();
    await vault.write('oneai_token', 't');
    client = RelayClient(tokenVault: vault);
    await client.init();
    voice = VoiceDirectorService(relay: client);
  });

  tearDown(() async {
    voice.dispose();
    client.dispose();
    await relay.server.close(force: true);
  });

  Future<void> settle() => Future<void>.delayed(const Duration(milliseconds: 400));

  test('a call that is not ended goes live', () async {
    await voice.connect();
    await settle();
    expect(voice.status, VoiceStatus.live);
  });

  test('ending while the config loads keeps the call ended', () async {
    relay.holdConfig = Completer<void>();
    final connecting = voice.connect();
    await relay.configAsked.future;
    await voice.disconnect();
    relay.holdConfig!.complete();
    await connecting;
    await settle();
    expect(voice.status, VoiceStatus.disconnected);
    expect(relay.socketAsked.isCompleted, isFalse);
  });

  test('ending during the handshake keeps the call ended, and a new call still works', () async {
    relay.holdSocket = Completer<void>();
    final connecting = voice.connect();
    await relay.socketAsked.future;
    await voice.disconnect().timeout(const Duration(seconds: 2));
    expect(voice.status, VoiceStatus.disconnected);

    final again = voice.connect();
    relay.holdSocket!.complete();
    await Future.wait([connecting, again]);
    await settle();
    expect(voice.status, VoiceStatus.live);
    expect(relay.voiceInits, 1);
  });
}
