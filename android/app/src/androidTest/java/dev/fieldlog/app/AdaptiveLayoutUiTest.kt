@file:OptIn(ExperimentalMaterial3AdaptiveApi::class)

package dev.fieldlog.app

import androidx.activity.ComponentActivity
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.material3.Text
import androidx.compose.material3.adaptive.ExperimentalMaterial3AdaptiveApi
import androidx.compose.material3.adaptive.layout.ListDetailPaneScaffoldRole
import androidx.compose.material3.adaptive.navigation.rememberListDetailPaneScaffoldNavigator
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.DeviceConfigurationOverride
import androidx.compose.ui.test.WindowSize
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.launch
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.rules.TestRule
import org.junit.runners.model.Statement

/**
 * Navigation type and list-detail selection of the adaptive notes shell at phone, foldable, and tablet widths.
 * `DeviceConfigurationOverride.WindowSize` forces the size like `ForcedSize`
 * and also overrides the window metrics that `currentWindowAdaptiveInfo()` reads.
 */
class AdaptiveLayoutUiTest {
    val compose = createAndroidComposeRule<ComponentActivity>()

    @get:Rule
    val rules: RuleChain = RuleChain.outerRule(
        TestRule { base, _ ->
            object : Statement() {
                override fun evaluate() {
                    assumeTrue(
                        "Run with -Pfieldlog.uiTests=true to include the Compose test activity.",
                        InstrumentationRegistry.getInstrumentation().targetContext.packageName ==
                            "dev.fieldlog.app.uitest",
                    )
                    base.evaluate()
                }
            }
        },
    ).around(compose)

    private val notesLabel get() = compose.activity.getString(R.string.notes_tab)
    private val mapLabel get() = compose.activity.getString(R.string.map_tab)
    private val prompt get() = compose.activity.getString(R.string.select_note_prompt)

    @Test
    fun compactWidthUsesABottomNavigationBar() {
        setShell(Compact)
        val root = compose.onRoot().getBoundsInRoot()
        val notes = compose.onNodeWithText(notesLabel).assertIsDisplayed().getBoundsInRoot()
        val map = compose.onNodeWithText(mapLabel).getBoundsInRoot()
        assertTrue("Bar items sit at the bottom", notes.top > root.bottom / 2)
        assertTrue("Bar items sit side by side", map.left >= notes.right)
    }

    @Test
    fun mediumWidthUsesANavigationRail() = assertRail(Medium)

    @Test
    fun expandedWidthUsesANavigationRail() = assertRail(Expanded)

    @Test
    fun compactListDetailShowsOnePaneAtATime() {
        setShell(Compact)
        compose.onNodeWithText(prompt).assertDoesNotExist()
        compose.onNodeWithText("Note B").performClick()
        compose.onNodeWithText("Detail B").assertIsDisplayed()
        compose.onNodeWithText("Note A").assertDoesNotExist()
        compose.runOnUiThread { compose.activity.onBackPressedDispatcher.onBackPressed() }
        compose.onNodeWithText("Note A").assertIsDisplayed()
        compose.onNodeWithText("Detail B").assertDoesNotExist()
    }

    @Test
    fun expandedListDetailKeepsTheListBesideTheSelection() {
        setShell(Expanded)
        compose.onNodeWithText(prompt).assertIsDisplayed()
        compose.onNodeWithText("Note A").performClick()
        compose.onNodeWithText("Detail A").assertIsDisplayed()
        compose.onNodeWithText("Note B").assertIsDisplayed().performClick()
        compose.onNodeWithText("Detail B").assertIsDisplayed()
        compose.onNodeWithText("Note A").assertIsDisplayed()
        compose.onNodeWithText("Detail A").assertDoesNotExist()
    }

    private fun assertRail(size: DpSize) {
        setShell(size)
        val root = compose.onRoot().getBoundsInRoot()
        val notes = compose.onNodeWithText(notesLabel).assertIsDisplayed().getBoundsInRoot()
        val map = compose.onNodeWithText(mapLabel).getBoundsInRoot()
        assertTrue("Rail items sit at the start edge", notes.right < root.right / 4)
        assertTrue("Rail items are stacked", map.top >= notes.bottom)
    }

    private fun setShell(size: DpSize) {
        compose.setContent {
            DeviceConfigurationOverride(DeviceConfigurationOverride.WindowSize(size)) {
                var destination by remember { mutableStateOf(NotesDestination.Notes) }
                val navigator = rememberListDetailPaneScaffoldNavigator<String>()
                val scope = rememberCoroutineScope()
                NotesNavigationSuite(destination, { destination = it }, showNavigation = true) {
                    NotesListDetail(
                        navigator = navigator,
                        listPane = {
                            Column {
                                for (name in listOf("A", "B")) {
                                    Text(
                                        "Note $name",
                                        Modifier.clickable {
                                            scope.launch {
                                                navigator.navigateTo(ListDetailPaneScaffoldRole.Detail, name)
                                            }
                                        },
                                    )
                                }
                            }
                        },
                        detailPane = { key -> Text("Detail $key") },
                    )
                }
            }
        }
    }

    private companion object {
        val Compact = DpSize(411.dp, 891.dp)
        val Medium = DpSize(673.dp, 841.dp)
        val Expanded = DpSize(1280.dp, 800.dp)
    }
}
