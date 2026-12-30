package com.botseat.android.push

import org.unifiedpush.android.connector.FailedReason
import org.unifiedpush.android.connector.PushService
import org.unifiedpush.android.connector.data.PushEndpoint
import org.unifiedpush.android.connector.data.PushMessage

/**
 * UnifiedPush connector service. The server posts the plain JSON envelope
 * `{"v":1,"sc":..,"kv":..,"enc":..}` to the endpoint; the connector library additionally
 * decrypts RFC 8291 Web Push bodies when the distributor provides them, in which case
 * [PushMessage.content] already holds the JSON envelope.
 */
class UnifiedPushService : PushService() {
    override fun onNewEndpoint(endpoint: PushEndpoint, instance: String) {
        val config = PushConfigStore(applicationContext)
        config.unifiedPushEndpoint = endpoint.url
        if (config.channel != PushConfigStore.CHANNEL_UNIFIED_PUSH || config.sessionToken == null) return
        Thread {
            runCatching { PushApi(config).registerDevice(applicationContext, "unifiedpush", endpoint.url) }
        }.start()
    }

    override fun onMessage(message: PushMessage, instance: String) {
        val envelope = PushEnvelopeCrypto.parseBody(message.content)
        if (envelope == null) {
            NotificationPresenter.show(applicationContext, null)
            return
        }
        PushDispatcher.handle(applicationContext, envelope)
    }

    override fun onRegistrationFailed(reason: FailedReason, instance: String) {
        PushConfigStore(applicationContext).unifiedPushEndpoint = null
    }

    override fun onUnregistered(instance: String) {
        PushConfigStore(applicationContext).unifiedPushEndpoint = null
    }
}
