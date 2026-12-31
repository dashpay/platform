import SwiftDashSDK
import SwiftUI

extension View {
    /// Reads the hold on `walletId`'s shielded transfers when the view appears
    /// and after every shielded sync, into `ShieldedTransferHolds.shared`. On a
    /// view that always stands: `ShieldedTransferHoldRows` is nothing where
    /// nothing holds the wallet.
    func readsShieldedTransferHold(of walletId: Data) -> some View {
        modifier(ShieldedTransferHoldReading(walletId: walletId))
    }
}

private struct ShieldedTransferHoldReading: ViewModifier {
    let walletId: Data
    @EnvironmentObject private var walletManager: PlatformWalletManager

    func body(content: Content) -> some View {
        content
            .task(id: ObjectIdentifier(walletManager)) { await read() }
            .onReceive(walletManager.$lastShieldedSyncEvent.dropFirst()) { _ in Task { await read() } }
    }

    private func read() async {
        await ShieldedTransferHolds.shared.read(walletId, from: walletManager)
    }
}

/// What holds `walletId`'s shielded transfers, as the wallet reports it, and
/// the user's release of it. Nothing where nothing holds the wallet. The wallet
/// refuses by the hold and ends it; these rows show it and pass the release on.
struct ShieldedTransferHoldRows: View {
    let walletId: Data
    let network: Network

    @EnvironmentObject private var walletManager: PlatformWalletManager
    @ObservedObject private var holds = ShieldedTransferHolds.shared
    @State private var isReleasing = false
    @State private var releaseFailure: String?

    static let unreadableText = "A saved shielded spend of this wallet cannot be read, so what it pays is not "
        + "known. No sync can settle it. Until you release it, this wallet sends no other shielded transfer, "
        + "and no payment into the pool for anyone but itself. A release covers what cannot be read now: a "
        + "saved spend that stops reading later holds the wallet again."

    /// What the file of an earlier version of the app means, before the wallet
    /// was read and after it listed no transfer.
    static func earlierVersionText(walletListsNone: Bool) -> String {
        "An earlier version of this app recorded a shielded transfer from this wallet that may have gone "
            + "through. Shielded transfers from this wallet stay off "
            + (walletListsNone
                ? "until you release it. The wallet lists no transfer that is not settled: a shielded sync "
                    + "settled that one, or the wallet was deleted and added again since, which removed the "
                    + "wallet's record of it then. Check it in Shielded Activity first."
                : "until the wallet's own record of it has been read.")
    }

    var body: some View {
        let hold = holds.hold(of: walletId)
        if hold.isHeldByEarlierVersion {
            notice(
                Self.earlierVersionText(walletListsNone: hold.canReleaseEarlierVersion),
                identifier: "send.shieldedTransfer.earlierVersion")
            if hold.canReleaseEarlierVersion {
                ShieldedTransferHoldReleaseButton(
                    identifier: "send.shieldedTransfer.releaseEarlierVersion", isReleasing: isReleasing,
                    confirmation: ShieldedTransferHoldReleaseButton.checkedConfirmation
                ) { holds.releaseEarlierVersion(of: walletId) }
            }
        }
        ForEach(hold.answer?.transfers ?? [], id: \.self) { transfer in
            VStack(alignment: .leading, spacing: 6) {
                Label("Shielded transfer not settled", systemImage: FailureMark.unsettled.icon)
                    .font(.headline)
                    .foregroundColor(FailureMark.unsettled.tint)
                Text(transfer.title(network: network))
                    .font(.callout)
                if !transfer.details.isEmpty {
                    Text(transfer.details)
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
                Text(transfer.refusals)
                    .font(.caption)
                    .foregroundColor(.secondary)
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("send.shieldedTransfer.held")
            ShieldedTransferHoldReleaseButton(identifier: "paymentHold.release", isReleasing: isReleasing) {
                release {
                    try await walletManager.releaseShieldedTransferHold(
                        walletId: walletId, accountIndex: transfer.accountIndex,
                        activityId: transfer.activityId, acknowledgePossibleExecution: true)
                }
            }
        }
        if hold.answer?.unreadable == true {
            notice(Self.unreadableText, identifier: "send.shieldedTransfer.unreadable")
            ShieldedTransferHoldReleaseButton(
                identifier: "send.shieldedTransfer.releaseUnreadable", isReleasing: isReleasing
            ) {
                release {
                    try await walletManager.releaseUnreadableShieldedTransferHold(
                        walletId: walletId, acknowledgePossibleExecution: true)
                }
            }
        }
        if let failure = hold.readFailure {
            Text("Whether an earlier shielded transfer holds this wallet could not be read: \(failure)")
                .font(.caption)
                .foregroundColor(FailureMark.failed.tint)
                .accessibilityIdentifier("send.shieldedTransfer.notRead")
            Button("Read again") { Task { await holds.read(walletId, from: walletManager) } }
                .accessibilityIdentifier("send.shieldedTransfer.readAgain")
        }
        if let releaseFailure {
            Text("It was not released: \(releaseFailure)")
                .font(.caption)
                .foregroundColor(FailureMark.failed.tint)
                .accessibilityIdentifier("send.shieldedTransfer.releaseFailed")
        }
    }

    private func notice(_ text: String, identifier: String) -> some View {
        Label(text, systemImage: FailureMark.unsettled.icon)
            .font(.callout)
            .foregroundColor(FailureMark.unsettled.tint)
            .accessibilityIdentifier(identifier)
    }

    /// Passes the user's confirmed release on, then asks the wallet what holds it now.
    private func release(_ call: @escaping () async throws -> Void) {
        guard !isReleasing else { return }
        isReleasing = true
        Task {
            do {
                try await call()
                releaseFailure = nil
            } catch {
                releaseFailure = error.localizedDescription
            }
            await holds.read(walletId, from: walletManager)
            isReleasing = false
        }
    }
}

/// The release of a hold on shielded transfers, after the user confirmed what
/// it means. `onRelease` runs only from the confirmation.
private struct ShieldedTransferHoldReleaseButton: View {
    let identifier: String
    let isReleasing: Bool
    var confirmation = ShieldedTransferHoldReleaseButton.syncFirstConfirmation
    let onRelease: () -> Void

    @State private var isConfirming = false

    /// For a hold of the wallet, which a sync can end with no risk.
    static let syncFirstConfirmation = "Run a shielded sync first, then check Shielded Activity: the sync may "
        + "settle the earlier transfer, and then nothing is left to release. A release cancels nothing. That "
        + "transfer may have gone through, or may still, so a new payment may pay twice."

    /// For the file of an earlier version of the app, which no sync ends.
    static let checkedConfirmation = "Release only after a shielded sync, and after Shielded Activity shows the "
        + "earlier transfer as completed or failed. A release cancels nothing. That transfer may have gone "
        + "through, or may still, so a new payment may pay twice."

    var body: some View {
        Button {
            isConfirming = true
        } label: {
            Text("Release this hold")
                .frame(maxWidth: .infinity)
        }
        .buttonStyle(.bordered)
        .disabled(isReleasing)
        .accessibilityIdentifier(identifier)
        .confirmationDialog(confirmation, isPresented: $isConfirming, titleVisibility: .visible) {
            Button("Release", role: .destructive, action: onRelease)
        }
    }
}
