// PendingPlatformFundFromAssetLocksList.swift
// SwiftExampleApp
//
// Wallet-scoped "Pending Platform Top Ups" surface that mirrors the
// identity-side `PendingRegistrationsList` + `UnfinishedAssetLocksList`
// pair. Two distinct row sources are merged here:
//
//   1. In-flight controllers from `AddressFundFromAssetLockCoordinator` — the
//      live submit-still-running case.
//   2. Orphaned `PersistentAssetLock` rows on either top-up funding type —
//      `AssetLockAddressTopUp` (4) or `AssetLockShieldedAddressTopUp` (5) —
//      at a recoverable status (`isVisibleAsResumable`, i.e.
//      `[1, 3] ∪ {5}`) or Built (0): the crash-recovery case where the
//      user killed the app between storing the asset lock and ST
//      submission. The wallet does not finish one by itself. A wallet
//      drain's Built (0) checkpoint is listed only with no Max-transfer
//      marker (`isOfferedForResume`).
//
// Both top-up funding types belong here because neither has any other
// recovery home: the identity-side surfaces admit only funding types
// `0...2`, and `3` is an invitation voucher owned by the reclaim flow.
// Filtering to `4` alone left every shielded top-up — stalled or
// RecoveredFromChain — invisible on every surface in the app.
//
// A payment to someone else (a lock that recorded the addresses it was
// built to pay) is listed apart from the wallet's own top-ups, in its own
// section, and resumes only to those addresses, or is taken back once the
// network can no longer credit them.
//
// Anti-join: a lock is hidden while an in-flight controller resumes it. We
// index by outpoint because the lock of a top-up doesn't know its
// recipient — the recipient is picked at ST-submit time.

import SwiftUI
import SwiftData
import SwiftDashSDK

/// Section view backing the Wallet Detail screen's "Pending Platform
/// Funding" surface for a single wallet. Observes
/// `AddressFundFromAssetLockCoordinator` directly (`@ObservedObject`) so its
/// `@Published controllers` map mutations trigger SwiftUI re-renders
/// of the in-flight rows.
struct PendingPlatformFundFromAssetLocksList: View {
    @ObservedObject var coordinator: AddressFundFromAssetLockCoordinator
    /// Wallet to scope the section to. The Identities-tab equivalent
    /// is cross-wallet because identities are a global concept; here
    /// the wallet detail screen is already wallet-scoped so we
    /// follow suit.
    let walletId: Data
    /// All asset-lock rows for the wallet. Pre-filtered by the
    /// parent (`WalletDetailView`) so this section doesn't run
    /// another `@Query`.
    let assetLocks: [PersistentAssetLock]
    /// Operation ids of stored Max-transfer markers. Their locks resume
    /// from `UnfinishedWalletDrainsList` (by the outpoint the drain status
    /// names), so they are not offered here as well.
    let drainMarkedOperationIds: Set<UUID>
    /// Bound to the parent's "resume sheet" state. Setting non-nil
    /// presents `FundFromAssetLockPlatformAddressView` in resume mode.
    @Binding var resumingAssetLock: PersistentAssetLock?

    var body: some View {
        let walletControllers = controllersForWallet
        // Whether any funding is currently in flight on this wallet (a
        // controller in `.inFlight`). Resume is suppressed on EVERY row
        // while one is, for two reasons. A fresh funding does not say which
        // lock it is driving until it built one, and its own lock passes through Broadcast →
        // InstantSendLocked during its (unbounded) finality wait + ST
        // submit, indistinguishable here from an unrelated proof-ready
        // orphan, and resuming it would race a second consume of the same
        // outpoint. And a funding may hold the SDK's address-wallet
        // registry until its lock is final, which would block the main
        // thread when a second one opens the wallet. Safe superset:
        // `.inFlight` controllers are transient, so an orphaned lock always
        // becomes resumable once they clear. `.completed`/`.failed`
        // controllers aren't consuming (only `.isActive` counts), and their
        // phase transitions re-render this view via the coordinator's
        // forwarded `objectWillChange`.
        let hasActiveFunding = walletControllers.contains { $0.phase.isActive }
        // A lock being resumed is listed once, as its controller.
        let orphans = resumableLocks(excludingControllerOutpoints: Set(
            walletControllers.filter { $0.phase.isActive }.compactMap { $0.resumedLock?.outPointHex }
        ))

        section(
            title: "Pending Platform Top Ups",
            controllers: walletControllers.filter { !$0.paysSomeoneElse },
            locks: orphans.filter { !$0.paysSomeoneElse },
            hasActiveFunding: hasActiveFunding
        )
        section(
            title: "Unfinished Payments to Others",
            controllers: walletControllers.filter(\.paysSomeoneElse),
            locks: orphans.filter(\.paysSomeoneElse),
            hasActiveFunding: hasActiveFunding
        )
    }

