package dev.fieldlog.app

import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import dev.fieldlog.app.ui.theme.FieldlogDarkColorScheme
import dev.fieldlog.app.ui.theme.FieldlogLightColorScheme

/** Scrims behind three-button navigation, with the platform's own default colors. */
private val LightNavigationScrim = Color.argb(0xe6, 0xFF, 0xFF, 0xFF)
private val DarkNavigationScrim = Color.argb(0x80, 0x1b, 0x1b, 0x1b)

/** The color theme the user chose in Settings. [storedValue] is what the preferences keep. */
internal enum class AppAppearance(val storedValue: String, val label: Int) {
    System("system", R.string.appearance_system),
    Light("light", R.string.appearance_light),
    Dark("dark", R.string.appearance_dark),
    ;

    /** Whether to use the dark theme while the system itself is in [systemDark] mode. */
    fun isDark(systemDark: Boolean): Boolean = when (this) {
        System -> systemDark
        Light -> false
        Dark -> true
    }

    companion object {
        /** Reads a stored choice, and follows the system for a missing or unknown one. */
        fun fromStored(value: String?): AppAppearance = entries.find { it.storedValue == value } ?: System
    }
}

/** Draws behind the system bars, with icons and a window background that match the chosen theme. */
internal fun ComponentActivity.applySystemBars(dark: Boolean) {
    val transparent = Color.TRANSPARENT
    enableEdgeToEdge(
        statusBarStyle = SystemBarStyle.auto(transparent, transparent) { dark },
        navigationBarStyle = SystemBarStyle.auto(LightNavigationScrim, DarkNavigationScrim) { dark },
    )
    val colors = if (dark) FieldlogDarkColorScheme else FieldlogLightColorScheme
    window.setBackgroundDrawable(ColorDrawable(colors.background.toArgb()))
}

/** Settings choice between the system, light, and dark theme, applied as soon as it changes. */
@Composable
internal fun AppearancePicker(selected: AppAppearance, onSelect: (AppAppearance) -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(stringResource(R.string.appearance_theme), style = MaterialTheme.typography.bodyLarge)
        SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
            for ((index, choice) in AppAppearance.entries.withIndex()) {
                SegmentedButton(
                    selected = choice == selected,
                    onClick = { onSelect(choice) },
                    shape = SegmentedButtonDefaults.itemShape(index, AppAppearance.entries.size),
                ) {
                    Text(stringResource(choice.label))
                }
            }
        }
    }
}
