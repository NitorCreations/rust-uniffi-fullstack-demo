// Loads, validates, and renders Fieldlog's unified theme tokens into CSS, Android Compose/XML,
// and iOS Asset Catalog + SwiftUI helper outputs.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

export type TokenGroup = "surfaces" | "text" | "brand" | "danger" | "launch" | "material3";

export const REQUIRED_TOKEN_NAMES = [
    "paper",
    "canvas",
    "surface",
    "ink",
    "muted",
    "green",
    "mint",
    "line",
    "button-ink",
    "button-hover",
    "danger-bg",
    "danger-hover",
    "danger-ink",
    "error-bg",
    "error-border",
    "error-ink",
    "launch-bg",
    "launch-ink",
    "launch-border",
    "surface-container-lowest",
    "surface-container-high",
    "surface-container-highest",
    "secondary-container",
    "tertiary",
    "tertiary-container",
] as const;

export type TokenName = (typeof REQUIRED_TOKEN_NAMES)[number];

export interface ColorToken {
    $type: "color";
    $description: string;
    $value: {
        light: string;
        dark: string;
    };
    $extensions?: {
        fieldlog?: {
            group: TokenGroup;
            label: string;
        };
    };
}

export interface ThemeTokens {
    $schema?: string;
    color: Record<TokenName, ColorToken>;
}

export interface GeneratedFile {
    relativePath: string;
    content: string;
}

export interface SrgbComponents {
    alpha: string;
    blue: string;
    green: string;
    red: string;
}

const HEX_COLOR_RE = /^#[0-9a-fA-F]{6}$/;

const CSS_TOKEN_START = "/* BEGIN GENERATED THEME TOKENS */";
const CSS_TOKEN_END = "/* END GENERATED THEME TOKENS */";

// Order preserved for readable CSS output matching theme.css conventions.
const CSS_TOKEN_ORDER: readonly TokenName[] = [
    "paper",
    "canvas",
    "surface",
    "ink",
    "muted",
    "green",
    "mint",
    "line",
    "button-ink",
    "button-hover",
    "danger-bg",
    "danger-hover",
    "danger-ink",
    "error-bg",
    "error-border",
    "error-ink",
    "launch-bg",
    "launch-ink",
    "launch-border",
    "surface-container-lowest",
    "surface-container-high",
    "surface-container-highest",
    "secondary-container",
    "tertiary",
    "tertiary-container",
];

interface IosColorsetSpec {
    assetName: string;
    swiftProperty: string;
    token: TokenName;
    doc: string;
}

// Apple HIG-aligned semantic brand colorsets: preserves native iOS chrome while unifying colors.
export const IOS_COLORSETS: readonly IosColorsetSpec[] = [
    {
        assetName: "AccentColor",
        swiftProperty: "accent",
        token: "green",
        doc: "Primary brand accent color (matches global AccentColor).",
    },
    {
        assetName: "BrandOnAccent",
        swiftProperty: "onAccent",
        token: "button-ink",
        doc: "Foreground color for text and symbols placed on AccentColor.",
    },
    {
        assetName: "LaunchBackground",
        swiftProperty: "launchBackground",
        token: "canvas",
        doc: "Launch screen background color matching the canvas surface.",
    },
    {
        assetName: "FieldlogCanvas",
        swiftProperty: "canvas",
        token: "canvas",
        doc: "Primary warm canvas background for custom screens and grouped views.",
    },
    {
        assetName: "FieldlogSurface",
        swiftProperty: "surface",
        token: "surface",
        doc: "Elevated card and grouped row background.",
    },
    {
        assetName: "FieldlogPaper",
        swiftProperty: "paper",
        token: "paper",
        doc: "Warm tinted container for badges, chips, and callouts.",
    },
    {
        assetName: "FieldlogInk",
        swiftProperty: "ink",
        token: "ink",
        doc: "Primary brand ink for headings and body text on Fieldlog surfaces.",
    },
    {
        assetName: "FieldlogMuted",
        swiftProperty: "muted",
        token: "muted",
        doc: "Secondary text and subtle metadata labels.",
    },
    {
        assetName: "FieldlogLine",
        swiftProperty: "line",
        token: "line",
        doc: "Subtle hairline borders and separators.",
    },
    {
        assetName: "FieldlogDanger",
        swiftProperty: "danger",
        token: "danger-bg",
        doc: "Destructive emphasis color.",
    },
    {
        assetName: "FieldlogErrorBackground",
        swiftProperty: "errorBackground",
        token: "error-bg",
        doc: "Inline error banner background.",
    },
    {
        assetName: "FieldlogErrorBorder",
        swiftProperty: "errorBorder",
        token: "error-border",
        doc: "Inline error banner border.",
    },
    {
        assetName: "FieldlogErrorInk",
        swiftProperty: "errorInk",
        token: "error-ink",
        doc: "Inline error banner foreground text.",
    },
];

