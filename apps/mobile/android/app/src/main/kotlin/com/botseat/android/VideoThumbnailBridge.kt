package com.botseat.android

import android.content.Context
import android.graphics.Bitmap
import android.media.MediaMetadataRetriever
import android.os.Build
import android.os.Handler
import android.os.Looper
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import java.io.ByteArrayOutputStream
import java.io.File
import java.util.UUID
import java.util.concurrent.Executors

/**
 * Extracts a scaled JPEG thumbnail frame from in-memory video bytes using the
 * built-in Android [MediaMetadataRetriever] (zero third-party dependencies).
 */
class VideoThumbnailBridge(private val context: Context) : MethodChannel.MethodCallHandler {
    private val executor = Executors.newCachedThreadPool()
    private val mainHandler = Handler(Looper.getMainLooper())

    override fun onMethodCall(call: MethodCall, result: MethodChannel.Result) {
        if (call.method != "extractVideoFrame") {
            result.notImplemented()
            return
        }
        val bytes = call.argument<ByteArray>("bytes")
        val maxDim = (call.argument<Int>("maxDim") ?: 480).coerceIn(64, 1024)
        val rawExt = (call.argument<String>("ext") ?: "mp4").lowercase().replace(Regex("[^a-z0-9]"), "")
        val ext = if (rawExt.isEmpty()) "mp4" else rawExt

        if (bytes == null || bytes.isEmpty()) {
            result.success(null)
            return
        }

        executor.execute {
            val out = runCatching { extractJpeg(bytes, maxDim, ext) }.getOrNull()
            mainHandler.post { result.success(out) }
        }
    }

    private fun extractJpeg(bytes: ByteArray, maxDim: Int, ext: String): ByteArray? {
        val tempFile = File(context.cacheDir, "vthumb_${UUID.randomUUID()}.$ext")
        val retriever = MediaMetadataRetriever()
        try {
            tempFile.writeBytes(bytes)
            retriever.setDataSource(tempFile.absolutePath)
            val bitmap: Bitmap = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O_MR1) {
                retriever.getScaledFrameAtTime(
                    0L,
                    MediaMetadataRetriever.OPTION_CLOSEST_SYNC,
                    maxDim,
                    maxDim,
                ) ?: retriever.getFrameAtTime(0L)
            } else {
                retriever.getFrameAtTime(0L)
            } ?: return null

            val scaled = scaleDownIfNeeded(bitmap, maxDim)
            val stream = ByteArrayOutputStream()
            scaled.compress(Bitmap.CompressFormat.JPEG, 80, stream)
            if (scaled !== bitmap) scaled.recycle()
            bitmap.recycle()
            return stream.toByteArray()
        } finally {
            runCatching { retriever.release() }
            runCatching { tempFile.delete() }
        }
    }

    private fun scaleDownIfNeeded(src: Bitmap, maxDim: Int): Bitmap {
        val w = src.width
        val h = src.height
        if (w <= maxDim && h <= maxDim) return src
        val ratio = maxDim.toFloat() / maxOf(w, h).toFloat()
        val dstW = (w * ratio).toInt().coerceAtLeast(1)
        val dstH = (h * ratio).toInt().coerceAtLeast(1)
        return Bitmap.createScaledBitmap(src, dstW, dstH, true)
    }

    companion object {
        const val CHANNEL = "com.botseat.mobile/media_thumbnail"
    }
}
