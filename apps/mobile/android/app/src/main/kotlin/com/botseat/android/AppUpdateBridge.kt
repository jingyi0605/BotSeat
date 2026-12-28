package com.botseat.android

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import androidx.core.content.FileProvider
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import java.util.concurrent.Executors

/**
 * Native Android APK updater bridge (`com.botseat.mobile/app_update`):
 * - Streams APK downloads into app cache with live progress callbacks
 * - Verifies SHA-256 digest before exposing the APK path for install
 * - Checks `canRequestPackageInstalls()` and opens system install-permission settings when needed
 * - Launches Android's system package installer via FileProvider URI
 */
class AppUpdateBridge(
    private val activity: Activity,
    private val channel: MethodChannel,
) : MethodChannel.MethodCallHandler {

    companion object {
        const val CHANNEL = "com.botseat.mobile/app_update"
        private const val CONNECT_TIMEOUT_MS = 20_000
        private const val READ_TIMEOUT_MS = 60_000
    }

    private val executor = Executors.newSingleThreadExecutor()
    private val mainHandler = Handler(Looper.getMainLooper())

    override fun onMethodCall(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "getAppVersion" -> {
                runCatching {
                    val info = activity.packageManager.getPackageInfo(activity.packageName, 0)
                    val code = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                        info.longVersionCode
                    } else {
                        @Suppress("DEPRECATION")
                        info.versionCode.toLong()
                    }
                    mapOf("versionName" to (info.versionName ?: ""), "versionCode" to code)
                }.onSuccess { result.success(it) }
                    .onFailure { result.error("version_unavailable", it.message, null) }
            }
            "canInstallApk" -> {
                val allowed = Build.VERSION.SDK_INT < Build.VERSION_CODES.O ||
                    activity.packageManager.canRequestPackageInstalls()
                result.success(allowed)
            }
            "openInstallPermissionSettings" -> {
                runCatching {
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                        val intent = Intent(
                            Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                            Uri.parse("package:${activity.packageName}"),
                        ).apply {
                            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                        }
                        activity.startActivity(intent)
                    }
                    true
                }.onSuccess { result.success(it) }
                    .onFailure { result.error("permission_intent_failed", it.message, null) }
            }
            "downloadAndVerifyApk" -> {
                val url = call.argument<String>("url").orEmpty().trim()
                val version = call.argument<String>("version").orEmpty().trim()
                val fileName = call.argument<String>("fileName").orEmpty().trim()
                val expectedSha256 = call.argument<String>("expectedSha256")?.trim()?.lowercase()
                if (url.isEmpty() || version.isEmpty() || fileName.isEmpty()) {
                    result.error("invalid_args", "url, version, and fileName are required", null)
                    return
                }
                executor.execute {
                    runCatching {
                        downloadAndVerify(url, version, fileName, expectedSha256)
                    }.onSuccess { path ->
                        mainHandler.post { result.success(path) }
                    }.onFailure { err ->
                        mainHandler.post { result.error("download_failed", err.message, null) }
                    }
                }
            }
            "installApk" -> {
                val path = call.argument<String>("path").orEmpty().trim()
                if (path.isEmpty()) {
                    result.error("invalid_args", "path is required", null)
                    return
                }
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
                    !activity.packageManager.canRequestPackageInstalls()
                ) {
                    result.error("install_permission_required", "Install unknown apps permission required", null)
                    return
                }
                runCatching {
                    val apkFile = File(path)
                    require(apkFile.isFile) { "APK file does not exist: $path" }
                    val uri = FileProvider.getUriForFile(
                        activity,
                        "${activity.packageName}.update_fileprovider",
                        apkFile,
                    )
                    val intent = Intent(Intent.ACTION_VIEW).apply {
                        setDataAndType(uri, "application/vnd.android.package-archive")
                        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                        addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    }
                    activity.startActivity(intent)
                    true
                }.onSuccess { result.success(it) }
                    .onFailure { result.error("install_failed", it.message, null) }
            }
            else -> result.notImplemented()
        }
    }

    private fun downloadAndVerify(
        urlStr: String,
        version: String,
        fileName: String,
        expectedSha256: String?,
    ): String {
        val safeVersion = version.replace(Regex("[^A-Za-z0-9._-]"), "_")
        val safeName = fileName.replace(Regex("[^A-Za-z0-9._-]"), "_")
        val dir = File(activity.cacheDir, "botseat-updates/$safeVersion")
        if (!dir.exists()) dir.mkdirs()
        val partFile = File(dir, "$safeName.part")
        val finalFile = File(dir, safeName)

        var conn: HttpURLConnection? = null
        try {
            val url = URL(urlStr)
            conn = (url.openConnection() as HttpURLConnection).apply {
                instanceFollowRedirects = true
                connectTimeout = CONNECT_TIMEOUT_MS
                readTimeout = READ_TIMEOUT_MS
                setRequestProperty("User-Agent", "BotSeat-Android/$version")
            }
            val status = conn.responseCode
            if (status !in 200..299) {
                throw IllegalStateException("APK download failed with HTTP $status")
            }
            val totalBytes = conn.contentLengthLong.takeIf { it > 0L }
            val digest = MessageDigest.getInstance("SHA-256")
            var downloaded = 0L
            var lastReportedPct = -1

            conn.inputStream.use { input ->
                partFile.outputStream().use { output ->
                    val buf = ByteArray(64 * 1024)
                    while (true) {
                        val read = input.read(buf)
                        if (read <= 0) break
                        output.write(buf, 0, read)
                        digest.update(buf, 0, read)
                        downloaded += read
                        val pct = totalBytes?.let { ((downloaded * 100L) / it).toInt().coerceIn(0, 100) }
                        if (pct == null || pct != lastReportedPct) {
                            if (pct != null) lastReportedPct = pct
                            val progressMap = mapOf(
                                "version" to version,
                                "percent" to pct,
                                "downloadedBytes" to downloaded,
                                "totalBytes" to totalBytes,
                            )
                            mainHandler.post {
                                channel.invokeMethod("onDownloadProgress", progressMap)
                            }
                        }
                    }
                    output.flush()
                }
            }

            if (!expectedSha256.isNullOrBlank()) {
                val actual = digest.digest().joinToString("") { "%02x".format(it) }
                if (actual != expectedSha256) {
                    partFile.delete()
                    throw IllegalStateException("SHA-256 mismatch: expected $expectedSha256, got $actual")
                }
            }

            if (finalFile.exists()) finalFile.delete()
            if (!partFile.renameTo(finalFile)) {
                partFile.copyTo(finalFile, overwrite = true)
                partFile.delete()
            }
            return finalFile.absolutePath
        } catch (t: Throwable) {
            partFile.delete()
            throw t
        } finally {
            conn?.disconnect()
        }
    }
}
