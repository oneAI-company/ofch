import 'package:flutter/foundation.dart';

const String kDefaultRelayUrl = 'https://relay.oneai.company';

const List<(String value, String label, String meta)> kEffortOptions = [
  ('auto', 'Auto', 'adaptive'),
  ('low', 'Low', ''),
  ('medium', 'Medium', ''),
  ('high', 'High', ''),
  ('xhigh', 'XHigh', ''),
];

String effortDisplayLabel(String value) {
  for (final opt in kEffortOptions) {
    if (opt.$1 == value) return opt.$2;
  }
  return 'Auto';
}

class ParsedPairingInput {
  const ParsedPairingInput({required this.code, this.relayUrl});

  final String code;
  final String? relayUrl;
}

/// Strictly validates a relay server URL.
/// Enforces `https://` to prevent MITM/phishing downgrade from scanned QR codes
/// (allows loopback `http://127.0.0.1` / `http://localhost` only in debug builds).
String? validateRelayUrl(String raw, {bool allowDebugLoopback = kDebugMode}) {
  final trimmed = raw.trim().replaceAll(RegExp(r'/+$'), '');
  if (trimmed.isEmpty) return null;
  final uri = Uri.tryParse(trimmed);
  if (uri == null || !uri.hasScheme || uri.host.isEmpty) return null;
  final scheme = uri.scheme.toLowerCase();
  final host = uri.host.toLowerCase();
  final isLoopback = host == '127.0.0.1' || host == 'localhost' || host == '::1';
  if (scheme == 'https') {
    return uri.replace(query: null, fragment: null).toString().replaceAll(RegExp(r'/+$'), '');
  }
  if (scheme == 'http' && allowDebugLoopback && isLoopback) {
    return uri.replace(query: null, fragment: null).toString().replaceAll(RegExp(r'/+$'), '');
  }
  return null;
}

bool isCustomRelayUrl(String relayUrl) {
  final parsed = Uri.tryParse(relayUrl.trim());
  final def = Uri.tryParse(kDefaultRelayUrl);
  if (parsed == null || def == null) return true;
  return parsed.host.toLowerCase() != def.host.toLowerCase();
}

/// Parses either a plain 6-char pairing code (`ABC123` / `ONE-ABC123`)
/// or a scanned/pasted QR deep link (`oneai://pair?relay=https://...&code=ONE-ABC123`).
/// Rejects links whose `relay` parameter is not a valid HTTPS URL.
ParsedPairingInput? parsePairingInput(String raw, {bool allowDebugLoopback = kDebugMode}) {
  final trimmed = raw.trim();
  if (trimmed.isEmpty) return null;

  if (trimmed.startsWith('oneai://') || trimmed.startsWith('https://') || trimmed.startsWith('http://')) {
    final uri = Uri.tryParse(trimmed);
    if (uri != null) {
      final code = uri.queryParameters['code']?.trim() ?? '';
      final rawRelay = uri.queryParameters['relay']?.trim();
      final norm = _normalizeCode(code);
      if (norm != null) {
        String? safeRelay;
        if (rawRelay != null && rawRelay.isNotEmpty) {
          safeRelay = validateRelayUrl(rawRelay, allowDebugLoopback: allowDebugLoopback);
          if (safeRelay == null) {
            return null;
          }
        }
        return ParsedPairingInput(
          code: norm,
          relayUrl: safeRelay,
        );
      }
    }
  }

  final norm = _normalizeCode(trimmed);
  if (norm != null) {
    return ParsedPairingInput(code: norm);
  }
  return null;
}

String? _normalizeCode(String input) {
  final clean = input.toUpperCase().replaceAll(RegExp(r'[^A-Z0-9]'), '');
  if (clean.startsWith('ONE') && clean.length == 9) {
    return 'ONE-${clean.substring(3)}';
  }
  if (clean.length == 6) {
    return 'ONE-$clean';
  }
  return null;
}

class PairedConfig {
  const PairedConfig({
    required this.relayUrl,
    required this.token,
    required this.hostId,
    required this.hostName,
    required this.email,
    required this.orgId,
  });

  final String relayUrl;
  final String token;
  final String hostId;
  final String hostName;
  final String email;
  final String orgId;
}

class ProjectItem {
  const ProjectItem({
    required this.id,
    required this.name,
    required this.path,
    this.branch = '',
    this.isGit = false,
  });

  final String id;
  final String name;
  final String path;
  final String branch;
  final bool isGit;

  factory ProjectItem.fromJson(Map<String, dynamic> j) {
    return ProjectItem(
      id: (j['id'] ?? '').toString(),
      name: (j['name'] ?? '').toString(),
      path: (j['path'] ?? '').toString(),
      branch: (j['branch'] ?? '').toString(),
      isGit: j['is_git'] == true,
    );
  }
}

class ModelSpec {
  const ModelSpec({required this.id, required this.label, required this.provider});

