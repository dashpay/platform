import SwiftUI
import SwiftDashSDK

/// Chooses the identity an unfinished top-up lock that records none pays,
/// then resumes it. The assignment is permanent, and Platform may already
/// have used such a lock, so the user confirms both first.
struct AssignTopUpRecipientView: View {
    let lock: UnfinishedAssetLock
    let wallet: ManagedPlatformWallet
    let network: Network
    /// Called once the identity is assigned, before the sheet closes.
    let onAssigned: () -> Void
    /// Called when the sheet closes after an error. An error does not say
    /// that the lock is still unassigned, so the list is read again before
    /// another identity is offered.
    let onFailed: () -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var recipient: RecipientSelection?
    @State private var acknowledged = false
    @State private var isAssigning = false
    @State private var assignError: String?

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
                    Text("The whole lock goes to this identity. Once assigned, it cannot be changed.")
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
                "Not assigned",
                isPresented: Binding(
                    get: { assignError != nil },
                    set: { if !$0 { assignError = nil } }
                )
            ) {
                Button("OK") {
                    onFailed()
                    dismiss()
                }
            } message: {
                Text(assignError ?? "")
            }
        }
    }

    private func assign() {
        guard let recipient, acknowledged, !isAssigning else { return }
        isAssigning = true
        Task {
            defer { isAssigning = false }
            do {
                try await wallet.assignTopUpRecipient(
                    outPointTxid: lock.outPoint.txid,
                    outPointVout: lock.outPoint.vout,
                    identityId: recipient.identityId,
                    acknowledgeUnknownConsumption: true
                )
                onAssigned()
                dismiss()
            } catch {
                assignError = PlatformRefusalText.detail(for: error)
            }
        }
    }
}
