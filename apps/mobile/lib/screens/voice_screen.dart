import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import '../services/voice_director_service.dart';
import '../theme.dart';

class VoiceScreen extends StatefulWidget {
  const VoiceScreen({super.key, required this.voice});

  final VoiceDirectorService voice;

  @override
  State<VoiceScreen> createState() => _VoiceScreenState();
}

class _VoiceScreenState extends State<VoiceScreen> with SingleTickerProviderStateMixin {
  late final AnimationController _orbAnim;
  final _textCtrl = TextEditingController();
  final _scrollCtrl = ScrollController();
  int _lastTranscriptLen = 0;
  int _titleTapCount = 0;
  DateTime? _lastTitleTap;

  void _handleTitleTap() {
    final now = DateTime.now();
    if (_lastTitleTap == null || now.difference(_lastTitleTap!).inMilliseconds > 2500) {
      _titleTapCount = 1;
    } else {
      _titleTapCount += 1;
    }
    _lastTitleTap = now;
    if (_titleTapCount == 3 || _titleTapCount == 4) {
      final left = 5 - _titleTapCount;
      ScaffoldMessenger.of(context)
        ..hideCurrentSnackBar()
        ..showSnackBar(
          SnackBar(content: Text('$left more ${left == 1 ? "tap" : "taps"}…'), duration: const Duration(milliseconds: 900)),
        );
    } else if (_titleTapCount >= 5) {
      _titleTapCount = 0;
      widget.voice.toggleGlovesOff();
      final msg = widget.voice.glovesOff
          ? 'Gloves are off, baby! R-Rated Voice Director active.'
          : 'Voice Director switched back to Default.';
      ScaffoldMessenger.of(context)
        ..hideCurrentSnackBar()
        ..showSnackBar(
          SnackBar(content: Text(msg), duration: const Duration(seconds: 2)),
        );
    }
  }

  @override
  void initState() {
    super.initState();
    _orbAnim = AnimationController(vsync: this, duration: const Duration(seconds: 12))..repeat();
    widget.voice.addListener(_onVoiceChanged);
  }

  @override
  void dispose() {
    widget.voice.removeListener(_onVoiceChanged);
    _orbAnim.dispose();
    _textCtrl.dispose();
    _scrollCtrl.dispose();
    super.dispose();
  }

