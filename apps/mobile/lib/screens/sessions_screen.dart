import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../models/models.dart';
import '../services/relay_client.dart';
import '../services/voice_director_service.dart';
import '../theme.dart';
import 'thread_screen.dart';
import 'voice_screen.dart';

class SessionsScreen extends StatefulWidget {
  const SessionsScreen({super.key, required this.client, required this.voice});

  final RelayClient client;
  final VoiceDirectorService voice;

  @override
  State<SessionsScreen> createState() => _SessionsScreenState();
}

class _SessionsScreenState extends State<SessionsScreen> {
  List<ProjectItem> _projects = const [];
  List<ThreadSummary> _threads = const [];
  List<ModelSpec> _models = const [];
  List<AutopilotAgent> _agents = const [];

  bool _loading = true;
  String _error = '';
  bool _searchOpen = false;
  String _query = '';
  int _tab = 0; // 0 = Mac Threads, 1 = AI CEOs (only shown if agents.isNotEmpty)

  final Set<String> _collapsedProjects = {};
  final Set<String> _expandedOverflowProjects = {};
  StreamSubscription<Map<String, dynamic>>? _evSub;
  Timer? _debounceRefresh;

  @override
  void initState() {
    super.initState();
    _loadAll();
    _evSub = widget.client.events.listen((ev) {
      final t = (ev['type'] ?? '').toString();
      if ([
        'host_online',
        'threads_changed',
        'thread_updated',
        'turn_start',
        'turn_end',
        'final',
        'error',
        'aborted',
        'timers_changed',
        'timer_fired',
      ].contains(t)) {
        _debounceRefresh?.cancel();
        _debounceRefresh = Timer(const Duration(milliseconds: 300), () {
          if (mounted) _loadAll(silent: true);
        });
      }
    });
  }

  @override
  void dispose() {
    _evSub?.cancel();
    _debounceRefresh?.cancel();
    super.dispose();
  }

  Future<void> _loadAll({bool silent = false}) async {
    if (!silent) {
      setState(() {
        _loading = true;
        _error = '';
      });
    }
    try {
      final agentsFut = widget.client.listAutopilotAgents();
      final results = await Future.wait([
        widget.client.callRpc('list_projects'),
        widget.client.callRpc('list_threads'),
        widget.client.callRpc('models'),
      ]);
      final rawProj = results[0];
      final rawThr = results[1];
      final rawMod = results[2];
      final agents = await agentsFut;

      if (!mounted) return;
      setState(() {
        _projects = rawProj is List
            ? rawProj.whereType<Map<String, dynamic>>().map(ProjectItem.fromJson).toList()
            : const [];
        _threads = rawThr is List
            ? rawThr.whereType<Map<String, dynamic>>().map(ThreadSummary.fromJson).toList()
            : const [];
        _models = rawMod is List
            ? rawMod.whereType<Map<String, dynamic>>().map(ModelSpec.fromJson).toList()
            : const [];
        _agents = agents;
        _error = '';
        _loading = false;
      });
    } catch (e) {
      final agents = await widget.client.listAutopilotAgents();
      if (!mounted) return;
      setState(() {
        _agents = agents;
        _error = e.toString();
        _loading = false;
      });
    }
  }

  Future<void> _openNewThreadSheet({ProjectItem? preselected}) async {
    if (_projects.isEmpty) {
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(content: Text('Add a project folder on your Mac Harness first.')),
      );
      return;
    }

    ProjectItem selectedProject = preselected ?? _projects.first;
    String workspaceMode = 'worktree';
    String selectedModel = _models.isNotEmpty ? _models.first.id : 'gemini-2.5-pro';
    String selectedEffort = 'auto';
    final promptCtrl = TextEditingController();
    bool creating = false;

