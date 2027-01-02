import SwiftUI
import SwiftData
import SwiftDashSDK

/// Embeddable 5-step progress section for an address-funding flow.
/// Mirrors [`RegistrationProgressSection`] but for
/// `AddressFundingFromAssetLockTransition`.
///
/// Step mapping:
///
///   1. Building asset-lock tx        → activeLock `statusRaw == 0`
///   2. Broadcasting                  → activeLock `statusRaw == 1` and
///                                      < `broadcastingWindow` since
///                                      the row's `updatedAt`
///   3. Waiting for InstantSend proof → activeLock `statusRaw == 1` and
///                                      between `broadcastingWindow`
///                                      and `instantLockTimeout`
///   4. Waiting for ChainLock proof   → activeLock `statusRaw == 1` and
///                                      >= `instantLockTimeout` (Rust
///                                      side has fallen back to CL);
///                                      also done when
///                                      `statusRaw == 3` (CL-locked).
///   5. Funding platform address      → activeLock `statusRaw ∈ {2, 3, 5}`
///                                      AND controller still `.inFlight`;
///                                      also a used lock (4, 7)
///
/// Exactly one of steps 3/4 is `.skipped` on a successful resolution:
/// step 4 is skipped when IS came back first (statusRaw == 2),
/// step 3 is skipped when CL did (statusRaw == 3, whether via
/// IS-timeout fallback or the `metadata.last_applied_chain_lock`
/// direct path). The faded checkmark distinguishes "passed through"
/// from "engaged" so users can see which finality lane resolved
/// the lock.
///
/// `.completed` is the *terminal* state and is not a separate step;
/// the parent `AddressFundFromAssetLockProgressView` renders the "Address
/// funded" banner + the new balance below this section. `.failed`
/// marks the current step with the error icon + message.
struct AddressFundFromAssetLockProgressSection: View {
    @ObservedObject var controller: AddressFundFromAssetLockController

    /// Asset-lock rows for this wallet, filtered to the
    /// AssetLockAddressTopUp variant (discriminant `4`). Queried
    /// live so step 2/3/4 transitions are reactive to status
    /// changes without polling.
    @Query private var activeLocks: [PersistentAssetLock]

    /// Cutoff (seconds since the row transitioned to `Broadcast`)
    /// between the visually-brief "Broadcasting" step (2) and the
    /// "Waiting for InstantSend proof" step (3). Same value as
    /// the identity-side progress section.
    nonisolated private static let broadcastingWindow: TimeInterval = 2.0

    /// Cutoff (seconds since `Broadcast`) where the Rust side falls
    /// back from InstantSend to ChainLock. Mirrors
    /// `AssetLockManager`'s 300 s IS wait.
    nonisolated private static let instantLockTimeout: TimeInterval = 300.0