function assertHex(name: string, mode: "light" | "dark", value: unknown): string {
    if (typeof value !== "string" || !HEX_COLOR_RE.test(value)) {
        throw new Error(`Invalid hex color for "${name}.${mode}": expected #rrggbb, got ${JSON.stringify(value)}`);
    }
    return value.toLowerCase();
}

export function parseTokens(raw: unknown): ThemeTokens {
    if (typeof raw !== "object" || raw === null || !("color" in raw)) {
        throw new Error('theme/tokens.json must be an object with a top-level "color" map');
    }
    const record = raw as { $schema?: unknown; color?: unknown };
    if (typeof record.color !== "object" || record.color === null) {
        throw new Error('theme/tokens.json "color" must be an object');
    }

    const rawColor = record.color as Record<string, unknown>;
    const parsed = {} as Record<TokenName, ColorToken>;

    for (const name of REQUIRED_TOKEN_NAMES) {
        const entry = rawColor[name];
        if (typeof entry !== "object" || entry === null) {
            throw new Error(`Missing required color token "${name}"`);
        }
        const tokenObj = entry as Record<string, unknown>;
        if (tokenObj.$type !== "color") {
            throw new Error(`Token "${name}" must have "$type": "color"`);
        }
        if (typeof tokenObj.$description !== "string" || tokenObj.$description.trim().length === 0) {
            throw new Error(`Token "${name}" must have a non-empty "$description"`);
        }
        if (typeof tokenObj.$value !== "object" || tokenObj.$value === null) {
            throw new Error(`Token "${name}" must have "$value": { "light", "dark" }`);
        }
        const val = tokenObj.$value as Record<string, unknown>;
        const light = assertHex(name, "light", val.light);
        const dark = assertHex(name, "dark", val.dark);

        const extensions = tokenObj.$extensions as ColorToken["$extensions"];
        parsed[name] = {
            $type: "color",
            $description: tokenObj.$description,
            $value: { light, dark },
            ...(extensions ? { $extensions: extensions } : {}),
        };
    }

    return {
        ...(typeof record.$schema === "string" ? { $schema: record.$schema } : {}),
        color: parsed,
    };
}

export function loadTokensFile(repoRoot: string): ThemeTokens {
    const tokensPath = resolve(repoRoot, "theme/tokens.json");
    const raw: unknown = JSON.parse(readFileSync(tokensPath, "utf8"));
    return parseTokens(raw);
}

export function hexToSrgbComponents(hex: string): SrgbComponents {
    if (!HEX_COLOR_RE.test(hex)) {
        throw new Error(`Expected #rrggbb hex color, got ${hex}`);
    }
    const r = Number.parseInt(hex.slice(1, 3), 16) / 255;
    const g = Number.parseInt(hex.slice(3, 5), 16) / 255;
    const b = Number.parseInt(hex.slice(5, 7), 16) / 255;
    return {
        alpha: "1.000",
        blue: b.toFixed(3),
        green: g.toFixed(3),
        red: r.toFixed(3),
    };
}

function hexToKotlinColor(hex: string): string {
    return `Color(0xFF${hex.slice(1).toUpperCase()})`;
}

