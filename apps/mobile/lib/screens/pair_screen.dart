import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:mobile_scanner/mobile_scanner.dart';

import '../models/models.dart';
import '../services/relay_client.dart';
import '../theme.dart';

class PairScreen extends StatefulWidget {
  const PairScreen({super.key, required this.client});

  final RelayClient client;

  @override
  State<PairScreen> createState() => _PairScreenState();
}

class _PairScreenState extends State<PairScreen> {
  final _codeCtrl = TextEditingController();
  final _relayCtrl = TextEditingController(text: kDefaultRelayUrl);
  bool _showAdvanced = false;
  bool _submitting = false;
  String _error = '';

  @override
  void dispose() {
    _codeCtrl.dispose();
    _relayCtrl.dispose();
    super.dispose();
  }

  Future<bool> _confirmCustomRelayIfNeeded(String? relayUrl) async {
    if (relayUrl == null || relayUrl.isEmpty || !isCustomRelayUrl(relayUrl)) {
      return true;
    }
    final host = Uri.tryParse(relayUrl)?.host ?? relayUrl;
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('Connect to custom relay?'),
        content: Text(
          'This pairing link points to a non-default relay server:\n\n$host\n\nOnly continue if you trust and operate this relay.',
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(ctx).pop(false),
            child: const Text('Cancel'),
          ),
          FilledButton(
            onPressed: () => Navigator.of(ctx).pop(true),
            child: const Text('Trust & Connect'),
          ),
        ],
      ),
    );
    return confirmed == true;
  }

  Future<void> _submit([String? overrideInput]) async {
    final raw = (overrideInput ?? _codeCtrl.text).trim();
    if (raw.isEmpty) {
      setState(() => _error = 'Enter your 6-character pairing code or scan the QR code.');
      return;
    }
    final parsed = parsePairingInput(raw);
    if (parsed == null) {
      setState(() => _error = 'Invalid pairing code or non-HTTPS relay URL.');
      return;
    }
    final fallback = _relayCtrl.text.trim().isEmpty ? kDefaultRelayUrl : _relayCtrl.text.trim();
    final targetRelay = parsed.relayUrl ?? validateRelayUrl(fallback);
    if (targetRelay == null) {
      setState(() => _error = 'Relay server URL must use https://.');
      return;
    }
    if (!await _confirmCustomRelayIfNeeded(targetRelay)) {
      return;
    }
    if (!mounted) return;
    setState(() {
      _submitting = true;
      _error = '';
    });
    try {
      await widget.client.pairWithInput(
        raw,
        fallbackRelayUrl: targetRelay,
      );
    } catch (e) {
      if (mounted) {
        setState(() => _error = e.toString());
      }
    } finally {
      if (mounted) {
        setState(() => _submitting = false);
      }
    }
  }

  Future<void> _pasteAndFill() async {
    final data = await Clipboard.getData(Clipboard.kTextPlain);
    final txt = data?.text?.trim() ?? '';
    if (txt.isEmpty) return;
    final parsed = parsePairingInput(txt);
    if (parsed != null) {
      _codeCtrl.text = parsed.code;
      if (parsed.relayUrl != null) {
        _relayCtrl.text = parsed.relayUrl!;
      }
      await _submit(txt);
    } else {
      _codeCtrl.text = txt;
      setState(() => _error = 'Clipboard does not contain a valid ONE-XXXXXX code or pairing link.');
    }
  }

  Future<void> _openQrScanner() async {
    final scanned = await showModalBottomSheet<String>(
      context: context,
      isScrollControlled: true,
      backgroundColor: Colors.black,
      builder: (_) => const _QrScannerSheet(),
    );
    if (scanned != null && scanned.isNotEmpty && mounted) {
      final parsed = parsePairingInput(scanned);
      if (parsed != null) {
        _codeCtrl.text = parsed.code;
        if (parsed.relayUrl != null) {
          _relayCtrl.text = parsed.relayUrl!;
        }
      }
      await _submit(scanned);
    }
  }

  @override
  Widget build(BuildContext context) {
    final pal = context.pal;
    return Scaffold(
      appBar: AppBar(
        title: const Row(
          children: [
            OneAiBrandBadge(size: 24),
            SizedBox(width: 10),
            Text(
              'One AI Harness',
              style: TextStyle(fontSize: 15, fontWeight: FontWeight.w600, letterSpacing: -0.2),
            ),
          ],
        ),
        actions: [
          IconButton(
            tooltip: 'Toggle theme',
            onPressed: widget.client.toggleDarkMode,
            icon: Icon(widget.client.darkMode ? Icons.light_mode_outlined : Icons.dark_mode_outlined, size: 20),
          ),
        ],
      ),
      body: SafeArea(
        child: SingleChildScrollView(
          padding: const EdgeInsets.symmetric(horizontal: 22, vertical: 20),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Text(
                'REMOTE COMPANION',
                style: TextStyle(
                  fontFamily: 'monospace',
                  fontSize: 11.5,
                  fontWeight: FontWeight.w600,
                  letterSpacing: 1.1,
                  color: pal.pine,
                ),
              ),
              const SizedBox(height: 8),
              Text(
                'Pair with your Mac Harness',
                style: TextStyle(
                  fontSize: 30,
                  fontWeight: FontWeight.w400,
                  height: 1.15,
                  letterSpacing: -0.6,
                  color: pal.inkPrimary,
                ),
              ),
              const SizedBox(height: 10),
              Text(
                'Click the Phone icon in One AI Company Harness on your Mac to display a single-use QR code or 6-character pairing code.',
                style: TextStyle(fontSize: 14.5, height: 1.5, color: pal.inkSecondary),
              ),
              const SizedBox(height: 24),

              // Primary Scan QR button
              FilledButton.icon(
                onPressed: _submitting ? null : _openQrScanner,
                style: FilledButton.styleFrom(
                  backgroundColor: pal.pine,
                  foregroundColor: Theme.of(context).colorScheme.onPrimary,
                  minimumSize: const Size.fromHeight(50),
                  shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(8)),
                  elevation: 0,
                ),
                icon: const Icon(Icons.qr_code_scanner, size: 20),
                label: const Text('Scan QR code', style: TextStyle(fontSize: 15, fontWeight: FontWeight.w600)),
              ),

              const SizedBox(height: 22),
              Row(
                children: [
                  Expanded(child: Divider(color: pal.border)),
                  Padding(
                    padding: const EdgeInsets.symmetric(horizontal: 12),
                    child: Text(
                      'OR ENTER CODE',
                      style: TextStyle(
                        fontFamily: 'monospace',
                        fontSize: 11,
                        color: pal.inkMuted,
                        letterSpacing: 0.8,
                      ),
                    ),
                  ),
                  Expanded(child: Divider(color: pal.border)),
                ],
              ),
              const SizedBox(height: 18),

              TextField(
                controller: _codeCtrl,
                textCapitalization: TextCapitalization.characters,
                autocorrect: false,
                enabled: !_submitting,
                textInputAction: TextInputAction.go,
                onSubmitted: (_) => _submit(),
                style: TextStyle(
                  fontFamily: 'monospace',
                  fontSize: 20,
                  fontWeight: FontWeight.w600,
                  letterSpacing: 2.2,
                  color: pal.inkPrimary,
                ),
                decoration: InputDecoration(
                  hintText: 'ONE-XXXXXX',
                  hintStyle: TextStyle(
                    fontFamily: 'monospace',
                    fontSize: 18,
                    letterSpacing: 2.0,
                    color: pal.inkMuted.withValues(alpha: 0.55),
                  ),
                  suffixIcon: TextButton(
                    onPressed: _submitting ? null : _pasteAndFill,
                    child: Text('Paste', style: TextStyle(color: pal.pine, fontWeight: FontWeight.w600)),
                  ),
                ),
              ),

              if (_error.isNotEmpty) ...[
                const SizedBox(height: 12),
                Text(_error, style: TextStyle(color: pal.error, fontSize: 13.5, height: 1.4)),
              ],

              const SizedBox(height: 14),
              OutlinedButton(
                onPressed: _submitting ? null : () => _submit(),
                style: OutlinedButton.styleFrom(
                  foregroundColor: pal.inkPrimary,
                  side: BorderSide(color: pal.border),
                  minimumSize: const Size.fromHeight(46),
                  shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(8)),
                ),
                child: _submitting
                    ? SizedBox(
                        width: 18,
                        height: 18,
                        child: CircularProgressIndicator(strokeWidth: 2, color: pal.pine),
                      )
                    : const Text('Connect with code', style: TextStyle(fontSize: 14.5, fontWeight: FontWeight.w500)),
              ),

              const SizedBox(height: 18),
              InkWell(
                onTap: () => setState(() => _showAdvanced = !_showAdvanced),
                borderRadius: BorderRadius.circular(6),
                child: Padding(
                  padding: const EdgeInsets.symmetric(vertical: 6),
                  child: Row(
                    children: [
                      Icon(
                        _showAdvanced ? Icons.expand_less : Icons.expand_more,
                        size: 18,
                        color: pal.inkMuted,
                      ),
                      const SizedBox(width: 6),
                      Text(
                        'Relay server',
                        style: TextStyle(fontSize: 13, color: pal.inkMuted),
                      ),
                    ],
                  ),
                ),
              ),
              if (_showAdvanced) ...[
                const SizedBox(height: 8),
                TextField(
                  controller: _relayCtrl,
                  autocorrect: false,
                  keyboardType: TextInputType.url,
                  style: TextStyle(fontFamily: 'monospace', fontSize: 13, color: pal.inkPrimary),
                  decoration: const InputDecoration(
                    labelText: 'One AI Remote Relay URL',
                    hintText: kDefaultRelayUrl,
                  ),
                ),
              ],

              const SizedBox(height: 28),
              Container(
                padding: const EdgeInsets.all(14),
                decoration: BoxDecoration(
                  color: pal.surfaceSubtle,
                  borderRadius: BorderRadius.circular(8),
                  border: Border.all(color: pal.borderSubtle),
                ),
                child: Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Icon(Icons.shield_outlined, size: 18, color: pal.pine),
                    const SizedBox(width: 10),
                    Expanded(
                      child: Text(
                        'End-to-end TLS via One AI Remote Relay. Your Mac opens an outbound connection—no open ports or VPN required. Revoke anytime in Admin.',
                        style: TextStyle(fontSize: 12.5, height: 1.45, color: pal.inkSecondary),
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _QrScannerSheet extends StatefulWidget {
  const _QrScannerSheet();

  @override
  State<_QrScannerSheet> createState() => _QrScannerSheetState();
}

class _QrScannerSheetState extends State<_QrScannerSheet> {
  final MobileScannerController _controller = MobileScannerController(
    detectionSpeed: DetectionSpeed.noDuplicates,
  );
  bool _handled = false;

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final h = MediaQuery.of(context).size.height;
    return SizedBox(
      height: h * 0.78,
      child: Stack(
        children: [
          MobileScanner(
            controller: _controller,
            onDetect: (capture) {
              if (_handled) return;
              for (final b in capture.barcodes) {
                final val = b.rawValue?.trim() ?? '';
                if (val.isNotEmpty && parsePairingInput(val) != null) {
                  _handled = true;
                  Navigator.of(context).pop(val);
                  return;
                }
              }
            },
          ),
          Positioned(
            top: 16,
            left: 16,
            right: 16,
            child: Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: [
                Container(
                  padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
                  decoration: BoxDecoration(
                    color: Colors.black.withValues(alpha: 0.65),
                    borderRadius: BorderRadius.circular(20),
                  ),
                  child: const Text(
                    'Point at QR in Mac Harness',
                    style: TextStyle(color: Colors.white, fontSize: 13, fontWeight: FontWeight.w500),
                  ),
                ),
                IconButton.filled(
                  style: IconButton.styleFrom(backgroundColor: Colors.black.withValues(alpha: 0.65)),
                  onPressed: () => Navigator.of(context).pop(),
                  icon: const Icon(Icons.close, color: Colors.white),
                ),
              ],
            ),
          ),
          Center(
            child: Container(
              width: 240,
              height: 240,
              decoration: BoxDecoration(
                borderRadius: BorderRadius.circular(14),
                border: Border.all(color: const Color(0xFF76C9AD), width: 2.5),
              ),
            ),
          ),
        ],
      ),
    );
  }
}
