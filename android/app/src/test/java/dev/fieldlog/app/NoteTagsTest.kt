package dev.fieldlog.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.fieldlog_core.EntryFilter

class NoteTagsTest {
    @Test
    fun tagFilterOffersTagsInUseAndKeepsASelectedTagThatNoNoteUses() {
        val inUse = listOf("birds", "forest")
        assertEquals(inUse, tagFilterChoices(inUse, null))
        assertEquals(inUse, tagFilterChoices(inUse, "forest"))
        assertEquals(listOf("birds", "forest", "lake"), tagFilterChoices(inUse, "lake"))
        assertEquals(emptyList<String>(), tagFilterChoices(emptyList(), null))
    }

    @Test
    fun aSelectedTagCountsAsAnActiveFilter() {
        assertFalse(hasActiveListFilter("  ", EntryFilter.ALL, null))
        assertTrue(hasActiveListFilter("", EntryFilter.ALL, "birds"))
        assertTrue(hasActiveListFilter("", EntryFilter.WITH_PHOTO, null))
        assertTrue(hasActiveListFilter("owl", EntryFilter.ALL, null))
    }

    @Test
    fun suggestionsSkipTheNotesTagsAndMatchTheTypedPrefix() {
        val inUse = listOf("birds", "forest", "bird song", "lake")
        assertEquals(listOf("forest", "bird song", "lake"), tagSuggestions(inUse, listOf("birds"), "", limit = 8))
        assertEquals(listOf("birds", "bird song"), tagSuggestions(inUse, emptyList(), " BiR", limit = 8))
        assertEquals(listOf("birds"), tagSuggestions(inUse, emptyList(), "", limit = 1))
        assertEquals(emptyList<String>(), tagSuggestions(inUse, emptyList(), "moss", limit = 8))
    }
}
