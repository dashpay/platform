import SwiftUI
import SwiftDashSDK

/// One token history entry: the kind and amount, then every field the
/// wallet returned for it.
struct TokenHistoryRow: View {
    let entry: TokenHistoryEntry
    let decimals: Int

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(TokenHistoryUI.headline(entry, decimals: decimals))
                .font(.subheadline)
                .fontWeight(.semibold)
            ForEach(TokenHistoryUI.fields(for: entry, decimals: decimals), id: \.label) { field in
                HStack(alignment: .firstTextBaseline) {
                    Text(field.label)
                        .font(.caption)
                        .foregroundColor(.secondary)
                    Spacer()
                    Text(field.value)
                        .font(field.monospaced ? .system(.caption, design: .monospaced) : .caption)
                        .multilineTextAlignment(.trailing)
                        .lineLimit(field.monospaced ? 1 : nil)
                        .truncationMode(.middle)
                        .textSelection(.enabled)
                }
            }
        }
        .padding(.vertical, 2)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier(TokenHistoryUI.rowIdentifier(entry))
    }
}
