package app.pikpakphotos.ui

import androidx.annotation.OptIn
import androidx.compose.animation.core.Animatable
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.viewinterop.AndroidView
import androidx.media3.common.MediaItem
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.ui.PlayerView
import kotlinx.coroutines.launch
import java.io.File

private const val FADE_MS = 300

/**
 * Muted one-shot playback over the still. Each change of [playToken] (above 0) restarts the clip from the
 * start; at the end it fades back to the still. The player exists only while [file] is non-null.
 */
@OptIn(UnstableApi::class)
@Composable
fun MotionOverlay(file: File?, playToken: Int, onEnded: () -> Unit = {}) {
    if (file == null) return
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    val alpha = remember(file) { Animatable(0f) }
    val player = remember(file) {
        ExoPlayer.Builder(ctx).build().apply {
            volume = 0f
            repeatMode = Player.REPEAT_MODE_OFF
            setMediaItem(MediaItem.fromUri(android.net.Uri.fromFile(file)))
            prepare()
        }
    }
    val onEndedLatest by rememberUpdatedState(onEnded)
    DisposableEffect(player) {
        val listener = object : Player.Listener {
            override fun onRenderedFirstFrame() { scope.launch { alpha.snapTo(1f) } }
            override fun onPlaybackStateChanged(state: Int) {
                if (state == Player.STATE_ENDED) scope.launch {
                    alpha.animateTo(0f, androidx.compose.animation.core.tween(FADE_MS))
                    onEndedLatest()
                }
            }
        }
        player.addListener(listener)
        onDispose { player.removeListener(listener); player.release() }
    }
    LaunchedEffect(player, playToken) {
        if (playToken > 0) {
            player.seekTo(0)
            player.playWhenReady = true
        }
    }
    AndroidView(
        factory = {
            (android.view.LayoutInflater.from(it).inflate(app.pikpakphotos.R.layout.motion_player_view, null) as PlayerView).apply {
                isClickable = false
                isFocusable = false
                this.alpha = 0f
                this.player = player
            }
        },
        update = { it.alpha = alpha.value },
        modifier = Modifier.fillMaxSize(),
    )
}
