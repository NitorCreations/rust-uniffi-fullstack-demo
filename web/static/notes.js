const form = document.querySelector("#note-search");
const search = document.querySelector("#q");
const indicator = document.querySelector("#searching");
const error = document.querySelector("#search-error");
const results = document.querySelector("#results");
const pollEvent = "notebook:poll";
let pollTimer = null;
const reducedMotion = matchMedia("(prefers-reduced-motion: reduce)");

/** Whether a request is a list refresh. Request config events carry the trigger directly. */
function isPoll(detail) {
    return (detail?.requestConfig ?? detail)?.triggeringEvent?.type === pollEvent;
}

function isPagination(detail) {
    const element = detail?.requestConfig?.elt ?? detail?.elt;
    return Boolean(element?.closest?.("[data-pagination-form]"));
}

/** The note rows the list shows, without its section headings. */
function noteRows() {
    return results?.querySelectorAll(".note-list > li[id^='note-']") ?? [];
}

function setParameter(parameters, name, value) {
    if (typeof parameters?.set === "function") parameters.set(name, value);
    else if (parameters) parameters[name] = value;
}

function poll() {
    if (form && indicator && !document.hidden && !indicator.classList.contains("htmx-request")) {
        window.htmx?.trigger(form, pollEvent);
    }
}

function stopPolling() {
    clearInterval(pollTimer);
    document.removeEventListener("visibilitychange", poll);
}

function updateNotes(list, incoming, animate) {
    const nextIds = new Set(incoming.map((row) => row.id));
    const existing = new Map();
    for (const row of Array.from(list.children)) {
        if (nextIds.has(row.id)) existing.set(row.id, row);
        else row.remove();
    }

    let cursor = list.firstElementChild;
    for (const next of incoming) {
        const current = existing.get(next.id);
        const row = current ?? next;
        // Keep the link itself so an edit doesn't take keyboard focus off the card.
        if (current && !current.isEqualNode(next)) {
            current.firstElementChild.replaceChildren(...next.firstElementChild.childNodes);
        }
        if (row !== cursor) list.insertBefore(row, cursor);
        if (!current && animate && !reducedMotion.matches) {
            row.animate(
                [
                    { opacity: 0, transform: "translateY(-0.4rem)" },
                    { opacity: 1, transform: "none" },
                ],
                { duration: 220, easing: "ease-out" },
            );
        }
        cursor = row.nextElementSibling;
    }
}

function setRequestError(detail) {
    if (!error) return;
    const status = detail?.xhr?.status;
    const fromPagination = isPagination(detail);
    if (status === 401 || status === 403) {
        error.textContent = error.dataset.sessionError || error.textContent;
    } else if (fromPagination) {
        error.textContent = error.dataset.paginationError || error.textContent;
    } else {
        error.textContent = error.dataset.searchError || error.textContent;
    }
    error.hidden = false;
}

