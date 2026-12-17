package dev.fieldlog.app

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.media.MediaRecorder
import android.os.Build
import android.os.SystemClock
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.core.content.ContextCompat
import androidx.lifecycle.compose.LifecycleStartEffect
import java.io.File
import java.io.IOException

/** Starts, stops, or cancels the note editor's recording, given the editor's ID. */
internal class AudioActions(val record: (editorId: String) -> Unit, val stop: () -> Unit, val cancel: () -> Unit)

/**
 * Records one AAC clip in an MPEG-4 file with [MediaRecorder], stopping by itself after its time limit.
 * About 64 kbit/s of mono speech keeps a 30 second clip near 250 KB.
 * The file lives in the app's cache only while it records and is removed once its bytes are read.
 */
internal class EntryAudioRecorder(private val context: Context) {
    private var recorder: MediaRecorder? = null
    private var file: File? = null
    private var onFinished: ((ByteArray?) -> Unit)? = null

    /**
     * Starts recording for at most [maxDurationMs] and returns whether the microphone started.
     * [onFinished] runs once with the clip after [stop] or the time limit, or with null when recording failed.
     */
    fun start(maxDurationMs: Int, onFinished: (ByteArray?) -> Unit): Boolean {
        if (recorder != null) return false
        val output = try {
            File.createTempFile("recording-", ".m4a", File(context.cacheDir, CACHE_FOLDER).apply { mkdirs() })
        } catch (_: IOException) {
            return false
        }
        val media = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            MediaRecorder(context)
        } else {
            @Suppress("DEPRECATION")
            MediaRecorder()
        }
        return try {
            media.setAudioSource(MediaRecorder.AudioSource.MIC)
            media.setOutputFormat(MediaRecorder.OutputFormat.MPEG_4)
            media.setAudioEncoder(MediaRecorder.AudioEncoder.AAC)
            media.setAudioChannels(1)
            media.setAudioSamplingRate(SAMPLE_RATE)
            media.setAudioEncodingBitRate(BIT_RATE)
            media.setMaxDuration(maxDurationMs)
            media.setOutputFile(output.absolutePath)
            media.setOnInfoListener { _, what, _ ->
                if (what == MediaRecorder.MEDIA_RECORDER_INFO_MAX_DURATION_REACHED) stop()
            }
            media.prepare()
            media.start()
            recorder = media
            file = output
            this.onFinished = onFinished
            true
        } catch (_: IOException) {
            media.release()
            output.delete()
            false
        } catch (_: RuntimeException) {
            media.release()
            output.delete()
            false
        }
    }

    /** Ends the recording and passes what was recorded to the waiting callback. */
    fun stop() = finish(keep = true)

    /** Ends the recording and removes it without calling back. */
    fun cancel() = finish(keep = false)

    /** Removes recordings left behind when the process ended while recording. */
    fun cleanStaleFiles() {
        if (recorder != null) return
        File(context.cacheDir, CACHE_FOLDER).listFiles()?.forEach(File::delete)
    }

    private fun finish(keep: Boolean) {
        val media = recorder ?: return
        val output = file
        val callback = onFinished
        recorder = null
        file = null
        onFinished = null
        // Stopping throws when the recorder received no audio yet, and then the file holds no clip.
        val stopped = try {
            media.stop()
            true
        } catch (_: RuntimeException) {
            false
        }
        media.release()
        val clip = if (keep && stopped) output?.let { runCatching { it.readBytes() }.getOrNull() } else null
        output?.delete()
        if (keep) callback?.invoke(clip)
    }

    private companion object {
        const val CACHE_FOLDER = "entry-audio"
        const val SAMPLE_RATE = 44_100
        const val BIT_RATE = 64_000
    }
}

/**
 * Remembers the note editor's recorder and microphone permission request.
 * Leaving the app ends a recording but keeps what was recorded.
 */
@Composable
internal fun rememberAudioActions(model: FieldlogViewModel): AudioActions {
    val context = LocalContext.current.applicationContext
    val recorder = remember(context) { EntryAudioRecorder(context).also(EntryAudioRecorder::cleanStaleFiles) }
    var permissionEditorId by rememberSaveable { mutableStateOf<String?>(null) }

    fun begin(editorId: String) {
        if (!model.beginRecording(editorId, SystemClock.elapsedRealtime())) return
        val started = recorder.start(model.maxAudioSeconds * MILLIS_PER_SECOND) { clip ->
            model.finishRecording(editorId, clip)
        }
        if (!started) model.finishRecording(editorId, null)
    }

    val permission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        val editorId = permissionEditorId ?: return@rememberLauncherForActivityResult
        permissionEditorId = null
        if (model.finishRecordingPermission(editorId, granted)) begin(editorId)
    }
    LifecycleStartEffect(recorder) {
        onStopOrDispose { recorder.stop() }
    }
    return remember(model, recorder, permission) {
        AudioActions(
            record = { editorId ->
                if (ContextCompat.checkSelfPermission(context, Manifest.permission.RECORD_AUDIO) ==
                    PackageManager.PERMISSION_GRANTED
                ) {
                    begin(editorId)
                } else if (permissionEditorId == null && model.requestRecordingPermission(editorId)) {
                    permissionEditorId = editorId
                    permission.launch(Manifest.permission.RECORD_AUDIO)
                }
            },
            stop = recorder::stop,
            cancel = {
                recorder.cancel()
                model.cancelRecording()
            },
        )
    }
}

private const val MILLIS_PER_SECOND = 1000
