package com.botseat.android

import android.content.Context
import androidx.security.crypto.EncryptedSharedPreferences
import androidx.security.crypto.MasterKey
import java.io.File

/**
 * Reads legacy `com.botseat.android` EncryptedSharedPreferences (`mobile-sessions`,
 * `conversation-drafts`, `mobile-outbox`) in memory for one-shot idempotent migration
 * into Rust Core (`design.md` §2.3.6). Never writes temporary files and never deletes
 * legacy source files during migration.
 */
class LegacyStoreMigrationBridge(private val context: Context) {
    private fun openLegacyPrefs(name: String): Map<String, String> {
        val prefsFile = File(context.applicationInfo.dataDir, "shared_prefs/$name.xml")
        if (!prefsFile.exists()) {
            return emptyMap()
        }
        return runCatching {
            val masterKey = MasterKey.Builder(context)
                .setKeyScheme(MasterKey.KeyScheme.AES256_GCM)
                .build()
            val prefs = EncryptedSharedPreferences.create(
                context,
                name,
                masterKey,
                EncryptedSharedPreferences.PrefKeyEncryptionScheme.AES256_SIV,
                EncryptedSharedPreferences.PrefValueEncryptionScheme.AES256_GCM,
            )
            buildMap {
                for ((k, v) in prefs.all) {
                    if (v is String) {
                        put(k, v)
                    }
                }
            }
        }.getOrElse { emptyMap() }
    }

    fun exportLegacyStoresInMemory(): Map<String, Any> {
        return mapOf(
            "sessionsEntries" to openLegacyPrefs("mobile-sessions"),
            "draftsEntries" to openLegacyPrefs("conversation-drafts"),
            "outboxEntries" to openLegacyPrefs("mobile-outbox"),
        )
    }
}
