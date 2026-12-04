package app.pikpakphotos.ui

import android.app.Application
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import app.pikpakphotos.backup.BackupRunner
import app.pikpakphotos.backup.BackupScheduler
import app.pikpakphotos.core.Core
import app.pikpakphotos.data.DeviceFolder
import app.pikpakphotos.data.DeviceMedia
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.time.LocalDate
import java.time.ZoneId
import uniffi.pikpak_core.AccountConfig
import uniffi.pikpak_core.BackupFolder
import uniffi.pikpak_core.BackupStatus
import uniffi.pikpak_core.CleanupPlan
import uniffi.pikpak_core.RemoteEntry
import uniffi.pikpak_core.ScanRoot
import uniffi.pikpak_core.Settings
import uniffi.pikpak_core.TimelineCursor
import uniffi.pikpak_core.TimelineItem

data class FolderRow(val device: DeviceFolder, val backup: BackupFolder?)

data class UiState(
    val configured: Boolean = false,
    val hasMediaPermission: Boolean = false,
    val items: List<TimelineItem> = emptyList(),
    val endReached: Boolean = false,
    val status: BackupStatus? = null,
    val folders: List<FolderRow> = emptyList(),
    val scanRoots: List<ScanRoot> = emptyList(),
    val settings: Settings? = null,
    val busy: String? = null,
    val message: String? = null,
    /** Verified chunk whose system delete dialog is up or about to be shown. */
    val removalChunk: List<String>? = null,
)

class AppViewModel(app: Application) : AndroidViewModel(app) {
    private val engine get() = Core.get
    private val ctx get() = getApplication<Application>()
    private val _ui = MutableStateFlow(UiState())
    val ui: StateFlow<UiState> = _ui
    val backup = BackupRunner.progress

    private var cursor: TimelineCursor? = null
    private var loadingMore = false
    private var enrichJob: Job? = null

    init {
        refreshAll()
        viewModelScope.launch {
            // Keep the badges fresh while a backup is running.
            BackupRunner.progress.collect { p ->
                if (p.uploaded > 0 || !p.running) { reloadTimeline(); refreshStatus() }
            }
        }
    }

    fun refreshAll() = viewModelScope.launch(Dispatchers.IO) {
        val configured = engine.isConfigured()
        val perm = DeviceMedia.hasPermission(ctx)
        _ui.update { it.copy(configured = configured, hasMediaPermission = perm, settings = engine.settings()) }
        if (!configured) return@launch
        if (perm) DeviceMedia.syncAll(ctx, engine)
        refreshFolders()
        refreshStatus()
        reloadTimeline()
        startEnrichment()
    }

    fun onPermissionResult() = refreshAll()

    private fun refreshStatus() {
        _ui.update { it.copy(status = engine.status(), scanRoots = engine.scanRoots()) }
    }

    private fun refreshFolders() {
        val backups = engine.backupFolders().associateBy { it.localFolderId }
        val rows = DeviceMedia.folders(ctx).map { FolderRow(it, backups[it.id]) }
        _ui.update { it.copy(folders = rows) }
    }

    // ---------- timeline ----------

    private fun reloadTimeline() {
        val have = _ui.value.items.size.coerceAtLeast(PAGE)
        val page = engine.timeline(null, have.toUInt())
        cursor = page.next
        _ui.update { it.copy(items = page.items, endReached = page.next == null) }
    }

    fun loadMore() {
        val c = cursor ?: return
        if (loadingMore) return
        loadingMore = true
        viewModelScope.launch(Dispatchers.IO) {
            val page = engine.timeline(c, PAGE.toUInt())
            cursor = page.next
            _ui.update { it.copy(items = it.items + page.items, endReached = page.next == null) }
            loadingMore = false
        }
    }

    /** Resolve capture dates of PikPak items in the background; the timeline re-sorts as they land. */
    private fun startEnrichment() {
        if (enrichJob?.isActive == true) return
        enrichJob = viewModelScope.launch(Dispatchers.IO) {
            while (true) {
                val n = runCatching { engine.enrichDates(200u) }.getOrDefault(0u)
                if (n == 0u) break
                reloadTimeline()
                delay(200)
            }
        }
    }

