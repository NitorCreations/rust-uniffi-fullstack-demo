// Interactive Fieldlog Theme Studio supporting both the live Bun dev server (hot-reload + save/sync)
// and zero-downgrade standalone static HTML mode (import/download/copy tokens.json).
(() => {
    const GROUPS = [
        { id: "surfaces", title: "Backgrounds & Surfaces", open: true },
        { id: "text", title: "Text & Borders", open: true },
        { id: "brand", title: "Brand & Actions", open: true },
        { id: "danger", title: "Danger & Errors", open: true },
        { id: "launch", title: "Marketing Launch", open: false },
        { id: "material3", title: "Material 3 Surfaces & Containers", open: false },
    ];

    const CONTRAST_PAIRS = [
        { name: "Primary text on canvas", fg: "ink", bg: "canvas" },
        { name: "Primary text on surface", fg: "ink", bg: "surface" },
        { name: "Primary text on paper", fg: "ink", bg: "paper" },
        { name: "Muted text on canvas", fg: "muted", bg: "canvas" },
        { name: "Accent link on canvas", fg: "green", bg: "canvas" },
        { name: "Accent link on surface", fg: "green", bg: "surface" },
        { name: "Button label on accent", fg: "button-ink", bg: "green" },
        { name: "Danger label on danger", fg: "danger-ink", bg: "danger-bg" },
        { name: "Error text on error banner", fg: "error-ink", bg: "error-bg" },
        { name: "Launch text on launch banner", fg: "launch-ink", bg: "launch-bg" },
        { name: "Mint eyebrow on launch banner", fg: "mint", bg: "launch-bg" },
    ];

    const HEX_RE = /^#[0-9a-fA-F]{6}$/;

    const state = {
        baseline: null,
        tokens: null,
        history: [],
        viewMode: "light",
        editMode: "light",
        platform: "all",
        activeTab: "tokens",
        serverMode: false,
    };

    const els = {
        modeBadge: document.getElementById("studio-mode-badge"),
        editingNote: document.getElementById("editing-mode-note"),
        panelTokens: document.getElementById("panel-tokens"),
        panelContrast: document.getElementById("panel-contrast"),
        contrastPill: document.getElementById("contrast-summary-pill"),
        stage: document.getElementById("studio-stage"),
        boardTemplate: document.getElementById("preview-stage-template"),
        toast: document.getElementById("studio-toast"),
        dropOverlay: document.getElementById("drop-overlay"),
        btnUndo: document.getElementById("btn-undo"),
        btnReset: document.getElementById("btn-reset"),
        btnImport: document.getElementById("btn-import"),
        fileImport: document.getElementById("file-import"),
        btnCopy: document.getElementById("btn-copy"),
        btnDownload: document.getElementById("btn-download"),
        btnSave: document.getElementById("btn-save"),
    };

    let toastTimer = null;

    function showToast(message, isError = false) {
        if (!els.toast) return;
        els.toast.textContent = message;
        els.toast.classList.toggle("error", isError);
        els.toast.hidden = false;
        if (toastTimer) clearTimeout(toastTimer);
        toastTimer = setTimeout(() => {
            els.toast.hidden = true;
        }, 3200);
    }

    function clone(obj) {
        return JSON.parse(JSON.stringify(obj));
    }

    function hexToRgb(hex) {
        return [
            Number.parseInt(hex.slice(1, 3), 16),
            Number.parseInt(hex.slice(3, 5), 16),
            Number.parseInt(hex.slice(5, 7), 16),
        ];
    }

    function relativeLuminance(hex) {
        const [r, g, b] = hexToRgb(hex).map((v) => {
            const s = v / 255;
            return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
        });
        return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    }

    function contrastRatio(hexA, hexB) {
        const l1 = relativeLuminance(hexA);
        const l2 = relativeLuminance(hexB);
        const lighter = Math.max(l1, l2);
        const darker = Math.min(l1, l2);
        return (lighter + 0.05) / (darker + 0.05);
    }

    function contrastGrade(ratio) {
        if (ratio >= 7) return { label: "AAA", cls: "aaa" };
        if (ratio >= 4.5) return { label: "AA", cls: "aa" };
        if (ratio >= 3) return { label: "AA Large", cls: "large" };
        return { label: "Fail", cls: "fail" };
    }

    function isDirty() {
        return JSON.stringify(state.tokens) !== JSON.stringify(state.baseline);
    }

    function updateToolbarButtons() {
        els.btnUndo.disabled = state.history.length === 0;
        els.btnReset.disabled = !isDirty();
    }

    function applyTokensToBoard(board, mode) {
        for (const [name, token] of Object.entries(state.tokens.color)) {
            board.style.setProperty(`--${name}`, token.$value[mode]);
        }
    }

    function wirePhoneTabs(board) {
        board.querySelectorAll("[data-ios-tab]").forEach((btn) => {
            btn.addEventListener("click", () => {
                const target = btn.getAttribute("data-ios-tab");
                board.querySelectorAll("[data-ios-tab]").forEach((b) => {
                    b.classList.toggle("active", b === btn);
                });
                board.querySelectorAll("[data-ios-screen]").forEach((screen) => {
                    screen.hidden = screen.getAttribute("data-ios-screen") !== target;
                });
            });
        });

        board.querySelectorAll("[data-android-tab]").forEach((btn) => {
            btn.addEventListener("click", () => {
                const target = btn.getAttribute("data-android-tab");
                board.querySelectorAll("[data-android-tab]").forEach((b) => {
                    b.classList.toggle("active", b === btn);
                });
                board.querySelectorAll("[data-android-screen]").forEach((screen) => {
                    screen.hidden = screen.getAttribute("data-android-screen") !== target;
                });
            });
        });
    }

    function applyPlatformFilter() {
        els.stage.querySelectorAll("[data-preview-platform]").forEach((card) => {
            const p = card.getAttribute("data-preview-platform");
            card.hidden = state.platform !== "all" && p !== state.platform;
        });
    }

    function renderStage() {
        const modes = state.viewMode === "both" ? ["light", "dark"] : [state.viewMode];
        els.stage.classList.toggle("side-by-side", state.viewMode === "both");
        els.stage.innerHTML = "";

        for (const mode of modes) {
            const frag = els.boardTemplate.content.cloneNode(true);
            const board = frag.querySelector(".preview-board");
            board.setAttribute("data-board-mode", mode);
            board.querySelector(".board-mode-label").textContent = mode === "light" ? "Light mode" : "Dark mode";
            applyTokensToBoard(board, mode);
            wirePhoneTabs(board);
            els.stage.appendChild(frag);
        }

        applyPlatformFilter();
    }

    function updateStageColors() {
        els.stage.querySelectorAll(".preview-board").forEach((board) => {
            const mode = board.getAttribute("data-board-mode") === "dark" ? "dark" : "light";
            applyTokensToBoard(board, mode);
        });
    }

    function updateEditingNote() {
        if (state.viewMode === "both") {
            els.editingNote.innerHTML = `Editing <strong>${state.editMode === "dark" ? "Dark" : "Light"}</strong> palette <button type="button" class="studio-btn" id="btn-toggle-edit-mode" style="margin-left:0.4rem;padding:0.15rem 0.45rem;font-size:0.72rem;">Switch to ${state.editMode === "dark" ? "Light" : "Dark"}</button>`;
            const toggleBtn = document.getElementById("btn-toggle-edit-mode");
            toggleBtn?.addEventListener("click", () => {
                state.editMode = state.editMode === "dark" ? "light" : "dark";
                updateEditingNote();
                renderTokenEditor();
                renderContrastPanel();
            });
        } else {
            state.editMode = state.viewMode;
            els.editingNote.innerHTML = `Editing <strong>${state.editMode === "dark" ? "Dark" : "Light"}</strong> palette`;
        }
    }

    function setTokenValue(name, hex, recordHistory = true) {
        const normalized = hex.toLowerCase();
        const current = state.tokens.color[name].$value[state.editMode];
        if (current === normalized) return;
        if (recordHistory) {
            state.history.push(clone(state.tokens));
            if (state.history.length > 50) state.history.shift();
        }
        state.tokens.color[name].$value[state.editMode] = normalized;
        updateStageColors();
        renderContrastPanel();
        updateToolbarButtons();
    }

    function renderTokenEditor() {
        els.panelTokens.innerHTML = "";

        for (const group of GROUPS) {
            const entries = Object.entries(state.tokens.color).filter(([, token]) => {
                const g = token.$extensions?.fieldlog?.group ?? "surfaces";
                return g === group.id;
            });
            if (entries.length === 0) continue;

            const details = document.createElement("details");
            details.className = "token-group";
            details.open = group.open;

            const summary = document.createElement("summary");
            summary.textContent = group.title;
            details.appendChild(summary);

            const list = document.createElement("div");
            list.className = "token-list";

            for (const [name, token] of entries) {
                const value = token.$value[state.editMode];
                const baseValue = state.baseline.color[name].$value[state.editMode];
                const label = token.$extensions?.fieldlog?.label ?? name;

                const row = document.createElement("div");
                row.className = "token-row";
                row.title = token.$description;

                const swatch = document.createElement("input");
                swatch.type = "color";
                swatch.className = "token-swatch";
                swatch.value = value;
                swatch.setAttribute("aria-label", `${label} color picker`);

                const meta = document.createElement("div");
                meta.className = "token-meta";
                const labelEl = document.createElement("span");
                labelEl.className = "token-label";
                labelEl.textContent = label;
                const keyEl = document.createElement("span");
                keyEl.className = "token-key";
                keyEl.textContent = `--${name}`;
                meta.append(labelEl, keyEl);

                const hexInput = document.createElement("input");
                hexInput.type = "text";
                hexInput.className = "token-hex";
                hexInput.value = value;
                hexInput.maxLength = 7;
                hexInput.setAttribute("aria-label", `${label} hex value`);

                const resetBtn = document.createElement("button");
                resetBtn.type = "button";
                resetBtn.className = "token-reset";
                resetBtn.textContent = "↺";
                resetBtn.title = `Reset ${label} to ${baseValue}`;
                resetBtn.hidden = value === baseValue;

                swatch.addEventListener("input", () => {
                    hexInput.value = swatch.value.toLowerCase();
                    hexInput.classList.remove("invalid");
                    setTokenValue(name, swatch.value);
                    resetBtn.hidden = swatch.value.toLowerCase() === baseValue;
                });

                hexInput.addEventListener("input", () => {
                    const v = hexInput.value.trim();
                    if (HEX_RE.test(v)) {
                        hexInput.classList.remove("invalid");
                        swatch.value = v.toLowerCase();
                        setTokenValue(name, v);
                        resetBtn.hidden = v.toLowerCase() === baseValue;
                    } else {
                        hexInput.classList.add("invalid");
                    }
                });

                resetBtn.addEventListener("click", () => {
                    swatch.value = baseValue;
                    hexInput.value = baseValue;
                    hexInput.classList.remove("invalid");
                    setTokenValue(name, baseValue);
                    resetBtn.hidden = true;
                });

                row.append(swatch, meta, hexInput, resetBtn);
                list.appendChild(row);
            }

            details.appendChild(list);
            els.panelTokens.appendChild(details);
        }
    }

    function renderContrastPanel() {
        els.panelContrast.innerHTML = "";
        const list = document.createElement("div");
        list.className = "contrast-list";

        let failCount = 0;

        for (const pair of CONTRAST_PAIRS) {
            const fg = state.tokens.color[pair.fg].$value[state.editMode];
            const bg = state.tokens.color[pair.bg].$value[state.editMode];
            const ratio = contrastRatio(fg, bg);
            const grade = contrastGrade(ratio);
            if (grade.cls === "fail") failCount += 1;

            const item = document.createElement("div");
            item.className = "contrast-item";

            const sample = document.createElement("span");
            sample.className = "contrast-sample";
            sample.style.color = fg;
            sample.style.background = bg;
            sample.textContent = "Aa";

            const info = document.createElement("div");
            info.className = "contrast-info";
            const nameEl = document.createElement("span");
            nameEl.className = "contrast-name";
            nameEl.textContent = pair.name;
            const pairEl = document.createElement("span");
            pairEl.className = "contrast-pair";
            pairEl.textContent = `--${pair.fg} on --${pair.bg}`;
            info.append(nameEl, pairEl);

            const badge = document.createElement("span");
            badge.className = `contrast-badge ${grade.cls}`;
            badge.textContent = `${ratio.toFixed(1)}:1 · ${grade.label}`;

            item.append(sample, info, badge);
            list.appendChild(item);
        }

        els.panelContrast.appendChild(list);
        els.contrastPill.textContent = failCount === 0 ? "Pass" : `${failCount} fail`;
        els.contrastPill.classList.toggle("warn", failCount > 0);
    }

    function renderAll() {
        updateEditingNote();
        renderTokenEditor();
        renderContrastPanel();
        renderStage();
        updateToolbarButtons();
    }

    function loadImportedJson(text) {
        try {
            const parsed = JSON.parse(text);
            if (!parsed || typeof parsed !== "object" || !parsed.color) {
                throw new Error('JSON must contain a top-level "color" object');
            }
            for (const key of Object.keys(state.tokens.color)) {
                const incoming = parsed.color[key]?.$value;
                if (!incoming || !HEX_RE.test(incoming.light) || !HEX_RE.test(incoming.dark)) {
                    throw new Error(`Missing or invalid light/dark hex for "${key}"`);
                }
            }
            state.history.push(clone(state.tokens));
            state.tokens = parsed;
            renderAll();
            showToast("Loaded tokens.json");
        } catch (err) {
            showToast(err instanceof Error ? err.message : "Failed to parse JSON", true);
        }
    }

    function wireControls() {
        document.querySelectorAll("[data-mode]").forEach((btn) => {
            btn.addEventListener("click", () => {
                state.viewMode = btn.getAttribute("data-mode");
                document.querySelectorAll("[data-mode]").forEach((b) => {
                    b.setAttribute("aria-pressed", String(b === btn));
                });
                renderAll();
            });
        });

        document.querySelectorAll("[data-platform]").forEach((btn) => {
            btn.addEventListener("click", () => {
                state.platform = btn.getAttribute("data-platform");
                document.querySelectorAll("[data-platform]").forEach((b) => {
                    b.setAttribute("aria-pressed", String(b === btn));
                });
                applyPlatformFilter();
            });
        });

        document.querySelectorAll("[data-tab]").forEach((btn) => {
            btn.addEventListener("click", () => {
                state.activeTab = btn.getAttribute("data-tab");
                document.querySelectorAll("[data-tab]").forEach((b) => {
                    b.setAttribute("aria-selected", String(b === btn));
                });
                els.panelTokens.hidden = state.activeTab !== "tokens";
                els.panelContrast.hidden = state.activeTab !== "contrast";
            });
        });

        els.btnUndo.addEventListener("click", () => {
            const prev = state.history.pop();
            if (!prev) return;
            state.tokens = prev;
            renderAll();
        });

        els.btnReset.addEventListener("click", () => {
            state.history.push(clone(state.tokens));
            state.tokens = clone(state.baseline);
            renderAll();
            showToast("Reset to saved palette");
        });

        els.btnCopy.addEventListener("click", async () => {
            const json = `${JSON.stringify(state.tokens, null, 2)}\n`;
            try {
                await navigator.clipboard.writeText(json);
                showToast("Copied tokens.json to clipboard");
            } catch {
                showToast("Clipboard unavailable — use Download JSON instead", true);
            }
        });

        els.btnDownload.addEventListener("click", () => {
            const json = `${JSON.stringify(state.tokens, null, 2)}\n`;
            const blob = new Blob([json], { type: "application/json" });
            const url = URL.createObjectURL(blob);
            const a = document.createElement("a");
            a.href = url;
            a.download = "tokens.json";
            a.click();
            URL.revokeObjectURL(url);
            showToast("Downloaded tokens.json");
        });

        els.btnImport.addEventListener("click", () => els.fileImport.click());
        els.fileImport.addEventListener("change", async () => {
            const file = els.fileImport.files?.[0];
            if (!file) return;
            loadImportedJson(await file.text());
            els.fileImport.value = "";
        });

        window.addEventListener("dragover", (e) => {
            e.preventDefault();
            els.dropOverlay.hidden = false;
        });
        window.addEventListener("dragleave", (e) => {
            if (e.relatedTarget === null) els.dropOverlay.hidden = true;
        });
        window.addEventListener("drop", async (e) => {
            e.preventDefault();
            els.dropOverlay.hidden = true;
            const file = e.dataTransfer?.files?.[0];
            if (file) loadImportedJson(await file.text());
        });

        els.btnSave.addEventListener("click", async () => {
            try {
                els.btnSave.disabled = true;
                const res = await fetch("/api/tokens", {
                    method: "POST",
                    headers: { "Content-Type": "application/json" },
                    body: JSON.stringify(state.tokens),
                });
                const data = await res.json();
                if (!res.ok) {
                    throw new Error(data.error || "Failed to save tokens");
                }
                state.baseline = clone(state.tokens);
                updateToolbarButtons();
                renderTokenEditor();
                showToast(`Saved tokens.json and synced ${data.changed.length} file(s)`);
            } catch (err) {
                showToast(err instanceof Error ? err.message : "Save failed", true);
            } finally {
                els.btnSave.disabled = false;
            }
        });
    }

    function connectHotReload() {
        const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
        const ws = new WebSocket(`${proto}//${window.location.host}/ws`);
        ws.addEventListener("message", (event) => {
            try {
                const msg = JSON.parse(event.data);
                if (msg.type === "tokens-updated" && msg.tokens) {
                    state.baseline = clone(msg.tokens);
                    state.tokens = clone(msg.tokens);
                    renderAll();
                    showToast("Hot-reloaded theme/tokens.json");
                }
            } catch {
                // Ignore malformed messages.
            }
        });
    }

    async function init() {
        wireControls();

        const embeddedEl = document.getElementById("fieldlog-initial-tokens");
        let embedded = null;
        if (embeddedEl?.textContent) {
            try {
                embedded = JSON.parse(embeddedEl.textContent);
            } catch {
                embedded = null;
            }
        }

        if (window.location.protocol.startsWith("http")) {
            try {
                const res = await fetch("/api/tokens");
                if (res.ok) {
                    const remoteTokens = await res.json();
                    state.serverMode = true;
                    state.baseline = clone(remoteTokens);
                    state.tokens = clone(remoteTokens);
                    els.btnSave.hidden = false;
                    els.btnImport.hidden = false;
                    els.modeBadge.textContent = "Live Bun Server · File-watch hot reload enabled";
                    renderAll();
                    connectHotReload();
                    return;
                }
            } catch {
                // Fall back to embedded static tokens.
            }
        }

        if (embedded) {
            state.serverMode = false;
            state.baseline = clone(embedded);
            state.tokens = clone(embedded);
            els.btnSave.hidden = true;
            els.btnImport.hidden = false;
            els.modeBadge.textContent = "Standalone Static Studio · Import or Download tokens.json";
            renderAll();
            return;
        }

        els.modeBadge.textContent = "Error: could not load theme/tokens.json";
        showToast("Run `bun run theme:preview` or open the built static HTML.", true);
    }

    void init();
})();
