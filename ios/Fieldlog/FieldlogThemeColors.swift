// Generated from theme/tokens.json via `bun run theme:sync`. Do not edit by hand.
import SwiftUI

/// Unified Fieldlog semantic brand colors backed by `Assets.xcassets` light/dark colorsets.
///
/// Use these tokens to harmonize custom screens, cards, badges, and inline error banners with Fieldlog's palette
/// while preserving native Apple HIG navigation chrome, sheets, and controls.
enum FieldlogColors {
    /// Primary brand accent color (matches global AccentColor).
    static let accent = Color("AccentColor")

    /// Foreground color for text and symbols placed on AccentColor.
    static let onAccent = Color("BrandOnAccent")

    /// Launch screen background color matching the canvas surface.
    static let launchBackground = Color("LaunchBackground")

    /// Primary warm canvas background for custom screens and grouped views.
    static let canvas = Color("FieldlogCanvas")

    /// Elevated card and grouped row background.
    static let surface = Color("FieldlogSurface")

    /// Warm tinted container for badges, chips, and callouts.
    static let paper = Color("FieldlogPaper")

    /// Primary brand ink for headings and body text on Fieldlog surfaces.
    static let ink = Color("FieldlogInk")

    /// Secondary text and subtle metadata labels.
    static let muted = Color("FieldlogMuted")

    /// Subtle hairline borders and separators.
    static let line = Color("FieldlogLine")

    /// Destructive emphasis color.
    static let danger = Color("FieldlogDanger")

    /// Inline error banner background.
    static let errorBackground = Color("FieldlogErrorBackground")

    /// Inline error banner border.
    static let errorBorder = Color("FieldlogErrorBorder")

    /// Inline error banner foreground text.
    static let errorInk = Color("FieldlogErrorInk")
}
