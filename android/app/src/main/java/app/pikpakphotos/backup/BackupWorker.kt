package app.pikpakphotos.backup

import android.content.Context
import android.content.pm.ServiceInfo
import android.provider.MediaStore
import androidx.core.app.NotificationCompat
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.ExistingWorkPolicy
import androidx.work.ForegroundInfo
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import androidx.work.workDataOf
import app.pikpakphotos.PikPakPhotosApp
import app.pikpakphotos.core.Core
import java.time.Duration
import java.time.ZonedDateTime
import java.util.concurrent.TimeUnit
import uniffi.pikpak_core.Settings

class BackupWorker(ctx: Context, params: WorkerParameters) : CoroutineWorker(ctx, params) {
    override suspend fun doWork(): Result {
        Core.init(applicationContext)
        val manual = inputData.getBoolean(KEY_MANUAL, false)
        val daily = inputData.getBoolean(KEY_DAILY, false)
        runCatching { setForeground(foregroundInfo("Preparing backup")) }
        val p = BackupRunner.run(applicationContext, manual) { name ->
            runCatching { setForegroundAsync(foregroundInfo("Backing up $name")) }
        }
        if (inputData.getBoolean(KEY_FROM_TRIGGER, false)) BackupScheduler.armNewMediaTrigger(applicationContext)
        val unfinished = p.skipped || (p.failed > 0 && p.uploaded == 0)
        if (daily) {
            // Battery below the user's limit or PikPak unreachable: try again later today.
            if (unfinished && runAttemptCount < DAILY_RETRIES) return Result.retry()
            BackupScheduler.scheduleNextDaily(applicationContext)
            return Result.success()
        }
        // A manual run waiting in backoff would swallow the next "Back up now" press (KEEP) and
        // reset the failed files' attempts on every retry. The screen shows the failure instead.
        if (manual) return Result.success()
        return if (unfinished && !p.skipped) Result.retry() else Result.success()
    }

    override suspend fun getForegroundInfo(): ForegroundInfo = foregroundInfo("Backing up")

    private fun foregroundInfo(text: String): ForegroundInfo {
        val n = NotificationCompat.Builder(applicationContext, PikPakPhotosApp.BACKUP_CHANNEL)
            .setSmallIcon(android.R.drawable.stat_sys_upload)
            .setContentTitle("PikPak Photos")
            .setContentText(text)
            .setOngoing(true)
            .setSilent(true)
            .build()
        return ForegroundInfo(NOTIFICATION_ID, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
    }

    companion object {
        const val KEY_MANUAL = "manual"
        const val KEY_FROM_TRIGGER = "trigger"
        const val KEY_DAILY = "daily"
        /** Linear 30 min backoff: retries cover about 10 hours after the set time. */
        private const val DAILY_RETRIES = 6
        private const val NOTIFICATION_ID = 42
    }
}

object BackupScheduler {
    private const val LEGACY_PERIODIC = "backup-periodic"
    private const val DAILY = "backup-daily"
    private const val ON_NEW_MEDIA = "backup-new-media"
    private const val MANUAL = "backup-manual"

    /**
     * Register the daily backup and the new-photo trigger from current settings.
     * [reschedule] replaces an already queued daily run (settings changed); otherwise it is kept.
     */
    fun apply(ctx: Context, reschedule: Boolean = false) {
        val wm = WorkManager.getInstance(ctx)
        wm.cancelUniqueWork(LEGACY_PERIODIC)
        val s = Core.get.settings()
        if (!s.scheduleEnabled || !Core.get.isConfigured()) {
            wm.cancelUniqueWork(DAILY)
            wm.cancelUniqueWork(ON_NEW_MEDIA)
            return
        }
        wm.enqueueUniqueWork(DAILY, if (reschedule) ExistingWorkPolicy.REPLACE else ExistingWorkPolicy.KEEP, dailyRequest(s))
        if (s.backupNewMedia) armNewMediaTrigger(ctx) else wm.cancelUniqueWork(ON_NEW_MEDIA)
    }

    /** Called by the running daily worker: queue tomorrow's run after this one finishes. */
    fun scheduleNextDaily(ctx: Context) {
        val s = Core.get.settings()
        if (!s.scheduleEnabled || !Core.get.isConfigured()) return
        WorkManager.getInstance(ctx).enqueueUniqueWork(DAILY, ExistingWorkPolicy.APPEND_OR_REPLACE, dailyRequest(s))
    }

    /** Runs a backup shortly after new photos/videos appear. */
    fun armNewMediaTrigger(ctx: Context) {
        val s = Core.get.settings()
        if (!s.scheduleEnabled || !s.backupNewMedia) return
        val c = Constraints.Builder()
            .setRequiredNetworkType(if (s.wifiOnly) NetworkType.UNMETERED else NetworkType.CONNECTED)
            .setRequiresCharging(s.chargingOnly)
            .addContentUriTrigger(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, true)
            .addContentUriTrigger(MediaStore.Video.Media.EXTERNAL_CONTENT_URI, true)
            .setTriggerContentUpdateDelay(30, TimeUnit.SECONDS)
            .build()
        val req = OneTimeWorkRequestBuilder<BackupWorker>()
            .setConstraints(c)
            .setInputData(workDataOf(BackupWorker.KEY_FROM_TRIGGER to true))
            .build()
        WorkManager.getInstance(ctx).enqueueUniqueWork(ON_NEW_MEDIA, ExistingWorkPolicy.KEEP, req)
    }

    fun runNow(ctx: Context) {
        val req = OneTimeWorkRequestBuilder<BackupWorker>()
            .setInputData(workDataOf(BackupWorker.KEY_MANUAL to true))
            .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
            .build()
        WorkManager.getInstance(ctx).enqueueUniqueWork(MANUAL, ExistingWorkPolicy.KEEP, req)
    }

    /** Milliseconds until the next local [minutes]-after-midnight. */
    fun delayUntil(minutes: Int, now: ZonedDateTime = ZonedDateTime.now()): Long {
        var next = now.toLocalDate().atTime(minutes / 60, minutes % 60).atZone(now.zone)
        if (!next.isAfter(now)) next = next.plusDays(1)
        return Duration.between(now, next).toMillis()
    }

    private fun dailyRequest(s: Settings) = OneTimeWorkRequestBuilder<BackupWorker>()
        .setInitialDelay(delayUntil(s.scheduleTimeMinutes.toInt()), TimeUnit.MILLISECONDS)
        .setConstraints(
            Constraints.Builder()
                .setRequiredNetworkType(if (s.wifiOnly) NetworkType.UNMETERED else NetworkType.CONNECTED)
                .setRequiresCharging(s.chargingOnly)
                .setRequiresBatteryNotLow(!s.chargingOnly && s.minBatteryPercent > 0u)
                .build(),
        )
        .setBackoffCriteria(BackoffPolicy.LINEAR, 30, TimeUnit.MINUTES)
        .setInputData(workDataOf(BackupWorker.KEY_DAILY to true))
        .build()
}