  final String id;
  final String label;
  final String provider;

  factory ModelSpec.fromJson(Map<String, dynamic> j) {
    return ModelSpec(
      id: (j['id'] ?? '').toString(),
      label: (j['label'] ?? j['id'] ?? '').toString(),
      provider: (j['provider'] ?? '').toString(),
    );
  }
}

class PlanStep {
  const PlanStep({required this.title, required this.status});

  final String title;
  final String status;

  factory PlanStep.fromJson(Map<String, dynamic> j) {
    return PlanStep(
      title: (j['title'] ?? '').toString(),
      status: (j['status'] ?? 'pending').toString(),
    );
  }
}

class ThreadTimer {
  const ThreadTimer({
    required this.id,
    required this.threadId,
    required this.kind,
    required this.label,
    required this.prompt,
    required this.wakeAtMs,
    required this.status,
  });

  final String id;
  final String threadId;
  final String kind;
  final String label;
  final String prompt;
  final int wakeAtMs;
  final String status;

  factory ThreadTimer.fromJson(Map<String, dynamic> j) {
    return ThreadTimer(
      id: (j['id'] ?? '').toString(),
      threadId: (j['thread_id'] ?? '').toString(),
      kind: (j['kind'] ?? 'once').toString(),
      label: (j['label'] ?? '').toString(),
      prompt: (j['prompt'] ?? '').toString(),
      wakeAtMs: (j['wake_at_ms'] is num) ? (j['wake_at_ms'] as num).toInt() : 0,
      status: (j['status'] ?? '').toString(),
    );
  }
}

class ToolRecord {
  const ToolRecord({
    required this.kind,
    required this.cmd,
    required this.summary,
    required this.exit,
    required this.duration,
    required this.output,
  });

  final String kind;
  final String cmd;
  final String summary;
  final int exit;
  final String duration;
  final String output;

  factory ToolRecord.fromJson(Map<String, dynamic> j) {
    return ToolRecord(
      kind: (j['kind'] ?? 'bash').toString(),
      cmd: (j['cmd'] ?? '').toString(),
      summary: (j['summary'] ?? '').toString(),
      exit: (j['exit'] is num) ? (j['exit'] as num).toInt() : 0,
      duration: (j['duration'] ?? '').toString(),
      output: (j['output'] ?? '').toString(),
    );
  }
}

class HistoryItem {
  const HistoryItem({
    required this.kind,
    this.text = '',
    this.steered = false,
    this.turn = 0,
    this.model = '',
    this.thinkingLevel = '',
    this.costUsd = 0,
    this.cachePct = 0,
    this.tools = const [],
  });

  final String kind;
  final String text;
  final bool steered;
  final int turn;
  final String model;
  final String thinkingLevel;
  final double costUsd;
  final double cachePct;
  final List<ToolRecord> tools;

  factory HistoryItem.fromJson(Map<String, dynamic> j) {
    final rawTools = j['tools'];
    final tools = rawTools is List
        ? rawTools.whereType<Map<String, dynamic>>().map(ToolRecord.fromJson).toList()
        : const <ToolRecord>[];
    return HistoryItem(
      kind: (j['kind'] ?? 'turn').toString(),
      text: (j['text'] ?? '').toString(),
      steered: j['steered'] == true,
      turn: (j['turn'] is num) ? (j['turn'] as num).toInt() : 0,
      model: (j['model'] ?? '').toString(),
      thinkingLevel: (j['thinking_level'] ?? '').toString(),
      costUsd: (j['cost_usd'] is num) ? (j['cost_usd'] as num).toDouble() : 0,
      cachePct: (j['cache_pct'] is num) ? (j['cache_pct'] as num).toDouble() : 0,
      tools: tools,
    );
  }
}

class ThreadSummary {
  const ThreadSummary({
    required this.id,
    required this.projectId,
    required this.projectName,
    required this.title,
    required this.status,
    required this.model,
    required this.effort,
    required this.workspaceMode,
    required this.branch,
    required this.turns,
    required this.costUsd,
    required this.maxCostUsd,
    required this.ctxTokens,
    required this.cachePct,
    this.timers = const [],
    this.steps = const [],
    this.queuedPrompts = const [],
    this.history = const [],
  });

  final String id;
  final String projectId;
  final String projectName;
  final String title;
  final String status;
  final String model;
  final String effort;
  final String workspaceMode;
  final String branch;
  final int turns;
  final double costUsd;
  final double maxCostUsd;
  final int ctxTokens;
  final double cachePct;
  final List<ThreadTimer> timers;
  final List<PlanStep> steps;
  final List<String> queuedPrompts;
  final List<HistoryItem> history;

  bool get isRunning => status == 'running';
  bool get isWaiting => status == 'waiting';
  bool get isError => status.startsWith('error') || status == 'failed';

