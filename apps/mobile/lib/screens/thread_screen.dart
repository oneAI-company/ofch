import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';

import '../models/models.dart';
import '../services/relay_client.dart';
import '../services/voice_director_service.dart';
import '../theme.dart';
import 'voice_screen.dart';

class ThreadScreen extends StatefulWidget {
  const ThreadScreen({
    super.key,
    required this.client,
    this.voice,
    required this.threadId,
    this.initial,
    this.models = const [],
  });

  final RelayClient client;
  final VoiceDirectorService? voice;
  final String threadId;
  final ThreadSummary? initial;
  final List<ModelSpec> models;

  @override
  State<ThreadScreen> createState() => _ThreadScreenState();
}

class _ThreadScreenState extends State<ThreadScreen> {
  ThreadSummary? _thread;
  List<ArtifactMeta> _artifacts = const [];
  bool _loading = true;
  bool _sending = false;
  String _error = '';

  String _livePhase = '';
  String _liveSummary = '';
  bool _stepsExpanded = true;

  final _composerCtrl = TextEditingController();
  final _scrollCtrl = ScrollController();
  StreamSubscription<Map<String, dynamic>>? _evSub;
  Timer? _clockTimer;
  Timer? _debounceRefresh;
  int _nowMs = DateTime.now().millisecondsSinceEpoch;

  @override
  void initState() {
    super.initState();
    _thread = widget.initial;
    widget.voice?.setActiveThreadId(widget.threadId);
    _refresh();
    _clockTimer = Timer.periodic(const Duration(seconds: 1), (_) {
      if (!mounted) return;
      if ((_thread?.timers.isNotEmpty ?? false)) {
        setState(() => _nowMs = DateTime.now().millisecondsSinceEpoch);
      }
    });
    _evSub = widget.client.events.listen(_handleEvent);
  }

  @override
  void dispose() {
    _evSub?.cancel();
    _clockTimer?.cancel();
    _debounceRefresh?.cancel();
    _composerCtrl.dispose();
    _scrollCtrl.dispose();
    super.dispose();
  }

  void _handleEvent(Map<String, dynamic> ev) {
    final type = (ev['type'] ?? '').toString();
    final tid = (ev['thread_id'] ?? '').toString();
    if (tid.isNotEmpty && tid != widget.threadId) return;

    if (type == 'tool_start') {
      final turn = ev['turn'] ?? '';
      final tool = ev['tool'] ?? 'bash';
      final summary = (ev['summary'] ?? '').toString().trim();
      final cmd = (ev['command'] ?? '').toString().replaceAll(RegExp(r'\s+'), ' ').trim();
      setState(() {
        _livePhase = 'Turn $turn · $tool';
        _liveSummary = summary.isNotEmpty ? summary : cmd;
        if (_thread != null && !_thread!.isRunning) {
          _thread = _thread!.copyWith(status: 'running');
        }
      });
    } else if (type == 'steps_updated') {
      final rawSteps = ev['steps'];
      if (rawSteps is List && _thread != null) {
        final parsed = rawSteps.whereType<Map<String, dynamic>>().map(PlanStep.fromJson).toList();
        setState(() => _thread = _thread!.copyWith(steps: parsed));
      }
    } else if (type == 'final' || type == 'aborted' || type == 'error') {
      setState(() {
        _livePhase = '';
        _liveSummary = '';
      });
      _scheduleRefresh();
    } else if ([
      'host_online',
      'turn_start',
      'turn_end',
      'tool_end',
      'timers_changed',
      'timer_fired',
      'artifacts_changed',
      'thread_updated',
    ].contains(type)) {
      _scheduleRefresh();
    }
  }

  void _scheduleRefresh() {
    _debounceRefresh?.cancel();
    _debounceRefresh = Timer(const Duration(milliseconds: 220), () {
      if (mounted) _refresh(silent: true);
    });
  }

