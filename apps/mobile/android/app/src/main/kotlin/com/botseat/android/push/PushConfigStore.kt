package com.botseat.android.push

import android.content.Context
import androidx.security.crypto.EncryptedSharedPreferences
import androidx.security.crypto.MasterKey

/**
 * Keystore-wrapped settings shared between the Flutter UI and native background code
 * (FCM service, UnifiedPush service, keep-connection foreground service, boot receiver).
 * Holds the session bearer token, so it is encrypted at rest. Native code reads it directly
 * because no Flutter engine runs in the background.
 */
class PushConfigStore(context: Context) {
    private val prefs by lazy {
        val masterKey = MasterKey.Builder(context.applicationContext)
            .setKeyScheme(MasterKey.KeyScheme.AES256_GCM)
            .build()
        EncryptedSharedPreferences.create(
            context.applicationContext,
            PREFS_NAME,
            masterKey,
            EncryptedSharedPreferences.PrefKeyEncryptionScheme.AES256_SIV,
            EncryptedSharedPreferences.PrefValueEncryptionScheme.AES256_GCM,
        )
    }

    var serverUrl: String?
        get() = prefs.getString("serverUrl", null)?.takeIf { it.isNotBlank() }
        set(v) = prefs.edit().putString("serverUrl", v).apply()

    var sessionToken: String?
        get() = prefs.getString("sessionToken", null)?.takeIf { it.isNotBlank() }
        set(v) = prefs.edit().putString("sessionToken", v).apply()

    /** JSON object of extra request headers required by the server (space intent, capabilities). */
    var extraHeadersJson: String?
        get() = prefs.getString("extraHeaders", null)?.takeIf { it.isNotBlank() }
        set(v) = prefs.edit().putString("extraHeaders", v).apply()

    var installationId: String?
        get() = prefs.getString("installationId", null)?.takeIf { it.isNotBlank() }
        set(v) = prefs.edit().putString("installationId", v).apply()

    var scope: String?
        get() = prefs.getString("scope", null)?.takeIf { it.isNotBlank() }
        set(v) = prefs.edit().putString("scope", v).apply()

    /** One of [CHANNEL_FCM], [CHANNEL_UNIFIED_PUSH], [CHANNEL_KEEP_CONNECTION] or null. */
    var channel: String?
        get() = prefs.getString("channel", null)?.takeIf { it.isNotBlank() }
        set(v) = prefs.edit().putString("channel", v).apply()

    /** True when the user manually picked the channel (disables auto re-selection). */
    var channelManual: Boolean
        get() = prefs.getBoolean("channelManual", false)
        set(v) = prefs.edit().putBoolean("channelManual", v).apply()

    var unifiedPushEndpoint: String?
        get() = prefs.getString("upEndpoint", null)?.takeIf { it.isNotBlank() }
        set(v) = prefs.edit().putString("upEndpoint", v).apply()

    /** Last SSE event id handled by the keep-connection service. */
    var streamCursor: String?
        get() = prefs.getString("streamCursor", null)?.takeIf { it.isNotBlank() }
        set(v) = prefs.edit().putString("streamCursor", v).apply()

    val keepConnectionEnabled: Boolean get() = channel == CHANNEL_KEEP_CONNECTION

    fun clearCredentials() {
        prefs.edit().remove("serverUrl").remove("sessionToken").remove("extraHeaders").remove("streamCursor").apply()
    }

    companion object {
        private const val PREFS_NAME = "botseat-push-config"
        const val CHANNEL_FCM = "fcm"
        const val CHANNEL_UNIFIED_PUSH = "unifiedpush"
        const val CHANNEL_KEEP_CONNECTION = "keep_connection"
    }
}
