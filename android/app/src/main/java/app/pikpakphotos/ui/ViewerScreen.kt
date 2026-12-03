package app.pikpakphotos.ui

import android.app.Activity
import android.provider.MediaStore
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.IntentSenderRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.OptIn
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.ArrowBack
import androidx.compose.material.icons.outlined.CloudOff
import androidx.compose.material.icons.outlined.DeleteOutline
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import kotlinx.coroutines.launch
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.media3.common.MediaItem
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.DefaultDataSource
import androidx.media3.datasource.DefaultHttpDataSource
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.ProgressiveMediaSource
import androidx.media3.ui.PlayerView
import app.pikpakphotos.core.Core
import app.pikpakphotos.data.DeviceMedia
import coil3.compose.AsyncImage
import java.io.File
import java.security.MessageDigest
import java.text.DateFormat
import java.util.Date
import uniffi.pikpak_core.Badge
import uniffi.pikpak_core.MediaKind
import uniffi.pikpak_core.TimelineItem

@Composable
fun ViewerScreen(vm: AppViewModel, items: List<TimelineItem>, start: Int, onClose: (lastIndex: Int) -> Unit) {
    if (items.isEmpty()) { onClose(start); return }
    val pager = rememberPagerState(initialPage = start.coerceIn(0, items.lastIndex)) { items.size }
    val close = { onClose(pager.currentPage) }
    BackHandler(onBack = close)
    val current = items.getOrNull(pager.currentPage) ?: return
    var confirmRemote by remember { mutableStateOf(false) }

    val deleteLauncher = rememberLauncherForActivityResult(ActivityResultContracts.StartIntentSenderForResult()) { res ->
        if (res.resultCode == Activity.RESULT_OK) current.localId?.let { vm.confirmDeleted(listOf(it)); close() }
    }
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()

    Box(Modifier.fillMaxSize().background(Color.Black)) {
        HorizontalPager(state = pager, modifier = Modifier.fillMaxSize(), key = { items[it].key }) { page ->
            MediaPage(items[page], active = page == pager.currentPage)
        }
        Column(Modifier.fillMaxWidth().safeDrawingPadding()) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                IconButton(onClick = close) { Icon(Icons.AutoMirrored.Outlined.ArrowBack, "Back", tint = Color.White) }
                Column(Modifier.weight(1f)) {
                    Text(current.fileName, color = Color.White, maxLines = 1)
                    Text(
                        DateFormat.getDateTimeInstance().format(Date(current.takenAt * 1000)) + " · " + badgeLabel(current.badge),
                        color = Color.White.copy(alpha = 0.7f),
                    )
                }
                BadgeIcon(current.badge, Modifier.padding(12.dp))
            }
        }
        Row(
            Modifier.align(Alignment.BottomCenter).fillMaxWidth().safeDrawingPadding().padding(8.dp),
            horizontalArrangement = Arrangement.SpaceEvenly,
        ) {
            if (current.localId != null && current.badge == Badge.BACKED_UP) {
                TextButton(onClick = {
                    val id = current.localId!!
                    scope.launch {
                        if (vm.verifyForDelete(listOf(id)).isEmpty()) return@launch
                        val pi = MediaStore.createDeleteRequest(ctx.contentResolver, listOf(DeviceMedia.uriFor(id)))
                        deleteLauncher.launch(IntentSenderRequest.Builder(pi.intentSender).build())
                    }
                }) {
                    Icon(Icons.Outlined.DeleteOutline, null, tint = Color.White)
                    Text(" Remove from device", color = Color.White)
                }
            }
            if (current.remotePath != null && (current.badge == Badge.CLOUD_ONLY || current.badge == Badge.BACKED_UP)) {
                TextButton(onClick = { confirmRemote = true }) {
                    Icon(Icons.Outlined.CloudOff, null, tint = Color.White)
                    Text(" Delete from PikPak", color = Color.White)
                }
            }
        }
    }

    if (confirmRemote) {
        AlertDialog(
            onDismissRequest = { confirmRemote = false },
            title = { Text("Delete from PikPak?") },
            text = {
                Text(
                    "\"${current.fileName}\" will be deleted from PikPak." +
                        if (current.localId != null) " The copy on this phone stays and will not be uploaded again." else
                            " This is the only copy.",
                )
            },
            confirmButton = {
                TextButton(onClick = {
                    confirmRemote = false
                    vm.deleteFromPikPak(listOfNotNull(current.remotePath))
                    close()
                }) { Text("Delete") }
            },
            dismissButton = { TextButton(onClick = { confirmRemote = false }) { Text("Cancel") } },
        )
    }
}

@Composable
private fun MediaPage(item: TimelineItem, active: Boolean) {
    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        when {
            item.kind == MediaKind.VIDEO && active -> VideoPlayer(item)
            item.kind == MediaKind.VIDEO -> Thumbnail(item, Modifier.fillMaxSize(), ContentScale.Fit)
            item.localId != null -> AsyncImage(
                model = DeviceMedia.uriFor(item.localId!!),
                contentDescription = item.fileName,
                contentScale = ContentScale.Fit,
                modifier = Modifier.fillMaxSize(),
            )
            else -> RemotePhoto(item)
        }
    }
}

@Composable
private fun RemotePhoto(item: TimelineItem) {
    val ctx = LocalContext.current
    val path = item.remotePath ?: return
    val file by produceState<File?>(null, path) {
        val dir = File(ctx.cacheDir, "view").apply { mkdirs() }
        val ext = path.substringAfterLast('.', "bin")
        val f = File(dir, sha1(path) + "." + ext)
        if (!f.exists()) runCatching { Core.get.downloadRemote(path, f.absolutePath) }
        value = f.takeIf { it.exists() }
    }
    val f = file
    if (f == null) {
        Thumbnail(item, Modifier.fillMaxSize(), ContentScale.Fit)
        CircularProgressIndicator()
    } else {
        AsyncImage(model = f, contentDescription = item.fileName, contentScale = ContentScale.Fit, modifier = Modifier.fillMaxSize())
    }
}

@OptIn(UnstableApi::class)
@Composable
private fun VideoPlayer(item: TimelineItem) {
    val ctx = LocalContext.current
    val player = remember(item.key) {
        val exo = item.localId?.let {
            ExoPlayer.Builder(ctx).build().apply { setMediaItem(MediaItem.fromUri(DeviceMedia.uriFor(it))) }
        } ?: run {
            val req = Core.get.remoteRequest(item.remotePath!!)
            val http = DefaultHttpDataSource.Factory().setDefaultRequestProperties(req.headers).setAllowCrossProtocolRedirects(true)
            ExoPlayer.Builder(ctx).build().apply {
                setMediaSource(ProgressiveMediaSource.Factory(DefaultDataSource.Factory(ctx, http)).createMediaSource(MediaItem.fromUri(req.url)))
            }
        }
        exo.apply { prepare(); playWhenReady = true }
    }
    DisposableEffect(player) { onDispose { player.release() } }
    AndroidView(factory = { PlayerView(it).apply { this.player = player } }, modifier = Modifier.fillMaxSize())
}

private fun sha1(s: String): String =
    MessageDigest.getInstance("SHA-1").digest(s.toByteArray()).joinToString("") { "%02x".format(it) }
