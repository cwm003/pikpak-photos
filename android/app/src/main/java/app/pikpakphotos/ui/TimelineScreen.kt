package app.pikpakphotos.ui

import android.app.Activity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.IntentSenderRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.border
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.outlined.DeleteOutline
import androidx.compose.material.icons.outlined.Download
import androidx.compose.material.icons.outlined.Share
import androidx.compose.material.icons.outlined.RadioButtonUnchecked
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.IconButton
import androidx.compose.material3.TextButton
import androidx.compose.material3.Surface
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.material.icons.outlined.CloudOff
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.pointerInput
import android.provider.MediaStore
import kotlinx.coroutines.launch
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
import androidx.compose.material.icons.filled.MotionPhotosOn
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
    selection: Selection,
    updateSelection: ((Selection) -> Selection) -> Unit,
    onOpen: (TimelineItem) -> Unit,
) {
    val cells = remember(ui.items) { group(ui.items) }
    val zone = remember { ZoneId.systemDefault() }
    val selecting = selection.keys.isNotEmpty()
    val scope = rememberCoroutineScope()
    BackHandler(enabled = selecting) { updateSelection { Selection() } }
    // Cell index -> index into ui.items (-1 for day headers), for mapping touch positions to items.
    val cellToItem = remember(cells) {
        var n = 0
        IntArray(cells.size) { if (cells[it] is Cell.Media) n++ else -1 }
    }
    val dayKeys = remember(ui.items) {
        ui.items.groupBy({ Instant.ofEpochSecond(it.takenAt).atZone(zone).toLocalDate() }, { it.key })
    }
    val itemsNow by rememberUpdatedState(ui.items)
    val cellToItemNow by rememberUpdatedState(cellToItem)
    var dragPos by remember { mutableStateOf<Offset?>(null) }
    var dragging by remember { mutableStateOf(false) }
    fun hit(p: Offset): Int? {
        val info = grid.layoutInfo.visibleItemsInfo.firstOrNull {
            p.x >= it.offset.x && p.x < it.offset.x + it.size.width && p.y >= it.offset.y && p.y < it.offset.y + it.size.height
        } ?: return null
        return cellToItemNow.getOrNull(info.index)?.takeIf { it >= 0 }
    }
    val edge = with(androidx.compose.ui.platform.LocalDensity.current) { 60.dp.toPx() }
    val step = with(androidx.compose.ui.platform.LocalDensity.current) { 14.dp.toPx() }
    // Auto-scroll while the finger is held near the top or bottom edge during a drag-select.
    LaunchedEffect(dragPos != null) {
        while (dragPos != null) {
            val p = dragPos ?: break
            val h = grid.layoutInfo.viewportSize.height
            if (p.y < edge) grid.scrollBy(-step) else if (p.y > h - edge) grid.scrollBy(step)
            hit(p)?.let { i -> updateSelection { it.dragTo(i, itemsNow) } }
            withFrameNanos { }
        }
    }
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
        if (selecting) {
            Row(Modifier.fillMaxWidth().padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                IconButton(onClick = { updateSelection { Selection() } }) { Icon(Icons.Filled.Close, "Cancel selection") }
                Text("${selection.keys.size} selected", style = MaterialTheme.typography.titleMedium)
            }
        }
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
            modifier = Modifier.fillMaxSize().pointerInput(Unit) {
                detectDragGesturesAfterLongPress(
                    onDragStart = { pos ->
                        val i = hit(pos)
                        dragging = i != null
                        if (i != null) { updateSelection { it.beginDrag(i, itemsNow) }; dragPos = pos }
                    },
                    onDrag = { change, _ ->
                        change.consume()
                        if (dragging) dragPos = change.position
                    },
                    onDragEnd = { dragging = false; dragPos = null },
                    onDragCancel = { dragging = false; dragPos = null },
                )
            },
        ) {
            items(
                count = cells.size,
                key = { i -> when (val c = cells[i]) { is Cell.Header -> "h:${c.day}"; is Cell.Media -> c.item.key } },
                span = { i -> if (cells[i] is Cell.Header) GridItemSpan(maxLineSpan) else GridItemSpan(1) },
                contentType = { i -> if (cells[i] is Cell.Header) 0 else 1 },
            ) { i ->
                when (val c = cells[i]) {
                    is Cell.Header -> Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                        Text(
                            c.day.format(fmt),
                            Modifier.weight(1f).padding(start = 12.dp, top = 16.dp, bottom = 6.dp),
                            style = MaterialTheme.typography.titleSmall,
                        )
                        if (selecting) {
                            val keys = dayKeys[c.day].orEmpty()
                            val all = keys.isNotEmpty() && selection.keys.containsAll(keys)
                            IconButton(onClick = {
                                scope.launch {
                                    vm.loadThroughDay(c.day, zone)
                                    updateSelection { it.toggleDay(c.day, vm.ui.value.items, zone) }
                                }
                            }) {
                                Icon(
                                    if (all) Icons.Filled.CheckCircle else Icons.Outlined.RadioButtonUnchecked,
                                    if (all) "Deselect day" else "Select day",
                                    tint = if (all) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                        }
                    }
                    is Cell.Media -> MediaCell(c.item, selecting, c.item.key in selection.keys) {
                        if (selecting) updateSelection { it.toggle(c.item.key) } else onOpen(c.item)
                    }
                }
            }
        }
    }
}

