package app.pikpakphotos.ui

import android.content.ContentValues
import android.content.Context
import android.net.Uri
import android.provider.MediaStore
import android.webkit.MimeTypeMap
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.supervisorScope
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import kotlinx.coroutines.withContext
import java.io.File
import uniffi.pikpak_core.MediaKind

const val SAVE_DIR = "Pictures/PikPak Photos"
const val MAX_CONCURRENT_DOWNLOADS = 3

/** Share asks before downloading more than this many bytes of PikPak files. */
const val SHARE_CONFIRM_BYTES = 500L * 1024 * 1024

/**
 * Copies [file] byte for byte into the shared Pictures/PikPak Photos folder under [displayName]
 * and returns its MediaStore URI. The row stays pending while copying; on failure it is deleted.
 */
suspend fun saveToDevice(ctx: Context, file: File, displayName: String, kind: MediaKind): Uri = withContext(Dispatchers.IO) {
    val resolver = ctx.contentResolver
    val collection = if (kind == MediaKind.VIDEO) {
        MediaStore.Video.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)
    } else {
        MediaStore.Images.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)
    }
    val values = ContentValues().apply {
        put(MediaStore.MediaColumns.DISPLAY_NAME, displayName)
        put(MediaStore.MediaColumns.MIME_TYPE, mimeOf(displayName, kind))
        put(MediaStore.MediaColumns.RELATIVE_PATH, SAVE_DIR)
        put(MediaStore.MediaColumns.IS_PENDING, 1)
    }
    val uri = resolver.insert(collection, values) ?: throw java.io.IOException("Could not create $displayName")
    try {
        val out = resolver.openOutputStream(uri) ?: throw java.io.IOException("Could not write $displayName")
        out.use { sink ->
            file.inputStream().use { src ->
                val buf = ByteArray(256 * 1024)
                while (true) {
                    currentCoroutineContext().ensureActive()
                    val n = src.read(buf)
                    if (n < 0) break
                    sink.write(buf, 0, n)
                }
            }
        }
        resolver.update(uri, ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }, null, null)
        uri
    } catch (e: Throwable) {
        runCatching { resolver.delete(uri, null, null) }
        throw e
    }
}

fun mimeOf(name: String, kind: MediaKind): String =
    MimeTypeMap.getSingleton().getMimeTypeFromExtension(name.substringAfterLast('.', "").lowercase())
        ?: if (kind == MediaKind.VIDEO) "video/mp4" else "image/jpeg"

/** Runs work over a list with at most [MAX_CONCURRENT_DOWNLOADS] in flight and exposes progress. */
class BatchTransfer {
    private val _done = MutableStateFlow(0)
    private val _total = MutableStateFlow(0)
    val done: StateFlow<Int> = _done
    val total: StateFlow<Int> = _total

    @Volatile private var inner: Job? = null

    /** Stops pending items and cancels running ones; [run] then returns what already finished. */
    fun cancel() { inner?.cancel() }

    /**
     * One entry per input, in order: the outcome, or null if the item never finished
     * (cancelled). Cancelling the caller itself still throws.
     */
    suspend fun <T, R> run(items: List<T>, work: suspend (T) -> R): List<Result<R>?> {
        _total.value = items.size
        _done.value = 0
        val results = arrayOfNulls<Result<R>>(items.size)
        val job = Job(currentCoroutineContext()[Job])
        inner = job
        val gate = Semaphore(MAX_CONCURRENT_DOWNLOADS)
        try {
            withContext(job) {
                supervisorScope {
                    items.forEachIndexed { i, item ->
                        launch {
                            gate.withPermit {
                                results[i] = try {
                                    Result.success(work(item))
                                } catch (e: CancellationException) {
                                    throw e
                                } catch (e: Throwable) {
                                    Result.failure(e)
                                }
                                _done.update { it + 1 }
                            }
                        }
                    }
                }
            }
        } catch (e: CancellationException) {
            currentCoroutineContext().ensureActive()
        } finally {
            job.cancel()
        }
        return results.toList()
    }
}

/**
 * Per-share staging under `<cacheDir>/core/share/<id>/`, so files handed to the share sheet
 * survive the core's pruning of `view/`. Pure JVM.
 */
class ShareStaging(val dir: File) {
    /** Hard-links [src] as [name] (copy if linking fails); a clash gets " (2)", " (3)"... before the extension. */
    @Synchronized
    fun stage(src: File, name: String): File {
        dir.mkdirs()
        val base = name.substringBeforeLast('.', name)
        val ext = name.substringAfterLast('.', "").let { if (it.isEmpty()) "" else ".$it" }
        var dest = File(dir, name)
        var n = 2
        while (dest.exists()) dest = File(dir, "$base ($n)$ext").also { n++ }
        try {
            java.nio.file.Files.createLink(dest.toPath(), src.toPath())
        } catch (e: Exception) {
            src.copyTo(dest, overwrite = false)
        }
        return dest
    }

    fun delete() { dir.deleteRecursively() }

    companion object {
        /** A fresh staging dir under [root]; every other share dir there is removed first. */
        fun begin(root: File): ShareStaging {
            root.listFiles()?.forEach { it.deleteRecursively() }
            return ShareStaging(File(root, System.currentTimeMillis().toString() + "-" + (0..9999).random()))
        }
    }
}
