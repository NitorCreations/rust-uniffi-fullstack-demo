package dev.fieldlog.app

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.widget.Toast
import androidx.browser.customtabs.CustomTabsIntent
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp

/** Opens the published pages in the browser, including for signed-out and device-only notebooks. */
@Composable
internal fun PublicPageLinks(includeSupport: Boolean = false) {
    if (BuildConfig.PUBLIC_SITE_HOST.isEmpty()) return
    val context = LocalContext.current
    val pages = buildList {
        add(R.string.welcome_terms to "/terms/")
        add(R.string.welcome_privacy to "/privacy/")
        if (includeSupport) {
            add(R.string.public_support to "/support/")
            add(R.string.public_deletion to "/account/delete")
        }
    }
    FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp, Alignment.CenterHorizontally)) {
        for ((label, path) in pages) {
            TextButton(onClick = { context.openExternalPage("https://${BuildConfig.PUBLIC_SITE_HOST}$path") }) {
                Text(stringResource(label))
            }
        }
    }
}

/**
 * Opens [url] in a Custom Tab.
 * Browsers without Custom Tabs support still handle the underlying view intent.
 * If none can, a plain view intent is tried before showing a short message.
 */
internal fun Context.openExternalPage(url: String) {
    val uri = Uri.parse(url)
    try {
        CustomTabsIntent.Builder().build().launchUrl(this, uri)
    } catch (_: ActivityNotFoundException) {
        try {
            startActivity(Intent(Intent.ACTION_VIEW, uri).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        } catch (_: ActivityNotFoundException) {
            Toast.makeText(this, R.string.browser_unavailable, Toast.LENGTH_SHORT).show()
        }
    }
}