    // ---------- account / settings ----------

    fun signIn(url: String, user: String, pass: String, done: (String?) -> Unit) = viewModelScope.launch(Dispatchers.IO) {
        val account = AccountConfig(url.trim(), user.trim(), pass)
        val err = runCatching {
            engine.configureAccount(account)
            engine.testConnection()
        }.exceptionOrNull()
        if (err != null) {
            engine.signOut()
            withContext(Dispatchers.Main) { done(err.message ?: "Could not connect") }
            return@launch
        }
        Core.signIn(ctx, account)
        BackupScheduler.apply(ctx, reschedule = true)
        withContext(Dispatchers.Main) { done(null) }
        refreshAll()
        rescanPikPak()
    }

    fun signOut() = viewModelScope.launch(Dispatchers.IO) {
        Core.signOut(ctx)
        BackupScheduler.apply(ctx, reschedule = true)
        _ui.value = UiState()
        refreshAll()
    }

    fun saveSettings(s: Settings) = viewModelScope.launch(Dispatchers.IO) {
        val before = engine.settings()
        val err = runCatching { engine.updateSettings(s) }.exceptionOrNull()
        val after = engine.settings()
        _ui.update { it.copy(settings = after, message = err?.message) }
        // Only re-queue the daily run when its timing or constraints changed, so a running backup isn't cut off.
        val scheduleChanged = before.scheduleEnabled != after.scheduleEnabled ||
            before.scheduleTimeMinutes != after.scheduleTimeMinutes ||
            before.wifiOnly != after.wifiOnly || before.chargingOnly != after.chargingOnly ||
            before.minBatteryPercent != after.minBatteryPercent
        BackupScheduler.apply(ctx, reschedule = scheduleChanged)
        if (before.backupVideos != after.backupVideos) reloadTimeline()
    }

    fun setFolder(row: FolderRow, enabled: Boolean, remoteName: String) = viewModelScope.launch(Dispatchers.IO) {
        val err = runCatching {
            engine.setBackupFolder(BackupFolder(row.device.id, row.device.name, remoteName, enabled))
        }.exceptionOrNull()
        _ui.update { it.copy(message = err?.message) }
        refreshFolders()
        refreshStatus()
        reloadTimeline()
    }

    fun consumeMessage() = _ui.update { it.copy(message = null) }

    // ---------- backup / cleanup ----------

    fun backupNow() = BackupScheduler.runNow(ctx)

    /** Re-checks PikPak before returning anything deletable. */
    suspend fun cleanupPlan(): CleanupPlan? = withContext(Dispatchers.IO) {
        runCatching { engine.cleanupPlan() }.onFailure { e -> _ui.update { it.copy(message = "Could not check PikPak: ${e.message}") } }
            .getOrNull()
            .also { refreshStatus(); reloadTimeline() }
    }

    /** Ids whose PikPak copy is confirmed right now. */
    suspend fun verifyForDelete(ids: List<String>): List<String> = withContext(Dispatchers.IO) {
        runCatching { engine.verifyForDelete(ids) }.onFailure { e -> _ui.update { it.copy(message = "Could not check PikPak: ${e.message}") } }
            .getOrDefault(emptyList())
            .also { ok -> if (ok.size < ids.size) { _ui.update { it.copy(message = "Not in PikPak anymore — will back up again") }; refreshStatus(); reloadTimeline() } }
    }

    fun confirmDeleted(ids: List<String>) = viewModelScope.launch(Dispatchers.IO) {
        engine.confirmDeletedLocally(ids)
        DeviceMedia.syncAll(ctx, engine)
        refreshStatus()
        reloadTimeline()
    }

