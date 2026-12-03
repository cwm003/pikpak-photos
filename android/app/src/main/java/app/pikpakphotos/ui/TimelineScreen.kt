package app.pikpakphotos.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.PlayCircle
import androidx.compose.material.icons.outlined.Cloud
import androidx.compose.material.icons.outlined.CloudDone
import androidx.compose.material.icons.outlined.CloudOff
import androidx.compose.material.icons.outlined.CloudUpload
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import app.pikpakphotos.core.Core
import app.pikpakphotos.data.DeviceMedia
import coil3.compose.AsyncImage
import coil3.request.ImageRequest
import java.io.File
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import uniffi.pikpak_core.Badge
import uniffi.pikpak_core.MediaKind
import uniffi.pikpak_core.TimelineItem

private sealed interface Cell {
    data class Header(val day: LocalDate) : Cell
    data class Media(val item: TimelineItem) : Cell
}

private fun group(items: List<TimelineItem>): List<Cell> {
    val zone = ZoneId.systemDefault()
    val out = ArrayList<Cell>(items.size + 64)
    var last: LocalDate? = null
    for (i in items) {
        val day = Instant.ofEpochSecond(i.takenAt).atZone(zone).toLocalDate()
        if (day != last) { out += Cell.Header(day); last = day }
        out += Cell.Media(i)
    }
    return out
}

@Composable
fun TimelineScreen(
    vm: AppViewModel,
    ui: UiState,
    grid: LazyGridState,
    returnTo: String?,
    onReturned: () -> Unit,
    onOpen: (TimelineItem) -> Unit,
) {
    val cells = remember(ui.items) { group(ui.items) }
    // Back from the viewer: if it was swiped to an item that is off screen, bring that item into view.
    LaunchedEffect(returnTo, cells) {
        val key = returnTo ?: return@LaunchedEffect
        val idx = cells.indexOfFirst { it is Cell.Media && it.item.key == key }
        if (idx >= 0 && grid.layoutInfo.visibleItemsInfo.none { it.index == idx }) grid.scrollToItem(idx)
        onReturned()
    }
    val nearEnd by remember {
        derivedStateOf { grid.layoutInfo.visibleItemsInfo.lastOrNull()?.index ?: 0 > cells.size - 120 }
    }
    LaunchedEffect(nearEnd, ui.items.size) { if (nearEnd && !ui.endReached) vm.loadMore() }

    Column(Modifier.fillMaxSize()) {
        ui.busy?.let {
            LinearProgressIndicator(Modifier.fillMaxWidth())
            Text(it, Modifier.padding(horizontal = 16.dp, vertical = 4.dp), style = MaterialTheme.typography.labelMedium)
        }
        if (ui.items.isEmpty()) {
            Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                Text("No photos yet", style = MaterialTheme.typography.bodyLarge)
            }
            return
        }
        val fmt = remember { DateTimeFormatter.ofLocalizedDate(FormatStyle.MEDIUM) }
        LazyVerticalGrid(
            columns = GridCells.Adaptive(96.dp),
            state = grid,
            modifier = Modifier.fillMaxSize(),
        ) {
            items(
                count = cells.size,
                key = { i -> when (val c = cells[i]) { is Cell.Header -> "h:${c.day}"; is Cell.Media -> c.item.key } },
                span = { i -> if (cells[i] is Cell.Header) GridItemSpan(maxLineSpan) else GridItemSpan(1) },
                contentType = { i -> if (cells[i] is Cell.Header) 0 else 1 },
            ) { i ->
                when (val c = cells[i]) {
                    is Cell.Header -> Text(
                        c.day.format(fmt),
                        Modifier.padding(start = 12.dp, top = 16.dp, bottom = 6.dp),
                        style = MaterialTheme.typography.titleSmall,
                    )
                    is Cell.Media -> MediaCell(c.item) { onOpen(c.item) }
                }
            }
        }
    }
}

@Composable
private fun MediaCell(item: TimelineItem, onClick: () -> Unit) {
    Box(
        Modifier.padding(1.dp).aspectRatio(1f).background(MaterialTheme.colorScheme.surfaceVariant).clickable(onClick = onClick),
    ) {
        Thumbnail(item, Modifier.fillMaxSize())
        if (item.kind == MediaKind.VIDEO) {
            Icon(Icons.Filled.PlayCircle, null, Modifier.align(Alignment.TopEnd).padding(4.dp).size(18.dp), tint = Color.White)
        }
        BadgeIcon(item.badge, Modifier.align(Alignment.BottomEnd).padding(4.dp))
    }
}

@Composable
fun Thumbnail(item: TimelineItem, modifier: Modifier, contentScale: ContentScale = ContentScale.Crop) {
    val ctx = LocalContext.current
    val local = item.localId
    if (local != null) {
        AsyncImage(
            model = ImageRequest.Builder(ctx).data(DeviceMedia.uriFor(local)).size(256).build(),
            contentDescription = item.fileName,
            contentScale = contentScale,
            modifier = modifier,
        )
        return
    }
    val path = item.remotePath ?: return
    val file by produceState<File?>(null, path) {
        value = runCatching { Core.get.remoteThumbnail(path) }.getOrNull()?.let(::File)
    }
    file?.let {
        AsyncImage(model = it, contentDescription = item.fileName, contentScale = contentScale, modifier = modifier)
    }
}

fun badgeIcon(b: Badge): Pair<ImageVector, Color> = when (b) {
    Badge.BACKED_UP -> Icons.Outlined.CloudDone to Color(0xFF2E7D32)
    Badge.NOT_BACKED_UP -> Icons.Outlined.CloudOff to Color(0xFF616161)
    Badge.UPLOADING -> Icons.Outlined.CloudUpload to Color(0xFF1F6FEB)
    Badge.FAILED -> Icons.Outlined.ErrorOutline to Color(0xFFC62828)
    Badge.CLOUD_ONLY -> Icons.Outlined.Cloud to Color(0xFF1F6FEB)
}

fun badgeLabel(b: Badge): String = when (b) {
    Badge.BACKED_UP -> "Backed up"
    Badge.NOT_BACKED_UP -> "Not backed up"
    Badge.UPLOADING -> "Uploading"
    Badge.FAILED -> "Backup failed"
    Badge.CLOUD_ONLY -> "In PikPak only"
}

@Composable
fun BadgeIcon(b: Badge, modifier: Modifier = Modifier) {
    val (icon, tint) = badgeIcon(b)
    Box(modifier.size(20.dp).clip(CircleShape).background(Color.White.copy(alpha = 0.9f)), contentAlignment = Alignment.Center) {
        Icon(icon, badgeLabel(b), Modifier.size(14.dp), tint = tint)
    }
}
