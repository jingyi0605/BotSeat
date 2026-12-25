package com.botseat.android

import android.content.Context
import android.provider.Settings
import android.util.Base64
import androidx.security.crypto.EncryptedSharedPreferences
import androidx.security.crypto.MasterKey
import java.security.SecureRandom

/**
 * Hardware-backed 32-byte master key custodian using Android Keystore (`AES256_GCM`).
 * Never logs or exposes the master key outside the FFI initialization handshake.
 */
class KeystoreBridge(private val context: Context) {
    private val prefs by lazy {
        val masterKey = MasterKey.Builder(context)
            .setKeyScheme(MasterKey.KeyScheme.AES256_GCM)
            .build()
        EncryptedSharedPreferences.create(
            context,
            PREFS_NAME,
            masterKey,
            EncryptedSharedPreferences.PrefKeyEncryptionScheme.AES256_SIV,
            EncryptedSharedPreferences.PrefValueEncryptionScheme.AES256_GCM,
        )
    }

    fun getOrCreateMasterKey(): ByteArray {
        val existing = prefs.getString(KEY_MASTER_KEY_B64, null)
        if (!existing.isNullOrBlank()) {
            val decoded = Base64.decode(existing, Base64.NO_WRAP)
            if (decoded.size == 32 && decoded.any { it.toInt() != 0 }) {
                return decoded
            }
        }
        val fresh = ByteArray(32)
        SecureRandom().nextBytes(fresh)
        val committed = prefs.edit()
            .putString(KEY_MASTER_KEY_B64, Base64.encodeToString(fresh, Base64.NO_WRAP))
            .commit()
        check(committed) { "Failed to persist generated 32-byte master key to Keystore" }
        return fresh
    }

    fun getRawHardwareId(): String {
        val androidId = Settings.Secure.getString(context.contentResolver, Settings.Secure.ANDROID_ID)
        return androidId?.trim().orEmpty()
    }

    companion object {
        private const val PREFS_NAME = "botseat-mobile-master-key"
        private const val KEY_MASTER_KEY_B64 = "master_key_v1"
    }
}
