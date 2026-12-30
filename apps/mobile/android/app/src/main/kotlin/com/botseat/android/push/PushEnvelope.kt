package com.botseat.android.push

import org.json.JSONObject
import java.util.Base64
import javax.crypto.Cipher
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/** Decrypted push notification plaintext (`crates/botseat-core/src/push/envelope.rs`). */
data class PushNotification(
    val kind: String,
    val title: String,
    val body: String,
    val channelId: String? = null,
    val messageId: String? = null,
    val threadId: String? = null,
    val outcomeId: String? = null,
    val decisionId: String? = null,
    val sentAt: String? = null,
) {
    /** `botseat://app/v1/...` deep link understood by `DeepLinkRouter`. */
    fun deepLink(): String? = when {
        !channelId.isNullOrBlank() -> "botseat://app/v1/chat/$channelId"
        !decisionId.isNullOrBlank() -> "botseat://app/v1/decisions/$decisionId"
        !outcomeId.isNullOrBlank() -> "botseat://app/v1/outcomes/$outcomeId"
        else -> null
    }

    /** Stable grouping key so one conversation collapses into one notification group. */
    fun groupKey(): String = when {
        !channelId.isNullOrBlank() -> "channel-$channelId"
        !outcomeId.isNullOrBlank() -> "outcome-$outcomeId"
        !decisionId.isNullOrBlank() -> "decision-$decisionId"
        else -> "general"
    }

    companion object {
        fun fromJson(obj: JSONObject): PushNotification = PushNotification(
            kind = obj.optString("kind", "message"),
            title = obj.optString("title", ""),
            body = obj.optString("body", ""),
            channelId = obj.optStringOrNull("channelId"),
            messageId = obj.optStringOrNull("messageId"),
            threadId = obj.optStringOrNull("threadId"),
            outcomeId = obj.optStringOrNull("outcomeId"),
            decisionId = obj.optStringOrNull("decisionId"),
            sentAt = obj.optStringOrNull("sentAt"),
        )

        private fun JSONObject.optStringOrNull(key: String): String? =
            if (isNull(key) || !has(key)) null else optString(key).takeIf { it.isNotBlank() }
    }
}

/** Encrypted envelope fields carried by FCM data (`bs_*`), UnifiedPush bodies and APNs `bs`. */
data class PushEnvelope(val scope: String, val keyVersion: Int, val enc: String)

/** AES-256-GCM envelope open, AAD = `botseat-push-v1:<scope>:<keyVersion>`. */
object PushEnvelopeCrypto {
    private const val NONCE_LEN = 12
    private const val TAG_BITS = 128

    fun aad(scope: String, keyVersion: Int): ByteArray =
        "botseat-push-v1:$scope:$keyVersion".toByteArray(Charsets.UTF_8)

    /** Throws on malformed input or authentication failure. */
    fun decrypt(key: ByteArray, envelope: PushEnvelope): PushNotification {
        require(key.size == 32) { "payload key must be 32 bytes" }
        val raw = Base64.getUrlDecoder().decode(envelope.enc)
        require(raw.size > NONCE_LEN + TAG_BITS / 8) { "envelope too short" }
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(
            Cipher.DECRYPT_MODE,
            SecretKeySpec(key, "AES"),
            GCMParameterSpec(TAG_BITS, raw, 0, NONCE_LEN),
        )
        cipher.updateAAD(aad(envelope.scope, envelope.keyVersion))
        val plain = cipher.doFinal(raw, NONCE_LEN, raw.size - NONCE_LEN)
        return PushNotification.fromJson(JSONObject(String(plain, Charsets.UTF_8)))
    }

    /** Parses the UnifiedPush plain JSON body `{"v":1,"sc":..,"kv":..,"enc":..}`. */
    fun parseBody(bytes: ByteArray): PushEnvelope? = runCatching {
        val obj = JSONObject(String(bytes, Charsets.UTF_8))
        PushEnvelope(obj.getString("sc"), obj.getInt("kv"), obj.getString("enc"))
    }.getOrNull()

    /** Parses FCM data-only message fields. */
    fun parseFcmData(data: Map<String, String>): PushEnvelope? {
        val scope = data["bs_sc"] ?: return null
        val kv = data["bs_kv"]?.toIntOrNull() ?: return null
        val enc = data["bs_enc"] ?: return null
        return PushEnvelope(scope, kv, enc)
    }
}
