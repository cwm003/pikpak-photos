package app.pikpakphotos.ui

import android.Manifest
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Backup
import androidx.compose.material.icons.outlined.PhotoLibrary
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material3.Button
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import app.pikpakphotos.data.DeviceMedia
import coil3.ImageLoader
import coil3.compose.setSingletonImageLoaderFactory
import coil3.video.VideoFrameDecoder
import uniffi.pikpak_core.TimelineItem

class MainActivity : ComponentActivity() {
    private val vm: AppViewModel by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        setContent {
            setSingletonImageLoaderFactory { ctx ->
                ImageLoader.Builder(ctx).components { add(VideoFrameDecoder.Factory()) }.build()
            }
            PikPakTheme { AppRoot(vm) }
        }
    }
}

private val Brand = Color(0xFF1F6FEB)

@Composable
fun PikPakTheme(content: @Composable () -> Unit) {
    val scheme = if (isSystemInDarkTheme()) darkColorScheme(primary = Color(0xFF6CA4FF))
    else lightColorScheme(primary = Brand)
    MaterialTheme(colorScheme = scheme, content = content)
}

@Composable
fun AppRoot(vm: AppViewModel) {
    val ui by vm.ui.collectAsStateWithLifecycle()
    if (!ui.configured) {
        AccountScreen(vm)
        return
    }
    var tab by rememberSaveable { mutableIntStateOf(0) }
    var viewing by remember { mutableStateOf<Int?>(null) }
    // Item the viewer was showing when closed (it may have been swiped away from the tapped one).
    var returnTo by remember { mutableStateOf<String?>(null) }
    val snack = remember { SnackbarHostState() }
    LaunchedEffect(ui.message) {
        ui.message?.let { snack.showSnackbar(it); vm.consumeMessage() }
    }

    // Lives here, not in TimelineScreen, so the scroll position survives the viewer and tab switches.
    val grid = rememberLazyGridState()
    RemovalHost(vm, ui.removalChunk)
    var selection by remember { mutableStateOf(Selection()) }
    LaunchedEffect(ui.items) { if (selection.keys.isNotEmpty()) selection = selection.prune(ui.items) }
    val selectedItems = remember(selection.keys, ui.items) { ui.items.filter { it.key in selection.keys } }

    TransferHost(vm)
    viewing?.let { index ->
        ViewerScreen(vm, ui.items, index, onClose = { last ->
            viewing = null
            returnTo = ui.items.getOrNull(last)?.key
        })
        return
    }

    Scaffold(
        snackbarHost = { SnackbarHost(snack) },
        bottomBar = {
            if (tab == 0 && selection.keys.isNotEmpty()) {
                SelectionBar(vm, selectedItems) { selection = Selection() }
                return@Scaffold
            }
            NavigationBar {
                NavigationBarItem(tab == 0, { tab = 0 }, { Icon(Icons.Outlined.PhotoLibrary, null) }, label = { Text("Photos") })
                NavigationBarItem(tab == 1, { tab = 1 }, { Icon(Icons.Outlined.Backup, null) }, label = { Text("Backup") })
                NavigationBarItem(tab == 2, { tab = 2 }, { Icon(Icons.Outlined.Settings, null) }, label = { Text("Settings") })
            }
        },
    ) { pad ->
        Column(Modifier.padding(pad).fillMaxSize()) {
            if (!ui.hasMediaPermission) PermissionBanner(vm)
            when (tab) {
                0 -> TimelineScreen(vm, ui, grid, returnTo, { returnTo = null }, selection, { f -> selection = f(selection) }) { item: TimelineItem -> viewing = ui.items.indexOf(item) }
                1 -> BackupScreen(vm, ui)
                else -> SettingsScreen(vm, ui)
            }
        }
    }
}

@Composable
private fun PermissionBanner(vm: AppViewModel) {
    val launcher = rememberLauncherForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) {
        vm.onPermissionResult()
    }
    Column(
        Modifier.padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
        horizontalAlignment = Alignment.Start,
    ) {
        Text("Allow access to photos and videos so they can be backed up.", style = MaterialTheme.typography.bodyMedium)
        Button(onClick = {
            launcher.launch(DeviceMedia.permissions() + Manifest.permission.POST_NOTIFICATIONS)
        }) { Text("Allow access") }
    }
}