function initSearch() {
    if (!form || !search || !indicator || !error || !results) return;

    for (const target of [form, results]) {
        target.addEventListener("htmx:beforeRequest", ({ detail }) => {
            const polling = isPoll(detail);
            form.toggleAttribute("data-polling", polling);
            // Changing the status text is what makes screen readers announce the search, so polls stay silent.
            indicator.textContent = polling ? "" : indicator.dataset.label || "";
            if (!polling) error.hidden = true;
        });
        target.addEventListener("htmx:afterRequest", () => {
            indicator.textContent = "";
        });
        for (const event of ["htmx:sendError", "htmx:responseError", "htmx:timeout"]) {
            target.addEventListener(event, ({ detail }) => {
                const expired = detail.xhr?.status === 401;
                if (expired) stopPolling();
                // The next refresh may work again after any other failure, so those stay silent.
                if (expired || !isPoll(detail)) setRequestError(detail);
            });
        }
    }

    results.addEventListener("click", (event) => {
        const clearLink = event.target?.closest?.("[data-clear-search]");
        if (!clearLink || !window.htmx) return;
        event.preventDefault();
        search.value = "";
        search.focus();
        window.htmx.trigger(form, "submit");
    });

    // A refresh keeps every page the list shows and tells the server which list it already has.
    form.addEventListener("htmx:configRequest", ({ detail }) => {
        if (!isPoll(detail)) return;
        // A session still ends after 30 idle minutes while the list is open, so the server must know these apart.
        detail.headers["Fieldlog-Poll"] = "1";
        setParameter(detail.parameters, "count", String(noteRows().length));
        const since = results.querySelector("[data-notes-summary]")?.dataset.since;
        if (since) setParameter(detail.parameters, "since", since);
    });

    let rowsBeforePage = 0;
    results.addEventListener("htmx:beforeRequest", ({ detail }) => {
        if (isPagination(detail)) rowsBeforePage = noteRows().length;
    });

    results.addEventListener("htmx:afterSettle", ({ detail }) => {
        if (!isPagination(detail)) return;
        // Older notes are appended, so focus moves to the first of them.
        const firstNew = noteRows()[rowsBeforePage]?.querySelector(".note-card");
        if (firstNew) {
            firstNew.focus({ preventScroll: true });
            firstNew.scrollIntoView({ behavior: reducedMotion.matches ? "auto" : "smooth", block: "center" });
        }
    });

    document.addEventListener("keydown", (event) => {
        if (event.key !== "/" || event.metaKey || event.ctrlKey || event.altKey) return;
        const active = document.activeElement;
        if (active && (active.tagName === "INPUT" || active.tagName === "TEXTAREA" || active.isContentEditable)) {
            return;
        }
        event.preventDefault();
        search.focus();
        search.select();
    });

    results.addEventListener("htmx:beforeSwap", ({ detail }) => {
        if (!detail.shouldSwap || detail.isError) return;
        // Pagination carries the server-trimmed term.
        // The search field may still include surrounding spaces.
        const params = detail.requestConfig?.parameters;
        const rawQuery = params instanceof FormData ? params.get("q") : params?.q;
        const sentQuery = String(rawQuery ?? "").trim();
        if (sentQuery !== search.value.trim()) {
            detail.shouldSwap = false;
            return;
        }

        if (!form.hasAttribute("data-live-list") || isPagination(detail)) {
            error.hidden = true;
            return;
        }

        const fragment = document.createElement("template");
        fragment.innerHTML = detail.serverResponse;
        const summary = results.querySelector("[data-notes-summary]");
        const nextSummary = fragment.content.querySelector("[data-notes-summary]");
        const list = results.querySelector(".note-list");
        const nextList = fragment.content.querySelector(".note-list");
        const pagination = results.querySelector("#pagination-actions");
        const nextPagination = fragment.content.querySelector("#pagination-actions");
        if (!summary || !nextSummary || !list || !nextList) return;

        // Merging in place keeps keyboard focus and scroll position across searches and refreshes.
        detail.shouldSwap = false;
        if (!summary.isEqualNode(nextSummary)) summary.replaceWith(nextSummary);
        updateNotes(list, Array.from(nextList.children), isPoll(detail));
        if (pagination && nextPagination && !pagination.isEqualNode(nextPagination)) {
            pagination.replaceWith(nextPagination);
            window.htmx?.process(nextPagination);
        }
        error.hidden = true;
    });

    if (form.hasAttribute("data-live-list")) {
        const seconds = Number(form.dataset.pollSeconds) || 30;
        pollTimer = setInterval(poll, seconds * 1000);
        document.addEventListener("visibilitychange", poll);
    }
}

function initCharCounters() {
    for (const counter of document.querySelectorAll("[data-char-count-for]")) {
        const fieldId = counter.getAttribute("data-char-count-for");
        const max = counter.getAttribute("data-max");
        const unit = counter.getAttribute("data-unit");
        if (!fieldId || !max || !unit) continue;
        const field = document.getElementById(fieldId);
        if (!field || !("value" in field)) continue;
        const renderCount = () => {
            const count = Array.from(String(field.value)).length;
            counter.textContent = `${count} / ${max} ${unit}`;
            counter.toggleAttribute("data-at-limit", count >= Number(max));
        };
        field.addEventListener("input", renderCount);
        renderCount();
    }
}

function initDetailTools() {
    for (const element of document.querySelectorAll(".js-only")) {
        if (element.hasAttribute("data-location-control")) continue;
        element.hidden = false;
    }

    const lightbox = document.querySelector("[data-photo-lightbox]");
    const lightboxImage = lightbox?.querySelector("[data-lightbox-img]");
    const openButtons = document.querySelectorAll("[data-open-lightbox]");
    const closeLightbox = document.querySelector("[data-close-lightbox]");
    if (lightbox && lightboxImage && typeof lightbox.showModal === "function") {
        for (const button of openButtons) {
            button.addEventListener("click", () => {
                lightboxImage.src = button.dataset.photoSrc ?? "";
                lightbox.showModal();
            });
        }
        closeLightbox?.addEventListener("click", () => lightbox.close());
        lightbox.addEventListener("click", (event) => {
            if (event.target === lightbox) lightbox.close();
        });
    } else {
        for (const button of openButtons) button.hidden = true;
    }

    for (const button of document.querySelectorAll("[data-copy-text]")) {
        if (!navigator.clipboard?.writeText) {
            button.hidden = true;
            continue;
        }
        button.addEventListener("click", async () => {
            const text = button.dataset.copyText;
            if (!text) return;
            try {
                await navigator.clipboard.writeText(text);
                button.textContent = button.dataset.copiedLabel || "";
                setTimeout(() => {
                    button.textContent = button.dataset.copyLabel || "";
                }, 2000);
            } catch {
                // Ignore clipboard denial without disrupting the page.
            }
        });
    }
}

