package com.botseat.android.push

import android.util.Base64
import org.json.JSONObject
import java.io.BufferedReader
import java.net.HttpURLConnection
import java.net.URL
import java.net.URLEncoder
import java.util.Locale
import java.util.TimeZone

/** One parsed server-sent event. */
data class SseEvent(val id: String?, val event: String, val data: String)

/** Incremental SSE line parser (comments / keepalives are ignored). */
class SseParser(private val onEvent: (SseEvent) -> Unit) {
    private var id: String? = null
    private var event = "message"
    private val data = StringBuilder()
    private var hasData = false

    fun feed(line: String) {
        when {
            line.isEmpty() -> {
                if (hasData) onEvent(SseEvent(id, event, data.toString()))
                event = "message"
                data.setLength(0)
                hasData = false
            }
            line.startsWith(":") -> Unit
            else -> {
                val idx = line.indexOf(':')
                val field = if (idx < 0) line else line.substring(0, idx)
                var value = if (idx < 0) "" else line.substring(idx + 1)
                if (value.startsWith(" ")) value = value.substring(1)
                when (field) {
                    "id" -> id = value
                    "event" -> event = value
                    "data" -> {
                        if (hasData) data.append('\n')
                        data.append(value)
                        hasData = true
                    }
                }
            }
        }
    }
}

/** Minimal native HTTP client for the user's own BotSeat server (`design.md` §3.3.5). */
class PushApi(private val config: PushConfigStore) {
    class HttpError(val status: Int, message: String) : Exception(message)

    private fun url(path: String): URL {
        val base = requireNotNull(config.serverUrl) { "server url not configured" }.trimEnd('/')
        return URL(base + path)
    }

    private fun open(path: String, method: String): HttpURLConnection {
        val conn = url(path).openConnection() as HttpURLConnection
        conn.requestMethod = method
        conn.setRequestProperty("Authorization", "Bearer " + requireNotNull(config.sessionToken) { "not signed in" })
        conn.setRequestProperty("Accept", "application/json")
        config.extraHeadersJson?.let { raw ->
            runCatching {
                val headers = JSONObject(raw)
                headers.keys().forEach { name -> conn.setRequestProperty(name, headers.getString(name)) }
            }
        }
        return conn
    }

    /** Re-registers the device (token refresh / endpoint change) with the stored payload key. */
    fun registerDevice(context: android.content.Context, provider: String, pushToken: String) {
        val installationId = requireNotNull(config.installationId)
        val scope = requireNotNull(config.scope)
        val (version, key) = PushKeyStore(context).getOrCreateCurrent(scope)
        val body = JSONObject()
            .put("installationId", installationId)
            .put("platform", "android")
            .put("provider", provider)
            .put("pushToken", pushToken)
            .put("notificationScope", scope)
            .put("timeZone", TimeZone.getDefault().id)
            .put("locale", Locale.getDefault().toLanguageTag())
            .put("payloadKey", Base64.encodeToString(key, Base64.NO_WRAP))
            .put("payloadKeyVersion", version)
        val conn = open("/api/notification-devices", "POST")
        conn.doOutput = true
        conn.setRequestProperty("Content-Type", "application/json")
        conn.connectTimeout = 15_000
        conn.readTimeout = 20_000
        conn.outputStream.use { it.write(body.toString().toByteArray()) }
        val code = conn.responseCode
        conn.disconnect()
        if (code !in 200..299) throw HttpError(code, "register failed: HTTP $code")
    }

    /**
     * Blocks while reading `GET /api/notification-stream`, calling [onEvent] per SSE event.
     * Returns normally when the server closes the stream; throws on connect/read errors.
     */
    fun streamNotifications(
        installationId: String,
        cursor: String?,
        isCancelled: () -> Boolean,
        onOpen: () -> Unit,
        onEvent: (SseEvent) -> Unit,
    ) {
        var path = "/api/notification-stream?installationId=" + URLEncoder.encode(installationId, "UTF-8")
        if (!cursor.isNullOrBlank()) path += "&cursor=" + URLEncoder.encode(cursor, "UTF-8")
        val conn = open(path, "GET")
        conn.setRequestProperty("Accept", "text/event-stream")
        conn.connectTimeout = 15_000
        // Server keepalive is every 15 s; a 60 s read timeout detects dead links.
        conn.readTimeout = 60_000
        try {
            val code = conn.responseCode
            if (code !in 200..299) throw HttpError(code, "stream failed: HTTP $code")
            onOpen()
            val parser = SseParser(onEvent)
            conn.inputStream.bufferedReader(Charsets.UTF_8).use { reader: BufferedReader ->
                while (!isCancelled()) {
                    val line = reader.readLine() ?: break
                    parser.feed(line)
                }
            }
        } finally {
            conn.disconnect()
        }
    }

    companion object {
        /** Extracts the notification plaintext from one `notification.deliver` product event. */
        fun parseDeliver(data: String): PushNotification? = runCatching {
            val obj = JSONObject(data)
            val n = obj.getJSONObject("payload").getJSONObject("notification")
            PushNotification.fromJson(n)
        }.getOrNull()
    }
}
