package dev.fieldlog.app

import android.media.MediaDataSource
import android.media.MediaPlayer
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.size
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import java.io.IOException
import java.util.Locale

/**
 * A play button, a progress bar, and the clip's length.
 * [load] runs on the first press of play, so a saved clip downloads only when the user wants to hear it.
 * The clip plays from memory through a [MediaDataSource] and never touches the disk.
 */
@Composable
internal fun EntryAudioPlayer(durationMs: UInt, load: suspend () -> ByteArray, modifier: Modifier = Modifier) {
    val scope = rememberCoroutineScope()
    var player by remember { mutableStateOf<MediaPlayer?>(null) }
    var isPlaying by remember { mutableStateOf(false) }
    var isLoading by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<Int?>(null) }
    var positionMs by remember { mutableIntStateOf(0) }
    val totalMs = durationMs.toInt().coerceAtLeast(1)
    val duration = formatAudioDuration(durationMs)
    DisposableEffect(Unit) {
        onDispose { player?.release() }
    }
    LaunchedEffect(isPlaying) {
        while (isPlaying) {
            positionMs = player?.currentPosition ?: 0
            delay(PROGRESS_INTERVAL_MS)
        }
    }
    val toggle: () -> Unit = {
        val current = player
        when {
            isPlaying -> {
                current?.pause()
                isPlaying = false
            }

            current != null -> {
                current.start()
                isPlaying = true
            }

            !isLoading -> scope.launch {
                isLoading = true
                error = null
                try {
                    val media = MediaPlayer()
                    try {
                        media.setDataSource(ByteArrayMediaDataSource(load()))
                        media.setOnCompletionListener {
                            isPlaying = false
                            positionMs = 0
                        }
                        media.prepare()
                        media.start()
                    } catch (e: IOException) {
                        media.release()
                        throw e
                    } catch (e: IllegalStateException) {
                        media.release()
                        throw e
                    }
                    player = media
                    isPlaying = true
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    error = R.string.audio_play_failed
                } finally {
                    isLoading = false
                }
            }
        }
    }
    val clipDescription = stringResource(R.string.audio_clip_description, duration)
    Column(modifier.semantics { contentDescription = clipDescription }) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            IconButton(onClick = toggle, enabled = !isLoading) {
                if (isLoading) {
                    CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
                } else if (isPlaying) {
                    Icon(painterResource(R.drawable.ic_audio_pause), stringResource(R.string.audio_pause))
                } else {
                    Icon(Icons.Default.PlayArrow, stringResource(R.string.audio_play))
                }
            }
            LinearProgressIndicator(
                progress = { (positionMs.toFloat() / totalMs).coerceIn(0f, 1f) },
                modifier = Modifier.weight(1f),
            )
            Text(duration, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        error?.let { ErrorText(it) }
    }
}

/** A clip's length rounded to whole seconds, such as "0:07". */
internal fun formatAudioDuration(durationMs: UInt): String {
    val seconds = (durationMs.toLong() + HALF_SECOND_MS) / MILLIS_PER_SECOND
    return String.format(Locale.ROOT, "%d:%02d", seconds / SECONDS_PER_MINUTE, seconds % SECONDS_PER_MINUTE)
}

/** Serves a clip held in memory to [MediaPlayer]. */
private class ByteArrayMediaDataSource(private val bytes: ByteArray) : MediaDataSource() {
    override fun readAt(position: Long, buffer: ByteArray, offset: Int, size: Int): Int {
        if (position >= bytes.size) return END_OF_STREAM
        val count = minOf(size.toLong(), bytes.size - position).toInt()
        bytes.copyInto(buffer, offset, position.toInt(), position.toInt() + count)
        return count
    }

    override fun getSize(): Long = bytes.size.toLong()

    override fun close() = Unit

    private companion object {
        const val END_OF_STREAM = -1
    }
}

private const val PROGRESS_INTERVAL_MS = 250L
private const val HALF_SECOND_MS = 500L
private const val MILLIS_PER_SECOND = 1000L
private const val SECONDS_PER_MINUTE = 60L
