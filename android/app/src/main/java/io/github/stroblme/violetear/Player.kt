package io.github.stroblme.violetear

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.media.MediaPlayer
import android.view.Surface
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.File
import java.io.FileInputStream

/** The video that [length] bytes of [file] from [start] on are, all of it or a motion photo's clip behind its still. */
class Video(val file: File, val start: Long = 0, val length: Long = file.length())

/**
 * Android's own player of [video], drawing onto the surface it is [show]n on. It holds the file and
 * a decoder from [open] to [close], and the next [open] goes on from the same place. Unless it is
 * [muted] it takes the phone's sound while it plays, and pauses as the headphones go. One this phone
 * cannot play says so to [onFail] as it is asked to.
 */
class Player(
    private val context: Context,
    private val video: Video,
    private val muted: MutableState<Boolean>,
    private val loops: Boolean = false,
    private val onFail: () -> Unit,
) {
    /** It plays, or does as soon as it is ready. */
    var playing by mutableStateOf(false)
        private set

    /** Where it is, as of the last [tick], and how long it is, both in milliseconds and the latter 0 until it was read. */
    var at by mutableIntStateOf(0)
        private set
    var length by mutableIntStateOf(0)
        private set

    /** How many times as wide as high its frames are. */
    var ratio by mutableStateOf<Float?>(null)
        private set
    var audible by mutableStateOf(false)
        private set
    var failed by mutableStateOf(false)
        private set

    /** It left its first frame, so a tap pauses it or lets it go on. */
    val begun get() = playing || at > 0

    private var media: MediaPlayer? = null
    private var ready = false
    private var surface: Surface? = null

    private val audio = context.getSystemService(AudioManager::class.java)
    private val attributes = AudioAttributes.Builder()
        .setUsage(AudioAttributes.USAGE_MEDIA)
        .setContentType(AudioAttributes.CONTENT_TYPE_MOVIE)
        .build()

    // For a while, so music that played goes on after it.
    private val focus = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT)
        .setAudioAttributes(attributes)
        .setOnAudioFocusChangeListener { if (it < 0) pause() }
        .build()

    /** The headphones went, so what is heard would come out of the phone. */
    private val noisy = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            if (audible && !muted.value) pause()
        }
    }

    fun open() {
        context.registerReceiver(noisy, IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY))
        media = MediaPlayer().apply {
            setAudioAttributes(attributes)
            setSurface(surface)
            isLooping = loops
            setOnVideoSizeChangedListener { _, width, height -> if (height > 0) ratio = width.toFloat() / height }
            setOnPreparedListener {
                if (videoWidth == 0) return@setOnPreparedListener fail()
                ready = true
                this@Player.length = duration
                audible = trackInfo.any { it.trackType == MediaPlayer.TrackInfo.MEDIA_TRACK_TYPE_AUDIO }
                if (at > 0) seek(at)
                if (playing) go()
            }
            setOnCompletionListener {
                this@Player.pause()
                seek(0)
            }
            setOnInfoListener { _, what, _ ->
                if (what == MediaPlayer.MEDIA_INFO_VIDEO_NOT_PLAYING) fail()
                false
            }
            setOnErrorListener { _, _, _ ->
                fail()
                true
            }
        }
        runCatching {
            FileInputStream(video.file).use { media?.setDataSource(it.fd, video.start, video.length) }
            media?.prepareAsync()
        }.onFailure { fail() }
    }

    fun close() {
        context.unregisterReceiver(noisy)
        pause()
        ready = false
        media?.release()
        media = null
    }

    /** Draw onto [on] from now on, or onto nothing. */
    fun show(on: Surface?) {
        surface = on
        media?.setSurface(on)
        if (playing) go()
    }

    fun play() {
        if (failed) return onFail()
        playing = true
        if (length in 1..at) seek(0)
        go()
    }

    fun pause() {
        tick()
        playing = false
        hold()
        sound()
    }

    /** Go to [to] while a finger holds the bar, in silence until it is [drop]ped. */
    fun drag(to: Int) {
        hold()
        seek(to)
    }

    fun drop() {
        if (playing) go()
    }

    fun mute(on: Boolean) {
        muted.value = on
        sound()
    }

    /** Say where it is by now. */
    fun tick() {
        if (ready) at = media?.currentPosition ?: at
    }

    /** Start once there is something to start and to draw onto. */
    private fun go() {
        if (!ready || surface == null) return
        sound()
        media?.start()
    }

    private fun hold() {
        if (ready) media?.run { if (isPlaying) pause() }
    }

    private fun seek(to: Int) {
        at = to
        if (ready) media?.seekTo(to.toLong(), MediaPlayer.SEEK_CLOSEST)
    }

    /** Take the phone's sound while this one is heard and give it back after, and stay mute where Android refuses it, as in a call. */
    private fun sound() {
        if (!playing || !audible || muted.value) {
            audio.abandonAudioFocusRequest(focus)
        } else if (audio.requestAudioFocus(focus) != AudioManager.AUDIOFOCUS_REQUEST_GRANTED) {
            muted.value = true
        }
        val volume = if (muted.value) 0f else 1f
        media?.setVolume(volume, volume)
    }

    private fun fail() {
        failed = true
        if (playing) {
            pause()
            onFail()
        }
    }
}
