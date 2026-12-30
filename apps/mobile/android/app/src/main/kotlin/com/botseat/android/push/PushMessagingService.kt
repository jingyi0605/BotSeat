package com.botseat.android.push

import com.botseat.android.PushTokenStore
import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage

/**
 * FCM entry point. Messages are data-only: `bs_sc`, `bs_kv`, `bs_enc` (encrypted envelope) plus
 * `badge`; silent badge syncs carry `silent=true`. Without `google-services.json` this service
 * is never invoked.
 */
class PushMessagingService : FirebaseMessagingService() {
    override fun onNewToken(token: String) {
        PushTokenStore.saveFcmToken(applicationContext, token)
        val config = PushConfigStore(applicationContext)
        if (config.channel != PushConfigStore.CHANNEL_FCM || config.sessionToken == null) return
        Thread {
            runCatching { PushApi(config).registerDevice(applicationContext, "fcm", token) }
        }.start()
    }

    override fun onMessageReceived(message: RemoteMessage) {
        val data = message.data
        if (data["silent"] == "true") return // Android has no app badge API; nothing to render.
        val envelope = PushEnvelopeCrypto.parseFcmData(data)
        if (envelope == null) {
            NotificationPresenter.show(applicationContext, null)
            return
        }
        PushDispatcher.handle(applicationContext, envelope)
    }
}
