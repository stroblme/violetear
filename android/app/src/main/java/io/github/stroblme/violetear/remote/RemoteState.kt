package io.github.stroblme.violetear.remote

import io.github.stroblme.violetear.ffi.CameraEvent
import io.github.stroblme.violetear.ffi.Choice
import io.github.stroblme.violetear.ffi.Setting
import io.github.stroblme.violetear.photos

/** Where the session with the camera is. */
enum class Link { Down, Connecting, Up, Ending }

/** The [value] picked for the setting of [code], which shows as asked until the camera reports it. */
class Pick(val code: UShort, val value: Choice)

data class RemoteState(
    val link: Link = Link.Down,
    /** The camera remembered, or connected right now. */
    val camera: Kept? = null,
    /** The core's reason why there is no session where nobody ended it. */
    val broke: String? = null,
    /** The session was up before it ended, so the camera went away. */
    val dropped: Boolean = false,
    /** The settings as the camera describes them. */
    val settings: List<Setting> = emptyList(),
    /** What was picked and the camera has not reported yet, by the setting's code. */
    val picks: Map<UShort, Pick> = emptyMap(),
    /** The camera holds a point to focus at. */
    val holds: Boolean = false,
    /** The shots that could not land, whatever became of the session. */
    val waiting: CameraEvent.Waiting? = null,
    /** The session's newest photo, by its path in the library. */
    val newest: String? = null,
    /** The photos on the camera's card, while their screen shows. */
    val card: Card? = null,
    /** The fetch from the card, `null` while none is under way, or what a camera that went away left of one, which the next session goes on with. */
    val fetch: Fetch? = null,
    /** The camera is to be forgotten once it was asked about what is left to fetch from it. */
    val forgetting: Boolean = false,
    /** What the `Snackbar` says next. */
    val message: String? = null,
) {
    /** Why there is no session, and what comes of the fetch it left. */
    val why get() = broke?.let {
        if (fetch == null) it else "$it. ${photos(fetch.left)} still to fetch."
    }

    /** How the camera stands while it is connected, for the way to its screen. */
    val stands get() = if (link != Link.Up) null else fetch?.toString() ?: "Connected"

    /** The session is over and no shot waits, so nothing holds the app in the foreground. */
    val done get() = link == Link.Down && waiting == null

    /** The state once the session told [event]. */
    internal fun heard(event: CameraEvent): RemoteState = when (event) {
        is CameraEvent.Connected -> if (link == Link.Connecting) copy(link = Link.Up) else this
        is CameraEvent.Settings -> copy(
            settings = event.settings,
            // Taken, or no longer among the choices, as another lens can make it.
            picks = picks.filterValues { pick ->
                event.settings.any { it.code == pick.code && it.current != pick.value && pick.value in it.choices }
            },
        )
        is CameraEvent.Refused -> copy(picks = picks - event.code, message = event.why)
        CameraEvent.NoFocus -> copy(message = "No focus")
        is CameraEvent.Point -> copy(holds = event.holds)
        is CameraEvent.Landed -> copy(newest = event.rels.first())
        is CameraEvent.Waiting -> copy(waiting = event.takeIf { it.shots > 0u })
        is CameraEvent.Note -> copy(message = event.text)
        is CameraEvent.Ended -> copy(
            link = Link.Down,
            broke = event.why.takeIf { link != Link.Ending },
            dropped = link == Link.Up,
            card = null,
            settings = emptyList(),
            picks = emptyMap(),
            holds = false,
        )
        CameraEvent.Frame, CameraEvent.Stalled -> this
        CameraEvent.CardOpened -> copy(card = card?.let { Card(it.opened + 1) })
        is CameraEvent.CardListed -> copy(card = card?.run { copy(news = news + 1, end = event.end) })
        is CameraEvent.CardFailed -> copy(card = card?.run { copy(news = news + 1, problem = event.why) })
        is CameraEvent.Fetching -> when {
            // What was let go of with the camera is so, however far the session still gets with it.
            link == Link.Ending -> this
            event.done == event.of -> copy(fetch = null)
            else -> copy(fetch = Fetch(event.done.toInt(), event.of.toInt(), (event.bytes.toDouble() / event.size.toDouble()).toFloat(), event.seeking))
        }
        is CameraEvent.Preview, is CameraEvent.LargePreview -> this
    }

    /** What is lost as the camera is let go of now, as the title, the text and the button of the question about it. */
    internal fun lost(): Triple<String, String, String> {
        val fetched = fetch?.let { "${photos(it.left)} ${if (it.left == 1) "stays" else "stay"} on the camera's card." }
        val saved = waiting?.let { "This cannot be undone." }
        val text = listOfNotNull(saved, fetched).joinToString(" ")
        return if (waiting != null) Triple("Discard ${photos(waiting.shots.toInt())}?", text, "Discard") else Triple("Stop fetching?", text, "Stop")
    }

    /** Whether [value] picked for [setting] has to be asked of the camera, which it does not where it stands there and nothing asked before is still on its way. */
    internal fun asks(setting: Setting, value: Choice) = value != setting.current || setting.code in picks

    /** The state once [pick] was asked of the camera, in place of the one asked before for that setting. */
    internal fun picked(pick: Pick) = copy(picks = picks + (pick.code to pick))

    /** The state once the camera had its time for [pick], which goes back to what the camera says unless it was taken or another was picked since. */
    internal fun gaveUp(pick: Pick): RemoteState {
        val setting = settings.find { it.code == pick.code }
        if (picks[pick.code] !== pick || setting == null) return this
        return copy(
            picks = picks - pick.code,
            message = "The camera kept ${setting.name} at ${setting.current.label} instead of ${pick.value.label}",
        )
    }
}
