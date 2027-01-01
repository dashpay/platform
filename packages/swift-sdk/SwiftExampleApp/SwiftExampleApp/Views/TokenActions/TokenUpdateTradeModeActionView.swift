import SwiftUI
import SwiftData
import SwiftDashSDK

/// Form for changing a token's marketplace trade mode, the configuration
/// that says whether the token may be traded through Platform. It changes the
/// configuration only: placing and filling orders are separate transitions.
///
/// The submission is one `TokenConfigChange.marketplaceTradeMode`, which Rust
/// turns into `TokenConfigurationChangeItem::MarketplaceTradeMode`. Platform
/// decides whether the token may become tradeable (it must be transferable,
/// and the network at protocol version 17 or later; setting `NotTradeable`
/// has neither condition); this form does not check either and shows
/// Platform's refusal as it arrives.
///
/// Single-signer only: the update is sent without group information, and
/// Platform decides whether the signing identity alone may make the change.
/// When the rule needs more signatures than this one, the update is refused:
/// proposing and co-signing a configuration update as a group is not wired
/// in this app yet.
struct TokenUpdateTradeModeActionView: View {
    let token: PersistentToken
    let identity: PersistentIdentity

    @EnvironmentObject var walletManager: PlatformWalletManager
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) private var dismiss

    @State private var newTradeMode: TokenTradeMode
    @State private var publicNote: String = ""
    @State private var isSubmitting: Bool = false
    @State private var formAlert: FormAlert?
    /// Set when an update may have been broadcast and its outcome is unknown: it may
    /// have taken effect, so the form does not offer to send another one.
    @State private var submissionMayHaveLanded: Bool = false
    /// Generation counter so a late `MainActor.run` from a previous
    /// `submit()` Task can't write back to a re-entered view instance.
    @State private var submitGeneration: Int = 0

    init(token: PersistentToken, identity: PersistentIdentity) {
        self.token = token
        self.identity = identity
        // Start on the mode the token does not have.
        _newTradeMode = State(
            initialValue: token.tradeMode == .tradeable ? .notTradeable : .tradeable
        )
    }

    var body: some View {
        Form {
            Section("Token") {
                LabeledContent("Token", value: token.displayName)
                LabeledContent("Current trade mode", value: token.tradeMode.displayName)
                    .accessibilityIdentifier("tokenTradeMode.current")
            }

            Section {
                Text("The trade mode is the token's configuration for trading through Platform; changing it places no order. Platform refuses making a token tradeable if the token is not transferable or the network does not support token trading yet.")
                    .font(.subheadline)
            }

            Section {
                Text("This form sends a single-signer update, and Platform decides whether this identity alone may make the change. If the change needs more signatures, Platform refuses it: group proposals for configuration changes are not supported in this app yet.")
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("tokenTradeMode.singleSignerNote")
            }

            Section("New trade mode") {
                Picker("Trade mode", selection: $newTradeMode) {
                    ForEach(TokenTradeMode.allCases, id: \.self) { mode in
                        Text(mode.displayName).tag(mode)
                    }
                }
                .pickerStyle(.segmented)
                .accessibilityIdentifier("tokenTradeMode.picker")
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
                            Text("Update Trade Mode")
                        }
                    }
                    .frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .disabled(managedWallet == nil || isSubmitting || submissionMayHaveLanded)
                .accessibilityIdentifier("tokenTradeMode.submitButton")
            }
        }
        .navigationTitle("Update Trade Mode")
        .navigationBarTitleDisplayMode(.inline)
        .formAlert($formAlert) { dismiss() }
    }

    // MARK: - Derived state

    private var managedWallet: ManagedPlatformWallet? {
        guard let walletId = identity.wallet?.walletId else { return nil }
        return walletManager.wallet(for: walletId)
    }

    // MARK: - Submit

    private func submit() {
        guard let wallet = managedWallet else {
            formAlert = FormAlert(title: "Update failed", message: "The wallet that owns this identity isn't loaded.")
            return
        }
        guard let position = UInt16(exactly: token.position) else {
            formAlert = FormAlert(title: "Update failed", message: "Invalid token position.")
            return
        }

        isSubmitting = true
        submitGeneration &+= 1
        let gen = submitGeneration
        let signer = KeychainSigner(modelContainer: modelContext.container, network: identity.network)
        let identityId = identity.identityId
        let network = identity.network
        let contractId = token.contractId
        let change = TokenConfigChange.marketplaceTradeMode(newTradeMode)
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
                    // Rust says whether the update took effect and hands back
                    // the contract it produced; storing that shows the new
                    // mode.
                    if let reason = ContractDownloader.storeConfigUpdateOutcome(
                        outcome,
                        contractId: contractId,
                        network: network,
                        token: token,
                        appContext: modelContext
                    ) {
                        self.formAlert = FormAlert(
                            title: "Trade mode updated",
                            message: "The update was confirmed, but the updated contract could not be "
                                + "saved on this device (\(reason)). It keeps showing the old trade "
                                + "mode until the contract is refreshed.",
                            closesForm: true
                        )
                    } else {
                        self.dismiss()
                    }
                }
            } catch let error where PaymentFailure.holdsSubmission(after: error) {
                let message = PlatformRefusalText.maybeSentMessage(
                    "The update may have been sent, and its result is not confirmed. "
                        + "It may have taken effect. Refresh the contract and check the token's "
                        + "trade mode before sending another update.",
                    for: error
                )
                await MainActor.run {
                    guard self.submitGeneration == gen else { return }
                    self.isSubmitting = false
                    // The update may have been broadcast and taken effect,
                    // so sending another one could pay for it twice.
                    self.submissionMayHaveLanded = true
                    self.formAlert = FormAlert(
                        title: "Update not confirmed",
                        message: message
                    )
                }
            } catch {
                await MainActor.run {
                    guard self.submitGeneration == gen else { return }
                    self.formAlert = FormAlert(title: "Update failed", message: PlatformRefusalText.describe(error))
                    self.isSubmitting = false
                }
            }
        }
    }
}
