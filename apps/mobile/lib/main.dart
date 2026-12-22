import 'package:material_ui/material_ui.dart';

import 'screens/pair_screen.dart';
import 'screens/sessions_screen.dart';
import 'services/relay_client.dart';
import 'services/voice_director_service.dart';
import 'theme.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(const OneAiHarnessMobileApp());
}

class OneAiHarnessMobileApp extends StatefulWidget {
  const OneAiHarnessMobileApp({super.key, this.client});

  final RelayClient? client;

  @override
  State<OneAiHarnessMobileApp> createState() => _OneAiHarnessMobileAppState();
}

class _OneAiHarnessMobileAppState extends State<OneAiHarnessMobileApp> {
  late final RelayClient _client;
  late final VoiceDirectorService _voice;
  late final bool _ownsClient;

  @override
  void initState() {
    super.initState();
    _ownsClient = widget.client == null;
    _client = widget.client ?? RelayClient();
    _voice = VoiceDirectorService(relay: _client);
    if (!_client.isInitialized) {
      _client.init();
    }
  }

  @override
  void dispose() {
    _voice.dispose();
    if (_ownsClient) {
      _client.dispose();
    }
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: _client,
      builder: (context, _) {
        return MaterialApp(
          title: 'One AI Harness',
          debugShowCheckedModeBanner: false,
          theme: buildOneAiTheme(Brightness.light),
          darkTheme: buildOneAiTheme(Brightness.dark),
          themeMode: _client.darkMode ? ThemeMode.dark : ThemeMode.light,
          home: !_client.isInitialized
              ? const Scaffold(body: Center(child: CircularProgressIndicator(strokeWidth: 2)))
              : _client.isPaired
                  ? SessionsScreen(client: _client, voice: _voice)
                  : PairScreen(client: _client),
        );
      },
    );
  }
}
