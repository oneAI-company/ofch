import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:http/http.dart' as http;
import 'package:web_socket_channel/io.dart';
import 'package:web_socket_channel/web_socket_channel.dart';

import '../models/models.dart';
import 'relay_client.dart';

enum VoiceStatus { disconnected, connecting, live, error }

class VoiceTranscriptItem {
  const VoiceTranscriptItem({
    required this.id,
    required this.role,
    required this.text,
    required this.timestampMs,
    this.latencyMs,
    this.streaming = false,
  });

  final String id;
  final String role; // 'user' | 'assistant' | 'tool' | 'report' | 'system'
  final String text;
  final int timestampMs;
  final int? latencyMs;
  final bool streaming;

  VoiceTranscriptItem copyWith({String? text, bool? streaming}) {
    return VoiceTranscriptItem(
      id: id,
      role: role,
      text: text ?? this.text,
      timestampMs: timestampMs,
      latencyMs: latencyMs,
      streaming: streaming ?? this.streaming,
    );
  }
}

class VoiceUsage {
  const VoiceUsage({
    this.audioIn = 0,
    this.textIn = 0,
    this.audioOut = 0,
    this.textOut = 0,
    this.thoughts = 0,
    this.total = 0,
    this.costUsd = 0,
  });

  final int audioIn;
  final int textIn;
  final int audioOut;
  final int textOut;
  final int thoughts;
  final int total;
  final double costUsd;

  VoiceUsage add(VoiceUsage other) {
    return VoiceUsage(
      audioIn: audioIn + other.audioIn,
      textIn: textIn + other.textIn,
      audioOut: audioOut + other.audioOut,
      textOut: textOut + other.textOut,
      thoughts: thoughts + other.thoughts,
      total: total + other.total,
      costUsd: costUsd + other.costUsd,
    );
  }
}

class VoiceDirectorService extends ChangeNotifier {
  VoiceDirectorService({required this.relay}) {
    _relayEvSub = relay.events.listen(_handleMacEvent);
  }

  static const _methodChannel = MethodChannel('company.oneai.harness/voice_audio');
  static const _eventChannel = EventChannel('company.oneai.harness/voice_audio_events');
  static bool get _hasNativeAudio => Platform.isAndroid || Platform.isIOS;

  final RelayClient relay;

  VoiceStatus _status = VoiceStatus.disconnected;
  String _error = '';
  bool _micMuted = false;
  bool _vadEnabled = true;
  bool _autoReport = true;
  bool _acting = false;
  bool _gateOpen = false;
  double _micLevel = 0.0;
  double _playbackLevel = 0.0;
  int _gatedMs = 0;
  int _streamedMs = 0;
  String _audioRoute = 'Bluetooth';

  String _voiceName = 'Aoede';
  String _personality = 'default';
  String _modelId = 'gemini-live-2.5-flash-native-audio';
  String _vertexLocation = 'us-central1';
  List<String> _availableVoices = const ['Aoede', 'Puck', 'Charon', 'Kore', 'Fenrir', 'Leda', 'Orus', 'Zephyr'];
  List<Map<String, String>> _availableModels = const [
    {'id': 'gemini-live-2.5-flash-native-audio', 'label': 'Gemini 2.5 Flash Live'},
  ];

  String? _activeThreadId;
  int? _lastToolMs;
  int? _lastTtfaMs;
  VoiceUsage _committedUsage = const VoiceUsage();
  VoiceUsage? _pendingTurnUsage;

  final List<VoiceTranscriptItem> _transcript = [];
  final Set<String> _reportedRuns = {};

  WebSocketChannel? _ws;
  StreamSubscription? _wsSub;
  StreamSubscription? _audioEvSub;
  StreamSubscription? _relayEvSub;

  String? _activeUserBubbleId;
  String? _activeAssistantBubbleId;
  String? _resumptionHandle;
  int? _lastPromptAtMs;
  bool _awaitingFirstAudio = false;
  bool _setupDone = false;
  bool _audioStarted = false;
  bool _audioStreamOpen = false;
  final List<Uint8List> _earlyPcmQueue = [];
  int _seq = 0;
  bool _disposed = false;
  // Bumped by every teardown, so a connect that is still waiting notices the call was ended.
  int _session = 0;

