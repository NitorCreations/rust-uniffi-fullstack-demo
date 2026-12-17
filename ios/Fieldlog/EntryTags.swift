import SwiftUI

/// A note's tags as wrapping chips, each with a remove button when `remove` is set.
struct EntryTagList: View {
    let tags: [String]
    var remove: ((String) -> Void)?

    var body: some View {
        EntryTagFlowLayout(spacing: 6) {
            ForEach(self.tags, id: \.self) { tag in
                EntryTagChip(tag: tag, remove: self.remove.map { remove in { remove(tag) } })
            }
        }
    }
}

/// One tag in a capsule, with an optional remove button.
struct EntryTagChip: View {
    @Environment(\.isOnAccentSelection) private var isOnAccentSelection
    let tag: String
    var remove: (() -> Void)?

    var body: some View {
        HStack(spacing: 4) {
            Image(systemName: "tag")
                .imageScale(.small)
                .accessibilityHidden(true)
            Text(verbatim: self.tag)
                .lineLimit(1)
            if let remove {
                Button(action: remove) {
                    Image(systemName: "xmark.circle.fill")
                        .imageScale(.medium)
                }
                .buttonStyle(.borderless)
                .accessibilityLabel(Text("Remove tag \(self.tag)"))
            }
        }
        .font(.callout)
        .foregroundStyle(
            self
                .isOnAccentSelection ? AnyShapeStyle(FieldlogColors.onAccent) :
                AnyShapeStyle(.primary)
        )
        .padding(.horizontal, 10)
        .padding(.vertical, 4)
        .background(
            self.isOnAccentSelection
                ? AnyShapeStyle(FieldlogColors.onAccent.opacity(0.15))
                : AnyShapeStyle(.fill.tertiary),
            in: .capsule
        )
        .accessibilityElement(children: self.remove == nil ? .combine : .contain)
    }
}

/// A note's tags on one compact line for a list row, such as "#birds #lake".
struct EntryRowTags: View {
    let tags: [String]

    var body: some View {
        Label {
            Text(verbatim: self.tags.map { "#\($0)" }.joined(separator: " "))
                .lineLimit(1)
                .truncationMode(.tail)
        } icon: {
            Image(systemName: "tag")
        }
        .labelStyle(.titleAndIcon)
        .font(.caption)
        .rowForeground(secondary: true)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text("Tags: \(self.tags.formatted(.list(type: .and)))"))
    }
}

/// Places its subviews in rows from the leading edge, wrapping to a new row when one is full.
struct EntryTagFlowLayout: Layout {
    var spacing: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache _: inout ()) -> CGSize {
        let rows = self.rows(width: proposal.width ?? .infinity, subviews: subviews)
        let width = rows.map(\.width).max() ?? 0
        let height = rows.map(\.height).reduce(0, +)
            + self.spacing * CGFloat(max(0, rows.count - 1))
        return CGSize(width: width, height: height)
    }

    func placeSubviews(
        in bounds: CGRect,
        proposal _: ProposedViewSize,
        subviews: Subviews,
        cache _: inout ()
    ) {
        var y = bounds.minY
        for row in self.rows(width: bounds.width, subviews: subviews) {
            var x = bounds.minX
            for index in row.indices {
                let subview = subviews[index]
                let size = subview.sizeThatFits(ProposedViewSize(width: bounds.width, height: nil))
                subview.place(
                    at: CGPoint(x: x, y: y + (row.height - size.height) / 2),
                    proposal: ProposedViewSize(
                        width: min(size.width, bounds.width),
                        height: size.height
                    )
                )
                x += size.width + self.spacing
            }
            y += row.height + self.spacing
        }
    }

    /// The subviews of one row, with the row's size.
    private struct Row {
        var indices: [Int] = []
        var width: CGFloat = 0
        var height: CGFloat = 0
    }

    private func rows(width: CGFloat, subviews: Subviews) -> [Row] {
        var rows: [Row] = []
        var current = Row()
        for index in subviews.indices {
            let size = subviews[index].sizeThatFits(ProposedViewSize(width: width, height: nil))
            let needed = current.indices.isEmpty ? size.width : current.width + self.spacing + size
                .width
            if needed > width, !current.indices.isEmpty {
                rows.append(current)
                current = Row()
            }
            current.width = current.indices.isEmpty ? min(size.width, width) : current.width + self
                .spacing + size.width
            current.height = max(current.height, size.height)
            current.indices.append(index)
        }
        if !current.indices.isEmpty {
            rows.append(current)
        }
        return rows
    }
}
