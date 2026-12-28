package io.github.stroblme.violetear.ui

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Shapes
import androidx.compose.material3.Typography
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/** The system accent on the desktop's page and text colours, with Material's tonal containers flattened. */
@Composable
fun VioletearTheme(dark: Boolean = isSystemInDarkTheme(), content: @Composable () -> Unit) {
    val context = LocalContext.current
    val scheme = if (dark) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context)
    MaterialTheme(
        colorScheme = scheme.flattened(dark),
        shapes = VioletearShapes,
        typography = VioletearTypography,
        content = content,
    )
}

/** One corner-radius scale for fields, chips and floating controls, `extraLarge` making pills. */
private val VioletearShapes = Shapes(
    extraSmall = RoundedCornerShape(8.dp),
    small = RoundedCornerShape(12.dp),
    medium = RoundedCornerShape(16.dp),
    large = RoundedCornerShape(20.dp),
    extraLarge = RoundedCornerShape(28.dp),
)

/** The desktop's page and text colours in light and dark, from `apps/gtk/src/theme.rs`. */
private val PageLight = Color(0xFFFFFFFF)
private val PageDark = Color(0xFF1D1D20)
private val InkLight = Color(0xFF333338)
private val InkDark = Color(0xFFEBEBEB)

/**
 * Material's surfaces flattened to the desktop's page. Secondary text is the ink at 55 %, as
 * libadwaita's `.dim-label` is, whose 3.2 to 1 on white is under WCAG AA for body text.
 */
internal fun ColorScheme.flattened(dark: Boolean): ColorScheme {
    val page = if (dark) PageDark else PageLight
    val ink = if (dark) InkDark else InkLight
    return copy(
        surface = page,
        surfaceContainerLowest = page,
        surfaceContainerLow = page,
        surfaceContainer = page,
        surfaceContainerHigh = page,
        surfaceContainerHighest = page,
        surfaceVariant = page,
        surfaceBright = page,
        surfaceDim = page,
        background = page,
        onSurface = ink,
        onBackground = ink,
        onSurfaceVariant = ink.copy(alpha = 0.55f).compositeOver(page),
        outline = ink.copy(alpha = 0.4f).compositeOver(page),
        outlineVariant = ink.copy(alpha = 0.15f).compositeOver(page),
        scrim = Color.Black,
        inverseSurface = if (dark) PageLight else PageDark,
        inverseOnSurface = if (dark) InkLight else InkDark,
    )
}

/** Hierarchy by size and weight, measured against the body size the reader chose. */
private val VioletearTypography = Typography().let { base ->
    base.copy(
        headlineSmall = base.headlineSmall.copy(fontWeight = FontWeight.SemiBold, fontSize = 24.sp),
        titleMedium = base.titleMedium.copy(fontWeight = FontWeight.Medium),
        bodyLarge = base.bodyLarge.copy(fontSize = 16.sp, lineHeight = 26.sp),
        labelMedium = base.labelMedium.copy(fontWeight = FontWeight.Normal),
    )
}
