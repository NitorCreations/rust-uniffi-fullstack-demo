package dev.fieldlog.app

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import uniffi.fieldlog_core.EntryLocation

@Composable
internal fun SavedLocationMapPreview(location: EntryLocation, loadByDefault: Boolean = false) {
    Text(stringResource(R.string.saved_map_not_configured), style = MaterialTheme.typography.bodySmall)
}