    /**
     * Batch "Remove from device", step 1: of the selected items that are backed up on this phone, the local ids
     * whose PikPak copy is confirmed right now. The caller shows one system delete request for exactly these,
     * hands them to [startRemoval].
     */
    suspend fun removeFromDevice(items: List<TimelineItem>): List<String> = withContext(Dispatchers.IO) {
        val ids = counts(items).removable
        if (ids.isEmpty()) return@withContext emptyList()
        val verified = runCatching { ids.chunked(CHUNK).flatMap { engine.verifyForDelete(it) } }
            .onFailure { e -> _ui.update { it.copy(message = "Could not check PikPak: ${e.message}") } }
            .getOrDefault(emptyList())
        skippedInRemoval = ids.size - verified.size
        if (verified.size < ids.size) { refreshStatus(); reloadTimeline() }
        verified
    }

    private val removalQueue = ArrayDeque<List<String>>()
    private var removedInRemoval = 0
    private var skippedInRemoval = 0

    /** Step 2: queue the verified ids (in chunks) for system delete dialogs, shown one after another by the app root. */
    fun startRemoval(verified: List<String>) {
        removalQueue.clear()
        removedInRemoval = 0
        removalQueue.addAll(verified.chunked(CHUNK))
        advanceRemoval()
    }

    /** Called with the result of the dialog for [ui].removalChunk. Only RESULT_OK confirms the chunk as deleted. */
    fun onRemovalResult(ok: Boolean) {
        val chunk = _ui.value.removalChunk ?: return
        if (ok) { confirmDeleted(chunk); removedInRemoval += chunk.size } else removalQueue.clear()
        advanceRemoval()
    }

    private fun advanceRemoval() {
        val next = removalQueue.removeFirstOrNull()
        _ui.update { it.copy(removalChunk = next) }
        if (next != null) return
        val removed = removedInRemoval
        val skipped = skippedInRemoval
        removedInRemoval = 0
        skippedInRemoval = 0
        if (removed == 0 && skipped == 0) return
        val msg = "Removed $removed" + if (skipped > 0) "; $skipped no longer in PikPak, will back up again" else ""
        _ui.update { it.copy(message = msg) }
    }

    /** Pages in more of the timeline until [day] is fully loaded (or the end is reached). */
    suspend fun loadThroughDay(day: LocalDate, zone: ZoneId) = withContext(Dispatchers.IO) {
        while (!isDayComplete(day, _ui.value.items, _ui.value.endReached, zone)) {
            val c = cursor ?: break
            if (loadingMore) { delay(50); continue }
            loadingMore = true
            try {
                val page = engine.timeline(c, PAGE.toUInt())
                cursor = page.next
                _ui.update { it.copy(items = it.items + page.items, endReached = page.next == null) }
            } finally { loadingMore = false }
        }
    }

    fun deleteFromPikPak(paths: List<String>) = viewModelScope.launch(Dispatchers.IO) {
        val err = runCatching { engine.deleteRemote(paths) }.exceptionOrNull()
        _ui.update { it.copy(message = err?.message ?: "Deleted from PikPak") }
        refreshStatus()
        reloadTimeline()
    }

    // ---------- PikPak library ----------

    suspend fun listRemote(path: String): List<RemoteEntry> =
        withContext(Dispatchers.IO) { runCatching { engine.listRemoteDir(path) }.getOrDefault(emptyList()) }

    fun addScanRoot(path: String) = viewModelScope.launch(Dispatchers.IO) {
        val err = runCatching { engine.addScanRoot(path) }.exceptionOrNull()
        _ui.update { it.copy(message = err?.message) }
        rescanPikPak()
    }

    fun removeScanRoot(path: String) = viewModelScope.launch(Dispatchers.IO) {
        engine.removeScanRoot(path)
        refreshStatus()
        reloadTimeline()
    }

    fun rescanPikPak() = viewModelScope.launch(Dispatchers.IO) {
        _ui.update { it.copy(busy = "Reading PikPak library…") }
        val r = runCatching {
            runCatching { engine.pullIndex() }
            engine.scanRemote()
        }
        _ui.update {
            it.copy(
                busy = null,
                message = r.exceptionOrNull()?.message
                    ?: r.getOrNull()?.let { s -> "Found ${s.mediaFiles} items in PikPak" },
            )
        }
        refreshStatus()
        reloadTimeline()
        startEnrichment()
    }

    companion object {
        const val PAGE = 600
        const val CHUNK = 500
    }
}
