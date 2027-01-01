import SwiftUI

struct SeedBackupView: View {
    let mnemonic: String
    /// The wallet gets a BIP-39 passphrase, which these words do not hold.
    var hasPassphrase = false
    let onConfirm: () -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var wroteItDown: Bool = false
    @State private var isSubmitting: Bool = false

    private var words: [String] {
        mnemonic.split(separator: " ").map(String.init)
    }

    var instruction: String { RecoveryPhraseLength.backupText(wordCount: words.count) }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            // A longer phrase does not fit the screen. The switch comes after the
            // words, so it is reached only past the last one.
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    Text("Recovery Phrase")
                        .font(.title2.bold())

                    Text(instruction)
                        .font(.subheadline)
                        .foregroundColor(.secondary)

                    if hasPassphrase {
                        Label(
                            "Write down your passphrase too. These words without it restore a different wallet.",
                            systemImage: "exclamationmark.triangle.fill"
                        )
                        .font(.subheadline)
                        .foregroundColor(.orange)
                        .accessibilityIdentifier("seedBackup.passphraseNote")
                    }

                    // Display words in a grid with indices
                    let columns = [GridItem(.flexible()), GridItem(.flexible())]
                    LazyVGrid(columns: columns, spacing: 8) {
                        ForEach(Array(words.enumerated()), id: \.offset) { idx, word in
                            HStack(spacing: 8) {
                                Text(String(format: "%2d.", idx + 1))
                                    .font(.body.monospacedDigit())
                                    .foregroundColor(.secondary)
                                    .frame(width: 28, alignment: .trailing)
                                Text(word)
                                    .font(.body)
                                Spacer()
                            }
                            .padding(8)
                            .background(Color(.secondarySystemBackground))
                            .cornerRadius(8)
                        }
                    }
                    .padding(.top, 8)

                    Toggle(isOn: $wroteItDown) {
                        Text("I wrote it down")
                            .font(.body)
                    }
                    .accessibilityIdentifier("seedBackup.wroteItDownToggle")
                    .padding(.top, 8)
                    // The switch is drawn a little past its frame.
                    .padding(.trailing, 4)
                }
            }

            HStack {
                Button("Back") {
                    dismiss()
                }
                .padding(.vertical, 10)
                .frame(maxWidth: .infinity)
                .background(Color(.secondarySystemBackground))
                .cornerRadius(10)

                Button("Create Wallet") {
                    guard !isSubmitting else { return }
                    isSubmitting = true
                    onConfirm()
                }
                .padding(.vertical, 10)
                .frame(maxWidth: .infinity)
                .background((wroteItDown && !isSubmitting) ? Color.blue : Color.gray)
                .foregroundColor(.white)
                .cornerRadius(10)
                .disabled(!wroteItDown || isSubmitting)
                .accessibilityIdentifier("seedBackup.createWalletButton")
            }
        }
        .padding()
        .navigationTitle("Backup Seed")
        .navigationBarTitleDisplayMode(.inline)
    }
}

struct SeedBackupView_Previews: PreviewProvider {
    static var previews: some View {
        NavigationStack {
            SeedBackupView(
                mnemonic: "abandon ability able about above absent absorb abstract absurd abuse access accident",
                onConfirm: {}
            )
        }
    }
}
