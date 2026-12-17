package dev.fieldlog.app

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.fieldlog_core.ExportFormat
import uniffi.fieldlog_core.LogEntry
import java.io.File
import java.nio.file.Files
import java.time.Instant

@OptIn(ExperimentalCoroutinesApi::class)
class NoteExportTest {
    @Test
    fun writesTheCoreTextUnderTheCoreFileNameAndReplacesTheLastExport() = runTest {
        val directory = File(Files.createTempDirectory("note-export-test-").toFile(), "note-export")
        val rendered = mutableListOf<Pair<List<LogEntry>, ExportFormat>>()
        val exporter = NoteExporter(
            directory,
            ioDispatcher = StandardTestDispatcher(testScheduler),
            render = { entries, format ->
                rendered += entries to format
                "${format.name}:${entries.joinToString { it.title }}"
            },
            fileName = { "fieldlog-notes.${it.name.lowercase()}" },
            mediaType = { "type/${it.name.lowercase()}" },
        )
        val notes = listOf(note("a", "Ääni"), note("b", "Lake"))

        val gpx = exporter.write(notes, ExportFormat.GPX)
        assertEquals(listOf(notes to ExportFormat.GPX), rendered)
        assertEquals(File(directory, "fieldlog-notes.gpx"), gpx.file)
        assertEquals("type/gpx", gpx.mediaType)
        assertEquals("GPX:Ääni, Lake", gpx.file.readText(Charsets.UTF_8))

        val csv = exporter.write(notes.take(1), ExportFormat.CSV)
        assertEquals("CSV:Ääni", csv.file.readText(Charsets.UTF_8))
        assertEquals("type/csv", csv.mediaType)
        assertFalse(gpx.file.exists())
        assertEquals(listOf(csv.file), directory.listFiles()?.toList())
        directory.parentFile?.deleteRecursively()
    }

    @Test
    fun aFailedRenderLeavesTheLastExportInPlace() = runTest {
        val directory = File(Files.createTempDirectory("note-export-test-").toFile(), "note-export")
        var fail = false
        val exporter = NoteExporter(
            directory,
            ioDispatcher = StandardTestDispatcher(testScheduler),
            render = { _, _ -> if (fail) error("render failed") else "text" },
            fileName = { "fieldlog-notes.csv" },
            mediaType = { "text/csv" },
        )
        val first = exporter.write(listOf(note("a", "A")), ExportFormat.CSV)
        fail = true
        assertTrue(runCatching { exporter.write(listOf(note("a", "A")), ExportFormat.CSV) }.isFailure)
        assertEquals("text", first.file.readText())
        directory.parentFile?.deleteRecursively()
    }

    @Test
    fun theMenuOffersEveryFormatWithItsOwnLabel() {
        assertEquals(ExportFormat.entries.toSet(), EXPORT_FORMATS.toSet())
        assertEquals(EXPORT_FORMATS.size, EXPORT_FORMATS.map { it.labelResource() }.toSet().size)
    }

    private fun note(id: String, title: String) = LogEntry(
        id = id,
        revision = 1uL,
        title = title,
        note = null,
        createdAt = Instant.EPOCH,
        location = null,
        photos = emptyList(),
    )
}
