import AVFoundation
import Flutter
import Foundation

/// Low-latency full-duplex iOS Bluetooth voice engine mirroring Android's `VoiceAudioEngine.kt`:
/// - Uses `AVAudioSession` `.playAndRecord` + `.voiceChat` (hardware AEC + NS) with
///   `[.allowBluetooth, .allowBluetoothA2DP, .defaultToSpeaker]` for seamless AirPods/headset routing.
/// - Resamples live mic capture to 16 kHz mono Int16 PCM (32 ms / 512-sample frames) with an
///   adaptive local silence gate (320 ms pre-roll + 1.15 s hangover) and strict local mute.
/// - Plays 24 kHz mono Int16 PCM via `AVAudioPlayerNode` with instant barge-in `interrupt()`.
final class VoiceAudioEngine {
  private static let captureRate: Double = 16000.0
  private static let playbackRate: Double = 24000.0
  private static let frameMs: Int = 32
  private static let frameSamples: Int = 512 // 16000 * 32 / 1000
  private static let frameBytes: Int = 1024  // 512 * 2 bytes
  private static let preRollFrames: Int = 10 // 320 ms
  private static let hangoverFrames: Int = 22 // ~704 ms tail + explicit audioStreamEnd

  private let onEvent: ([String: Any]) -> Void
  private let stateQueue = DispatchQueue(label: "company.oneai.harness.voice_state")

  private var audioEngine: AVAudioEngine?
  private var playerNode: AVAudioPlayerNode?
  private var captureConverter: AVAudioConverter?
  private var targetCaptureFormat: AVAudioFormat?
  private var playbackFormat: AVAudioFormat?

  private var running = false
  private var muted = false
  private var vadEnabled = true
  private var gatedMs: Int64 = 0
  private var streamedMs: Int64 = 0
  private var playbackLevel: Double = 0.0
  private var currentRoute: String = "Speaker"

  // Streaming frame assembler + adaptive silence gate state (accessed only on stateQueue)
  private var pendingCaptureBytes = Data()
  private var preRoll: [Data] = []
  private var noiseFloor: Double = 0.008
  private var gateOpen: Bool = false
  private var hangoverRemaining: Int = 0
  private var speechStreak: Int = 0
  private var tickCount: Int = 0
  private var activePlaybackBuffers: Int = 0

  private var routeObserver: NSObjectProtocol?
  private var interruptionObserver: NSObjectProtocol?
  private var configObserver: NSObjectProtocol?

  init(onEvent: @escaping ([String: Any]) -> Void) {
    self.onEvent = onEvent
  }

