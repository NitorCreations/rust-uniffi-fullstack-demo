# English and Finnish across Fieldlog

The native apps use the system language by default, with English as the fallback,
and do not have an in-app language picker.
Settings links to the system page where the user can choose another language for the app,
except on the Mac and on Android versions before 13, which have no such page to open.
The web notebook follows the browser's `Accept-Language` header with English fallback
and offers an explicit English/Finnish switcher (`POST /language` storing a `fieldlog-lang` cookie),
while the static site serves `/fi/` routes.
Changing language changes controls and descriptions, not user-entered titles, notes, photos, or stored coordinates.
Dates and coordinates use locale-appropriate formatters at display time.
The web notebook shows dates in the browser's time zone from the `fieldlog-tz` cookie, falling back to UTC.
URLs and account identifiers remain unchanged.

## Where to make changes

- **iOS:** Use localizable SwiftUI literals or `LocalizedStringResource` for complete phrases,
  including accessibility hints and typed error messages.
  Edit [Localizable.xcstrings](../ios/Fieldlog/Localizable.xcstrings)
  and the [permission descriptions](../ios/Fieldlog/InfoPlist.xcstrings).
  Siri and Spotlight phrases for the New Note shortcut live in [AppShortcuts.xcstrings](../ios/Fieldlog/AppShortcuts.xcstrings),
  and the widget and Control Center control have their own [catalog](../ios/FieldlogWidgets/Localizable.xcstrings).
  The source keys are English, except in the InfoPlist catalog where English values are explicit.
  Count-dependent phrases have `one` and `other` variations in both languages.
  Keep the bundle's language declarations in [Info.plist](../ios/Fieldlog/Info.plist) in sync.
- **Android:** Edit the [English defaults](../android/app/src/main/res/values/strings.xml)
  and [Finnish translations](../android/app/src/main/res/values-fi/strings.xml) together.
  Use `stringResource` or `pluralStringResource`, including for accessibility descriptions and permission explanations.
  Only the brand and example URL are non-translatable.
  The New note app shortcut in `res/xml/shortcuts.xml` takes its labels from the same string resources.
  Gradle generates its locale config from `unqualifiedResLocale=en` and filters packaged locales to `en` and `fi`.
- **Web notebook and static site:** Edit the compile-time English and Finnish catalog in
  [web/src/i18n.rs](../web/src/i18n.rs), the Askama templates in [web/templates/](../web/templates/),
  and the standalone static pages in [web/site/](../web/site/) and [web/site/fi/](../web/site/fi/).
  Notebook language switching uses `POST /language` so notebook URLs and browser history never contain language query parameters.
- **Shared boundaries:** Translate typed failures in each presentation layer.
  Do not show raw exception or Rust `Display` error text or parse server diagnostics.
  The core, backend API, and external OIDC provider screens remain outside these catalogs.
  Localized links open the same destinations in both languages.

## Automated checks

Run `uv run --script scripts/check-localization.py` from the repository root.
A pre-commit hook also runs it when a catalog, Swift source, or static page changes.
Only `./test.sh --all` compares the text in Swift sources with the catalogs, because that needs compiler output.
It checks native key coverage, nonempty translations, placeholder positions and types,
required plurals, English defaults, and static web site English/Finnish page parity.
`cd web && bun run test:web` verifies Finnish `Accept-Language` auto-detection, unsupported-locale English fallback,
EN/FI switching with and without JavaScript, Finnish date/coordinate/plural formatting,
localized validation and error pages, `/fi/` static routes, dark mode, and 320 px mobile widths.
Negative fixtures include a missing translation, swapped argument types, an empty value,
missing quantity forms, and an incorrect fallback language.
Reordering arguments with explicit positions is allowed.
`./test.sh --all` includes this check, full Android debug lint (including translations),
and a comparison with strings extracted by the Swift compiler.
The compiler cannot detect English text passed to an API as an ordinary runtime string, so review those call sites too.

The iOS language UI test launches in English, Finnish, and an unsupported language,
checks accessible welcome and add-entry labels, and saves the same untranslated title in all three configurations.
The Android instrumented suite verifies packaged resources, English fallback, and counts 0, 1, and 2.
For the saved-detail test, use a dedicated API 35 emulator set to UTC.
Install the isolated app and instrumentation APKs built with `-Pfieldlog.uiTests=true`.
Set the system language/region to English (United States) and select the 12-hour clock.
After the emulator is unlocked, select its serial explicitly and run:

```sh
adb -s "$SERIAL" shell cmd locale set-app-locales dev.fieldlog.app.uitest --locales fi-FI
adb -s "$SERIAL" shell am instrument -w -e class dev.fieldlog.app.FieldlogUiTest -e detailLanguage fi \
  dev.fieldlog.app.uitest.test/androidx.test.runner.AndroidJUnitRunner
```

Repeat with Finnish (Finland) system preferences, 24-hour time, `--locales en-US`, and `-e detailLanguage en`.
Verify the device configuration with `am get-config` and the app language with `cmd locale get-app-locales`.
For iOS, run `FieldlogUITests/testNotebookLanguageAndEnglishFallback`,
`testLocatedDetailWithIndependentLanguageAndRegion`,
and `testPendingCountWithIndependentLanguageAndRegion` on a dedicated simulator.
For a new language, add both resource sets, extend the packaged locales, and check its own required plural categories.