/** Shares a note through the system share sheet, or copies its text where the browser has none. */
function initShareButtons() {
    for (const button of document.querySelectorAll("[data-share-text]")) {
        const canShare = typeof navigator.share === "function";
        if (!canShare && !navigator.clipboard?.writeText) {
            button.hidden = true;
            continue;
        }
        button.addEventListener("click", async () => {
            const text = button.dataset.shareText || "";
            if (canShare) {
                try {
                    await navigator.share({ title: button.dataset.shareTitle || "", text });
                } catch {
                    // A dismissed share sheet rejects, and there is nothing to report.
                }
                return;
            }
            try {
                await navigator.clipboard.writeText(text);
                button.textContent = button.dataset.copiedLabel || "";
                setTimeout(() => {
                    button.textContent = button.dataset.shareLabel || "";
                }, 2000);
            } catch {
                // Ignore clipboard denial without disrupting the page.
            }
        });
    }
}

const FORM_DRAFT_KEY = "fieldlog-form-draft";
const FORM_DRAFT_MAX_AGE_MS = 2 * 60 * 60 * 1000;
const LOCAL_DRAFT_PREFIX = "fieldlog-draft:";
const LOCAL_DRAFT_MAX_AGE_MS = 7 * 24 * 60 * 60 * 1000;
const LOCAL_DRAFT_DELAY_MS = 400;
const DRAFT_FIELDS = ["title", "note", "tags"];

/** Keeps the submitted text in this tab, so it survives an expired session, a stale form, or an upload error. */
function saveFormDraft(noteForm) {
    const draft = {
        action: noteForm.getAttribute("action"),
        revision: formRevision(noteForm),
        localKey: localDraftKey(noteForm),
        savedAt: Date.now(),
    };
    for (const name of DRAFT_FIELDS) {
        const field = noteForm.elements.namedItem(name);
        if (field) draft[name] = field.value;
    }
    try {
        sessionStorage.setItem(FORM_DRAFT_KEY, JSON.stringify(draft));
    } catch {
        // Storage can be full or disabled. The server still re-renders the text it received.
    }
}

/** Whether the page shows a note that a form just saved. Takes the marker out of the address, so it counts once. */
function takeSavedMarker() {
    if (location.hash !== "#saved") return false;
    history.replaceState(history.state, "", location.pathname + location.search);
    return true;
}

/** Takes the text saved on submit out of this tab. Returns it when it belongs to this form. */
function takeFormDraft(noteForm) {
    const saved = takeSavedMarker();
    let draft = null;
    try {
        draft = JSON.parse(sessionStorage.getItem(FORM_DRAFT_KEY) ?? "null");
        sessionStorage.removeItem(FORM_DRAFT_KEY);
    } catch {
        return null;
    }
    // Other pages also open after a failed save, and then the draft kept in this browser is the only copy of the text.
    if (saved && draft?.localKey) removeLocalDraft(draft.localKey);
    const belongs = draft && noteForm && draft.action === noteForm.getAttribute("action");
    return belongs && Date.now() - draft.savedAt < FORM_DRAFT_MAX_AGE_MS ? draft : null;
}

/** The browser storage key of a form's unsaved text, scoped to the signed-in account and the note. */
function localDraftKey(noteForm) {
    const scope = noteForm?.dataset.draftScope;
    return scope ? `${LOCAL_DRAFT_PREFIX}${scope}:${noteForm.getAttribute("action")}` : null;
}

/** The revision an edit form saves against, or an empty string for a new note. */
function formRevision(noteForm) {
    return noteForm.elements.namedItem("revision")?.value ?? "";
}

function readLocalDraft(key) {
    try {
        const draft = JSON.parse(localStorage.getItem(key) ?? "null");
        return draft && Date.now() - draft.savedAt < LOCAL_DRAFT_MAX_AGE_MS ? draft : null;
    } catch {
        return null;
    }
}