  func start(enableVad: Bool, startMuted: Bool) throws -> String {
    stop()

    let session = AVAudioSession.sharedInstance()
    try session.setCategory(
      .playAndRecord,
      mode: .voiceChat,
      options: [.allowBluetooth, .allowBluetoothA2DP, .defaultToSpeaker]
    )
    try? session.setPreferredSampleRate(Self.captureRate)
    try? session.setPreferredIOBufferDuration(0.02)
    try session.setActive(true, options: [])

    let route = detectCurrentRoute(session)

    let engine = AVAudioEngine()
    let player = AVAudioPlayerNode()
    guard let playFmt = AVAudioFormat(
      commonFormat: .pcmFormatFloat32,
      sampleRate: Self.playbackRate,
      channels: 1,
      interleaved: false
    ),
    let capFmt = AVAudioFormat(
      commonFormat: .pcmFormatInt16,
      sampleRate: Self.captureRate,
      channels: 1,
      interleaved: true
    ) else {
      throw NSError(
        domain: "OneAiVoiceAudio",
        code: -1,
        userInfo: [NSLocalizedDescriptionKey: "Failed constructing PCM audio formats."]
      )
    }

    engine.attach(player)
    engine.connect(player, to: engine.mainMixerNode, format: playFmt)

    let inputNode = engine.inputNode
    let hwInputFmt = inputNode.outputFormat(forBus: 0)
    guard hwInputFmt.sampleRate > 0, hwInputFmt.channelCount > 0 else {
      try? session.setActive(false, options: [.notifyOthersOnDeactivation])
      throw NSError(
        domain: "OneAiVoiceAudio",
        code: -2,
        userInfo: [NSLocalizedDescriptionKey: "Audio input device unavailable."]
      )
    }

    let converter = AVAudioConverter(from: hwInputFmt, to: capFmt)
    guard let converter else {
      try? session.setActive(false, options: [.notifyOthersOnDeactivation])
      throw NSError(
        domain: "OneAiVoiceAudio",
        code: -3,
        userInfo: [NSLocalizedDescriptionKey: "Could not initialize 16 kHz audio converter."]
      )
    }

    stateQueue.sync {
      self.vadEnabled = enableVad
      self.muted = startMuted
      self.gatedMs = 0
      self.streamedMs = 0
      self.playbackLevel = 0.0
      self.currentRoute = route
      self.pendingCaptureBytes.removeAll(keepingCapacity: true)
      self.preRoll.removeAll(keepingCapacity: true)
      self.noiseFloor = 0.008
      self.gateOpen = false
      self.hangoverRemaining = 0
      self.speechStreak = 0
      self.tickCount = 0
      self.activePlaybackBuffers = 0
      self.audioEngine = engine
      self.playerNode = player
      self.captureConverter = converter
      self.targetCaptureFormat = capFmt
      self.playbackFormat = playFmt
      self.running = true
    }

    inputNode.installTap(onBus: 0, bufferSize: 1024, format: hwInputFmt) { [weak self] buffer, _ in
      self?.handleInputBuffer(buffer)
    }

    engine.prepare()
    try engine.start()
    player.play()

    registerAudioSessionObservers(engine)
    return route
  }

  /// iOS stops the engine when the audio hardware changes (headphones connected or removed), and the
  /// microphone's format changes with it. Rebuild the capture side, or the call stays open but deaf.
  /// Runs on stateQueue.
  private func resumeAfterHardwareChange() {
    guard running, let engine = audioEngine, !engine.isRunning,
          let capFmt = targetCaptureFormat else { return }
    let inputNode = engine.inputNode
    inputNode.removeTap(onBus: 0)
    let hwFmt = inputNode.outputFormat(forBus: 0)
    guard hwFmt.sampleRate > 0, hwFmt.channelCount > 0,
          let converter = AVAudioConverter(from: hwFmt, to: capFmt) else { return }
    captureConverter = converter
    pendingCaptureBytes.removeAll(keepingCapacity: true)
    activePlaybackBuffers = 0
    inputNode.installTap(onBus: 0, bufferSize: 1024, format: hwFmt) { [weak self] buffer, _ in
      self?.handleInputBuffer(buffer)
    }
    engine.prepare()
    do {
      try engine.start()
      playerNode?.play()
    } catch {
      NSLog("OneAiVoiceAudio: restart after hardware change failed: \(error.localizedDescription)")
    }
  }

  func setMuted(_ isMuted: Bool) {
    stateQueue.async {
      self.muted = isMuted
    }
  }

  func setVadEnabled(_ enabled: Bool) {
    stateQueue.async {
      self.vadEnabled = enabled
    }
  }

  func playPcm24k(_ data: Data) {
    guard !data.isEmpty else { return }
    stateQueue.async {
      guard self.running,
            let player = self.playerNode,
            let engine = self.audioEngine,
            let fmt = self.playbackFormat else { return }

      let sampleCount = data.count / 2
      guard sampleCount > 0,
            let pcmBuf = AVAudioPCMBuffer(
              pcmFormat: fmt,
              frameCapacity: AVAudioFrameCount(sampleCount)
            ),
            let dst = pcmBuf.floatChannelData?[0] else { return }

      pcmBuf.frameLength = AVAudioFrameCount(sampleCount)
      var sumSq: Double = 0.0
      data.withUnsafeBytes { raw in
        guard let base = raw.bindMemory(to: Int16.self).baseAddress else { return }
        for i in 0..<sampleCount {
          let s = Double(Int16(littleEndian: base[i])) / 32768.0
          dst[i] = Float(s)
          sumSq += s * s
        }
      }
      let rms = sqrt(sumSq / Double(sampleCount))
      self.playbackLevel = min(1.0, rms * 5.0)

      if !engine.isRunning {
        self.resumeAfterHardwareChange()
      }
      guard engine.isRunning else { return }
      if !player.isPlaying {
        player.play()
      }
      self.activePlaybackBuffers += 1
      player.scheduleBuffer(pcmBuf, completionCallbackType: .dataPlayedBack) { [weak self] _ in
        self?.stateQueue.async {
          guard let self else { return }
          self.activePlaybackBuffers = max(0, self.activePlaybackBuffers - 1)
          if self.activePlaybackBuffers == 0 {
            self.playbackLevel = 0.0
          }
        }
      }
    }
  }

