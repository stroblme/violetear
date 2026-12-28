package io.github.stroblme.violetear.ui

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.Settings
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import io.github.stroblme.violetear.R
import io.github.stroblme.violetear.ffi.Flag
import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.launch

/** Open this app's own page in the phone's settings, which holds its permissions. */
fun Context.openAppPage() = startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", packageName, null)))

/** List rows draw on the page, on no card of their own (docs/MOBILE_DESIGN.md). */
@Composable
fun flatRow() = ListItemDefaults.colors(containerColor = MaterialTheme.colorScheme.surface)

/** How what a finger caused moves, short and with Android's own easing. */
internal fun <T> moves() = tween<T>(200)

/** Android is to animate nothing. */
internal val CoroutineContext.still get() = this[MotionDurationScale]?.scaleFactor == 0f

/**
 * The screen for [page], which comes in over the one before it, or at once [under] a panel that slides
 * off it. Only the new one is seen through, as two would cost more than a frame has.
 */
@Composable
internal fun <T> Pages(page: T, under: Boolean = false, content: @Composable (T) -> Unit) = AnimatedContent(
    page,
    transitionSpec = {
        if (under) EnterTransition.None togetherWith ExitTransition.None using null
        else fadeIn(moves()) togetherWith ExitTransition.KeepUntilTransitionsFinished using null
    },
) {
    val ground = MaterialTheme.colorScheme.background
    // Else the one before shows through to the last frame where the page leaves its ground to the screen.
    Box(Modifier.drawBehind { if (transition.isRunning) drawRect(ground) }, propagateMinConstraints = true) { content(it) }
}

/**
 * The bar for [what] is there at the foot of the screen, which slides in as one it is not the [kind]
 * of slides out, each showing what it was there for.
 */
@Composable
internal fun <T> Bars(what: T, kind: (T) -> Any, content: @Composable (T) -> Unit) = AnimatedContent(
    what,
    transitionSpec = { slideInVertically(moves()) { it } togetherWith slideOutVertically(moves()) { it } using null },
    contentAlignment = Alignment.BottomCenter,
    contentKey = kind,
) { Box(Modifier.fillMaxWidth(), Alignment.BottomCenter) { content(it) } }

/** A row of a bar that is there while [shown], the bar growing for it. */
@Composable
internal fun Unfolds(shown: Boolean, modifier: Modifier = Modifier, content: @Composable () -> Unit) =
    AnimatedVisibility(shown, modifier, expandVertically(moves()) + fadeIn(moves()), shrinkVertically(moves()) + fadeOut(moves())) { content() }

/** Whether the screen is as low as that of a phone held sideways. */
@Composable
internal fun low(): Boolean = LocalConfiguration.current.screenHeightDp < 480

/** A panel from the foot of the screen, whose [content] leaves with what was picked, which is done at once as the panel slides off. */
@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
internal fun Panel(onClose: () -> Unit, content: @Composable ColumnScope.(leave: (then: () -> Unit) -> Unit) -> Unit) {
    val sheet = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val scope = rememberCoroutineScope()
    var left by remember { mutableStateOf(false) }
    val low = low()
    // The keyboard leaves a phone held sideways room for one field and no more.
    val handle = @Composable { if (!low || !WindowInsets.isImeVisible) BottomSheetDefaults.DragHandle() }
    ModalBottomSheet(onDismissRequest = onClose, sheetState = sheet, dragHandle = handle) {
        content { then ->
            if (left) return@content
            left = true
            then()
            scope.launch { sheet.hide() }.invokeOnCompletion { onClose() }
        }
    }
}

/** The gutter every screen keeps at its sides. */
val Gutter: Dp = 16.dp