    init(controller: AddressFundFromAssetLockController) {
        self.controller = controller
        let walletId = controller.walletId
        // `fundingTypeRaw == 4` is `AssetLockFundingType::AssetLockAddressTopUp`
        // per the discriminant comment on `PersistentAssetLock`. We
        // filter on it here so an interleaved identity registration's
        // asset lock can't be picked up by mistake — both flows
        // produce per-wallet asset-lock rows but only one funding
        // type matches this controller's domain.
        _activeLocks = Query(
            filter: #Predicate<PersistentAssetLock> { entry in
                entry.walletId == walletId && entry.fundingTypeRaw == 4
            },
            sort: [SortDescriptor(\PersistentAssetLock.updatedAt, order: .reverse)]
        )
    }

    /// The lock this funding drives. A resume names it, so its steps never
    /// follow a newer lock of the wallet; a fresh funding's lock is the
    /// newest row, the one it is building.
    private var trackedLock: PersistentAssetLock? {
        if controller.destination.isSomeoneElse {
            // It names its lock once it built one: never another payment's row.
            return controller.knownLockOutPoint.flatMap { known in activeLocks.first { $0.outPointHex == known } }
        }
        guard let resumed = controller.resumedLock else { return activeLocks.first }
        return activeLocks.first { $0.outPointHex == resumed.outPointHex }
    }

    var body: some View {
        // Same TimelineView pattern as RegistrationProgressSection
        // so the elapsed-time heuristic distinguishing step 2 / 3 / 4
        // refreshes without an external timer.
        TimelineView(.periodic(from: .now, by: 1.0)) { timeline in
            let now = timeline.date
            let step = currentStep(now: now)
            let isFailed = isFailed
            let errorMessage = failureMessage

            Section {
                ForEach(1...5, id: \.self) { idx in
                    stepRow(
                        index: idx,
                        title: stepTitle(idx),
                        state: stepState(idx, currentStep: step, isFailed: isFailed)
                    )
                    if idx == 5, let message = errorMessage {
                        Text(message)
                            .font(.caption)
                            .foregroundColor(.red)
                            .padding(.leading, 32)
                    }
                }
            } header: {
                Text(controller.attempt.progressHeader)
            } footer: {
                Text(footerText(step: step))
                    .font(.caption2)
                    .foregroundColor(.secondary)
            }
        }
    }

    // MARK: - Step computation

    /// 1...5, current active step. On `.completed` we report 6 (one
    /// past the last visual step) so all rows render as `.done`;
    /// the terminal "Address funded" banner is rendered by the
    /// parent view, not by this section.
    private func currentStep(now: Date) -> Int {
        let lockStep = trackedLock.map {
            Self.lockStep(statusRaw: $0.statusRaw, secondsSinceUpdate: now.timeIntervalSince($0.updatedAt))
        }
        switch controller.phase {
        case .idle:
            return 1
        case .completed:
            // No visible "funded" step — terminalSection on
            // `AddressFundFromAssetLockProgressView` carries that state.
            // Return 6 so every step row (1...5) is marked `.done`.
            return 6
        case .failed, .refundFailed:
            return lockStep ?? 5
        case .inFlight:
            return lockStep ?? 1
        }
    }

    /// The step a lock's row stands at, from its raw status and the seconds
    /// since its last update.
    nonisolated static func lockStep(statusRaw: Int, secondsSinceUpdate: TimeInterval) -> Int {
        switch statusRaw {
        case 1:
            // Broadcast: a brief broadcasting window first, then the IS
            // wait until the Rust-side timeout, then the CL fallback.
            if secondsSinceUpdate < broadcastingWindow { return 2 }
            if secondsSinceUpdate < instantLockTimeout { return 3 }
            return 4
        case 2, 3, 5:
            // InstantSend-locked (2), ChainLock-locked (3) or
            // RecoveredFromChain (5): final on Core, only the funding
            // on Platform remains.
            return 5
        case 4, 7:
            // Used on Platform, by a funding (4) or a refund (7): the call
            // that did it is about to return, or one that found the lock used
            // failed at this step.
            return 5
        default:
            // Built (0), or a status without a step of its own.
            return 1
        }
    }

    /// True when step 4 should appear "skipped" rather than
    /// "active" — i.e. the lock came back InstantSend-locked
    /// (statusRaw == 2) so the CL fallback was never needed.
    private var step4WasSkipped: Bool {
        guard let lock = trackedLock else { return false }
        return lock.statusRaw == 2
    }

    /// True when step 3 ("Waiting for InstantSend proof") should
    /// appear "skipped" — i.e. no IS proof was observed during the
    /// step-3 window. Symmetric to `step4WasSkipped`:
    ///
    /// - `statusRaw == 3` — CL-locked. Either IS timed out and the
    ///   CL fallback ran, OR `wait_for_proof`'s
    ///   `metadata.last_applied_chain_lock` fallback built a Chain
    ///   proof directly without ever attempting IS.
    /// - `statusRaw == 1` + elapsed past the IS deadline. The lock
    ///   is still Broadcast but `lockStep` has advanced to
    ///   step 4 (CL wait) because IS didn't materialize within
    ///   `instantLockTimeout`. The guard on `idx < currentStep` in
    ///   `stepState` means this branch only matters when we're past
    ///   step 3 anyway, so a simple `statusRaw != 2` covers it
    ///   cleanly.
    private var step3WasSkipped: Bool {
        guard let lock = trackedLock else { return false }
        return lock.statusRaw != 2
    }

    private var isFailed: Bool { failureMessage != nil }

    private var failureMessage: String? {
        switch controller.phase {
        case .failed(let failure): return failure.message
        case .refundFailed(let failure): return failure.message
        case .idle, .inFlight, .completed: return nil
        }
    }

    private func stepTitle(_ idx: Int) -> String {
        switch idx {
        case 1: return "Building asset-lock transaction"
        case 2: return "Broadcasting"
        case 3: return "Waiting for InstantSend proof"
        case 4: return "Waiting for ChainLock proof"
        case 5: return controller.attempt.platformStepTitle
        default: return ""
        }
    }

    /// Step-state classification. Drives the icon + tint on the
    /// row. `.skipped` is a softer pending variant for the IS or
    /// CL step the wallet didn't engage on the successful path —
    /// visually distinguishable so users don't think the step
    /// "didn't happen yet" once we've moved past it.
    enum StepState { case done, active, pending, skipped, failed }

    private func stepState(_ idx: Int, currentStep: Int, isFailed: Bool) -> StepState {
        if isFailed && idx == currentStep {
            return .failed
        }
        if idx < currentStep {
            // Steps 3 and 4 are the IS / CL halves of the proof
            // round: exactly one of them is skipped on a successful
            // resolution. Step 4 skipped when IS came back first
            // (statusRaw == 2); step 3 skipped when CL did
            // (statusRaw == 3, whether via IS-timeout fallback or
            // the direct `last_applied_chain_lock` path).
            if idx == 3 && step3WasSkipped {
                return .skipped
            }
            if idx == 4 && step4WasSkipped {
                return .skipped
            }
            return .done
        }
        if idx == currentStep {
            return .active
        }
        return .pending
    }

    // MARK: - Row UI

    @ViewBuilder
    private func stepRow(index: Int, title: String, state: StepState) -> some View {
        HStack(spacing: 12) {
            stepIcon(index: index, state: state)
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.callout)
                    .foregroundColor(stepTextColor(state))
            }
            Spacer()
        }
    }

    @ViewBuilder
    private func stepIcon(index: Int, state: StepState) -> some View {
        switch state {
        case .done:
            Image(systemName: "checkmark.circle.fill")
                .foregroundColor(.green)
                .font(.title3)
        case .active:
            ProgressView()
                .scaleEffect(0.7)
                .frame(width: 22, height: 22)
        case .pending:
            ZStack {
                Circle()
                    .stroke(Color.secondary.opacity(0.4), lineWidth: 1)
                    .frame(width: 22, height: 22)
                Text("\(index)")
                    .font(.caption2)
                    .foregroundColor(.secondary)
            }
        case .skipped:
            // Lighter checkmark to communicate "we passed this step
            // but didn't need it" — IS came back fast so CL was
            // skipped, or CL resolved directly so IS was skipped.
            Image(systemName: "checkmark.circle")
                .foregroundColor(.secondary)
                .font(.title3)
        case .failed:
            Image(systemName: "xmark.octagon.fill")
                .foregroundColor(.red)
                .font(.title3)
        }
    }

    private func stepTextColor(_ state: StepState) -> Color {
        switch state {
        case .done: return .primary
        case .active: return .primary
        case .pending: return .secondary
        case .skipped: return .secondary
        case .failed: return .red
        }
    }

    private func footerText(step: Int) -> String {
        if case .failed(let failure) = controller.phase {
            return failure.progressFooter(dismissText: "Tap Dismiss to clear this entry.")
        }
        if case .refundFailed(let failure) = controller.phase {
            return failure.progressFooter(isDismissible: controller.isDismissible)
        }
        switch step {
        case 1: return "Building a Core asset-lock transaction from wallet funds."
        case 2: return "Sending the asset-lock transaction to peers."
        case 3: return "Waiting for the InstantSend lock so the asset-lock proof is final."
        case 4: return "InstantSend timed out; falling back to ChainLock finality (~2 min)."
        case 5: return "Submitting the AddressFundingFromAssetLock state transition to Platform."
        default: return ""
        }
    }
}

