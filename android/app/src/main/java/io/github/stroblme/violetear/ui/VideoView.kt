package io.github.stroblme.violetear.ui

import android.text.format.DateUtils
import androidx.compose.foundation.AndroidEmbeddedExternalSurface
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.keepScreenOn
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import io.github.stroblme.violetear.Player
import io.github.stroblme.violetear.R
import kotlin.math.roundToInt
import kotlinx.coroutines.delay

/**
 * [player]'s frames where a picture [ratio] times as wide as high lies fitted, cut to it where they
 * are wider or higher. What lies below shows until the first one, and the player is open for as long
 * as this and the app are in front.
 */
@Composable
fun Frames(player: Player, ratio: Float) {
    LifecycleResumeEffect(player) {
        player.open()
        onPauseOrDispose { player.close() }
    }
    Box(Modifier.aspectRatio(ratio).clipToBounds().then(if (player.playing) Modifier.keepScreenOn() else Modifier)) {
        // A view of the window's own and no surface behind it, so it moves, zooms and shows through as a picture does.
        AndroidEmbeddedExternalSurface(
            Modifier.fillMaxSize().graphicsLayer {
                val wider = (player.ratio ?: ratio) / ratio
                scaleX = maxOf(1f, wider)
                scaleY = maxOf(1f, 1 / wider)
            },
            isOpaque = false,
        ) {
            onSurface { surface, _, _ ->
                player.show(surface)
                surface.onDestroyed { player.show(null) }
            }
        }
    }
}

/** How often the bar follows a video that plays, in milliseconds. */
private const val TICK = 100L

/** The time gone, a thin bar to seek with, the whole time and the sound of [player], which is `null` until its video is in front. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SeekBar(player: Player?, muted: Boolean) {
    LaunchedEffect(player, player?.playing) {
        while (player?.playing == true) {
            player.tick()
            delay(TICK)
        }
    }
    val (at, length) = (player?.at ?: 0) to (player?.length ?: 0)
    Surface(color = Shade, contentColor = MaterialTheme.colorScheme.onSurface, modifier = Modifier.fillMaxWidth()) {
        Row(Modifier.padding(start = Gutter, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Time(at)
            Slider(
                value = at.toFloat(),
                onValueChange = { player?.drag(it.roundToInt()) },
                onValueChangeFinished = { player?.drop() },
                valueRange = 0f..maxOf(length, 1).toFloat(),
                enabled = length > 0,
                modifier = Modifier.weight(1f).padding(horizontal = 8.dp).semantics {
                    contentDescription = "Seek"
                    stateDescription = time(at)
                },
                thumb = { Box(Modifier.size(12.dp).background(MaterialTheme.colorScheme.primary, CircleShape)) },
                track = {
                    SliderDefaults.Track(it, Modifier.height(2.dp), thumbTrackGapSize = 0.dp, drawStopIndicator = null)
                },
            )
            Time(length)
            Action(
                if (muted) R.drawable.ic_volume_off else R.drawable.ic_volume,
                if (muted) "Unmute" else "Mute",
                enabled = player?.audible == true,
            ) { player?.mute(!muted) }
        }
    }
}

/** Digits of one width, so the bar beside them stays where it is. */
@Composable
private fun Time(ms: Int) = Text(time(ms), style = MaterialTheme.typography.labelMedium.copy(fontFeatureSettings = "tnum"))

private fun time(ms: Int): String = DateUtils.formatElapsedTime(ms / 1000L)