    /// One titled card of fundings; nothing when it has none.
    @ViewBuilder
    private func section(
        title: String,
        controllers: [AddressFundFromAssetLockController],
        locks: [PersistentAssetLock],
        hasActiveFunding: Bool
    ) -> some View {
        let payments = Self.payments(
            controllers, knownLock: \.knownLockOutPoint, locks: locks, outPoint: { $0.outPointHex })
        if !payments.isEmpty {
            VStack(alignment: .leading, spacing: 8) {
                HStack {
                    Text("\(title) (\(payments.count))")
                        .font(.headline)
                    Spacer()
                }
                .padding(.horizontal)

                VStack(spacing: 0) {
                    ForEach(Array(payments.enumerated()), id: \.element.rowID) { idx, payment in
                        VStack(spacing: 10) {
                            ForEach(payment.controllers, id: \.destination) { controller in
                                PendingPlatformFundFromAssetLockRow(controller: controller)
                            }
                            ForEach(payment.locks) { lock in
                                ResumablePlatformFundFromAssetLockRow(
                                    lock: lock,
                                    hasActiveFunding: hasActiveFunding,
                                    onResume: { resumingAssetLock = lock }
                                )
                            }
                        }
                        .padding(.horizontal)
                        .padding(.vertical, 10)
                        if idx < payments.count - 1 {
                            Divider()
                        }
                    }
                }
                .background(Color(UIColor.secondarySystemBackground))
                .cornerRadius(10)
                .padding(.horizontal)
            }
        }
    }

    /// One payment of a section: the attempts made for it in this session and
    /// its stored lock, whichever of them there are.
    struct Payment<Attempt, Lock> {
        var controllers: [Attempt]
        var locks: [Lock]
    }

    /// The section's payments, each once: attempts that name the same lock,
    /// and that lock's own row, are one payment. The lock's row stays, because
    /// its form can do more than the attempt's page (resume the lock, or take
    /// the money back). An attempt that names no lock is a payment by itself.
    nonisolated static func payments<Attempt, Lock>(
        _ controllers: [Attempt],
        knownLock: (Attempt) -> String?,
        locks: [Lock],
        outPoint: (Lock) -> String
    ) -> [Payment<Attempt, Lock>] {
        var payments: [Payment<Attempt, Lock>] = []
        var indexByLock: [String: Int] = [:]
        for controller in controllers {
            let lock = knownLock(controller)
            if let lock, let index = indexByLock[lock] {
                payments[index].controllers.append(controller)
                continue
            }
            if let lock { indexByLock[lock] = payments.count }
            payments.append(Payment(controllers: [controller], locks: []))
        }
        for lock in locks {
            if let index = indexByLock[outPoint(lock)] {
                payments[index].locks.append(lock)
            } else {
                payments.append(Payment(controllers: [], locks: [lock]))
            }
        }
        return payments
    }

    /// All funding controllers for this wallet, newest-first — named for
    /// the wallet scope, not a phase. `coordinator.activeControllers()`
    /// returns every slot in the map, including `.completed`/`.failed`
    /// ones that linger until dismissed or swept, so the `.isActive`
    /// filter in `hasActiveFunding` is doing real work, not restating the
    /// name.
    private var controllersForWallet: [AddressFundFromAssetLockController] {
        coordinator.activeControllers().filter { $0.walletId == walletId }
    }

    /// Resumable asset-lock rows for this wallet — either top-up funding
    /// type at a recoverable status. Excludes outpoints already owned by
    /// an in-flight controller.
    private func resumableLocks(
        excludingControllerOutpoints excluded: Set<String>
    ) -> [PersistentAssetLock] {
        assetLocks
            .filter {
                Self.isOfferedForResume(
                    fundingTypeRaw: $0.fundingTypeRaw,
                    statusRaw: $0.statusRaw,
                    operationId: $0.operationId,
                    markedOperationIds: drainMarkedOperationIds
                )
            }
            .filter { !excluded.contains($0.outPointHex) }
    }