function writeLocalDraft(noteForm, key) {
    const draft = { revision: formRevision(noteForm), savedAt: Date.now() };
    for (const name of DRAFT_FIELDS) {
        const field = noteForm.elements.namedItem(name);
        if (field) draft[name] = field.value;
    }
    try {
        localStorage.setItem(key, JSON.stringify(draft));
    } catch {
        // Storage can be full or disabled, which only loses the copy kept for a later visit.
    }
}

function removeLocalDraft(key) {
    try {
        localStorage.removeItem(key);
    } catch {
        // Nothing to clean up when storage is unavailable.
    }
}

/** Forgets drafts that nobody came back to within a week. */
function pruneLocalDrafts() {
    try {
        const keys = [];
        for (let index = 0; index < localStorage.length; index += 1) {
            const key = localStorage.key(index);
            if (key?.startsWith(LOCAL_DRAFT_PREFIX)) keys.push(key);
        }
        for (const key of keys) {
            if (!readLocalDraft(key)) removeLocalDraft(key);
        }
    } catch {
        // Nothing to prune when storage is unavailable.
    }
}

function setFieldValue(field, value) {
    field.value = value;
    field.dispatchEvent(new Event("input", { bubbles: true }));
}

/** The draft's fields whose text differs from the form's. */
function changedDraftFields(noteForm, draft) {
    return DRAFT_FIELDS.filter((name) => {
        const field = noteForm.elements.namedItem(name);
        return field && typeof draft[name] === "string" && field.value !== draft[name];
    });
}

/** Puts the draft's text into the form. Returns the text it replaced, by field name. */
function applyDraft(noteForm, draft) {
    const replaced = {};
    for (const name of changedDraftFields(noteForm, draft)) {
        const field = noteForm.elements.namedItem(name);
        replaced[name] = field.value;
        setFieldValue(field, draft[name]);
    }
    return replaced;
}

/** Restores the draft with a notice that can put back the text it replaced. */
function restoreLocalDraft(noteForm, draft, key) {
    const replaced = applyDraft(noteForm, draft);
    const notice = noteForm.querySelector("[data-draft-notice]");
    if (Object.keys(replaced).length === 0 || !notice) return;
    notice.hidden = false;
    notice.querySelector("[data-discard-draft]")?.addEventListener("click", () => {
        for (const [name, value] of Object.entries(replaced)) {
            setFieldValue(noteForm.elements.namedItem(name), value);
        }
        removeLocalDraft(key);
        notice.hidden = true;
        noteForm.elements.namedItem("title")?.focus();
    });
}

/** Lets the writer choose between the note's newer version in the form and a draft of an older one. */
function offerOutdatedDraft(noteForm, draft, key) {
    const offer = noteForm.querySelector("[data-draft-offer]");
    if (!offer) return;
    offer.hidden = false;
    offer.querySelector("[data-use-draft]")?.addEventListener("click", () => {
        offer.hidden = true;
        restoreLocalDraft(noteForm, draft, key);
        // The text now belongs to the version it was compared with.
        writeLocalDraft(noteForm, key);
        noteForm.elements.namedItem("title")?.focus();
    });
    offer.querySelector("[data-discard-draft]")?.addEventListener("click", () => {
        offer.hidden = true;
        removeLocalDraft(key);
        noteForm.elements.namedItem("title")?.focus();
    });
}

/**
 * Keeps the form's text in this browser while it is typed, and brings it back when the form opens later.
 * Text typed against an older revision of the note, including a submitted draft, is only offered.
 */
function initLocalDraft(noteForm, outdatedSubmission) {
    const key = localDraftKey(noteForm);
    if (!key) return;
    pruneLocalDrafts();
    const fresh = noteForm.hasAttribute("data-draft-restore");
    const draft = outdatedSubmission ?? (fresh ? readLocalDraft(key) : null);
    if (draft && draft.revision === formRevision(noteForm)) {
        restoreLocalDraft(noteForm, draft, key);
    } else if (draft && changedDraftFields(noteForm, draft).length > 0) {
        offerOutdatedDraft(noteForm, draft, key);
    } else if (draft && fresh) {
        removeLocalDraft(key);
    }
    let pending = null;
    const flush = () => {
        if (pending === null) return;
        clearTimeout(pending);
        pending = null;
        writeLocalDraft(noteForm, key);
    };
    noteForm.addEventListener("input", (event) => {
        // Restoring or discarding a draft changes fields by script, which is not new typing.
        if (!event.isTrusted || !DRAFT_FIELDS.includes(event.target?.name)) return;
        clearTimeout(pending);
        pending = setTimeout(flush, LOCAL_DRAFT_DELAY_MS);
    });
    noteForm.addEventListener("submit", flush);
    window.addEventListener("pagehide", flush);
}

