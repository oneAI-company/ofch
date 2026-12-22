import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:http/http.dart' as http;
import 'package:shared_preferences/shared_preferences.dart';
import 'package:web_socket_channel/io.dart';
import 'package:web_socket_channel/web_socket_channel.dart';

import '../models/models.dart';

/// Encrypted token storage abstraction backed by iOS Keychain / Android Keystore.
abstract class TokenVault {
  Future<String?> read(String key);
  Future<void> write(String key, String value);
  Future<void> delete(String key);
}

class SecureTokenVault implements TokenVault {
  SecureTokenVault([FlutterSecureStorage? storage])
      : _storage = storage ??
            const FlutterSecureStorage(
              iOptions: IOSOptions(accessibility: KeychainAccessibility.first_unlock_this_device),
            );

  final FlutterSecureStorage _storage;

  @override
  Future<String?> read(String key) => _storage.read(key: key);

  @override
  Future<void> write(String key, String value) => _storage.write(key: key, value: value);

  @override
  Future<void> delete(String key) => _storage.delete(key: key);
}

class MemoryTokenVault implements TokenVault {
  final Map<String, String> _data = {};

  @override
  Future<String?> read(String key) async => _data[key];

  @override
  Future<void> write(String key, String value) async => _data[key] = value;

  @override
  Future<void> delete(String key) async => _data.remove(key);
}

class RelayException implements Exception {
  RelayException(this.message, {this.statusCode = 0});
  final String message;
  final int statusCode;

  @override
  String toString() => message;
}

class RelayClient extends ChangeNotifier {
  RelayClient({TokenVault? tokenVault}) : _tokenVault = tokenVault ?? SecureTokenVault();

  static const _kRelayUrl = 'oneai_relay_url';
  static const _kToken = 'oneai_token';
  static const _kHostId = 'oneai_host_id';
  static const _kHostName = 'oneai_host_name';
  static const _kEmail = 'oneai_email';
  static const _kOrgId = 'oneai_org_id';
  static const _kDarkMode = 'oneai_dark_mode';

  final TokenVault _tokenVault;

  PairedConfig? _config;
  bool _initialized = false;
  bool _hostOnline = false;
  bool _wsConnected = false;
  bool _darkMode = false;
  String _lastError = '';

  WebSocketChannel? _channel;
  StreamSubscription? _wsSub;
  Timer? _pingTimer;
  Timer? _reconnectTimer;
  int _backoffSecs = 2;
  bool _disposed = false;

  final _eventsController = StreamController<Map<String, dynamic>>.broadcast();

  PairedConfig? get config => _config;
  bool get isInitialized => _initialized;
  bool get isPaired => _config != null && _config!.token.isNotEmpty;
  bool get hostOnline => _hostOnline;
  bool get wsConnected => _wsConnected;
  bool get darkMode => _darkMode;
  String get lastError => _lastError;
  Stream<Map<String, dynamic>> get events => _eventsController.stream;

  Future<void> init() async {
    final prefs = await SharedPreferences.getInstance();
    _darkMode = prefs.getBool(_kDarkMode) ?? false;

    String token = (await _tokenVault.read(_kToken))?.trim() ?? '';
    // One-time migration: scrub any legacy plaintext token from SharedPreferences into Keychain/Keystore.
    final legacyPlaintextToken = prefs.getString(_kToken)?.trim() ?? '';
    if (legacyPlaintextToken.isNotEmpty) {
      if (token.isEmpty) {
        token = legacyPlaintextToken;
        await _tokenVault.write(_kToken, token);
      }
      await prefs.remove(_kToken);
    }

    final hostId = prefs.getString(_kHostId) ?? '';
    if (token.isNotEmpty && hostId.isNotEmpty) {
      final savedRelay = prefs.getString(_kRelayUrl) ?? kDefaultRelayUrl;
      final safeRelay = validateRelayUrl(savedRelay) ?? kDefaultRelayUrl;
      _config = PairedConfig(
        relayUrl: safeRelay,
        token: token,
        hostId: hostId,
        hostName: prefs.getString(_kHostName) ?? 'Mac Harness',
        email: prefs.getString(_kEmail) ?? '',
        orgId: prefs.getString(_kOrgId) ?? '',
      );
      _connectWs();
    }
    _initialized = true;
    notifyListeners();
  }

  Future<void> toggleDarkMode() async {
    _darkMode = !_darkMode;
    notifyListeners();
    final prefs = await SharedPreferences.getInstance();
    await prefs.setBool(_kDarkMode, _darkMode);
  }