    /// The whole row decision for this list, over plain values.
    ///
    /// The drain half is asked of Rust (`WalletDrainRules.lockListingIfKnown`):
    /// a lock whose operation id has a Max-transfer marker is hidden (it
    /// resumes from `UnfinishedWalletDrainsList`), and a markerless drain
    /// checkpoint is offered even at Built, because Rust resumes it by exact
    /// outpoint by rebroadcasting its transaction. A funding type or status
    /// Rust does not know is not offered. Everything else follows
    /// `isResumableTopUp`, which offers Built top-ups of both types too.
    /// The wallet-wide active funding guard prevents concurrent resumes.
    nonisolated static func isOfferedForResume(
        fundingTypeRaw: Int,
        statusRaw: Int,
        operationId: Data?,
        markedOperationIds: Set<UUID>
    ) -> Bool {
        let hasOperationId = operationId.flatMap {
            WalletDrainOperationRecord.uuid(fromOperationIdBytes: $0)
        } != nil
        let listing = WalletDrainRules.lockListingIfKnown(
            fundingTypeRaw: fundingTypeRaw,
            statusRaw: statusRaw,
            hasOperationId: hasOperationId,
            hostHoldsStoredId: isClaimedByDrainMarker(
                operationId: operationId,
                markedOperationIds: markedOperationIds
            )
        )
        switch listing {
        case nil, .hidden?:
            return false
        case .offered?:
            return true
        case .unaffected?:
            return isResumableTopUp(fundingTypeRaw: fundingTypeRaw, statusRaw: statusRaw)
        }
    }

    /// Whether the app holds a Max-transfer marker for this lock's
    /// operation id: the host fact `isOfferedForResume` passes to Rust.
    nonisolated static func isClaimedByDrainMarker(
        operationId: Data?,
        markedOperationIds: Set<UUID>
    ) -> Bool {
        guard let operationId,
              let uuid = WalletDrainOperationRecord.uuid(fromOperationIdBytes: operationId)
        else { return false }
        return markedOperationIds.contains(uuid)
    }

    /// Funding-type + status predicate for this surface, extracted as a
    /// pure `static` (generic over `AssetLockResumeRow`) so it is
    /// unit-testable without a SwiftData container.
    ///
    /// Admits BOTH top-up funding types:
    ///
    ///   * `4` AssetLockAddressTopUp — resumes into
    ///     `FundFromAssetLockPlatformAddressView`.
    ///   * `5` AssetLockShieldedAddressTopUp — resumes into
    ///     `ShieldedFundFromAssetLockView`.
    ///
    /// `5` was previously filtered out here. Because the identity
    /// surfaces admit only `0...2` and the reclaim flow owns `3`, that
    /// left a stalled or RecoveredFromChain shielded top-up on NO surface
    /// in the app — real recoverable value with no way to reach it. The
    /// status half is delegated to `isVisibleAsResumable`, which excludes
    /// the terminal Consumed (`4`) by name while keeping
    /// RecoveredFromChain (`5`), and adds Built (`0`): the row is stored
    /// before the lock is sent and can keep that status after it was mined.
    /// Rust resumes it by exact outpoint, and sends the same transaction
    /// again only if the wallet has no proof of it.
    ///
    /// Identity-family types are rejected fail-closed: they have their own
    /// resume surface, and dispatching one here would offer a resume flow
    /// that submits the wrong transition for it.
    nonisolated static func isResumableTopUp<R: AssetLockResumeRow>(_ lock: R) -> Bool {
        isResumableTopUp(fundingTypeRaw: lock.fundingTypeRaw, statusRaw: lock.statusRaw)
    }

    nonisolated static func isResumableTopUp(fundingTypeRaw: Int, statusRaw: Int) -> Bool {
        guard fundingTypeRaw == 4 || fundingTypeRaw == 5 else { return false }
        return statusRaw == 0 || PersistentAssetLock.isVisibleAsResumable(statusRaw: statusRaw)
    }
}