const MAP_SINGLE_NOTE_ZOOM = 13;
const MAP_MAX_FIT_ZOOM = 14;

/** Builds a map popup with DOM nodes, so note titles never become markup. */
function mapPopup(item) {
    const link = item.querySelector("a")?.cloneNode(true);
    const popup = document.createElement("div");
    if (link) popup.append(link);
    const time = item.querySelector("time");
    if (time) {
        const date = document.createElement("div");
        date.className = "note-meta";
        date.textContent = time.textContent;
        popup.append(date);
    }
    return popup;
}

/**
 * Draws the located notes on a Leaflet map above the coordinate list.
 * Without Leaflet or JavaScript the list alone stays, and `?note=<id>` opens that note's marker.
 */
function initNotesMap() {
    const container = document.getElementById("notes-map");
    const leaflet = window.L;
    if (!container || !leaflet) return;
    const items = [...document.querySelectorAll("[data-map-note]")];
    const points = items
        .map((item) => ({ item, lat: Number(item.dataset.lat), lon: Number(item.dataset.lon) }))
        .filter(({ lat, lon }) => Number.isFinite(lat) && Number.isFinite(lon));
    if (points.length === 0) return;
    container.hidden = false;
    const map = leaflet.map(container, { scrollWheelZoom: false });
    map.attributionControl.setPrefix(false);
    const credit = document.createElement("a");
    credit.href = "https://www.openstreetmap.org/copyright";
    credit.textContent = container.dataset.attribution || "";
    leaflet
        .tileLayer(container.dataset.tileUrl || "", {
            attribution: credit.outerHTML,
            maxZoom: 19,
            // Tile servers ask for the origin, which the page's own policy otherwise withholds.
            referrerPolicy: "strict-origin-when-cross-origin",
        })
        .addTo(map);
    const accent = getComputedStyle(document.documentElement).getPropertyValue("--green").trim() || "#2f6b3f";
    const markers = new Map();
    for (const { item, lat, lon } of points) {
        const marker = leaflet
            .circleMarker([lat, lon], { radius: 8, color: accent, weight: 2, fillOpacity: 0.6 })
            .bindPopup(mapPopup(item))
            .addTo(map);
        markers.set(item.dataset.id, { marker, lat, lon });
    }
    const focus = markers.get(new URLSearchParams(window.location.search).get("note"));
    if (focus) {
        map.setView([focus.lat, focus.lon], MAP_SINGLE_NOTE_ZOOM);
        focus.marker.openPopup();
    } else if (points.length === 1) {
        map.setView([points[0].lat, points[0].lon], MAP_SINGLE_NOTE_ZOOM);
    } else {
        map.fitBounds(
            points.map(({ lat, lon }) => [lat, lon]),
            { padding: [24, 24], maxZoom: MAP_MAX_FIT_ZOOM },
        );
    }
    container.dataset.ready = "true";
}

function initEditForm() {
    const editForm = document.querySelector("[data-edit-form]");
    const submitted = takeFormDraft(editForm);
    if (!editForm) return;
    const current = submitted?.revision === formRevision(editForm);
    let dirty = current && Object.keys(applyDraft(editForm, submitted)).length > 0;
    initLocalDraft(editForm, current ? null : submitted);
    let submitting = false;
    const markDirty = () => {
        dirty = true;
    };
    editForm.addEventListener("input", markDirty);
    editForm.addEventListener("keydown", (event) => {
        if ((event.metaKey || event.ctrlKey) && event.key === "Enter" && !submitting) {
            event.preventDefault();
            editForm.requestSubmit();
        }
    });
    editForm.addEventListener("submit", () => {
        if (submitting) return;
        submitting = true;
        dirty = false;
        saveFormDraft(editForm);
        for (const button of editForm.querySelectorAll("button[type='submit']")) {
            button.disabled = true;
        }
    });
    window.addEventListener("beforeunload", (event) => {
        if (dirty && !submitting) {
            event.preventDefault();
            event.returnValue = "";
        }
    });
}

