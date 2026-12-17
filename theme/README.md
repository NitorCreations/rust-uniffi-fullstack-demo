# Fieldlog Unified Theme

`theme/tokens.json` is the single source of truth for Fieldlog's light and dark theme colors across:

- **Web, Notebook, Login, and Profile UI:** `web/site/assets/theme.css` (full Material 3 color tokens in plain CSS)
- **Android (Jetpack Compose & XML):**
  `android/app/src/main/java/dev/fieldlog/app/ui/theme/FieldlogColors.kt`
  and `android/app/src/main/res/values*/colors.xml`
- **iOS (Apple HIG + Brand Colors):**
  `ios/Fieldlog/Assets.xcassets/*.colorset/Contents.json` and `ios/Fieldlog/FieldlogThemeColors.swift`

## Live Theme Studio (For Designers)

Run the live studio with file-watch hot reload and one-click Save & Sync:

```shell
bun run --cwd web theme:preview
```

Then open `http://127.0.0.1:4173` in a browser.
You can tweak colors in Light, Dark, or Side-by-Side mode, inspect live WCAG contrast ratios,
preview Web, iOS (Apple HIG), and Android (Material 3) dummy screens,
and click **Save & Sync** to write `theme/tokens.json` and regenerate all platform files.

## Standalone Static HTML Export

Build a single self-contained HTML file with the exact same preview and editor features (no server required):

```shell
bun run --cwd web theme:preview:build
```

Open `theme/preview/dist/fieldlog-theme-studio.html` directly in any browser, tweak colors,
and click **Download JSON** (or drag and drop an existing `tokens.json` onto the page).

## Syncing and Checking

```shell
bun run --cwd web theme:sync   # Regenerate CSS, Android, and iOS files from theme/tokens.json
bun run --cwd web theme:check  # Fail if any generated file is out of date
```
