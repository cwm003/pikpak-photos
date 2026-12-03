package app.pikpakphotos

import android.app.Application
import android.app.NotificationChannel
import android.app.NotificationManager
import app.pikpakphotos.backup.BackupScheduler
import app.pikpakphotos.core.Core

class PikPakPhotosApp : Application() {
    override fun onCreate() {
        super.onCreate()
        getSystemService(NotificationManager::class.java).createNotificationChannel(
            NotificationChannel(BACKUP_CHANNEL, "Backup", NotificationManager.IMPORTANCE_LOW),
        )
        Core.init(this)
        BackupScheduler.apply(this)
    }

    companion object {
        const val BACKUP_CHANNEL = "backup"
    }
}