/// Standalone navigation destination for an address funding in
/// flight, completed, or failed. Takes the place of the form of
/// `FundFromAssetLockPlatformAddressView` on submit, and is pushed from the
/// wallet's pending fundings.
struct AddressFundFromAssetLockProgressView: View {
    @ObservedObject var controller: AddressFundFromAssetLockController
    @Environment(\.dismiss) private var dismiss
    @EnvironmentObject var walletManager: PlatformWalletManager
    @EnvironmentObject var platformState: AppState
    @State private var confirmingRelease = false
    /// Runs when the funding completes while this view is on screen, or when
    /// the view appears for one that already completed.
    private let onCompleted: () -> Void
    /// Runs when Rust refused the funding beside unfinished locks, with those
    /// locks (`PaymentFailure.unfinishedLocks`).
    private let onRefusedBeside: ([String]) -> Void

    init(
        controller: AddressFundFromAssetLockController,
        onRefusedBeside: @escaping ([String]) -> Void = { _ in },
        onCompleted: @escaping () -> Void = {}
    ) {
        self.controller = controller
        self.onRefusedBeside = onRefusedBeside
        self.onCompleted = onCompleted
    }

    var body: some View {
        Form {
            AddressFundFromAssetLockProgressSection(controller: controller)
            terminalSection
        }
        .navigationTitle(controller.attempt.screenTitle)
        .navigationBarTitleDisplayMode(.inline)
        .onChange(of: controller.phase, initial: true) { _, newPhase in
            if case .completed = newPhase { onCompleted() }
            if case .failed(let failure) = newPhase, !failure.unfinishedLocks.isEmpty {
                onRefusedBeside(failure.unfinishedLocks)
            }
        }
    }

