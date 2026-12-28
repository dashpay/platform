import SwiftData
import SwiftUI
import SwiftDashSDK

/// Chooses the identity an unfinished top-up lock that records none pays,
/// then resumes it. The assignment is permanent, and Platform may already
/// have used such a lock, so the user confirms both first.
struct AssignTopUpRecipientView: View {
    let row: UnfinishedAssetLocksModel.Row
    let wallet: ManagedPlatformWallet
    let network: Network
    /// Lists the assignment as running, so that nothing resumes the lock and
    /// the SDK is not rebuilt meanwhile.
    let topUps: IdentityTopUpCoordinator
    /// Called once the identity is assigned, before the sheet closes.
    let onAssigned: () -> Void
    /// Called when the sheet closes after the assignment failed. The error
    /// does not say that the lock is still unassigned, so the list is read
    /// again before another identity is offered.
    let onFailed: () -> Void

    struct Failure {
        let message: String
        /// Refused before anything was assigned, so the sheet stays open for
        /// another choice.
        let isRefusal: Bool

        /// Rust stores the assignment before it can still fail, so only a
        /// refusal says that there is none.
        var title: String { isRefusal ? "Not assigned" : "Assignment not confirmed" }
    }

    private struct Refusal: Error {
        let message: String
    }

    @EnvironmentObject private var appState: AppState
    @Environment(\.modelContext) private var modelContext
    @Environment(\.dismiss) private var dismiss
    @State private var recipient: RecipientSelection?
    @State private var acknowledged = false
    @State private var isAssigning = false
    @State private var failure: Failure?

    private var lock: UnfinishedAssetLock { row.lock }

    var body: some View {
        NavigationStack {
            Form {
                Section("Asset Lock") {
                    LabeledContent(
                        "Lock",
                        value: PersistentAssetLock.shortOutPointDisplay(lock.outPoint.outPointHex)
                    )
                    LabeledContent(
                        "Amount",
                        value: LowerBoundDashText.dash(Decimal(lock.amountDuffs) / 100_000_000) + " DASH"
                    )
                    LabeledContent(
                        "Status",
                        value: PersistentAssetLock.statusLabel(statusRaw: Int(lock.status.rawValue))
                    )
                }
                Section {
                    RecipientPickerView(selection: $recipient, wallet: wallet, network: network)
                } header: {
                    Text("Identity to Top Up")
                } footer: {
                    Text(
                        "The whole lock goes to this identity, which must belong to a wallet on this device. "
                            + "Once assigned, it cannot be changed."
                    )
                }
                Section {
                    Toggle("Platform may already have used this lock", isOn: $acknowledged)
                        .accessibilityIdentifier("assignTopUp.acknowledge")
                } footer: {
                    Text(
                        "The wallet does not know which identity this lock was made for, or whether it was "
                            + "used. If it was, Platform refuses the top-up and nothing is paid twice."
                    )
                }
                Section {
                    Button(action: assign) {
                        HStack {
                            if isAssigning { ProgressView().controlSize(.small) }
                            Text(isAssigning ? "Assigning…" : "Assign and Resume")
                        }
                        .frame(maxWidth: .infinity)
                    }
                    .disabled(recipient == nil || !acknowledged)
                    .accessibilityIdentifier("assignTopUp.submit")
                }
            }
            .disabled(isAssigning)
            .navigationTitle("Assign Top-Up")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Cancel") { dismiss() }
                        .disabled(isAssigning)
                }
            }
            .interactiveDismissDisabled(isAssigning)
            .alert(
                failure?.title ?? "",
                isPresented: Binding(
                    get: { failure != nil },
                    set: { if !$0 { failure = nil } }
                ),
                presenting: failure
            ) { failure in
                Button("OK") {
                    guard !failure.isRefusal else { return }
                    onFailed()
                    dismiss()
                }
            } message: { failure in
                Text(failure.message)
            }
        }
    }

    private func assign() {
        guard let recipient, acknowledged, !isAssigning else { return }
        isAssigning = true
        Task {
            defer { isAssigning = false }
            do {
                try await topUps.run(.resume(row.id)) {
                    // Checked once it is listed as running: a rebuild that
                    // starts from here on is refused, and none can start
                    // between the check and the listing.
                    if let refusal = AppState.fundingRefusal(isRebuildingSdk: appState.isRebuildingSdk)
                        ?? Self.refusal(of: recipient.identityId, on: network, in: modelContext) {
                        throw Refusal(message: refusal)
                    }
                    try await wallet.assignTopUpRecipient(
                        outPointTxid: lock.outPoint.txid,
                        outPointVout: lock.outPoint.vout,
                        identityId: recipient.identityId,
                        acknowledgeUnknownConsumption: true
                    )
                }
                onAssigned()
                dismiss()
            } catch let refusal as Refusal {
                failure = Failure(message: refusal.message, isRefusal: true)
            } catch {
                failure = Failure(message: PlatformRefusalText.detail(for: error), isRefusal: false)
            }
        }
    }

    static let notInAWalletMessage =
        "The recipient does not belong to a wallet on this device. Choose one of the identities listed under Local."

    /// Why the lock must not be assigned to the identity, `nil` when nothing
    /// speaks against it.
    ///
    /// The assignment cannot be undone, and a masternode's voter identity
    /// holds only a voting key, so it could not spend the credits. Rust does
    /// not look at the recipient's keys, so only an identity of a wallet on
    /// this device passes, the ones the picker lists under Local. A stored row
    /// is not enough: a voter identity loaded by its id as a user, or seen by
    /// a sync, is stored without that role.
    static func refusal(of identityId: Data, on network: Network, in context: ModelContext) -> String? {
        do {
            if try PersistentIdentity.isKnownVotingOnlyIdentity(identityId, on: network, in: context) {
                return PersistentIdentity.votingOnlyRecipientMessage
            }
            let held = try context.fetch(FetchDescriptor(
                predicate: PersistentIdentity.walletOwnedIdentitiesPredicate(network: network)
            ))
            return held.contains { $0.identityId == identityId } ? nil : notInAWalletMessage
        } catch {
            return "The recipient could not be checked: \(error.localizedDescription)"
        }
    }
}
