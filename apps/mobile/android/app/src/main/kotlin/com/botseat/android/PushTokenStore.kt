package com.botseat.android

import android.content.Context

/**
 * Shared persistent storage for Android FCM device tokens (`tasks.md` 5.2).
 *
 * NOTE: Wiring a concrete `FirebaseMessagingService` subclass requires a real
 * `google-services.json` and Firebase Messaging Gradle plugin, which are intentionally
 * omitted from the public repository. When `google-services.json` is supplied in a signed
 * build, `FirebaseMessagingService.onNewToken` calls [saveFcmToken] to persist the token
 * read by [MainActivity] over `com.botseat.mobile/push_and_share`.
 */
object PushTokenStore {
    const val PREFS_NAME = "botseat_push_prefs"
    private const val KEY_FCM_TOKEN = "fcm_token"

    fun saveFcmToken(context: Context, token: String?) {
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val trimmed = token?.trim().orEmpty()
        if (trimmed.isEmpty()) {
            prefs.edit().remove(KEY_FCM_TOKEN).apply()
        } else {
            prefs.edit().putString(KEY_FCM_TOKEN, trimmed).apply()
        }
    }

    fun getFcmToken(context: Context): String? {
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return prefs.getString(KEY_FCM_TOKEN, null)?.takeIf { it.isNotBlank() }
    }
}