    final created = await showModalBottomSheet<ThreadSummary>(
      context: context,
      isScrollControlled: true,
      backgroundColor: context.pal.surface,
      shape: const RoundedRectangleBorder(
        borderRadius: BorderRadius.vertical(top: Radius.circular(14)),
      ),
      builder: (ctx) {
        return StatefulBuilder(
          builder: (ctx, setSheetState) {
            final pal = ctx.pal;
            final bottomInset = MediaQuery.of(ctx).viewInsets.bottom;
            return Padding(
              padding: EdgeInsets.fromLTRB(20, 18, 20, 20 + bottomInset),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Row(
                    mainAxisAlignment: MainAxisAlignment.spaceBetween,
                    children: [
                      Text(
                        'New thread',
                        style: TextStyle(fontSize: 20, fontWeight: FontWeight.w500, color: pal.inkPrimary),
                      ),
                      IconButton(
                        onPressed: () => Navigator.of(ctx).pop(),
                        icon: Icon(Icons.close, size: 20, color: pal.inkMuted),
                      ),
                    ],
                  ),
                  const SizedBox(height: 10),
                  DropdownButtonFormField<String>(
                    initialValue: selectedProject.id,
                    decoration: const InputDecoration(labelText: 'Project'),
                    items: _projects
                        .map((p) => DropdownMenuItem(value: p.id, child: Text(p.name, overflow: TextOverflow.ellipsis)))
                        .toList(),
                    onChanged: (id) {
                      final match = _projects.where((p) => p.id == id).firstOrNull;
                      if (match != null) setSheetState(() => selectedProject = match);
                    },
                  ),
                  const SizedBox(height: 12),
                  DropdownButtonFormField<String>(
                    initialValue: selectedModel,
                    isExpanded: true,
                    decoration: const InputDecoration(labelText: 'Model'),
                    items: (_models.isEmpty
                            ? const [ModelSpec(id: 'gemini-2.5-pro', label: 'Gemini 2.5 Pro', provider: 'vertex')]
                            : _models)
                        .map((m) => DropdownMenuItem(
                              value: m.id,
                              child: Text(m.label, overflow: TextOverflow.ellipsis, style: const TextStyle(fontSize: 14)),
                            ))
                        .toList(),
                    onChanged: (v) {
                      if (v != null) setSheetState(() => selectedModel = v);
                    },
                  ),
                  const SizedBox(height: 12),
                  Row(
                    children: [
                      Expanded(
                        child: DropdownButtonFormField<String>(
                          initialValue: selectedEffort,
                          isExpanded: true,
                          decoration: const InputDecoration(labelText: 'Thinking'),
                          items: kEffortOptions
                              .map((e) => DropdownMenuItem(
                                    value: e.$1,
                                    child: Text(
                                      e.$3.isEmpty ? e.$2 : '${e.$2} · ${e.$3}',
                                      overflow: TextOverflow.ellipsis,
                                      style: const TextStyle(fontSize: 13.5),
                                    ),
                                  ))
                              .toList(),
                          onChanged: (v) {
                            if (v != null) setSheetState(() => selectedEffort = v);
                          },
                        ),
                      ),
                      const SizedBox(width: 10),
                      SegmentedButton<String>(
                        showSelectedIcon: false,
                        segments: const [
                          ButtonSegment(value: 'local', label: Text('Local', style: TextStyle(fontSize: 12.5))),
                          ButtonSegment(value: 'worktree', label: Text('Worktree', style: TextStyle(fontSize: 12.5))),
                        ],
                        selected: {workspaceMode},
                        onSelectionChanged: (s) => setSheetState(() => workspaceMode = s.first),
                      ),
                    ],
                  ),
                  const SizedBox(height: 12),
                  TextField(
                    controller: promptCtrl,
                    minLines: 2,
                    maxLines: 5,
                    decoration: const InputDecoration(
                      hintText: 'Optional first prompt (or leave blank to open empty)…',
                    ),
                  ),
                  const SizedBox(height: 16),
                  FilledButton(
                    style: FilledButton.styleFrom(
                      backgroundColor: pal.pine,
                      foregroundColor: Theme.of(ctx).colorScheme.onPrimary,
                      minimumSize: const Size.fromHeight(46),
                      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(8)),
                      elevation: 0,
                    ),
                    onPressed: creating
                        ? null
                        : () async {
                            setSheetState(() => creating = true);
                            try {
                              final raw = await widget.client.callRpc('create_thread', {
                                'project_id': selectedProject.id,
                                'workspace_mode': workspaceMode,
                                'model': selectedModel,
                                'effort': selectedEffort,
                              });
                              final thr = ThreadSummary.fromJson(raw as Map<String, dynamic>);
                              final firstPrompt = promptCtrl.text.trim();
                              if (firstPrompt.isNotEmpty) {
                                await widget.client.callRpc('send_message', {
                                  'thread_id': thr.id,
                                  'prompt': firstPrompt,
                                  'mode': 'send',
                                  'model': selectedModel,
                                  'effort': selectedEffort,
                                });
                              }
                              if (ctx.mounted) Navigator.of(ctx).pop(thr);
                            } catch (e) {
                              setSheetState(() => creating = false);
                              if (ctx.mounted) {
                                ScaffoldMessenger.of(ctx).showSnackBar(SnackBar(content: Text(e.toString())));
                              }
                            }
                          },
                    child: creating
                        ? const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2))
                        : const Text('Start thread', style: TextStyle(fontSize: 14.5, fontWeight: FontWeight.w600)),
                  ),
                ],
              ),
            );
          },
        );
      },
    );

    if (created != null && mounted) {
      await _loadAll(silent: true);
      if (!mounted) return;
      await Navigator.of(context).push(
        MaterialPageRoute(
          builder: (_) => ThreadScreen(
            client: widget.client,
            voice: widget.voice,
            threadId: created.id,
            initial: created,
            models: _models,
          ),
        ),
      );
      if (mounted) _loadAll(silent: true);
    }
  }

  Future<void> _confirmUnpair() async {
    final yes = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('Disconnect this Mac?'),
        content: Text('Unpair ${widget.client.config?.hostName ?? "this Mac"} from this phone? You can pair again anytime.'),
        actions: [
          TextButton(onPressed: () => Navigator.of(ctx).pop(false), child: const Text('Cancel')),
          TextButton(
            onPressed: () => Navigator.of(ctx).pop(true),
            child: Text('Unpair', style: TextStyle(color: ctx.pal.error)),
          ),
        ],
      ),
    );
    if (yes == true) {
      await widget.voice.disconnect();
      await widget.client.unpair();
    }
  }

  Future<void> _openVoice() async {
    await Navigator.of(context).push(
      MaterialPageRoute(builder: (_) => VoiceScreen(voice: widget.voice)),
    );
    if (mounted) _loadAll(silent: true);
  }

  @override
  Widget build(BuildContext context) {
    final pal = context.pal;
    final cfg = widget.client.config;
    final online = widget.client.hostOnline;
    final q = _query.trim().toLowerCase();

    final filteredThreads = q.isEmpty
        ? _threads
        : _threads
            .where((t) =>
                t.title.toLowerCase().contains(q) ||
                t.projectName.toLowerCase().contains(q) ||
                t.branch.toLowerCase().contains(q))
            .toList();

    return Scaffold(
      appBar: AppBar(
        title: Row(
          children: [
            const OneAiBrandBadge(size: 22),
            const SizedBox(width: 9),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: [
                  Text(
                    cfg?.hostName ?? 'Mac Harness',
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(fontSize: 15, fontWeight: FontWeight.w600, color: pal.inkPrimary),
                  ),
                  Row(
                    children: [
                      Container(
                        width: 7,
                        height: 7,
                        decoration: BoxDecoration(
                          shape: BoxShape.circle,
                          color: online ? pal.pine : pal.amber,
                        ),
                      ),
                      const SizedBox(width: 5),
                      Text(
                        online ? 'Connected live' : 'Mac offline / reconnecting…',
                        style: TextStyle(
                          fontFamily: 'monospace',
                          fontSize: 11,
                          color: online ? pal.pine : pal.inkMuted,
                        ),
                      ),
                    ],
                  ),
                ],
              ),
            ),
          ],
        ),
        actions: [
          ListenableBuilder(
            listenable: widget.voice,
            builder: (_, _) {
              final live = widget.voice.isLive;
              return TextButton.icon(
                onPressed: _openVoice,
                style: TextButton.styleFrom(
                  foregroundColor: live ? pal.pine : pal.inkPrimary,
                  backgroundColor: live ? pal.pineSoft : Colors.transparent,
                  padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
                  shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(999)),
                ),
                icon: Icon(live ? Icons.graphic_eq : Icons.mic_none, size: 18),
                label: Text(
                  live ? 'Live' : 'Voice',
                  style: const TextStyle(fontSize: 13, fontWeight: FontWeight.w600),
                ),
              );
            },
          ),
          IconButton(
            tooltip: 'Toggle theme',
            onPressed: widget.client.toggleDarkMode,
            icon: Icon(widget.client.darkMode ? Icons.light_mode_outlined : Icons.dark_mode_outlined, size: 20),
          ),
          PopupMenuButton<String>(
            icon: const Icon(Icons.more_horiz, size: 20),
            onSelected: (val) {
              if (val == 'reconnect') {
                widget.client.reconnectNow();
                _loadAll();
              } else if (val == 'unpair') {
                _confirmUnpair();
              }
            },
            itemBuilder: (_) => [
              const PopupMenuItem(value: 'reconnect', child: Text('Reconnect relay')),
              PopupMenuItem(
                value: 'unpair',
                child: Text('Unpair Mac', style: TextStyle(color: pal.error)),
              ),
            ],
          ),
        ],
      ),
      body: Column(
        children: [
          Divider(color: pal.borderSubtle, height: 1),
          // Quiet Concept 01 top action bar
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 10, 16, 8),
            child: Row(
              children: [
                if (_agents.isNotEmpty) ...[
                  SegmentedButton<int>(
                    showSelectedIcon: false,
                    segments: [
                      const ButtonSegment(value: 0, label: Text('Threads', style: TextStyle(fontSize: 12.5))),
                      ButtonSegment(value: 1, label: Text('AI CEOs (${_agents.length})', style: const TextStyle(fontSize: 12.5))),
                    ],
                    selected: {_tab},
                    onSelectionChanged: (s) => setState(() => _tab = s.first),
                  ),
                  const Spacer(),
                ] else ...[
                  TextButton.icon(
                    onPressed: online ? () => _openNewThreadSheet() : null,
                    style: TextButton.styleFrom(
                      foregroundColor: pal.inkPrimary,
                      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
                    ),
                    icon: const Icon(Icons.add, size: 17),
                    label: const Text('New thread', style: TextStyle(fontSize: 14, fontWeight: FontWeight.w500)),
                  ),
                  const Spacer(),
                ],
                if (_tab == 0)
                  IconButton(
                    tooltip: 'Filter threads',
                    onPressed: () => setState(() {
                      _searchOpen = !_searchOpen;
                      if (!_searchOpen) _query = '';
                    }),
                    icon: Icon(_searchOpen ? Icons.close : Icons.search, size: 19, color: pal.inkMuted),
                  ),
                if (_tab == 0 && _agents.isNotEmpty)
                  IconButton(
                    tooltip: 'New thread',
                    onPressed: online ? () => _openNewThreadSheet() : null,
                    icon: Icon(Icons.add, size: 21, color: pal.inkPrimary),
                  ),
              ],
            ),
          ),

          if (_searchOpen && _tab == 0)
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 0, 16, 10),
              child: TextField(
                autofocus: true,
                onChanged: (v) => setState(() => _query = v),
                style: const TextStyle(fontSize: 14),
                decoration: const InputDecoration(
                  hintText: 'Filter threads or projects…',
                  isDense: true,
                  prefixIcon: Icon(Icons.search, size: 18),
                ),
              ),
            ),

          if (_error.isNotEmpty)
            Container(
              width: double.infinity,
              margin: const EdgeInsets.fromLTRB(16, 0, 16, 10),
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
              decoration: BoxDecoration(
                color: pal.surfaceSubtle,
                borderRadius: BorderRadius.circular(8),
                border: Border.all(color: pal.border),
              ),
              child: Row(
                children: [
                  Icon(Icons.cloud_off_outlined, size: 16, color: pal.amber),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(_error, style: TextStyle(fontSize: 12.5, color: pal.inkSecondary)),
                  ),
                  TextButton(
                    onPressed: () => _loadAll(),
                    child: Text('Retry', style: TextStyle(color: pal.pine, fontSize: 12.5)),
                  ),
                ],
              ),
            ),

          Expanded(
            child: _tab == 1 ? _buildAutopilotList(pal) : _buildThreadsList(pal, filteredThreads),
          ),
        ],
      ),
    );
  }

  Widget _buildThreadsList(OneAiPalette pal, List<ThreadSummary> filteredThreads) {
    if (_loading && _threads.isEmpty) {
      return Center(child: CircularProgressIndicator(strokeWidth: 2, color: pal.pine));
    }

    // Group threads by project_id preserving project order
    final projectIds = <String>[];
    final projectNames = <String, String>{};
    final projectById = <String, ProjectItem>{};
    for (final p in _projects) {
      projectIds.add(p.id);
      projectNames[p.id] = p.name;
      projectById[p.id] = p;
    }
    for (final t in filteredThreads) {
      if (!projectNames.containsKey(t.projectId)) {
        projectIds.add(t.projectId);
        projectNames[t.projectId] = t.projectName;
      }
    }

    if (projectIds.isEmpty) {
      return RefreshIndicator(
        onRefresh: () => _loadAll(),
        color: pal.pine,
        child: ListView(
          padding: const EdgeInsets.all(28),
          children: [
            const SizedBox(height: 60),
            Text(
              'No threads yet',
              textAlign: TextAlign.center,
              style: TextStyle(fontSize: 18, fontWeight: FontWeight.w500, color: pal.inkPrimary),
            ),
            const SizedBox(height: 8),
            Text(
              'Pull to refresh once your Mac Harness is open, or add a workspace on your Mac.',
              textAlign: TextAlign.center,
              style: TextStyle(fontSize: 13.5, color: pal.inkSecondary),
            ),
          ],
        ),
      );
    }

    return RefreshIndicator(
      onRefresh: () => _loadAll(),
      color: pal.pine,
      child: ListView.builder(
        padding: const EdgeInsets.fromLTRB(12, 4, 12, 28),
        itemCount: projectIds.length,
        itemBuilder: (_, idx) {
          final pid = projectIds[idx];
          final pname = projectNames[pid] ?? 'Workspace';
          final pThreads = filteredThreads.where((t) => t.projectId == pid).toList();
          if (_query.isNotEmpty && pThreads.isEmpty) {
            return const SizedBox.shrink();
          }

          final isCollapsed = _collapsedProjects.contains(pid);
          final isExpandedOverflow = _expandedOverflowProjects.contains(pid) || _query.isNotEmpty;
          const foldLimit = 3;
          final visible = isCollapsed
              ? const <ThreadSummary>[]
              : (isExpandedOverflow || pThreads.length <= foldLimit
                  ? pThreads
                  : pThreads.take(foldLimit).toList());
          final hiddenCount = isCollapsed ? 0 : (pThreads.length - visible.length);

          return Padding(
            padding: const EdgeInsets.only(bottom: 12),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                // Project folder header (Concept 01)
                InkWell(
                  borderRadius: BorderRadius.circular(6),
                  onTap: () => setState(() {
                    if (isCollapsed) {
                      _collapsedProjects.remove(pid);
                    } else {
                      _collapsedProjects.add(pid);
                    }
                  }),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 6),
                    child: Row(
                      children: [
                        Icon(
                          isCollapsed ? Icons.chevron_right : Icons.expand_more,
                          size: 16,
                          color: pal.inkMuted,
                        ),
                        const SizedBox(width: 4),
                        Expanded(
                          child: Text(
                            pname.toUpperCase(),
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(
                              fontFamily: 'monospace',
                              fontSize: 11.5,
                              fontWeight: FontWeight.w600,
                              letterSpacing: 0.7,
                              color: pal.inkMuted,
                            ),
                          ),
                        ),
                        Text(
                          '${pThreads.length}',
                          style: TextStyle(fontFamily: 'monospace', fontSize: 11.5, color: pal.inkMuted),
                        ),
                        if (projectById[pid] != null) ...[
                          const SizedBox(width: 4),
                          InkWell(
                            borderRadius: BorderRadius.circular(4),
                            onTap: () => _openNewThreadSheet(preselected: projectById[pid]),
                            child: Padding(
                              padding: const EdgeInsets.all(4),
                              child: Icon(Icons.add, size: 16, color: pal.inkMuted),
                            ),
                          ),
                        ],
                      ],
                    ),
                  ),
                ),

                // Single-line thread rows
                for (final thr in visible)
                  _ThreadRow(
                    thread: thr,
                    onTap: () async {
                      await Navigator.of(context).push(
                        MaterialPageRoute(
                          builder: (_) => ThreadScreen(
                            client: widget.client,
                            voice: widget.voice,
                            threadId: thr.id,
                            initial: thr,
                            models: _models,
                          ),
                        ),
                      );
                      if (mounted) _loadAll(silent: true);
                    },
                  ),

                if (hiddenCount > 0)
                  Align(
                    alignment: Alignment.centerLeft,
                    child: TextButton(
                      onPressed: () => setState(() => _expandedOverflowProjects.add(pid)),
                      style: TextButton.styleFrom(
                        padding: const EdgeInsets.symmetric(horizontal: 26, vertical: 4),
                        minimumSize: Size.zero,
                        tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                      ),
                      child: Text(
                        'Show $hiddenCount more',
                        style: TextStyle(fontSize: 12.5, color: pal.inkMuted),
                      ),
                    ),
                  ),
              ],
            ),
          );
        },
      ),
    );
  }

  Widget _buildAutopilotList(OneAiPalette pal) {
    return RefreshIndicator(
      onRefresh: () => _loadAll(),
      color: pal.pine,
      child: ListView.separated(
        padding: const EdgeInsets.all(16),
        itemCount: _agents.length,
        separatorBuilder: (_, _) => const SizedBox(height: 10),
        itemBuilder: (_, i) {
          final a = _agents[i];
          return Container(
            padding: const EdgeInsets.all(14),
            decoration: BoxDecoration(
              color: pal.surface,
              borderRadius: BorderRadius.circular(10),
              border: Border.all(color: pal.border),
            ),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    Container(
                      width: 8,
                      height: 8,
                      decoration: BoxDecoration(
                        shape: BoxShape.circle,
                        color: a.status == 'active' ? pal.pine : pal.inkMuted,
                      ),
                    ),
                    const SizedBox(width: 8),
                    Expanded(
                      child: Text(
                        a.name,
                        style: TextStyle(fontSize: 15, fontWeight: FontWeight.w600, color: pal.inkPrimary),
                      ),
                    ),
                    Text(
                      a.status.toUpperCase(),
                      style: TextStyle(fontFamily: 'monospace', fontSize: 11, color: pal.pine),
                    ),
                  ],
                ),
                const SizedBox(height: 4),
                Text(
                  '${a.repo} · ${a.model}',
                  style: TextStyle(fontFamily: 'monospace', fontSize: 12, color: pal.inkMuted),
                ),
                if (a.mission.isNotEmpty) ...[
                  const SizedBox(height: 6),
                  Text(a.mission, maxLines: 2, overflow: TextOverflow.ellipsis, style: TextStyle(fontSize: 13, color: pal.inkSecondary)),
                ],
              ],
            ),
          );
        },
      ),
    );
  }
}