export function renderThemeCssBlock(tokens: ThemeTokens): string {
    const lightLines = CSS_TOKEN_ORDER.map((name) => `  --${name}: ${tokens.color[name].$value.light};`).join("\n");
    const darkLines = CSS_TOKEN_ORDER.map((name) => `  --${name}: ${tokens.color[name].$value.dark};`).join("\n");
    const mediaDarkLines = CSS_TOKEN_ORDER.map((name) => `    --${name}: ${tokens.color[name].$value.dark};`).join(
        "\n",
    );

    return `${CSS_TOKEN_START}
/* Generated from theme/tokens.json via \`bun run theme:sync\`. Do not edit by hand. */
:root {
  color-scheme: light dark;
${lightLines}
  --sans: system-ui, -apple-system, BlinkMacSystemFont, sans-serif;
  --serif: Georgia, 'Times New Roman', serif;
  --radius-sm: .5rem;
  --radius-md: .55rem;
  --radius-lg: .8rem;
  --radius-icon: .55rem;
  --control-min-height: 2.85rem;
}

:root[data-theme="light"] {
  color-scheme: light;
}

:root[data-theme="dark"] {
  color-scheme: dark;
${darkLines}
}

@media (prefers-color-scheme: dark) {
  :root:not([data-theme="light"]) {
${mediaDarkLines}
  }
}
${CSS_TOKEN_END}`;
}

export function renderThemeCss(existingCss: string, tokens: ThemeTokens): string {
    const startIdx = existingCss.indexOf(CSS_TOKEN_START);
    const endIdx = existingCss.indexOf(CSS_TOKEN_END);
    if (startIdx === -1 || endIdx === -1 || endIdx < startIdx) {
        throw new Error(
            `web/site/assets/theme.css is missing "${CSS_TOKEN_START}" / "${CSS_TOKEN_END}" marker comments`,
        );
    }
    const before = existingCss.slice(0, startIdx);
    const after = existingCss.slice(endIdx + CSS_TOKEN_END.length);
    return `${before}${renderThemeCssBlock(tokens)}${after}`;
}

export function renderAndroidColorsKt(tokens: ThemeTokens): string {
    const c = tokens.color;
    const light = (name: TokenName): string => hexToKotlinColor(c[name].$value.light);
    const dark = (name: TokenName): string => hexToKotlinColor(c[name].$value.dark);

    return `// Generated from theme/tokens.json via \`bun run theme:sync\`. Do not edit by hand.
package dev.fieldlog.app.ui.theme

import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.ui.graphics.Color

internal val FieldlogLightColorScheme = lightColorScheme(
    primary = ${light("green")},
    onPrimary = ${light("button-ink")},
    primaryContainer = ${light("paper")},
    onPrimaryContainer = ${light("ink")},
    secondary = ${light("muted")},
    onSecondary = ${light("button-ink")},
    secondaryContainer = ${light("secondary-container")},
    onSecondaryContainer = ${light("ink")},
    tertiary = ${light("tertiary")},
    onTertiary = ${light("button-ink")},
    tertiaryContainer = ${light("tertiary-container")},
    onTertiaryContainer = ${light("ink")},
    background = ${light("canvas")},
    onBackground = ${light("ink")},
    surface = ${light("canvas")},
    onSurface = ${light("ink")},
    surfaceVariant = ${light("paper")},
    onSurfaceVariant = ${light("muted")},
    surfaceContainerLowest = ${light("surface-container-lowest")},
    surfaceContainerLow = ${light("surface")},
    surfaceContainer = ${light("paper")},
    surfaceContainerHigh = ${light("surface-container-high")},
    surfaceContainerHighest = ${light("surface-container-highest")},
    outline = ${light("muted")},
    outlineVariant = ${light("line")},
    error = ${light("danger-bg")},
    onError = ${light("danger-ink")},
    errorContainer = ${light("error-bg")},
    onErrorContainer = ${light("error-ink")},
)

internal val FieldlogDarkColorScheme = darkColorScheme(
    primary = ${dark("green")},
    onPrimary = ${dark("button-ink")},
    primaryContainer = ${dark("paper")},
    onPrimaryContainer = ${dark("ink")},
    secondary = ${light("mint")},
    onSecondary = ${dark("button-ink")},
    secondaryContainer = ${dark("secondary-container")},
    onSecondaryContainer = ${dark("ink")},
    tertiary = ${dark("tertiary")},
    onTertiary = ${dark("button-ink")},
    tertiaryContainer = ${dark("tertiary-container")},
    onTertiaryContainer = ${dark("ink")},
    background = ${dark("canvas")},
    onBackground = ${dark("ink")},
    surface = ${dark("canvas")},
    onSurface = ${dark("ink")},
    surfaceVariant = ${dark("paper")},
    onSurfaceVariant = ${dark("muted")},
    surfaceContainerLowest = ${dark("surface-container-lowest")},
    surfaceContainerLow = ${dark("surface")},
    surfaceContainer = ${dark("paper")},
    surfaceContainerHigh = ${dark("surface-container-high")},
    surfaceContainerHighest = ${dark("surface-container-highest")},
    outline = ${dark("muted")},
    outlineVariant = ${dark("line")},
    error = ${dark("danger-bg")},
    onError = ${dark("danger-ink")},
    errorContainer = ${dark("error-bg")},
    onErrorContainer = ${dark("error-ink")},
)
`;
}

