package app.pikpakphotos.ui

import android.app.Activity
import android.provider.MediaStore
import android.text.format.Formatter
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.IntentSenderRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.Folder
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import app.pikpakphotos.data.DeviceMedia
import kotlinx.coroutines.launch
import uniffi.pikpak_core.RemoteEntry

@Composable
fun BackupScreen(vm: AppViewModel, ui: UiState) {
    val ctx = LocalContext.current
    val progress by vm.backup.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()
    val s = ui.status
    var editing by remember { mutableStateOf<FolderRow?>(null) }
    var browsing by remember { mutableStateOf(false) }
    var confirmFree by remember { mutableStateOf<Pair<List<String>, ULong>?>(null) }

    // Free up space: system delete dialog, in chunks to stay under binder limits.
    val pending = remember { mutableStateListOf<List<String>>() }
    val deleteLauncher = rememberLauncherForActivityResult(ActivityResultContracts.StartIntentSenderForResult()) { res ->
        val chunk = pending.removeFirstOrNull()
        if (res.resultCode == Activity.RESULT_OK && chunk != null) vm.confirmDeleted(chunk)
        if (res.resultCode != Activity.RESULT_OK) pending.clear()
    }
    LaunchedEffect(pending.size) {
        pending.firstOrNull()?.let { chunk ->
            val pi = MediaStore.createDeleteRequest(ctx.contentResolver, chunk.map(DeviceMedia::uriFor))
            deleteLauncher.launch(IntentSenderRequest.Builder(pi.intentSender).build())
        }
    }

    LazyColumn(Modifier.fillMaxSize(), contentPadding = androidx.compose.foundation.layout.PaddingValues(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)) {
        item {
            Card(Modifier.fillMaxWidth()) {
                Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text("Backup", style = MaterialTheme.typography.titleMedium)
                    if (s != null) {
                        Text("${s.backedUp} backed up · ${s.pending} waiting (${Formatter.formatShortFileSize(ctx, s.pendingBytes.toLong())})")
                        if (s.failed > 0u) {
                            Text("${s.failed} failed. Tap Back up now to try again.", color = MaterialTheme.colorScheme.error)
                            s.failures.forEach { f ->
                                Text("${f.fileName}: ${f.error}", style = MaterialTheme.typography.bodySmall)
                            }
                        }
                    }
                    if (progress.running) {
                        LinearProgressIndicator(Modifier.fillMaxWidth())
                        Text(listOfNotNull(progress.message, progress.current).joinToString(": "), style = MaterialTheme.typography.bodySmall)
                        Text("${progress.uploaded} uploaded this run", style = MaterialTheme.typography.bodySmall)
                    } else progress.message?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
                    Button(onClick = vm::backupNow, enabled = !progress.running) { Text("Back up now") }
                }
            }
        }
        item {
            Card(Modifier.fillMaxWidth()) {
                Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text("Free up space", style = MaterialTheme.typography.titleMedium)
                    val bytes = s?.freeableBytes ?: 0u
                    Text(
                        if (bytes > 0u) "Remove ${s?.freeableCount} items already safe in PikPak from this phone. " +
                            "Frees ${Formatter.formatShortFileSize(ctx, bytes.toLong())}."
                        else "Nothing to free yet.",
                    )
                    OutlinedButton(enabled = bytes > 0u, onClick = {
                        scope.launch { vm.cleanupPlan()?.takeIf { it.localIds.isNotEmpty() }?.let { confirmFree = it.localIds to it.totalBytes } }
                    }) { Text("Free up space") }
                }
            }
        }
        item { Text("Device folders", style = MaterialTheme.typography.titleMedium) }
        item {
            Text(
                "Each enabled folder goes to PikPak / ${ui.settings?.rootName ?: "…"} / <name>.",
                style = MaterialTheme.typography.bodySmall,
            )
        }
        items(ui.folders, key = { it.device.id }) { row ->
            ListItem(
                headlineContent = { Text(row.device.name) },
                supportingContent = {
                    Text("${row.device.count} items" + (row.backup?.let { " → ${it.remoteName}" } ?: ""))
                },
                trailingContent = {
                    Switch(checked = row.backup?.enabled == true, onCheckedChange = { on ->
                        vm.setFolder(row, on, row.backup?.remoteName ?: row.device.name)
                    })
                },
                modifier = Modifier.clickable { editing = row },
            )
        }
        item { HorizontalDivider() }
        item { Text("PikPak library", style = MaterialTheme.typography.titleMedium) }
        item {
            Text(
                "Folders already in PikPak (e.g. your Google Takeout) shown in Photos. Your backup folder is always included.",
                style = MaterialTheme.typography.bodySmall,
            )
        }
        items(ui.scanRoots, key = { it.path }) { r ->
            ListItem(
                headlineContent = { Text(r.path) },
                leadingContent = { Icon(Icons.Outlined.Folder, null) },
                trailingContent = { IconButton(onClick = { vm.removeScanRoot(r.path) }) { Icon(Icons.Outlined.Close, "Remove") } },
            )
        }
        item {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedButton(onClick = { browsing = true }) { Text("Add PikPak folder") }
                OutlinedButton(onClick = vm::rescanPikPak, enabled = ui.busy == null) { Text("Rescan") }
            }
        }
    }

    editing?.let { row ->
        var name by remember(row) { mutableStateOf(row.backup?.remoteName ?: row.device.name) }
        AlertDialog(
            onDismissRequest = { editing = null },
            title = { Text(row.device.name) },
            text = {
                Column {
                    Text("Name of the folder in PikPak:")
                    OutlinedTextField(name, { name = it }, singleLine = true)
                }
            },
            confirmButton = { TextButton(onClick = { vm.setFolder(row, true, name); editing = null }) { Text("Back up") } },
            dismissButton = { TextButton(onClick = { editing = null }) { Text("Cancel") } },
        )
    }

    confirmFree?.let { (ids, bytes) ->
        AlertDialog(
            onDismissRequest = { confirmFree = null },
            title = { Text("Free up ${Formatter.formatShortFileSize(ctx, bytes.toLong())}?") },
            text = {
                Text(
                    "${ids.size} photos and videos are verified in PikPak and will be removed from this phone. " +
                        "Android will ask you to confirm. They stay in PikPak and in Photos.",
                )
            },
            confirmButton = {
                TextButton(onClick = {
                    confirmFree = null
                    pending.clear()
                    pending.addAll(ids.chunked(300))
                }) { Text("Continue") }
            },
            dismissButton = { TextButton(onClick = { confirmFree = null }) { Text("Cancel") } },
        )
    }

    if (browsing) RemoteFolderPicker(vm, onPick = { vm.addScanRoot(it); browsing = false }, onDismiss = { browsing = false })
}

@Composable
private fun RemoteFolderPicker(vm: AppViewModel, onPick: (String) -> Unit, onDismiss: () -> Unit) {
    var path by remember { mutableStateOf("/") }
    var entries by remember { mutableStateOf<List<RemoteEntry>?>(null) }
    LaunchedEffect(path) { entries = null; entries = vm.listRemote(path).filter { it.isDir } }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(path) },
        text = {
            Column(Modifier.heightIn(max = 420.dp)) {
                if (path != "/") {
                    ListItem(headlineContent = { Text("..") }, modifier = Modifier.clickable {
                        path = path.substringBeforeLast('/').ifEmpty { "/" }
                    })
                }
                val list = entries
                if (list == null) LinearProgressIndicator(Modifier.fillMaxWidth())
                else LazyColumn {
                    items(list, key = { it.path }) { e ->
                        ListItem(
                            headlineContent = { Text(e.name) },
                            leadingContent = { Icon(Icons.Outlined.Folder, null) },
                            modifier = Modifier.clickable { path = e.path },
                        )
                    }
                }
            }
        },
        confirmButton = { TextButton(enabled = path != "/", onClick = { onPick(path) }) { Text("Use this folder") } },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Cancel") } },
    )
}
