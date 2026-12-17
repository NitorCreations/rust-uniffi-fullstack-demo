(() => {
    const STORAGE_KEY = "fieldlog-theme";
    const root = document.documentElement;
    const darkMedia = matchMedia("(prefers-color-scheme: dark)");

    function readStoredTheme() {
        try {
            const value = localStorage.getItem(STORAGE_KEY);
            return value === "light" || value === "dark" ? value : null;
        } catch {
            return null;
        }
    }

    function writeStoredTheme(theme) {
        try {
            localStorage.setItem(STORAGE_KEY, theme);
        } catch {
            // Ignore storage restrictions in private browsing.
        }
    }

    function effectiveTheme() {
        const explicit = root.dataset.theme;
        if (explicit === "light" || explicit === "dark") return explicit;
        return darkMedia.matches ? "dark" : "light";
    }

    function applyTheme(theme) {
        if (theme === "light" || theme === "dark") {
            root.dataset.theme = theme;
        } else {
            delete root.dataset.theme;
        }
    }

    function updateToggle(button) {
        const isDark = effectiveTheme() === "dark";
        const label = isDark
            ? button.dataset.labelLight || "Switch to light theme"
            : button.dataset.labelDark || "Switch to dark theme";
        button.setAttribute("aria-label", label);
        button.setAttribute("title", label);
    }

    function syncToggles() {
        for (const button of document.querySelectorAll("[data-theme-toggle]")) {
            updateToggle(button);
        }
    }

    // Apply stored preference immediately before first paint to avoid a flash of the wrong theme.
    applyTheme(readStoredTheme());

    function init() {
        for (const button of document.querySelectorAll("[data-theme-toggle]")) {
            button.hidden = false;
            updateToggle(button);
            button.addEventListener("click", () => {
                const next = effectiveTheme() === "dark" ? "light" : "dark";
                applyTheme(next);
                writeStoredTheme(next);
                syncToggles();
            });
        }
    }

    if (document.readyState === "loading") {
        document.addEventListener("DOMContentLoaded", init);
    } else {
        init();
    }

    darkMedia.addEventListener("change", () => {
        if (!readStoredTheme()) syncToggles();
    });

    window.addEventListener("storage", (event) => {
        if (event.key !== STORAGE_KEY) return;
        applyTheme(readStoredTheme());
        syncToggles();
    });
})();
