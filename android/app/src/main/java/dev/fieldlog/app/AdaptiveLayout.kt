@file:OptIn(ExperimentalMaterial3AdaptiveApi::class)

package dev.fieldlog.app

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.List
import androidx.compose.material.icons.filled.Place
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.adaptive.ExperimentalMaterial3AdaptiveApi
import androidx.compose.material3.adaptive.WindowAdaptiveInfo
import androidx.compose.material3.adaptive.currentWindowAdaptiveInfoV2
import androidx.compose.material3.adaptive.layout.AnimatedPane
import androidx.compose.material3.adaptive.layout.ListDetailPaneScaffoldRole
import androidx.compose.material3.adaptive.layout.PaneAdaptedValue
import androidx.compose.material3.adaptive.navigation.BackNavigationBehavior
import androidx.compose.material3.adaptive.navigation.NavigableListDetailPaneScaffold
import androidx.compose.material3.adaptive.navigation.ThreePaneScaffoldNavigator
import androidx.compose.material3.adaptive.navigationsuite.NavigationSuiteItem
import androidx.compose.material3.adaptive.navigationsuite.NavigationSuiteScaffold
import androidx.compose.material3.adaptive.navigationsuite.NavigationSuiteType
import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import androidx.core.view.WindowCompat
import androidx.window.core.layout.WindowSizeClass
import dev.fieldlog.app.ui.theme.LocalDarkTheme

/** Widest an editor or settings card grows when it floats over the notes at expanded widths. */
private val FloatingDialogMaxWidth = 640.dp

/** Top-level destinations of the signed-in or device-only notebook. */
internal enum class NotesDestination { Notes, Map }

/**
 * Detail-pane content of the notes list.
 * The pane navigator saves its content key in the instance state, so each detail is encoded as a plain string.
 */
internal sealed interface NoteDetail {
    /** A saved note, by entry id. */
    data class Entry(val id: String) : NoteDetail

    /** A queued save waiting for review, by request id. */
    data class Review(val requestId: String) : NoteDetail

    /** Returns the navigator content key that [decode] turns back into this detail. */
    fun encode(): String = when (this) {
        is Entry -> ENTRY_PREFIX + id
        is Review -> REVIEW_PREFIX + requestId
    }

    companion object {
        private const val ENTRY_PREFIX = "entry:"
        private const val REVIEW_PREFIX = "review:"

        /** Parses a navigator content key written by [encode], or returns null for any other key. */
        fun decode(key: String): NoteDetail? = when {
            key.startsWith(ENTRY_PREFIX) -> Entry(key.removePrefix(ENTRY_PREFIX))
            key.startsWith(REVIEW_PREFIX) -> Review(key.removePrefix(REVIEW_PREFIX))
            else -> null
        }
    }
}

/** Uses a bottom bar on compact widths and a navigation rail from medium width up, on tablets and unfolded foldables. */
internal fun notesNavigationType(adaptiveInfo: WindowAdaptiveInfo): NavigationSuiteType =
    if (adaptiveInfo.windowSizeClass.isWidthAtLeastBreakpoint(WindowSizeClass.WIDTH_DP_MEDIUM_LOWER_BOUND)) {
        NavigationSuiteType.NavigationRail
    } else {
        NavigationSuiteType.NavigationBar
    }

/** Whether the window is wide enough to show a detail pane beside the list or map. */
@Composable
internal fun isExpandedWidth(): Boolean = currentWindowAdaptiveInfoV2().windowSizeClass.isWidthAtLeastBreakpoint(
    WindowSizeClass.WIDTH_DP_EXPANDED_LOWER_BOUND,
)

/** Whether the list-detail scaffold currently shows its detail pane without the list beside it. */
internal fun ThreePaneScaffoldNavigator<*>.isDetailAlone(): Boolean =
    scaffoldValue[ListDetailPaneScaffoldRole.List] == PaneAdaptedValue.Hidden &&
        scaffoldValue[ListDetailPaneScaffoldRole.Detail] != PaneAdaptedValue.Hidden