  func interrupt() {
    stateQueue.async {
      self.playbackLevel = 0.0
      self.activePlaybackBuffers = 0
      guard let player = self.playerNode else { return }
      player.stop()
      if self.running, self.audioEngine?.isRunning == true {
        player.play()
      }
    }
  }

  func stop() {
    unregisterAudioSessionObservers()
    stateQueue.sync {
      self.running = false
      self.playbackLevel = 0.0
      self.activePlaybackBuffers = 0
      self.pendingCaptureBytes.removeAll(keepingCapacity: false)
      self.preRoll.removeAll(keepingCapacity: false)

      if let engine = self.audioEngine {
        engine.inputNode.removeTap(onBus: 0)
        self.playerNode?.stop()
        engine.stop()
      }
      self.playerNode = nil
      self.audioEngine = nil
      self.captureConverter = nil
      self.targetCaptureFormat = nil
      self.playbackFormat = nil
    }
    try? AVAudioSession.sharedInstance().setActive(false, options: [.notifyOthersOnDeactivation])
  }

  private func handleInputBuffer(_ inputBuffer: AVAudioPCMBuffer) {
    stateQueue.async {
      guard self.running,
            let converter = self.captureConverter,
            let dstFmt = self.targetCaptureFormat else { return }

      let ratio = dstFmt.sampleRate / inputBuffer.format.sampleRate
      let outFrames = AVAudioFrameCount(max(16, Int(ceil(Double(inputBuffer.frameLength) * ratio)) + 16))
      guard let converted = AVAudioPCMBuffer(pcmFormat: dstFmt, frameCapacity: outFrames) else { return }

      var provided = false
      var convErr: NSError?
      let status = converter.convert(to: converted, error: &convErr) { _, outStatus in
        if provided {
          outStatus.pointee = .noDataNow
          return nil
        }
        provided = true
        outStatus.pointee = .haveData
        return inputBuffer
      }
      guard status != .error, convErr == nil, converted.frameLength > 0,
            let int16Ptr = converted.int16ChannelData?[0] else { return }

      let byteCount = Int(converted.frameLength) * MemoryLayout<Int16>.size
      self.pendingCaptureBytes.append(
        UnsafeBufferPointer(start: int16Ptr, count: Int(converted.frameLength))
      )
      if byteCount <= 0 { return }

      while self.pendingCaptureBytes.count >= Self.frameBytes {
        let frame = self.pendingCaptureBytes.prefix(Self.frameBytes)
        self.pendingCaptureBytes.removeFirst(Self.frameBytes)
        self.processFrame(Data(frame))
      }
    }
  }