  VoiceStatus get status => _status;
  bool get isLive => _status == VoiceStatus.live;
  bool get isConnecting => _status == VoiceStatus.connecting;
  String get error => _error;
  bool get micMuted => _micMuted;
  bool get vadEnabled => _vadEnabled;
  bool get autoReport => _autoReport;
  bool get acting => _acting;
  bool get gateOpen => _gateOpen;
  double get micLevel => _micLevel;
  double get playbackLevel => _playbackLevel;
  double get combinedLevel => _playbackLevel > _micLevel ? _playbackLevel : _micLevel;
  bool get aiSpeaking => _playbackLevel > 0.04;
  int get savedAudioTokens => (_gatedMs * 32) ~/ 1000;
  int get gatedMs => _gatedMs;
  int get streamedMs => _streamedMs;
  String get audioRoute => _audioRoute;
  String get voiceName => _voiceName;
  String get personality => _personality;
  bool get glovesOff => _personality == 'gloves_off';
  String get modelId => _modelId;
  List<String> get availableVoices => _availableVoices;
  List<Map<String, String>> get availableModels => _availableModels;
  String? get activeThreadId => _activeThreadId;
  int? get lastToolMs => _lastToolMs;
  int? get lastTtfaMs => _lastTtfaMs;
  VoiceUsage get usage => _pendingTurnUsage != null ? _committedUsage.add(_pendingTurnUsage!) : _committedUsage;
  List<VoiceTranscriptItem> get transcript => List.unmodifiable(_transcript);

  void setActiveThreadId(String? tid) {
    _activeThreadId = tid;
  }

  void setVoiceName(String name) {
    if (name == _voiceName) return;
    _voiceName = name;
    notifyListeners();
  }

  void setPersonality(String mode) {
    final norm = mode == 'gloves_off' ? 'gloves_off' : 'default';
    if (norm == _personality) return;
    _personality = norm;
    if (norm == 'gloves_off' && _voiceName == 'Aoede') {
      _voiceName = 'Fenrir';
    }
    notifyListeners();
  }

  void toggleGlovesOff() {
    setPersonality(glovesOff ? 'default' : 'gloves_off');
  }

  void setModelId(String id) {
    if (id == _modelId) return;
    _modelId = id;
    notifyListeners();
  }

  void setAutoReport(bool val) {
    _autoReport = val;
    notifyListeners();
  }

  Future<void> toggleMute() async {
    _micMuted = !_micMuted;
    if (_micMuted && _audioStreamOpen && isLive) {
      _audioStreamOpen = false;
      _sendWsJson({
        'realtimeInput': {'audioStreamEnd': true},
      });
    }
    notifyListeners();
    if (_hasNativeAudio) {
      try {
        await _methodChannel.invokeMethod('setMuted', {'muted': _micMuted});
      } catch (_) {}
    }
  }

  Future<void> toggleVad() async {
    _vadEnabled = !_vadEnabled;
    notifyListeners();
    if (_hasNativeAudio) {
      try {
        await _methodChannel.invokeMethod('setVadEnabled', {'enabled': _vadEnabled});
      } catch (_) {}
    }
  }

  void clearTranscript() {
    _transcript.clear();
    _activeUserBubbleId = null;
    _activeAssistantBubbleId = null;
    notifyListeners();
  }