  Future<void> _refresh({bool silent = false}) async {
    if (!silent) {
      setState(() {
        _loading = true;
        _error = '';
      });
    }
    try {
      final results = await Future.wait([
        widget.client.callRpc('get_thread', {'thread_id': widget.threadId}),
        widget.client.callRpc('list_artifacts', {'thread_id': widget.threadId}),
      ]);
      final thr = ThreadSummary.fromJson(results[0] as Map<String, dynamic>);
      final artWrap = results[1] as Map<String, dynamic>;
      final rawArts = artWrap['artifacts'];
      final arts = rawArts is List
          ? rawArts.whereType<Map<String, dynamic>>().map(ArtifactMeta.fromJson).toList()
          : const <ArtifactMeta>[];

      if (!mounted) return;
      final hadTurns = _thread?.history.length ?? 0;
      setState(() {
        _thread = thr;
        _artifacts = arts;
        _loading = false;
        _error = '';
        if (!thr.isRunning) {
          _livePhase = '';
          _liveSummary = '';
        }
      });
      if (thr.history.length > hadTurns) {
        WidgetsBinding.instance.addPostFrameCallback((_) => _scrollToBottom());
      }
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _error = e.toString();
        _loading = false;
      });
    }
  }

  void _scrollToBottom() {
    if (!_scrollCtrl.hasClients) return;
    _scrollCtrl.animateTo(
      _scrollCtrl.position.maxScrollExtent,
      duration: const Duration(milliseconds: 220),
      curve: Curves.easeOut,
    );
  }

  Future<void> _send(String mode) async {
    final text = _composerCtrl.text.trim();
    if (text.isEmpty || _sending) return;
    setState(() => _sending = true);
    try {
      await widget.client.callRpc('send_message', {
        'thread_id': widget.threadId,
        'prompt': text,
        'mode': mode,
        'model': _thread?.model ?? (widget.models.isNotEmpty ? widget.models.first.id : 'gemini-2.5-pro'),
        'effort': _thread?.effort ?? 'auto',
      });
      _composerCtrl.clear();
      await _refresh(silent: true);
      WidgetsBinding.instance.addPostFrameCallback((_) => _scrollToBottom());
    } catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.toString())));
      }
    } finally {
      if (mounted) setState(() => _sending = false);
    }
  }

  Future<void> _abort() async {
    try {
      await widget.client.callRpc('abort_thread', {'thread_id': widget.threadId});
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(const SnackBar(content: Text('Stopping run…')));
      }
    } catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.toString())));
      }
    }
  }

  Future<void> _wakeTimer(String timerId) async {
    try {
      await widget.client.callRpc('wake_timer', {'thread_id': widget.threadId, 'timer_id': timerId});
      await _refresh(silent: true);
    } catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.toString())));
      }
    }
  }

  Future<void> _cancelTimer(String timerId) async {
    try {
      await widget.client.callRpc('cancel_timer', {'thread_id': widget.threadId, 'timer_id': timerId});
      await _refresh(silent: true);
    } catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.toString())));
      }
    }
  }

  Future<void> _deleteQueued(int index) async {
    try {
      await widget.client.callRpc('delete_queued', {'thread_id': widget.threadId, 'index': index});
      await _refresh(silent: true);
    } catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.toString())));
      }
    }
  }

  String _modelLabel(String id) {
    for (final m in widget.models) {
      if (m.id == id) return m.label;
    }
    return id;
  }

  Future<void> _pickModel() async {
    final opts = widget.models.isNotEmpty
        ? widget.models
        : const [ModelSpec(id: 'gemini-2.5-pro', label: 'Gemini 2.5 Pro', provider: 'vertex')];
    final current = _thread?.model ?? opts.first.id;
    final picked = await showModalBottomSheet<String>(
      context: context,
      backgroundColor: context.pal.surface,
      shape: const RoundedRectangleBorder(borderRadius: BorderRadius.vertical(top: Radius.circular(14))),
      builder: (ctx) {
        final pal = ctx.pal;
        return SafeArea(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Padding(
                padding: const EdgeInsets.fromLTRB(18, 14, 18, 8),
                child: Align(
                  alignment: Alignment.centerLeft,
                  child: Text('Model', style: TextStyle(fontSize: 16, fontWeight: FontWeight.w600, color: pal.inkPrimary)),
                ),
              ),
              Divider(color: pal.borderSubtle, height: 1),
              for (final m in opts)
                ListTile(
                  dense: true,
                  title: Text(m.label, style: TextStyle(fontSize: 14.5, color: pal.inkPrimary)),
                  trailing: m.id == current
                      ? Icon(Icons.check, size: 18, color: pal.pine)
                      : Text(m.provider, style: TextStyle(fontFamily: 'monospace', fontSize: 11.5, color: pal.inkMuted)),
                  onTap: () => Navigator.of(ctx).pop(m.id),
                ),
            ],
          ),
        );
      },
    );
    if (picked != null && picked != current && _thread != null) {
      setState(() => _thread = _thread!.copyWith(model: picked));
      try {
        await widget.client.callRpc('patch_thread', {'thread_id': widget.threadId, 'model': picked});
      } catch (e) {
        if (mounted) ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.toString())));
      }
    }
  }

  Future<void> _pickEffort() async {
    final current = _thread?.effort.isNotEmpty == true ? _thread!.effort : 'auto';
    final picked = await showModalBottomSheet<String>(
      context: context,
      backgroundColor: context.pal.surface,
      shape: const RoundedRectangleBorder(borderRadius: BorderRadius.vertical(top: Radius.circular(14))),
      builder: (ctx) {
        final pal = ctx.pal;
        return SafeArea(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Padding(
                padding: const EdgeInsets.fromLTRB(18, 14, 18, 8),
                child: Align(
                  alignment: Alignment.centerLeft,
                  child: Text('Thinking Effort', style: TextStyle(fontSize: 16, fontWeight: FontWeight.w600, color: pal.inkPrimary)),
                ),
              ),
              Divider(color: pal.borderSubtle, height: 1),
              for (final opt in kEffortOptions)
                ListTile(
                  dense: true,
                  title: Text(opt.$2, style: TextStyle(fontSize: 14.5, color: pal.inkPrimary)),
                  trailing: opt.$1 == current
                      ? Icon(Icons.check, size: 18, color: pal.pine)
                      : (opt.$3.isNotEmpty
                          ? Text(opt.$3, style: TextStyle(fontFamily: 'monospace', fontSize: 11.5, color: pal.pine))
                          : null),
                  onTap: () => Navigator.of(ctx).pop(opt.$1),
                ),
            ],
          ),
        );
      },
    );
    if (picked != null && picked != current && _thread != null) {
      setState(() => _thread = _thread!.copyWith(effort: picked));
      try {
        await widget.client.callRpc('patch_thread', {'thread_id': widget.threadId, 'effort': picked});
      } catch (e) {
        if (mounted) ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.toString())));
      }
    }
  }

  Future<void> _openArtifactsSheet() async {
    await showModalBottomSheet<void>(
      context: context,
      isScrollControlled: true,
      backgroundColor: context.pal.surface,
      shape: const RoundedRectangleBorder(
        borderRadius: BorderRadius.vertical(top: Radius.circular(14)),
      ),
      builder: (ctx) {
        return DraggableScrollableSheet(
          expand: false,
          initialChildSize: 0.65,
          maxChildSize: 0.92,
          builder: (_, sc) {
            final pal = ctx.pal;
            if (_artifacts.isEmpty) {
              return Center(
                child: Text('No artifacts in this thread yet.', style: TextStyle(color: pal.inkMuted)),
              );
            }
            return Column(
              children: [
                Padding(
                  padding: const EdgeInsets.fromLTRB(18, 16, 12, 10),
                  child: Row(
                    mainAxisAlignment: MainAxisAlignment.spaceBetween,
                    children: [
                      Text('Artifacts (${_artifacts.length})',
                          style: TextStyle(fontSize: 17, fontWeight: FontWeight.w600, color: pal.inkPrimary)),
                      IconButton(
                        onPressed: () => Navigator.of(ctx).pop(),
                        icon: Icon(Icons.close, size: 20, color: pal.inkMuted),
                      ),
                    ],
                  ),
                ),
                Divider(color: pal.borderSubtle, height: 1),
                Expanded(
                  child: ListView.separated(
                    controller: sc,
                    itemCount: _artifacts.length,
                    separatorBuilder: (_, _) => Divider(color: pal.borderSubtle, height: 1),
                    itemBuilder: (_, i) {
                      final a = _artifacts[i];
                      return ListTile(
                        title: Text(a.name, style: TextStyle(fontSize: 14.5, color: pal.inkPrimary)),
                        subtitle: Text(
                          '${a.kind.toUpperCase()} · v${a.version} · ${(a.size / 1024).toStringAsFixed(1)} KB',
                          style: TextStyle(fontFamily: 'monospace', fontSize: 11.5, color: pal.inkMuted),
                        ),
                        trailing: Icon(Icons.chevron_right, size: 18, color: pal.inkMuted),
                        onTap: () => _openArtifactDetail(a),
                      );
                    },
                  ),
                ),
              ],
            );
          },
        );
      },
    );
  }

  Future<void> _openArtifactDetail(ArtifactMeta meta) async {
    try {
      final raw = await widget.client.callRpc('get_artifact', {
        'thread_id': widget.threadId,
        'name': meta.name,
      });
      final detail = ArtifactDetail.fromJson(raw as Map<String, dynamic>);
      if (!mounted) return;
      await Navigator.of(context).push(
        MaterialPageRoute(builder: (_) => _ArtifactViewerScreen(detail: detail)),
      );
    } catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.toString())));
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final pal = context.pal;
    final thr = _thread;
    final isRunning = thr?.isRunning ?? false;
    final hasTimers = (thr?.timers.isNotEmpty ?? false);
    final hasSteps = (thr?.steps.isNotEmpty ?? false);
    final queued = thr?.queuedPrompts ?? const <String>[];

    return Scaffold(
      appBar: AppBar(
        titleSpacing: 0,
        title: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          mainAxisSize: MainAxisSize.min,
          children: [
            Text(
              thr?.title ?? 'Thread',
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(fontSize: 15.5, fontWeight: FontWeight.w600, color: pal.inkPrimary),
            ),
            if (thr != null)
              Text(
                '${thr.projectName} · T${thr.turns} · ${thr.cachePct.round()}% cached · \$${thr.costUsd.toStringAsFixed(3)}',
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(fontFamily: 'monospace', fontSize: 11, color: pal.inkMuted),
              ),
          ],
        ),
        actions: [
          if (widget.voice != null)
            ListenableBuilder(
              listenable: widget.voice!,
              builder: (_, _) {
                final live = widget.voice!.isLive;
                return IconButton(
                  tooltip: live ? 'Voice Director (Live)' : 'Open Voice Director',
                  onPressed: () {
                    Navigator.of(context).push(
                      MaterialPageRoute(builder: (_) => VoiceScreen(voice: widget.voice!)),
                    );
                  },
                  icon: Icon(
                    live ? Icons.graphic_eq : Icons.mic_none,
                    color: live ? pal.pine : pal.inkPrimary,
                    size: 21,
                  ),
                );
              },
            ),
          if (_artifacts.isNotEmpty)
            TextButton.icon(
              onPressed: _openArtifactsSheet,
              style: TextButton.styleFrom(foregroundColor: pal.pine),
              icon: const Icon(Icons.layers_outlined, size: 17),
              label: Text('${_artifacts.length}', style: const TextStyle(fontFamily: 'monospace', fontSize: 12.5)),
            ),
          if (isRunning)
            IconButton(
              tooltip: 'Stop run',
              onPressed: _abort,
              icon: Icon(Icons.stop_circle_outlined, color: pal.error, size: 22),
            ),
        ],
      ),
      body: Column(
        children: [
          Divider(color: pal.borderSubtle, height: 1),
          if (_error.isNotEmpty)
            Container(
              width: double.infinity,
              color: pal.surfaceSubtle,
              padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 8),
              child: Text(_error, style: TextStyle(color: pal.error, fontSize: 12.5)),
            ),

          // Live Turn Stream
          Expanded(
            child: _loading && (thr?.history.isEmpty ?? true)
                ? Center(child: CircularProgressIndicator(strokeWidth: 2, color: pal.pine))
                : RefreshIndicator(
                    onRefresh: () => _refresh(),
                    color: pal.pine,
                    child: ListView(
                      controller: _scrollCtrl,
                      padding: const EdgeInsets.fromLTRB(16, 14, 16, 20),
                      children: [
                        if (thr == null || thr.history.isEmpty)
                          Padding(
                            padding: const EdgeInsets.symmetric(vertical: 48),
                            child: Text(
                              'Send a prompt below to run your Mac Harness remotely.',
                              textAlign: TextAlign.center,
                              style: TextStyle(fontSize: 14, color: pal.inkMuted),
                            ),
                          )
                        else
                          for (final item in thr.history) _HistoryBlock(item: item),

                        if (isRunning) _LiveActivityCard(phase: _livePhase, summary: _liveSummary, onStop: _abort),

                        if (hasTimers)
                          for (final tm in thr!.timers)
                            _TimerCard(
                              timer: tm,
                              nowMs: _nowMs,
                              onWake: () => _wakeTimer(tm.id),
                              onCancel: () => _cancelTimer(tm.id),
                            ),
                      ],
                    ),
                  ),
          ),

          // Live update_steps checklist docked above composer
          if (hasSteps)
            _StepsCard(
              steps: thr!.steps,
              expanded: _stepsExpanded,
              onToggle: () => setState(() => _stepsExpanded = !_stepsExpanded),
            ),

          // Queued messages tray
          if (queued.isNotEmpty)
            Container(
              width: double.infinity,
              padding: const EdgeInsets.fromLTRB(14, 8, 14, 8),
              decoration: BoxDecoration(
                color: pal.surfaceSubtle,
                border: Border(top: BorderSide(color: pal.borderSubtle)),
              ),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    'QUEUED (${queued.length})',
                    style: TextStyle(fontFamily: 'monospace', fontSize: 10.5, fontWeight: FontWeight.w600, color: pal.inkMuted),
                  ),
                  const SizedBox(height: 4),
                  for (var i = 0; i < queued.length; i++)
                    Row(
                      children: [
                        Expanded(
                          child: Text(
                            queued[i],
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(fontSize: 13, color: pal.inkPrimary),
                          ),
                        ),
                        IconButton(
                          visualDensity: VisualDensity.compact,
                          padding: EdgeInsets.zero,
                          constraints: const BoxConstraints(minWidth: 28, minHeight: 28),
                          onPressed: () => _deleteQueued(i),
                          icon: Icon(Icons.close, size: 15, color: pal.inkMuted),
                        ),
                      ],
                    ),
                ],
              ),
            ),

          // Bottom Composer
          SafeArea(
            top: false,
            child: Container(
              padding: const EdgeInsets.fromLTRB(12, 8, 12, 10),
              decoration: BoxDecoration(
                color: pal.surface,
                border: Border(top: BorderSide(color: pal.border)),
              ),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Row(
                    crossAxisAlignment: CrossAxisAlignment.end,
                    children: [
                      Expanded(
                        child: TextField(
                          controller: _composerCtrl,
                          minLines: 1,
                          maxLines: 4,
                          textInputAction: TextInputAction.newline,
                          style: TextStyle(fontSize: 14.5, color: pal.inkPrimary),
                          decoration: InputDecoration(
                            hintText: isRunning ? 'Queue or steer next turn…' : 'Ask anything in this workspace…',
                            isDense: true,
                            contentPadding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
                          ),
                        ),
                      ),
                      const SizedBox(width: 8),
                      if (isRunning) ...[
                        OutlinedButton(
                          onPressed: _sending ? null : () => _send('queue'),
                          style: OutlinedButton.styleFrom(
                            foregroundColor: pal.inkPrimary,
                            side: BorderSide(color: pal.border),
                            minimumSize: const Size(0, 42),
                            padding: const EdgeInsets.symmetric(horizontal: 10),
                            shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(8)),
                          ),
                          child: const Text('Queue', style: TextStyle(fontSize: 13)),
                        ),
                        const SizedBox(width: 6),
                        FilledButton(
                          onPressed: _sending ? null : () => _send('steer'),
                          style: FilledButton.styleFrom(
                            backgroundColor: pal.pine,
                            foregroundColor: Theme.of(context).colorScheme.onPrimary,
                            minimumSize: const Size(0, 42),
                            padding: const EdgeInsets.symmetric(horizontal: 12),
                            shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(8)),
                            elevation: 0,
                          ),
                          child: const Text('Steer', style: TextStyle(fontSize: 13, fontWeight: FontWeight.w600)),
                        ),
                      ] else
                        FilledButton(
                          onPressed: _sending ? null : () => _send('send'),
                          style: FilledButton.styleFrom(
                            backgroundColor: pal.pine,
                            foregroundColor: Theme.of(context).colorScheme.onPrimary,
                            minimumSize: const Size(44, 42),
                            padding: const EdgeInsets.symmetric(horizontal: 14),
                            shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(8)),
                            elevation: 0,
                          ),
                          child: _sending
                              ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2))
                              : const Icon(Icons.arrow_upward, size: 19),
                        ),
                    ],
                  ),
                  const SizedBox(height: 6),
                  Row(
                    children: [
                      InkWell(
                        onTap: _pickModel,
                        borderRadius: BorderRadius.circular(5),
                        child: Padding(
                          padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 3),
                          child: Row(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              Text(
                                _modelLabel(thr?.model ?? (widget.models.isNotEmpty ? widget.models.first.id : 'gemini-2.5-pro')),
                                style: TextStyle(fontSize: 12, color: pal.inkSecondary),
                              ),
                              Icon(Icons.keyboard_arrow_down, size: 15, color: pal.inkMuted),
                            ],
                          ),
                        ),
                      ),
                      const SizedBox(width: 4),
                      InkWell(
                        onTap: _pickEffort,
                        borderRadius: BorderRadius.circular(5),
                        child: Padding(
                          padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 3),
                          child: Row(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              Text(
                                effortDisplayLabel(thr?.effort ?? 'auto'),
                                style: TextStyle(
                                  fontSize: 12,
                                  fontWeight: (thr?.effort ?? 'auto') == 'auto' ? FontWeight.w600 : FontWeight.w400,
                                  color: (thr?.effort ?? 'auto') == 'auto' ? pal.pine : pal.inkSecondary,
                                ),
                              ),
                              Icon(Icons.keyboard_arrow_down, size: 15, color: pal.inkMuted),
                            ],
                          ),
                        ),
                      ),
                    ],
                  ),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }
}

