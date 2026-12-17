package dev.fieldlog.app

import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Create
import androidx.compose.material.icons.filled.Place
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import uniffi.fieldlog_core.SignInIntent
import uniffi.fieldlog_core.brokerOptions

/** Actions the welcome screen can retry after an error. */
private enum class WelcomeAction { CreateAccount, SignIn, WithoutAccount }

/**
 * First-run screen offering sign-in, account creation, or device-only use.
 * Shows progress while an account operation runs and a retryable error when it fails.
 */
@Composable
internal fun WelcomeScreen(
    state: FieldlogUiState,
    canSignIn: Boolean,
    onSignIn: (SignInIntent) -> Unit,
    onContinueWithoutAccount: () -> Unit,
    onOpenDeveloperSettings: () -> Unit,
    onRemoveDownloads: () -> Unit,
    onCloseModal: (() -> Unit)? = null,
) {
    var lastAction by rememberSaveable { mutableStateOf<WelcomeAction?>(null) }
    val run = { action: WelcomeAction ->
        lastAction = action
        when (action) {
            WelcomeAction.CreateAccount -> onSignIn(SignInIntent.CREATE_ACCOUNT)
            WelcomeAction.SignIn -> onSignIn(SignInIntent.SIGN_IN)
            WelcomeAction.WithoutAccount -> onContinueWithoutAccount()
        }
    }
    val enabled = !state.isAccountBusy
    Surface(Modifier.fillMaxSize()) {
        BoxWithConstraints(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing)) {
            Column(
                Modifier
                    .verticalScroll(rememberScrollState())
                    .heightIn(min = maxHeight)
                    .padding(horizontal = 24.dp, vertical = 16.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                if (onCloseModal != null) {
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                        IconButton(onClick = onCloseModal, enabled = enabled) {
                            Icon(Icons.Default.Close, contentDescription = stringResource(R.string.offline_close_draft))
                        }
                    }
                }
                Spacer(Modifier.weight(1f))
                AppIcon()
                if (state.canRemoveDownloads) {
                    TextButton(onClick = onRemoveDownloads, enabled = enabled) {
                        Text(stringResource(R.string.remove_downloads))
                    }
                }
                Text(
                    stringResource(R.string.app_name),
                    Modifier.padding(top = 16.dp).semantics { heading() },
                    style = MaterialTheme.typography.headlineLarge,
                )
                Text(
                    stringResource(R.string.welcome_tagline),
                    Modifier.padding(top = 8.dp),
                    style = MaterialTheme.typography.titleMedium,
                    textAlign = TextAlign.Center,
                )
                Column(
                    Modifier.padding(vertical = 24.dp).widthIn(max = 480.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    Feature(Icons.Default.Create, R.string.welcome_feature_capture)
                    Feature(Icons.Default.Place, R.string.welcome_feature_map)
                    Feature(Icons.Default.CheckCircle, R.string.welcome_feature_offline)
                }
                Spacer(Modifier.weight(1f))
                Column(
                    Modifier.fillMaxWidth().widthIn(max = 480.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    val brokers = remember(state.authIssuer) { brokerOptions(state.authIssuer) }
                    if (canSignIn && brokers.registration) {
                        val buttonModifier = Modifier.fillMaxWidth().heightIn(min = 48.dp)
                        FilledTonalButton(
                            onClick = { run(WelcomeAction.CreateAccount) },
                            enabled = enabled,
                            modifier = buttonModifier,
                        ) {
                            Text(stringResource(R.string.welcome_create_account))
                        }
                        TextButton(onClick = { run(WelcomeAction.SignIn) }, enabled = enabled) {
                            Text(stringResource(R.string.auth_sign_in))
                        }
                    }
                    TextButton(
                        onClick = { run(WelcomeAction.WithoutAccount) },
                        enabled = enabled,
                        colors = ButtonDefaults.textButtonColors(
                            contentColor = MaterialTheme.colorScheme.onSurfaceVariant,
                        ),
                    ) { Text(stringResource(R.string.welcome_without_account)) }
                    if (state.isAccountBusy) {
                        Row(
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            CircularProgressIndicator(Modifier.size(20.dp))
                            Text(stringResource(R.string.welcome_signing_in))
                        }
                    }
                    state.accountError?.let { error ->
                        ErrorText(error)
                        val action = lastAction
                        if (action != null && error != R.string.auth_issuer_required) {
                            TextButton(onClick = { run(action) }, enabled = enabled) {
                                Text(stringResource(R.string.retry))
                            }
                        }
                    }
                    if (BuildConfig.DEBUG) {
                        TextButton(onClick = onOpenDeveloperSettings, enabled = enabled) {
                            Text(stringResource(R.string.developer_settings))
                        }
                    }
                    PublicPageLinks()
                }
            }
        }
    }
}

@Composable
private fun AppIcon() {
    Box(Modifier.size(96.dp).clip(RoundedCornerShape(24.dp))) {
        Image(painterResource(R.drawable.fieldlog_icon_background), null, Modifier.fillMaxSize())
        Image(painterResource(R.drawable.fieldlog_icon_foreground), null, Modifier.fillMaxSize())
    }
}

@Composable
private fun Feature(icon: ImageVector, text: Int) {
    Row(horizontalArrangement = Arrangement.spacedBy(16.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(icon, null, tint = MaterialTheme.colorScheme.primary)
        Text(stringResource(text), style = MaterialTheme.typography.bodyLarge)
    }
}
