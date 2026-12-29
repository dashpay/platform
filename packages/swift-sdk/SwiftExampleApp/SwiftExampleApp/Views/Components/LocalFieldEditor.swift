import SwiftUI

/// Edits one line of text kept on this device, such as an alias. `onSave`
/// receives it trimmed, or `nil` when it was emptied, which clears the stored
/// value.
struct LocalFieldEditor: View {
    let title: String
    let prompt: String
    let footer: String
    let initialValue: String
    let identifierPrefix: String
    let onSave: (String?) -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var value: String = ""

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField(prompt, text: $value)
                        .accessibilityIdentifier("\(identifierPrefix).field")
                } footer: {
                    Text(footer)
                }
            }
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Cancel") { dismiss() }
                        .accessibilityIdentifier("\(identifierPrefix).cancel")
                }
                ToolbarItem(placement: .navigationBarTrailing) {
                    Button("Save") {
                        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
                        onSave(trimmed.isEmpty ? nil : trimmed)
                        dismiss()
                    }
                    .accessibilityIdentifier("\(identifierPrefix).save")
                }
            }
            .onAppear { value = initialValue }
        }
    }
}
