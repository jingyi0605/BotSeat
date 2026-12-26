package com.botseat.android

import android.content.Intent
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel

class MainActivity : FlutterActivity() {
    private var composerMediaBridge: ComposerMediaBridge? = null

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

        MethodChannel(
            flutterEngine.dartExecutor.binaryMessenger,
            VideoThumbnailBridge.CHANNEL,
        ).setMethodCallHandler(VideoThumbnailBridge(applicationContext))

        MethodChannel(
            flutterEngine.dartExecutor.binaryMessenger,
            ComposerMediaBridge.CHANNEL,
        ).setMethodCallHandler(mediaBridge)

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
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
    }

    override fun onDestroy() {
        composerMediaBridge?.dispose()
        composerMediaBridge = null
        super.onDestroy()
    }

    companion object {
        private const val PLATFORM_SECURITY_CHANNEL = "com.botseat.mobile/platform_security"
    }
}