  void _onVoiceChanged() {
    if (!mounted) return;
    final len = widget.voice.transcript.length;
    if (len != _lastTranscriptLen) {
      _lastTranscriptLen = len;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (_scrollCtrl.hasClients) {
          _scrollCtrl.animateTo(
            _scrollCtrl.position.maxScrollExtent,
            duration: const Duration(milliseconds: 180),
            curve: Curves.easeOut,
          );
        }
      });
    }
    setState(() {});
  }

  Future<void> _openVoiceSettings() async {
    final v = widget.voice;
    await showModalBottomSheet<void>(
      context: context,
      backgroundColor: context.pal.surface,
      shape: const RoundedRectangleBorder(borderRadius: BorderRadius.vertical(top: Radius.circular(14))),
      builder: (ctx) {
        return StatefulBuilder(
          builder: (ctx, setSheetState) {
            final pal = ctx.pal;
            return SafeArea(
              child: Padding(
                padding: const EdgeInsets.fromLTRB(20, 18, 20, 20),
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Text('Voice Director Settings',
                        style: TextStyle(fontSize: 17, fontWeight: FontWeight.w600, color: pal.inkPrimary)),
                    const SizedBox(height: 14),
                    DropdownButtonFormField<String>(
                      initialValue: v.availableVoices.contains(v.voiceName) ? v.voiceName : v.availableVoices.first,
                      isExpanded: true,
                      decoration: const InputDecoration(labelText: 'Voice'),
                      items: v.availableVoices
                          .map((name) => DropdownMenuItem(value: name, child: Text(name)))
                          .toList(),
                      onChanged: (val) {
                        if (val != null) {
                          v.setVoiceName(val);
                          setSheetState(() {});
                        }
                      },
                    ),
                    const SizedBox(height: 12),
                    DropdownButtonFormField<String>(
                      initialValue: v.availableModels.any((m) => m['id'] == v.modelId)
                          ? v.modelId
                          : v.availableModels.first['id'],
                      isExpanded: true,
                      decoration: const InputDecoration(labelText: 'Live Model'),
                      items: v.availableModels
                          .map((m) => DropdownMenuItem(value: m['id'], child: Text(m['label'] ?? m['id']!)))
                          .toList(),
                      onChanged: (val) {
                        if (val != null) {
                          v.setModelId(val);
                          setSheetState(() {});
                        }
                      },
                    ),
                    const SizedBox(height: 10),
                    SwitchListTile.adaptive(
                      contentPadding: EdgeInsets.zero,
                      title: Text('Local silence gate', style: TextStyle(fontSize: 14.5, color: pal.inkPrimary)),
                      subtitle: Text('Stops streaming silence to save audio tokens',
                          style: TextStyle(fontSize: 12.5, color: pal.inkMuted)),
                      value: v.vadEnabled,
                      onChanged: (_) async {
                        await v.toggleVad();
                        setSheetState(() {});
                      },
                    ),
                    SwitchListTile.adaptive(
                      contentPadding: EdgeInsets.zero,
                      title: Text('Gloves Off (R-Rated)', style: TextStyle(fontSize: 14.5, color: pal.inkPrimary)),
                      subtitle: Text('Unfiltered trash-talking shop-floor engineer mode',
                          style: TextStyle(fontSize: 12.5, color: pal.inkMuted)),
                      value: v.glovesOff,
                      onChanged: (_) {
                        v.toggleGlovesOff();
                        setSheetState(() {});
                      },
                    ),
                    SwitchListTile.adaptive(
                      contentPadding: EdgeInsets.zero,
                      title: Text('Proactive agent reports', style: TextStyle(fontSize: 14.5, color: pal.inkPrimary)),
                      subtitle: Text('Speak aloud automatically when Mac agents finish',
                          style: TextStyle(fontSize: 12.5, color: pal.inkMuted)),
                      value: v.autoReport,
                      onChanged: (val) {
                        v.setAutoReport(val);
                        setSheetState(() {});
                      },
                    ),
                  ],
                ),
              ),
            );
          },
        );
      },
    );
  }

  @override
  Widget build(BuildContext context) {
    final pal = context.pal;
    final v = widget.voice;
    final isLive = v.isLive;
    final isConnecting = v.isConnecting;

    final statusLabel = isConnecting
        ? 'CONNECTING TO VERTEX LIVE…'
        : isLive
            ? v.acting
                ? 'ORCHESTRATING MAC AGENT…'
                : v.aiSpeaking
                    ? 'SPEAKING'
                    : v.micMuted
                        ? 'MIC MUTED · STILL LISTENING FOR REPORTS'
                        : v.vadEnabled && !v.gateOpen
                            ? 'HANDS-FREE · SILENCE GATED'
                            : 'LISTENING HANDS-FREE'
            : 'TAP START TO TALK OVER HEADPHONES';

    final routeIcon = v.audioRoute.contains('Bluetooth')
        ? Icons.bluetooth_audio
        : v.audioRoute.contains('Headset')
            ? Icons.headset_mic_outlined
            : Icons.volume_up_outlined;

    return Scaffold(
      appBar: AppBar(
        titleSpacing: 0,
        title: GestureDetector(
          onTap: _handleTitleTap,
          behavior: HitTestBehavior.opaque,
          child: Row(
            children: [
              Container(
                width: 8,
                height: 8,
                decoration: BoxDecoration(
                  shape: BoxShape.circle,
                  color: isLive
                      ? pal.pine
                      : isConnecting
                          ? pal.amber
                          : pal.inkMuted,
                ),
              ),
              const SizedBox(width: 8),
              Text(
                'Voice Director',
                style: TextStyle(fontSize: 16, fontWeight: FontWeight.w600, color: pal.inkPrimary),
              ),
              if (v.glovesOff) ...[
                const SizedBox(width: 6),
                Container(
                  padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
                  decoration: BoxDecoration(
                    color: const Color(0xFFFEE2E2),
                    borderRadius: BorderRadius.circular(999),
                  ),
                  child: const Text(
                    'Gloves Off',
                    style: TextStyle(
                      fontFamily: 'monospace',
                      fontSize: 10,
                      fontWeight: FontWeight.w700,
                      color: Color(0xFFB91C1C),
                    ),
                  ),
                ),
              ],
              const SizedBox(width: 8),
              Container(
                padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
                decoration: BoxDecoration(
                  color: pal.surfaceSubtle,
                  borderRadius: BorderRadius.circular(999),
                  border: Border.all(color: pal.borderSubtle),
                ),
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Icon(routeIcon, size: 13, color: pal.pine),
                    const SizedBox(width: 4),
                    Text(
                      v.audioRoute,
                      style: TextStyle(fontFamily: 'monospace', fontSize: 10.5, color: pal.inkSecondary),
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),
        actions: [
          IconButton(
            tooltip: 'Voice settings',
            onPressed: _openVoiceSettings,
            icon: const Icon(Icons.tune, size: 20),
          ),
        ],
      ),
      body: Column(
        children: [
          Divider(color: pal.borderSubtle, height: 1),

          // Live telemetry & controls bar
          Container(
            padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 7),
            color: pal.surface,
            child: Row(
              children: [
                Expanded(
                  child: Text(
                    [
                      if (v.lastToolMs != null) 'Tool ${v.lastToolMs}ms',
                      if (v.lastTtfaMs != null) 'TTFA ${v.lastTtfaMs}ms',
                      '\$${v.usage.costUsd.toStringAsFixed(4)}',
                      if (v.savedAudioTokens > 0) 'Saved ${(v.savedAudioTokens / 1000).toStringAsFixed(1)}k tok',
                    ].join(' · '),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(fontFamily: 'monospace', fontSize: 11, color: pal.inkMuted),
                  ),
                ),
                InkWell(
                  onTap: () => v.setAutoReport(!v.autoReport),
                  borderRadius: BorderRadius.circular(999),
                  child: Container(
                    padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 4),
                    decoration: BoxDecoration(
                      color: v.autoReport ? pal.pineSoft : pal.surfaceSubtle,
                      borderRadius: BorderRadius.circular(999),
                      border: Border.all(color: v.autoReport ? pal.pine.withValues(alpha: 0.4) : pal.border),
                    ),
                    child: Text(
                      v.autoReport ? 'Auto-report On' : 'Auto-report Off',
                      style: TextStyle(
                        fontFamily: 'monospace',
                        fontSize: 10.5,
                        fontWeight: FontWeight.w600,
                        color: v.autoReport ? pal.pine : pal.inkMuted,
                      ),
                    ),
                  ),
                ),
              ],
            ),
          ),
          Divider(color: pal.borderSubtle, height: 1),

          // Dotted Pine Voice Orb Stage
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 18, 16, 14),
            child: Column(
              children: [
                SizedBox(
                  width: 154,
                  height: 154,
                  child: AnimatedBuilder(
                    animation: _orbAnim,
                    builder: (_, _) {
                      return CustomPaint(
                        painter: _DottedOrbPainter(
                          phase: _orbAnim.value * math.pi * 2,
                          level: isLive ? v.combinedLevel : 0.0,
                          active: isLive,
                          muted: v.micMuted,
                          acting: v.acting,
                          color: pal.pine,
                          mutedColor: pal.inkMuted,
                        ),
                      );
                    },
                  ),
                ),
                const SizedBox(height: 10),
                Text(
                  statusLabel,
                  textAlign: TextAlign.center,
                  style: TextStyle(
                    fontFamily: 'monospace',
                    fontSize: 11,
                    letterSpacing: 1.1,
                    fontWeight: FontWeight.w600,
                    color: isLive ? pal.pine : pal.inkMuted,
                  ),
                ),
                if (v.error.isNotEmpty) ...[
                  const SizedBox(height: 8),
                  Text(
                    v.error,
                    textAlign: TextAlign.center,
                    style: TextStyle(fontSize: 12.5, color: pal.error),
                  ),
                ],
                const SizedBox(height: 14),

                // Primary big thumb-friendly controls
                if (!isLive && !isConnecting)
                  FilledButton.icon(
                    onPressed: v.connect,
                    style: FilledButton.styleFrom(
                      backgroundColor: pal.pine,
                      foregroundColor: Theme.of(context).colorScheme.onPrimary,
                      minimumSize: const Size(220, 48),
                      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(999)),
                      elevation: 0,
                    ),
                    icon: const Icon(Icons.mic, size: 19),
                    label: Text(
                      'Start voice · ${v.voiceName}',
                      style: const TextStyle(fontSize: 14.5, fontWeight: FontWeight.w600),
                    ),
                  )
                else
                  Row(
                    mainAxisAlignment: MainAxisAlignment.center,
                    children: [
                      OutlinedButton.icon(
                        onPressed: isLive ? v.toggleMute : null,
                        style: OutlinedButton.styleFrom(
                          backgroundColor: v.micMuted ? pal.surfaceSubtle : pal.surface,
                          foregroundColor: v.micMuted ? pal.amber : pal.inkPrimary,
                          side: BorderSide(color: v.micMuted ? pal.amber : pal.border),
                          minimumSize: const Size(124, 44),
                          shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(999)),
                        ),
                        icon: Icon(v.micMuted ? Icons.mic_off : Icons.mic, size: 18),
                        label: Text(
                          v.micMuted ? 'Muted' : 'Mic On',
                          style: const TextStyle(fontSize: 14, fontWeight: FontWeight.w500),
                        ),
                      ),
                      const SizedBox(width: 12),
                      OutlinedButton.icon(
                        onPressed: v.disconnect,
                        style: OutlinedButton.styleFrom(
                          foregroundColor: pal.error,
                          side: BorderSide(color: pal.error.withValues(alpha: 0.65)),
                          minimumSize: const Size(110, 44),
                          shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(999)),
                        ),
                        icon: const Icon(Icons.call_end, size: 18),
                        label: const Text('End', style: TextStyle(fontSize: 14, fontWeight: FontWeight.w600)),
                      ),
                    ],
                  ),
              ],
            ),
          ),

          Divider(color: pal.borderSubtle, height: 1),

          // Live Transcript
          Expanded(
            child: v.transcript.isEmpty
                ? Center(
                    child: Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 30),
                      child: Text(
                        'Put on your headphones and speak naturally:\n“What is running on my Mac?”\n“Start a worktree thread in my-app and fix the failing test.”',
                        textAlign: TextAlign.center,
                        style: TextStyle(fontSize: 13.5, height: 1.55, color: pal.inkMuted),
                      ),
                    ),
                  )
                : ListView.builder(
                    controller: _scrollCtrl,
                    padding: const EdgeInsets.fromLTRB(16, 12, 16, 16),
                    itemCount: v.transcript.length,
                    itemBuilder: (_, i) {
                      final item = v.transcript[i];
                      return _TranscriptTile(item: item);
                    },
                  ),
          ),

          // Optional text prompt input while voice session is live
          if (isLive)
            SafeArea(
              top: false,
              child: Container(
                padding: const EdgeInsets.fromLTRB(12, 8, 12, 10),
                decoration: BoxDecoration(
                  color: pal.surface,
                  border: Border(top: BorderSide(color: pal.borderSubtle)),
                ),
                child: Row(
                  children: [
                    Expanded(
                      child: TextField(
                        controller: _textCtrl,
                        textInputAction: TextInputAction.send,
                        onSubmitted: (val) {
                          if (val.trim().isNotEmpty) {
                            v.sendText(val);
                            _textCtrl.clear();
                          }
                        },
                        style: TextStyle(fontSize: 14, color: pal.inkPrimary),
                        decoration: const InputDecoration(
                          hintText: 'Or type to Voice Director…',
                          isDense: true,
                          contentPadding: EdgeInsets.symmetric(horizontal: 12, vertical: 10),
                        ),
                      ),
                    ),
                    const SizedBox(width: 8),
                    IconButton.filled(
                      style: IconButton.styleFrom(
                        backgroundColor: pal.pine,
                        foregroundColor: Theme.of(context).colorScheme.onPrimary,
                      ),
                      onPressed: () {
                        if (_textCtrl.text.trim().isNotEmpty) {
                          v.sendText(_textCtrl.text);
                          _textCtrl.clear();
                        }
                      },
                      icon: const Icon(Icons.arrow_upward, size: 18),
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

class _TranscriptTile extends StatelessWidget {
  const _TranscriptTile({required this.item});
  final VoiceTranscriptItem item;

  @override
  Widget build(BuildContext context) {
    final pal = context.pal;
    if (item.role == 'tool') {
      return Padding(
        padding: const EdgeInsets.only(bottom: 8),
        child: Row(
          children: [
            Icon(Icons.bolt, size: 14, color: pal.pine),
            const SizedBox(width: 6),
            Expanded(
              child: Text(
                item.text,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(fontFamily: 'monospace', fontSize: 11.5, color: pal.inkMuted),
              ),
            ),
            if (item.latencyMs != null)
              Text(
                '${item.latencyMs}ms',
                style: TextStyle(fontFamily: 'monospace', fontSize: 11, color: pal.inkMuted),
              ),
          ],
        ),
      );
    }

    if (item.role == 'report') {
      return Container(
        margin: const EdgeInsets.only(bottom: 10),
        padding: const EdgeInsets.symmetric(horizontal: 11, vertical: 8),
        decoration: BoxDecoration(
          color: pal.pineSoft,
          borderRadius: BorderRadius.circular(8),
          border: Border.all(color: pal.pine.withValues(alpha: 0.25)),
        ),
        child: Row(
          children: [
            Icon(Icons.notifications_active_outlined, size: 15, color: pal.pine),
            const SizedBox(width: 8),
            Expanded(
              child: Text(
                item.text,
                style: TextStyle(fontSize: 12.5, fontWeight: FontWeight.w500, color: pal.pine),
              ),
            ),
          ],
        ),
      );
    }

    final isUser = item.role == 'user';
    final isSystem = item.role == 'system';
    return Container(
      margin: const EdgeInsets.only(bottom: 12),
      padding: EdgeInsets.only(left: isUser ? 10 : 0),
      decoration: isUser
          ? BoxDecoration(border: Border(left: BorderSide(color: pal.pine, width: 2)))
          : null,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            isUser
                ? 'YOU'
                : isSystem
                    ? 'SYSTEM'
                    : 'VOICE DIRECTOR',
            style: TextStyle(
              fontFamily: 'monospace',
              fontSize: 10,
              fontWeight: FontWeight.w600,
              letterSpacing: 0.8,
              color: isSystem ? pal.error : pal.inkMuted,
            ),
          ),
          const SizedBox(height: 2),
          Text(
            item.text,
            style: TextStyle(
              fontSize: 14,
              height: 1.48,
              color: isSystem ? pal.error : pal.inkPrimary,
            ),
          ),
        ],
      ),
    );
  }
}

/// Fibonacci dotted sphere matching the Mac Voice Director orb aesthetic.
class _DottedOrbPainter extends CustomPainter {
  const _DottedOrbPainter({
    required this.phase,
    required this.level,
    required this.active,
    required this.muted,
    required this.acting,
    required this.color,
    required this.mutedColor,
  });

  final double phase;
  final double level;
  final bool active;
  final bool muted;
  final bool acting;
  final Color color;
  final Color mutedColor;

  @override
  void paint(Canvas canvas, Size size) {
    final cx = size.width / 2;
    final cy = size.height / 2;
    final baseR = size.width * 0.36;
    final breath = active ? math.sin(phase * 2) * 3.0 : math.sin(phase) * 1.5;
    final radius = baseR + breath + (level * 14.0);

    const count = 130;
    const goldenAngle = 2.399963229728653;
    final rotY = phase * (acting ? 1.8 : 0.65);
    final rotX = math.sin(phase * 0.5) * 0.35;
    final cosY = math.cos(rotY);
    final sinY = math.sin(rotY);
    final cosX = math.cos(rotX);
    final sinX = math.sin(rotX);

    final baseColor = (!active || muted) ? mutedColor : color;
    final paint = Paint()..style = PaintingStyle.fill;

    for (var i = 0; i < count; i++) {
      final t = (i + 0.5) / count;
      final phi = math.acos(1 - 2 * t);
      final theta = goldenAngle * i;

      final x0 = math.sin(phi) * math.cos(theta);
      final y0 = math.sin(phi) * math.sin(theta);
      final z0 = math.cos(phi);

      // Rotate around Y then X
      final x1 = x0 * cosY + z0 * sinY;
      final z1 = -x0 * sinY + z0 * cosY;
      final y2 = y0 * cosX - z1 * sinX;
      final z2 = y0 * sinX + z1 * cosX;

      final depth = (z2 + 1.35) / 2.35;
      final px = cx + x1 * radius;
      final py = cy + y2 * radius;
      final dotR = (1.35 + depth * 1.65) * (1.0 + level * 0.25);
      final alpha = (0.18 + depth * 0.78).clamp(0.12, 0.95);

      paint.color = baseColor.withValues(alpha: alpha);
      canvas.drawCircle(Offset(px, py), dotR, paint);
    }
  }

  @override
  bool shouldRepaint(covariant _DottedOrbPainter old) =>
      old.phase != phase || old.level != level || old.active != active || old.muted != muted || old.acting != acting;
}