export function renderAndroidColorsXml(tokens: ThemeTokens, mode: "light" | "dark"): string {
    const canvas = tokens.color.canvas.$value[mode].toUpperCase();
    return `<?xml version="1.0" encoding="utf-8"?>
<!-- Generated from theme/tokens.json via \`bun run theme:sync\`. Do not edit by hand. -->
<resources>
    <color name="fieldlog_canvas">${canvas}</color>
</resources>
`;
}

export function renderIosColorset(lightHex: string, darkHex: string): string {
    const light = hexToSrgbComponents(lightHex);
    const dark = hexToSrgbComponents(darkHex);
    const payload = {
        colors: [
            {
                color: {
                    "color-space": "srgb",
                    components: light,
                },
                idiom: "universal",
            },
            {
                appearances: [
                    {
                        appearance: "luminosity",
                        value: "dark",
                    },
                ],
                color: {
                    "color-space": "srgb",
                    components: dark,
                },
                idiom: "universal",
            },
        ],
        info: {
            author: "xcode",
            version: 1,
        },
    };
    return `${JSON.stringify(payload, null, 2)}\n`;
}

export function renderIosThemeColorsSwift(): string {
    const props = IOS_COLORSETS.map(
        (spec) => `    /// ${spec.doc}
    static let ${spec.swiftProperty} = Color("${spec.assetName}")`,
    ).join("\n\n");

    return `// Generated from theme/tokens.json via \`bun run theme:sync\`. Do not edit by hand.
import SwiftUI

/// Unified Fieldlog semantic brand colors backed by \`Assets.xcassets\` light/dark colorsets.
///
/// Use these tokens to harmonize custom screens, cards, badges, and inline error banners with Fieldlog's palette
/// while preserving native Apple HIG navigation chrome, sheets, and controls.
enum FieldlogColors {
${props}
}
`;
}

export function computeGeneratedFiles(repoRoot: string, tokens: ThemeTokens): GeneratedFile[] {
    const themeCssPath = resolve(repoRoot, "web/site/assets/theme.css");
    const existingCss = readFileSync(themeCssPath, "utf8");

    const files: GeneratedFile[] = [
        {
            relativePath: "web/site/assets/theme.css",
            content: renderThemeCss(existingCss, tokens),
        },
        {
            relativePath: "android/app/src/main/java/dev/fieldlog/app/ui/theme/FieldlogColors.kt",
            content: renderAndroidColorsKt(tokens),
        },
        {
            relativePath: "android/app/src/main/res/values/colors.xml",
            content: renderAndroidColorsXml(tokens, "light"),
        },
        {
            relativePath: "android/app/src/main/res/values-night/colors.xml",
            content: renderAndroidColorsXml(tokens, "dark"),
        },
        {
            relativePath: "ios/Fieldlog/FieldlogThemeColors.swift",
            content: renderIosThemeColorsSwift(),
        },
    ];

    for (const spec of IOS_COLORSETS) {
        const value = tokens.color[spec.token].$value;
        files.push({
            relativePath: `ios/Fieldlog/Assets.xcassets/${spec.assetName}.colorset/Contents.json`,
            content: renderIosColorset(value.light, value.dark),
        });
    }

    return files;
}