  Future<void> pairWithInput(String rawInput, {String? fallbackRelayUrl}) async {
    final parsed = parsePairingInput(rawInput);
    if (parsed == null) {
      throw RelayException('Enter a valid 6-character code (e.g. ONE-ABC123) or scan the QR code.');
    }
    final rawRelay = (parsed.relayUrl ?? fallbackRelayUrl ?? kDefaultRelayUrl).trim();
    final relay = validateRelayUrl(rawRelay);
    if (relay == null) {
      throw RelayException('Relay URL must use HTTPS.');
    }
    final deviceLabel = Platform.isAndroid
        ? 'Android Companion'
        : Platform.isIOS
            ? 'iPhone Companion'
            : 'Mobile Companion';

    final uri = Uri.parse('$relay/api/v1/remote/pair/claim');
    http.Response resp;
    try {
      resp = await http
          .post(
            uri,
            headers: const {'Content-Type': 'application/json'},
            body: jsonEncode({'code': parsed.code, 'device_name': deviceLabel}),
          )
          .timeout(const Duration(seconds: 15));
    } catch (e) {
      throw RelayException('Could not reach relay server: $e');
    }

    final body = _decodeJson(resp.body);
    if (resp.statusCode < 200 || resp.statusCode >= 300) {
      throw RelayException(
        (body['detail'] ?? 'Pairing failed (HTTP ${resp.statusCode})').toString(),
        statusCode: resp.statusCode,
      );
    }

    final cfg = PairedConfig(
      relayUrl: relay,
      token: (body['token'] ?? '').toString(),
      hostId: (body['host_id'] ?? '').toString(),
      hostName: (body['host_name'] ?? 'Mac Harness').toString(),
      email: (body['email'] ?? '').toString(),
      orgId: (body['org_id'] ?? '').toString(),
    );
    if (cfg.token.isEmpty || cfg.hostId.isEmpty) {
      throw RelayException('Relay returned an incomplete pairing response.');
    }

    await _tokenVault.write(_kToken, cfg.token);
    final prefs = await SharedPreferences.getInstance();
    await prefs.remove(_kToken); // Never persist session JWT in plaintext SharedPreferences
    await prefs.setString(_kRelayUrl, cfg.relayUrl);
    await prefs.setString(_kHostId, cfg.hostId);
    await prefs.setString(_kHostName, cfg.hostName);
    await prefs.setString(_kEmail, cfg.email);
    await prefs.setString(_kOrgId, cfg.orgId);

    _config = cfg;
    _lastError = '';
    _backoffSecs = 2;
    notifyListeners();
    _connectWs();
  }

  Future<void> unpair() async {
    _disconnectWs();
    _config = null;
    _hostOnline = false;
    _wsConnected = false;
    _lastError = '';
    await _tokenVault.delete(_kToken);
    final prefs = await SharedPreferences.getInstance();
    for (final k in [_kToken, _kHostId, _kHostName, _kEmail, _kOrgId]) {
      await prefs.remove(k);
    }
    notifyListeners();
  }

  Future<dynamic> callRpc(String action, [Map<String, dynamic> params = const {}]) async {
    final cfg = _config;
    if (cfg == null) {
      throw RelayException('Not paired with a Mac host.', statusCode: 401);
    }
    final uri = Uri.parse('${cfg.relayUrl}/api/v1/remote/hosts/${Uri.encodeComponent(cfg.hostId)}/rpc');
    http.Response resp;
    try {
      resp = await http
          .post(
            uri,
            headers: {
              'Content-Type': 'application/json',
              'Authorization': 'Bearer ${cfg.token}',
            },
            body: jsonEncode({'action': action, 'params': params}),
          )
          .timeout(const Duration(seconds: 28));
    } catch (e) {
      throw RelayException('Network error: $e');
    }

    final body = _decodeJson(resp.body);
    if (resp.statusCode == 401) {
      _lastError = 'Session expired or revoked. Please re-pair.';
      notifyListeners();
      throw RelayException(_lastError, statusCode: 401);
    }
    if (resp.statusCode == 503) {
      _hostOnline = false;
      notifyListeners();
      throw RelayException('${cfg.hostName} is offline or asleep.', statusCode: 503);
    }
    if (resp.statusCode < 200 || resp.statusCode >= 300) {
      throw RelayException(
        (body['detail'] ?? 'Request failed (HTTP ${resp.statusCode})').toString(),
        statusCode: resp.statusCode,
      );
    }
    if (!_hostOnline) {
      _hostOnline = true;
      notifyListeners();
    }
    return body['data'];
  }

