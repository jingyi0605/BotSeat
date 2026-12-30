package com.botseat.android.push

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/** Restarts the keep-connection service after reboot / app update when it is enabled. */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != Intent.ACTION_BOOT_COMPLETED &&
            intent.action != Intent.ACTION_MY_PACKAGE_REPLACED
        ) return
        val config = PushConfigStore(context)
        if (config.keepConnectionEnabled && config.sessionToken != null) {
            runCatching { MessageSyncForegroundService.start(context) }
        }
    }
}
