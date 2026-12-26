package com.botseat.android

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.provider.OpenableColumns
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import kotlin.math.min
import kotlin.math.sqrt

/**
 * Native side of `com.botseat.mobile/composer_media`:
 * - Multi-select system file picker via [Intent.ACTION_OPEN_DOCUMENT]
 * - 16 kHz mono 16-bit PCM WAV microphone recording via [AudioRecord] with live RMS metering
 */
class ComposerMediaBridge(private val activity: Activity) : MethodChannel.MethodCallHandler {
    private val executor = Executors.newCachedThreadPool()
    private val mainHandler = Handler(Looper.getMainLooper())

    private var pendingFileResult: MethodChannel.Result? = null
    private var pendingFileMaxBytes: Long = DEFAULT_MAX_FILE_BYTES
    private var pendingAudioPermResult: MethodChannel.Result? = null

    private val recording = AtomicBoolean(false)
    private val amplitude = AtomicReference(0.0)
    private var audioRecord: AudioRecord? = null
    private var recordThread: Thread? = null
    private var pcmBuffer: ByteArrayOutputStream? = null
    private var recordStartedAtMs: Long = 0L
    private val recordLock = Any()

    override fun onMethodCall(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "pickFiles" -> {
                val allowMultiple = call.argument<Boolean>("allowMultiple") ?: true
                val maxBytes = (call.argument<Number>("maxBytes")?.toLong() ?: DEFAULT_MAX_FILE_BYTES)
                    .coerceIn(1024L, MAX_ALLOWED_FILE_BYTES)
                launchFilePicker(allowMultiple, maxBytes, result)
            }
            "startRecording" -> startRecordingWithPermission(result)
            "getAmplitude" -> result.success(amplitude.get())
            "stopRecording" -> stopRecording(result)
            "cancelRecording" -> {
                cancelRecordingInternal()
                result.success(true)
            }
            else -> result.notImplemented()
        }
    }

    private fun launchFilePicker(
        allowMultiple: Boolean,
        maxBytes: Long,
        result: MethodChannel.Result,
    ) {
        if (pendingFileResult != null) {
            result.error("picker_busy", "File picker is already active", null)
            return
        }
        pendingFileResult = result
        pendingFileMaxBytes = maxBytes
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = "*/*"
            putExtra(Intent.EXTRA_ALLOW_MULTIPLE, allowMultiple)
        }
        try {
            activity.startActivityForResult(intent, REQ_PICK_FILES)
        } catch (e: Exception) {
            pendingFileResult = null
            result.error("picker_launch_failed", e.message ?: "Unable to open file picker", null)
        }
    }

    fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?): Boolean {
        if (requestCode != REQ_PICK_FILES) return false
        val callback = pendingFileResult ?: return true
        pendingFileResult = null
        val maxBytes = pendingFileMaxBytes

        if (resultCode != Activity.RESULT_OK || data == null) {
            callback.success(emptyList<Map<String, Any?>>())
            return true
        }

        val uris = mutableListOf<Uri>()
        val clip = data.clipData
        if (clip != null) {
            for (i in 0 until clip.itemCount) {
                clip.getItemAt(i)?.uri?.let { uris.add(it) }
            }
        } else {
            data.data?.let { uris.add(it) }
        }

        executor.execute {
            runCatching {
                val out = mutableListOf<Map<String, Any?>>()
                for (uri in uris) {
                    out.add(readUriPayload(uri, maxBytes))
                }
                out
            }.onSuccess { files ->
                mainHandler.post { callback.success(files) }
            }.onFailure { err ->
                val code = if (err is FileTooLargeException) "file_too_large" else "file_read_failed"
                mainHandler.post { callback.error(code, err.message ?: "Failed reading selected file", null) }
            }
        }
        return true
    }

    private class FileTooLargeException(message: String) : RuntimeException(message)

    private fun readUriPayload(uri: Uri, maxBytes: Long): Map<String, Any?> {
        val resolver = activity.contentResolver
        var displayName = "file"
        var declaredSize = -1L
        resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)
            ?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val nameIdx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (nameIdx >= 0) {
                        val value = cursor.getString(nameIdx)
                        if (!value.isNullOrBlank()) displayName = value
                    }
                    val sizeIdx = cursor.getColumnIndex(OpenableColumns.SIZE)
                    if (sizeIdx >= 0 && !cursor.isNull(sizeIdx)) {
                        declaredSize = cursor.getLong(sizeIdx)
                    }
                }
            }

        if (declaredSize > maxBytes) {
            throw FileTooLargeException("$displayName exceeds size limit")
        }

        val mimeType = resolver.getType(uri)?.takeIf { it.isNotBlank() } ?: "application/octet-stream"
        val baos = ByteArrayOutputStream()
        resolver.openInputStream(uri)?.use { input ->
            val buf = ByteArray(16 * 1024)
            var total = 0L
            while (true) {
                val n = input.read(buf)
                if (n <= 0) break
                total += n
                if (total > maxBytes) {
                    throw FileTooLargeException("$displayName exceeds size limit")
                }
                baos.write(buf, 0, n)
            }
        } ?: throw RuntimeException("Unable to open selected file: $displayName")

        val bytes = baos.toByteArray()
        return mapOf(
            "name" to displayName,
            "mimeType" to mimeType,
            "byteSize" to bytes.size,
            "bytes" to bytes,
        )
    }

    private fun startRecordingWithPermission(result: MethodChannel.Result) {
        val granted = ContextCompat.checkSelfPermission(
            activity,
            Manifest.permission.RECORD_AUDIO,
        ) == PackageManager.PERMISSION_GRANTED
        if (granted) {
            startRecordingNow(result)
            return
        }
        if (pendingAudioPermResult != null) {
            result.error("permission_busy", "Microphone permission request is already in progress", null)
            return
        }
        pendingAudioPermResult = result
        ActivityCompat.requestPermissions(
            activity,
            arrayOf(Manifest.permission.RECORD_AUDIO),
            REQ_RECORD_AUDIO,
        )
    }

    fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<out String>,
        grantResults: IntArray,
    ): Boolean {
        if (requestCode != REQ_RECORD_AUDIO) return false
        val callback = pendingAudioPermResult ?: return true
        pendingAudioPermResult = null
        val granted = grantResults.isNotEmpty() && grantResults[0] == PackageManager.PERMISSION_GRANTED
        if (!granted) {
            callback.error("permission_denied", "Microphone permission denied", null)
            return true
        }
        startRecordingNow(callback)
        return true
    }

    private fun startRecordingNow(result: MethodChannel.Result) {
        synchronized(recordLock) {
            cancelRecordingLocked()

            val minBuf = AudioRecord.getMinBufferSize(
                SAMPLE_RATE,
                AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT,
            )
            if (minBuf <= 0) {
                result.error("audio_init_failed", "AudioRecord is unavailable on this device", null)
                return
            }
            val bufferSize = maxOf(minBuf * 2, SAMPLE_RATE / 5 * 2)
            val recorder = try {
                AudioRecord(
                    MediaRecorder.AudioSource.MIC,
                    SAMPLE_RATE,
                    AudioFormat.CHANNEL_IN_MONO,
                    AudioFormat.ENCODING_PCM_16BIT,
                    bufferSize,
                )
            } catch (e: SecurityException) {
                result.error("permission_denied", e.message ?: "Microphone permission denied", null)
                return
            } catch (e: Exception) {
                result.error("audio_init_failed", e.message ?: "Failed to initialize microphone", null)
                return
            }

            if (recorder.state != AudioRecord.STATE_INITIALIZED) {
                recorder.release()
                result.error("audio_init_failed", "Failed to initialize AudioRecord", null)
                return
            }

            val output = ByteArrayOutputStream(SAMPLE_RATE * 2 * 4)
            audioRecord = recorder
            pcmBuffer = output
            amplitude.set(0.0)
            recording.set(true)
            recordStartedAtMs = System.currentTimeMillis()

            try {
                recorder.startRecording()
            } catch (e: Exception) {
                recording.set(false)
                recorder.release()
                audioRecord = null
                pcmBuffer = null
                result.error("audio_start_failed", e.message ?: "Failed to start recording", null)
                return
            }

            val reader = Thread({
                val chunk = ShortArray(1024)
                val byteBuf = ByteArray(chunk.size * 2)
                while (recording.get()) {
                    val read = recorder.read(chunk, 0, chunk.size)
                    if (read <= 0) continue
                    var sumSq = 0.0
                    for (i in 0 until read) {
                        val s = chunk[i].toInt()
                        sumSq += (s * s).toDouble()
                        byteBuf[i * 2] = (s and 0xFF).toByte()
                        byteBuf[i * 2 + 1] = ((s ushr 8) and 0xFF).toByte()
                    }
                    val rms = sqrt(sumSq / read) / 32768.0
                    val level = min(1.0, (rms * 5.5))
                    amplitude.set(level)

                    synchronized(output) {
                        if (output.size() + read * 2 <= MAX_PCM_BYTES) {
                            output.write(byteBuf, 0, read * 2)
                        } else {
                            recording.set(false)
                        }
                    }
                }
            }, "botseat-voice-recorder")
            recordThread = reader
            reader.start()
            result.success(true)
        }
    }

    private fun stopRecording(result: MethodChannel.Result) {
        executor.execute {
            val payload = synchronized(recordLock) {
                if (audioRecord == null && pcmBuffer == null) {
                    null
                } else {
                    recording.set(false)
                    val recorder = audioRecord
                    audioRecord = null
                    runCatching { recorder?.stop() }
                    runCatching { recordThread?.join(1500) }
                    recordThread = null
                    runCatching { recorder?.release() }

                    val pcm = pcmBuffer?.let { buf ->
                        synchronized(buf) { buf.toByteArray() }
                    } ?: ByteArray(0)
                    pcmBuffer = null
                    amplitude.set(0.0)
                    val elapsedMs = (System.currentTimeMillis() - recordStartedAtMs).coerceAtLeast(0L)
                    val wav = wrapPcmAsWav(pcm, SAMPLE_RATE, 1)
                    mapOf(
                        "bytes" to wav,
                        "mimeType" to "audio/wav",
                        "durationMs" to elapsedMs.toInt(),
                    )
                }
            }
            mainHandler.post {
                if (payload == null) {
                    result.error("not_recording", "No active recording session", null)
                } else {
                    result.success(payload)
                }
            }
        }
    }

    private fun cancelRecordingInternal() {
        synchronized(recordLock) {
            cancelRecordingLocked()
        }
    }

    private fun cancelRecordingLocked() {
        recording.set(false)
        val recorder = audioRecord
        audioRecord = null
        runCatching { recorder?.stop() }
        runCatching { recordThread?.join(800) }
        recordThread = null
        runCatching { recorder?.release() }
        pcmBuffer = null
        amplitude.set(0.0)
    }

    fun dispose() {
        cancelRecordingInternal()
    }

    private fun wrapPcmAsWav(pcm: ByteArray, sampleRate: Int, channels: Int): ByteArray {
        val dataLen = pcm.size
        val riffLen = 36 + dataLen
        val byteRate = sampleRate * channels * 2
        val blockAlign = channels * 2
        val out = ByteArray(44 + dataLen)
        val bb = ByteBuffer.wrap(out).order(ByteOrder.LITTLE_ENDIAN)
        bb.put("RIFF".toByteArray(Charsets.US_ASCII))
        bb.putInt(riffLen)
        bb.put("WAVE".toByteArray(Charsets.US_ASCII))
        bb.put("fmt ".toByteArray(Charsets.US_ASCII))
        bb.putInt(16)
        bb.putShort(1) // PCM
        bb.putShort(channels.toShort())
        bb.putInt(sampleRate)
        bb.putInt(byteRate)
        bb.putShort(blockAlign.toShort())
        bb.putShort(16) // bits per sample
        bb.put("data".toByteArray(Charsets.US_ASCII))
        bb.putInt(dataLen)
        bb.put(pcm)
        return out
    }

    companion object {
        const val CHANNEL = "com.botseat.mobile/composer_media"
        private const val REQ_PICK_FILES = 41021
        private const val REQ_RECORD_AUDIO = 41022
        private const val SAMPLE_RATE = 16_000
        // 5 minutes of 16 kHz mono 16-bit PCM = 9.6 MB (< 10 MiB FFI upload cap).
        private const val MAX_PCM_BYTES = 16_000 * 2 * 300
        private const val DEFAULT_MAX_FILE_BYTES = 25L * 1024L * 1024L
        private const val MAX_ALLOWED_FILE_BYTES = 50L * 1024L * 1024L
    }
}
