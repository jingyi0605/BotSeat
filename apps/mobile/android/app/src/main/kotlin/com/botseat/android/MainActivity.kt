package com.botseat.android

import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.OpenableColumns
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel
import java.io.File

class MainActivity : FlutterActivity() {
    @Volatile
    private var pendingSharePayload: Map<String, Any?>? = null

    @Volatile
    private var pendingDeepLink: String? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        captureIncomingIntent(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        captureIncomingIntent(intent)
    }

    private fun captureIncomingIntent(intent: Intent?) {
        if (intent == null) return
        when (intent.action) {
            Intent.ACTION_VIEW -> {
                val data = intent.dataString
                if (!data.isNullOrBlank()) {
                    pendingDeepLink = data
                }
            }
            Intent.ACTION_SEND -> {
                val text = intent.getStringExtra(Intent.EXTRA_TEXT) ?: ""
                val streamUri = getParcelableUriExtra(intent, Intent.EXTRA_STREAM)
                val files = if (streamUri != null) listOfNotNull(copySharedUriToCache(streamUri)) else emptyList()
                if (text.isNotBlank() || files.isNotEmpty()) {
                    pendingSharePayload = mapOf(
                        "text" to text,
                        "url" to extractFirstUrl(text),
                        "files" to files,
                    )
                }
            }
            Intent.ACTION_SEND_MULTIPLE -> {
                val text = intent.getStringExtra(Intent.EXTRA_TEXT) ?: ""
                val uris = getParcelableUriListExtra(intent, Intent.EXTRA_STREAM)
                val files = uris.mapNotNull { copySharedUriToCache(it) }
                if (text.isNotBlank() || files.isNotEmpty()) {
                    pendingSharePayload = mapOf(
                        "text" to text,
                        "url" to extractFirstUrl(text),
                        "files" to files,
                    )
                }
            }
        }
    }

    private fun getParcelableUriExtra(intent: Intent, key: String): Uri? {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent.getParcelableExtra(key, Uri::class.java)
        } else {
            @Suppress("DEPRECATION")
            intent.getParcelableExtra(key)
        }
    }

    private fun getParcelableUriListExtra(intent: Intent, key: String): List<Uri> {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent.getParcelableArrayListExtra(key, Uri::class.java) ?: emptyList()
        } else {
            @Suppress("DEPRECATION")
            intent.getParcelableArrayListExtra<Uri>(key) ?: emptyList()
        }
    }

    private fun extractFirstUrl(text: String): String? {
        val regex = Regex("""https?://\S+""")
        return regex.find(text)?.value
    }

    private fun copySharedUriToCache(uri: Uri): Map<String, Any?>? {
        return runCatching {
            val shareDir = File(applicationContext.cacheDir, "pending_share").apply { mkdirs() }
            var displayName = "shared_file_${System.currentTimeMillis()}"
            contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val idx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (idx >= 0) {
                        cursor.getString(idx)?.takeIf { it.isNotBlank() }?.let { displayName = it }
                    }
                }
            }
            val safeName = displayName.replace(Regex("[^A-Za-z0-9._-]"), "_")
            val dest = File(shareDir, "${System.currentTimeMillis()}_$safeName")
            contentResolver.openInputStream(uri)?.use { input ->
                dest.outputStream().use { output -> input.copyTo(output) }
            } ?: return null
            val mime = contentResolver.getType(uri) ?: "application/octet-stream"
            mapOf(
                "path" to dest.absolutePath,
                "name" to displayName,
                "mimeType" to mime,
                "byteSize" to dest.length(),
            )
        }.getOrNull()
    }

    private fun clearPendingShareCache() {
        pendingSharePayload = null
        runCatching {
            val shareDir = File(applicationContext.cacheDir, "pending_share")
            if (shareDir.exists()) shareDir.deleteRecursively()
        }
    }

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        val keystoreBridge = KeystoreBridge(applicationContext)
        val migrationBridge = LegacyStoreMigrationBridge(applicationContext)

        flutterEngine
            .platformViewsController
            .registry
            .registerViewFactory(
                "com.botseat.mobile/html_preview",
                HtmlPreviewPlatformViewFactory(flutterEngine.dartExecutor.binaryMessenger),
            )

        MethodChannel(
            flutterEngine.dartExecutor.binaryMessenger,
            HapticsBridge.CHANNEL,
        ).setMethodCallHandler(HapticsBridge(this))

        MethodChannel(
            flutterEngine.dartExecutor.binaryMessenger,
            PUSH_AND_SHARE_CHANNEL,
        ).setMethodCallHandler { call, result ->
            when (call.method) {
                "getPushToken" -> {
                    val prefs = applicationContext.getSharedPreferences(PUSH_PREFS, MODE_PRIVATE)
                    result.success(prefs.getString("fcm_token", null))
                }
                "getPendingSharePayload" -> result.success(pendingSharePayload)
                "clearPendingSharePayload" -> {
                    clearPendingShareCache()
                    result.success(true)
                }
                "consumePendingDeepLink" -> {
                    val link = pendingDeepLink
                    pendingDeepLink = null
                    result.success(link)
                }
                else -> result.notImplemented()
            }
        }

        MethodChannel(
            flutterEngine.dartExecutor.binaryMessenger,
            PLATFORM_SECURITY_CHANNEL,
        ).setMethodCallHandler { call, result ->
            when (call.method) {
                "getOrCreateMasterKey" -> {
                    runCatching { keystoreBridge.getOrCreateMasterKey() }
                        .onSuccess { result.success(it) }
                        .onFailure { result.error("keystore_error", it.message, null) }
                }
                "getRawHardwareId" -> {
                    runCatching { keystoreBridge.getRawHardwareId() }
                        .onSuccess { result.success(it) }
                        .onFailure { result.error("hardware_id_error", it.message, null) }
                }
                "getAppSupportDir" -> {
                    runCatching {
                        val dir = applicationContext.filesDir
                        if (!dir.exists()) dir.mkdirs()
                        dir.absolutePath
                    }
                        .onSuccess { result.success(it) }
                        .onFailure { result.error("app_dir_error", it.message, null) }
                }
                "exportLegacyAndroidStores" -> {
                    runCatching { migrationBridge.exportLegacyStoresInMemory() }
                        .onSuccess { result.success(it) }
                        .onFailure { result.error("migration_export_error", it.message, null) }
                }
                else -> result.notImplemented()
            }
        }
    }

    companion object {
        private const val PLATFORM_SECURITY_CHANNEL = "com.botseat.mobile/platform_security"
        private const val PUSH_AND_SHARE_CHANNEL = "com.botseat.mobile/push_and_share"
        private const val PUSH_PREFS = "botseat_push_state"
    }
}