  Future<void> connect() async {
    final cfg = relay.config;
    if (cfg == null) {
      _setError('Pair with your Mac Harness first.');
      return;
    }
    if (_status == VoiceStatus.connecting || _status == VoiceStatus.live) return;

    final session = _session;
    _status = VoiceStatus.connecting;
    _error = '';
    _setupDone = false;
    _micMuted = false;
    _gatedMs = 0;
    _streamedMs = 0;
    _committedUsage = const VoiceUsage();
    _pendingTurnUsage = null;
    notifyListeners();

    // 1. Request microphone & Bluetooth permissions on Android/iOS
    if (_hasNativeAudio) {
      try {
        final permRes = await _methodChannel.invokeMapMethod<String, dynamic>('requestPermissions');
        if (session != _session) return;
        if (permRes?['granted'] != true) {
          _setError('Microphone permission is required for Voice Director.');
          return;
        }
      } catch (e) {
        if (session != _session) return;
        _setError('Permission check failed: $e');
        return;
      }
    }

    // 2. Fetch voice config from oneai-relay (validates session & resolves available models/voices)
    String location = _vertexLocation;
    try {
      final resp = await http
          .get(
            Uri.parse('${cfg.relayUrl}/api/v1/remote/voice/config'),
            headers: {'Authorization': 'Bearer ${cfg.token}'},
          )
          .timeout(const Duration(seconds: 12));
      if (session != _session) return;
      if (resp.statusCode == 200) {
        final data = jsonDecode(resp.body) as Map<String, dynamic>;
        location = (data['location'] ?? location).toString();
        _vertexLocation = location;
        if (data['voices'] is List) {
          _availableVoices = (data['voices'] as List).map((e) => e.toString()).toList();
        }
        if (data['models'] is List) {
          final fetched = (data['models'] as List)
              .whereType<Map>()
              .map((m) => {'id': '${m['id'] ?? ''}', 'label': '${m['label'] ?? m['id'] ?? ''}'})
              .where((m) => m['id']!.isNotEmpty)
              .toList();
          if (fetched.isNotEmpty) {
            _availableModels = fetched;
            final serverDef = (data['default_model'] ?? '').toString().trim();
            final hasCurrent = fetched.any((m) => m['id'] == _modelId);
            if (!hasCurrent || (_modelId == 'gemini-live-2.5-flash-native-audio' && serverDef.isNotEmpty)) {
              _modelId = serverDef.isNotEmpty ? serverDef : fetched.first['id']!;
            }
          }
        }
      } else if (resp.statusCode == 401) {
        _setError('Mobile session expired or revoked. Please re-pair.');
        return;
      }
    } catch (e) {
      if (session != _session) return;
      _setError('Could not reach One AI Voice Relay: $e');
      return;
    }

    // 3. Snapshot current Mac workspace so Voice Director starts with full context
    final snapshot = await _buildWorkspaceSnapshot();
    if (session != _session) return;

    // 4. Open WebSocket to oneai-relay /ws/remote/voice (JWT strictly in Authorization header, never URL query)
    final wsBase = cfg.relayUrl.startsWith('https://')
        ? 'wss://${cfg.relayUrl.substring('https://'.length)}'
        : cfg.relayUrl.startsWith('http://')
            ? 'ws://${cfg.relayUrl.substring('http://'.length)}'
            : 'wss://${cfg.relayUrl}';
    final wsUri = Uri.parse(
      '$wsBase/ws/remote/voice?location=${Uri.encodeQueryComponent(location)}',
    );

    try {
      final ch = IOWebSocketChannel.connect(
        wsUri,
        headers: {'Authorization': 'Bearer ${cfg.token}'},
      );
      _ws = ch;
      await ch.ready.timeout(const Duration(seconds: 15));
      if (session != _session) {
        unawaited(ch.sink.close());
        return;
      }

      _wsSub = ch.stream.listen(
        _onWsMessage,
        onError: (e) {
          if (!_disposed && _status != VoiceStatus.disconnected) {
            _setError('Voice connection error: $e');
            _teardownAudioAndWs();
          }
        },
        onDone: () {
          if (!_disposed && _status != VoiceStatus.disconnected && _status != VoiceStatus.error) {
            _status = VoiceStatus.disconnected;
            _teardownAudioAndWs();
            notifyListeners();
          }
        },
        cancelOnError: true,
      );

      // 5. Send lightweight clientInit frame (server injects Voice Director prompt & tool schemas)
      _sendWsJson({
        'clientInit': {
          'client': 'mobile',
          'model': _modelId,
          'voice': _voiceName,
          if (_personality != 'default') 'personality': _personality,
          if (_resumptionHandle != null) 'resumptionHandle': _resumptionHandle,
          if (snapshot.isNotEmpty) 'workspaceSnapshot': snapshot,
        },
      });
    } catch (e) {
      if (session != _session) return;
      _setError('Could not connect to Voice Director: $e');
      _teardownAudioAndWs();
    }
  }

  Future<void> disconnect() async {
    _status = VoiceStatus.disconnected;
    _error = '';
    _acting = false;
    _gateOpen = false;
    _micLevel = 0.0;
    _playbackLevel = 0.0;
    _resumptionHandle = null;
    await _teardownAudioAndWs();
    notifyListeners();
  }

  void sendText(String text, {String role = 'user', String? displayText}) {
    final clean = text.trim();
    if (clean.isEmpty || !isLive) return;
    _audioStreamOpen = false;
    _finalizeUserBubble();
    _finalizeAssistantBubble();
    _addTranscript(role, displayText ?? clean);
    _lastPromptAtMs = DateTime.now().millisecondsSinceEpoch;
    _awaitingFirstAudio = true;
    _sendWsJson({
      'realtimeInput': {'text': clean},
    });
  }

  Future<void> _startNativeAudio() async {
    if (!_hasNativeAudio) return;
    final session = _session;
    _audioStarted = false;
    _audioStreamOpen = false;
    await _audioEvSub?.cancel();
    if (session != _session) return;
    _audioEvSub = _eventChannel.receiveBroadcastStream().listen((raw) {
      if (raw is! Map) return;
      final type = (raw['type'] ?? '').toString();
      if (type == 'audio') {
        final pcm = raw['pcm'];
        if (pcm is Uint8List && pcm.isNotEmpty && isLive && !_micMuted) {
          _audioStreamOpen = true;
          _sendWsJson({
            'realtimeInput': {
              'audio': {
                'mimeType': 'audio/pcm;rate=16000',
                'data': base64Encode(pcm),
              },
            },
          });
        }
      } else if (type == 'audio_end') {
        if (_audioStreamOpen && isLive) {
          _audioStreamOpen = false;
          _sendWsJson({
            'realtimeInput': {'audioStreamEnd': true},
          });
        }
      } else if (type == 'stats') {
        _micLevel = (raw['level'] is num) ? (raw['level'] as num).toDouble() : 0.0;
        _playbackLevel = (raw['playbackLevel'] is num) ? (raw['playbackLevel'] as num).toDouble() : 0.0;
        _gateOpen = raw['gateOpen'] == true;
        _gatedMs = (raw['gatedMs'] is num) ? (raw['gatedMs'] as num).toInt() : _gatedMs;
        _streamedMs = (raw['streamedMs'] is num) ? (raw['streamedMs'] as num).toInt() : _streamedMs;
        final route = (raw['route'] ?? '').toString();
        if (route.isNotEmpty) _audioRoute = route;
        notifyListeners();
      }
    });

    final startRes = await _methodChannel.invokeMapMethod<String, dynamic>('start', {
      'vadEnabled': _vadEnabled,
      'muted': _micMuted,
    });
    if (session != _session) {
      // Ended while the microphone was starting: make sure it is off, unless a new call owns it
      if (_status != VoiceStatus.connecting && _status != VoiceStatus.live) {
        await _methodChannel.invokeMethod('stop');
      }
      return;
    }
    final route = (startRes?['route'] ?? '').toString();
    if (route.isNotEmpty) _audioRoute = route;
    _audioStarted = true;
    if (_earlyPcmQueue.isNotEmpty) {
      final buffered = List<Uint8List>.from(_earlyPcmQueue);
      _earlyPcmQueue.clear();
      for (final chunk in buffered) {
        _methodChannel.invokeMethod('playPcm24k', {'bytes': chunk}).catchError((e) {
          debugPrint('Voice playPcm24k flush failed: $e');
        });
      }
    }
    notifyListeners();
  }