    @ViewBuilder
    private var terminalSection: some View {
        switch controller.phase {
        case .completed(let newBalance):
            Section {
                VStack(alignment: .leading, spacing: 8) {
                    Label(controller.attempt.completedTitle, systemImage: "checkmark.seal.fill")
                        .foregroundColor(.green)
                        .font(.headline)
                        .accessibilityIdentifier(
                            controller.destination.isSomeoneElse
                                ? "fundExternalAddress.result" : "fundPlatformAddress.completed")
                    if let note = controller.attempt.completedNote {
                        Text(note)
                            .font(.callout)
                            .foregroundColor(.secondary)
                    }
                    if controller.attempt == .topUp {
                        HStack {
                            Text("New balance")
                                .foregroundColor(.secondary)
                            Spacer()
                            Text(newBalance.map(formatCredits) ?? "Unavailable")
                                .font(.system(.body, design: .monospaced))
                        }
                    }
                    Button {
                        walletManager.addressFundFromAssetLockCoordinator.dismiss(controller)
                        dismiss()
                    } label: {
                        Text("Done")
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent)
                    .padding(.top, 4)
                }
            }
        case .failed(let failure):
            Section {
                VStack(alignment: .leading, spacing: 8) {
                    Label(failure.title, systemImage: "xmark.octagon.fill")
                        .foregroundColor(.red)
                        .font(.headline)
                        .accessibilityIdentifier(
                            controller.destination.isSomeoneElse
                                ? "fundExternalAddress.result" : "fundPlatformAddress.failed")
                    Text(failure.message)
                        .font(.callout)
                        .foregroundColor(.primary)
                        .textSelection(.enabled)
                    // The class says what this attempt sent. A refusal such as
                    // a lock that is no longer tracked does not say that the
                    // original payment never went out.
                    if controller.paysSomeoneElse, !controller.destination.isSomeoneElse {
                        Text("This is only about finishing the payment now. Do not pay these recipients again before the history shows that the original payment did not go through.")
                            .font(.caption)
                            .foregroundColor(.secondary)
                    }
                    // Without
                    // this the only way to clear a `.failed`
                    // controller from a pushed progress view was to
                    // relaunch the app — the `Pending Platform
                    // Funding` row's `.swipeActions` doesn't fire
                    // outside a List, so neither surface had a
                    // working dismissal.
                    // Only a failure that releases its slot
                    // (`PaymentFailure.holdsSlot`) offers Dismiss: one that
                    // may have left or holds a lock keeps the controller, so
                    // a fresh lock is never funded for this recipient (the
                    // coordinator refuses the same dismissal). Leaving the
                    // screen keeps it in the pending list.
                    if !failure.holdsSlot {
                        Button {
                            walletManager.addressFundFromAssetLockCoordinator.dismiss(controller)
                            dismiss()
                        } label: {
                            Text("Dismiss")
                                .frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.bordered)
                        .padding(.top, 4)
                    }
                    // A hold without a lock to resume
                    // (`PaymentFailure.releasableAfterReconciliation`) is
                    // released only once the user confirmed the original
                    // payment in the history.
                    if failure.releasableAfterReconciliation {
                        Button {
                            confirmingRelease = true
                        } label: {
                            Text("Payment checked in history — release")
                                .frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.bordered)
                        .padding(.top, 4)
                        .confirmationDialog(
                            "Release only after the transaction history shows this payment as completed or failed. A new payment for this slot may otherwise pay twice.",
                            isPresented: $confirmingRelease,
                            titleVisibility: .visible
                        ) {
                            Button("Release", role: .destructive) {
                                walletManager.addressFundFromAssetLockCoordinator.release(controller)
                                dismiss()
                            }
                        }
                    }
                }
            }
        case .refundFailed(let failure):
            refundFailedSection(failure)
        case .idle, .inFlight:
            EmptyView()
        }
    }

