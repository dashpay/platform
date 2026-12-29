import SwiftUI
import SwiftDashSDK

/// The warning in place of a registration or top-up Rust refused beside
/// unfinished asset locks: each lock with its amount, status and outpoint, a
/// Resume for the ones a resume takes further, and "Pay anyway", which is
/// there whatever the locks can do, also after a resume that failed.
struct UnfinishedLockWarningView: View {
    typealias Row = UnfinishedAssetLocksModel.Row

    /// What the user can do where the warning is shown.
    struct Actions {
        /// Takes the row's lock further through the app's resume.
        let resume: (Row) -> Void
        /// Acknowledges the locks and starts the payment again. Takes the
        /// outpoints the warning showed as finished when the user tapped.
        let payAnyway: (_ shownAsFinished: Set<String>) async throws -> Void
    }

    let refusal: UnfinishedLockRefusal
    let manager: PlatformWalletManager
    let identityLabel: (Data) -> String
    /// `nil` where the refused payment can only be looked at, because the form
    /// that asked for it is gone.
    let actions: Actions?

    @ObservedObject private var model: UnfinishedAssetLocksModel
    @ObservedObject private var registrations: RegistrationCoordinator
    @ObservedObject private var topUps: IdentityTopUpCoordinator
    @State private var hasRead = false
    @State private var isPaying = false
    @State private var payError: String?

    init(
        refusal: UnfinishedLockRefusal,
        manager: PlatformWalletManager,
        identityLabel: @escaping (Data) -> String = shortIdentityId,
        actions: Actions?
    ) {
        self.refusal = refusal
        self.manager = manager
        self.identityLabel = identityLabel
        self.actions = actions
        model = manager.unfinishedAssetLocks
        registrations = manager.registrationCoordinator
        topUps = manager.identityTopUpCoordinator
    }

    /// A flow of the app that ended may have finished one of the locks.
    private struct ReadScope: Equatable {
        let refusal: UnfinishedLockRefusal
        let runningSlots: Set<RegistrationCoordinator.SlotKey>
        let endedTopUps: Int
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Label(
                UnfinishedLockWarning.title(for: refusal, finished: allFinished),
                systemImage: "exclamationmark.triangle.fill"
            )
            .foregroundColor(.orange)
            .font(.headline)
            .accessibilityIdentifier("unfinishedWarning.title")
            Text(UnfinishedLockWarning.consequence(finished: allFinished))
                .font(.callout)
                .accessibilityIdentifier("unfinishedWarning.consequence")
            locks
            if let actions {
                payAnywayButton(actions)
            } else {
                Text(UnfinishedLockWarning.guidance(finished: allFinished))
                    .font(.callout)
                    .accessibilityIdentifier("unfinishedWarning.guidance")
            }
        }
        .padding(.vertical, 4)
        .task(
            id: ReadScope(
                refusal: refusal,
                runningSlots: registrations.runningSlots,
                endedTopUps: topUps.endedCount
            )
        ) {
            await model.reload(from: manager.walletsInFixedOrder)
            hasRead = true
        }
    }

    @ViewBuilder
    private var locks: some View {
        if hasRead {
            ForEach(warnings) { lock($0) }
            if let readError = model.readError {
                Text("The unfinished asset locks could not be read: \(readError)")
                    .font(.footnote)
                    .foregroundColor(.red)
            }
        } else {
            ProgressView().controlSize(.small)
        }
    }

    /// Before the first read no lock has a row, which says nothing yet.
    private var allFinished: Bool { hasRead && UnfinishedLockWarning.allFinished(warnings) }

    private var warnings: [UnfinishedLockWarning] {
        UnfinishedLockWarning.warnings(
            for: refusal, rows: model.rows, readFailed: model.readError != nil
        ) { row in
            topUps.isRunning(row)
                || UnfinishedAssetLocksModel.isRunning(
                    row,
                    runningRegistrations: registrations.runningSlots,
                    resumedLocks: registrations.resumedLocks
                )
        }
    }

    private func lock(_ warning: UnfinishedLockWarning) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            if let row = warning.row {
                Text(UnfinishedAssetLockRow.summary(row.lock))
                    .font(.body)
                    .accessibilityIdentifier("unfinishedWarning.summary.\(warning.outPoint)")
            }
            Text(warning.outPoint)
                .font(.system(.caption2, design: .monospaced))
                .foregroundColor(.secondary)
                .textSelection(.enabled)
                .accessibilityIdentifier("unfinishedWarning.outPoint.\(warning.outPoint)")
            Text(warning.explanation(identityLabel: identityLabel))
                .font(.caption)
                .foregroundColor(.secondary)
                .accessibilityIdentifier("unfinishedWarning.explanation.\(warning.outPoint)")
            if warning.step == .resume, let row = warning.row, let actions {
                Button {
                    actions.resume(row)
                } label: {
                    Label("Resume", systemImage: "arrow.clockwise")
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .disabled(isPaying)
                .accessibilityIdentifier("unfinishedWarning.resume.\(warning.outPoint)")
            }
        }
    }

    @ViewBuilder
    private func payAnywayButton(_ actions: Actions) -> some View {
        let shownAsFinished = Set(warnings.filter(\.saysFinished).map(\.outPoint))
        Button {
            isPaying = true
            payError = nil
            Task {
                defer { isPaying = false }
                do {
                    try await actions.payAnyway(shownAsFinished)
                } catch {
                    payError = error.localizedDescription
                    // The wallet may have settled a lock in the background
                    // since the last read. The next tap is about what the
                    // warning shows then.
                    await model.reload(from: manager.walletsInFixedOrder)
                }
            }
        } label: {
            Text("Pay anyway").frame(maxWidth: .infinity)
        }
        .buttonStyle(.bordered)
        .tint(.orange)
        // The user agrees to what the warning shows, so not before it does.
        .disabled(isPaying || !hasRead)
        .accessibilityIdentifier("unfinishedWarning.payAnyway")
        if let payError {
            Text("No new payment was made: \(payError)")
                .font(.footnote)
                .foregroundColor(.red)
                .accessibilityIdentifier("unfinishedWarning.error")
        }
    }
}
