package app.pikpakphotos.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import java.util.Locale

/** Save/Share progress with Cancel, the large-share confirmation, and the system share sheet. Shown over the timeline and the viewer. */
@Composable
fun TransferHost(vm: AppViewModel) {
    val ctx = LocalContext.current
    val transfer by vm.transfer.collectAsStateWithLifecycle()
    val confirm by vm.shareConfirm.collectAsStateWithLifecycle()
    val intent by vm.shareIntent.collectAsStateWithLifecycle()

    LaunchedEffect(intent) {
        intent?.let { ctx.startActivity(it); vm.consumeShareIntent() }
    }

    transfer?.let { t ->
        val done by t.batch.done.collectAsStateWithLifecycle()
        val total by t.batch.total.collectAsStateWithLifecycle()
        AlertDialog(
            onDismissRequest = {},
            title = { Text(t.title) },
            text = {
                Column {
                    Text("$done of $total")
                    LinearProgressIndicator(progress = { if (total == 0) 0f else done.toFloat() / total }, modifier = Modifier.padding(top = 12.dp))
                }
            },
            confirmButton = { TextButton(onClick = { t.batch.cancel() }) { Text("Cancel") } },
        )
    }

    confirm?.let { c ->
        AlertDialog(
            onDismissRequest = vm::dismissShareConfirm,
            title = { Text("Download ${String.format(Locale.US, "%.1f", c.bytes / (1024.0 * 1024 * 1024))} GB to share?") },
            text = { Text("These items will be downloaded from PikPak before sharing.") },
            confirmButton = { TextButton(onClick = vm::confirmShare) { Text("Download") } },
            dismissButton = { TextButton(onClick = vm::dismissShareConfirm) { Text("Cancel") } },
        )
    }
}
