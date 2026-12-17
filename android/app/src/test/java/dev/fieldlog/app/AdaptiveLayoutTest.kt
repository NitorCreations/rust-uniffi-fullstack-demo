package dev.fieldlog.app

import androidx.compose.material3.adaptive.Posture
import androidx.compose.material3.adaptive.WindowAdaptiveInfo
import androidx.compose.material3.adaptive.navigationsuite.NavigationSuiteType
import androidx.window.core.layout.WindowSizeClass
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class AdaptiveLayoutTest {
    @Test
    fun phonesUseABottomBarAndWiderWindowsARail() {
        assertEquals(NavigationSuiteType.NavigationBar, navigationType(widthDp = 411, heightDp = 891))
        assertEquals(NavigationSuiteType.NavigationBar, navigationType(widthDp = 599, heightDp = 400))
        // An unfolded foldable or a portrait tablet.
        assertEquals(NavigationSuiteType.NavigationRail, navigationType(widthDp = 673, heightDp = 841))
        assertEquals(NavigationSuiteType.NavigationRail, navigationType(widthDp = 1280, heightDp = 800))
    }

    @Test
    fun detailKeysRoundTripAndRejectUnknownKeys() {
        val entry = NoteDetail.Entry("01984660-a000-7000-8000-000000000001")
        val review = NoteDetail.Review("review:with-prefix-like-id")
        assertEquals(entry, NoteDetail.decode(entry.encode()))
        assertEquals(review, NoteDetail.decode(review.encode()))
        assertNull(NoteDetail.decode("01984660-a000-7000-8000-000000000001"))
    }

    private fun navigationType(widthDp: Int, heightDp: Int): NavigationSuiteType = notesNavigationType(
        WindowAdaptiveInfo(WindowSizeClass(widthDp, heightDp), Posture()),
    )
}
