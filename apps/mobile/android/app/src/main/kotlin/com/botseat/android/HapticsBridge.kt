package com.botseat.android

import android.app.Activity
import android.os.Build
import android.view.HapticFeedbackConstants
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel

/**
 * Native side of the `com.botseat.mobile/haptics` channel (design.md §3.2.7).
 *
 * Maps the 9 semantic [HapticEffect] names sent by Dart to
 * [HapticFeedbackConstants] on the activity decor view, choosing the richest
 * constant available on the running API level (minSdk 26).
 */
class HapticsBridge(private val activity: Activity) : MethodChannel.MethodCallHandler {

    override fun onMethodCall(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "play" -> {
                val effect = call.argument<String>("effect")
                if (effect == null) {
                    result.error("invalid_effect", "Missing haptic effect name", null)
                    return
                }
                val constant = constantFor(effect)
                if (constant == null) {
                    result.error("invalid_effect", "Unknown haptic effect: $effect", null)
                    return
                }
                activity.runOnUiThread {
                    val view = activity.window?.decorView
                    val played = view?.performHapticFeedback(constant) ?: false
                    result.success(played)
                }
            }
            else -> result.notImplemented()
        }
    }

    private fun constantFor(effect: String): Int? {
        val sdk = Build.VERSION.SDK_INT
        return when (effect) {
            "selection" ->
                if (sdk >= 34) HapticFeedbackConstants.SEGMENT_TICK else HapticFeedbackConstants.CLOCK_TICK
            "drawerSnap" -> HapticFeedbackConstants.CLOCK_TICK
            "lightTap" -> HapticFeedbackConstants.VIRTUAL_KEY
            "voicePulse" -> HapticFeedbackConstants.KEYBOARD_TAP
            "mediumImpact" -> HapticFeedbackConstants.CONTEXT_CLICK
            "heavyImpact" -> HapticFeedbackConstants.LONG_PRESS
            "success" ->
                if (sdk >= 30) HapticFeedbackConstants.CONFIRM else HapticFeedbackConstants.VIRTUAL_KEY
            "warning" -> HapticFeedbackConstants.LONG_PRESS
            "error" ->
                if (sdk >= 30) HapticFeedbackConstants.REJECT else HapticFeedbackConstants.LONG_PRESS
            else -> null
        }
    }

    companion object {
        const val CHANNEL = "com.botseat.mobile/haptics"
    }
}
