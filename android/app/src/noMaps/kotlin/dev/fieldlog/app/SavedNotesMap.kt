package dev.fieldlog.app

import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp

@Composable
internal fun SavedNotesMap(
    notes: List<LocatedNote>,
    loadByDefault: Boolean,
    modifier: Modifier,
    onOpenEntry: (String) -> Unit,
) {
    Text(stringResource(R.string.notes_map_not_configured), Modifier.padding(horizontal = 16.dp, vertical = 8.dp))
}
