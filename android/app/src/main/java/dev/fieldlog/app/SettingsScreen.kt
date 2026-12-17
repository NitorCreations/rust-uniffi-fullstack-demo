package dev.fieldlog.app

import android.os.Build
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import uniffi.fieldlog_core.AccountProfile
import uniffi.fieldlog_core.SignInIntent
import uniffi.fieldlog_core.brokerOptions
import uniffi.fieldlog_core.coreVersion

/** Confirmation steps for the account actions in [SettingsScreen]. */
private enum class AccountDialog { SignOut, DeleteExplain, DeleteConfirm }

/**
 * Full-screen settings with the account, note defaults, and (in debug builds) developer configuration.
 * Back is disabled while an account operation runs.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SettingsScreen(
    state: FieldlogUiState,
    onBack: () -> Unit,
    canSignIn: (String, String) -> Boolean,
    onSave: (String, Boolean) -> Int?,
    onLoadMapsByDefaultChange: (Boolean) -> Unit,
    appearance: AppAppearance,
    onAppearanceChange: (AppAppearance) -> Unit,
    onSignIn: (String, SignInIntent) -> Unit,
    onSignOut: () -> Unit,
    onDeleteAccount: () -> Unit,
    onConfirmTransfer: (TransferDestination) -> Unit,
    onRetryTransfer: () -> Unit,
    onDevelopmentMode: () -> Unit,
    onRemoveDownloads: () -> Unit,
    onClearAccountError: () -> Unit,
) {
    var address by rememberSaveable(state.backendOverride) { mutableStateOf(state.backendOverride) }
    var issuer by rememberSaveable(state.authIssuer) { mutableStateOf(state.authIssuer) }
    var error by rememberSaveable { mutableStateOf<Int?>(null) }
    var saved by rememberSaveable { mutableStateOf(false) }
    var dialog by rememberSaveable { mutableStateOf<AccountDialog?>(null) }
    var lastDelete by rememberSaveable { mutableStateOf(false) }
    val busy = state.isAccountBusy
    BackHandler { if (!busy) onBack() }
    val signIn = { intent: SignInIntent ->
        lastDelete = false
        // Debug builds apply the developer fields before opening the identity provider.
        val result = if (BuildConfig.DEBUG) onSave(address, state.attachLocationByDefault) else null
        error = result
        if (result == null) onSignIn(if (BuildConfig.DEBUG) issuer else state.authIssuer, intent)
    }
    val scrollBehavior = TopAppBarDefaults.pinnedScrollBehavior()
    val version = remember { coreVersion() }
    val brokers = remember(issuer) { brokerOptions(issuer) }
    Scaffold(
        modifier = Modifier.nestedScroll(scrollBehavior.nestedScrollConnection),
        contentWindowInsets = WindowInsets.safeDrawing,
        topBar = {
            TopAppBar(
                scrollBehavior = scrollBehavior,
                title = { Text(stringResource(R.string.settings)) },
                navigationIcon = {
                    IconButton(onClick = onBack, enabled = !busy) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, stringResource(R.string.back))
                    }
                },
            )
        },
    ) { padding ->
        Column(
            Modifier
                .padding(padding)
                .fillMaxSize()
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            SectionTitle(R.string.auth_account)
            when (state.accountMode) {
                AccountMode.SignedIn -> SignedInAccount(
                    state = state,
                    onConfirmTransfer = onConfirmTransfer,
                    onRetryTransfer = onRetryTransfer,
                    onSignOut = {
                        lastDelete = false
                        dialog = AccountDialog.SignOut
                    },
                    onDelete = {
                        lastDelete = true
                        dialog = AccountDialog.DeleteExplain
                    },
                )

                AccountMode.SessionExpired -> {
                    Text(stringResource(R.string.settings_session_expired))
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        if (canSignIn(issuer, address)) {
                            FilledTonalButton(onClick = { signIn(SignInIntent.SIGN_IN) }, enabled = !busy) {
                                Text(stringResource(R.string.auth_sign_in_again))
                            }
                        }
                        TextButton(onClick = { dialog = AccountDialog.SignOut }, enabled = !busy) {
                            Text(stringResource(R.string.auth_sign_out))
                        }
                    }
                }

                else -> {
                    Text(stringResource(R.string.settings_not_signed_in), style = MaterialTheme.typography.titleSmall)
                    if (state.accountMode == AccountMode.Local) Text(stringResource(R.string.settings_local_notes))
                    if (canSignIn(issuer, address)) {
                        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            FilledTonalButton(onClick = { signIn(SignInIntent.SIGN_IN) }, enabled = !busy) {
                                Text(stringResource(R.string.auth_sign_in))
                            }
                            if (brokers.registration) {
                                OutlinedButton(onClick = { signIn(SignInIntent.CREATE_ACCOUNT) }, enabled = !busy) {
                                    Text(stringResource(R.string.welcome_create_account))
                                }
                            }
                        }
                    }
                }
            }
            if (state.canRemoveDownloads && !state.isSignedIn) {
                TextButton(onClick = onRemoveDownloads, enabled = !busy) {
                    Text(stringResource(R.string.remove_downloads))
                }
            }
            if (busy) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    CircularProgressIndicator(Modifier.size(20.dp))
                    Text(stringResource(if (lastDelete) R.string.account_deleting else R.string.auth_updating))
                }
            }
            state.accountError?.let { accountError ->
                ErrorText(accountError)
                if (lastDelete && state.accountMode == AccountMode.SignedIn) {
                    TextButton(onClick = onDeleteAccount, enabled = !busy) { Text(stringResource(R.string.retry)) }
                }
            }
            HorizontalDivider()
            PublicPageLinks(includeSupport = true)
            HorizontalDivider()
            SectionTitle(R.string.settings_notes)
            LabeledSwitch(
                R.string.location_default,
                state.attachLocationByDefault,
                enabled = !busy,
                onCheckedChange = { error = onSave(state.backendOverride, it) },
            )
            Text(
                stringResource(R.string.location_default_help),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            LabeledSwitch(
                R.string.map_load_default,
                state.loadMapsByDefault,
                enabled = !busy,
                onCheckedChange = onLoadMapsByDefaultChange,
            )
            Text(
                stringResource(R.string.map_disclosure),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            if (!BuildConfig.DEBUG) error?.let { ErrorText(it) }
            HorizontalDivider()
            SectionTitle(R.string.settings_appearance)
            AppearancePicker(appearance, onAppearanceChange)
            if (hasAppLanguageSettings(Build.VERSION.SDK_INT)) {
                HorizontalDivider()
                SectionTitle(R.string.settings_language)
                AppLanguageLink()
            }
            if (BuildConfig.DEBUG) {
                HorizontalDivider()
                SectionTitle(R.string.settings_developer)
                OutlinedTextField(
                    value = address,
                    onValueChange = {
                        address = it
                        error = null
                        saved = false
                        onClearAccountError()
                    },
                    label = { Text(stringResource(R.string.backend_url)) },
                    placeholder = { Text(BuildConfig.API_BASE_URL) },
                    isError = error != null,
                    supportingText = {
                        val configurationError = error
                        when {
                            configurationError != null -> ErrorText(configurationError)
                            saved -> Text(stringResource(R.string.settings_saved))
                            else -> Text(stringResource(R.string.backend_url_help))
                        }
                    },
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                    modifier = Modifier.fillMaxWidth(),
                    enabled = !busy,
                    singleLine = true,
                )
                OutlinedTextField(
                    value = issuer,
                    onValueChange = {
                        issuer = it
                        onClearAccountError()
                    },
                    label = { Text(stringResource(R.string.auth_issuer)) },
                    placeholder = { Text(stringResource(R.string.auth_issuer_example)) },
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                    modifier = Modifier.fillMaxWidth(),
                    enabled = !busy && !state.isSignedIn,
                    singleLine = true,
                )
                FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    TextButton(
                        enabled = !busy,
                        onClick = {
                            error = onSave(address, state.attachLocationByDefault)
                            saved = error == null
                        },
                    ) { Text(stringResource(R.string.settings_apply)) }
                    if (!state.isSignedIn && state.accountMode != AccountMode.Anonymous) {
                        TextButton(onClick = onDevelopmentMode, enabled = !busy) {
                            Text(stringResource(R.string.auth_development_mode))
                        }
                    }
                }
                Text(
                    stringResource(R.string.auth_help),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            HorizontalDivider()
            Text(
                stringResource(R.string.core_version, version),
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
    when (dialog) {
        AccountDialog.SignOut -> SignOutDialog(
            pendingCount = state.pending.size,
            onDismiss = { dialog = null },
            onConfirm = {
                dialog = null
                onSignOut()
            },
        )

        AccountDialog.DeleteExplain -> AlertDialog(
            onDismissRequest = { dialog = null },
            title = { Text(stringResource(R.string.account_delete_question)) },
            text = { Text(stringResource(R.string.account_delete_explanation)) },
            confirmButton = {
                TextButton(onClick = { dialog = AccountDialog.DeleteConfirm }) {
                    Text(stringResource(R.string.account_delete_continue))
                }
            },
            dismissButton = { TextButton(onClick = { dialog = null }) { Text(stringResource(R.string.cancel)) } },
        )

        AccountDialog.DeleteConfirm -> AlertDialog(
            onDismissRequest = { dialog = null },
            properties = DialogProperties(dismissOnClickOutside = false),
            title = { Text(stringResource(R.string.account_delete_final_question)) },
            text = { Text(stringResource(R.string.account_delete_final_explanation)) },
            confirmButton = {
                TextButton(
                    onClick = {
                        dialog = null
                        onDeleteAccount()
                    },
                    colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error),
                ) { Text(stringResource(R.string.account_delete_confirm)) }
            },
            dismissButton = { TextButton(onClick = { dialog = null }) { Text(stringResource(R.string.cancel)) } },
        )

        null -> Unit
    }
}

@Composable
private fun SignedInAccount(
    state: FieldlogUiState,
    onConfirmTransfer: (TransferDestination) -> Unit,
    onRetryTransfer: () -> Unit,
    onSignOut: () -> Unit,
    onDelete: () -> Unit,
) {
    val context = LocalContext.current
    val profile = state.accountProfile
    val busy = state.isAccountBusy
    Row(horizontalArrangement = Arrangement.spacedBy(16.dp), verticalAlignment = Alignment.CenterVertically) {
        InitialsAvatar(profile)
        Column {
            Text(
                profile?.displayName ?: stringResource(R.string.account_unnamed),
                style = MaterialTheme.typography.titleMedium,
            )
            profile?.email?.let {
                Text(
                    it,
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
    }
    val destination = state.transferDestination
    state.transferError?.let {
        ErrorText(it)
        TextButton(onClick = onRetryTransfer, enabled = !busy && !state.isTransferring) {
            Text(stringResource(R.string.retry))
        }
    }
    if (destination != null && state.hasDeviceNotes && state.transferError == null) {
        val identity = profile?.email?.takeIf { it.isNotBlank() }
            ?: profile?.displayName?.takeIf { it.isNotBlank() } ?: destination.scope
        // Never restore a pending confirmation across an account, backend, or process change.
        var review by remember(destination, identity) { mutableStateOf(false) }
        OutlinedButton(onClick = { review = true }, enabled = !busy && !state.isTransferring) {
            Text(stringResource(R.string.transfer_review))
        }
        if (review) {
            AlertDialog(
                onDismissRequest = { review = false },
                title = { Text(stringResource(R.string.transfer_question)) },
                text = { Text(stringResource(R.string.transfer_details, identity, destination.backend)) },
                confirmButton = {
                    TextButton(onClick = {
                        review = false
                        onConfirmTransfer(destination)
                    }, enabled = !busy && !state.isTransferring) { Text(stringResource(R.string.transfer_move)) }
                },
                dismissButton = {
                    TextButton(onClick = { review = false }) { Text(stringResource(R.string.transfer_keep)) }
                },
            )
        }
    }
    state.accountManagementUrl?.let { url ->
        Column {
            TextButton(onClick = { context.openExternalPage(url) }, enabled = !busy) {
                Text(stringResource(R.string.account_manage))
            }
            Text(
                stringResource(R.string.account_manage_help),
                Modifier.padding(horizontal = 12.dp),
                style = MaterialTheme.typography.bodySmall,
            )
        }
    }
    TextButton(onClick = onSignOut, enabled = !busy) { Text(stringResource(R.string.auth_sign_out)) }
    TextButton(
        onClick = onDelete,
        enabled = !busy,
        colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error),
    ) { Text(stringResource(R.string.account_delete)) }
}

@Composable
private fun InitialsAvatar(profile: AccountProfile?) {
    val source = profile?.displayName?.takeIf { it.isNotBlank() } ?: profile?.email.orEmpty()
    val initials = source.split(' ', '.', '@').filter { it.isNotBlank() }.take(2)
        .joinToString("") { it.first().uppercase() }
    Box(
        Modifier
            .size(48.dp)
            .background(MaterialTheme.colorScheme.primaryContainer, CircleShape)
            .clearAndSetSemantics {},
        contentAlignment = Alignment.Center,
    ) {
        Text(
            initials.ifEmpty { "?" },
            style = MaterialTheme.typography.titleMedium,
            color = MaterialTheme.colorScheme.onPrimaryContainer,
        )
    }
}

@Composable
private fun SignOutDialog(pendingCount: Int, onDismiss: () -> Unit, onConfirm: () -> Unit) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.account_sign_out_question)) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(stringResource(R.string.account_sign_out_confirmation))
                if (pendingCount > 0) {
                    Text(
                        pluralStringResource(R.plurals.account_sign_out_pending, pendingCount, pendingCount),
                        color = MaterialTheme.colorScheme.error,
                    )
                }
            }
        },
        confirmButton = { TextButton(onClick = onConfirm) { Text(stringResource(R.string.auth_sign_out)) } },
        dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.cancel)) } },
    )
}

@Composable
private fun SectionTitle(text: Int) {
    Text(stringResource(text), Modifier.semantics { heading() }, style = MaterialTheme.typography.titleMedium)
}