class _HistoryBlock extends StatelessWidget {
  const _HistoryBlock({required this.item});
  final HistoryItem item;

  @override
  Widget build(BuildContext context) {
    final pal = context.pal;
    if (item.kind == 'user') {
      return Container(
        margin: const EdgeInsets.only(bottom: 16, top: 4),
        padding: const EdgeInsets.only(left: 12, top: 2, bottom: 2),
        decoration: BoxDecoration(
          border: Border(left: BorderSide(color: pal.pine, width: 2.5)),
        ),
        child: SelectableText(
          item.text,
          style: TextStyle(fontSize: 15, height: 1.48, fontWeight: FontWeight.w500, color: pal.inkPrimary),
        ),
      );
    }

    return Padding(
      padding: const EdgeInsets.only(bottom: 18),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            children: [
              Container(
                padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
                decoration: BoxDecoration(
                  color: pal.pineSoft,
                  borderRadius: BorderRadius.circular(4),
                ),
                child: Text(
                  'T${item.turn}',
                  style: TextStyle(fontFamily: 'monospace', fontSize: 11, fontWeight: FontWeight.w600, color: pal.pine),
                ),
              ),
              const SizedBox(width: 7),
              Expanded(
                child: Text(
                  [
                    item.model,
                    if (item.thinkingLevel.isNotEmpty) item.thinkingLevel,
                    if (item.costUsd > 0) '\$${item.costUsd.toStringAsFixed(3)}',
                  ].join(' · '),
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(fontFamily: 'monospace', fontSize: 11, color: pal.inkMuted),
                ),
              ),
            ],
          ),
          if (item.tools.isNotEmpty) ...[
            const SizedBox(height: 8),
            for (final tool in item.tools) _ToolRow(tool: tool),
          ],
          if (item.text.trim().isNotEmpty) ...[
            const SizedBox(height: 8),
            MarkdownBody(
              data: item.text,
              selectable: true,
              styleSheet: MarkdownStyleSheet(
                p: TextStyle(fontSize: 14.5, height: 1.56, color: pal.inkPrimary),
                code: TextStyle(
                  fontFamily: 'monospace',
                  fontSize: 12.5,
                  color: pal.inkPrimary,
                  backgroundColor: pal.surfaceSubtle,
                ),
                codeblockDecoration: BoxDecoration(
                  color: pal.surfaceSubtle,
                  borderRadius: BorderRadius.circular(6),
                  border: Border.all(color: pal.borderSubtle),
                ),
                blockquoteDecoration: BoxDecoration(
                  border: Border(left: BorderSide(color: pal.border, width: 2.5)),
                ),
              ),
            ),
          ],
        ],
      ),
    );
  }
}