/**
 * Hosts the Notes and Map destinations behind a navigation bar or rail chosen from the window width.
 * [showNavigation] hides the navigation while a detail covers the whole window.
 */
@Composable
internal fun NotesNavigationSuite(
    destination: NotesDestination,
    onDestinationChange: (NotesDestination) -> Unit,
    showNavigation: Boolean,
    content: @Composable () -> Unit,
) {
    val type = if (showNavigation) notesNavigationType(currentWindowAdaptiveInfoV2()) else NavigationSuiteType.None
    NavigationSuiteScaffold(
        navigationItems = {
            NavigationSuiteItem(
                selected = destination == NotesDestination.Notes,
                onClick = { onDestinationChange(NotesDestination.Notes) },
                icon = { Icon(Icons.AutoMirrored.Filled.List, null) },
                label = { Text(stringResource(R.string.notes_tab)) },
                navigationSuiteType = type,
            )
            NavigationSuiteItem(
                selected = destination == NotesDestination.Map,
                onClick = { onDestinationChange(NotesDestination.Map) },
                icon = { Icon(Icons.Default.Place, null) },
                label = { Text(stringResource(R.string.map_tab)) },
                navigationSuiteType = type,
            )
        },
        navigationSuiteType = type,
        content = content,
    )
}

/**
 * Shows the list and the selected detail side by side at expanded widths and one at a time otherwise.
 * Back, including the predictive back gesture, steps through earlier details before returning to the list.
 */
@Composable
internal fun NotesListDetail(
    navigator: ThreePaneScaffoldNavigator<String>,
    listPane: @Composable () -> Unit,
    detailPane: @Composable (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    NavigableListDetailPaneScaffold(
        navigator = navigator,
        listPane = { AnimatedPane { listPane() } },
        detailPane = {
            AnimatedPane {
                val key = navigator.currentDestination?.contentKey
                if (key != null) detailPane(key) else EmptyDetail()
            }
        },
        modifier = modifier,
        defaultBackBehavior = BackNavigationBehavior.PopUntilContentChange,
    )
}

/**
 * A dialog that fills the window on phones and floats as a bounded card over the content at expanded widths.
 * The content draws its own top bar and handles its own scrolling.
 */
@Composable
internal fun AdaptiveDialog(
    onDismissRequest: () -> Unit,
    dismissOnBackPress: Boolean = true,
    dismissOnClickOutside: Boolean = false,
    content: @Composable () -> Unit,
) {
    val floating = isExpandedWidth()
    Dialog(
        onDismissRequest = onDismissRequest,
        properties = DialogProperties(
            usePlatformDefaultWidth = false,
            dismissOnBackPress = dismissOnBackPress,
            dismissOnClickOutside = floating && dismissOnClickOutside,
        ),
    ) {
        val view = LocalView.current
        val dark = LocalDarkTheme.current
        // A dialog has its own window, whose system bar icons do not follow the activity's.
        SideEffect {
            val window = (view.parent as? DialogWindowProvider)?.window ?: return@SideEffect
            WindowCompat.getInsetsController(window, view).apply {
                isAppearanceLightStatusBars = !dark && !floating
                isAppearanceLightNavigationBars = !dark && !floating
            }
        }
        if (floating) {
            Surface(
                modifier = Modifier.widthIn(max = FloatingDialogMaxWidth).fillMaxWidth(0.9f).fillMaxHeight(0.9f),
                shape = MaterialTheme.shapes.extraLarge,
                tonalElevation = 6.dp,
            ) {
                content()
            }
        } else {
            content()
        }
    }
}

@Composable
private fun EmptyDetail() {
    Box(Modifier.fillMaxSize().padding(24.dp), contentAlignment = Alignment.Center) {
        Text(
            stringResource(R.string.select_note_prompt),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.Center,
        )
    }
}
