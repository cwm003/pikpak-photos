package app.pikpakphotos.core

import android.content.Context
import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.media.MediaMetadataRetriever
import android.util.Log
import java.io.File
import uniffi.pikpak_core.HttpRequest
import uniffi.pikpak_core.MediaKind
import uniffi.pikpak_core.PlatformBridge

/** Services the Rust core asks the OS for: thumbnails (HEIC, video frames) and logging. */
class AndroidPlatform(@Suppress("unused") private val context: Context) : PlatformBridge {

    override fun renderThumbnail(sourcePath: String, kind: MediaKind, destPath: String, maxPixels: UInt): Boolean =
        runCatching {
            val bmp = when (kind) {
                MediaKind.PHOTO -> decodeScaled(File(sourcePath), maxPixels.toInt())
                MediaKind.VIDEO -> MediaMetadataRetriever().use { r ->
                    r.setDataSource(sourcePath)
                    frame(r, maxPixels.toInt())
                }
            } ?: return false
            writeJpeg(bmp, destPath)
        }.onFailure { Log.w(TAG, "thumbnail $sourcePath", it) }.getOrDefault(false)

    override fun renderRemoteVideoThumbnail(request: HttpRequest, destPath: String, maxPixels: UInt): Boolean =
        runCatching {
            MediaMetadataRetriever().use { r ->
                // Streams with HTTP range requests; only the moov box and one frame are fetched.
                r.setDataSource(request.url, request.headers)
                val bmp = frame(r, maxPixels.toInt()) ?: return false
                writeJpeg(bmp, destPath)
            }
        }.onFailure { Log.w(TAG, "remote video thumbnail", it) }.getOrDefault(false)

    override fun log(message: String) {
        Log.i(TAG, message)
    }

    private fun decodeScaled(file: File, max: Int): Bitmap =
        ImageDecoder.decodeBitmap(ImageDecoder.createSource(file)) { decoder, info, _ ->
            val (w, h) = info.size.width to info.size.height
            val scale = max.toFloat() / maxOf(w, h)
            if (scale < 1f) decoder.setTargetSize((w * scale).toInt().coerceAtLeast(1), (h * scale).toInt().coerceAtLeast(1))
            decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
        }

    private fun frame(r: MediaMetadataRetriever, max: Int): Bitmap? {
        val w = r.extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_WIDTH)?.toIntOrNull() ?: max
        val h = r.extractMetadata(MediaMetadataRetriever.METADATA_KEY_VIDEO_HEIGHT)?.toIntOrNull() ?: max
        val scale = (max.toFloat() / maxOf(w, h)).coerceAtMost(1f)
        return r.getScaledFrameAtTime(
            1_000_000,
            MediaMetadataRetriever.OPTION_CLOSEST_SYNC,
            (w * scale).toInt().coerceAtLeast(1),
            (h * scale).toInt().coerceAtLeast(1),
        ) ?: r.frameAtTime
    }

    private fun writeJpeg(bmp: Bitmap, dest: String): Boolean {
        val tmp = File("$dest.tmp")
        tmp.outputStream().use { bmp.compress(Bitmap.CompressFormat.JPEG, 80, it) }
        return tmp.renameTo(File(dest))
    }

    companion object {
        private const val TAG = "PikPakCore"
    }
}
