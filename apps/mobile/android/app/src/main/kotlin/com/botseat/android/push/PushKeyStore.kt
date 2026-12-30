package com.botseat.android.push

import android.content.Context
import android.util.Base64
import androidx.security.crypto.EncryptedSharedPreferences
import androidx.security.crypto.MasterKey
import java.security.SecureRandom

/** Source of payload keys, abstracted so decryption is unit-testable. */
interface PushKeyProvider {
    fun keyFor(scope: String, version: Int): ByteArray?
}

/**
 * Per-notificationScope 32-byte payload keys, wrapped by the Android Keystore through
 * `EncryptedSharedPreferences` (same primitive as [com.botseat.android.KeystoreBridge]).
 * Old versions are kept so in-flight messages survive a rotation.
 */
class PushKeyStore(context: Context) : PushKeyProvider {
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

    /** Returns the current `(version, key)` for [scope], generating version 1 when absent. */
    @Synchronized
    fun getOrCreateCurrent(scope: String): Pair<Int, ByteArray> {
        val version = prefs.getInt(versionKey(scope), 0)
        if (version >= 1) {
            keyFor(scope, version)?.let { return version to it }
        }
        return rotate(scope)
    }

    /** Generates a new key version for [scope] and makes it current. */
    @Synchronized
    fun rotate(scope: String): Pair<Int, ByteArray> {
        val next = prefs.getInt(versionKey(scope), 0) + 1
        val key = ByteArray(32).also { SecureRandom().nextBytes(it) }
        val ok = prefs.edit()
            .putString(keyKey(scope, next), Base64.encodeToString(key, Base64.NO_WRAP))
            .putInt(versionKey(scope), next)
            .commit()
        check(ok) { "Failed to persist push payload key" }
        return next to key
    }

    override fun keyFor(scope: String, version: Int): ByteArray? {
        val b64 = prefs.getString(keyKey(scope, version), null) ?: return null
        return Base64.decode(b64, Base64.NO_WRAP).takeIf { it.size == 32 }
    }

    private fun versionKey(scope: String) = "ver:$scope"
    private fun keyKey(scope: String, version: Int) = "key:$scope:$version"

    companion object {
        private const val PREFS_NAME = "botseat-push-payload-keys"
    }
}
