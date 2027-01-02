package com.botseat.android

import android.Manifest
import android.app.Activity
import android.content.ContentUris
import android.content.ContentValues
import android.content.Intent
import android.content.pm.PackageManager
import android.database.ContentObserver
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.provider.CalendarContract
import android.provider.Settings
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.security.crypto.EncryptedSharedPreferences
import androidx.security.crypto.MasterKey
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import java.text.SimpleDateFormat
import java.util.Calendar
import java.util.Date
import java.util.Locale
import java.util.TimeZone
import java.util.concurrent.Executors

/**
 * Native Android CalendarContract bridge powering one-step two-way system calendar sync.
 */
class NativeCalendarBridge(
    private val activity: Activity,
    private val channel: MethodChannel,
) : MethodChannel.MethodCallHandler {
    private val mainHandler = Handler(Looper.getMainLooper())
    private val ioExecutor = Executors.newSingleThreadExecutor()
    private var pendingPermResult: MethodChannel.Result? = null
    private var observer: ContentObserver? = null
    private var debounceRunnable: Runnable? = null
    @Volatile
    private var suppressObserverUntilMs: Long = 0L

    private val encryptedSecrets by lazy {
        val masterKey = MasterKey.Builder(activity.applicationContext)
            .setKeyScheme(MasterKey.KeyScheme.AES256_GCM)
            .build()
        EncryptedSharedPreferences.create(
            activity.applicationContext,
            SECRETS_PREFS_NAME,
            masterKey,
            EncryptedSharedPreferences.PrefKeyEncryptionScheme.AES256_SIV,
            EncryptedSharedPreferences.PrefValueEncryptionScheme.AES256_GCM,
        )
    }

    override fun onMethodCall(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "getPermissionStatus" -> result.success(permissionStatus())
            "requestPermission" -> requestPermission(result)
            "ensureCalendar" -> ioExecutor.execute { ensureCalendar(call, result) }
            "deleteCalendar" -> ioExecutor.execute { deleteCalendar(call, result) }
            "listEvents" -> ioExecutor.execute { listEvents(call, result) }
            "upsertEvent" -> ioExecutor.execute { upsertEvent(call, result) }
            "deleteEvent" -> ioExecutor.execute { deleteEvent(call, result) }
            "saveSecret" -> ioExecutor.execute { saveSecret(call, result) }
            "readSecret" -> ioExecutor.execute { readSecret(call, result) }
            "deleteSecret" -> ioExecutor.execute { deleteSecret(call, result) }
            "startObserving" -> {
                startObserving()
                result.success(true)
            }
            "stopObserving" -> {
                stopObserving()
                result.success(true)
            }
            "openSystemCalendar" -> {
                val uri = CalendarContract.CONTENT_URI.buildUpon()
                    .appendPath("time")
                    .appendPath(System.currentTimeMillis().toString())
                    .build()
                val ok = runCatching {
                    activity.startActivity(Intent(Intent.ACTION_VIEW, uri))
                    true
                }.getOrDefault(false)
                result.success(ok)
            }
            "openAppSettings" -> {
                val ok = runCatching {
                    val intent = Intent(
                        Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                        Uri.fromParts("package", activity.packageName, null),
                    )
                    activity.startActivity(intent)
                    true
                }.getOrDefault(false)
                result.success(ok)
            }
            else -> result.notImplemented()
        }
    }

    fun onRequestPermissionsResult(
        requestCode: Int,
        @Suppress("UNUSED_PARAMETER") permissions: Array<out String>,
        grantResults: IntArray,
    ): Boolean {
        if (requestCode != REQ_CALENDAR_PERMISSION) return false
        val pending = pendingPermResult
        pendingPermResult = null
        val granted = grantResults.isNotEmpty() &&
            grantResults.all { it == PackageManager.PERMISSION_GRANTED } &&
            hasCalendarPermissions()
        pending?.success(granted)
        return true
    }

    fun dispose() {
        stopObserving()
        pendingPermResult?.success(false)
        pendingPermResult = null
        ioExecutor.shutdownNow()
    }

    private fun hasCalendarPermissions(): Boolean {
        val readOk = ContextCompat.checkSelfPermission(
            activity,
            Manifest.permission.READ_CALENDAR,
        ) == PackageManager.PERMISSION_GRANTED
        val writeOk = ContextCompat.checkSelfPermission(
            activity,
            Manifest.permission.WRITE_CALENDAR,
        ) == PackageManager.PERMISSION_GRANTED
        return readOk && writeOk
    }

    private fun permissionStatus(): String {
        if (hasCalendarPermissions()) return "granted"
        val prefs = activity.getSharedPreferences(PREFS_NAME, Activity.MODE_PRIVATE)
        val askedBefore = prefs.getBoolean(KEY_ASKED_PERMISSION, false)
        return if (askedBefore) "denied" else "notDetermined"
    }

    private fun requestPermission(result: MethodChannel.Result) {
        if (hasCalendarPermissions()) {
            result.success(true)
            return
        }
        if (pendingPermResult != null) {
            result.error("busy", "Calendar permission request already in progress", null)
            return
        }
        activity.getSharedPreferences(PREFS_NAME, Activity.MODE_PRIVATE)
            .edit()
            .putBoolean(KEY_ASKED_PERMISSION, true)
            .apply()
        pendingPermResult = result
        ActivityCompat.requestPermissions(
            activity,
            arrayOf(Manifest.permission.READ_CALENDAR, Manifest.permission.WRITE_CALENDAR),
            REQ_CALENDAR_PERMISSION,
        )
    }

    private fun syncAdapterUri(baseUri: Uri, accountName: String): Uri =
        baseUri.buildUpon()
            .appendQueryParameter(CalendarContract.CALLER_IS_SYNCADAPTER, "true")
            .appendQueryParameter(CalendarContract.Calendars.ACCOUNT_NAME, accountName)
            .appendQueryParameter(
                CalendarContract.Calendars.ACCOUNT_TYPE,
                CalendarContract.ACCOUNT_TYPE_LOCAL,
            )
            .build()

    private fun ensureCalendar(call: MethodCall, result: MethodChannel.Result) {
        if (!hasCalendarPermissions()) {
            respondError(result, "permission_denied", "Calendar permission not granted")
            return
        }
        val existingId = call.argument<String>("calendarId")?.trim().orEmpty()
        val title = call.argument<String>("title")?.trim().takeUnless { it.isNullOrEmpty() } ?: "BotSeat"
        val accountName = call.argument<String>("accountName")?.trim().takeUnless { it.isNullOrEmpty() } ?: title
        val colorArgb = (call.argument<Number>("colorArgb")?.toInt()) ?: 0xFF0A84FF.toInt()
        val resolver = activity.contentResolver

        runCatching {
            val found = findExistingCalendar(existingId, accountName)
            if (found != null) {
                val (foundId, storedAccountName) = found
                suppressObserverBriefly()
                val updateValues = ContentValues().apply {
                    put(CalendarContract.Calendars.CALENDAR_DISPLAY_NAME, title)
                    put(CalendarContract.Calendars.CALENDAR_COLOR, colorArgb)
                    put(CalendarContract.Calendars.VISIBLE, 1)
                    put(CalendarContract.Calendars.SYNC_EVENTS, 1)
                }
                val uri = syncAdapterUri(
                    ContentUris.withAppendedId(CalendarContract.Calendars.CONTENT_URI, foundId),
                    storedAccountName,
                )
                resolver.update(uri, updateValues, null, null)
                return@runCatching mapOf(
                    "calendarId" to foundId.toString(),
                    "title" to title,
                    "sourceTitle" to "Android",
                )
            }

            suppressObserverBriefly()
            val values = ContentValues().apply {
                put(CalendarContract.Calendars.ACCOUNT_NAME, accountName)
                put(CalendarContract.Calendars.ACCOUNT_TYPE, CalendarContract.ACCOUNT_TYPE_LOCAL)
                put(CalendarContract.Calendars.NAME, accountName)
                put(CalendarContract.Calendars.CALENDAR_DISPLAY_NAME, title)
                put(CalendarContract.Calendars.CALENDAR_COLOR, colorArgb)
                put(
                    CalendarContract.Calendars.CALENDAR_ACCESS_LEVEL,
                    CalendarContract.Calendars.CAL_ACCESS_OWNER,
                )
                put(CalendarContract.Calendars.OWNER_ACCOUNT, accountName)
                put(CalendarContract.Calendars.VISIBLE, 1)
                put(CalendarContract.Calendars.SYNC_EVENTS, 1)
                put(CalendarContract.Calendars.CALENDAR_TIME_ZONE, TimeZone.getDefault().id)
            }
            val insertUri = syncAdapterUri(CalendarContract.Calendars.CONTENT_URI, accountName)
            val created = resolver.insert(insertUri, values)
                ?: error("CalendarProvider returned null when creating calendar")
            val newId = ContentUris.parseId(created)
            mapOf(
                "calendarId" to newId.toString(),
                "title" to title,
                "sourceTitle" to "Android",
            )
        }.onSuccess { payload ->
            respondSuccess(result, payload)
        }.onFailure { err ->
            respondError(result, "create_calendar_failed", err.message ?: "Failed to create calendar")
        }
    }

    private fun findExistingCalendar(existingId: String, accountName: String): Pair<Long, String>? {
        val resolver = activity.contentResolver
        val projection = arrayOf(
            CalendarContract.Calendars._ID,
            CalendarContract.Calendars.ACCOUNT_NAME,
        )
        existingId.toLongOrNull()?.let { id ->
            resolver.query(
                CalendarContract.Calendars.CONTENT_URI,
                projection,
                "${CalendarContract.Calendars._ID} = ? AND ${CalendarContract.Calendars.DELETED} = 0",
                arrayOf(id.toString()),
                null,
            )?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val storedName = cursor.getString(1)?.takeIf { it.isNotBlank() } ?: accountName
                    return Pair(cursor.getLong(0), storedName)
                }
            }
        }
        resolver.query(
            CalendarContract.Calendars.CONTENT_URI,
            projection,
            "${CalendarContract.Calendars.ACCOUNT_NAME} = ? AND " +
                "${CalendarContract.Calendars.ACCOUNT_TYPE} = ? AND " +
                "${CalendarContract.Calendars.DELETED} = 0",
            arrayOf(accountName, CalendarContract.ACCOUNT_TYPE_LOCAL),
            null,
        )?.use { cursor ->
            if (cursor.moveToFirst()) {
                val storedName = cursor.getString(1)?.takeIf { it.isNotBlank() } ?: accountName
                return Pair(cursor.getLong(0), storedName)
            }
        }
        return null
    }

    private fun deleteCalendar(call: MethodCall, result: MethodChannel.Result) {
        if (!hasCalendarPermissions()) {
            respondSuccess(result, false)
            return
        }
        val calId = call.argument<String>("calendarId")?.trim()?.toLongOrNull()
        val fallbackAccountName = call.argument<String>("accountName")?.trim().takeUnless { it.isNullOrEmpty() } ?: "BotSeat"
        if (calId == null) {
            respondSuccess(result, true)
            return
        }
        runCatching {
            val storedAccountName = findExistingCalendar(calId.toString(), fallbackAccountName)?.second
                ?: fallbackAccountName
            suppressObserverBriefly()
            val uri = syncAdapterUri(
                ContentUris.withAppendedId(CalendarContract.Calendars.CONTENT_URI, calId),
                storedAccountName,
            )
            activity.contentResolver.delete(uri, null, null)
            true
        }.onSuccess { respondSuccess(result, it) }
            .onFailure { err ->
                respondError(result, "delete_calendar_failed", err.message ?: "Failed to delete calendar")
            }
    }

    private fun listEvents(call: MethodCall, result: MethodChannel.Result) {
        if (!hasCalendarPermissions()) {
            respondError(result, "permission_denied", "Calendar permission not granted")
            return
        }
        val calId = call.argument<String>("calendarId")?.trim()?.toLongOrNull()
        if (calId == null) {
            respondError(result, "calendar_not_found", "Calendar ID invalid")
            return
        }
        val nowMs = System.currentTimeMillis()
        val fromMs = call.argument<Number>("fromMs")?.toLong() ?: (nowMs - 35L * 86_400_000L)
        val toMs = call.argument<Number>("toMs")?.toLong() ?: (nowMs + 185L * 86_400_000L)
        val resolver = activity.contentResolver

        runCatching {
            val projection = arrayOf(
                CalendarContract.Events._ID,
                CalendarContract.Events._SYNC_ID,
                CalendarContract.Events.TITLE,
                CalendarContract.Events.DESCRIPTION,
                CalendarContract.Events.EVENT_LOCATION,
                CalendarContract.Events.DTSTART,
                CalendarContract.Events.DTEND,
                CalendarContract.Events.ALL_DAY,
                CalendarContract.Events.DIRTY,
            )
            val selection = "${CalendarContract.Events.CALENDAR_ID} = ? AND " +
                "${CalendarContract.Events.DELETED} = 0 AND " +
                "${CalendarContract.Events.DTSTART} <= ? AND " +
                "(${CalendarContract.Events.DTEND} >= ? OR ${CalendarContract.Events.DTEND} IS NULL)"
            val selectionArgs = arrayOf(calId.toString(), toMs.toString(), fromMs.toString())
            val out = ArrayList<Map<String, Any?>>()
            resolver.query(
                CalendarContract.Events.CONTENT_URI,
                projection,
                selection,
                selectionArgs,
                "${CalendarContract.Events.DTSTART} ASC",
            )?.use { cursor ->
                while (cursor.moveToNext()) {
                    val id = cursor.getLong(0)
                    val syncUid = cursor.getString(1)
                    val title = cursor.getString(2).orEmpty()
                    val notes = cursor.getString(3)
                    val location = cursor.getString(4)
                    val startMs = cursor.getLong(5)
                    val rawEndMs = if (cursor.isNull(6)) 0L else cursor.getLong(6)
                    val allDay = cursor.getInt(7) == 1
                    val dirty = cursor.getInt(8) == 1
                    val endMs = if (rawEndMs > startMs) {
                        rawEndMs
                    } else if (allDay) {
                        startMs + 86_400_000L
                    } else {
                        startMs + 30L * 60_000L
                    }
                    val row = HashMap<String, Any?>()
                    row["nativeId"] = id.toString()
                    if (!syncUid.isNullOrBlank()) row["syncUid"] = syncUid
                    row["title"] = title
                    if (notes != null) row["notes"] = notes
                    if (location != null) row["location"] = location
                    row["startMs"] = startMs
                    row["endMs"] = endMs
                    row["allDay"] = allDay
                    row["dirty"] = dirty
                    if (allDay) {
                        val startYmd = formatUtcYmd(startMs)
                        var endYmd = formatUtcYmd(endMs)
                        if (endYmd <= startYmd) {
                            endYmd = formatUtcYmd(startMs + 86_400_000L)
                        }
                        row["allDayStartDate"] = startYmd
                        row["allDayEndDateExclusive"] = endYmd
                    }
                    out.add(row)
                }
            }
            out
        }.onSuccess { respondSuccess(result, it) }
            .onFailure { err ->
                respondError(result, "list_events_failed", err.message ?: "Failed to query events")
            }
    }

    private fun upsertEvent(call: MethodCall, result: MethodChannel.Result) {
        if (!hasCalendarPermissions()) {
            respondError(result, "permission_denied", "Calendar permission not granted")
            return
        }
        val calId = call.argument<String>("calendarId")?.trim()?.toLongOrNull()
        if (calId == null) {
            respondError(result, "calendar_not_found", "Calendar ID invalid")
            return
        }
        val accountName = call.argument<String>("accountName")?.trim().takeUnless { it.isNullOrEmpty() } ?: "BotSeat"
        val nativeId = call.argument<String>("nativeId")?.trim()?.toLongOrNull()
        val syncUid = call.argument<String>("syncUid")?.trim()
        val title = call.argument<String>("title").orEmpty()
        val notes = call.argument<String>("notes")
        val location = call.argument<String>("location")
        val allDay = call.argument<Boolean>("allDay") ?: false
        val allDayStartDate = call.argument<String>("allDayStartDate")
        val allDayEndDateExclusive = call.argument<String>("allDayEndDateExclusive")

        val startMs: Long
        val endMs: Long
        val eventTimeZone: String
        if (allDay && !allDayStartDate.isNullOrBlank()) {
            startMs = parseUtcYmdMidnight(allDayStartDate)
                ?: call.argument<Number>("startMs")?.toLong()
                ?: System.currentTimeMillis()
            val parsedEnd = allDayEndDateExclusive?.let { parseUtcYmdMidnight(it) }
            endMs = if (parsedEnd != null && parsedEnd > startMs) {
                parsedEnd
            } else {
                startMs + 86_400_000L
            }
            eventTimeZone = "UTC"
        } else {
            startMs = call.argument<Number>("startMs")?.toLong() ?: System.currentTimeMillis()
            val rawEnd = call.argument<Number>("endMs")?.toLong() ?: (startMs + 30L * 60_000L)
            endMs = maxOf(rawEnd, startMs + 60_000L)
            eventTimeZone = TimeZone.getDefault().id
        }

        val resolver = activity.contentResolver
        runCatching {
            val values = ContentValues().apply {
                put(CalendarContract.Events.CALENDAR_ID, calId)
                put(CalendarContract.Events.TITLE, title)
                put(CalendarContract.Events.DESCRIPTION, notes.orEmpty())
                put(CalendarContract.Events.EVENT_LOCATION, location.orEmpty())
                put(CalendarContract.Events.ALL_DAY, if (allDay) 1 else 0)
                put(CalendarContract.Events.DTSTART, startMs)
                put(CalendarContract.Events.DTEND, endMs)
                put(CalendarContract.Events.EVENT_TIMEZONE, eventTimeZone)
                putNull(CalendarContract.Events.DURATION)
                put(CalendarContract.Events.DIRTY, 0)
                if (!syncUid.isNullOrBlank()) {
                    put(CalendarContract.Events._SYNC_ID, syncUid)
                }
            }
            suppressObserverBriefly()
            if (nativeId != null) {
                val updateUri = syncAdapterUri(
                    ContentUris.withAppendedId(CalendarContract.Events.CONTENT_URI, nativeId),
                    accountName,
                )
                val updated = resolver.update(updateUri, values, null, null)
                if (updated > 0) {
                    return@runCatching mapOf("nativeId" to nativeId.toString())
                }
            }
            val insertUri = syncAdapterUri(CalendarContract.Events.CONTENT_URI, accountName)
            val created = resolver.insert(insertUri, values)
                ?: error("CalendarProvider returned null when inserting event")
            val newId = ContentUris.parseId(created)
            mapOf("nativeId" to newId.toString())
        }.onSuccess { respondSuccess(result, it) }
            .onFailure { err ->
                respondError(result, "save_event_failed", err.message ?: "Failed to save event")
            }
    }

    private fun deleteEvent(call: MethodCall, result: MethodChannel.Result) {
        if (!hasCalendarPermissions()) {
            respondSuccess(result, false)
            return
        }
        val nativeId = call.argument<String>("nativeId")?.trim()?.toLongOrNull()
        val accountName = call.argument<String>("accountName")?.trim().takeUnless { it.isNullOrEmpty() } ?: "BotSeat"
        if (nativeId == null) {
            respondSuccess(result, true)
            return
        }
        runCatching {
            suppressObserverBriefly()
            val uri = syncAdapterUri(
                ContentUris.withAppendedId(CalendarContract.Events.CONTENT_URI, nativeId),
                accountName,
            )
            activity.contentResolver.delete(uri, null, null)
            true
        }.onSuccess { respondSuccess(result, it) }
            .onFailure { err ->
                respondError(result, "delete_event_failed", err.message ?: "Failed to delete event")
            }
    }

    private fun saveSecret(call: MethodCall, result: MethodChannel.Result) {
        val key = call.argument<String>("key")?.trim().orEmpty()
        val value = call.argument<String>("value").orEmpty()
        if (key.isEmpty()) {
            respondSuccess(result, false)
            return
        }
        val ok = runCatching {
            encryptedSecrets.edit().putString(key, value).commit()
        }.getOrDefault(false)
        respondSuccess(result, ok)
    }

    private fun readSecret(call: MethodCall, result: MethodChannel.Result) {
        val key = call.argument<String>("key")?.trim().orEmpty()
        if (key.isEmpty()) {
            respondSuccess(result, null)
            return
        }
        val value = runCatching {
            encryptedSecrets.getString(key, null)
        }.getOrNull()
        respondSuccess(result, value)
    }

    private fun deleteSecret(call: MethodCall, result: MethodChannel.Result) {
        val key = call.argument<String>("key")?.trim().orEmpty()
        if (key.isEmpty()) {
            respondSuccess(result, true)
            return
        }
        val ok = runCatching {
            encryptedSecrets.edit().remove(key).commit()
        }.getOrDefault(false)
        respondSuccess(result, ok)
    }

    private fun startObserving() {
        if (observer != null || !hasCalendarPermissions()) return
        val obs = object : ContentObserver(mainHandler) {
            override fun onChange(selfChange: Boolean) {
                super.onChange(selfChange)
                if (System.currentTimeMillis() < suppressObserverUntilMs) return
                debounceRunnable?.let { mainHandler.removeCallbacks(it) }
                val task = Runnable {
                    if (System.currentTimeMillis() < suppressObserverUntilMs) return@Runnable
                    channel.invokeMethod("onCalendarChanged", null)
                }
                debounceRunnable = task
                mainHandler.postDelayed(task, 800L)
            }
        }
        val registered = runCatching {
            activity.contentResolver.registerContentObserver(
                CalendarContract.Events.CONTENT_URI,
                true,
                obs,
            )
            true
        }.getOrDefault(false)
        if (registered) {
            observer = obs
        }
    }

    private fun stopObserving() {
        debounceRunnable?.let { mainHandler.removeCallbacks(it) }
        debounceRunnable = null
        observer?.let { obs ->
            runCatching { activity.contentResolver.unregisterContentObserver(obs) }
        }
        observer = null
    }

    private fun suppressObserverBriefly() {
        suppressObserverUntilMs = System.currentTimeMillis() + 2_000L
    }

    private fun respondSuccess(result: MethodChannel.Result, value: Any?) {
        mainHandler.post { result.success(value) }
    }

    private fun respondError(result: MethodChannel.Result, code: String, message: String) {
        mainHandler.post { result.error(code, message, null) }
    }

    private fun formatUtcYmd(epochMs: Long): String {
        val fmt = SimpleDateFormat("yyyy-MM-dd", Locale.US).apply {
            timeZone = TimeZone.getTimeZone("UTC")
        }
        return fmt.format(Date(epochMs))
    }

    private fun parseUtcYmdMidnight(ymd: String): Long? {
        val parts = ymd.split("-")
        if (parts.size != 3) return null
        val y = parts[0].toIntOrNull() ?: return null
        val m = parts[1].toIntOrNull() ?: return null
        val d = parts[2].toIntOrNull() ?: return null
        val cal = Calendar.getInstance(TimeZone.getTimeZone("UTC"))
        cal.clear()
        cal.set(y, m - 1, d, 0, 0, 0)
        return cal.timeInMillis
    }

    companion object {
        const val CHANNEL = "com.botseat.mobile/native_calendar"
        private const val REQ_CALENDAR_PERMISSION = 9241
        private const val PREFS_NAME = "botseat_native_calendar_prefs"
        private const val SECRETS_PREFS_NAME = "botseat-native-calendar-secrets"
        private const val KEY_ASKED_PERMISSION = "asked_calendar_permission"
    }
}
