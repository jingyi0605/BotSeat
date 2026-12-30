package com.botseat.android.push

import android.content.Context

/** Shared handling of encrypted envelopes for FCM and UnifiedPush. */
object PushDispatcher {
    /** Decrypts [envelope] with [keys]; null when the key is unknown or authentication fails. */
    fun decrypt(keys: PushKeyProvider, envelope: PushEnvelope): PushNotification? {
        val key = keys.keyFor(envelope.scope, envelope.keyVersion) ?: return null
        return runCatching { PushEnvelopeCrypto.decrypt(key, envelope) }.getOrNull()
    }

    /** Decrypts and shows; falls back to the localized generic notification on failure. */
    fun handle(context: Context, envelope: PushEnvelope) {
        val n = decrypt(PushKeyStore(context), envelope)
        NotificationPresenter.show(context, n)
    }
}
