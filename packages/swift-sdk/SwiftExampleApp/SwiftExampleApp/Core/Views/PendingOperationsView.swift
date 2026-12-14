import SwiftUI
import SwiftDashSDK

/// Value-based navigation route to a wallet's pending operations, mirroring
/// `ShieldedActivityRoute`. Pushed from `WalletDetailView` and resolved by a
/// `.navigationDestination(for:)` in `WalletsContentView`.
struct PendingOperationsRoute: Hashable {
    let walletId: Data
}

/// The operations of a wallet that were sent with an outcome the wallet did
/// not see, and the ones it closed lately (PO-01).
///
/// Every value comes from Rust (`walletManager.pendingOperations`): Rust
/// keeps the records in its own file, not in SwiftData, resolves and
/// re-sends them by itself, and decides what each row may do. The view only
/// formats them. It reads again when Rust reports an operation closed
/// (`lastResolvedPendingOperation`), on pull to refresh and after
/// **Stop Retrying**.
struct PendingOperationsView: View {
    let walletId: Data
    @EnvironmentObject private var walletManager: PlatformWalletManager
    @EnvironmentObject private var walletManagerStore: WalletManagerStore
    @EnvironmentObject private var platformState: AppState

    /// The rows Rust last returned, oldest first; `nil` before the first
    /// read finished.
    @State private var operations: [PendingOperation]?
    @State private var storeStatus: PendingOperationStoreStatus?
    @State private var loadError: String?
    /// The row the user asked to stop retrying, awaiting confirmation.
    @State private var abandonTarget: PendingOperation?
    @State private var abandonError: String?