class _ToolRow extends StatefulWidget {
  const _ToolRow({required this.tool});
  final ToolRecord tool;

  @override
  State<_ToolRow> createState() => _ToolRowState();
}

class _ToolRowState extends State<_ToolRow> {
  bool _open = false;

  @override
  Widget build(BuildContext context) {
    final pal = context.pal;
    final t = widget.tool;
    final label = t.summary.isNotEmpty ? t.summary : t.cmd.replaceAll(RegExp(r'\s+'), ' ').trim();
    return Container(
      margin: const EdgeInsets.only(bottom: 5),
      decoration: BoxDecoration(
        color: pal.surface,
        borderRadius: BorderRadius.circular(6),
        border: Border.all(color: pal.borderSubtle),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          InkWell(
            onTap: () => setState(() => _open = !_open),
            borderRadius: BorderRadius.circular(6),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 7),
              child: Row(
                children: [
                  Text(
                    t.kind.toUpperCase(),
                    style: TextStyle(fontFamily: 'monospace', fontSize: 10.5, fontWeight: FontWeight.w600, color: pal.pine),
                  ),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      label,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(fontFamily: 'monospace', fontSize: 12, color: pal.inkSecondary),
                    ),
                  ),
                  const SizedBox(width: 6),
                  Text(
                    '${t.exit == 0 ? "ok" : "exit ${t.exit}"}${t.duration.isNotEmpty ? " · ${t.duration}" : ""}',
                    style: TextStyle(
                      fontFamily: 'monospace',
                      fontSize: 10.5,
                      color: t.exit == 0 ? pal.inkMuted : pal.error,
                    ),
                  ),
                ],
              ),
            ),
          ),
          if (_open)
            Container(
              padding: const EdgeInsets.fromLTRB(10, 6, 10, 10),
              decoration: BoxDecoration(
                color: pal.surfaceSubtle,
                border: Border(top: BorderSide(color: pal.borderSubtle)),
              ),
              child: SelectableText(
                '\$ ${t.cmd}\n${t.output.length > 2400 ? "${t.output.substring(0, 2400)}\n…(truncated)" : t.output}',
                style: TextStyle(fontFamily: 'monospace', fontSize: 11.5, height: 1.4, color: pal.inkSecondary),
              ),
            ),
        ],
      ),
    );
  }
}

