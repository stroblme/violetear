package io.github.stroblme.colibri.ui

import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import io.github.stroblme.colibri.R
import io.github.stroblme.colibri.ffi.Flag

/** List rows draw on the page, on no card of their own (docs/MOBILE_DESIGN.md). */
@Composable
fun flatRow() = ListItemDefaults.colors(containerColor = MaterialTheme.colorScheme.surface)

/** The gutter every screen keeps at its sides. */
val Gutter: Dp = 16.dp

/** A screen's name, at the top of it. */
@Composable
fun ScreenBar(title: String) = Text(
    title,
    style = MaterialTheme.typography.headlineSmall,
    maxLines = 1,
    overflow = TextOverflow.Ellipsis,
    modifier = Modifier.fillMaxWidth().padding(start = Gutter, end = Gutter, top = 16.dp, bottom = 8.dp),
)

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

/** An icon that acts, [label] saying what it does to who cannot see it, 48 dp each way. */
@Composable
fun Action(icon: Int, label: String, on: Boolean = false, onClick: () -> Unit) {
    IconButton(onClick, Modifier.semantics { selected = on }) {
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
fun Rating(stars: Int, flag: Flag, onStars: (Int) -> Unit, onFlag: (Flag) -> Unit, modifier: Modifier = Modifier) {
    Row(modifier) {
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
