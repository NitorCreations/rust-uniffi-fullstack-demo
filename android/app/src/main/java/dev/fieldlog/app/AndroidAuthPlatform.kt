package dev.fieldlog.app

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import androidx.browser.customtabs.CustomTabsIntent
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import uniffi.fieldlog_core.AuthException
import uniffi.fieldlog_core.AuthPlatform
import java.lang.ref.WeakReference
import java.util.UUID

internal const val ANDROID_HTTPS_CALLBACK_PATH = "/auth/callback/android"

internal class AndroidAuthPlatform(context: Context) : AuthPlatform {
    private val applicationContext = context.applicationContext
    private val secrets = KeystoreAuthStore(applicationContext)

    /** Ephemeral in-memory browser authorization used only for fresh account-deletion reauthentication. */
    override suspend fun authorize(url: String): String? = EphemeralReauthBridge.open(applicationContext, url)
    override fun loadSecret(key: String): String? = secrets.load(key)
    override fun saveSecret(key: String, value: String) = secrets.save(key, value)
    override fun clearSecret(key: String) = secrets.clear(key)
    override fun preferredLanguage(): String? =
        applicationContext.resources.configuration.locales.takeIf { !it.isEmpty }?.get(0)?.toLanguageTag()
}

internal class BrowserAuthorizationActivity : Activity() {
    private var requestId: String? = null
    private var durableSignIn = false
    private var browserLaunched = false
    private var leftActivity = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val url = intent.getStringExtra(AUTHORIZATION_URL)
        durableSignIn = intent.getBooleanExtra(DURABLE_SIGN_IN, false)
        requestId = intent.getStringExtra(REQUEST_ID)
        if (url == null ||
            (!durableSignIn && (requestId == null || !EphemeralReauthBridge.attach(requestId!!, this)))
        ) {
            finish()
            return
        }
        if (savedInstanceState != null) {
            browserLaunched = savedInstanceState.getBoolean(BROWSER_LAUNCHED)
            leftActivity = savedInstanceState.getBoolean(LEFT_ACTIVITY)
            return
        }
        try {
            CustomTabsIntent.Builder().build().launchUrl(this, Uri.parse(url))
            browserLaunched = true
        } catch (_: ActivityNotFoundException) {
            notifyFailure()
            finish()
        } catch (_: SecurityException) {
            notifyFailure()
            finish()
        }
    }

    override fun onResume() {
        super.onResume()
        if (browserLaunched && leftActivity) {
            if (durableSignIn) {
                startActivity(
                    Intent(this, MainActivity::class.java)
                        .addFlags(
                            Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or
                                Intent.FLAG_ACTIVITY_SINGLE_TOP,
                        )
                        .putExtra(MainActivity.EXTRA_AUTH_CANCELLED, true),
                )
                finish()
            } else if (requestId?.let(EphemeralReauthBridge::consumeRejectedRedirect) == true) {
                // A redirect with the wrong state returned here instead of to the browser, so reopen the browser.
                intent.getStringExtra(AUTHORIZATION_URL)?.let { url ->
                    try {
                        CustomTabsIntent.Builder().build().launchUrl(this, Uri.parse(url))
                    } catch (_: ActivityNotFoundException) {
                        notifyFailure()
                        finish()
                    }
                }
            } else {
                requestId?.let(EphemeralReauthBridge::cancel)
            }
        }
    }

    override fun onPause() {
        super.onPause()
        if (browserLaunched) leftActivity = true
    }

    override fun onSaveInstanceState(outState: Bundle) {
        outState.putBoolean(BROWSER_LAUNCHED, browserLaunched)
        outState.putBoolean(LEFT_ACTIVITY, leftActivity)
        super.onSaveInstanceState(outState)
    }

    override fun onDestroy() {
        if (!isChangingConfigurations && !durableSignIn) requestId?.let(EphemeralReauthBridge::cancel)
        super.onDestroy()
    }

    private fun notifyFailure() {
        if (durableSignIn) {
            startActivity(
                Intent(this, MainActivity::class.java)
                    .addFlags(
                        Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or
                            Intent.FLAG_ACTIVITY_SINGLE_TOP,
                    )
                    .putExtra(MainActivity.EXTRA_AUTH_LAUNCH_FAILED, true),
            )
        } else {
            requestId?.let(EphemeralReauthBridge::fail)
        }
    }

    internal companion object {
        const val REQUEST_ID = "requestId"
        const val AUTHORIZATION_URL = "authorizationUrl"
        const val DURABLE_SIGN_IN = "durableSignIn"
        private const val BROWSER_LAUNCHED = "browserLaunched"
        private const val LEFT_ACTIVITY = "leftActivity"

        fun launchDurableSignIn(context: Context, authorizationUrl: String) {
            val uri = Uri.parse(authorizationUrl)
            if (!uri.isHierarchical || !uri.scheme.equals("https", ignoreCase = true) || uri.host.isNullOrEmpty()) {
                throw AuthException.Platform()
            }
            if (uri.getQueryParameters("state").singleOrNull().isNullOrEmpty()) {
                throw AuthException.Platform()
            }
            val intent = Intent(context, BrowserAuthorizationActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                .putExtra(AUTHORIZATION_URL, authorizationUrl)
                .putExtra(DURABLE_SIGN_IN, true)
            try {
                context.startActivity(intent)
            } catch (_: ActivityNotFoundException) {
                throw AuthException.Platform()
            } catch (_: SecurityException) {
                throw AuthException.Platform()
            }
        }
    }
}