  private func processFrame(_ frame: Data) {
    if muted {
      if gateOpen {
        gateOpen = false
        emitAudioEnd()
      }
      hangoverRemaining = 0
      speechStreak = 0
      preRoll.removeAll(keepingCapacity: true)
      gatedMs += Int64(Self.frameMs)
      tickCount += 1
      if tickCount % 3 == 0 {
        emitStats(micLevel: 0.0, gateOpen: false)
      }
      return
    }

    let (rms, zcr) = analyzePcm16(frame)
    let level = min(1.0, rms * 6.5)

    if !vadEnabled {
      gateOpen = true
      streamedMs += Int64(Self.frameMs)
      emitAudio(frame)
    } else {
      let threshold = min(0.085, max(0.013, noiseFloor * 2.7))
      let looksLikeSpeech = rms >= threshold && zcr >= 0.008 && zcr <= 0.48
      if !gateOpen && !looksLikeSpeech {
        noiseFloor = noiseFloor * 0.96 + rms * 0.04
      }

      if looksLikeSpeech {
        speechStreak += 1
        hangoverRemaining = Self.hangoverFrames
        if !gateOpen && speechStreak >= 2 {
          gateOpen = true
          for buffered in preRoll {
            streamedMs += Int64(Self.frameMs)
            emitAudio(buffered)
          }
          preRoll.removeAll(keepingCapacity: true)
        }
      } else {
        speechStreak = 0
        if hangoverRemaining > 0 {
          hangoverRemaining -= 1
        } else if gateOpen {
          gateOpen = false
          emitAudioEnd()
        }
      }

      if gateOpen {
        streamedMs += Int64(Self.frameMs)
        emitAudio(frame)
      } else {
        gatedMs += Int64(Self.frameMs)
        if preRoll.count >= Self.preRollFrames {
          preRoll.removeFirst()
        }
        preRoll.append(frame)
      }
    }

    tickCount += 1
    if tickCount % 3 == 0 {
      if activePlaybackBuffers == 0 {
        playbackLevel *= 0.6
        if playbackLevel < 0.01 { playbackLevel = 0.0 }
      }
      emitStats(micLevel: level, gateOpen: gateOpen)
    }
  }

  private func analyzePcm16(_ data: Data) -> (Double, Double) {
    let samples = data.count / 2
    guard samples > 0 else { return (0.0, 0.0) }
    var sumSq: Double = 0.0
    var crossings: Int = 0
    var prev: Int16 = 0
    data.withUnsafeBytes { raw in
      guard let base = raw.bindMemory(to: Int16.self).baseAddress else { return }
      for i in 0..<samples {
        let sample = Int16(littleEndian: base[i])
        let norm = Double(sample) / 32768.0
        sumSq += norm * norm
        if i > 0 && ((sample >= 0 && prev < 0) || (sample < 0 && prev >= 0)) {
          crossings += 1
        }
        prev = sample
      }
    }
    return (sqrt(sumSq / Double(samples)), Double(crossings) / Double(samples))
  }

  private func emitAudio(_ pcm: Data) {
    let payload: [String: Any] = [
      "type": "audio",
      "pcm": FlutterStandardTypedData(bytes: pcm),
    ]
    DispatchQueue.main.async { [weak self] in
      self?.onEvent(payload)
    }
  }

  private func emitAudioEnd() {
    let payload: [String: Any] = [
      "type": "audio_end",
    ]
    DispatchQueue.main.async { [weak self] in
      self?.onEvent(payload)
    }
  }

  private func emitStats(micLevel: Double, gateOpen: Bool) {
    let payload: [String: Any] = [
      "type": "stats",
      "level": micLevel,
      "playbackLevel": playbackLevel,
      "gateOpen": gateOpen,
      "gatedMs": gatedMs,
      "streamedMs": streamedMs,
      "route": currentRoute,
    ]
    DispatchQueue.main.async { [weak self] in
      self?.onEvent(payload)
    }
  }

  private func detectCurrentRoute(_ session: AVAudioSession) -> String {
    for out in session.currentRoute.outputs {
      switch out.portType {
      case .bluetoothHFP, .bluetoothA2DP, .bluetoothLE:
        return out.portName.isEmpty ? "Bluetooth" : out.portName
      case .headphones, .usbAudio:
        return "Headset"
      case .builtInSpeaker:
        return "Speaker"
      case .builtInReceiver:
        return "Receiver"
      default:
        continue
      }
    }
    return "Speaker"
  }

