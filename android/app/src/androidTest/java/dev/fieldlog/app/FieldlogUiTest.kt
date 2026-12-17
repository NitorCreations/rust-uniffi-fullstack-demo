package dev.fieldlog.app

import android.content.Context
import android.content.res.Configuration
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.Until
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.rules.TestRule
import org.junit.runners.model.Statement
import uniffi.fieldlog_core.EntryDraft
import uniffi.fieldlog_core.EntryLocation
import uniffi.fieldlog_core.LocalNotebook
import java.time.Instant
import java.util.Locale

/** Backend-free parity journeys using the real activity, ViewModel and Rust core. */
class FieldlogUiTest {
    val compose = createEmptyComposeRule()

    @get:Rule
    val rules: RuleChain = RuleChain.outerRule(
        TestRule { base, _ ->
            object : Statement() {
                override fun evaluate() {
                    assumeTrue(
                        "Run with -Pfieldlog.uiTests=true to use the isolated UI-test package.",
                        context.packageName == "dev.fieldlog.app.uitest",
                    )
                    base.evaluate()
                }
            }
        },
    ).around(compose)

    private val context: Context get() = InstrumentationRegistry.getInstrumentation().targetContext
    private var activity: ActivityScenario<MainActivity>? = null

    @Before
    fun resetTestState() {
        check(context.getSharedPreferences("fieldlog", Context.MODE_PRIVATE).edit().clear().commit())
        listOf("local", "offline", "FieldlogAuth").forEach {
            check(context.noBackupFilesDir.resolve(it).deleteRecursively())
        }
    }

    @After
    fun closeActivity() {
        activity?.close()
    }

    @Test
    fun firstLaunchCanKeepNotesOnTheDevice() {
        launch()
        waitFor(R.string.welcome_without_account)
        node(R.string.welcome_create_account).assertDoesNotExist()
        node(R.string.auth_sign_in).assertDoesNotExist()
        node(R.string.welcome_without_account).performScrollTo().performClick()
        waitFor(R.string.new_entry, description = true)
        node(R.string.auth_sign_in).assertDoesNotExist()
        addEntry("Local note")
        waitForText("Local note")
    }

    @Test
    fun packagedLanguagesUsePluralRulesAndFallBackToEnglish() {
        for (language in listOf("fi-FI", "en-US", "de-DE")) {
            val configuration = Configuration(context.resources.configuration)
            configuration.setLocale(Locale.forLanguageTag(language))
            val resources = context.createConfigurationContext(configuration).resources
            val finnish = language == "fi-FI"
            assertEquals(
                if (finnish) "Anna otsikko." else "Enter a title.",
                resources.getString(R.string.draft_empty_title),
            )
            for (count in listOf(0, 1, 2)) {
                val expected = if (finnish) {
                    if (count == 1) "1 tallennus odottaa" else "$count tallennusta odottaa"
                } else {
                    if (count == 1) "1 save pending" else "$count saves pending"
                }
                assertEquals(expected, resources.getQuantityString(R.plurals.offline_pending_count, count, count))
            }
        }
    }

    /** Run twice on a UTC emulator with opposite app and system locales; see docs/localization.md. */
    @Test
    fun locatedDetailUsesSystemRegionAndAppLanguage() {
        val language = InstrumentationRegistry.getArguments().getString("detailLanguage")
        assumeTrue("Requires the mixed-region emulator configuration", language in listOf("fi", "en"))
        val finnish = language == "fi"
        val title = "Havainto / Observation"
        val note = "Literal 60.123456"
        LocalNotebook(context.noBackupFilesDir.resolve("local").absolutePath).use { notebook ->
            notebook.saveEntryWithMedia(
                EntryDraft(title, note, EntryLocation(60.123456, 24.987654), Instant.parse("2025-07-24T17:08:00Z")),
                "01984660-a000-7000-8000-000000000001",
                emptyList(),
                null,
            )
        }
        launch()
        node(R.string.welcome_without_account).performScrollTo().performClick()
        waitForText(title)
        compose.onNodeWithText(title).performClick()
        val expected = if (finnish) {
            listOf("7/24/25 klo 5:08 PM", "Leveysaste: 60.1235", "Pituusaste: 24.9877")
        } else {
            listOf("24.7.2025 · 17.08", "Latitude: 60,1235", "Longitude: 24,9877")
        }
        val device = UiDevice.getInstance(InstrumentationRegistry.getInstrumentation())
        for (label in listOf(title, note) + expected) {
            compose.onNodeWithText(label).performScrollTo().assertIsDisplayed()
            check(device.wait(Until.hasObject(By.text(label)), 5000)) { "Missing accessibility text: $label" }
        }
        LocalNotebook(context.noBackupFilesDir.resolve("local").absolutePath).use { notebook ->
            assertEquals(EntryLocation(60.123456, 24.987654), notebook.listEntries().single().location)
        }
    }

