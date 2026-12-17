package dev.fieldlog.app

import android.content.Context
import android.widget.FrameLayout
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import com.google.android.gms.common.ConnectionResult
import com.google.android.gms.common.GoogleApiAvailability
import com.google.android.gms.maps.CameraUpdateFactory
import com.google.android.gms.maps.GoogleMap
import com.google.android.gms.maps.GoogleMapOptions
import com.google.android.gms.maps.MapView
import com.google.android.gms.maps.model.LatLng
import com.google.android.gms.maps.model.LatLngBounds
import com.google.android.gms.maps.model.MapColorScheme
import com.google.android.gms.maps.model.Marker
import com.google.android.gms.maps.model.MarkerOptions
import dev.fieldlog.app.ui.theme.LocalDarkTheme
import kotlinx.coroutines.delay

private enum class MapStatus { Loading, Ready, Unavailable }

/** Whether the map can load with the device's Google Play services, given its availability status code. */
internal fun mapsNeedPlayServices(status: Int): Boolean =
    status != ConnectionResult.SUCCESS && status != ConnectionResult.SERVICE_UPDATING

@Composable
internal fun SavedNotesMap(
    notes: List<LocatedNote>,
    loadByDefault: Boolean,
    modifier: Modifier,
    onOpenEntry: (String) -> Unit,
) {
    val context = LocalContext.current
    val needsPlayServices = remember(context) {
        mapsNeedPlayServices(GoogleApiAvailability.getInstance().isGooglePlayServicesAvailable(context))
    }
    if (needsPlayServices) {
        // Retrying cannot help, and the list beside the map still opens every located note.
        Text(
            stringResource(R.string.notes_map_needs_play_services),
            Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
        )
        return
    }
    var consent by rememberSaveable { mutableStateOf(false) }
    if (!loadByDefault && !consent) {
        Column(
            Modifier.padding(horizontal = 16.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(
                stringResource(R.string.map_disclosure),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            FilledTonalButton(onClick = { consent = true }) { Text(stringResource(R.string.load_map)) }
        }
        return
    }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val openEntry by rememberUpdatedState(onOpenEntry)
    var status by remember(lifecycle) { mutableStateOf(MapStatus.Loading) }
    var fitRequest by remember { mutableIntStateOf(0) }
    LaunchedEffect(lifecycle, status) {
        if (status == MapStatus.Loading) {
            lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) {
                delay(10_000)
                status = MapStatus.Unavailable
            }
        }
    }

    if (status == MapStatus.Unavailable) {
        Column(
            Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            Text(
                stringResource(R.string.notes_map_unavailable),
                Modifier.semantics { liveRegion = LiveRegionMode.Polite },
            )
            TextButton(onClick = { status = MapStatus.Loading }) { Text(stringResource(R.string.retry)) }
        }
    } else {
        val colorScheme = mapColorScheme(LocalDarkTheme.current)
        Box(modifier) {
            AndroidView(
                factory = { context ->
                    NotesMapView(context, lifecycle, colorScheme, { openEntry(it) }) { loaded ->
                        if (!loaded || status == MapStatus.Loading) {
                            status = if (loaded) MapStatus.Ready else MapStatus.Unavailable
                        }
                    }
                },
                modifier = Modifier.matchParentSize(),
                update = {
                    it.setColorScheme(colorScheme)
                    it.updateNotes(notes, fitRequest)
                },
                onRelease = { it.close() },
            )
            if (status == MapStatus.Ready && notes.isNotEmpty()) {
                FilledTonalButton(
                    onClick = { fitRequest++ },
                    modifier = Modifier.align(Alignment.BottomEnd).padding(12.dp),
                ) {
                    Text(stringResource(R.string.map_fit_pins))
                }
            }
            if (status == MapStatus.Loading) {
                Surface(Modifier.matchParentSize()) {
                    Box(contentAlignment = Alignment.Center) {
                        Row(
                            horizontalArrangement = Arrangement.spacedBy(12.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            CircularProgressIndicator(Modifier.size(20.dp))
                            Text(stringResource(R.string.notes_map_loading))
                        }
                    }
                }
            }
        }
    }
}

/** The map colors for the app's theme, which can differ from the system's. */
internal fun mapColorScheme(dark: Boolean): Int = if (dark) MapColorScheme.DARK else MapColorScheme.LIGHT

private class NotesMapView(
    context: Context,
    private val lifecycle: Lifecycle,
    private var colorScheme: Int,
    onOpenEntry: (String) -> Unit,
    private val onResult: (Boolean) -> Unit,
) : FrameLayout(context) {
    private var mapView: MapView? = null
    private var map: GoogleMap? = null
    private var closed = false
    private var started = false
    private var resumed = false
    private var positions = emptyMap<String, Pair<LatLng, String>>()
    private val markers = mutableMapOf<String, Marker>()
    private var fittedPoints = emptySet<LatLng>()
    private var lastFitRequest = 0
    private val observer = LifecycleEventObserver { _, event ->
        useMap {
            when (event) {
                Lifecycle.Event.ON_START -> {
                    started = true
                    mapView?.onStart()
                }

                Lifecycle.Event.ON_RESUME -> {
                    resumed = true
                    mapView?.onResume()
                }

                Lifecycle.Event.ON_PAUSE -> pause()

                Lifecycle.Event.ON_STOP -> stop()

                Lifecycle.Event.ON_DESTROY -> close()

                else -> Unit
            }
        }
    }

    init {
        useMap {
            check(
                GoogleApiAvailability.getInstance().isGooglePlayServicesAvailable(context) == ConnectionResult.SUCCESS,
            )
            val view = MapView(
                context,
                GoogleMapOptions().mapToolbarEnabled(false).mapColorScheme(colorScheme),
            )
            mapView = view
            addView(view, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
            view.onCreate(null)
            lifecycle.addObserver(observer)
            view.getMapAsync { ready ->
                useMap {
                    map = ready
                    ready.mapColorScheme = colorScheme
                    ready.setOnMarkerClickListener { marker ->
                        (marker.tag as? String)?.let(onOpenEntry)
                        true
                    }
                    renderNotes()
                }
            }
        }
    }

    /** Recolors the map when the theme changes while it is visible. */
    fun setColorScheme(next: Int) {
        if (colorScheme == next) return
        colorScheme = next
        useMap { map?.mapColorScheme = next }
    }

    fun updateNotes(notes: List<LocatedNote>, fitRequest: Int) {
        val next = notes.associate { (entry, location) ->
            entry.id to (LatLng(location.latitude, location.longitude) to entry.title)
        }
        val refit = fitRequest != lastFitRequest
        if (positions != next || refit) {
            positions = next
            lastFitRequest = fitRequest
            if (refit) fittedPoints = emptySet()
            useMap { renderNotes() }
        }
    }

    override fun onSizeChanged(width: Int, height: Int, oldWidth: Int, oldHeight: Int) {
        super.onSizeChanged(width, height, oldWidth, oldHeight)
        useMap { map?.let(::fitCamera) }
    }

    private fun renderNotes() {
        val ready = map ?: return
        (markers.keys - positions.keys).forEach { markers.remove(it)?.remove() }
        positions.forEach { (id, info) ->
            val (point, title) = info
            val marker = markers[id]
            if (marker == null) {
                val added = checkNotNull(ready.addMarker(MarkerOptions().position(point).title(title)))
                added.tag = id
                markers[id] = added
            } else {
                if (marker.position != point) marker.position = point
                if (marker.title != title) marker.title = title
            }
        }
        fitCamera(ready)
    }

    private fun fitCamera(ready: GoogleMap) {
        val points = positions.values.mapTo(mutableSetOf()) { it.first }
        // Metadata changes and additional notes at an existing point don't reset a panned viewport.
        if (width <= 0 || height <= 0 || points.isEmpty() || fittedPoints == points) return
        val single = points.singleOrNull()
        val update = if (single != null) {
            CameraUpdateFactory.newLatLngZoom(single, 13f)
        } else {
            val bounds = LatLngBounds.builder().apply { points.forEach { include(it) } }.build()
            CameraUpdateFactory.newLatLngBounds(bounds, width, height, minOf(width, height) / 10)
        }
        ready.moveCamera(update)
        if (fittedPoints.isEmpty()) ready.setOnMapLoadedCallback { if (!closed) onResult(true) }
        fittedPoints = points
    }

    private inline fun useMap(block: () -> Unit) {
        if (!closed && runCatching(block).isFailure) onResult(false)
    }

    private fun pause() {
        if (resumed) {
            resumed = false
            mapView?.onPause()
        }
    }

    private fun stop() {
        if (started) {
            started = false
            mapView?.onStop()
        }
    }

    fun close() {
        if (closed) return
        closed = true
        lifecycle.removeObserver(observer)
        // Tab switches and note detail can remove the view while the activity is still resumed.
        runCatching { pause() }
        runCatching { stop() }
        runCatching { mapView?.onDestroy() }
        mapView = null
        map = null
        markers.clear()
    }
}