  Future<List<AutopilotAgent>> listAutopilotAgents() async {
    final cfg = _config;
    if (cfg == null) return const [];
    try {
      final resp = await http
          .get(
            Uri.parse('${cfg.relayUrl}/api/v1/remote/autopilot/agents'),
            headers: {'Authorization': 'Bearer ${cfg.token}'},
          )
          .timeout(const Duration(seconds: 10));
      if (resp.statusCode != 200) return const [];
      final body = _decodeJson(resp.body);
      final list = body['agents'];
      if (list is! List) return const [];
      return list.whereType<Map<String, dynamic>>().map(AutopilotAgent.fromJson).toList();
    } catch (_) {
      return const [];
    }
  }

  void reconnectNow() {
    _backoffSecs = 2;
    _disconnectWs();
    if (isPaired) _connectWs();
  }

  void _connectWs() {
    final cfg = _config;
    if (cfg == null || _disposed) return;
    _disconnectWs();

    final wsBase = cfg.relayUrl.startsWith('https://')
        ? 'wss://${cfg.relayUrl.substring('https://'.length)}'
        : cfg.relayUrl.startsWith('http://')
            ? 'ws://${cfg.relayUrl.substring('http://'.length)}'
            : 'wss://${cfg.relayUrl}';
    // Pass JWT strictly via Authorization header (never URL query string) so tokens never land in proxy/LB logs.
    final wsUri = Uri.parse(
      '$wsBase/ws/remote/client/${Uri.encodeComponent(cfg.hostId)}',
    );

    try {
      final ch = IOWebSocketChannel.connect(
        wsUri,
        headers: {'Authorization': 'Bearer ${cfg.token}'},
      );
      // A failed handshake also reaches the stream's onError; without this it is an unhandled error too
      unawaited(ch.ready.catchError((_) {}));
      _channel = ch;
      _wsConnected = true;
      notifyListeners();

      _pingTimer = Timer.periodic(const Duration(seconds: 20), (_) {
        try {
          _channel?.sink.add(jsonEncode({'type': 'ping'}));
        } catch (_) {}
      });

      _wsSub = ch.stream.listen(
        (raw) {
          _backoffSecs = 2;
          if (raw is! String) return;
          final msg = _decodeJson(raw);
          final type = (msg['type'] ?? '').toString();
          if (type == 'host_online') {
            _hostOnline = true;
            _lastError = '';
            final name = (msg['host_name'] ?? '').toString();
            if (name.isNotEmpty && _config != null && name != _config!.hostName) {
              _config = PairedConfig(
                relayUrl: _config!.relayUrl,
                token: _config!.token,
                hostId: _config!.hostId,
                hostName: name,
                email: _config!.email,
                orgId: _config!.orgId,
              );
            }
            notifyListeners();
            _eventsController.add({'type': 'host_online'});
          } else if (type == 'host_offline') {
            _hostOnline = false;
            notifyListeners();
            _eventsController.add({'type': 'host_offline'});
          } else if (type == 'pong') {
            final on = msg['host_online'] == true;
            if (on != _hostOnline) {
              _hostOnline = on;
              notifyListeners();
            }
          } else if (type == 'host_event') {
            final ev = msg['event'];
            if (ev is Map<String, dynamic>) {
              _eventsController.add(ev);
            }
          }
        },
        onError: (_) {
          _wsConnected = false;
          notifyListeners();
          _scheduleReconnect();
        },
        onDone: () {
          _wsConnected = false;
          notifyListeners();
          _scheduleReconnect();
        },
        cancelOnError: true,
      );
    } catch (e) {
      _wsConnected = false;
      _lastError = e.toString();
      notifyListeners();
      _scheduleReconnect();
    }
  }

  void _scheduleReconnect() {
    if (_disposed || !isPaired) return;
    _reconnectTimer?.cancel();
    final delay = Duration(seconds: _backoffSecs);
    _backoffSecs = (_backoffSecs * 2).clamp(2, 15);
    _reconnectTimer = Timer(delay, _connectWs);
  }

  void _disconnectWs() {
    _reconnectTimer?.cancel();
    _reconnectTimer = null;
    _pingTimer?.cancel();
    _pingTimer = null;
    _wsSub?.cancel();
    _wsSub = null;
    try {
      _channel?.sink.close();
    } catch (_) {}
    _channel = null;
  }

  Map<String, dynamic> _decodeJson(String raw) {
    try {
      final decoded = jsonDecode(raw);
      if (decoded is Map<String, dynamic>) return decoded;
    } catch (_) {}
    return const {};
  }

  @override
  void dispose() {
    _disposed = true;
    _disconnectWs();
    _eventsController.close();
    super.dispose();
  }
}
