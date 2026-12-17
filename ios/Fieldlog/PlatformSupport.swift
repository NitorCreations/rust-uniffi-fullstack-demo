import SwiftUI

/// The decoded image type for photo previews and the photo cache on each platform.
#if os(iOS)
    import UIKit

    typealias PlatformImage = UIImage

    extension Image {
        init(platformImage: PlatformImage) {
            self.init(uiImage: platformImage)
        }
    }
#else
    import AppKit

    typealias PlatformImage = NSImage

    extension NSImage {
        /// Wraps a decoded bitmap at its pixel size, matching `UIImage(cgImage:)`.
        convenience init(cgImage: CGImage) {
            self.init(cgImage: cgImage, size: .zero)
        }
    }

    extension Image {
        init(platformImage: PlatformImage) {
            self.init(nsImage: platformImage)
        }
    }
#endif

/// Platform system services the shared views call.
enum PlatformServices {
    /// Where the user can turn location and camera access back on.
    static var privacySettingsURL: URL? {
        #if os(iOS)
            URL(string: UIApplication.openSettingsURLString)
        #else
            URL(
                string: "x-apple.systempreferences:com.apple.preference.security?Privacy_LocationServices"
            )
        #endif
    }

    /// The label of the link to `privacySettingsURL`.
    static var privacySettingsTitle: LocalizedStringKey {
        #if os(iOS)
            "Open iOS Settings"
        #else
            "Open System Settings"
        #endif
    }

    static func copyToPasteboard(_ text: String) {
        #if os(iOS)
            UIPasteboard.general.string = text
        #else
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(text, forType: .string)
        #endif
    }
}

extension View {
    /// Configures a text field for typing a web address.
    func webAddressEntry() -> some View {
        #if os(iOS)
            self.textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .keyboardType(.URL)
        #else
            self.autocorrectionDisabled()
        #endif
    }
}

extension EnvironmentValues {
    /// Whether there is room to show a selection beside its list instead of pushing it.
    /// Regular width on iPhone and iPad, and always on Mac.
    var usesSplitLayout: Bool {
        #if os(iOS)
            self.horizontalSizeClass == .regular
        #else
            true
        #endif
    }
}

extension View {
    /// Marks a selection-driven list row as actionable for VoiceOver and UI tests on iPhone and iPad.
    /// Mac list rows are natively selectable, and a button trait there hides that behavior.
    func selectableRowTraits() -> some View {
        #if os(iOS)
            self.accessibilityAddTraits(.isButton)
        #else
            self
        #endif
    }
}

extension View {
    /// Colors a list row's text as primary or secondary,
    /// using the on-accent color while a Mac accent selection fill is behind it.
    /// The system's white selected text is unreadable on the light dark-appearance accent.
    func rowForeground(secondary: Bool = false) -> some View {
        self.modifier(RowForeground(secondary: secondary))
    }

    /// Shows the pending save status under the Mac notes list.
    /// The iPad sidebar shows the same status in its bottom bar.
    func syncStatusFooter() -> some View {
        #if os(macOS)
            self.safeAreaInset(edge: .bottom, spacing: 0) {
                SyncStatusLabel()
                    .padding(.horizontal, 16)
                    .padding(.vertical, 8)
                    .background(.bar)
            }
        #else
            self
        #endif
    }
}

extension View {
    /// Adds the notebook's primary action, a compose button for a new entry.
    /// `action` is `nil` while the notebook cannot take a new entry,
    /// and `identifier` is the accessibility identifier UI tests find the button by.
    /// Pass the caller's `usesSplitLayout` as `splitLayout`,
    /// because the columns of a split view report a compact width themselves.
    func newEntryButton(
        action: CommandAction?,
        identifier: String,
        splitLayout: Bool
    ) -> some View {
        self.modifier(
            NewEntryButton(action: action, identifier: identifier, splitLayout: splitLayout)
        )
    }
}

/// Places the compose button within thumb reach on iPhone and iPad and in the Mac toolbar.
/// A stack layout puts it at the trailing end of the bottom toolbar.
/// A split layout puts it at the bottom trailing corner of the column,
/// because iPadOS draws a bottom toolbar item in a split view column as a faint icon.
/// The Mac puts it titled at the trailing end of the window toolbar, without a fill,
/// because Mac toolbars avoid filled buttons.
private struct NewEntryButton: ViewModifier {
    let action: CommandAction?
    let identifier: String
    let splitLayout: Bool

    func body(content: Content) -> some View {
        #if os(macOS)
            content.toolbar {
                if #available(macOS 26, *) {
                    ToolbarSpacer(.flexible)
                }
                ToolbarItem(placement: .trailingActions) {
                    self.button
                }
            }
        #else
            if self.splitLayout {
                content.safeAreaInset(edge: .bottom, alignment: .trailing, spacing: 0) {
                    self.button
                        .buttonStyle(.borderedProminent)
                        .buttonBorderShape(.capsule)
                        .controlSize(.large)
                        .padding(16)
                }
            } else {
                content.toolbar {
                    if #available(iOS 26, *) {
                        ToolbarSpacer(.flexible, placement: .bottomBar)
                        ToolbarItem(placement: .bottomBar) {
                            self.button
                                .buttonStyle(.glassProminent)
                        }
                    } else {
                        ToolbarItemGroup(placement: .bottomBar) {
                            Spacer()
                            self.button
                                .buttonStyle(.borderedProminent)
                                .buttonBorderShape(.capsule)
                        }
                    }
                }
            }
        #endif
    }

    private var button: some View {
        Button {
            self.action?.perform()
        } label: {
            Label("New Note", systemImage: "square.and.pencil")
                .labelStyle(.titleAndIcon)
        }
        .disabled(self.action == nil)
        .accessibilityIdentifier(self.identifier)
    }
}

extension ToolbarItemPlacement {
    /// Actions at the trailing edge of the toolbar on every platform.
    /// `primaryAction` is leading on the Mac, so the Mac uses the automatic trailing placement.
    static var trailingActions: Self {
        #if os(macOS)
            .automatic
        #else
            .primaryAction
        #endif
    }
}

extension EnvironmentValues {
    /// Whether the view is on a Mac list row's accent selection fill.
    var isOnAccentSelection: Bool {
        #if os(macOS)
            self.backgroundProminence == .increased
        #else
            false
        #endif
    }
}

private struct RowForeground: ViewModifier {
    @Environment(\.isOnAccentSelection) private var isOnAccentSelection
    let secondary: Bool

    func body(content: Content) -> some View {
        if self.isOnAccentSelection {
            content.foregroundStyle(FieldlogColors.onAccent.opacity(self.secondary ? 0.75 : 1))
        } else if self.secondary {
            content.foregroundStyle(.secondary)
        } else {
            content.foregroundStyle(.primary)
        }
    }
}