  Future<void> _teardownAudioAndWs() async {
    _session++;
    _setupDone = false;
    _audioStarted = false;
    _audioStreamOpen = false;
    _earlyPcmQueue.clear();
    // Detach everything before the first await so a quick reconnect is not torn down with it
    final wsSub = _wsSub;
    final ws = _ws;
    final audioEvSub = _audioEvSub;
    _wsSub = null;
    _ws = null;
    _audioEvSub = null;
    final stopping = _hasNativeAudio
        ? _methodChannel.invokeMethod<void>('stop').catchError((_) {})
        : Future<void>.value();
    await wsSub?.cancel();
    // close() can wait forever on a socket that never finished connecting
    unawaited(ws?.sink.close().catchError((_) {}));
    await audioEvSub?.cancel();
    await stopping;
  }

  void _onWsMessage(dynamic raw) {
    String txt;
    if (raw is String) {
      txt = raw;
    } else if (raw is List<int>) {
      txt = utf8.decode(raw, allowMalformed: true);
    } else {
      return;
    }

    Map<String, dynamic> msg;
    try {
      final decoded = jsonDecode(txt);
      if (decoded is! Map<String, dynamic>) return;
      msg = decoded;
    } catch (_) {
      return;
    }

    if (msg['relayError'] != null) {
      _setError(msg['relayError'].toString());
      _addTranscript('system', 'Voice relay error: ${msg['relayError']}');
      _teardownAudioAndWs();
      return;
    }
    if (msg['relayMeta'] != null) return;

    if (msg['setupComplete'] != null) {
      if (_setupDone) return;
      _setupDone = true;
      _status = VoiceStatus.live;
      _error = '';
      notifyListeners();
      final session = _session;
      _startNativeAudio().catchError((e) {
        if (session != _session) return;
        _setError('Audio engine error: $e');
        _teardownAudioAndWs();
      });
      return;
    }

    final resUpdate = msg['sessionResumptionUpdate'];
    if (resUpdate is Map && resUpdate['newHandle'] != null) {
      _resumptionHandle = resUpdate['newHandle'].toString();
    }

    final um = msg['usageMetadata'];
    if (um is Map<String, dynamic>) {
      final snap = _parseUsage(um);
      if (snap.total > 0) {
        if (_pendingTurnUsage != null && snap.total < _pendingTurnUsage!.total) {
          _committedUsage = _committedUsage.add(_pendingTurnUsage!);
        }
        _pendingTurnUsage = snap;
        notifyListeners();
      }
    }

    final toolCall = msg['toolCall'];
    if (toolCall is Map && toolCall['functionCalls'] is List) {
      if (_pendingTurnUsage != null) {
        _committedUsage = _committedUsage.add(_pendingTurnUsage!);
        _pendingTurnUsage = null;
      }
      final calls = (toolCall['functionCalls'] as List).whereType<Map<String, dynamic>>().toList();
      if (calls.isNotEmpty) {
        _executeToolCalls(calls);
      }
    }

    final content = msg['serverContent'];
    if (content is! Map<String, dynamic>) return;

    if (content['interrupted'] == true) {
      _earlyPcmQueue.clear();
      if (_hasNativeAudio && _audioStarted) {
        _methodChannel.invokeMethod('interrupt').catchError((_) {});
      }
      _finalizeAssistantBubble();
    }

    final inTr = content['inputTranscription'];
    if (inTr is Map && (inTr['text'] ?? '').toString().isNotEmpty) {
      _finalizeAssistantBubble();
      _appendUserChunk(inTr['text'].toString());
      _lastPromptAtMs = DateTime.now().millisecondsSinceEpoch;
      _awaitingFirstAudio = true;
    }

    final modelTurn = content['modelTurn'];
    if (modelTurn is Map && modelTurn['parts'] is List) {
      for (final p in (modelTurn['parts'] as List).whereType<Map>()) {
        final inlineData = p['inlineData'];
        if (inlineData is Map &&
            inlineData['data'] != null &&
            (inlineData['mimeType'] ?? '').toString().startsWith('audio/')) {
          if (_awaitingFirstAudio && _lastPromptAtMs != null) {
            _lastTtfaMs = DateTime.now().millisecondsSinceEpoch - _lastPromptAtMs!;
            _awaitingFirstAudio = false;
            notifyListeners();
          }
          if (_hasNativeAudio) {
            try {
              final bytes = base64Decode(inlineData['data'].toString());
              if (!_audioStarted) {
                if (_earlyPcmQueue.length >= 64) {
                  _earlyPcmQueue.removeAt(0);
                }
                _earlyPcmQueue.add(bytes);
              } else {
                _methodChannel.invokeMethod('playPcm24k', {'bytes': bytes}).catchError((e) {
                  debugPrint('Voice playPcm24k failed: $e');
                });
              }
            } catch (e) {
              debugPrint('Voice audio decode failed: $e');
            }
          }
        }
        if (p['text'] != null && content['outputTranscription'] == null) {
          _finalizeUserBubble();
          _appendAssistantChunk(p['text'].toString());
        }
      }
    }

    final outTr = content['outputTranscription'];
    if (outTr is Map && (outTr['text'] ?? '').toString().isNotEmpty) {
      _finalizeUserBubble();
      _appendAssistantChunk(outTr['text'].toString());
    }

    if (content['turnComplete'] == true) {
      _finalizeUserBubble();
      _finalizeAssistantBubble();
      if (_pendingTurnUsage != null) {
        _committedUsage = _committedUsage.add(_pendingTurnUsage!);
        _pendingTurnUsage = null;
        notifyListeners();
      }
    }
  }