internal class AuthRedirectActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val callback = intent?.data
        if (intent?.action == Intent.ACTION_VIEW && callback != null && isAllowedRedirectCallback(callback)) {
            when (EphemeralReauthBridge.handleRedirect(callback)) {
                EphemeralRedirectResult.Completed -> {
                    startActivity(
                        Intent(this, MainActivity::class.java)
                            .addFlags(
                                Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or
                                    Intent.FLAG_ACTIVITY_SINGLE_TOP,
                            ),
                    )
                }

                EphemeralRedirectResult.RejectedState -> Unit

                EphemeralRedirectResult.NotActive -> {
                    // Process-death-safe durable sign-in handoff: cold-starts MainActivity if the process died.
                    startActivity(
                        Intent(this, MainActivity::class.java)
                            .addFlags(
                                Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or
                                    Intent.FLAG_ACTIVITY_SINGLE_TOP,
                            )
                            .putExtra(MainActivity.EXTRA_AUTH_CALLBACK, callback.toString()),
                    )
                }
            }
        }
        finish()
    }
}

internal fun isAllowedRedirectCallback(
    callback: Uri,
    isDebug: Boolean = BuildConfig.DEBUG,
    httpsHost: String = BuildConfig.AUTH_CALLBACK_HOST,
): Boolean = isAllowedRedirectCallbackUrl(callback.toString(), isDebug, httpsHost)

internal fun isAllowedRedirectCallbackUrl(
    callbackUrl: String,
    isDebug: Boolean = BuildConfig.DEBUG,
    httpsHost: String = BuildConfig.AUTH_CALLBACK_HOST,
): Boolean {
    val uri = try {
        java.net.URI(callbackUrl)
    } catch (_: java.net.URISyntaxException) {
        return false
    }
    if (uri.rawFragment != null) return false
    val isVerifiedHttps = httpsHost.isNotEmpty() &&
        uri.scheme.equals("https", ignoreCase = true) &&
        uri.host.equals(httpsHost, ignoreCase = true) &&
        uri.port == -1 &&
        uri.userInfo == null &&
        uri.path == ANDROID_HTTPS_CALLBACK_PATH
    if (isVerifiedHttps) return true
    if (!isDebug) return false
    return uri.scheme in setOf("dev.fieldlog.android-debug", "dev.fieldlog.android-test") &&
        uri.rawAuthority == null &&
        uri.path == "/oauth2redirect"
}

private enum class EphemeralRedirectResult { Completed, RejectedState, NotActive }

/** In-memory bridge reserved strictly for destructive account-deletion reauthentication, never sign-in. */
private object EphemeralReauthBridge {
    private class Request(val id: String, val state: String) {
        val result = CompletableDeferred<String?>()
        var activity: WeakReference<BrowserAuthorizationActivity>? = null
        var rejectedRedirect = false
    }

    private val mutex = Mutex()
    private var current: Request? = null

    suspend fun open(context: Context, url: String): String? {
        val uri = Uri.parse(url)
        if (!uri.isHierarchical || !uri.scheme.equals("https", ignoreCase = true) || uri.host.isNullOrEmpty()) {
            throw AuthException.Platform()
        }
        val state = uri.getQueryParameters("state").singleOrNull()
        if (state.isNullOrEmpty()) throw AuthException.Platform()
        return mutex.withLock {
            withContext(Dispatchers.Main.immediate) {
                val request = Request(UUID.randomUUID().toString(), state)
                current = request
                try {
                    val intent = Intent(context, BrowserAuthorizationActivity::class.java)
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                        .putExtra(BrowserAuthorizationActivity.REQUEST_ID, request.id)
                        .putExtra(BrowserAuthorizationActivity.AUTHORIZATION_URL, url)
                        .putExtra(BrowserAuthorizationActivity.DURABLE_SIGN_IN, false)
                    try {
                        context.startActivity(intent)
                    } catch (_: ActivityNotFoundException) {
                        throw AuthException.Platform()
                    } catch (_: SecurityException) {
                        throw AuthException.Platform()
                    }
                    request.result.await()
                } finally {
                    if (current === request) current = null
                    request.activity?.get()?.finish()
                }
            }
        }
    }

    fun attach(id: String, activity: BrowserAuthorizationActivity): Boolean {
        val request = current ?: return false
        if (request.id != id) return false
        request.activity = WeakReference(activity)
        return true
    }

    fun handleRedirect(callback: Uri): EphemeralRedirectResult {
        val request = current ?: return EphemeralRedirectResult.NotActive
        return if (callback.getQueryParameters("state").singleOrNull() == request.state &&
            request.result.complete(callback.toString())
        ) {
            EphemeralRedirectResult.Completed
        } else {
            request.rejectedRedirect = true
            EphemeralRedirectResult.RejectedState
        }
    }

    /** Returns whether a rejected redirect is pending for [id], clearing the flag. */
    fun consumeRejectedRedirect(id: String): Boolean {
        val request = current?.takeIf { it.id == id } ?: return false
        return request.rejectedRedirect.also { request.rejectedRedirect = false }
    }

    fun cancel(id: String) {
        current?.takeIf { it.id == id }?.result?.complete(null)
    }

    fun fail(id: String) {
        current?.takeIf { it.id == id }?.result?.completeExceptionally(AuthException.Platform())
    }
}
