# One AI Company Harness (Mobile Companion — iOS & Android)

Open-source **Flutter** companion app for **One AI Company Harness** — monitor live coding threads, inspect artifacts, steer agents in isolated git worktrees, and orchestrate work hands-free over Bluetooth headphones with **Voice Director** from anywhere.

---

## Architecture

- **Zero open ports / zero VPN**: Pairs with your desktop Harness in one QR scan (or 6-character code) over an outbound-only TLS relay (`oneai-relay`).
- **Strictly allowlisted RPC**: Only thread management, message steering/queueing, timers, artifacts, and workspace terminal actions are exposed; desktop settings, Keychain secrets, and cloud sign-out are never accessible from mobile.
- **Zero prompts or LLM keys in the app**: All Voice Director prompts, tool schemas, and upstream Vertex AI credentials live server-side on One AI Cloud; the mobile app sends only a lightweight `clientInit` frame (`client: "mobile"`, voice, model, workspace snapshot).
- **Native full-duplex Bluetooth audio**:
  - **Android** (`VoiceAudioEngine.kt` + `VoiceForegroundService.kt`): `16 kHz` `VOICE_COMMUNICATION` capture with hardware AEC/NS, BLE Headset / Bluetooth SCO / Headset / Speaker hotplug routing, `24 kHz` streaming playback with instant barge-in, adaptive local silence gate, and Android 14+ foreground microphone service for screen-off pocket use.
  - **iOS** (`VoiceAudioEngine.swift` + `AppDelegate.swift`): `AVAudioSession` `.playAndRecord` / `.voiceChat` with AirPods & Bluetooth HFP/A2DP hotplug routing, `AVAudioConverter` `16 kHz` capture + adaptive local silence gate, `24 kHz` `AVAudioPlayerNode` playback with instant barge-in, and background audio mode (`UIBackgroundModes: audio`).

---

## Building From Source

### Prerequisites
- Flutter 3.38+ / Dart 3.14+
- Android SDK + JDK 17 (for Android builds)
- Xcode 16+ (for iOS builds)

### Test & Analyze
```bash
flutter pub get
flutter analyze
flutter test
```

### Build Release APK (Android arm64)
```bash
flutter build apk --release --split-per-abi
```

### Build iOS (Simulator / Archive)
```bash
flutter build ios --simulator --no-codesign
```

---

## License

Licensed under the [Apache License, Version 2.0](./LICENSE).