private extension PendingPlatformFundFromAssetLocksList.Payment
where Attempt == AddressFundFromAssetLockController, Lock == PersistentAssetLock {
    /// The first attempt's slot, so the row keeps its identity (and the page
    /// opened from it) when a failure names the lock.
    var rowID: AnyHashable {
        if let controller = controllers.first { return AnyHashable(controller.destination) }
        return AnyHashable(locks.first?.outPointHex)
    }
}

extension AddressFundFromAssetLockController {
    /// The words the list and the attempt's page use for its phase.
    var listLabel: String {
        switch phase {
        case .idle: return "Idle"
        case .inFlight: return attempt.runningLabel
        case .completed: return attempt.completedLabel
        case .failed(let failure): return failure.title
        case .refundFailed(let failure): return failure.title
        }
    }
}

/// Single row representing an in-flight `AddressFundFromAssetLockController`.
/// Tappable navigation pushes to `AddressFundFromAssetLockProgressView`.
struct PendingPlatformFundFromAssetLockRow: View {
    @ObservedObject var controller: AddressFundFromAssetLockController
    @EnvironmentObject var walletManager: PlatformWalletManager
    @State private var confirmingRelease = false

    var body: some View {
        HStack(spacing: 8) {
            NavigationLink(destination: AddressFundFromAssetLockProgressView(controller: controller)) {
                VStack(alignment: .leading, spacing: 4) {
                    HStack {
                        Image(systemName: phaseIcon)
                            .foregroundColor(phaseTint)
                        Text(titleLabel)
                            .font(.body)
                        Spacer()
                        Text(controller.listLabel)
                            .font(.caption)
                            .foregroundColor(.secondary)
                        // Manual disclosure indicator — without a
                        // List ancestor SwiftUI doesn't auto-render
                        // the chevron, and the row would read as a
                        // static label.
                        Image(systemName: "chevron.right")
                            .font(.caption)
                            .foregroundColor(.secondary)
                    }
                    Text(recipientLabel)
                        .font(.caption2)
                        .foregroundColor(.secondary)
                        .lineLimit(1)
                }
                .padding(.vertical, 2)
            }
            .buttonStyle(.plain)
            // Try Again for a refund is on the progress view this row opens.
            if case .refundFailed = controller.phase, controller.isDismissible {
                Button {
                    walletManager.addressFundFromAssetLockCoordinator.dismiss(controller)
                } label: {
                    Image(systemName: "trash")
                        .foregroundColor(.red)
                }
                .buttonStyle(.borderless)
                .accessibilityLabel("Dismiss failed return of the money")
            }
            // Inline Dismiss for `.failed` controllers. The earlier
            // `.swipeActions` modifier was dead — that modifier only
            // takes effect when the row is inside a List/Form, and
            // this row renders inside a VStack card on the wallet
            // detail screen. Without an inline button the user had
            // no way to clear a failed funding short of an app
            // restart. Only a failure that releases its slot
            // (`PaymentFailure.holdsSlot`) offers it; the coordinator
            // refuses any other.
            if case .failed(let failure) = controller.phase, !failure.holdsSlot {
                Button {
                    walletManager.addressFundFromAssetLockCoordinator.dismiss(controller)
                } label: {
                    Image(systemName: "trash")
                        .foregroundColor(.red)
                }
                .buttonStyle(.borderless)
                .accessibilityLabel("Dismiss failed funding")
            }
            // A hold without a lock to resume
            // (`PaymentFailure.releasableAfterReconciliation`) is released
            // only once the user confirmed the original payment in the history.
            if case .failed(let failure) = controller.phase, failure.releasableAfterReconciliation {
                Button {
                    confirmingRelease = true
                } label: {
                    Image(systemName: "checkmark.circle")
                        .foregroundColor(.orange)
                }
                .buttonStyle(.borderless)
                .accessibilityLabel("Payment checked in history — release")
            }
        }
        .confirmationDialog(
            "Release only after the transaction history shows this payment as completed or failed. A new payment for this slot may otherwise pay twice.",
            isPresented: $confirmingRelease,
            titleVisibility: .visible
        ) {
            Button("Release", role: .destructive) {
                walletManager.addressFundFromAssetLockCoordinator.release(controller)
            }
        }
    }

    private var titleLabel: String {
        switch controller.destination {
        case .ownAddress(let accountIndex, _, _): return "Platform Account #\(accountIndex)"
        case .someoneElse: return "Payment from Core"
        case .recordedPayees(let lock): return "Asset Lock \(lock.outPointHex.prefix(8))…"
        }
    }

