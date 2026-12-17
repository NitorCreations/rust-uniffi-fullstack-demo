package dev.fieldlog.app.ui.theme

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Shapes
import androidx.compose.material3.Typography
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp

private val BaseTypography = Typography()

private val FieldlogTypography = Typography(
    headlineLarge = BaseTypography.headlineLarge.copy(
        fontFamily = FontFamily.Serif,
        fontWeight = FontWeight.Medium,
    ),
    headlineMedium = BaseTypography.headlineMedium.copy(
        fontFamily = FontFamily.Serif,
        fontWeight = FontWeight.Medium,
    ),
    headlineSmall = BaseTypography.headlineSmall.copy(
        fontFamily = FontFamily.Serif,
        fontWeight = FontWeight.Medium,
    ),
    titleLarge = BaseTypography.titleLarge.copy(
        fontFamily = FontFamily.Serif,
        fontWeight = FontWeight.Medium,
    ),
    titleMedium = BaseTypography.titleMedium.copy(
        fontWeight = FontWeight.SemiBold,
    ),
)

private val FieldlogShapes = Shapes(
    small = RoundedCornerShape(8.dp),
    medium = RoundedCornerShape(12.dp),
    large = RoundedCornerShape(16.dp),
    extraLarge = RoundedCornerShape(24.dp),
)

/** Whether the theme is dark, for dialog windows and maps that do not take their colors from [MaterialTheme]. */
internal val LocalDarkTheme = staticCompositionLocalOf { false }

/** Unified Fieldlog pine and warm-paper Material 3 theme matching the iOS app and web surfaces. */
@Composable
internal fun FieldlogTheme(dark: Boolean = isSystemInDarkTheme(), content: @Composable () -> Unit) {
    CompositionLocalProvider(LocalDarkTheme provides dark) {
        MaterialTheme(
            colorScheme = if (dark) FieldlogDarkColorScheme else FieldlogLightColorScheme,
            typography = FieldlogTypography,
            shapes = FieldlogShapes,
            content = content,
        )
    }
}