class _LiveActivityCard extends StatelessWidget {
  const _LiveActivityCard({required this.phase, required this.summary, required this.onStop});
  final String phase;
  final String summary;
  final VoidCallback onStop;

  @override
  Widget build(BuildContext context) {
    final pal = context.pal;
    return Container(
      margin: const EdgeInsets.only(bottom: 14),
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
      decoration: BoxDecoration(
        color: pal.pineSoft,
        borderRadius: BorderRadius.circular(8),
        border: Border.all(color: pal.pine.withValues(alpha: 0.25)),
      ),
      child: Row(
        children: [
          SizedBox(
            width: 14,
            height: 14,
            child: CircularProgressIndicator(strokeWidth: 2, color: pal.pine),
          ),
          const SizedBox(width: 10),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  phase.isNotEmpty ? phase : 'Agent running on Mac…',
                  style: TextStyle(fontFamily: 'monospace', fontSize: 11.5, fontWeight: FontWeight.w600, color: pal.pine),
                ),
                if (summary.isNotEmpty)
                  Text(
                    summary,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(fontSize: 12.5, color: pal.inkPrimary),
                  ),
              ],
            ),
          ),
          TextButton(
            onPressed: onStop,
            child: Text('Stop', style: TextStyle(color: pal.error, fontWeight: FontWeight.w600)),
          ),
        ],
      ),
    );
  }
}

