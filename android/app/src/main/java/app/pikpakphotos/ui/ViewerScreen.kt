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
import androidx.compose.material.icons.filled.MotionPhotosOff
import androidx.compose.material.icons.filled.MotionPhotosOn
import androidx.compose.material.icons.outlined.CloudOff
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.withContext
import androidx.compose.material.icons.outlined.DeleteOutline
import androidx.compose.material.icons.outlined.Download
import androidx.compose.material.icons.outlined.Share
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.key
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.snapshotFlow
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
import java.io.File
import app.pikpakphotos.core.Core
import app.pikpakphotos.data.DeviceMedia
import me.saket.telephoto.zoomable.DoubleClickToZoomListener
import me.saket.telephoto.zoomable.DynamicZoomSpec
import me.saket.telephoto.zoomable.ZoomSpec
import me.saket.telephoto.zoomable.coil3.ZoomableAsyncImage
import me.saket.telephoto.zoomable.rememberZoomableImageState
import me.saket.telephoto.zoomable.rememberZoomableState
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
    var zoomed by remember { mutableStateOf(false) }
    LaunchedEffect(pager.currentPage) { zoomed = false }

    val deleteLauncher = rememberLauncherForActivityResult(ActivityResultContracts.StartIntentSenderForResult()) { res ->
        if (res.resultCode == Activity.RESULT_OK) current.localId?.let { vm.confirmDeleted(listOf(it)); close() }
    }
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    val settings = vm.ui.collectAsStateWithLifecycle().value.settings
    val motionAutoplay = settings?.motionAutoplay ?: true

    Box(Modifier.fillMaxSize().background(Color.Black)) {
        HorizontalPager(
            state = pager,
            modifier = Modifier.fillMaxSize(),
            userScrollEnabled = !zoomed,
            key = { items[it].key },
        ) { page ->
            MediaPage(
                items[page],
                active = page == pager.currentPage,
                autoplay = motionAutoplay,
                onZoomChanged = { if (page == pager.currentPage) zoomed = it },
            )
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
                if (current.kind != MediaKind.VIDEO) {
                    IconButton(onClick = { settings?.let { vm.saveSettings(it.copy(motionAutoplay = !motionAutoplay)) } }) {
                        Icon(
                            if (motionAutoplay) Icons.Filled.MotionPhotosOn else Icons.Filled.MotionPhotosOff,
                            if (motionAutoplay) "Motion on" else "Motion off",
                            tint = Color.White,
                        )
                    }
                }
                if (current.badge == Badge.CLOUD_ONLY) {
                    IconButton(onClick = { vm.saveItems(listOf(current)) }) {
                        Icon(Icons.Outlined.Download, "Save to device", tint = Color.White)
                    }
                }
                IconButton(onClick = { vm.shareItems(listOf(current)) }) {
                    Icon(Icons.Outlined.Share, "Share", tint = Color.White)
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
private fun MediaPage(item: TimelineItem, active: Boolean, autoplay: Boolean, onZoomChanged: (Boolean) -> Unit) {
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    val motionPossible = item.kind != MediaKind.VIDEO &&
        (item.localId != null || (item.motion && item.remotePath != null))
    var motionFile by remember(item.key) { mutableStateOf<File?>(null) }
    var playToken by remember(item.key) { mutableIntStateOf(0) }
    var fetch by remember(item.key) { mutableStateOf<Job?>(null) }
    var playing by remember(item.key) { mutableStateOf(false) }
    var zoomedNow by remember(item.key) { mutableStateOf(false) }

    /** Plays once: now if the clip is on disk, otherwise when the single in-flight fetch finishes. */
    fun playMotion() {
        if (!motionPossible) return
        if (motionFile != null) { if (!zoomedNow) { playToken++; playing = true }; return }
        if (fetch?.isActive == true) return
        fetch = scope.launch {
            val f = withContext(Dispatchers.IO) { fetchMotion(ctx, item) }
            if (f != null) { motionFile = f; if (!zoomedNow) { playToken++; playing = true } }
        }
    }
    val playLatest by rememberUpdatedState(::playMotion)

    LaunchedEffect(item.key, active, autoplay) {
        if (active && autoplay) playLatest()
    }
    LaunchedEffect(active) { if (!active) { playing = false; fetch?.cancel() } }
    LaunchedEffect(autoplay) { if (!autoplay) fetch?.cancel() }
    val onZoom: (Boolean) -> Unit = { z ->
        zoomedNow = z
        if (z) playing = false
        onZoomChanged(z)
    }
    DisposableEffect(item.key) { onDispose { fetch?.cancel() } }

    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        when {
            item.kind == MediaKind.VIDEO && active -> VideoPlayer(item)
            item.kind == MediaKind.VIDEO -> Thumbnail(item, Modifier.fillMaxSize(), ContentScale.Fit)
            item.localId != null -> key(item.key) {
                ZoomablePhoto(DeviceMedia.uriFor(item.localId!!), onZoom, onLongPress = { if (active) playLatest() })
            }
            else -> RemotePhoto(item, onZoom, onLongPress = { if (active) playLatest() })
        }
        if (active && playing) MotionOverlay(motionFile, playToken, onEnded = { playing = false })
    }
}

/** Core call for the page's motion clip; null when the photo has none or the fetch failed. */
private suspend fun fetchMotion(ctx: android.content.Context, item: TimelineItem): File? {
    val path = item.localId?.let { id ->
        val pfd = DeviceMedia.openOriginal(ctx, id) ?: return null
        try {
            runCatching { Core.get.motionVideoFd(id, pfd.fd) }.getOrNull()
        } finally {
            runCatching { pfd.close() }
        }
    } ?: item.remotePath?.takeIf { item.motion }?.let { runCatching { Core.get.motionVideo(it) }.getOrNull() }
    return path?.let(::File)?.takeIf { it.exists() }
}

@Composable
private fun RemotePhoto(item: TimelineItem, onZoomChanged: (Boolean) -> Unit, onLongPress: () -> Unit) {
    val path = item.remotePath ?: return
    val file by produceState<File?>(null, path) {
        value = runCatching { Core.get.remoteOriginal(path) }.getOrNull()?.let(::File)?.takeIf { it.exists() }
    }
    val f = file
    if (f == null) {
        Thumbnail(item, Modifier.fillMaxSize(), ContentScale.Fit)
        CircularProgressIndicator()
    } else {
        key(item.key) { ZoomablePhoto(f, onZoomChanged, onLongPress) }
    }
}

private const val MAX_ZOOM = 5f
private const val DOUBLE_TAP_ZOOM = 2.5f

/** Zoom limits are relative to the fitted size (not the pixel size), so 1x always means "fit". */
private val fitRelativeZoomSpec = DynamicZoomSpec { inputs ->
    val fit = inputs.scaledContentBounds.size.maxDimension / inputs.unscaledContentSize.maxDimension
    ZoomSpec(maxZoomFactor = MAX_ZOOM * fit)
}

/** Fit to 2.5x at the tapped point, and back to fit when already zoomed. */
private val toggleFitAndDoubleTapZoom = DoubleClickToZoomListener { state, centroid ->
    if ((state.zoomFraction ?: 0f) > ZOOMED_FRACTION) {
        state.resetZoom()
    } else {
        state.zoomTo(state.zoomSpec.maximum.factor * (DOUBLE_TAP_ZOOM / MAX_ZOOM), centroid)
    }
}

private const val ZOOMED_FRACTION = 0.01f

@Composable
fun ZoomablePhoto(model: Any, onZoomChanged: (Boolean) -> Unit, onLongPress: () -> Unit) {
    val zoomable = rememberZoomableState(zoomSpec = fitRelativeZoomSpec)
    val imageState = rememberZoomableImageState(zoomable)
    val zoomed by remember(zoomable) { derivedStateOf { (zoomable.zoomFraction ?: 0f) > ZOOMED_FRACTION } }
    val onZoomChangedLatest by rememberUpdatedState(onZoomChanged)
    LaunchedEffect(zoomable) { snapshotFlow { zoomed }.collect { onZoomChangedLatest(it) } }
    DisposableEffect(zoomable) { onDispose { onZoomChangedLatest(false) } }
    ZoomableAsyncImage(
        model = model,
        contentDescription = null,
        state = imageState,
        modifier = Modifier.fillMaxSize(),
        onLongClick = { if (!zoomed) onLongPress() },
        onDoubleClick = toggleFitAndDoubleTapZoom,
    )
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