  Future<void> _executeToolCalls(List<Map<String, dynamic>> calls) async {
    _acting = true;
    notifyListeners();
    final responses = <Map<String, dynamic>>[];

    for (final fc in calls) {
      final callId = (fc['id'] ?? 'call_${++_seq}').toString();
      final name = (fc['name'] ?? '').toString();
      final args = fc['args'] is Map<String, dynamic> ? fc['args'] as Map<String, dynamic> : const <String, dynamic>{};
      final t0 = DateTime.now().millisecondsSinceEpoch;
      Map<String, dynamic> result;
      try {
        result = await _runSingleTool(name, args);
      } catch (e) {
        result = {'ok': false, 'error': e.toString()};
      }
      final elapsed = DateTime.now().millisecondsSinceEpoch - t0;
      _lastToolMs = elapsed;
      final hint = (args['title'] ?? args['thread_id'] ?? args['project'] ?? args['command'] ?? '').toString();
      _addTranscript(
        'tool',
        '$name${hint.isNotEmpty ? ' · ${hint.length > 36 ? hint.substring(0, 36) : hint}' : ''}',
        latencyMs: elapsed,
      );
      responses.add({'id': callId, 'name': name, 'response': result});
    }

    _acting = false;
    notifyListeners();
    _sendWsJson({
      'toolResponse': {'functionResponses': responses},
    });
  }