class _TimerCard extends StatelessWidget {
  const _TimerCard({
    required this.timer,
    required this.nowMs,
    required this.onWake,
    required this.onCancel,
  });

  final ThreadTimer timer;
  final int nowMs;
  final VoidCallback onWake;
  final VoidCallback onCancel;

  String _formatRemaining(int ms) {
    if (ms <= 0) return 'waking…';
    final secs = (ms / 1000).ceil();
    final h = secs ~/ 3600;
    final m = (secs % 3600) ~/ 60;
    final s = secs % 60;
    if (h > 0) return '${h}h ${m}m left';
    if (m > 0) return '${m}m ${s}s left';
    return '${s}s left';
  }

  @override
  Widget build(BuildContext context) {
    final pal = context.pal;
    final rem = timer.wakeAtMs - nowMs;
    return Container(
      margin: const EdgeInsets.only(bottom: 12),
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
      decoration: BoxDecoration(
        color: pal.surface,
        borderRadius: BorderRadius.circular(8),
        border: Border.all(color: pal.amber.withValues(alpha: 0.45)),
      ),
      child: Row(
        children: [
          Icon(Icons.schedule, size: 17, color: pal.amber),
          const SizedBox(width: 9),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  timer.label.isNotEmpty ? timer.label : 'Scheduled check-back',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(fontSize: 13.5, fontWeight: FontWeight.w500, color: pal.inkPrimary),
                ),
                Text(
                  _formatRemaining(rem),
                  style: TextStyle(fontFamily: 'monospace', fontSize: 11.5, color: pal.amber),
                ),
              ],
            ),
          ),
          TextButton(
            onPressed: onWake,
            style: TextButton.styleFrom(padding: const EdgeInsets.symmetric(horizontal: 8), minimumSize: Size.zero),
            child: Text('Wake now', style: TextStyle(color: pal.pine, fontSize: 12.5, fontWeight: FontWeight.w600)),
          ),
          IconButton(
            visualDensity: VisualDensity.compact,
            onPressed: onCancel,
            icon: Icon(Icons.close, size: 16, color: pal.inkMuted),
          ),
        ],
      ),
    );
  }
}