function stripJpegMetadata(bytes) {
    if (bytes.length < 4 || bytes[0] !== 0xff || bytes[1] !== 0xd8) return null;
    const chunks = [bytes.subarray(0, 2)];
    let offset = 2;
    while (offset < bytes.length) {
        if (bytes[offset] !== 0xff) return null;
        while (offset < bytes.length && bytes[offset] === 0xff) offset += 1;
        if (offset >= bytes.length) return null;
        const marker = bytes[offset];
        offset += 1;
        if (marker === 0xd9) {
            chunks.push(new Uint8Array([0xff, 0xd9]));
            const total = chunks.reduce((sum, part) => sum + part.length, 0);
            const out = new Uint8Array(total);
            let pos = 0;
            for (const part of chunks) {
                out.set(part, pos);
                pos += part.length;
            }
            return out;
        }
        if (marker === 0xda) {
            const scanStart = offset - 2;
            if (offset + 2 > bytes.length) return null;
            const headerLen = (bytes[offset] << 8) | bytes[offset + 1];
            offset += headerLen;
            while (offset < bytes.length) {
                if (bytes[offset] !== 0xff) {
                    offset += 1;
                    continue;
                }
                let next = offset + 1;
                while (next < bytes.length && bytes[next] === 0xff) next += 1;
                if (next >= bytes.length) return null;
                const nextMarker = bytes[next];
                if (nextMarker === 0x00 || (nextMarker >= 0xd0 && nextMarker <= 0xd7)) {
                    offset = next + 1;
                } else {
                    chunks.push(bytes.subarray(scanStart, offset));
                    break;
                }
            }
            continue;
        }
        if (offset + 2 > bytes.length) return null;
        const length = (bytes[offset] << 8) | bytes[offset + 1];
        if (length < 2 || offset + length > bytes.length) return null;
        const isMetadata = (marker >= 0xe0 && marker <= 0xef) || marker === 0xfe;
        if (!isMetadata) {
            chunks.push(bytes.subarray(offset - 2, offset + length));
        }
        offset += length;
    }
    return null;
}

async function decodeImageSource(file) {
    if (typeof createImageBitmap === "function") {
        try {
            const bitmap = await createImageBitmap(file);
            return {
                width: bitmap.width,
                height: bitmap.height,
                draw: (ctx, w, h) => ctx.drawImage(bitmap, 0, 0, w, h),
                close: () => bitmap.close(),
            };
        } catch {
            // Fall back to HTMLImageElement decoding.
        }
    }
    const url = URL.createObjectURL(file);
    try {
        const img = await new Promise((resolve, reject) => {
            const element = new Image();
            element.addEventListener("load", () => resolve(element), { once: true });
            element.addEventListener("error", () => reject(new Error("decode failed")), { once: true });
            element.src = url;
        });
        return {
            width: img.naturalWidth,
            height: img.naturalHeight,
            draw: (ctx, w, h) => ctx.drawImage(img, 0, 0, w, h),
            close: () => {},
        };
    } finally {
        URL.revokeObjectURL(url);
    }
}

async function encodeWithinBudget(canvas, qualities, index, maxBytes) {
    if (index >= qualities.length) {
        const err = new Error("too_large");
        err.code = "too_large";
        throw err;
    }
    const blob = await new Promise((resolve) => canvas.toBlob(resolve, "image/jpeg", qualities[index]));
    if (!blob) throw new Error("encode");
    const raw = new Uint8Array(await blob.arrayBuffer());
    const stripped = stripJpegMetadata(raw);
    if (!stripped) throw new Error("strip");
    if (stripped.byteLength <= maxBytes) {
        return new File([stripped], "photo.jpg", { type: "image/jpeg" });
    }
    return encodeWithinBudget(canvas, qualities, index + 1, maxBytes);
}

async function prepareJpeg(file, maxDimension, maxBytes) {
    const source = await decodeImageSource(file);
    try {
        if (!source.width || !source.height) throw new Error("empty");
        const scale = Math.min(1, maxDimension / Math.max(source.width, source.height));
        const width = Math.max(1, Math.round(source.width * scale));
        const height = Math.max(1, Math.round(source.height * scale));
        const canvas = document.createElement("canvas");
        canvas.width = width;
        canvas.height = height;
        const ctx = canvas.getContext("2d");
        if (!ctx) throw new Error("canvas");
        ctx.fillStyle = "#ffffff";
        ctx.fillRect(0, 0, width, height);
        source.draw(ctx, width, height);

        return await encodeWithinBudget(canvas, [0.86, 0.78, 0.68, 0.56, 0.44], 0, maxBytes);
    } finally {
        source.close();
    }
}

/** Formats a location preview like the server does, with the page's decimal separator. */
function formatCoordinates(lat, lon, decimalSeparator) {
    return `${lat.toFixed(5)}°, ${lon.toFixed(5)}°`.replaceAll(".", decimalSeparator);
}

const TIME_ZONE_COOKIE = "fieldlog-tz";

