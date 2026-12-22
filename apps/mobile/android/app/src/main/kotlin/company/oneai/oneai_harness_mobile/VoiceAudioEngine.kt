package company.oneai.oneai_harness_mobile

import android.annotation.SuppressLint
import android.content.Context
import android.media.AudioAttributes
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioFocusRequest
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.AudioTrack
import android.media.MediaRecorder
import android.media.audiofx.AcousticEchoCanceler
import android.media.audiofx.NoiseSuppressor
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.Process
import android.util.Log
import java.util.ArrayDeque
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.min
import kotlin.math.sqrt

/**
 * Low-latency full-duplex PCM voice engine tailored for Bluetooth headphones & hands-free coding:
 * - Captures 16 kHz mono PCM16 via VOICE_COMMUNICATION with hardware AEC + NS.
 * - Routes audio automatically to BLE Headset -> Bluetooth SCO -> Wired/USB Headset -> Speakerphone,
 *   and switches dynamically when headphones connect/disconnect mid-session.
 * - Plays 24 kHz mono PCM16 with sub-10ms barge-in interrupt().
 * - Built-in zero-cost local silence gate (320ms pre-roll + 1.15s hangover tail) + strict local mute.
 */
class VoiceAudioEngine(
    private val context: Context,
    private val onEvent: (Map<String, Any>) -> Unit
) {
    private val audioManager = context.getSystemService(Context.AUDIO_SERVICE) as AudioManager
    private val mainHandler = Handler(Looper.getMainLooper())

    private val running = AtomicBoolean(false)
    private val muted = AtomicBoolean(false)
    private val vadEnabled = AtomicBoolean(true)
    private val gatedMs = AtomicLong(0)
    private val streamedMs = AtomicLong(0)

    @Volatile private var playbackLevel = 0.0
    @Volatile private var currentRoute = "Speaker"
    @Volatile private var preferredOutputDevice: AudioDeviceInfo? = null

    private val trackLock = Any()
    private var audioRecord: AudioRecord? = null
    private var aec: AcousticEchoCanceler? = null
    private var ns: NoiseSuppressor? = null
    private var audioTrack: AudioTrack? = null
    private var captureThread: Thread? = null
    private var playbackThread: Thread? = null
    private var focusRequest: AudioFocusRequest? = null
    private var deviceCallback: AudioDeviceCallback? = null
    private var commDeviceListener: Any? = null

    private val playbackQueue = LinkedBlockingQueue<ByteArray>(256)

    @SuppressLint("MissingPermission")
    fun start(enableVad: Boolean, startMuted: Boolean): String {
        stop()
        vadEnabled.set(enableVad)
        muted.set(startMuted)
        gatedMs.set(0)
        streamedMs.set(0)
        playbackLevel = 0.0
        preferredOutputDevice = null

        requestAudioFocus()
        audioManager.mode = AudioManager.MODE_IN_COMMUNICATION

        // 1. Setup & start 16 kHz mono PCM16 AudioRecord BEFORE routing so AudioPolicy
        //    recording start does not reset our communication output device.
        val minRecBytes = AudioRecord.getMinBufferSize(
            CAPTURE_RATE,
            AudioFormat.CHANNEL_IN_MONO,
            AudioFormat.ENCODING_PCM_16BIT
        ).coerceAtLeast(FRAME_BYTES * 6)

        val recorder = AudioRecord(
            MediaRecorder.AudioSource.VOICE_COMMUNICATION,
            CAPTURE_RATE,
            AudioFormat.CHANNEL_IN_MONO,
            AudioFormat.ENCODING_PCM_16BIT,
            minRecBytes
        )
        if (recorder.state != AudioRecord.STATE_INITIALIZED) {
            recorder.release()
            cleanupAudioRouting()
            throw IllegalStateException("Microphone AudioRecord failed to initialize.")
        }
        audioRecord = recorder

        try {
            if (AcousticEchoCanceler.isAvailable()) {
                aec = AcousticEchoCanceler.create(recorder.audioSessionId)?.apply { enabled = true }
            }
            if (NoiseSuppressor.isAvailable()) {
                ns = NoiseSuppressor.create(recorder.audioSessionId)?.apply { enabled = true }
            }
        } catch (_: Throwable) {
        }

        recorder.startRecording()

        // 2. Select best audio route (BLE -> BT SCO -> Wired/USB -> Speaker) after capture starts.
        currentRoute = selectBestAudioRoute()
        registerHotplugCallback()

        // 3. Setup 24 kHz mono PCM16 AudioTrack on standard resampled voice path (no FastTrack
        //    PERFORMANCE_MODE_LOW_LATENCY mismatch at 24 kHz) bound to the chosen output device.
        synchronized(trackLock) {
            audioTrack = buildAudioTrack(preferredOutputDevice)
        }

        running.set(true)
        captureThread = Thread({ runCaptureLoop(recorder) }, "oneai-voice-capture").apply { start() }
        playbackThread = Thread({ runPlaybackLoop() }, "oneai-voice-playback").apply { start() }
        return currentRoute
    }

    private fun buildAudioTrack(preferred: AudioDeviceInfo?): AudioTrack {
        val minPlayBytes = AudioTrack.getMinBufferSize(
            PLAYBACK_RATE,
            AudioFormat.CHANNEL_OUT_MONO,
            AudioFormat.ENCODING_PCM_16BIT
        ).coerceAtLeast(9600)

        val playAttrs = AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
            .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
            .build()
        val playFormat = AudioFormat.Builder()
            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
            .setSampleRate(PLAYBACK_RATE)
            .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
            .build()

        val track = AudioTrack.Builder()
            .setAudioAttributes(playAttrs)
            .setAudioFormat(playFormat)
            .setBufferSizeInBytes(minPlayBytes * 2)
            .setTransferMode(AudioTrack.MODE_STREAM)
            .build()

        if (track.state != AudioTrack.STATE_INITIALIZED) {
            track.release()
            throw IllegalStateException("Playback AudioTrack failed to initialize.")
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M && preferred != null) {
            try {
                track.setPreferredDevice(preferred)
            } catch (e: Throwable) {
                Log.w(TAG, "setPreferredDevice failed: ${e.message}")
            }
        }
        try {
            track.setVolume(AudioTrack.getMaxVolume())
        } catch (_: Throwable) {
        }
        track.play()
        return track
    }

    private fun rebuildAudioTrack(): AudioTrack? {
        synchronized(trackLock) {
            if (!running.get()) return null
            try {
                audioTrack?.pause()
                audioTrack?.flush()
                audioTrack?.stop()
                audioTrack?.release()
            } catch (_: Throwable) {
            }
            audioTrack = null
            return try {
                val fresh = buildAudioTrack(preferredOutputDevice)
                audioTrack = fresh
                fresh
            } catch (e: Throwable) {
                Log.w(TAG, "rebuildAudioTrack failed: ${e.message}")
                null
            }
        }
    }

    private fun applyPreferredDeviceToTrack(dev: AudioDeviceInfo?) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.M) return
        synchronized(trackLock) {
            val track = audioTrack ?: return
            try {
                track.setPreferredDevice(dev)
            } catch (e: Throwable) {
                Log.w(TAG, "applyPreferredDeviceToTrack failed: ${e.message}")
            }
        }
    }

    fun setMuted(isMuted: Boolean) {
        muted.set(isMuted)
    }

    fun setVadEnabled(enabled: Boolean) {
        vadEnabled.set(enabled)
    }

    fun playPcm24k(bytes: ByteArray) {
        if (!running.get() || bytes.isEmpty()) return
        if (!playbackQueue.offer(bytes)) {
            playbackQueue.poll()
            playbackQueue.offer(bytes)
        }
    }

    fun interrupt() {
        playbackQueue.clear()
        playbackLevel = 0.0
        synchronized(trackLock) {
            val track = audioTrack ?: return
            try {
                track.pause()
                track.flush()
                track.play()
            } catch (_: Throwable) {
            }
        }
    }

    fun stop() {
        running.set(false)
        playbackQueue.clear()
        playbackLevel = 0.0
        preferredOutputDevice = null

        try { captureThread?.interrupt() } catch (_: Throwable) {}
        try { playbackThread?.interrupt() } catch (_: Throwable) {}
        captureThread = null
        playbackThread = null

        try { aec?.release() } catch (_: Throwable) {}
        try { ns?.release() } catch (_: Throwable) {}
        aec = null
        ns = null

        try {
            audioRecord?.stop()
            audioRecord?.release()
        } catch (_: Throwable) {}
        audioRecord = null

        synchronized(trackLock) {
            try {
                audioTrack?.pause()
                audioTrack?.flush()
                audioTrack?.stop()
                audioTrack?.release()
            } catch (_: Throwable) {}
            audioTrack = null
        }

        unregisterHotplugCallback()
        cleanupAudioRouting()
    }

    private fun runCaptureLoop(recorder: AudioRecord) {
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
        val pcmBuf = ByteArray(FRAME_BYTES)
        val preRoll = ArrayDeque<ByteArray>(PRE_ROLL_FRAMES + 1)
        var noiseFloor = 0.008
        var gateOpen = false
        var hangoverFrames = 0
        var speechStreak = 0
        var tickCount = 0

        while (running.get()) {
            val read = try {
                recorder.read(pcmBuf, 0, pcmBuf.size)
            } catch (_: Throwable) {
                break
            }
            if (read <= 0) continue

            val frame = pcmBuf.copyOf(read)
            val isMuted = muted.get()
            if (isMuted) {
                if (gateOpen) {
                    gateOpen = false
                    emitAudioEnd()
                }
                hangoverFrames = 0
                speechStreak = 0
                preRoll.clear()
                gatedMs.addAndGet(FRAME_MS.toLong())
                tickCount++
                if (tickCount % 3 == 0) {
                    emitStats(0.0, false)
                }
                continue
            }

            val (rms, zcr) = analyzePcm16(frame)
            val level = min(1.0, rms * 6.5)

            if (!vadEnabled.get()) {
                gateOpen = true
                streamedMs.addAndGet(FRAME_MS.toLong())
                emitAudio(frame)
            } else {
                // Adaptive noise floor when idle; voice band ZCR avoids pure clicks/hum
                val threshold = (noiseFloor * 2.7).coerceIn(0.013, 0.085)
                val looksLikeSpeech = rms >= threshold && zcr in 0.008..0.48
                if (!gateOpen && !looksLikeSpeech) {
                    noiseFloor = noiseFloor * 0.96 + rms * 0.04
                }

                if (looksLikeSpeech) {
                    speechStreak++
                    hangoverFrames = HANGOVER_FRAMES
                    if (!gateOpen && speechStreak >= 2) {
                        gateOpen = true
                        while (preRoll.isNotEmpty()) {
                            val buffered = preRoll.removeFirst()
                            streamedMs.addAndGet(FRAME_MS.toLong())
                            emitAudio(buffered)
                        }
                    }
                } else {
                    speechStreak = 0
                    if (hangoverFrames > 0) {
                        hangoverFrames--
                    } else if (gateOpen) {
                        gateOpen = false
                        emitAudioEnd()
                    }
                }

                if (gateOpen) {
                    streamedMs.addAndGet(FRAME_MS.toLong())
                    emitAudio(frame)
                } else {
                    gatedMs.addAndGet(FRAME_MS.toLong())
                    if (preRoll.size >= PRE_ROLL_FRAMES) {
                        preRoll.removeFirst()
                    }
                    preRoll.addLast(frame)
                }
            }

            tickCount++
            if (tickCount % 3 == 0) {
                emitStats(level, gateOpen)
            }
        }
    }

    private fun runPlaybackLoop() {
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
        while (running.get()) {
            val chunk = try {
                playbackQueue.poll(120, TimeUnit.MILLISECONDS)
            } catch (_: InterruptedException) {
                if (!running.get()) break
                continue
            }
            if (chunk == null) {
                playbackLevel *= 0.6
                if (playbackLevel < 0.01) playbackLevel = 0.0
                continue
            }
            val (rms, _) = analyzePcm16(chunk)
            playbackLevel = min(1.0, rms * 5.0)
            var written = writeChunkToTrack(chunk)
            if (written < 0 && running.get()) {
                Log.w(TAG, "AudioTrack write error ($written), rebuilding playback track")
                if (rebuildAudioTrack() != null) {
                    written = writeChunkToTrack(chunk)
                }
                if (written < 0 && running.get()) {
                    try {
                        Thread.sleep(50)
                    } catch (_: InterruptedException) {
                        if (!running.get()) break
                    }
                }
            }
        }
    }

    private fun writeChunkToTrack(chunk: ByteArray): Int {
        val track = synchronized(trackLock) { audioTrack } ?: rebuildAudioTrack() ?: return AudioTrack.ERROR_INVALID_OPERATION
        return try {
            if (track.playState != AudioTrack.PLAYSTATE_PLAYING) {
                track.play()
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
                track.write(chunk, 0, chunk.size, AudioTrack.WRITE_BLOCKING)
            } else {
                track.write(chunk, 0, chunk.size)
            }
        } catch (e: Throwable) {
            Log.w(TAG, "AudioTrack write threw: ${e.message}")
            AudioTrack.ERROR_DEAD_OBJECT
        }
    }

    private fun analyzePcm16(bytes: ByteArray): Pair<Double, Double> {
        val samples = bytes.size / 2
        if (samples <= 0) return 0.0 to 0.0
        var sumSq = 0.0
        var crossings = 0
        var prev = 0
        var i = 0
        while (i + 1 < bytes.size) {
            val lo = bytes[i].toInt() and 0xFF
            val hi = bytes[i + 1].toInt()
            val sample = (hi shl 8) or lo
            val norm = sample / 32768.0
            sumSq += norm * norm
            if (i > 0 && ((sample >= 0 && prev < 0) || (sample < 0 && prev >= 0))) {
                crossings++
            }
            prev = sample
            i += 2
        }
        return sqrt(sumSq / samples) to (crossings.toDouble() / samples)
    }

    private fun emitAudio(pcm: ByteArray) {
        mainHandler.post {
            onEvent(mapOf("type" to "audio", "pcm" to pcm))
        }
    }

    private fun emitAudioEnd() {
        mainHandler.post {
            onEvent(mapOf("type" to "audio_end"))
        }
    }

    private fun emitStats(micLevel: Double, gateOpen: Boolean) {
        val gMs = gatedMs.get()
        val sMs = streamedMs.get()
        val pLvl = playbackLevel
        val route = currentRoute
        mainHandler.post {
            onEvent(
                mapOf(
                    "type" to "stats",
                    "level" to micLevel,
                    "playbackLevel" to pLvl,
                    "gateOpen" to gateOpen,
                    "gatedMs" to gMs,
                    "streamedMs" to sMs,
                    "route" to route
                )
            )
        }
    }

    private fun routeLabelForType(kind: Int): String {
        return when (kind) {
            AudioDeviceInfo.TYPE_BLE_HEADSET -> "Bluetooth LE"
            AudioDeviceInfo.TYPE_BLUETOOTH_SCO,
            AudioDeviceInfo.TYPE_BLUETOOTH_A2DP -> "Bluetooth"
            AudioDeviceInfo.TYPE_USB_HEADSET,
            AudioDeviceInfo.TYPE_WIRED_HEADSET,
            AudioDeviceInfo.TYPE_WIRED_HEADPHONES -> "Headset"
            else -> "Speaker"
        }
    }

    private fun selectBestAudioRoute(): String {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val devices = audioManager.availableCommunicationDevices
            val priority = listOf(
                AudioDeviceInfo.TYPE_BLE_HEADSET,
                AudioDeviceInfo.TYPE_BLUETOOTH_SCO,
                AudioDeviceInfo.TYPE_USB_HEADSET,
                AudioDeviceInfo.TYPE_WIRED_HEADSET,
                AudioDeviceInfo.TYPE_WIRED_HEADPHONES,
                AudioDeviceInfo.TYPE_BUILTIN_SPEAKER
            )
            for (kind in priority) {
                val dev = devices.firstOrNull { it.type == kind }
                if (dev != null) {
                    val accepted = try {
                        audioManager.setCommunicationDevice(dev)
                    } catch (e: Throwable) {
                        Log.w(TAG, "setCommunicationDevice(${dev.type}) failed: ${e.message}")
                        false
                    }
                    if (accepted) {
                        preferredOutputDevice = dev
                        applyPreferredDeviceToTrack(dev)
                        return routeLabelForType(kind)
                    }
                }
            }
            val active = audioManager.communicationDevice
            preferredOutputDevice = active
            applyPreferredDeviceToTrack(active)
            return if (active != null) routeLabelForType(active.type) else "Speaker"
        } else {
            @Suppress("DEPRECATION")
            val outputs = audioManager.getDevices(AudioManager.GET_DEVICES_OUTPUTS)
            val btDev = outputs.firstOrNull {
                it.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO || it.type == AudioDeviceInfo.TYPE_BLUETOOTH_A2DP
            }
            val wiredDev = outputs.firstOrNull {
                it.type == AudioDeviceInfo.TYPE_WIRED_HEADSET || it.type == AudioDeviceInfo.TYPE_WIRED_HEADPHONES
            }
            val speakerDev = outputs.firstOrNull { it.type == AudioDeviceInfo.TYPE_BUILTIN_SPEAKER }
            @Suppress("DEPRECATION")
            if (btDev != null) {
                audioManager.isSpeakerphoneOn = false
                audioManager.startBluetoothSco()
                audioManager.isBluetoothScoOn = true
                preferredOutputDevice = btDev
                applyPreferredDeviceToTrack(btDev)
                return "Bluetooth"
            } else if (wiredDev != null) {
                audioManager.isSpeakerphoneOn = false
                preferredOutputDevice = wiredDev
                applyPreferredDeviceToTrack(wiredDev)
                return "Headset"
            } else {
                audioManager.isSpeakerphoneOn = true
                preferredOutputDevice = speakerDev
                applyPreferredDeviceToTrack(speakerDev)
                return "Speaker"
            }
        }
    }

    private fun registerHotplugCallback() {
        val cb = object : AudioDeviceCallback() {
            override fun onAudioDevicesAdded(addedDevices: Array<out AudioDeviceInfo>?) {
                if (running.get()) {
                    currentRoute = selectBestAudioRoute()
                }
            }

            override fun onAudioDevicesRemoved(removedDevices: Array<out AudioDeviceInfo>?) {
                if (running.get()) {
                    currentRoute = selectBestAudioRoute()
                }
            }
        }
        deviceCallback = cb
        audioManager.registerAudioDeviceCallback(cb, mainHandler)

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val listener = AudioManager.OnCommunicationDeviceChangedListener { dev ->
                if (running.get() && dev != null) {
                    preferredOutputDevice = dev
                    currentRoute = routeLabelForType(dev.type)
                    applyPreferredDeviceToTrack(dev)
                }
            }
            commDeviceListener = listener
            try {
                audioManager.addOnCommunicationDeviceChangedListener(context.mainExecutor, listener)
            } catch (e: Throwable) {
                Log.w(TAG, "addOnCommunicationDeviceChangedListener failed: ${e.message}")
            }
        }
    }

    private fun unregisterHotplugCallback() {
        deviceCallback?.let {
            try { audioManager.unregisterAudioDeviceCallback(it) } catch (_: Throwable) {}
        }
        deviceCallback = null

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            (commDeviceListener as? AudioManager.OnCommunicationDeviceChangedListener)?.let {
                try { audioManager.removeOnCommunicationDeviceChangedListener(it) } catch (_: Throwable) {}
            }
            commDeviceListener = null
        }
    }

    private fun requestAudioFocus() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val attrs = AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
                .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                .build()
            val req = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT)
                .setAudioAttributes(attrs)
                .build()
            focusRequest = req
            audioManager.requestAudioFocus(req)
        } else {
            @Suppress("DEPRECATION")
            audioManager.requestAudioFocus(
                null,
                AudioManager.STREAM_VOICE_CALL,
                AudioManager.AUDIOFOCUS_GAIN_TRANSIENT
            )
        }
    }

    private fun cleanupAudioRouting() {
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                audioManager.clearCommunicationDevice()
            } else {
                @Suppress("DEPRECATION")
                audioManager.stopBluetoothSco()
                @Suppress("DEPRECATION")
                audioManager.isBluetoothScoOn = false
                @Suppress("DEPRECATION")
                audioManager.isSpeakerphoneOn = false
            }
            audioManager.mode = AudioManager.MODE_NORMAL
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                focusRequest?.let { audioManager.abandonAudioFocusRequest(it) }
                focusRequest = null
            }
        } catch (_: Throwable) {
        }
    }

    companion object {
        private const val TAG = "OneAiVoiceAudio"
        private const val CAPTURE_RATE = 16000
        private const val PLAYBACK_RATE = 24000
        private const val FRAME_MS = 32
        private const val FRAME_SAMPLES = (CAPTURE_RATE * FRAME_MS) / 1000 // 512 samples
        private const val FRAME_BYTES = FRAME_SAMPLES * 2 // 1024 bytes
        private const val PRE_ROLL_FRAMES = 10 // 320ms
        private const val HANGOVER_FRAMES = 22 // ~704ms tail + explicit audioStreamEnd
    }
}
