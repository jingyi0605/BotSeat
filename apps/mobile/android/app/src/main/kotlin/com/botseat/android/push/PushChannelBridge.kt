package com.botseat.android.push

import android.Manifest
import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.PowerManager
import android.provider.Settings
import android.util.Base64
import androidx.core.app.ActivityCompat
import com.botseat.android.PushTokenStore
import com.google.android.gms.common.ConnectionResult
import com.google.android.gms.common.GoogleApiAvailability
import com.google.firebase.FirebaseApp
import com.google.firebase.messaging.FirebaseMessaging
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import org.unifiedpush.android.connector.UnifiedPush

/**
 * Flutter bridge `com.botseat.mobile/push_channel` for Android push channel management
 * (`design.md` §3.3.8–§3.3.9). All secrets stay in Keystore-wrapped storage.
 */
class PushChannelBridge(private val activity: Activity) : MethodChannel.MethodCallHandler {
    private val ctx: Context = activity.applicationContext
    private val config = PushConfigStore(ctx)

    override fun onMethodCall(call: MethodCall, result: MethodChannel.Result) {
        try {
            when (call.method) {
                "capabilities" -> result.success(capabilities())
                "getFcmToken" -> fetchFcmToken(result)
                "getPayloadKey" -> {
                    val scope = call.argument<String>("scope").orEmpty()
                    val (version, key) = PushKeyStore(ctx).getOrCreateCurrent(scope)
                    result.success(
                        mapOf("version" to version, "key" to Base64.encodeToString(key, Base64.NO_WRAP)),
                    )
                }
                "configureCredentials" -> {
                    config.serverUrl = call.argument<String>("serverUrl")
                    config.sessionToken = call.argument<String>("token")
                    config.extraHeadersJson = call.argument<Map<String, String>>("headers")
                        ?.let { org.json.JSONObject(it as Map<*, *>).toString() }
                    config.installationId = call.argument<String>("installationId")
                    config.scope = call.argument<String>("scope")
                    result.success(true)
                }
                "clearCredentials" -> {
                    MessageSyncForegroundService.stop(ctx)
                    config.clearCredentials()
                    result.success(true)
                }
                "selectChannel" -> {
                    val channel = call.argument<String>("channel")
                    config.channel = channel
                    config.channelManual = call.argument<Boolean>("manual") ?: false
                    if (channel == PushConfigStore.CHANNEL_KEEP_CONNECTION) {
                        if (config.sessionToken != null) MessageSyncForegroundService.start(ctx)
                    } else {
                        MessageSyncForegroundService.stop(ctx)
                    }
                    if (channel != PushConfigStore.CHANNEL_UNIFIED_PUSH) {
                        config.unifiedPushEndpoint = null
                        runCatching { UnifiedPush.unregister(ctx) }
                    }
                    result.success(true)
                }
                "registerUnifiedPush" -> {
                    val distributor = call.argument<String>("distributor")
                    val distributors = UnifiedPush.getDistributors(ctx)
                    val chosen = distributor ?: distributors.firstOrNull()
                    if (chosen == null) {
                        result.success(false)
                    } else {
                        UnifiedPush.saveDistributor(ctx, chosen)
                        UnifiedPush.register(ctx)
                        result.success(true)
                    }
                }
                "getUnifiedPushEndpoint" -> result.success(config.unifiedPushEndpoint)
                "requestNotificationPermission" -> {
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                        ActivityCompat.requestPermissions(
                            activity, arrayOf(Manifest.permission.POST_NOTIFICATIONS), REQ_NOTIFICATIONS,
                        )
                    }
                    result.success(NotificationPresenter.canNotify(ctx))
                }
                "requestBatteryExemption" -> result.success(requestBatteryExemption())
                "openAutoStartSettings" -> result.success(openAutoStartSettings())
                "openDistributorGuide" -> result.success(
                    open(Intent(Intent.ACTION_VIEW, Uri.parse("https://unifiedpush.org/users/distributors/"))),
                )
                else -> result.notImplemented()
            }
        } catch (e: Exception) {
            result.error("push_channel_error", e.message, null)
        }
    }

    private fun googlePlayServicesAvailable(): Boolean = runCatching {
        GoogleApiAvailability.getInstance().isGooglePlayServicesAvailable(ctx) == ConnectionResult.SUCCESS
    }.getOrDefault(false)

    /** FCM needs both Play services and a bundled `google-services.json` (FirebaseApp configured). */
    private fun fcmUsable(): Boolean =
        runCatching { FirebaseApp.getApps(ctx).isNotEmpty() }.getOrDefault(false) && googlePlayServicesAvailable()

    private fun capabilities(): Map<String, Any?> {
        val pm = ctx.getSystemService(PowerManager::class.java)
        return mapOf(
            "fcmAvailable" to fcmUsable(),
            "unifiedPushDistributors" to runCatching { UnifiedPush.getDistributors(ctx) }.getOrDefault(emptyList()),
            "notificationsAllowed" to NotificationPresenter.canNotify(ctx),
            "batteryExempt" to pm.isIgnoringBatteryOptimizations(ctx.packageName),
            "channel" to config.channel,
            "channelManual" to config.channelManual,
            "unifiedPushEndpoint" to config.unifiedPushEndpoint,
            "keepConnectionEnabled" to config.keepConnectionEnabled,
        )
    }

    private fun fetchFcmToken(result: MethodChannel.Result) {
        if (!fcmUsable()) {
            result.success(null)
            return
        }
        FirebaseMessaging.getInstance().token.addOnCompleteListener { task ->
            val token = if (task.isSuccessful) task.result else null
            if (!token.isNullOrBlank()) PushTokenStore.saveFcmToken(ctx, token)
            result.success(token)
        }
    }

    private fun requestBatteryExemption(): Boolean {
        val pm = ctx.getSystemService(PowerManager::class.java)
        if (pm.isIgnoringBatteryOptimizations(ctx.packageName)) return true
        return open(
            Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:${ctx.packageName}")),
        ) || open(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS))
    }

    /** Best-effort vendor auto-start / protected-app pages; falls back to app details settings. */
    private fun openAutoStartSettings(): Boolean {
        for ((pkg, cls) in AUTOSTART_COMPONENTS) {
            if (open(Intent().setComponent(ComponentName(pkg, cls)))) return true
        }
        return open(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:${ctx.packageName}")))
    }

    private fun open(intent: Intent): Boolean = try {
        activity.startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        true
    } catch (_: ActivityNotFoundException) {
        false
    } catch (_: SecurityException) {
        false
    }

    companion object {
        const val CHANNEL = "com.botseat.mobile/push_channel"
        private const val REQ_NOTIFICATIONS = 4711

        private val AUTOSTART_COMPONENTS = listOf(
            "com.miui.securitycenter" to "com.miui.permcenter.autostart.AutoStartManagementActivity",
            "com.huawei.systemmanager" to "com.huawei.systemmanager.startupmgr.ui.StartupNormalAppListActivity",
            "com.huawei.systemmanager" to "com.huawei.systemmanager.optimize.process.ProtectActivity",
            "com.coloros.safecenter" to "com.coloros.safecenter.permission.startup.StartupAppListActivity",
            "com.oppo.safe" to "com.oppo.safe.permission.startup.StartupAppListActivity",
            "com.vivo.permissionmanager" to "com.vivo.permissionmanager.activity.BgStartUpManagerActivity",
            "com.iqoo.secure" to "com.iqoo.secure.ui.phoneoptimize.AddWhiteListActivity",
            "com.samsung.android.lool" to "com.samsung.android.sm.battery.ui.BatteryActivity",
            "com.transsion.phonemaster" to "com.cyin.himgr.autostart.AutoStartActivity",
        )
    }
}