/** Stores the browser's IANA time zone in a cookie, so the server renders note dates as the viewer's calendar dates. */
function rememberTimeZone() {
    const zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
    if (!zone || document.cookie.split("; ").includes(`${TIME_ZONE_COOKIE}=${zone}`)) return;
    const secure = location.protocol === "https:" ? "; Secure" : "";
    document.cookie = `${TIME_ZONE_COOKIE}=${zone}; Path=/; Max-Age=31536000; SameSite=Lax${secure}`;
}

/** Prepares up to the note's photo limit and captures the browser location in the new and edit note forms. */
function initNoteForm() {
    const noteForm = document.querySelector("[data-note-form]");
    if (!noteForm) return;

    const photoInput = noteForm.querySelector("[data-photo-input]");
    const photoStatus = noteForm.querySelector("[data-photo-status]");
    const photoPreviews = noteForm.querySelector("[data-photo-previews]");
    const submitButton = noteForm.querySelector("[data-submit-note]");
    const maxPhotos = Number(photoInput?.dataset.maxPhotos) || 4;

    // Prepared JPEGs in upload order, each with a preview URL.
    let prepared = [];
    let photoJob = 0;
    let preparingPhoto = false;

    // Photos the edit form keeps count against the same limit as new ones.
    const keptCount = () => noteForm.querySelectorAll("[data-kept-photo]:checked").length;

    const showPhotoStatus = (message, isError) => {
        if (!photoStatus) return;
        photoStatus.textContent = message ?? photoInput?.dataset.hintLabel ?? "";
        photoStatus.toggleAttribute("data-error", Boolean(isError));
    };

    // Keyboard shortcuts call requestSubmit, which ignores the disabled button. Hold every submission
    // until the prepared photos replace the original files, before other submit listeners can run.
    noteForm.addEventListener(
        "submit",
        (event) => {
            const tooMany = keptCount() + prepared.length > maxPhotos;
            if (preparingPhoto || tooMany) {
                event.preventDefault();
                event.stopImmediatePropagation();
            }
            if (tooMany) showPhotoStatus(photoInput?.dataset.tooManyLabel, true);
        },
        { capture: true },
    );

    const revokePreviews = () => {
        for (const photo of prepared) URL.revokeObjectURL(photo.url);
    };

    // Point the file input at the prepared JPEGs, so the form uploads them instead of the originals.
    const syncInput = () => {
        if (!photoInput || typeof DataTransfer !== "function") return;
        const transfer = new DataTransfer();
        for (const photo of prepared) transfer.items.add(photo.file);
        photoInput.files = transfer.files;
    };

    const renderPreviews = () => {
        if (!photoPreviews) return;
        const items = prepared.map((photo, index) => {
            const item = document.createElement("li");
            const image = document.createElement("img");
            image.src = photo.url;
            image.alt = photoInput?.dataset.previewLabel ?? "";
            const remove = document.createElement("button");
            remove.type = "button";
            remove.className = "button secondary small";
            remove.textContent = photoInput?.dataset.removeLabel ?? "";
            remove.addEventListener("click", () => removePhoto(index));
            item.append(image, remove);
            return item;
        });
        photoPreviews.replaceChildren(...items);
        photoPreviews.hidden = items.length === 0;
    };

    const removePhoto = (index) => {
        const [removed] = prepared.splice(index, 1);
        if (removed) URL.revokeObjectURL(removed.url);
        syncInput();
        renderPreviews();
        showPhotoStatus(prepared.length ? photoInput?.dataset.readyLabel : photoInput?.dataset.hintLabel, false);
    };

    const clearPhotos = (statusMessage, isError) => {
        photoJob += 1;
        revokePreviews();
        prepared = [];
        if (photoInput) photoInput.value = "";
        renderPreviews();
        showPhotoStatus(statusMessage, isError);
        preparingPhoto = false;
        if (submitButton) submitButton.disabled = false;
    };

    if (photoInput) {
        const maxBytes = Number(photoInput.dataset.maxBytes) || 3_000_000;
        const maxDimension = Number(photoInput.dataset.maxDimension) || 2560;

        photoInput.addEventListener("change", async () => {
            const files = Array.from(photoInput.files ?? []);
            if (!files.length) {
                clearPhotos(photoInput.dataset.hintLabel, false);
                return;
            }
            if (files.length > maxPhotos - keptCount()) {
                clearPhotos(photoInput.dataset.tooManyLabel, true);
                return;
            }
            const jobId = ++photoJob;
            preparingPhoto = true;
            if (submitButton) submitButton.disabled = true;
            showPhotoStatus(photoInput.dataset.preparingLabel, false);
            try {
                const jpegs = await Promise.all(files.map((file) => prepareJpeg(file, maxDimension, maxBytes)));
                if (jobId !== photoJob) return;
                revokePreviews();
                prepared = jpegs.map((file) => ({ file, url: URL.createObjectURL(file) }));
                syncInput();
                renderPreviews();
                showPhotoStatus(photoInput.dataset.readyLabel, false);
                preparingPhoto = false;
                if (submitButton) submitButton.disabled = false;
            } catch (err) {
                if (jobId !== photoJob) return;
                const message =
                    err?.code === "too_large" ? photoInput.dataset.tooLargeLabel : photoInput.dataset.errorLabel;
                clearPhotos(message, true);
            }
        });

        window.addEventListener("pagehide", revokePreviews);
    }

    const locationControl = noteForm.querySelector("[data-location-control]");
    const latInput = noteForm.querySelector("[data-location-lat]");
    const lonInput = noteForm.querySelector("[data-location-lon]");
    const requestBtn = noteForm.querySelector("[data-location-request]");
    const clearBtn = noteForm.querySelector("[data-location-clear]");
    const locationDisplay = noteForm.querySelector("[data-location-display]");

    if (
        locationControl &&
        latInput &&
        lonInput &&
        requestBtn &&
        clearBtn &&
        locationDisplay &&
        "geolocation" in navigator
    ) {
        locationControl.hidden = false;
        const decimalSeparator = locationControl.dataset.decimalSeparator || ".";

        requestBtn.addEventListener("click", () => {
            requestBtn.disabled = true;
            locationDisplay.textContent = locationControl.dataset.requestingLabel || "";
            locationDisplay.removeAttribute("data-error");

            navigator.geolocation.getCurrentPosition(
                ({ coords }) => {
                    latInput.value = coords.latitude.toFixed(6);
                    lonInput.value = coords.longitude.toFixed(6);
                    locationDisplay.textContent = formatCoordinates(
                        coords.latitude,
                        coords.longitude,
                        decimalSeparator,
                    );
                    locationDisplay.removeAttribute("data-error");
                    clearBtn.hidden = false;
                    requestBtn.disabled = false;
                    noteForm.dispatchEvent(new Event("input", { bubbles: true }));
                },
                (geoError) => {
                    const denied = geoError?.code === 1;
                    locationDisplay.textContent = denied
                        ? locationControl.dataset.deniedLabel || ""
                        : locationControl.dataset.unavailableLabel || "";
                    locationDisplay.setAttribute("data-error", "");
                    requestBtn.disabled = false;
                },
                { enableHighAccuracy: true, timeout: 10_000, maximumAge: 60_000 },
            );
        });

        clearBtn.addEventListener("click", () => {
            latInput.value = "";
            lonInput.value = "";
            locationDisplay.textContent = "";
            locationDisplay.removeAttribute("data-error");
            clearBtn.hidden = true;
            noteForm.dispatchEvent(new Event("input", { bubbles: true }));
        });
    }
}

