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
import androidx.compose.foundation.isSystemInDarkTheme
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
import uniffi.fieldlog_core.LogEntry
import uniffi.fieldlog_core.SignInIntent
import uniffi.fieldlog_core.displayTime
import java.time.Instant
import java.util.Date

internal sealed interface AuthIntentEvent {
    data class Callback(val url: String) : AuthIntentEvent
    data class Cancelled(val launchFailed: Boolean) : AuthIntentEvent
}

class MainActivity : ComponentActivity() {
    private var pendingAuthEvent by mutableStateOf<AuthIntentEvent?>(null)
    private var newNoteRequested by mutableStateOf(false)

    override fun onCreate(savedInstanceState: Bundle?) {
        window.addFlags(android.view.WindowManager.LayoutParams.FLAG_SECURE)
        super.onCreate(savedInstanceState)
        consumeAuthIntent(intent)
        consumeNewNoteIntent(intent, restored = savedInstanceState != null)
        enableEdgeToEdge()
        setContent {
            val model: FieldlogViewModel = viewModel(factory = FieldlogViewModel.Factory)
            val appearance by model.appearance.collectAsStateWithLifecycle()
            val dark = appearance.isDark(isSystemInDarkTheme())
            LaunchedEffect(dark) { applySystemBars(dark) }
            FieldlogTheme(dark) {
                NotebookScreen(
                    model = model,
                    authEvent = pendingAuthEvent,
                    onAuthEventConsumed = { pendingAuthEvent = null },
                    newNoteRequested = newNoteRequested,
                    onNewNoteRequestConsumed = { newNoteRequested = false },
                )
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        consumeAuthIntent(intent)
        consumeNewNoteIntent(intent, restored = false)
    }

    private fun consumeNewNoteIntent(intent: Intent?, restored: Boolean) {
        if (intent != null && isNewNoteLaunch(intent.action, intent.flags, restored)) newNoteRequested = true
    }

    private fun consumeAuthIntent(intent: Intent?) {
        val current = intent ?: return
        val callback = current.getStringExtra(EXTRA_AUTH_CALLBACK)
        val cancelled = current.getBooleanExtra(EXTRA_AUTH_CANCELLED, false)
        val launchFailed = current.getBooleanExtra(EXTRA_AUTH_LAUNCH_FAILED, false)
        current.removeExtra(EXTRA_AUTH_CALLBACK)
        current.removeExtra(EXTRA_AUTH_CANCELLED)
        current.removeExtra(EXTRA_AUTH_LAUNCH_FAILED)
        when {
            !callback.isNullOrEmpty() -> pendingAuthEvent = AuthIntentEvent.Callback(callback)
            launchFailed -> pendingAuthEvent = AuthIntentEvent.Cancelled(launchFailed = true)
            cancelled -> pendingAuthEvent = AuthIntentEvent.Cancelled(launchFailed = false)
        }
    }

    internal companion object {
        const val EXTRA_AUTH_CALLBACK = "dev.fieldlog.app.EXTRA_AUTH_CALLBACK"
        const val EXTRA_AUTH_CANCELLED = "dev.fieldlog.app.EXTRA_AUTH_CANCELLED"
        const val EXTRA_AUTH_LAUNCH_FAILED = "dev.fieldlog.app.EXTRA_AUTH_LAUNCH_FAILED"
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun NotebookScreen(
    model: FieldlogViewModel = viewModel(factory = FieldlogViewModel.Factory),
    authEvent: AuthIntentEvent? = null,
    onAuthEventConsumed: () -> Unit = {},
    newNoteRequested: Boolean = false,
    onNewNoteRequestConsumed: () -> Unit = {},
) {
    LaunchedEffect(authEvent) {
        when (authEvent) {
            is AuthIntentEvent.Callback -> {
                onAuthEventConsumed()
                model.completePendingSignIn(authEvent.url)
            }

            is AuthIntentEvent.Cancelled -> {
                onAuthEventConsumed()
                model.cancelPendingSignIn(authEvent.launchFailed)
            }

            null -> Unit
        }
    }
    val state by model.state.collectAsStateWithLifecycle()
    val appearance by model.appearance.collectAsStateWithLifecycle()
    var showSettings by rememberSaveable { mutableStateOf(false) }
    var showSignInOptions by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(newNoteRequested) {
        if (newNoteRequested) {
            onNewNoteRequestConsumed()
            // The editor shows over the notes screen, so settings and sign-in options step aside for it.
            if (!state.isAccountBusy) {
                showSettings = false
                showSignInOptions = false
            }
            model.requestNewNote()
        }
    }
    var previousMode by remember { mutableStateOf(state.accountMode) }
    LaunchedEffect(state.accountMode) {
        // Leaving an account (sign-out or deletion) returns to the welcome screen, and signing in closes the options.
        if (state.accountMode == AccountMode.Welcome && previousMode != AccountMode.Welcome) showSettings = false
        if (state.accountMode == AccountMode.SignedIn) showSignInOptions = false
        previousMode = state.accountMode
    }
    val closeSettings = {
        model.clearAccountError()
        showSettings = false
    }
    val settings: @Composable () -> Unit = {
        SettingsScreen(
            state = state,
            onBack = closeSettings,
            canSignIn = model::canSignIn,
            onSave = model::saveSettings,
            onLoadMapsByDefaultChange = model::setLoadMapsByDefault,
            appearance = appearance,
            onAppearanceChange = model::setAppearance,
            onSignIn = model::signIn,
            onSignOut = model::signOut,
            onDeleteAccount = model::deleteAccount,
            onConfirmTransfer = model::confirmTransfer,
            onRetryTransfer = model::resumeTransfer,
            onDevelopmentMode = model::useDevelopmentMode,
            onRemoveDownloads = model::removeDownloads,
            onClearAccountError = model::clearAccountError,
        )
    }
    // Expanded windows keep the notes or welcome screen visible behind a floating settings card.
    val settingsFloat = isExpandedWidth()
    when {
        state.checkingErasure || state.erasure != null -> {
            ErasureScreen(state, model::checkAccountErasure, model::confirmErasureRetry, model::finishErasure)
            return
        }

        state.isConnecting -> {
            OpeningNotebook()
            return
        }

        showSettings && !settingsFloat -> {
            settings()
            return
        }

        state.accountMode == AccountMode.Welcome || showSignInOptions -> {
            if (showSignInOptions) {
                BackHandler {
                    if (!state.isAccountBusy) {
                        model.clearAccountError()
                        showSignInOptions = false
                    }
                }
            }
            WelcomeScreen(
                state = state,
                canSignIn = model.canSignIn(),
                onSignIn = model::signIn,
                onContinueWithoutAccount = if (showSignInOptions) {
                    {
                        model.clearAccountError()
                        showSignInOptions = false
                    }
                } else {
                    model::continueWithoutAccount
                },
                onOpenDeveloperSettings = { showSettings = true },
                onRemoveDownloads = model::removeDownloads,
                onCloseModal = if (showSignInOptions) {
                    {
                        model.clearAccountError()
                        showSignInOptions = false
                    }
                } else {
                    null
                },
            )
        }

        else -> {
            val formatContext = resolveRegionalFormatContext()
            CompositionLocalProvider(LocalRegionalFormatContext provides formatContext) {
                NotesScreen(
                    model,
                    state,
                    onOpenSettings = { showSettings = true },
                    onSignIn = { showSignInOptions = true },
                )
            }
        }
    }
    if (showSettings) {
        AdaptiveDialog(
            onDismissRequest = { if (!state.isAccountBusy) closeSettings() },
            dismissOnBackPress = !state.isAccountBusy,
        ) {
            settings()
        }
    }
}

private val LocalRegionalFormatContext = compositionLocalOf<Context?> { null }

/** Regional display preferences are independent of Android 13's per-app translation choice. */
@Composable
private fun resolveRegionalFormatContext(): Context {
    val context = LocalContext.current
    val configuration = LocalConfiguration.current
    return remember(context, configuration) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return@remember context
        val locales = context.getSystemService(LocaleManager::class.java).systemLocales
        if (locales == configuration.locales) return@remember context
        context.createConfigurationContext(Configuration(configuration).apply { setLocales(locales) })
    }
}

@Composable
internal fun regionalFormatContext(): Context = LocalRegionalFormatContext.current ?: resolveRegionalFormatContext()

@Composable
internal fun entryDate(entry: LogEntry): String = formattedDateTime(displayTime(entry))

/** [instant] as a date and time in the device's regional format. */
@Composable
internal fun formattedDateTime(instant: Instant): String {
    val context = regionalFormatContext()
    val date = remember(instant) { Date.from(instant) }
    val (day, time) = remember(date, context) {
        DateFormat.getDateFormat(context).format(date) to DateFormat.getTimeFormat(context).format(date)
    }
    return stringResource(R.string.entry_date_time, day, time)
}

@Composable
internal fun LabeledSwitch(label: Int, checked: Boolean, enabled: Boolean = true, onCheckedChange: (Boolean) -> Unit) {
    Row(
        modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp)
            .toggleable(value = checked, enabled = enabled, role = Role.Switch, onValueChange = onCheckedChange),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(stringResource(label), modifier = Modifier.weight(1f))
        Switch(checked = checked, enabled = enabled, onCheckedChange = null)
    }
}

@Composable
internal fun ErrorText(resource: Int) = ErrorText(stringResource(resource))

@Composable
internal fun ErrorText(text: String) {
    Text(
        text,
        modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
        color = MaterialTheme.colorScheme.error,
    )
}

/** Shown while the launch connection opens the account and offline store off the main thread. */
@Composable
private fun OpeningNotebook() {
    val label = stringResource(R.string.opening_notebook)
    Box(
        modifier = Modifier
            .fillMaxSize()
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) {
        CircularProgressIndicator()
    }
}