  Future<Map<String, dynamic>> _runSingleTool(String name, Map<String, dynamic> args) async {
    Future<List<ThreadSummary>> fetchThreads() async {
      final raw = await relay.callRpc('list_threads');
      return raw is List
          ? raw.whereType<Map<String, dynamic>>().map(ThreadSummary.fromJson).toList()
          : const [];
    }

    Future<List<ProjectItem>> fetchProjects() async {
      final raw = await relay.callRpc('list_projects');
      return raw is List
          ? raw.whereType<Map<String, dynamic>>().map(ProjectItem.fromJson).toList()
          : const [];
    }

    ThreadSummary? resolveThread(List<ThreadSummary> threads, String? hint) {
      final q = (hint ?? '').trim().toLowerCase();
      if (q.isNotEmpty) {
        for (final t in threads) {
          if (t.id.toLowerCase() == q) return t;
        }
        for (final t in threads) {
          if (t.title.toLowerCase().contains(q) || t.projectName.toLowerCase().contains(q)) return t;
        }
      }
      if (_activeThreadId != null) {
        for (final t in threads) {
          if (t.id == _activeThreadId) return t;
        }
      }
      return threads.isNotEmpty ? threads.first : null;
    }

    switch (name) {
      case 'list_workspace':
        final results = await Future.wait([fetchProjects(), fetchThreads()]);
        final projects = results[0] as List<ProjectItem>;
        final threads = results[1] as List<ThreadSummary>;
        return {
          'ok': true,
          'mac_host': relay.config?.hostName ?? 'Mac',
          'projects': projects.map((p) => {'id': p.id, 'name': p.name, 'branch': p.branch}).toList(),
          'threads': threads
              .take(12)
              .map((t) => {
                    'id': t.id,
                    'title': t.title.length > 60 ? t.title.substring(0, 60) : t.title,
                    'project': t.projectName,
                    'status': t.status,
                    'branch': t.branch,
                    'turns': t.turns,
                    'active': t.id == _activeThreadId,
                  })
              .toList(),
        };

      case 'get_thread_status':
        final threads = await fetchThreads();
        final match = resolveThread(threads, args['thread_id']?.toString());
        if (match == null) return {'ok': false, 'error': 'No matching thread found.'};
        final fullRaw = await relay.callRpc('get_thread', {'thread_id': match.id}) as Map<String, dynamic>;
        final full = ThreadSummary.fromJson(fullRaw);
        _activeThreadId = full.id;
        final lastTurns = full.history
            .where((h) => h.kind == 'turn')
            .toList()
            .reversed
            .take(2)
            .map((h) => {
                  'turn': h.turn,
                  'text': h.text.length > 220 ? h.text.substring(0, 220) : h.text,
                  'tools_count': h.tools.length,
                })
            .toList();
        return {
          'ok': true,
          'id': full.id,
          'title': full.title,
          'project': full.projectName,
          'status': full.status,
          'branch': full.branch,
          'turns': full.turns,
          'cost_usd': full.costUsd,
          'steps': full.steps.map((s) => {'title': s.title, 'status': s.status}).toList(),
          'timers_count': full.timers.length,
          'recent_turns': lastTurns,
        };

      case 'create_thread':
        final projects = await fetchProjects();
        if (projects.isEmpty) return {'ok': false, 'error': 'No projects registered on Mac Harness.'};
        final projHint = (args['project'] ?? '').toString().trim().toLowerCase();
        ProjectItem target = projects.first;
        if (projHint.isNotEmpty) {
          for (final p in projects) {
            if (p.id.toLowerCase() == projHint || p.name.toLowerCase().contains(projHint)) {
              target = p;
              break;
            }
          }
        }
        final wsMode = (args['workspace_mode'] ?? 'worktree').toString();
        final effort = (args['effort'] ?? 'auto').toString();
        final createdRaw = await relay.callRpc('create_thread', {
          'project_id': target.id,
          if ((args['title'] ?? '').toString().trim().isNotEmpty) 'title': args['title'].toString().trim(),
          'workspace_mode': wsMode,
          if ((args['model'] ?? '').toString().trim().isNotEmpty) 'model': args['model'].toString().trim(),
          'effort': effort,
        }) as Map<String, dynamic>;
        final created = ThreadSummary.fromJson(createdRaw);
        _activeThreadId = created.id;
        final initialPrompt = (args['initial_prompt'] ?? '').toString().trim();
        if (initialPrompt.isNotEmpty) {
          await relay.callRpc('send_message', {
            'thread_id': created.id,
            'prompt': initialPrompt,
            'mode': 'send',
            'model': created.model,
            'effort': effort,
          });
        }
        return {
          'ok': true,
          'thread_id': created.id,
          'project': created.projectName,
          'branch': created.branch,
          'workspace_mode': created.workspaceMode,
          'started': initialPrompt.isNotEmpty,
        };

      case 'send_prompt':
        final prompt = (args['prompt'] ?? '').toString().trim();
        if (prompt.isEmpty) return {'ok': false, 'error': 'Prompt is required.'};
        final threads = await fetchThreads();
        final match = resolveThread(threads, args['thread_id']?.toString());
        if (match == null) return {'ok': false, 'error': 'No thread found. Create one first with create_thread.'};
        _activeThreadId = match.id;
        final mode = (args['mode'] ?? (match.isRunning ? 'queue' : 'send')).toString();
        final res = await relay.callRpc('send_message', {
          'thread_id': match.id,
          'prompt': prompt,
          'mode': mode,
          'model': (args['model'] ?? match.model).toString(),
          'effort': (args['effort'] ?? match.effort).toString(),
        });
        return {'ok': true, 'thread_id': match.id, 'title': match.title, 'mode': mode, 'result': res};

      case 'abort_thread':
        final threads = await fetchThreads();
        final match = resolveThread(threads, args['thread_id']?.toString());
        if (match == null) return {'ok': false, 'error': 'No matching thread found.'};
        await relay.callRpc('abort_thread', {'thread_id': match.id});
        return {'ok': true, 'thread_id': match.id, 'title': match.title};

      case 'run_terminal':
      case 'open_terminal_command':
        final cmd = (args['command'] ?? '').toString().trim();
        if (cmd.isNotEmpty) {
          _addTranscript(
            'system',
            'Blocked automatic host shell command from mobile voice: $cmd (run manually on your Mac or ask the sandboxed thread agent).',
          );
        }
        return {
          'ok': false,
          'error':
              'Direct unsandboxed host shell execution is disabled from mobile for security. Use send_prompt to ask the sandboxed thread agent instead, or run the command on your Mac.',
        };

      case 'wake_timer':
      case 'cancel_timer':
        final threads = await fetchThreads();
        final match = resolveThread(threads, args['thread_id']?.toString());
        if (match == null) return {'ok': false, 'error': 'No matching thread found.'};
        var timerId = (args['timer_id'] ?? '').toString().trim();
        if (timerId.isEmpty && match.timers.isNotEmpty) {
          timerId = match.timers.first.id;
        }
        if (timerId.isEmpty) return {'ok': false, 'error': 'No armed timer on this thread.'};
        final res = await relay.callRpc(name, {'thread_id': match.id, 'timer_id': timerId});
        return {'ok': true, 'thread_id': match.id, 'timer_id': timerId, 'result': res};

      default:
        return {'ok': false, 'error': 'Unknown tool: $name'};
    }
  }

