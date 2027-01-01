import SwiftData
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
/// Every value shown comes from Rust (`walletManager.pendingOperations`):
/// Rust resolves and re-sends the operations by itself and decides what
/// each row may do, and the view only formats them. The rows are kept in
/// SwiftData (`PersistentPendingOperation`) in Rust's encoding, so the
/// `@Query` here is read for one thing: that the rows changed. The view
/// then asks Rust again. It also asks when Rust reports an operation closed
/// (`lastResolvedPendingOperation`), on pull to refresh and after
/// **Stop Retrying**.
struct PendingOperationsView: View {
    let walletId: Data
    @EnvironmentObject private var walletManager: PlatformWalletManager
    @EnvironmentObject private var walletManagerStore: WalletManagerStore
    @EnvironmentObject private var platformState: AppState
    /// The wallet's stored rows, on every network: only their change is
    /// used.
    @Query private var storedRows: [PersistentPendingOperation]

    /// The rows Rust last returned, oldest first; `nil` before the first
    /// read finished.
    @State private var operations: [PendingOperation]?
    @State private var storeStatus: PendingOperationStoreStatus?
    @State private var loadError: String?
    /// The row the user asked to stop retrying, awaiting confirmation.
    @State private var abandonTarget: PendingOperation?
    @State private var abandonError: String?

    init(walletId: Data) {
        self.walletId = walletId
        _storedRows = Query(filter: #Predicate<PersistentPendingOperation> { $0.walletId == walletId })
    }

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
        .onChange(of: storedRows.map(\.body)) { _, _ in reload() }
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
        + "Stopping only makes the wallet forget it and stop holding the addresses or the "
        + "identity it spends from, or the asset lock that pays for it. "
        + "It does not make sending again safe: if the operation executed, or executes later, "
        + "a new one can execute too, and you would pay twice. "
        + "Check the balance before you send again."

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
            case .modelContainer, .file:
                Label("Kept on this device; a restart resumes them", systemImage: "internaldrive")
                    .font(.footnote)
                    .accessibilityIdentifier("pendingOperations.store.kept")
            case .inMemory:
                Label("Kept in memory; a restart forgets them", systemImage: "memorychip")
                    .font(.footnote)
                    .foregroundColor(.orange)
                    .accessibilityIdentifier("pendingOperations.store.inMemory")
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
                Text(Self.openNote(operation))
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
        case .identityCreditWithdrawal(let identityId):
            return "Identity credit withdrawal ← \(identityId.toBase58String().prefix(8))…"
        case .identityTopUpFromAssetLock(let identityId):
            return "Identity top-up from asset lock → \(identityId.toBase58String().prefix(8))…"
        case .identityCreditTransfer(let identityId, let recipientId):
            return "Identity credit transfer → \(recipientId.toBase58String().prefix(8))… "
                + "(from \(identityId.toBase58String().prefix(8))…)"
        case .identityCreditTransferToAddresses(let identityId):
            return "Identity credit transfer to Platform address ← "
                + "\(identityId.toBase58String().prefix(8))…"
        case .platformAddressTransfer:
            return "Platform address transfer"
        case .platformAddressWithdrawal:
            return "Platform address withdrawal to Core"
        case .shieldFromAddresses:
            return "Shield from Platform addresses"
        case .shieldFromIdentity(let identityId):
            return "Shield from identity ← \(identityId.toBase58String().prefix(8))…"
        case .unknown(let tag):
            return "Unknown operation (kind \(tag))"
        }
    }

    /// What the user is told once `operation` is settled, wherever they
    /// are in the app, or `nil` for one that is not settled or that they
    /// gave up on themselves. It says what Rust found and whether the
    /// request can be made again.
    static func resolvedNotice(_ operation: PendingOperation) -> String? {
        let what = kindLabel(operation.kind)
        switch (operation.status, operation.kind) {
        // Something else used the lock, so the same top-up cannot be made again from it.
        case (.cannotLand, .identityTopUpFromAssetLock):
            return "\(what) did not execute and never will: its asset lock was used by something else."
        // The height alone does not say whether the lock was used, by this top-up or by
        // something else.
        case (.unattributed, .identityTopUpFromAssetLock):
            return "\(what) could not be confirmed. Check the identity's balance. If the credits are "
                + "missing and the asset lock is still listed among the unfinished ones, resume it there."
        default:
            break
        }
        switch operation.status {
        case .landed(let height):
            return "\(what) executed by block \(height). It went through: do not send it again."
        case .failedPaid(let height, let code):
            return "\(what) failed at block \(height) (code \(code)). Its fee was paid and nothing else changed."
        case .cannotLand:
            return "\(what) did not execute and never will. It can be sent again."
        case .unattributed(let height):
            return "\(what): its inputs were used by block \(height), and the wallet could not tell "
                + "whether this operation used them. Check the balance before sending it again."
        case .recorded, .dispatched, .abandoned, .unreadable:
            return nil
        }
    }

    /// What the wallet is doing about an open operation. One this version
    /// cannot read is not looked at: saying the wallet keeps looking would
    /// be false.
    static func openNote(_ operation: PendingOperation) -> String {
        if operation.status == .unreadable {
            return "This version cannot read it, so the wallet is not looking for its outcome. "
                + "It may have executed or may still execute."
        }
        return operation.isStalled
            ? "The wallet stopped sending it again and still looks for its outcome."
            : "Sent again \(operation.rebroadcasts) time(s); the wallet keeps looking "
                + "for its outcome."
    }

    static func statusLabel(_ operation: PendingOperation) -> String {
        switch operation.status {
        case .recorded: return "Signing"
        case .dispatched: return operation.isStalled ? "Sent, outcome unknown (stalled)" : "Sent, outcome unknown"
        case .landed(let height): return "Executed by block \(height)"
        case .failedPaid(let height, let code): return "Failed (code \(code)) at block \(height)"
        case .cannotLand: return "Did not execute"
        case .unattributed(let height):
            if case .identityTopUpFromAssetLock = operation.kind {
                return "Could not be confirmed"
            }
            return "Inputs used by block \(height)"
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