class _StepsCard extends StatelessWidget {
  const _StepsCard({
    required this.steps,
    required this.expanded,
    required this.onToggle,
  });

  final List<PlanStep> steps;
  final bool expanded;
  final VoidCallback onToggle;

  @override
  Widget build(BuildContext context) {
    final pal = context.pal;
    final doneCount = steps.where((s) => s.status == 'done' || s.status == 'skipped').length;
    return Container(
      margin: const EdgeInsets.fromLTRB(12, 0, 12, 8),
      decoration: BoxDecoration(
        color: pal.surface,
        borderRadius: BorderRadius.circular(10),
        border: Border.all(color: pal.border),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          InkWell(
            onTap: onToggle,
            borderRadius: BorderRadius.circular(10),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
              child: Row(
                children: [
                  Icon(Icons.checklist, size: 15, color: pal.pine),
                  const SizedBox(width: 7),
                  Text(
                    'PLAN · $doneCount/${steps.length}',
                    style: TextStyle(fontFamily: 'monospace', fontSize: 11, fontWeight: FontWeight.w600, color: pal.pine),
                  ),
                  const Spacer(),
                  Icon(expanded ? Icons.expand_more : Icons.expand_less, size: 17, color: pal.inkMuted),
                ],
              ),
            ),
          ),
          if (expanded) ...[
            Divider(color: pal.borderSubtle, height: 1),
            Padding(
              padding: const EdgeInsets.fromLTRB(12, 6, 12, 8),
              child: Column(
                children: [
                  for (final step in steps)
                    Padding(
                      padding: const EdgeInsets.symmetric(vertical: 3),
                      child: Row(
                        children: [
                          Icon(
                            step.status == 'done'
                                ? Icons.check_circle
                                : step.status == 'in_progress'
                                    ? Icons.radio_button_checked
                                    : step.status == 'failed'
                                        ? Icons.cancel
                                        : Icons.radio_button_unchecked,
                            size: 15,
                            color: step.status == 'done'
                                ? pal.pine
                                : step.status == 'in_progress'
                                    ? pal.pine
                                    : step.status == 'failed'
                                        ? pal.error
                                        : pal.inkMuted,
                          ),
                          const SizedBox(width: 8),
                          Expanded(
                            child: Text(
                              step.title,
                              maxLines: 2,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(
                                fontSize: 13,
                                fontWeight: step.status == 'in_progress' ? FontWeight.w600 : FontWeight.w400,
                                decoration: step.status == 'done' ? TextDecoration.lineThrough : null,
                                color: step.status == 'done' ? pal.inkMuted : pal.inkPrimary,
                              ),
                            ),
                          ),
                        ],
                      ),
                    ),
                ],
              ),
            ),
          ],
        ],
      ),
    );
  }
}

class _ArtifactViewerScreen extends StatelessWidget {
  const _ArtifactViewerScreen({required this.detail});
  final ArtifactDetail detail;

  @override
  Widget build(BuildContext context) {
    final pal = context.pal;
    final isMarkdown = detail.kind == 'markdown';
    return Scaffold(
      appBar: AppBar(
        title: Text(detail.name, style: const TextStyle(fontSize: 15.5, fontWeight: FontWeight.w600)),
        actions: [
          IconButton(
            tooltip: 'Copy',
            onPressed: () {
              Clipboard.setData(ClipboardData(text: detail.content));
              ScaffoldMessenger.of(context).showSnackBar(const SnackBar(content: Text('Copied artifact content')));
            },
            icon: const Icon(Icons.copy, size: 19),
          ),
        ],
      ),
      body: isMarkdown
          ? Markdown(
              data: detail.content,
              selectable: true,
              padding: const EdgeInsets.all(16),
            )
          : SingleChildScrollView(
              padding: const EdgeInsets.all(16),
              child: SelectableText(
                detail.content,
                style: TextStyle(fontFamily: 'monospace', fontSize: 12.5, height: 1.45, color: pal.inkPrimary),
              ),
            ),
    );
  }
}
