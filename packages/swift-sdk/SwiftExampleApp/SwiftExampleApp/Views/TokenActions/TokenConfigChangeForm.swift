import SwiftUI
import SwiftData
import SwiftDashSDK

/// The shared body of a form that changes one item of a token's
/// configuration: the token and the item's current value, the caller's
/// controls for the new value, an optional public note, and the submission.
///
/// The submission is one `TokenConfigChange` through
/// `ManagedPlatformWallet.tokenUpdateConfig`. Rust says whether the update
/// took effect and hands back the contract it produced, which is stored
/// through `ContractDownloader.storeConfigUpdateOutcome`. Platform decides
/// whether the change is accepted (the signing identity may make it, and the
/// identity or group it names exists); the form checks none of that and shows
/// Platform's refusal as it arrives.
///
/// Single-signer only: the update is sent without group information. When
/// the rule needs more signatures than this one, Platform refuses the update:
/// proposing and co-signing a configuration update as a group is not wired
/// for these changes yet.
///
/// Accessibility identifiers are `<idPrefix>.current`,
/// `<idPrefix>.singleSignerNote` and `<idPrefix>.submitButton`.
struct TokenConfigChangeForm<NewValue: View>: View {
    let token: PersistentToken
    let identity: PersistentIdentity
    /// Navigation title and submit button label, e.g. "Update Main Control Group".
    let title: String
    /// What the item is called in a sentence, e.g. "main control group".
    let itemName: String
    /// Prefix of the accessibility identifiers.
    let idPrefix: String
    let currentValueLabel: String
    let currentValue: String
    let explanation: String
    let newValueSectionTitle: String
    /// The change to submit, or nil while the controls do not hold one.
    let change: TokenConfigChange?
    @ViewBuilder let newValue: () -> NewValue

    @EnvironmentObject var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) private var dismiss

    @State private var publicNote: String = ""
    @State private var isSubmitting: Bool = false
    @State private var submitError: AlertMessage?
    /// Shown after a confirmed update whose contract could not be stored.
    @State private var refreshNotice: AlertMessage?
    /// Set when an update may have been broadcast and its outcome is unknown: it may
    /// have taken effect, so the form does not offer to send another one.
    @State private var outcomeUnknown: AlertMessage?
    @State private var submissionMayHaveLanded: Bool = false
    /// Generation counter so a late `MainActor.run` from a previous
    /// `submit()` Task can't write back to a re-entered view instance.
    @State private var submitGeneration: Int = 0

    private struct AlertMessage: Identifiable {
        let id = UUID()
        let message: String
    }

    var body: some View {
        Form {
            Section("Token") {
                LabeledContent("Token", value: token.displayName)
                LabeledContent(currentValueLabel, value: currentValue)
                    .accessibilityIdentifier("\(idPrefix).current")
            }

            Section {
                Text(explanation)
                    .font(.subheadline)
            }

            Section {
                Text("This form sends a single-signer update, and Platform decides whether this identity alone may make the change. If the change needs more signatures, Platform refuses it: group proposals for this configuration change are not supported in this app yet.")
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("\(idPrefix).singleSignerNote")
            }

            Section(newValueSectionTitle) {
                newValue()
            }

            Section("Public note (optional)") {
                TextField("Note", text: $publicNote, axis: .vertical)
                    .lineLimit(1...3)
            }

            Section {
                Button {
                    submit()
                } label: {
                    HStack {
                        if isSubmitting {
                            ProgressView().controlSize(.small)
                            Text("Submitting…")
                        } else {
                            Text(title)
                        }
                    }
                    .frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .disabled(
                    managedWallet == nil || change == nil || isSubmitting || submissionMayHaveLanded
                )
                .accessibilityIdentifier("\(idPrefix).submitButton")
            }
        }
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
        .alert(item: $submitError) { msg in
            Alert(
                title: Text("Update failed"),
                message: Text(msg.message),
                dismissButton: .default(Text("OK"))
            )
        }
        .alert(item: $outcomeUnknown) { msg in
            Alert(
                title: Text("Update not confirmed"),
                message: Text(msg.message),
                dismissButton: .default(Text("OK"))
            )
        }
        .alert(item: $refreshNotice) { msg in
            Alert(
                title: Text("Configuration updated"),
                message: Text(msg.message),
                dismissButton: .default(Text("OK")) { dismiss() }
            )
        }
    }

    private var managedWallet: ManagedPlatformWallet? {
        guard let walletId = identity.wallet?.walletId else { return nil }
        return walletManager.wallet(for: walletId)
    }

    private func submit() {
        guard let wallet = managedWallet else {
            submitError = .init(message: "The wallet that owns this identity isn't loaded.")
            return
        }
        guard let position = UInt16(exactly: token.position) else {
            submitError = .init(message: "Invalid token position.")
            return
        }
        guard let change else { return }

        isSubmitting = true
        submitGeneration &+= 1
        let gen = submitGeneration
        let signer = KeychainSigner(modelContainer: modelContext.container)
        let identityId = identity.identityId
        let contractId = token.contractId
        let itemName = itemName
        let note = publicNote.trimmingCharacters(in: .whitespacesAndNewlines)
        let publicNoteOrNil: String? = note.isEmpty ? nil : note

        Task {
            do {
                let outcome = try await wallet.tokenUpdateConfig(
                    identityId: identityId,
                    contractId: contractId,
                    tokenPosition: position,
                    change: change,
                    publicNote: publicNoteOrNil,
                    signer: signer
                )
                await MainActor.run {
                    guard self.submitGeneration == gen else { return }
                    self.isSubmitting = false
                    if let reason = ContractDownloader.storeConfigUpdateOutcome(
                        outcome,
                        contractId: contractId,
                        modelContext: modelContext
                    ) {
                        self.refreshNotice = .init(
                            message: "The update was confirmed, but the updated contract could not be "
                                + "saved on this device (\(reason)). It keeps showing the old "
                                + "\(itemName) until the contract is refreshed."
                        )
                    } else {
                        self.dismiss()
                    }
                }
            } catch let error where PaymentFailure.holdsSubmission(after: error) {
                let detail = error.localizedDescription
                await MainActor.run {
                    guard self.submitGeneration == gen else { return }
                    self.isSubmitting = false
                    // The update may have been broadcast and taken effect,
                    // so sending another one could pay for it twice.
                    self.submissionMayHaveLanded = true
                    self.outcomeUnknown = .init(
                        message: "The update may have been sent, and its result is not confirmed (\(detail)). "
                            + "It may have taken effect. Refresh the contract and check the token's "
                            + "\(itemName) before sending another update."
                    )
                }
            } catch {
                await MainActor.run {
                    guard self.submitGeneration == gen else { return }
                    self.submitError = .init(message: error.localizedDescription)
                    self.isSubmitting = false
                }
            }
        }
    }
}
