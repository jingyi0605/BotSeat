package com.botseat.android.push

import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.util.Log
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat

/**
 * Keep-connection channel (`design.md` §2.3.5): a native Kotlin SSE client against
 * `GET /api/notification-stream`, with exponential backoff 1 s → 30 s and a persisted cursor.
 * No Flutter engine is started here.
 */
class MessageSyncForegroundService : Service() {
    @Volatile private var running = false
    private var worker: Thread? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val notification = NotificationPresenter.keepAliveNotification(this)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            ServiceCompat.startForeground(
                this, NotificationPresenter.FOREGROUND_ID, notification,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE,
            )
        } else {
            startForeground(NotificationPresenter.FOREGROUND_ID, notification)
        }
        if (!running) {
            running = true
            worker = Thread({ loop() }, "botseat-sse").also { it.start() }
        }
        return START_STICKY
    }

    override fun onDestroy() {
        running = false
        worker?.interrupt()
        super.onDestroy()
    }

    private fun loop() {
        val config = PushConfigStore(applicationContext)
        val api = PushApi(config)
        var backoffMs = BACKOFF_MIN_MS
        while (running) {
            val installationId = config.installationId
            if (!config.keepConnectionEnabled || config.sessionToken == null || installationId == null) {
                stopSelf()
                return
            }
            try {
                api.streamNotifications(
                    installationId = installationId,
                    cursor = config.streamCursor,
                    isCancelled = { !running },
                    onOpen = { backoffMs = BACKOFF_MIN_MS },
                    onEvent = { ev -> handle(config, ev) },
                )
            } catch (e: PushApi.HttpError) {
                Log.w(TAG, "stream rejected: ${e.status}")
                if (e.status == 401 || e.status == 403) {
                    // Session is no longer valid; wait for the app to re-configure credentials.
                    stopSelf()
                    return
                }
            } catch (e: InterruptedException) {
                return
            } catch (e: Exception) {
                Log.w(TAG, "stream error: ${e.javaClass.simpleName}")
            }
            if (!running) return
            try {
                Thread.sleep(backoffMs)
            } catch (_: InterruptedException) {
                return
            }
            backoffMs = nextBackoff(backoffMs)
        }
    }

    private fun handle(config: PushConfigStore, ev: SseEvent) {
        if (ev.event != "product") return
        PushApi.parseDeliver(ev.data)?.let { NotificationPresenter.show(applicationContext, it) }
        ev.id?.let { config.streamCursor = it }
    }

    companion object {
        private const val TAG = "BotSeatSync"
        const val BACKOFF_MIN_MS = 1_000L
        const val BACKOFF_MAX_MS = 30_000L

        fun nextBackoff(current: Long): Long = (current * 2).coerceAtMost(BACKOFF_MAX_MS)

        fun start(context: Context) {
            ContextCompat.startForegroundService(context, Intent(context, MessageSyncForegroundService::class.java))
        }

        fun stop(context: Context) {
            context.stopService(Intent(context, MessageSyncForegroundService::class.java))
        }
    }
}
