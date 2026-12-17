package dev.fieldlog.app

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import android.util.Log
import androidx.annotation.ChecksSdkIntAtLeast
import androidx.annotation.RequiresApi
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource

/** Whether the system has a language page for each app, which Android 13 introduced. */
@ChecksSdkIntAtLeast(parameter = 0, api = Build.VERSION_CODES.TIRAMISU)
internal fun hasAppLanguageSettings(sdk: Int): Boolean = sdk >= Build.VERSION_CODES.TIRAMISU

/** Opens the system page that lists the languages of this app. */
@RequiresApi(Build.VERSION_CODES.TIRAMISU)
@Composable
internal fun AppLanguageLink() {
    val context = LocalContext.current
    OutlinedButton(onClick = { context.openAppLanguageSettings() }) { Text(stringResource(R.string.app_language)) }
    Text(
        stringResource(R.string.app_language_help),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
}

@RequiresApi(Build.VERSION_CODES.TIRAMISU)
private fun Context.openAppLanguageSettings() {
    val app = Uri.fromParts("package", packageName, null)
    try {
        startActivity(Intent(Settings.ACTION_APP_LOCALE_SETTINGS, app))
    } catch (_: ActivityNotFoundException) {
        // Some manufacturers leave the language page out, but the app's own page always exists.
        Log.w("Fieldlog", "No app language settings page")
        startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, app))
    }
}
