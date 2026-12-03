package app.pikpakphotos.data

import android.Manifest
import android.content.ContentUris
import android.content.Context
import android.content.pm.PackageManager
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.MediaStore
import uniffi.pikpak_core.Engine
import uniffi.pikpak_core.LocalAssetInput
import uniffi.pikpak_core.MediaKind

data class DeviceFolder(val id: String, val name: String, val count: Int)

/**
 * Device media through MediaStore. Asset ids are "i:<id>" (image) or "v:<id>" (video);
 * folder ids are MediaStore bucket ids.
 */
object DeviceMedia {
    private val filesUri: Uri = MediaStore.Files.getContentUri(MediaStore.VOLUME_EXTERNAL)
    private const val MEDIA_SELECTION =
        "${MediaStore.Files.FileColumns.MEDIA_TYPE} IN (${MediaStore.Files.FileColumns.MEDIA_TYPE_IMAGE}, ${MediaStore.Files.FileColumns.MEDIA_TYPE_VIDEO})"

    fun permissions(): Array<String> = arrayOf(
        Manifest.permission.READ_MEDIA_IMAGES,
        Manifest.permission.READ_MEDIA_VIDEO,
        Manifest.permission.ACCESS_MEDIA_LOCATION,
    ).let { if (android.os.Build.VERSION.SDK_INT < 33) arrayOf(Manifest.permission.READ_EXTERNAL_STORAGE, Manifest.permission.ACCESS_MEDIA_LOCATION) else it }

    fun hasPermission(ctx: Context): Boolean =
        if (android.os.Build.VERSION.SDK_INT >= 33) {
            ctx.checkSelfPermission(Manifest.permission.READ_MEDIA_IMAGES) == PackageManager.PERMISSION_GRANTED ||
                ctx.checkSelfPermission(Manifest.permission.READ_MEDIA_VISUAL_USER_SELECTED) == PackageManager.PERMISSION_GRANTED
        } else {
            ctx.checkSelfPermission(Manifest.permission.READ_EXTERNAL_STORAGE) == PackageManager.PERMISSION_GRANTED
        }

    fun folders(ctx: Context): List<DeviceFolder> {
        val counts = linkedMapOf<String, Pair<String, Int>>()
        ctx.contentResolver.query(
            filesUri,
            arrayOf(MediaStore.MediaColumns.BUCKET_ID, MediaStore.MediaColumns.BUCKET_DISPLAY_NAME),
            MEDIA_SELECTION, null, null,
        )?.use { c ->
            while (c.moveToNext()) {
                val id = c.getString(0) ?: continue
                val name = c.getString(1) ?: "Unnamed"
                counts[id] = name to ((counts[id]?.second ?: 0) + 1)
            }
        }
        return counts.map { (id, v) -> DeviceFolder(id, v.first, v.second) }.sortedByDescending { it.count }
    }

    /** Report every device photo/video to the engine (all folders, so the timeline is complete). */
    fun syncAll(ctx: Context, engine: Engine) {
        if (!hasPermission(ctx)) return
        val gen = engine.beginLocalSync()
        val byFolder = HashMap<String, MutableList<LocalAssetInput>>()
        val seenFolders = HashSet<String>()
        fun flush(folder: String) {
            val batch = byFolder[folder] ?: return
            if (batch.isNotEmpty()) engine.addLocalAssets(folder, gen, batch.toList())
            batch.clear()
        }
        ctx.contentResolver.query(
            filesUri,
            arrayOf(
                MediaStore.Files.FileColumns._ID,
                MediaStore.Files.FileColumns.MEDIA_TYPE,
                MediaStore.MediaColumns.BUCKET_ID,
                MediaStore.MediaColumns.DISPLAY_NAME,
                MediaStore.MediaColumns.SIZE,
                MediaStore.MediaColumns.DATE_TAKEN,
                MediaStore.MediaColumns.DATE_MODIFIED,
                MediaStore.MediaColumns.IS_PENDING,
            ),
            MEDIA_SELECTION, null, null,
        )?.use { c ->
            while (c.moveToNext()) {
                if (c.getInt(7) == 1) continue
                val id = c.getLong(0)
                val video = c.getInt(1) == MediaStore.Files.FileColumns.MEDIA_TYPE_VIDEO
                val folder = c.getString(2) ?: "unknown"
                val name = c.getString(3) ?: continue
                val modified = c.getLong(6)
                val taken = c.getLong(5).takeIf { it > 0 }?.div(1000) ?: modified
                seenFolders += folder
                val list = byFolder.getOrPut(folder) { mutableListOf() }
                list += LocalAssetInput(
                    localId = (if (video) "v:" else "i:") + id,
                    fileName = name,
                    size = c.getLong(4).toULong(),
                    kind = if (video) MediaKind.VIDEO else MediaKind.PHOTO,
                    takenAt = taken,
                    modifiedAt = modified,
                )
                if (list.size >= 500) flush(folder)
            }
        }
        byFolder.keys.forEach(::flush)
        val prefs = ctx.getSharedPreferences("device", Context.MODE_PRIVATE)
        val known = prefs.getStringSet("folders", emptySet())!! + seenFolders
        known.forEach { engine.finishLocalSync(it, gen) }
        prefs.edit().putStringSet("folders", seenFolders).apply()
    }

    fun uriFor(localId: String): Uri {
        val id = localId.substringAfter(':').toLong()
        val base = if (localId.startsWith("v:")) MediaStore.Video.Media.EXTERNAL_CONTENT_URI
        else MediaStore.Images.Media.EXTERNAL_CONTENT_URI
        return ContentUris.withAppendedId(base, id)
    }

    /** Original bytes (with GPS EXIF when ACCESS_MEDIA_LOCATION is granted). */
    fun openOriginal(ctx: Context, localId: String): ParcelFileDescriptor? {
        val uri = uriFor(localId)
        val original = runCatching { MediaStore.setRequireOriginal(uri) }.getOrDefault(uri)
        return runCatching { ctx.contentResolver.openFileDescriptor(original, "r") }.getOrNull()
            ?: runCatching { ctx.contentResolver.openFileDescriptor(uri, "r") }.getOrNull()
    }
}