@Composable
private fun MediaCell(item: TimelineItem, selecting: Boolean, selected: Boolean, onClick: () -> Unit) {
    Box(
        Modifier.padding(1.dp).aspectRatio(1f).background(MaterialTheme.colorScheme.surfaceVariant).clickable(onClick = onClick),
    ) {
        Thumbnail(item, Modifier.fillMaxSize())
        if (item.kind == MediaKind.VIDEO) {
            Icon(Icons.Filled.PlayCircle, null, Modifier.align(Alignment.TopEnd).padding(4.dp).size(18.dp), tint = Color.White)
        }
        if (item.motion && item.kind != MediaKind.VIDEO) {
            Icon(Icons.Filled.MotionPhotosOn, null, Modifier.align(Alignment.TopEnd).padding(4.dp).size(18.dp), tint = Color.White)
        }
        BadgeIcon(item.badge, Modifier.align(Alignment.BottomEnd).padding(4.dp))
        if (selected) Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.25f)))
        if (selecting) {
            Icon(
                if (selected) Icons.Filled.CheckCircle else Icons.Outlined.RadioButtonUnchecked,
                if (selected) "Selected" else "Not selected",
                Modifier.align(Alignment.TopStart).padding(4.dp).size(22.dp),
                tint = if (selected) MaterialTheme.colorScheme.primary else Color.White,
            )
        }
    }
}

/** Bottom bar in selection mode. */
@Composable
fun SelectionBar(vm: AppViewModel, items: List<TimelineItem>, clear: () -> Unit) {
    val scope = rememberCoroutineScope()
    val c = remember(items) { counts(items) }
    var confirmDelete by remember { mutableStateOf(false) }

    Surface(tonalElevation = 3.dp) {
        Row(Modifier.fillMaxWidth().navigationBarsPadding().padding(vertical = 4.dp), horizontalArrangement = Arrangement.SpaceEvenly) {
            BarButton(Icons.Outlined.DeleteOutline, "Remove from device", c.removable.size) {
                scope.launch {
                    val verified = vm.removeFromDevice(items)
                    clear()
                    vm.startRemoval(verified)
                }
            }
            BarButton(Icons.Outlined.CloudOff, "Delete from PikPak", c.deletable.size) { confirmDelete = true }
            BarButton(Icons.Outlined.Download, "Save", c.savable.size) {
                vm.saveItems(c.savable)
                clear()
            }
            BarButton(Icons.Outlined.Share, "Share", c.shareable.size) {
                vm.shareItems(c.shareable)
                clear()
            }
        }
    }

    if (confirmDelete) {
        AlertDialog(
            onDismissRequest = { confirmDelete = false },
            title = { Text("Delete ${c.deletable.size} items from PikPak?") },
            text = {
                Text(
                    buildList {
                        if (c.onlyCopy > 0) add("${c.onlyCopy} are the only copy.")
                        if (c.phoneCopyStays > 0) add("${c.phoneCopyStays} stay on this phone and won't be backed up again.")
                    }.joinToString("\n"),
                )
            },
            confirmButton = {
                TextButton(onClick = {
                    confirmDelete = false
                    vm.deleteFromPikPak(c.deletable)
                    clear()
                }) { Text("Delete") }
            },
            dismissButton = { TextButton(onClick = { confirmDelete = false }) { Text("Cancel") } },
        )
    }
}

@Composable
private fun BarButton(icon: ImageVector, label: String, count: Int, enabled: Boolean = true, onClick: () -> Unit) {
    val on = enabled && count > 0
    TextButton(onClick = onClick, enabled = on) {
        Column(horizontalAlignment = Alignment.CenterHorizontally) {
            Icon(icon, null)
            Text("$label ($count)", style = MaterialTheme.typography.labelSmall, maxLines = 2, textAlign = androidx.compose.ui.text.style.TextAlign.Center)
        }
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

/**
 * Shows the system delete dialogs for the ViewModel's removal queue. Composed for the whole app session
 * (not with the selection bar), so a dialog result is never lost when the selection empties.
 */
@Composable
fun RemovalHost(vm: AppViewModel, chunk: List<String>?) {
    val ctx = LocalContext.current
    val launcher = rememberLauncherForActivityResult(ActivityResultContracts.StartIntentSenderForResult()) { res ->
        vm.onRemovalResult(res.resultCode == Activity.RESULT_OK)
    }
    // Survives recreation so a dialog that is already showing is not launched a second time.
    var launched by rememberSaveable { mutableIntStateOf(0) }
    LaunchedEffect(chunk) {
        if (chunk == null) { launched = 0; return@LaunchedEffect }
        if (launched == chunk.hashCode()) return@LaunchedEffect
        launched = chunk.hashCode()
        val pi = MediaStore.createDeleteRequest(ctx.contentResolver, chunk.map(DeviceMedia::uriFor))
        launcher.launch(IntentSenderRequest.Builder(pi.intentSender).build())
    }
}