    var body: some View {
        List {
            storeSection
            if let loadError {
                Section {
                    Text(loadError)
                        .font(.footnote)
                        .foregroundColor(.red)
                        .accessibilityIdentifier("pendingOperations.loadError")
                }
            }
            if let operations {
                if operations.isEmpty {
                    Section {
                        Text("No pending operations")
                            .foregroundColor(.secondary)
                            .accessibilityIdentifier("pendingOperations.empty")
                    }
                } else {
                    Section("Operations") {
                        ForEach(operations) { operation in
                            row(operation)
                        }
                    }
                }
            }
        }
        .navigationTitle("Pending Operations")
        .accessibilityIdentifier("pendingOperations.list")
        .refreshable { reload() }
        .onAppear { reload() }
        .onChange(of: walletManager.lastResolvedPendingOperation) { _, _ in reload() }
        .alert(
            "Stop retrying this operation?",
            isPresented: Binding(
                get: { abandonTarget != nil },
                set: { if !$0 { abandonTarget = nil } }
            ),
            presenting: abandonTarget
        ) { operation in
            Button("Stop Retrying", role: .destructive) { abandon(operation) }
                .accessibilityIdentifier("pendingOperations.abandon.confirm")
            Button("Keep Retrying", role: .cancel) {}
        } message: { _ in
            Text(Self.abandonWarning)
        }
        .alert(
            "Not stopped",
            isPresented: Binding(
                get: { abandonError != nil },
                set: { if !$0 { abandonError = nil } }
            )
        ) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(abandonError ?? "")
        }
    }

    /// What the user accepts before an operation is given up on. The same
    /// limits are stated on Rust's `abandon_pending_operation`.
    static let abandonWarning =
        "This is not a cancel. The operation was handed to the network, or may have been: "
        + "it may already have executed, and it may still execute later. "
        + "Stopping only makes the wallet forget it and frees the addresses it holds. "
        + "A new spend from the same Platform addresses is safe: at most one of the two executes. "
        + "It does not protect you from asking for the same thing again from other addresses: "
        + "both can then execute, and you would pay twice."

    @ViewBuilder
    private var storeSection: some View {
        Section("Store") {
            if let failure = walletManagerStore.activationFailures[platformState.currentNetwork] {
                Label("Wallet manager not configured: \(failure)", systemImage: "xmark.octagon")
                    .font(.footnote)
                    .foregroundColor(.red)
                    .accessibilityIdentifier("pendingOperations.activationFailure")
            }
            switch storeStatus {
            case .file:
                Label("Kept in a file; a restart resumes them", systemImage: "internaldrive")
                    .font(.footnote)
                    .accessibilityIdentifier("pendingOperations.store.file")
            case .inMemory:
                Label("Kept in memory; a restart forgets them", systemImage: "memorychip")
                    .font(.footnote)
                    .foregroundColor(.orange)
                    .accessibilityIdentifier("pendingOperations.store.inMemory")
            case .unavailable(let reason):
                VStack(alignment: .leading, spacing: 4) {
                    Label("Store unavailable", systemImage: "exclamationmark.triangle")
                        .foregroundColor(.red)
                    Text(reason)
                        .font(.caption)
                        .foregroundColor(.secondary)
                    Text(
                        "Top-ups from addresses and other spends from Platform addresses are "
                            + "refused until the file opens. It is opened again the next time "
                            + "this network is activated."
                    )
                    .font(.caption)
                    .foregroundColor(.secondary)
                }
                .accessibilityIdentifier("pendingOperations.store.unavailable")
            case nil:
                Text("Reading…")
                    .font(.footnote)
                    .foregroundColor(.secondary)
            }
        }
    }

    @ViewBuilder
    private func row(_ operation: PendingOperation) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text(Self.kindLabel(operation.kind))
                    .font(.subheadline)
                Spacer()
                Text(Self.statusLabel(operation))
                    .font(.caption)
                    .foregroundColor(operation.isOpen ? .orange : .secondary)
            }
            Text(operation.idHex)
                .font(.caption2.monospaced())
                .foregroundColor(.secondary)
                .textSelection(.enabled)
            if operation.isOpen {
                Text(
                    operation.isStalled
                        ? "The wallet stopped sending it again and still looks for its outcome."
                        : "Sent again \(operation.rebroadcasts) time(s); the wallet keeps looking "
                            + "for its outcome."
                )
                .font(.caption2)
                .foregroundColor(.secondary)
            }
            if operation.canAbandon {
                Button("Stop Retrying", role: .destructive) { abandonTarget = operation }
                    .font(.caption)
                    .buttonStyle(.borderless)
                    .accessibilityIdentifier("pendingOperations.abandon.\(operation.idHex)")
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("pendingOperations.row.\(operation.idHex)")
    }

    static func kindLabel(_ kind: PendingOperationKind) -> String {
        switch kind {
        case .identityTopUpFromAddresses(let identityId):
            return "Identity top-up from addresses → \(identityId.toBase58String().prefix(8))…"
        case .unknown(let tag):
            return "Unknown operation (kind \(tag))"
        }
    }

    static func statusLabel(_ operation: PendingOperation) -> String {
        switch operation.status {
        case .recorded: return "Signing"
        case .dispatched: return operation.isStalled ? "Sent, outcome unknown (stalled)" : "Sent, outcome unknown"
        case .landed(let height): return "Executed by block \(height)"
        case .failedPaid(let height, let code): return "Failed (code \(code)) at block \(height)"
        case .cannotLand: return "Did not execute"
        case .unattributed(let height): return "Inputs used by block \(height)"
        case .abandoned: return "Stopped by you"
        case .unreadable: return "Unreadable by this version"
        }
    }

    private func reload() {
        do {
            storeStatus = try walletManager.pendingOperationStoreStatus()
        } catch {
            storeStatus = nil
            loadError = error.localizedDescription
            return
        }
        // The store section already shows why nothing can be listed; the
        // list call would only fail with the same reason.
        if case .unavailable = storeStatus {
            operations = nil
            loadError = nil
            return
        }
        do {
            operations = try walletManager.pendingOperations(walletId: walletId)
            loadError = nil
        } catch {
            operations = nil
            loadError = error.localizedDescription
        }
    }

    private func abandon(_ operation: PendingOperation) {
        do {
            // The confirmation above is the user's acknowledgement.
            try walletManager.abandonPendingOperation(
                walletId: walletId,
                operationId: operation.id,
                acknowledgingPossibleExecution: true)
        } catch {
            abandonError = error.localizedDescription
        }
        reload()
    }
}