  private func registerAudioSessionObservers(_ engine: AVAudioEngine) {
    unregisterAudioSessionObservers()
    let center = NotificationCenter.default
    configObserver = center.addObserver(
      forName: .AVAudioEngineConfigurationChange,
      object: engine,
      queue: nil
    ) { [weak self] _ in
      self?.stateQueue.async { self?.resumeAfterHardwareChange() }
    }
    routeObserver = center.addObserver(
      forName: AVAudioSession.routeChangeNotification,
      object: nil,
      queue: nil
    ) { [weak self] _ in
      guard let self else { return }
      let route = self.detectCurrentRoute(AVAudioSession.sharedInstance())
      self.stateQueue.async {
        self.currentRoute = route
      }
    }
    interruptionObserver = center.addObserver(
      forName: AVAudioSession.interruptionNotification,
      object: nil,
      queue: nil
    ) { [weak self] note in
      guard let self,
            let info = note.userInfo,
            let rawType = info[AVAudioSessionInterruptionTypeKey] as? UInt,
            let type = AVAudioSession.InterruptionType(rawValue: rawType) else { return }
      if type == .ended {
        self.stateQueue.async {
          guard self.running else { return }
          try? AVAudioSession.sharedInstance().setActive(true, options: [])
          self.resumeAfterHardwareChange()
          if self.audioEngine?.isRunning == true { self.playerNode?.play() }
        }
      }
    }
  }

  private func unregisterAudioSessionObservers() {
    let center = NotificationCenter.default
    if let o = routeObserver { center.removeObserver(o) }
    if let o = interruptionObserver { center.removeObserver(o) }
    if let o = configObserver { center.removeObserver(o) }
    routeObserver = nil
    interruptionObserver = nil
    configObserver = nil
  }
}

/// Flutter platform channel bridge for iOS Voice Director audio (`company.oneai.harness/voice_audio`).
final class OneAiVoiceAudioPlugin: NSObject, FlutterPlugin, FlutterStreamHandler {
  private static let methodChannelName = "company.oneai.harness/voice_audio"
  private static let eventChannelName = "company.oneai.harness/voice_audio_events"

  private var eventSink: FlutterEventSink?
  private lazy var engine = VoiceAudioEngine { [weak self] ev in
    self?.eventSink?(ev)
  }

  static func register(with registrar: FlutterPluginRegistrar) {
    let instance = OneAiVoiceAudioPlugin()
    let methodChannel = FlutterMethodChannel(
      name: methodChannelName,
      binaryMessenger: registrar.messenger()
    )
    registrar.addMethodCallDelegate(instance, channel: methodChannel)

    let eventChannel = FlutterEventChannel(
      name: eventChannelName,
      binaryMessenger: registrar.messenger()
    )
    eventChannel.setStreamHandler(instance)
  }

  func onListen(withArguments arguments: Any?, eventSink events: @escaping FlutterEventSink) -> FlutterError? {
    self.eventSink = events
    return nil
  }

  func onCancel(withArguments arguments: Any?) -> FlutterError? {
    self.eventSink = nil
    return nil
  }

  func handle(_ call: FlutterMethodCall, result: @escaping FlutterResult) {
    let args = call.arguments as? [String: Any]
    switch call.method {
    case "requestPermissions":
      AVAudioSession.sharedInstance().requestRecordPermission { granted in
        DispatchQueue.main.async {
          result(["granted": granted])
        }
      }
    case "start":
      let vadEnabled = (args?["vadEnabled"] as? Bool) ?? true
      let muted = (args?["muted"] as? Bool) ?? false
      do {
        let route = try engine.start(enableVad: vadEnabled, startMuted: muted)
        result(["ok": true, "route": route])
      } catch {
        result(FlutterError(
          code: "VOICE_START_ERR",
          message: error.localizedDescription,
          details: nil
        ))
      }
    case "stop":
      engine.stop()
      result(["ok": true])
    case "setMuted":
      engine.setMuted((args?["muted"] as? Bool) ?? false)
      result(nil)
    case "setVadEnabled":
      engine.setVadEnabled((args?["enabled"] as? Bool) ?? true)
      result(nil)
    case "playPcm24k":
      if let typed = args?["bytes"] as? FlutterStandardTypedData {
        engine.playPcm24k(typed.data)
      }
      result(nil)
    case "interrupt":
      engine.interrupt()
      result(nil)
    default:
      result(FlutterMethodNotImplemented)
    }
  }
}