    @Test
    fun freshLaunchAsksForABackend() {
        launch(development = true)
        waitFor(R.string.backend_unconfigured)
        compose.onNodeWithContentDescription(text(R.string.new_entry)).assertDoesNotExist()
    }

    @Test
    fun settingsRejectsAnInvalidBackendUrl() {
        launch(development = true)
        waitFor(R.string.backend_unconfigured)
        compose.onNodeWithContentDescription(text(R.string.settings)).performClick()
        node(R.string.backend_url).performScrollTo().performTextInput("ftp://example.com")
        node(R.string.settings_apply).performScrollTo().performClick()
        waitFor(R.string.backend_url_invalid)
        node(R.string.backend_url).assertExists()
        node(R.string.settings_apply).assertExists()
        compose.onNodeWithContentDescription(text(R.string.back)).performClick()
        waitFor(R.string.backend_unconfigured)
        compose.onNodeWithContentDescription(text(R.string.new_entry)).assertDoesNotExist()
    }

    @Test
    fun editorDisablesSaveForABlankTitle() {
        launch(development = true, backend = UNREACHABLE)
        waitFor(R.string.new_entry, description = true)
        compose.onNodeWithContentDescription(text(R.string.new_entry)).performClick()
        node(R.string.save).assertIsNotEnabled()
        node(R.string.entry_title).performTextInput("   ")
        node(R.string.draft_empty_title).assertIsDisplayed()
        node(R.string.save).assertIsNotEnabled()
    }

    @Test
    fun savingWhileTheBackendIsUnreachableQueuesTheEntry() {
        launch(development = true, backend = UNREACHABLE)
        waitFor(R.string.network_error)
        addEntry("Offline note")
        val device = UiDevice.getInstance(InstrumentationRegistry.getInstrumentation())
        for (count in 1..2) {
            if (count == 2) addEntry("Second offline note")
            val label = context.resources.getQuantityString(R.plurals.offline_pending_count, count, count)
            waitForText(label)
            check(device.wait(Until.hasObject(By.text(label)), 5000)) { "Missing accessibility text: $label" }
        }
        node(R.string.entry_title).assertDoesNotExist()
        node(R.string.offline_retry_sync).assertExists()
        activity?.close()
        activity = ActivityScenario.launch(MainActivity::class.java)
        waitForText(context.resources.getQuantityString(R.plurals.offline_pending_count, 2, 2))
        node(R.string.offline_retry_sync).assertExists()
    }

    @Test
    fun unconfiguredIssuerHidesAuthorizationActions() {
        launch(backend = "https://localhost:9", issuer = "https://localhost:9/unconfigured")
        waitFor(R.string.welcome_without_account)
        node(R.string.welcome_create_account).assertDoesNotExist()
        node(R.string.auth_sign_in).assertDoesNotExist()
    }

    private fun launch(development: Boolean = false, backend: String = "", issuer: String = "") {
        check(
            context.getSharedPreferences("fieldlog", Context.MODE_PRIVATE).edit()
                .putBoolean("developmentMode", development)
                .putString("backendURL", backend)
                .putString("authIssuer", issuer)
                .commit(),
        )
        activity = ActivityScenario.launch(MainActivity::class.java)
    }

    private fun addEntry(title: String) {
        compose.onNodeWithContentDescription(text(R.string.new_entry)).performClick()
        node(R.string.entry_title).performTextInput(title)
        node(R.string.save).performClick()
    }

    private fun text(id: Int) = context.getString(id)

    private fun node(id: Int) = compose.onNodeWithText(text(id))

    private fun waitFor(id: Int, description: Boolean = false) {
        if (description) {
            compose.waitUntil(10_000) {
                compose.onAllNodes(hasContentDescription(text(id))).fetchSemanticsNodes()
                    .isNotEmpty()
            }
        } else {
            waitForText(text(id))
        }
    }

    private fun waitForText(value: String) {
        compose.waitUntil(10_000) { compose.onAllNodes(hasText(value)).fetchSemanticsNodes().isNotEmpty() }
    }

    private companion object {
        const val UNREACHABLE = "http://127.0.0.1:9"
    }
}