  ThreadSummary copyWith({
    String? status,
    String? model,
    String? effort,
    List<PlanStep>? steps,
    List<ThreadTimer>? timers,
    List<String>? queuedPrompts,
  }) {
    return ThreadSummary(
      id: id,
      projectId: projectId,
      projectName: projectName,
      title: title,
      status: status ?? this.status,
      model: model ?? this.model,
      effort: effort ?? this.effort,
      workspaceMode: workspaceMode,
      branch: branch,
      turns: turns,
      costUsd: costUsd,
      maxCostUsd: maxCostUsd,
      ctxTokens: ctxTokens,
      cachePct: cachePct,
      timers: timers ?? this.timers,
      steps: steps ?? this.steps,
      queuedPrompts: queuedPrompts ?? this.queuedPrompts,
      history: history,
    );
  }

  factory ThreadSummary.fromJson(Map<String, dynamic> j) {
    final rawTimers = j['timers'];
    final rawSteps = j['steps'];
    final rawQueued = j['queued_prompts'];
    final rawHist = j['history'];
    return ThreadSummary(
      id: (j['id'] ?? '').toString(),
      projectId: (j['project_id'] ?? '').toString(),
      projectName: (j['project_name'] ?? 'Workspace').toString(),
      title: (j['title'] ?? 'New thread').toString(),
      status: (j['status'] ?? 'idle').toString(),
      model: (j['model'] ?? 'gemini-2.5-pro').toString(),
      effort: (j['effort'] ?? 'auto').toString(),
      workspaceMode: (j['workspace_mode'] ?? 'worktree').toString(),
      branch: (j['branch'] ?? '').toString(),
      turns: (j['turns'] is num) ? (j['turns'] as num).toInt() : 0,
      costUsd: (j['cost_usd'] is num) ? (j['cost_usd'] as num).toDouble() : 0,
      maxCostUsd: (j['max_cost_usd'] is num) ? (j['max_cost_usd'] as num).toDouble() : 0.0,
      ctxTokens: (j['ctx_tokens'] is num) ? (j['ctx_tokens'] as num).toInt() : 0,
      cachePct: (j['cache_pct'] is num) ? (j['cache_pct'] as num).toDouble() : 0,
      timers: rawTimers is List
          ? rawTimers.whereType<Map<String, dynamic>>().map(ThreadTimer.fromJson).toList()
          : const [],
      steps: rawSteps is List
          ? rawSteps.whereType<Map<String, dynamic>>().map(PlanStep.fromJson).toList()
          : const [],
      queuedPrompts: rawQueued is List ? rawQueued.map((e) => e.toString()).toList() : const [],
      history: rawHist is List
          ? rawHist.whereType<Map<String, dynamic>>().map(HistoryItem.fromJson).toList()
          : const [],
    );
  }
}

class ArtifactMeta {
  const ArtifactMeta({
    required this.name,
    required this.kind,
    required this.version,
    required this.size,
  });

  final String name;
  final String kind;
  final int version;
  final int size;

  factory ArtifactMeta.fromJson(Map<String, dynamic> j) {
    return ArtifactMeta(
      name: (j['name'] ?? '').toString(),
      kind: (j['kind'] ?? 'code').toString(),
      version: (j['current_version'] is num) ? (j['current_version'] as num).toInt() : 1,
      size: (j['size'] is num) ? (j['size'] as num).toInt() : 0,
    );
  }
}

class ArtifactDetail {
  const ArtifactDetail({
    required this.name,
    required this.kind,
    required this.version,
    required this.content,
  });

  final String name;
  final String kind;
  final int version;
  final String content;

  factory ArtifactDetail.fromJson(Map<String, dynamic> j) {
    final meta = j['meta'] is Map<String, dynamic> ? j['meta'] as Map<String, dynamic> : const <String, dynamic>{};
    return ArtifactDetail(
      name: (meta['name'] ?? '').toString(),
      kind: (j['kind'] ?? meta['kind'] ?? 'code').toString(),
      version: (j['version'] is num) ? (j['version'] as num).toInt() : 1,
      content: (j['content'] ?? '').toString(),
    );
  }
}

class AutopilotAgent {
  const AutopilotAgent({
    required this.slug,
    required this.name,
    required this.repo,
    required this.status,
    required this.model,
    this.mission = '',
  });

  final String slug;
  final String name;
  final String repo;
  final String status;
  final String model;
  final String mission;

  factory AutopilotAgent.fromJson(Map<String, dynamic> j) {
    return AutopilotAgent(
      slug: (j['slug'] ?? '').toString(),
      name: (j['name'] ?? j['slug'] ?? '').toString(),
      repo: (j['repo'] ?? '').toString(),
      status: (j['status'] ?? 'active').toString(),
      model: (j['model'] ?? '').toString(),
      mission: (j['mission'] ?? '').toString(),
    );
  }
}