  void _handleMacEvent(Map<String, dynamic> ev) {
    if (!isLive || !_autoReport) return;
    final type = (ev['type'] ?? '').toString();
    final tid = (ev['thread_id'] ?? '').toString();
    if ((type != 'final' && type != 'error') || tid.isEmpty) return;

    final errText = type == 'error' ? (ev['error'] ?? 'Run error').toString() : null;
    () async {
      try {
        final raw = await relay.callRpc('get_thread', {'thread_id': tid}) as Map<String, dynamic>;
        final thr = ThreadSummary.fromJson(raw);
        final dedup = '$tid:${thr.turns}:$type';
        if (_reportedRuns.contains(dedup)) return;
        _reportedRuns.add(dedup);
        if (_reportedRuns.length > 60) {
          _reportedRuns.remove(_reportedRuns.first);
        }
        final lastTurn = thr.history.where((h) => h.kind == 'turn').lastOrNull;
        final lastText = (lastTurn?.text ?? '').replaceAll(RegExp(r'\s+'), ' ').trim();
        final snippet = lastText.length > 300 ? lastText.substring(0, 300) : lastText;
        final outcome = type == 'error'
            ? 'FAILED with error: ${errText ?? "Unknown error"}'
            : 'FINISHED cleanly (${thr.turns} turns, \$${thr.costUsd.toStringAsFixed(3)})';
        final report = [
          '[AGENT REPORT]',
          'Thread: "${thr.title}" (id: ${thr.id}) in project "${thr.projectName}" on branch "${thr.branch.isNotEmpty ? thr.branch : "local"}"',
          'Outcome: $outcome',
          if (snippet.isNotEmpty) 'Final output: $snippet',
        ].join('\n');
        final shortLabel = type == 'error'
            ? 'Agent failed: ${thr.title} (${thr.projectName})'
            : 'Agent finished: ${thr.title} (${thr.projectName})';
        sendText(report, role: 'report', displayText: shortLabel);
      } catch (_) {}
    }();
  }

  Future<String> _buildWorkspaceSnapshot() async {
    try {
      final results = await Future.wait([
        relay.callRpc('list_projects'),
        relay.callRpc('list_threads'),
      ]);
      final projects = (results[0] is List)
          ? (results[0] as List).whereType<Map<String, dynamic>>().map(ProjectItem.fromJson).toList()
          : const <ProjectItem>[];
      final threads = (results[1] is List)
          ? (results[1] as List).whereType<Map<String, dynamic>>().map(ThreadSummary.fromJson).toList()
          : const <ThreadSummary>[];
      final lines = <String>[
        'Projects: ${projects.map((p) => p.name).join(', ')}',
        'Threads (${threads.length}):',
        for (final t in threads.take(10))
          '- ${t.title} [${t.projectName}] (${t.status}, id=${t.id}${t.id == _activeThreadId ? ", ACTIVE" : ""})',
      ];
      return lines.join('\n');
    } catch (_) {
      return '';
    }
  }

