package app.pikpakphotos.backup

import android.content.Context
import android.util.Log
import app.pikpakphotos.core.Core
import app.pikpakphotos.data.DeviceMedia
import app.pikpakphotos.data.DeviceState
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.sync.withPermit
import kotlinx.coroutines.withContext
import uniffi.pikpak_core.UploadOutcome
import uniffi.pikpak_core.uploadConcurrency

data class BackupProgress(
    val running: Boolean = false,
    val uploaded: Int = 0,
    val failed: Int = 0,
    val current: String? = null,
    val message: String? = null,
    /** Conditions (Wi-Fi, charging, battery) said no; nothing was attempted. */
    val skipped: Boolean = false,
)

/** One backup pass, shared by the scheduled worker and the "Back up now" button. */
object BackupRunner {
    private val lock = Mutex()
    private val _progress = MutableStateFlow(BackupProgress())
    val progress: StateFlow<BackupProgress> = _progress

    private const val REMOTE_SCAN_EVERY_MS = 6 * 60 * 60 * 1000L

    suspend fun run(ctx: Context, manual: Boolean, onFile: (String) -> Unit = {}): BackupProgress = lock.withLock {
        withContext(Dispatchers.IO) {
            val engine = Core.get
            if (!engine.shouldRunBackup(DeviceState.conditions(ctx), manual)) {
                return@withContext BackupProgress(message = "Waiting for Wi-Fi / battery conditions", skipped = true)
            }
            _progress.value = BackupProgress(running = true, message = "Checking device")
            try {
                engine.resetStaleUploads()
                DeviceMedia.syncAll(ctx, engine)

                val prefs = ctx.getSharedPreferences("backup", Context.MODE_PRIVATE)
                val lastScan = prefs.getLong("last_remote_scan", 0)
                if (manual || System.currentTimeMillis() - lastScan > REMOTE_SCAN_EVERY_MS) {
                    _progress.update { it.copy(message = "Checking PikPak") }
                    runCatching { engine.pullIndex() }
                    engine.scanRemote()
                    prefs.edit().putLong("last_remote_scan", System.currentTimeMillis()).apply()
                }

                // Once per run, not per batch: a file that fails again must not loop.
                if (manual) engine.retryFailed()
                val concurrency = uploadConcurrency().toInt()
                val gate = Semaphore(concurrency)
                while (true) {
                    if (!manual && !engine.shouldRunBackup(DeviceState.conditions(ctx), false)) break
                    val tickets = engine.nextUploadBatch((concurrency * 4).toUInt())
                    if (tickets.isEmpty()) break
                    coroutineScope {
                        tickets.map { t ->
                            async {
                                gate.withPermit {
                                    _progress.update { it.copy(current = t.fileName, message = "Uploading") }
                                    onFile(t.fileName)
                                    val pfd = DeviceMedia.openOriginal(ctx, t.localId)
                                    val outcome = if (pfd == null) {
                                        engine.markUploadFailed(t.localId, "cannot open file")
                                        UploadOutcome.FAILED
                                    } else {
                                        pfd.use { engine.executeUploadFd(t, it.fd) }
                                    }
                                    _progress.update {
                                        if (outcome == UploadOutcome.FAILED) it.copy(failed = it.failed + 1)
                                        else it.copy(uploaded = it.uploaded + 1)
                                    }
                                }
                            }
                        }.awaitAll()
                    }
                }
                _progress.update { it.copy(message = "Reading dates", current = null) }
                runCatching {
                    while (engine.enrichDates(300u) > 0u) { /* drain */ }
                    engine.pushIndex()
                }
                _progress.update { it.copy(running = false, message = "Done") }
            } catch (e: Exception) {
                Log.w("Backup", "backup failed", e)
                _progress.update { it.copy(running = false, message = e.message ?: e.toString()) }
            }
            _progress.value
        }
    }
}
