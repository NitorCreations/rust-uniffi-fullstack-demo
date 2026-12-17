package dev.fieldlog.app

import android.accessibilityservice.AccessibilityService
import android.app.Activity
import android.app.Instrumentation
import android.content.Intent
import android.net.Uri
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.async
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.fieldlog_core.AuthException
import java.util.UUID

class AndroidAuthPlatformTest {
    @Test
    fun rejectsNonHttpsAndMissingState() = runBlocking {
        val platform = AndroidAuthPlatform(InstrumentationRegistry.getInstrumentation().targetContext)
        for (url in listOf(
            "http://example.test/authorize?state=x",
            "https://example.test/authorize",
            "https://example.test/authorize?state=x&state=y",
        )) {
            val error = runCatching { platform.authorize(url) }.exceptionOrNull()
            assertTrue(error is AuthException.Platform)
        }
    }

    @Test
    fun opensBrowserAndReceivesRegisteredRedirect() = runBlocking {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        val monitor = instrumentation.addMonitor(BrowserAuthorizationActivity::class.java.name, null, false)
        val main = launchApp(instrumentation)
        val state = UUID.randomUUID().toString()
        val scheme = if (context.packageName.endsWith(
                ".uitest",
            )
        ) {
            "dev.fieldlog.android-test"
        } else {
            "dev.fieldlog.android-debug"
        }
        val callback = "$scheme:/oauth2redirect?code=synthetic&state=$state"
        try {
            val result = async {
                AndroidAuthPlatform(context).authorize("https://example.com/authorize?state=$state")
            }
            awaitBrowser(instrumentation, monitor, result)
            context.startActivity(
                Intent(
                    Intent.ACTION_VIEW,
                    Uri.parse("$scheme:/oauth2redirect?code=synthetic&state=wrong"),
                )
                    .setPackage(context.packageName)
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            )
            instrumentation.waitForIdleSync()
            assertFalse(result.isCompleted)
            assertFalse(withContext(kotlinx.coroutines.Dispatchers.Main) { main.hasWindowFocus() })
            context.startActivity(
                Intent(Intent.ACTION_VIEW, Uri.parse(callback))
                    .setPackage(context.packageName)
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            )
            assertEquals(callback, withTimeout(10_000) { result.await() })
            withTimeout(3_000) {
                while (!withContext(kotlinx.coroutines.Dispatchers.Main) { main.hasWindowFocus() }) delay(50)
            }
        } finally {
            instrumentation.removeMonitor(monitor)
            instrumentation.runOnMainSync(main::finish)
        }
    }

    @Test
    fun closingBrowserCancelsAuthorization() = runBlocking {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        val monitor = instrumentation.addMonitor(BrowserAuthorizationActivity::class.java.name, null, false)
        val main = launchApp(instrumentation)
        try {
            val result = async {
                AndroidAuthPlatform(context).authorize("https://example.com/authorize?state=cancel-test")
            }
            awaitBrowser(instrumentation, monitor, result)
            assertTrue(instrumentation.uiAutomation.performGlobalAction(AccessibilityService.GLOBAL_ACTION_BACK))
            assertNull(withTimeout(10_000) { result.await() })
        } finally {
            instrumentation.removeMonitor(monitor)
            instrumentation.runOnMainSync(main::finish)
        }
    }

    @Test
    fun cancellingTheCallerClosesTheAuthorizationActivity() = runBlocking {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        val monitor = instrumentation.addMonitor(BrowserAuthorizationActivity::class.java.name, null, false)
        val main = launchApp(instrumentation)
        try {
            val result = async {
                AndroidAuthPlatform(context).authorize("https://example.com/authorize?state=cancel-caller")
            }
            val activity = awaitBrowser(instrumentation, monitor, result)
            result.cancelAndJoin()
            withTimeout(10_000) {
                while (!activity.isFinishing) delay(50)
            }
            assertTrue(instrumentation.uiAutomation.performGlobalAction(AccessibilityService.GLOBAL_ACTION_BACK))
        } finally {
            instrumentation.removeMonitor(monitor)
            instrumentation.runOnMainSync(main::finish)
        }
    }

    private fun launchApp(instrumentation: Instrumentation): Activity = instrumentation.startActivitySync(
        Intent(instrumentation.targetContext, MainActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP),
    )

    private suspend fun awaitBrowser(
        instrumentation: Instrumentation,
        monitor: Instrumentation.ActivityMonitor,
        result: Deferred<String?>,
    ): Activity {
        val activity = withContext(kotlinx.coroutines.Dispatchers.IO) {
            instrumentation.waitForMonitorWithTimeout(monitor, 10_000)
        }
        assertNotNull(activity)
        withTimeout(10_000) {
            while (true) {
                val foreground = instrumentation.uiAutomation.rootInActiveWindow?.packageName?.toString()
                if (foreground != null && foreground != instrumentation.targetContext.packageName &&
                    foreground != "com.android.systemui"
                ) {
                    break
                }
                check(!result.isCompleted) { "Authorization finished before the browser opened" }
                delay(50)
            }
        }
        return requireNotNull(activity)
    }
}