/** A screen's name, at the top of it, with what [end] puts beside it, or a button to what [opens] says. */
@Composable
fun ScreenBar(title: String, opens: String = "", onOpen: (() -> Unit)? = null, end: @Composable () -> Unit = {}) {
    Row(Modifier.fillMaxWidth().padding(horizontal = 4.dp, vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        Row(
            Modifier.weight(1f, fill = onOpen == null)
                .clip(MaterialTheme.shapes.small)
                .then(if (onOpen == null) Modifier else Modifier.clickable(role = Role.Button, onClick = onOpen))
                .heightIn(min = 48.dp)
                .padding(horizontal = Gutter - 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                title,
                style = MaterialTheme.typography.headlineSmall,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f, fill = false),
            )
            if (onOpen != null) Icon(painterResource(R.drawable.ic_expand_more), contentDescription = opens, Modifier.padding(start = 4.dp))
        }
        end()
    }
}

/** The muted caption over a list or a part of one. */
@Composable
fun Caption(text: String, modifier: Modifier = Modifier, maxLines: Int = Int.MAX_VALUE) = Text(
    text,
    modifier,
    maxLines = maxLines,
    overflow = TextOverflow.Ellipsis,
    style = MaterialTheme.typography.labelMedium,
    color = MaterialTheme.colorScheme.onSurfaceVariant,
)

/** Floating action in the system accent, as the app's other primary actions are (`Button`). */
@Composable
fun Pill(label: String, modifier: Modifier = Modifier, onClick: () -> Unit) = Floating(modifier) {
    Text(
        label,
        style = MaterialTheme.typography.labelLarge,
        modifier = Modifier.clickable(onClick = onClick).padding(horizontal = 32.dp, vertical = 18.dp),
    )
}

/** An [icon] as such an action, as high as a [Pill] beside it and round. */
@Composable
fun RoundPill(icon: Int, label: String, onClick: () -> Unit) = Floating {
    Icon(painterResource(icon), label, Modifier.clickable(role = Role.Button, onClick = onClick).size(56.dp).padding(16.dp))
}

@Composable
private fun Floating(modifier: Modifier = Modifier, content: @Composable () -> Unit) = Surface(
    modifier = modifier,
    shape = MaterialTheme.shapes.extraLarge,
    color = MaterialTheme.colorScheme.primary,
    contentColor = MaterialTheme.colorScheme.onPrimary,
    shadowElevation = 6.dp,
    content = content,
)

/** The query field below a panel's list, near the thumb and above the keyboard, [onGo] taking what was typed. */
@Composable
fun Field(state: TextFieldState, placeholder: String, modifier: Modifier = Modifier, onGo: (String) -> Unit) {
    OutlinedTextField(
        state = state,
        placeholder = { Text(placeholder) },
        lineLimits = TextFieldLineLimits.SingleLine,
        shape = MaterialTheme.shapes.large,
        // A query is no prose, so the keyboard corrects nothing in it.
        keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, imeAction = ImeAction.Search),
        onKeyboardAction = { onGo(state.text.toString()) },
        modifier = modifier.fillMaxWidth().padding(Gutter),
    )
}

/** An icon that acts, [label] saying what it does to who cannot see it, 48 dp each way. */
@Composable
fun Action(icon: Int, label: String, on: Boolean = false, enabled: Boolean = true, onClick: () -> Unit) {
    IconButton(onClick, Modifier.semantics { selected = on }, enabled) {
        Icon(
            painterResource(icon),
            contentDescription = label,
            tint = if (on) MaterialTheme.colorScheme.primary else LocalContentColor.current,
        )
    }
}

/**
 * The stars and the flags, as the desktop's culling keys give them. A tap on the last star given
 * or on the flag set takes it away.
 */
@Composable
fun Rating(stars: Int, flag: Flag, onStars: (Int) -> Unit, onFlag: (Flag) -> Unit) {
    Row {
        for (n in 1..5) {
            Action(
                if (n <= stars) R.drawable.ic_star else R.drawable.ic_star_outline,
                if (n == 1) "1 star" else "$n stars",
                on = n <= stars,
            ) { onStars(if (n == stars) 0 else n) }
        }
        Action(R.drawable.ic_check, "Pick", on = flag == Flag.PICK) { onFlag(if (flag == Flag.PICK) Flag.NONE else Flag.PICK) }
        Action(R.drawable.ic_close, "Reject", on = flag == Flag.REJECT) { onFlag(if (flag == Flag.REJECT) Flag.NONE else Flag.REJECT) }
    }
}
