package dev.fieldlog.app

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import uniffi.fieldlog_core.EraseState

/** A locked, content-free screen. Receipt checks neither sign in nor open an offline store. */
@Composable
internal fun ErasureScreen(state: FieldlogUiState, retry: () -> Unit, reauthorize: () -> Unit, done: () -> Unit) {
    var confirmResend by rememberSaveable { mutableStateOf(false) }
    if (confirmResend && state.erasure == EraseState.UNCONFIRMED) {
        AlertDialog(
            onDismissRequest = { confirmResend = false },
            title = { Text(stringResource(R.string.erasure_retry_title)) },
            text = { Text(stringResource(R.string.erasure_retry_detail)) },
            confirmButton = {
                TextButton(onClick = {
                    confirmResend = false
                    reauthorize()
                }) { Text(stringResource(R.string.account_delete_continue)) }
            },
            dismissButton = {
                TextButton(onClick = { confirmResend = false }) { Text(stringResource(R.string.cancel)) }
            },
        )
    }
    Scaffold(contentWindowInsets = WindowInsets.safeDrawing) { padding ->
        Column(
            Modifier.padding(padding).fillMaxSize().verticalScroll(rememberScrollState()).padding(24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(
                stringResource(R.string.erasure_title),
                modifier = Modifier.semantics { heading() },
                style = MaterialTheme.typography.headlineSmall,
            )
            if (state.checkingErasure) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    CircularProgressIndicator(Modifier.size(20.dp))
                    Text(stringResource(R.string.erasure_checking))
                }
            } else {
                val status = when (state.erasure) {
                    EraseState.PROVIDER_PENDING -> R.string.erasure_provider_pending
                    EraseState.COMPLETE -> R.string.erasure_provider_complete
                    EraseState.CREDENTIAL_FAILURE -> R.string.erasure_credentials_failed
                    EraseState.FILE_FAILURE -> R.string.erasure_files_failed
                    else -> R.string.erasure_unconfirmed
                }
                Text(stringResource(status))
                if (state.erasure == EraseState.COMPLETE || state.erasure == EraseState.PROVIDER_PENDING) {
                    Text(
                        stringResource(R.string.erasure_device_complete),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                if (state.erasure == EraseState.COMPLETE) {
                    Button(onClick = done) { Text(stringResource(R.string.erasure_done)) }
                } else {
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Button(onClick = retry, enabled = !state.isAccountBusy) {
                            Text(stringResource(R.string.retry))
                        }
                        if (state.erasure == EraseState.UNCONFIRMED) {
                            OutlinedButton(
                                onClick = { confirmResend = true },
                                enabled = !state.isAccountBusy,
                                colors = ButtonDefaults.outlinedButtonColors(
                                    contentColor = MaterialTheme.colorScheme.error,
                                ),
                            ) {
                                Text(stringResource(R.string.erasure_reauthorize))
                            }
                        }
                    }
                }
                state.accountError?.let { ErrorText(it) }
            }
        }
    }
}
