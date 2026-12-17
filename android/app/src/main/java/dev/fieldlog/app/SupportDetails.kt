package dev.fieldlog.app

import android.content.ClipData
import android.content.ClipboardManager
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import uniffi.fieldlog_core.ErrorReport

/** How much of the request ID is shown. The IDs are random, so this is enough to find one request in the log. */
private const val REFERENCE_LENGTH = 8

/**
 * The [report] of a failed request, and the [message] resource it was shown with.
 * It belongs to the error on screen only while that shows the same message.
 */
internal data class RequestFailure(val message: Int, val report: ErrorReport)

/** The report to show below [error], if a request caused it. */
internal fun RequestFailure?.reportFor(error: Int): ErrorReport? = this?.takeIf { it.message == error }?.report

/** The first characters of the request ID, or null when the backend sent none. */
internal fun ErrorReport.reference(): String? = requestId?.take(REFERENCE_LENGTH)

/** Untranslated details for a developer, or null in a release build. */
internal fun ErrorReport.debugText(showsEverything: Boolean): String? {
    if (!showsEverything) return null
    return listOfNotNull(
        "code: $code",
        status?.let { "status: $it" },
        "detail: $detail",
        requestId?.let { "request ID: $it" },
    ).joinToString("\n")
}

/** Shows the localized [error], with the support details of the request that caused it. */
@Composable
internal fun ErrorText(error: Int, failure: RequestFailure?) {
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        ErrorText(error)
        failure.reportFor(error)?.let { SupportDetails(it) }
    }
}

@Composable
internal fun SupportDetails(report: ErrorReport, showsEverything: Boolean = BuildConfig.DEBUG) {
    val context = LocalContext.current
    val reference = report.reference()?.let { stringResource(R.string.error_reference, it) }
    Text(
        listOfNotNull(report.code, reference).joinToString(" · "),
        modifier = Modifier.testTag("supportCode"),
        style = MaterialTheme.typography.bodySmall,
    )
    report.debugText(showsEverything)?.let { details ->
        Text(details, style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace)
        TextButton(onClick = {
            context.getSystemService(ClipboardManager::class.java)
                ?.setPrimaryClip(ClipData.newPlainText(report.code, details))
        }) {
            Text(stringResource(R.string.copy_error_details))
        }
    }
}
