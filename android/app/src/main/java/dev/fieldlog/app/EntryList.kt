package dev.fieldlog.app

import android.Manifest
import android.app.LocaleManager
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.os.Build
import android.os.Bundle
import android.text.format.DateFormat
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedContent
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.List
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Clear
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Place
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.Share
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FloatingActionButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedCard
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.VerticalDivider
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleStartEffect
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.fieldlog.app.ui.theme.FieldlogTheme
import uniffi.fieldlog_core.EntryFilter
import uniffi.fieldlog_core.EntryQuery
import uniffi.fieldlog_core.EntrySection
import uniffi.fieldlog_core.EntrySort
import uniffi.fieldlog_core.LogEntry
import uniffi.fieldlog_core.SignInIntent
import uniffi.fieldlog_core.allTags
import uniffi.fieldlog_core.groupEntries
import uniffi.fieldlog_core.queryEntries
import java.time.Instant
import java.time.YearMonth
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Date

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun EntryList(
    state: FieldlogUiState,
    modifier: Modifier,
    onRefresh: () -> Unit,
    onOpenSettings: () -> Unit,
    onCreateEntry: () -> Unit,
    onOpenEntry: (String) -> Unit,
) {
    var searchQuery by rememberSaveable(state.backendOverride, state.accountScope) { mutableStateOf("") }
    var filter by rememberSaveable(state.backendOverride, state.accountScope) { mutableStateOf(EntryFilter.ALL) }
    var sort by rememberSaveable(state.backendOverride, state.accountScope) { mutableStateOf(EntrySort.NEWEST) }
    var tagFilter by rememberSaveable(state.backendOverride, state.accountScope) { mutableStateOf<String?>(null) }
    var sortMenuExpanded by remember { mutableStateOf(false) }
    var tagMenuExpanded by remember { mutableStateOf(false) }

    val tagChoices = remember(state.entries, tagFilter) { tagFilterChoices(allTags(state.entries), tagFilter) }
    val visibleEntries = remember(state.entries, state.pending, searchQuery, filter, sort, tagFilter) {
        queryEntries(
            state.entries,
            EntryQuery(searchQuery, filter, sort, tagFilter),
            state.pending.mapNotNull { it.entryId },
        )
    }
    val hasActiveFilter = hasActiveListFilter(searchQuery, filter, tagFilter)
    // Time order lists notes under date headings, and title order lists them as one run.
    val pendingEditIds = remember(state.pending) { state.pending.mapNotNullTo(mutableSetOf()) { it.entryId } }
    val groups = remember(visibleEntries, sort) {
        if (sort == EntrySort.TITLE) null else groupEntries(visibleEntries, Instant.now(), ZoneId.systemDefault().id)
    }

    val showInitialLoading = state.isRefreshing && !state.hasLoadedEntries && state.entries.isEmpty()
    PullToRefreshBox(
        isRefreshing = state.isRefreshing && !showInitialLoading,
        onRefresh = {
            if (state.isBackendConfigured && !state.isMutating) onRefresh()
        },
        modifier = modifier.fillMaxSize(),
    ) {
        LazyColumn(
            modifier = Modifier.fillMaxSize(),
            contentPadding = PaddingValues(start = 16.dp, top = 16.dp, end = 16.dp, bottom = 88.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            if (state.entries.isNotEmpty()) {
                item(key = "search-and-filter") {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        OutlinedTextField(
                            value = searchQuery,
                            onValueChange = { searchQuery = it },
                            placeholder = { Text(stringResource(R.string.search_notes)) },
                            leadingIcon = { Icon(Icons.Default.Search, contentDescription = null) },
                            trailingIcon = if (searchQuery.isNotEmpty()) {
                                {
                                    IconButton(onClick = { searchQuery = "" }) {
                                        Icon(Icons.Default.Clear, stringResource(R.string.clear_search))
                                    }
                                }
                            } else {
                                null
                            },
                            singleLine = true,
                            modifier = Modifier.fillMaxWidth(),
                        )
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            FilterChip(
                                selected = filter == EntryFilter.ALL,
                                onClick = { filter = EntryFilter.ALL },
                                label = { Text(stringResource(R.string.filter_all)) },
                            )
                            FilterChip(
                                selected = filter == EntryFilter.WITH_PHOTO,
                                onClick = { filter = EntryFilter.WITH_PHOTO },
                                label = { Text(stringResource(R.string.filter_photo)) },
                            )
                            FilterChip(
                                selected = filter == EntryFilter.WITH_LOCATION,
                                onClick = { filter = EntryFilter.WITH_LOCATION },
                                label = { Text(stringResource(R.string.filter_location)) },
                            )
                            FilterChip(
                                selected = filter == EntryFilter.WITH_AUDIO,
                                onClick = { filter = EntryFilter.WITH_AUDIO },
                                label = { Text(stringResource(R.string.filter_audio)) },
                            )
                            if (state.pending.any { it.entryId != null } || filter == EntryFilter.PENDING) {
                                FilterChip(
                                    selected = filter == EntryFilter.PENDING,
                                    onClick = { filter = EntryFilter.PENDING },
                                    label = { Text(stringResource(R.string.filter_pending)) },
                                )
                            }
                            if (tagChoices.isNotEmpty()) {
                                Box {
                                    FilterChip(
                                        selected = tagFilter != null,
                                        onClick = { tagMenuExpanded = true },
                                        label = {
                                            Text(
                                                tagFilter?.let { stringResource(R.string.filter_tag_selected, it) }
                                                    ?: stringResource(R.string.filter_tag),
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                            )
                                        },
                                    )
                                    DropdownMenu(
                                        expanded = tagMenuExpanded,
                                        onDismissRequest = { tagMenuExpanded = false },
                                    ) {
                                        DropdownMenuItem(
                                            text = { Text(stringResource(R.string.filter_all_tags)) },
                                            onClick = {
                                                tagFilter = null
                                                tagMenuExpanded = false
                                            },
                                        )
                                        tagChoices.forEach { tag ->
                                            DropdownMenuItem(
                                                text = { Text(tag) },
                                                onClick = {
                                                    tagFilter = tag
                                                    tagMenuExpanded = false
                                                },
                                            )
                                        }
                                    }
                                }
                            }
                            Box {
                                val sortLabel = when (sort) {
                                    EntrySort.NEWEST -> R.string.sort_newest
                                    EntrySort.OLDEST -> R.string.sort_oldest
                                    EntrySort.TITLE -> R.string.sort_title
                                }
                                FilterChip(
                                    selected = sort != EntrySort.NEWEST,
                                    onClick = { sortMenuExpanded = true },
                                    label = { Text(stringResource(sortLabel)) },
                                )
                                DropdownMenu(
                                    expanded = sortMenuExpanded,
                                    onDismissRequest = { sortMenuExpanded = false },
                                ) {
                                    DropdownMenuItem(
                                        text = { Text(stringResource(R.string.sort_newest)) },
                                        onClick = {
                                            sort = EntrySort.NEWEST
                                            sortMenuExpanded = false
                                        },
                                    )
                                    DropdownMenuItem(
                                        text = { Text(stringResource(R.string.sort_oldest)) },
                                        onClick = {
                                            sort = EntrySort.OLDEST
                                            sortMenuExpanded = false
                                        },
                                    )
                                    DropdownMenuItem(
                                        text = { Text(stringResource(R.string.sort_title)) },
                                        onClick = {
                                            sort = EntrySort.TITLE
                                            sortMenuExpanded = false
                                        },
                                    )
                                }
                            }
                        }
                    }
                }
            }
            if (showInitialLoading) {
                item {
                    Column(
                        Modifier.fillMaxWidth().padding(vertical = 48.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        CircularProgressIndicator()
                        Text(
                            stringResource(R.string.loading_entries),
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
            val error = state.refreshError.takeUnless { state.accountMode == AccountMode.SessionExpired }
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
            } else if (state.hasLoadedEntries && state.entries.isEmpty() && !state.isRefreshing) {
                item {
                    Column(
                        Modifier.fillMaxWidth().padding(vertical = 48.dp, horizontal = 24.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Icon(
                            Icons.AutoMirrored.Filled.List,
                            contentDescription = null,
                            modifier = Modifier.size(40.dp),
                            tint = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Text(
                            stringResource(R.string.empty_entries),
                            style = MaterialTheme.typography.bodyLarge,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            textAlign = TextAlign.Center,
                        )
                        if (state.isBackendConfigured) {
                            Button(onClick = onCreateEntry, enabled = !state.isMutating) {
                                Text(stringResource(R.string.new_entry))
                            }
                        }
                    }
                }
            } else if (state.entries.isNotEmpty() && visibleEntries.isEmpty() && hasActiveFilter) {
                item {
                    Column(
                        Modifier.fillMaxWidth().padding(vertical = 36.dp, horizontal = 24.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Text(
                            stringResource(R.string.no_matching_notes),
                            style = MaterialTheme.typography.bodyLarge,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            textAlign = TextAlign.Center,
                        )
                        OutlinedButton(onClick = {
                            searchQuery = ""
                            filter = EntryFilter.ALL
                            tagFilter = null
                        }) {
                            Text(stringResource(R.string.clear_filters))
                        }
                    }
                }
            }
            if (groups == null) {
                items(visibleEntries, key = { it.id }) { entry ->
                    EntryCard(
                        entry,
                        isPending = entry.id in pendingEditIds,
                        isDeleting = state.deletingId == entry.id,
                        onOpenEntry,
                        Modifier.animateItem(),
                    )
                }
            } else {
                groups.forEachIndexed { index, group ->
                    item(key = "section-$index-${group.section}", contentType = "section") {
                        SectionHeading(group.section, Modifier.animateItem())
                    }
                    items(group.entries, key = { it.id }) { entry ->
                        EntryCard(
                            entry,
                            isPending = entry.id in pendingEditIds,
                            isDeleting = state.deletingId == entry.id,
                            onOpenEntry,
                            Modifier.animateItem(),
                        )
                    }
                }
            }
        }
    }
}

/**
 * One note in the list.
 * It takes only what the row shows, so a change elsewhere in the screen state, such as a keystroke in the editor,
 * leaves the rows as they are.
 */
@Composable
private fun EntryCard(
    entry: LogEntry,
    isPending: Boolean,
    isDeleting: Boolean,
    onOpenEntry: (String) -> Unit,
    modifier: Modifier,
) {
    Card(
        onClick = { onOpenEntry(entry.id) },
        modifier = modifier.fillMaxWidth(),
    ) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(entry.title, style = MaterialTheme.typography.titleMedium)
            entry.note?.let {
                Text(
                    it,
                    style = MaterialTheme.typography.bodyMedium,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Text(
                    entryDate(entry),
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.align(Alignment.CenterVertically),
                )
                if (entry.hasPhoto) {
                    EntryBadge(pluralStringResource(R.plurals.photo_total, entry.photos.size, entry.photos.size))
                }
                if (entry.audio != null) {
                    EntryBadge(R.string.badge_audio)
                }
                if (entry.location != null) {
                    EntryBadge(R.string.badge_location)
                }
                if (isPending) {
                    EntryBadge(R.string.badge_pending_edit)
                }
                if (isDeleting) {
                    EntryBadge(R.string.deleting)
                }
            }
            NoteTags(entry.tags, compact = true)
        }
    }
}

/**
 * The tag filter's choices: [tagsInUse] in their most used first order,
 * and the [selected] tag at the end when no loaded note uses it any more, so the filter can still show and clear it.
 */
internal fun tagFilterChoices(tagsInUse: List<String>, selected: String?): List<String> =
    if (selected == null || selected in tagsInUse) tagsInUse else tagsInUse + selected

/** Whether the search text, note filter, or tag filter hides any notes. */
internal fun hasActiveListFilter(searchQuery: String, filter: EntryFilter, tag: String?): Boolean =
    searchQuery.isNotBlank() || filter != EntryFilter.ALL || tag != null

/** The most tags a list row shows before it summarizes the rest as a count. */
private const val MAX_ROW_TAGS = 3

/**
 * A note's [tags] as read-only chips, read aloud as one list.
 * A [compact] row shows the first few tags in a smaller style and counts the rest.
 */
@Composable
internal fun NoteTags(tags: List<String>, compact: Boolean = false) {
    if (tags.isEmpty()) return
    val description = stringResource(R.string.tags_description, tags.joinToString(", "))
    val shown = if (compact) tags.take(MAX_ROW_TAGS) else tags
    FlowRow(
        Modifier.clearAndSetSemantics { contentDescription = description },
        horizontalArrangement = Arrangement.spacedBy(if (compact) 4.dp else 8.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        shown.forEach { tag -> TagLabel(tag, compact) }
        if (tags.size > shown.size) TagLabel(stringResource(R.string.more_tags, tags.size - shown.size), compact)
    }
}

@Composable
private fun TagLabel(text: String, compact: Boolean) {
    Surface(
        shape = RoundedCornerShape(8.dp),
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
    ) {
        Text(
            text,
            modifier = if (compact) {
                Modifier.padding(horizontal = 6.dp, vertical = 2.dp)
            } else {
                Modifier.padding(horizontal = 12.dp, vertical = 6.dp)
            },
            style = if (compact) MaterialTheme.typography.labelSmall else MaterialTheme.typography.labelLarge,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

/** A date heading above a run of notes, such as Today or a month. */
@Composable
private fun SectionHeading(section: EntrySection, modifier: Modifier) {
    val locale = regionalFormatContext().resources.configuration.locales[0]
    val title = when (section) {
        EntrySection.Today -> stringResource(R.string.section_today)

        EntrySection.Yesterday -> stringResource(R.string.section_yesterday)

        EntrySection.ThisWeek -> stringResource(R.string.section_this_week)

        is EntrySection.Month -> remember(section, locale) {
            YearMonth.of(section.year, section.month).format(DateTimeFormatter.ofPattern("LLLL yyyy", locale))
        }
    }
    Text(
        title,
        style = MaterialTheme.typography.titleSmall,
        color = MaterialTheme.colorScheme.primary,
        modifier = modifier.padding(top = 8.dp).semantics { heading() },
    )
}

@Composable
private fun EntryBadge(label: Int) = EntryBadge(stringResource(label))

@Composable
private fun EntryBadge(label: String) {
    Surface(
        shape = RoundedCornerShape(6.dp),
        color = MaterialTheme.colorScheme.secondaryContainer,
    ) {
        Text(
            label,
            modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
            style = MaterialTheme.typography.labelSmall,
            color = MaterialTheme.colorScheme.onSecondaryContainer,
        )
    }
}
