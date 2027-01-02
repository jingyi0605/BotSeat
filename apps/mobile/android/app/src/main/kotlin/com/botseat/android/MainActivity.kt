package com.botseat.android

import android.app.ActivityManager
import android.content.Intent
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.OpenableColumns
import androidx.core.content.pm.ShortcutInfoCompat
import androidx.core.content.pm.ShortcutManagerCompat
import androidx.core.graphics.drawable.IconCompat
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.Future

class MainActivity : FlutterActivity() {
    private var composerMediaBridge: ComposerMediaBridge? = null
    private var nativeCalendarBridge: NativeCalendarBridge? = null
    private val ioExecutor = Executors.newSingleThreadExecutor()
    private val mainHandler = Handler(Looper.getMainLooper())

    @Volatile
    private var pendingSharePayload: Map<String, Any?>? = null

    @Volatile
    private var pendingShareTask: Future<Map<String, Any?>?>? = null

    @Volatile
    private var pendingDeepLink: String? = null

    @Volatile
    private var pushAndShareChannel: MethodChannel? = null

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
                    val channel = pushAndShareChannel
                    if (channel != null) {
                        // Warm start: deliver directly and clear pendingDeepLink so
                        // resumed lifecycle does not push a duplicate route.
                        pendingDeepLink = null
                        mainHandler.post { channel.invokeMethod("onDeepLink", data) }
                    } else {
                        pendingDeepLink = data
                    }
                }
            }
            Intent.ACTION_SEND -> {
                val text = intent.getStringExtra(Intent.EXTRA_TEXT) ?: ""
                val streamUri = getParcelableUriExtra(intent, Intent.EXTRA_STREAM)
                val uris = if (streamUri != null) listOf(streamUri) else emptyList()
                stageIncomingShareOffMainThread(text, uris)
            }
            Intent.ACTION_SEND_MULTIPLE -> {
                val text = intent.getStringExtra(Intent.EXTRA_TEXT) ?: ""
                val uris = getParcelableUriListExtra(intent, Intent.EXTRA_STREAM)
                stageIncomingShareOffMainThread(text, uris)
            }
        }
    }

    private fun stageIncomingShareOffMainThread(text: String, uris: List<Uri>) {
        if (text.isBlank() && uris.isEmpty()) return
        pendingShareTask = ioExecutor.submit<Map<String, Any?>?> {
            val files = uris.mapNotNull { copySharedContentUriToCache(it) }
            if (text.isBlank() && files.isEmpty()) {
                null
            } else {
                val payload = mapOf(
                    "text" to text,
                    "url" to extractFirstUrl(text),
                    "files" to files,
                )
                pendingSharePayload = payload
                val channel = pushAndShareChannel
                if (channel != null) {
                    // Warm share: deliver directly without leaving pendingDeepLink set.
                    pendingDeepLink = null
                    mainHandler.post {
                        channel.invokeMethod("onDeepLink", "botseat://app/v1/share")
                    }
                } else {
                    pendingDeepLink = "botseat://app/v1/share"
                }
                payload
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

    /**
     * Hardened share URI staging:
     * - Strictly requires `content://` scheme (rejects `file://` to prevent internal-file exfiltration).
     * - Rejects URIs targeting BotSeat's own FileProvider authority or internal app paths.
     * - Enforces a 100 MiB per-file streaming cap off the main thread.
     */
    private fun copySharedContentUriToCache(uri: Uri): Map<String, Any?>? {
        if (!"content".equals(uri.scheme, ignoreCase = true)) {
            return null
        }
        val pkg = applicationContext.packageName
        val authority = uri.authority.orEmpty()
        val host = uri.host.orEmpty()
        if (
            authority.equals(pkg, ignoreCase = true) ||
            authority.startsWith("$pkg.", ignoreCase = true) ||
            host.equals(pkg, ignoreCase = true) ||
            host.startsWith("$pkg.", ignoreCase = true)
        ) {
            return null
        }
        val decodedUri = Uri.decode(uri.toString()).orEmpty()
        val decodedPath = Uri.decode(uri.path.orEmpty()).orEmpty()
        val hasInternalPath = listOf(decodedUri, decodedPath).any { candidate ->
            candidate.contains("/data/data/$pkg", ignoreCase = true) ||
                (candidate.contains("/data/user/", ignoreCase = true) && candidate.contains(pkg, ignoreCase = true))
        }
        if (hasInternalPath) {
            return null
        }

        return runCatching {
            val shareDir = File(applicationContext.cacheDir, "pending_share").apply { mkdirs() }
            var displayName = "shared_file_${System.currentTimeMillis()}"
            var reportedSize: Long = -1L
            contentResolver.query(
                uri,
                arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE),
                null,
                null,
                null,
            )?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val nameIdx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (nameIdx >= 0) {
                        cursor.getString(nameIdx)?.takeIf { it.isNotBlank() }?.let { displayName = it }
                    }
                    val sizeIdx = cursor.getColumnIndex(OpenableColumns.SIZE)
                    if (sizeIdx >= 0 && !cursor.isNull(sizeIdx)) {
                        reportedSize = cursor.getLong(sizeIdx)
                    }
                }
            }
            if (reportedSize > MAX_SHARED_FILE_BYTES) {
                return null
            }

            val safeName = displayName.replace(Regex("[^A-Za-z0-9._-]"), "_").take(120)
            val dest = File(shareDir, "${System.currentTimeMillis()}_$safeName")
            var totalBytes = 0L
            var exceeded = false
            try {
                contentResolver.openInputStream(uri)?.use { input ->
                    dest.outputStream().use { output ->
                        val buffer = ByteArray(64 * 1024)
                        while (true) {
                            val read = input.read(buffer)
                            if (read <= 0) break
                            totalBytes += read
                            if (totalBytes > MAX_SHARED_FILE_BYTES) {
                                exceeded = true
                                break
                            }
                            output.write(buffer, 0, read)
                        }
                    }
                } ?: run {
                    dest.delete()
                    return null
                }
            } catch (t: Throwable) {
                // Always clean up partial destination files on IOException or cancellation.
                dest.delete()
                throw t
            }

            if (exceeded) {
                dest.delete()
                return null
            }

            val mime = contentResolver.getType(uri) ?: "application/octet-stream"
            mapOf(
                "path" to dest.absolutePath,
                "name" to displayName,
                "mimeType" to mime,
                "byteSize" to totalBytes,
            )
        }.getOrNull()
    }

    private fun clearPendingShareCache() {
        pendingSharePayload = null
        pendingShareTask = null
        ioExecutor.execute {
            runCatching {
                val shareDir = File(applicationContext.cacheDir, "pending_share")
                if (shareDir.exists()) shareDir.deleteRecursively()
            }
        }
    }

    private fun openExternalAuthUrl(rawUrl: String): Boolean {
        val parsed = runCatching { Uri.parse(rawUrl.trim()) }.getOrNull() ?: return false
        if (!parsed.userInfo.isNullOrEmpty()) return false
        val scheme = parsed.scheme?.lowercase() ?: return false
        val host = parsed.host?.lowercase().orEmpty()
        val allowed = scheme == "https" ||
            (scheme == "http" && (host == "localhost" || host == "127.0.0.1" || host == "::1"))
        if (!allowed) return false
        return runCatching {
            val browserIntent = Intent(Intent.ACTION_VIEW, parsed).apply {
                addCategory(Intent.CATEGORY_BROWSABLE)
            }
            startActivity(browserIntent)
            true
        }.getOrDefault(false)
    }

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        val keystoreBridge = KeystoreBridge(applicationContext)
        val migrationBridge = LegacyStoreMigrationBridge(applicationContext)
        val mediaBridge = ComposerMediaBridge(this)
        composerMediaBridge = mediaBridge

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

        val pushChannel = MethodChannel(
            flutterEngine.dartExecutor.binaryMessenger,
            PUSH_AND_SHARE_CHANNEL,
        )
        pushAndShareChannel = pushChannel
        pushChannel.setMethodCallHandler { call, result ->
            when (call.method) {
                "getPushToken" -> {
                    result.success(PushTokenStore.getFcmToken(applicationContext))
                }
                "requestPushPermission" -> {
                    result.success(PushTokenStore.getFcmToken(applicationContext) != null)
                }
                "getPendingSharePayload" -> {
                    val task = pendingShareTask
                    if (task != null && !task.isDone) {
                        ioExecutor.execute {
                            val payload = runCatching { task.get() }.getOrNull() ?: pendingSharePayload
                            mainHandler.post { result.success(payload) }
                        }
                    } else {
                        result.success(pendingSharePayload)
                    }
                }
                "clearPendingSharePayload" -> {
                    clearPendingShareCache()
                    result.success(true)
                }
                "consumePendingDeepLink" -> {
                    val link = pendingDeepLink
                    pendingDeepLink = null
                    result.success(link)
                }
                "openAuthUrl" -> {
                    val url = call.argument<String>("url").orEmpty()
                    result.success(openExternalAuthUrl(url))
                }
                else -> result.notImplemented()
            }
        }

        MethodChannel(
            flutterEngine.dartExecutor.binaryMessenger,
            com.botseat.android.push.PushChannelBridge.CHANNEL,
        ).setMethodCallHandler(com.botseat.android.push.PushChannelBridge(this))

        MethodChannel(
            flutterEngine.dartExecutor.binaryMessenger,
            VideoThumbnailBridge.CHANNEL,
        ).setMethodCallHandler(VideoThumbnailBridge(applicationContext))

        MethodChannel(
            flutterEngine.dartExecutor.binaryMessenger,
            ComposerMediaBridge.CHANNEL,
        ).setMethodCallHandler(mediaBridge)

        val nativeCalendarChannel = MethodChannel(
            flutterEngine.dartExecutor.binaryMessenger,
            NativeCalendarBridge.CHANNEL,
        )
        val calendarBridge = NativeCalendarBridge(this, nativeCalendarChannel)
        nativeCalendarBridge = calendarBridge
        nativeCalendarChannel.setMethodCallHandler(calendarBridge)

        val appUpdateChannel = MethodChannel(
            flutterEngine.dartExecutor.binaryMessenger,
            AppUpdateBridge.CHANNEL,
        )
        appUpdateChannel.setMethodCallHandler(AppUpdateBridge(this, appUpdateChannel))

        MethodChannel(
            flutterEngine.dartExecutor.binaryMessenger,
            BRANDING_ICON_CHANNEL,
        ).setMethodCallHandler { call, result ->
            when (call.method) {
                "updateTaskAppearance" -> {
                    val label = call.argument<String>("label").orEmpty().ifBlank { "BotSeat" }
                    val iconBytes = call.argument<ByteArray>("iconBytes")
                    runCatching {
                        val bmp = iconBytes?.let { BitmapFactory.decodeByteArray(it, 0, it.size) }
                        @Suppress("DEPRECATION")
                        setTaskDescription(ActivityManager.TaskDescription(label, bmp))
                        true
                    }.onSuccess { result.success(it) }
                        .onFailure { result.success(false) }
                }
                "resetTaskAppearance" -> {
                    runCatching {
                        @Suppress("DEPRECATION")
                        setTaskDescription(ActivityManager.TaskDescription(null, null))
                        true
                    }.onSuccess { result.success(it) }
                        .onFailure { result.success(false) }
                }
                "pinEnterpriseShortcut" -> {
                    val shortcutId = call.argument<String>("shortcutId").orEmpty().ifBlank { "enterprise_space" }
                    val shortLabel = call.argument<String>("shortLabel").orEmpty().ifBlank { "BotSeat" }
                    val longLabel = call.argument<String>("longLabel").orEmpty().ifBlank { shortLabel }
                    val deepLinkUrl = call.argument<String>("deepLinkUrl").orEmpty().trim()
                    val iconBytes = call.argument<ByteArray>("iconBytes")
                    if (!deepLinkUrl.startsWith("botseat://", ignoreCase = true)) {
                        result.success(false)
                    } else if (!ShortcutManagerCompat.isRequestPinShortcutSupported(applicationContext)) {
                        result.success(false)
                    } else {
                        ioExecutor.execute {
                            val bmp = iconBytes?.let {
                                runCatching { BitmapFactory.decodeByteArray(it, 0, it.size) }.getOrNull()
                            }
                            mainHandler.post {
                                val ok = runCatching {
                                    val launchIntent = Intent(Intent.ACTION_VIEW, Uri.parse(deepLinkUrl)).apply {
                                        setPackage(applicationContext.packageName)
                                        addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
                                    }
                                    val builder = ShortcutInfoCompat.Builder(applicationContext, shortcutId)
                                        .setShortLabel(shortLabel)
                                        .setLongLabel(longLabel)
                                        .setIntent(launchIntent)
                                    if (bmp != null) {
                                        builder.setIcon(IconCompat.createWithBitmap(bmp))
                                    }
                                    ShortcutManagerCompat.requestPinShortcut(applicationContext, builder.build(), null)
                                }.getOrDefault(false)
                                result.success(ok)
                            }
                        }
                    }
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

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (composerMediaBridge?.onActivityResult(requestCode, resultCode, data) == true) {
            return
        }
        @Suppress("DEPRECATION")
        super.onActivityResult(requestCode, resultCode, data)
    }

    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<out String>,
        grantResults: IntArray,
    ) {
        if (composerMediaBridge?.onRequestPermissionsResult(requestCode, permissions, grantResults) == true) {
            return
        }
        if (nativeCalendarBridge?.onRequestPermissionsResult(requestCode, permissions, grantResults) == true) {
            return
        }
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
    }

    override fun onDestroy() {
        composerMediaBridge?.dispose()
        composerMediaBridge = null
        nativeCalendarBridge?.dispose()
        nativeCalendarBridge = null
        ioExecutor.shutdown()
        super.onDestroy()
    }

    companion object {
        const val PLATFORM_SECURITY_CHANNEL = "com.botseat.mobile/platform_security"
        const val PUSH_AND_SHARE_CHANNEL = "com.botseat.mobile/push_and_share"
        const val BRANDING_ICON_CHANNEL = "com.botseat.mobile/branding_icon"
        const val PUSH_PREFS = PushTokenStore.PREFS_NAME
        private const val MAX_SHARED_FILE_BYTES = 100L * 1024L * 1024L
    }
}
