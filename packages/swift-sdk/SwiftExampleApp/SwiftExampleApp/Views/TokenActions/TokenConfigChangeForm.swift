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
    /// The one alert of the form. A single `.alert` presents it: SwiftUI
    /// presents only one of several `.alert` modifiers attached to the same
    /// view, so one per outcome left some outcomes without a message.
    @State private var outcomeAlert: OutcomeAlert?
    /// Set when an update was broadcast and its outcome is unknown: it may
    /// have taken effect, so the form does not offer to send another one.
    @State private var submissionMayHaveLanded: Bool = false
    /// Generation counter so a late `MainActor.run` from a previous
    /// `submit()` Task can't write back to a re-entered view instance.
    @State private var submitGeneration: Int = 0

    private struct OutcomeAlert: Identifiable {
        enum Kind {
            /// The update was not made.
            case failed
            /// The update was broadcast and its outcome is unknown.
            case notConfirmed
            /// The update was confirmed, but its contract could not be stored.
            case confirmedNotStored
        }

        let id = UUID()
        let kind: Kind
        let message: String

        var title: String {
            switch kind {
            case .failed: return "Update failed"
            case .notConfirmed: return "Update not confirmed"
            case .confirmedNotStored: return "Configuration updated"
            }
        }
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
        .alert(item: $outcomeAlert) { alert in
            Alert(
                title: Text(alert.title),
                message: Text(alert.message),
                dismissButton: .default(Text("OK")) {
                    // The change is in place, so there is nothing left to do here.
                    if case .confirmedNotStored = alert.kind { dismiss() }
                }
            )
        }
    }

    private var managedWallet: ManagedPlatformWallet? {
        guard let walletId = identity.wallet?.walletId else { return nil }
        return walletManager.wallet(for: walletId)
    }

    private func submit() {
        guard let wallet = managedWallet else {
            outcomeAlert = .init(kind: .failed, message: "The wallet that owns this identity isn't loaded.")
            return
        }
        guard let position = UInt16(exactly: token.position) else {
            outcomeAlert = .init(kind: .failed, message: "Invalid token position.")
            return
        }
        guard let change else { return }

        isSubmitting = true
        submitGeneration &+= 1
        let gen = submitGeneration
        let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)
        let identityId = identity.identityId
        let network = identity.network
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
                        network: network,
                        modelContext: modelContext
                    ) {
                        self.outcomeAlert = .init(
                            kind: .confirmedNotStored,
                            message: "The update was confirmed, but the updated contract could not be "
                                + "saved on this device (\(reason)). It keeps showing the old "
                                + "\(itemName) until the contract is refreshed."
                        )
                    } else {
                        self.dismiss()
                    }
                }
            } catch let error where PaymentFailure.holdsSubmission(after: error) {
                let detail = PlatformRefusalText.detail(for: error)
                await MainActor.run {
                    guard self.submitGeneration == gen else { return }
                    self.isSubmitting = false
                    // The update may have been broadcast and taken effect,
                    // so sending another one could pay for it twice.
                    self.submissionMayHaveLanded = true
                    self.outcomeAlert = .init(
                        kind: .notConfirmed,
                        message: "The update may have been sent, but its outcome could not be confirmed. "
                            + "The details below are not proven, so the update may "
                            + "or may not have taken effect. Refresh the contract and check the "
                            + "token's \(itemName) before sending another update."
                            + "\n\nDetails: \(detail)"
                    )
                }
            } catch {
                await MainActor.run {
                    guard self.submitGeneration == gen else { return }
                    self.outcomeAlert = .init(kind: .failed, message: PlatformRefusalText.describe(error))
                    self.isSubmitting = false
                }
            }
        }
    }
}