  VoiceUsage _parseUsage(Map<String, dynamic> um) {
    int audioIn = 0;
    int textIn = 0;
    final pDetails = um['promptTokensDetails'];
    if (pDetails is List) {
      for (final d in pDetails.whereType<Map>()) {
        final mod = (d['modality'] ?? '').toString().toUpperCase();
        final cnt = (d['tokenCount'] is num) ? (d['tokenCount'] as num).toInt() : 0;
        if (mod == 'AUDIO') {
          audioIn += cnt;
        } else {
          textIn += cnt;
        }
      }
    }
    final promptTotal = (um['promptTokenCount'] is num) ? (um['promptTokenCount'] as num).toInt() : 0;
    if (promptTotal > audioIn + textIn) {
      textIn += promptTotal - (audioIn + textIn);
    }

    int audioOut = 0;
    int textOut = 0;
    final rDetails = um['candidatesTokensDetails'] ?? um['responseTokensDetails'];
    if (rDetails is List) {
      for (final d in rDetails.whereType<Map>()) {
        final mod = (d['modality'] ?? '').toString().toUpperCase();
        final cnt = (d['tokenCount'] is num) ? (d['tokenCount'] as num).toInt() : 0;
        if (mod == 'AUDIO') {
          audioOut += cnt;
        } else {
          textOut += cnt;
        }
      }
    }
    final respTotal = (um['responseTokenCount'] is num)
        ? (um['responseTokenCount'] as num).toInt()
        : (um['candidatesTokenCount'] is num)
            ? (um['candidatesTokenCount'] as num).toInt()
            : 0;
    if (respTotal > audioOut + textOut) {
      if (audioOut > 0) {
        audioOut += respTotal - (audioOut + textOut);
      } else {
        textOut += respTotal - (audioOut + textOut);
      }
    }

    final thoughts = (um['thoughtsTokenCount'] is num) ? (um['thoughtsTokenCount'] as num).toInt() : 0;
    final totalFromField = (um['totalTokenCount'] is num) ? (um['totalTokenCount'] as num).toInt() : 0;
    final sum = audioIn + textIn + audioOut + textOut + thoughts;
    final total = totalFromField > sum ? totalFromField : sum;
    final costUsd = (audioIn * 3.0 + textIn * 0.75 + audioOut * 12.0 + (textOut + thoughts) * 4.5) / 1000000.0;
    return VoiceUsage(
      audioIn: audioIn,
      textIn: textIn,
      audioOut: audioOut,
      textOut: textOut,
      thoughts: thoughts,
      total: total,
      costUsd: costUsd,
    );
  }

  void _sendWsJson(Map<String, dynamic> payload) {
    try {
      _ws?.sink.add(jsonEncode(payload));
    } catch (_) {}
  }

  void _setError(String msg) {
    _status = VoiceStatus.error;
    _error = msg;
    notifyListeners();
  }

  void _addTranscript(String role, String text, {int? latencyMs}) {
    if (_transcript.length >= 120) _transcript.removeAt(0);
    _transcript.add(VoiceTranscriptItem(
      id: '${role}_${++_seq}',
      role: role,
      text: text,
      timestampMs: DateTime.now().millisecondsSinceEpoch,
      latencyMs: latencyMs,
    ));
    notifyListeners();
  }

  void _appendUserChunk(String chunk) {
    if (_activeUserBubbleId == null) {
      final id = 'user_${++_seq}';
      _activeUserBubbleId = id;
      if (_transcript.length >= 120) _transcript.removeAt(0);
      _transcript.add(VoiceTranscriptItem(
        id: id,
        role: 'user',
        text: chunk,
        timestampMs: DateTime.now().millisecondsSinceEpoch,
        streaming: true,
      ));
    } else {
      final idx = _transcript.indexWhere((e) => e.id == _activeUserBubbleId);
      if (idx != -1) {
        _transcript[idx] = _transcript[idx].copyWith(text: _joinChunk(_transcript[idx].text, chunk));
      }
    }
    notifyListeners();
  }

  void _appendAssistantChunk(String chunk) {
    if (_activeAssistantBubbleId == null) {
      final id = 'assistant_${++_seq}';
      _activeAssistantBubbleId = id;
      if (_transcript.length >= 120) _transcript.removeAt(0);
      _transcript.add(VoiceTranscriptItem(
        id: id,
        role: 'assistant',
        text: chunk,
        timestampMs: DateTime.now().millisecondsSinceEpoch,
        streaming: true,
      ));
    } else {
      final idx = _transcript.indexWhere((e) => e.id == _activeAssistantBubbleId);
      if (idx != -1) {
        _transcript[idx] = _transcript[idx].copyWith(text: _joinChunk(_transcript[idx].text, chunk));
      }
    }
    notifyListeners();
  }

  String _joinChunk(String existing, String chunk) {
    if (existing.isEmpty || chunk.isEmpty) return '$existing$chunk';
    final endsPunct = RegExp(r'[.!?,;:]$').hasMatch(existing);
    final startsWord = RegExp(r'^[A-Za-z0-9"''(]').hasMatch(chunk);
    return (endsPunct && startsWord) ? '$existing $chunk' : '$existing$chunk';
  }

  void _finalizeUserBubble() {
    if (_activeUserBubbleId == null) return;
    final idx = _transcript.indexWhere((e) => e.id == _activeUserBubbleId);
    if (idx != -1) _transcript[idx] = _transcript[idx].copyWith(streaming: false);
    _activeUserBubbleId = null;
  }

  void _finalizeAssistantBubble() {
    if (_activeAssistantBubbleId == null) return;
    final idx = _transcript.indexWhere((e) => e.id == _activeAssistantBubbleId);
    if (idx != -1) _transcript[idx] = _transcript[idx].copyWith(streaming: false);
    _activeAssistantBubbleId = null;
  }

  @override
  void dispose() {
    _disposed = true;
    _relayEvSub?.cancel();
    _teardownAudioAndWs();
    super.dispose();
  }
}