/** Shows the tags typed into a note form as chips, each with a button that removes it from the text. */
function initTagFields() {
    for (const group of document.querySelectorAll("[data-tag-field]")) {
        const input = group.querySelector("[data-tag-input]");
        const chips = group.querySelector("[data-tag-chips]");
        if (!input || !chips) continue;
        const parse = () => {
            const tags = [];
            for (const part of input.value.split(",")) {
                const tag = part.trim().toLowerCase();
                if (tag && !tags.includes(tag)) tags.push(tag);
            }
            return tags;
        };
        const render = () => {
            const items = parse().map((tag) => {
                const item = document.createElement("li");
                item.className = "tag";
                item.textContent = tag;
                const remove = document.createElement("button");
                remove.type = "button";
                remove.className = "tag-remove";
                remove.textContent = "×";
                remove.setAttribute("aria-label", `${group.dataset.removeLabel ?? ""} ${tag}`.trim());
                remove.addEventListener("click", () => {
                    input.value = parse()
                        .filter((kept) => kept !== tag)
                        .join(", ");
                    input.dispatchEvent(new Event("input", { bubbles: true }));
                    input.focus();
                });
                item.append(remove);
                return item;
            });
            chips.replaceChildren(...items);
            chips.hidden = items.length === 0;
        };
        input.addEventListener("input", render);
        render();
    }
}

rememberTimeZone();
initSearch();
initCharCounters();
initDetailTools();
initShareButtons();
initEditForm();
initNoteForm();
initTagFields();
initNotesMap();
