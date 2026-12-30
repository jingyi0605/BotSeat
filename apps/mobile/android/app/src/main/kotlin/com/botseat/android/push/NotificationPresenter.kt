package com.botseat.android.push

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import com.botseat.android.MainActivity
import com.botseat.android.R

/** Shows decrypted push notifications and the keep-connection ongoing notification. */
object NotificationPresenter {
    const val CHANNEL_MESSAGES = "botseat_messages"
    const val CHANNEL_KEEPALIVE = "botseat_keepalive"
    const val FOREGROUND_ID = 7001

    fun ensureChannels(context: Context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
        val nm = context.getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(
            NotificationChannel(
                CHANNEL_MESSAGES,
                context.getString(R.string.push_channel_messages),
                NotificationManager.IMPORTANCE_HIGH,
            ),
        )
        nm.createNotificationChannel(
            NotificationChannel(
                CHANNEL_KEEPALIVE,
                context.getString(R.string.push_channel_keepalive),
                NotificationManager.IMPORTANCE_MIN,
            ),
        )
    }

    fun canNotify(context: Context): Boolean =
        Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
            ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) ==
            PackageManager.PERMISSION_GRANTED

    /** Shows [n]; [genericFallback] renders the localized generic text when decryption failed. */
    fun show(context: Context, n: PushNotification?, badge: Int? = null) {
        if (!canNotify(context)) return
        ensureChannels(context)
        val title = n?.title?.takeIf { it.isNotBlank() } ?: context.getString(R.string.push_generic_title)
        val body = n?.body?.takeIf { it.isNotBlank() } ?: context.getString(R.string.push_generic_body)
        val link = n?.deepLink()
        val intent = Intent(context, MainActivity::class.java).apply {
            action = Intent.ACTION_VIEW
            if (link != null) data = Uri.parse(link)
            flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val id = (n?.messageId ?: System.nanoTime().toString()).hashCode()
        val pi = PendingIntent.getActivity(
            context, id, intent, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val builder = NotificationCompat.Builder(context, CHANNEL_MESSAGES)
            .setSmallIcon(context.applicationInfo.icon)
            .setContentTitle(title)
            .setContentText(body)
            .setStyle(NotificationCompat.BigTextStyle().bigText(body))
            .setAutoCancel(true)
            .setContentIntent(pi)
            .setCategory(Notification.CATEGORY_MESSAGE)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setGroup(n?.groupKey() ?: "general")
        if (badge != null) builder.setNumber(badge)
        try {
            NotificationManagerCompat.from(context).notify(id, builder.build())
        } catch (_: SecurityException) {
        }
    }

    fun keepAliveNotification(context: Context): Notification {
        ensureChannels(context)
        val intent = Intent(context, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val pi = PendingIntent.getActivity(
            context, 0, intent, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        return NotificationCompat.Builder(context, CHANNEL_KEEPALIVE)
            .setSmallIcon(context.applicationInfo.icon)
            .setContentTitle(context.getString(R.string.push_keepalive_title))
            .setContentText(context.getString(R.string.push_keepalive_text))
            .setOngoing(true)
            .setContentIntent(pi)
            .setPriority(NotificationCompat.PRIORITY_MIN)
            .build()
    }
}
