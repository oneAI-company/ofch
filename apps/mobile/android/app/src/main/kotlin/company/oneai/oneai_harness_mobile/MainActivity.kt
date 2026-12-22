package company.oneai.oneai_harness_mobile

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.media.AudioManager
import android.os.Build
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.EventChannel
import io.flutter.plugin.common.MethodChannel

class MainActivity : FlutterActivity() {
    private var voiceEngine: VoiceAudioEngine? = null
    private var eventSink: EventChannel.EventSink? = null
    private var pendingPermResult: MethodChannel.Result? = null

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)

        EventChannel(flutterEngine.dartExecutor.binaryMessenger, EVENT_CHANNEL)
            .setStreamHandler(object : EventChannel.StreamHandler {
                override fun onListen(arguments: Any?, events: EventChannel.EventSink?) {
                    eventSink = events
                }

                override fun onCancel(arguments: Any?) {
                    eventSink = null
                }
            })

        val engine = VoiceAudioEngine(applicationContext) { ev ->
            eventSink?.success(ev)
        }
        voiceEngine = engine

        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, METHOD_CHANNEL)
            .setMethodCallHandler { call, result ->
                when (call.method) {
                    "requestPermissions" -> handlePermissionRequest(result)
                    "start" -> {
                        val vadEnabled = call.argument<Boolean>("vadEnabled") ?: true
                        val muted = call.argument<Boolean>("muted") ?: false
                        try {
                            startVoiceForegroundService()
                            val route = engine.start(vadEnabled, muted)
                            volumeControlStream = AudioManager.STREAM_VOICE_CALL
                            result.success(mapOf("ok" to true, "route" to route))
                        } catch (e: Throwable) {
                            volumeControlStream = AudioManager.USE_DEFAULT_STREAM_TYPE
                            stopVoiceForegroundService()
                            result.error("VOICE_START_ERR", e.message ?: "Failed starting voice audio", null)
                        }
                    }
                    "stop" -> {
                        engine.stop()
                        volumeControlStream = AudioManager.USE_DEFAULT_STREAM_TYPE
                        stopVoiceForegroundService()
                        result.success(mapOf("ok" to true))
                    }
                    "setMuted" -> {
                        val muted = call.argument<Boolean>("muted") ?: false
                        engine.setMuted(muted)
                        result.success(null)
                    }
                    "setVadEnabled" -> {
                        val enabled = call.argument<Boolean>("enabled") ?: true
                        engine.setVadEnabled(enabled)
                        result.success(null)
                    }
                    "playPcm24k" -> {
                        val bytes = call.argument<ByteArray>("bytes")
                        if (bytes != null) {
                            engine.playPcm24k(bytes)
                        }
                        result.success(null)
                    }
                    "interrupt" -> {
                        engine.interrupt()
                        result.success(null)
                    }
                    else -> result.notImplemented()
                }
            }
    }

    private fun handlePermissionRequest(result: MethodChannel.Result) {
        val needed = mutableListOf(Manifest.permission.RECORD_AUDIO)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            needed.add(Manifest.permission.BLUETOOTH_CONNECT)
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            needed.add(Manifest.permission.POST_NOTIFICATIONS)
        }
        val missing = needed.filter {
            ContextCompat.checkSelfPermission(this, it) != PackageManager.PERMISSION_GRANTED
        }
        if (missing.isEmpty()) {
            result.success(mapOf("granted" to true))
            return
        }
        pendingPermResult = result
        ActivityCompat.requestPermissions(this, missing.toTypedArray(), REQ_VOICE_PERMS)
    }

    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<out String>,
        grantResults: IntArray
    ) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode == REQ_VOICE_PERMS) {
            val micGranted = ContextCompat.checkSelfPermission(
                this,
                Manifest.permission.RECORD_AUDIO
            ) == PackageManager.PERMISSION_GRANTED
            pendingPermResult?.success(mapOf("granted" to micGranted))
            pendingPermResult = null
        }
    }

    private fun startVoiceForegroundService() {
        val intent = Intent(this, VoiceForegroundService::class.java).apply {
            action = VoiceForegroundService.ACTION_START
        }
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                startForegroundService(intent)
            } else {
                startService(intent)
            }
        } catch (_: Throwable) {
        }
    }

    private fun stopVoiceForegroundService() {
        val intent = Intent(this, VoiceForegroundService::class.java).apply {
            action = VoiceForegroundService.ACTION_STOP
        }
        try {
            stopService(intent)
        } catch (_: Throwable) {
        }
    }

    override fun onDestroy() {
        volumeControlStream = AudioManager.USE_DEFAULT_STREAM_TYPE
        voiceEngine?.stop()
        stopVoiceForegroundService()
        super.onDestroy()
    }

    companion object {
        private const val METHOD_CHANNEL = "company.oneai.harness/voice_audio"
        private const val EVENT_CHANNEL = "company.oneai.harness/voice_audio_events"
        private const val REQ_VOICE_PERMS = 41102
    }
}
