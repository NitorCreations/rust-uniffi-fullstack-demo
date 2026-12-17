package dev.fieldlog.app

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Place
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedCard
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.VerticalDivider
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import uniffi.fieldlog_core.EntryLocation
import uniffi.fieldlog_core.LogEntry
import java.text.NumberFormat

internal data class LocatedNote(val entry: LogEntry, val location: EntryLocation)

internal fun locatedNotes(entries: List<LogEntry>): List<LocatedNote> =
    entries.mapNotNull { entry -> entry.location?.let { LocatedNote(entry, it) } }

@Composable
internal fun EntryMap(
    state: FieldlogUiState,
    onRefresh: () -> Unit,
    onOpenSettings: () -> Unit,
    onOpenEntry: (String) -> Unit,
) {
    val notes = remember(state.entries) { locatedNotes(state.entries) }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val sideBySide = notes.isNotEmpty() && maxWidth >= 600.dp && maxWidth > maxHeight
        if (sideBySide) {
            Row(Modifier.fillMaxSize()) {
                SavedNotesMap(notes, state.loadMapsByDefault, Modifier.weight(0.55f).fillMaxHeight(), onOpenEntry)
                VerticalDivider()
                LocatedNotesList(
                    state,
                    notes,
                    Modifier.weight(0.45f).fillMaxHeight(),
                    onRefresh,
                    onOpenSettings,
                    onOpenEntry,
                )
            }
        } else {
            Column(Modifier.fillMaxSize()) {
                if (notes.isNotEmpty()) {
                    SavedNotesMap(
                        notes,
                        state.loadMapsByDefault,
                        Modifier.fillMaxWidth().fillMaxHeight(0.5f),
                        onOpenEntry,
                    )
                }
                LocatedNotesList(
                    state,
                    notes,
                    Modifier.weight(1f).fillMaxWidth(),
                    onRefresh,
                    onOpenSettings,
                    onOpenEntry,
                )
            }
        }
    }
}

@Composable
private fun LocatedNotesList(
    state: FieldlogUiState,
    notes: List<LocatedNote>,
    modifier: Modifier,
    onRefresh: () -> Unit,
    onOpenSettings: () -> Unit,
    onOpenEntry: (String) -> Unit,
) {
    LazyColumn(
        modifier = modifier,
        contentPadding = PaddingValues(start = 16.dp, top = 16.dp, end = 16.dp, bottom = 88.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (state.isRefreshing) {
            item {
                if (!state.hasLoadedEntries && notes.isEmpty()) {
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        CircularProgressIndicator(modifier = Modifier.size(24.dp))
                        Text(stringResource(R.string.loading_entries))
                    }
                } else {
                    LinearProgressIndicator(modifier = Modifier.fillMaxWidth())
                }
            }
        }
        val error = if (state.accountMode == AccountMode.SessionExpired) null else state.refreshError
        if (error != null) {
            item {
                OutlinedCard(
                    modifier = Modifier.fillMaxWidth(),
                    colors = CardDefaults.outlinedCardColors(
                        containerColor = MaterialTheme.colorScheme.errorContainer,
                    ),
                ) {
                    Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        ErrorText(error, state.refreshFailure)
                        if (state.isBackendConfigured) {
                            TextButton(onClick = onRefresh) { Text(stringResource(R.string.retry)) }
                        } else {
                            TextButton(onClick = onOpenSettings) { Text(stringResource(R.string.settings)) }
                        }
                    }
                }
            }
        } else if (state.hasLoadedEntries && notes.isEmpty() && !state.isRefreshing) {
            item {
                Column(
                    Modifier.fillMaxWidth().padding(vertical = 48.dp, horizontal = 24.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    Icon(
                        Icons.Default.Place,
                        contentDescription = null,
                        modifier = Modifier.size(40.dp),
                        tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Text(
                        stringResource(R.string.no_located_notes),
                        style = MaterialTheme.typography.bodyLarge,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        textAlign = TextAlign.Center,
                    )
                }
            }
        }
        if (notes.isNotEmpty()) {
            item {
                Text(
                    stringResource(R.string.located_notes),
                    Modifier.semantics { heading() },
                    style = MaterialTheme.typography.titleMedium,
                )
            }
        }
        // Every note has a row, even when several markers cover the same spot on screen.
        items(notes, key = { it.entry.id }) { (entry, location) ->
            Card(
                onClick = { onOpenEntry(entry.id) },
                modifier = Modifier.fillMaxWidth().animateItem(),
            ) {
                Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text(entry.title, style = MaterialTheme.typography.titleMedium)
                    Text(
                        entryDate(entry),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    SavedCoordinates(location)
                }
            }
        }
    }
}

@Composable
internal fun SavedCoordinates(location: EntryLocation) {
    val locale = regionalFormatContext().resources.configuration.locales[0]
    val format = remember(locale) { NumberFormat.getNumberInstance(locale).apply { maximumFractionDigits = 4 } }
    val style = MaterialTheme.typography.bodyMedium.copy(fontFeatureSettings = "tnum")
    Text(stringResource(R.string.latitude_value, format.format(location.latitude)), style = style)
    Text(stringResource(R.string.longitude_value, format.format(location.longitude)), style = style)
}