    private func refundFailedSection(_ failure: RefundFailure) -> some View {
        Section {
            VStack(alignment: .leading, spacing: 8) {
                Label(failure.title, systemImage: "xmark.octagon.fill")
                    .foregroundColor(.red)
                    .font(.headline)
                Text(failure.message)
                    .font(.callout)
                    .foregroundColor(.primary)
                    .textSelection(.enabled)
                    .accessibilityIdentifier("fundPlatformAddress.refundFailure")
                // A refund is a funding too: none starts beside a rebuild of
                // the SDK.
                let refusal = AppState.fundingRefusal(isRebuildingSdk: platformState.isRebuildingSdk)
                if let refusal {
                    Text(refusal)
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
                Button {
                    walletManager.addressFundFromAssetLockCoordinator.retryRefund(controller)
                } label: {
                    Text("Try Again")
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .disabled(refusal != nil)
                .accessibilityIdentifier("fundPlatformAddress.retryRefund")
                if controller.isDismissible {
                    Button {
                        walletManager.addressFundFromAssetLockCoordinator.dismiss(controller)
                        dismiss()
                    } label: {
                        Text("Dismiss")
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.bordered)
                }
            }
        }
    }

    private func formatCredits(_ credits: UInt64) -> String {
        // 1e11 credits per DASH — same divisor used by
        // `CreateIdentityView` for Platform-side amounts.
        let dash = Double(credits) / 100_000_000_000.0
        return String(format: "%.6f DASH (credits)", dash)
    }
}