class _ThreadRow extends StatelessWidget {
  const _ThreadRow({required this.thread, required this.onTap});

  final ThreadSummary thread;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final pal = context.pal;
    final dotColor = thread.isRunning
        ? pal.pine
        : thread.isWaiting
            ? pal.amber
            : thread.isError
                ? pal.error
                : pal.inkMuted.withValues(alpha: 0.45);

    return InkWell(
      onTap: onTap,
      borderRadius: BorderRadius.circular(7),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 10),
        child: Row(
          children: [
            Container(
              width: 7,
              height: 7,
              decoration: BoxDecoration(shape: BoxShape.circle, color: dotColor),
            ),
            const SizedBox(width: 10),
            Expanded(
              child: Text(
                thread.title,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  fontSize: 14.5,
                  fontWeight: thread.isRunning ? FontWeight.w600 : FontWeight.w400,
                  color: pal.inkPrimary,
                ),
              ),
            ),
            const SizedBox(width: 10),
            Text(
              thread.isRunning
                  ? 'live'
                  : thread.isWaiting
                      ? 'timer'
                      : '\$${thread.costUsd.toStringAsFixed(2)}',
              style: TextStyle(
                fontFamily: 'monospace',
                fontSize: 11.5,
                color: thread.isRunning
                    ? pal.pine
                    : thread.isWaiting
                        ? pal.amber
                        : pal.inkMuted,
              ),
            ),
          ],
        ),
      ),
    );
  }
}