    private var recipientLabel: String {
        let hash: Data
        switch controller.destination {
        case .ownAddress(_, let own, _): hash = own
        case .someoneElse(let address): hash = address.dropFirst()
        case .recordedPayees:
            return controller.attempt == .refund ? "→ back to this wallet" : "→ the recipients it recorded"
        }
        let prefix = hash.prefix(6).map { String(format: "%02x", $0) }.joined()
        return "→ addr \(prefix)…"
    }

    private var phaseIcon: String {
        switch controller.phase {
        case .idle: return "circle.dashed"
        case .inFlight: return "arrow.triangle.2.circlepath"
        case .completed: return "checkmark.seal.fill"
        case .failed(let failure): return failure.mark.icon
        case .refundFailed(let failure): return failure.mark.icon
        }
    }

    private var phaseTint: Color {
        switch controller.phase {
        case .idle, .inFlight: return .blue
        case .completed: return .green
        case .failed(let failure): return failure.mark.tint
        case .refundFailed(let failure): return failure.mark.tint
        }
    }
}

/// Single row in the orphaned-asset-lock section. Renders the lock
/// summary (txid prefix, amount, status) plus a compact Resume button
/// that opens `FundFromAssetLockPlatformAddressView` in resume mode pre-seeded with
/// the outpoint.
struct ResumablePlatformFundFromAssetLockRow: View {
    let lock: PersistentAssetLock
    /// `true` when some funding is actively in flight on this wallet.
    /// Suppresses the Resume affordance on this row (at ANY status) — a
    /// fresh funding might be driving this very lock, and resuming it would
    /// race a second consume on the same outpoint. See
    /// `PendingPlatformFundFromAssetLocksList.body`.
    let hasActiveFunding: Bool
    let onResume: () -> Void

    var body: some View {
        HStack(alignment: .top) {
            VStack(alignment: .leading, spacing: 4) {
                Text("Asset Lock \(lock.shortOutPointDisplay)")
                    .font(.body)
                    .lineLimit(1)
                HStack(spacing: 6) {
                    Text(formatDuffs(lock.amountDuffs))
                        .font(.caption)
                        .foregroundColor(.secondary)
                    Text("·")
                        .font(.caption)
                        .foregroundColor(.secondary)
                    Text(lock.statusLabel)
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
            }
            Spacer(minLength: 8)
            trailingAffordance
        }
        .padding(.vertical, 2)
    }

    @ViewBuilder
    private var trailingAffordance: some View {
        if hasActiveFunding {
            // A funding is in flight on this wallet. A fresh one does not
            // say whether it's driving THIS lock, so offering Resume — at any status, including a
            // proof-ready (2/3) lock whose ST is mid-consume — could race a
            // second consume on the same outpoint. Keep the non-interactive
            // spinner until the funding clears. Over-suppresses a genuinely
            // orphaned lock during an unrelated fund, but only transiently.
            waitingIndicator
        } else {
            // Nothing is driving a fund on this wallet, so every visible row
            // (statusRaw 1/2/3/5, per the list's `isVisibleAsResumable`
            // filter, plus Built (0), which Rust rebroadcasts if it has no
            // proof yet) is a genuinely-resumable orphan with no driver: a
            // proof-ready (`canFundIdentity`, statusRaw 2/3/5) lock submits
            // as soon as a recipient is picked; a Broadcast (statusRaw 1)
            // lock re-enters the finality wait via `resume_asset_lock`.
            // Without this the Broadcast case was a permanent "Waiting…"
            // dead end.
            resumeButton
        }
    }

    private var resumeButton: some View {
        Button(action: onResume) {
            Label("Resume", systemImage: "arrow.clockwise")
                .labelStyle(.titleAndIcon)
                .font(.callout)
        }
        .buttonStyle(.borderedProminent)
        .controlSize(.small)
    }

    private var waitingIndicator: some View {
        HStack(spacing: 6) {
            ProgressView()
                .controlSize(.small)
            Text("Waiting for InstantSend / ChainLock…")
                .font(.caption)
                .foregroundColor(.secondary)
        }
    }

    private func formatDuffs(_ amountDuffs: Int64) -> String {
        let dash = Double(amountDuffs) / 1e8
        return String(format: "%g DASH", dash)
    }
}
