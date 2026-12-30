package com.botseat.android.push

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.util.Base64

class PushEnvelopeTest {
    private val fixture = File("../../../../crates/botseat-core/tests/fixtures/push_envelope_vectors.json")

    private fun vectors() = JSONObject(fixture.readText()).getJSONArray("vectors")

    @Test
    fun decryptsSharedFixtureVectors() {
        val vectors = vectors()
        assertTrue(vectors.length() > 0)
        for (i in 0 until vectors.length()) {
            val v = vectors.getJSONObject(i)
            val key = Base64.getDecoder().decode(v.getString("keyBase64"))
            val env = PushEnvelope(v.getString("scope"), v.getInt("keyVersion"), v.getString("enc"))
            val n = PushEnvelopeCrypto.decrypt(key, env)
            val plain = v.getJSONObject("plain")
            assertEquals(v.getString("name"), plain.getString("title"), n.title)
            assertEquals(plain.getString("body"), n.body)
            assertEquals(plain.getString("kind"), n.kind)
        }
    }

    @Test
    fun wrongScopeOrVersionFailsAuthentication() {
        val v = vectors().getJSONObject(0)
        val key = Base64.getDecoder().decode(v.getString("keyBase64"))
        val enc = v.getString("enc")
        val scope = v.getString("scope")
        val version = v.getInt("keyVersion")
        assertTrue(runCatching { PushEnvelopeCrypto.decrypt(key, PushEnvelope("f".repeat(64), version, enc)) }.isFailure)
        assertTrue(runCatching { PushEnvelopeCrypto.decrypt(key, PushEnvelope(scope, version + 1, enc)) }.isFailure)
    }

    @Test
    fun dispatcherFallsBackToNullWhenKeyMissingOrWrong() {
        val v = vectors().getJSONObject(0)
        val env = PushEnvelope(v.getString("scope"), v.getInt("keyVersion"), v.getString("enc"))
        assertNull(PushDispatcher.decrypt(object : PushKeyProvider {
            override fun keyFor(scope: String, version: Int): ByteArray? = null
        }, env))
        assertNull(PushDispatcher.decrypt(object : PushKeyProvider {
            override fun keyFor(scope: String, version: Int): ByteArray? = ByteArray(32)
        }, env))
        val good = Base64.getDecoder().decode(v.getString("keyBase64"))
        assertNotNull(PushDispatcher.decrypt(object : PushKeyProvider {
            override fun keyFor(scope: String, version: Int): ByteArray? = good
        }, env))
    }

    @Test
    fun parsesTransportEnvelopes() {
        val body = """{"v":1,"sc":"ab","kv":3,"enc":"xyz"}""".toByteArray()
        assertEquals(PushEnvelope("ab", 3, "xyz"), PushEnvelopeCrypto.parseBody(body))
        assertNull(PushEnvelopeCrypto.parseBody("not json".toByteArray()))
        assertEquals(
            PushEnvelope("ab", 3, "xyz"),
            PushEnvelopeCrypto.parseFcmData(mapOf("bs_sc" to "ab", "bs_kv" to "3", "bs_enc" to "xyz", "bs_v" to "1")),
        )
        assertNull(PushEnvelopeCrypto.parseFcmData(mapOf("badge" to "1")))
    }

    @Test
    fun deepLinksFollowDeepLinkRouter() {
        assertEquals("botseat://app/v1/chat/c1", PushNotification("message", "t", "b", channelId = "c1").deepLink())
        assertEquals("botseat://app/v1/decisions/d1", PushNotification("decision", "t", "b", decisionId = "d1").deepLink())
        assertEquals("botseat://app/v1/outcomes/o1", PushNotification("outcome", "t", "b", outcomeId = "o1").deepLink())
        assertNull(PushNotification("test", "t", "b").deepLink())
    }

    @Test
    fun sseParserHandlesEventsCommentsAndIds() {
        val seen = mutableListOf<SseEvent>()
        val p = SseParser { seen.add(it) }
        listOf(": keepalive", "", "event: product", "id: 42", """data: {"a":1}""", "").forEach(p::feed)
        assertEquals(listOf(SseEvent("42", "product", """{"a":1}""")), seen)
    }

    @Test
    fun parsesDeliverEventAndBackoff() {
        val data = """{"sequence":5,"topic":"notification.deliver","payload":{"installationId":"i","notification":{"v":1,"kind":"message","title":"T","body":"B","channelId":"c","sentAt":"2026-12-30T08:00:00Z"}}}"""
        val n = PushApi.parseDeliver(data)
        assertEquals("T", n?.title)
        assertEquals("c", n?.channelId)
        var b = MessageSyncForegroundService.BACKOFF_MIN_MS
        val seq = (1..7).map { b.also { b = MessageSyncForegroundService.nextBackoff(b) } }
        assertEquals(listOf(1000L, 2000L, 4000L, 8000L, 16000L, 30000L, 30000L), seq)
    }
}
