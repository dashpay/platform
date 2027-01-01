import SwiftData
import SwiftUI
import SwiftDashSDK

/// The identity asset locks Rust lists as unfinished, on the Identities tab:
/// "Resumable Registrations", "Unfinished Top-Ups", and what the last check
/// with Platform could not tell. Shows nothing while there are none.
struct UnfinishedAssetLocksList: View {
    typealias Row = UnfinishedAssetLocksModel.Row

    @ObservedObject var model: UnfinishedAssetLocksModel
    /// Observed because a registration this app runs is left out here.
    @ObservedObject var registrations: RegistrationCoordinator
    @ObservedObject var topUps: IdentityTopUpCoordinator
    let walletLabel: (Data) -> String
    let identityLabel: (Data) -> String
    /// Takes the row's lock further, as its action says.
    let onContinue: (Row) -> Void
    /// Gives up the row's lock, which Rust leaves unsent as too small.
    let onGiveUp: (Row) async throws -> Void

    var body: some View {
        let sections = UnfinishedAssetLocksModel.sections(
            of: model.rows,
            runningRegistrations: registrations.runningSlots,
            resumedLocks: registrations.resumedLocks
        )
        if !sections.registrations.isEmpty {
            Section("Resumable Registrations (\(sections.registrations.count))") {
                ForEach(sections.registrations) { row($0) }
            }
        }
        if !sections.topUps.isEmpty {
            Section("Unfinished Top-Ups (\(sections.topUps.count))") {
                ForEach(sections.topUps) { row($0) }
            }
        }
        UnfinishedAssetLocksNotes(
            isListed: sections != .init(),
            isChecking: model.isChecking,
            unanswered: model.unanswered,
            errors: [model.readError, model.checkError].compactMap { $0 }
        )
    }

    private func row(_ row: Row) -> some View {
        UnfinishedAssetLockRow(
            row: row,
            walletLabel: walletLabel(row.walletId),
            explanation: UnfinishedAssetLockRow.explanation(row.lock, identityLabel: identityLabel),
            isRunning: topUps.isRunning(row),
            onContinue: { onContinue(row) },
            onGiveUp: { try await onGiveUp(row) }
        )
    }
}

/// One unfinished lock: what it is, what it is for, and the button that takes
/// it further, when anything does.
struct UnfinishedAssetLockRow: View {
    let row: UnfinishedAssetLocksModel.Row
    let walletLabel: String
    let explanation: String
    let isRunning: Bool
    let onContinue: () -> Void
    let onGiveUp: () async throws -> Void

    @State private var asksToGiveUp = false
    @State private var isGivingUp = false
    @State private var giveUpError: String?

    private var outPointHex: String { row.lock.outPoint.outPointHex }

    var body: some View {
        HStack(alignment: .top) {
            VStack(alignment: .leading, spacing: 4) {
                Text("Asset Lock \(PersistentAssetLock.shortOutPointDisplay(outPointHex))")
                    .font(.body)
                    .lineLimit(1)
                    .accessibilityIdentifier("unfinishedLocks.row.\(outPointHex)")
                Text(Self.summary(row.lock))
                    .font(.caption)
                    .foregroundColor(.secondary)
                Text(explanation)
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .accessibilityIdentifier("unfinishedLocks.explanation.\(outPointHex)")
                if let stuckReason = row.stuckReason {
                    Text(Self.text(for: stuckReason))
                        .font(.caption)
                        .foregroundColor(.orange)
                        .accessibilityIdentifier("unfinishedLocks.stuckReason.\(outPointHex)")
                }
                if Self.canBeGivenUp(row) { giveUpButton }
                // Also once the action is gone: Rust refuses it when the lock
                // went further meanwhile.
                if let giveUpError {
                    Text(giveUpError)
                        .font(.caption)
                        .foregroundColor(.red)
                        .accessibilityIdentifier("unfinishedLocks.giveUpError.\(outPointHex)")
                }
                Text(walletLabel)
                    .font(.caption2)
                    .foregroundColor(.secondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 8)
            trailing
        }
        .padding(.vertical, 2)
    }

    @ViewBuilder
    private var trailing: some View {
        if isRunning {
            ProgressView()
                .controlSize(.small)
                .accessibilityLabel("Top-up in progress")
                .accessibilityIdentifier("unfinishedLocks.running.\(outPointHex)")
        } else if let button = Self.button(for: row.lock.action) {
            Button(action: onContinue) {
                Label(button.title, systemImage: button.systemImage)
                    .labelStyle(.titleAndIcon)
                    .font(.callout)
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
            .accessibilityIdentifier("unfinishedLocks.\(button.identifier).\(outPointHex)")
        }
    }

    /// Asks first, with what it means: Rust leaves the decision to the user.
    private var giveUpButton: some View {
        Button("Take Coins Back", role: .destructive) { asksToGiveUp = true }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .disabled(isGivingUp)
            .accessibilityIdentifier("unfinishedLocks.giveUp.\(outPointHex)")
            .confirmationDialog(
                "Give up this asset lock?", isPresented: $asksToGiveUp, titleVisibility: .visible
            ) {
                Button("Take Coins Back", role: .destructive, action: giveUp)
                    .accessibilityIdentifier("unfinishedLocks.confirmGiveUp.\(outPointHex)")
                Button("Cancel", role: .cancel) {}
            } message: {
                Text(Self.giveUpConsequence)
            }
    }

    private func giveUp() {
        isGivingUp = true
        giveUpError = nil
        Task {
            do {
                try await onGiveUp()
            } catch {
                giveUpError = error.localizedDescription
            }
            isGivingUp = false
        }
    }

    /// Whether Rust keeps the lock's coins for it but does not send it.
    nonisolated static func canBeGivenUp(_ row: UnfinishedAssetLocksModel.Row) -> Bool {
        row.stuckReason == .belowMinimum
    }

    nonisolated static let giveUpConsequence =
        "The registration it was made for is given up, and it holds its coins no longer. "
        + "A coin that is locked for another reason stays locked. "
        + "If it reached the network after all, the network refuses a payment made with the same coins."

    /// The lock's amount and status.
    nonisolated static func summary(_ lock: UnfinishedAssetLock) -> String {
        let dash = LowerBoundDashText.dash(Decimal(lock.amountDuffs) / 100_000_000)
        let status = PersistentAssetLock.statusLabel(statusRaw: Int(lock.status.rawValue))
        return "\(dash) DASH · \(status)"
    }

    struct ContinueButton: Equatable {
        let title: String
        let systemImage: String
        let identifier: String
    }

    /// The button of Rust's action, `nil` when nothing takes the lock
    /// further.
    nonisolated static func button(for action: UnfinishedAssetLock.Action) -> ContinueButton? {
        switch action {
        case .registerIdentity, .topUpIdentity:
            return .init(title: "Resume", systemImage: "arrow.clockwise", identifier: "resume")
        case .loadIdentity:
            return .init(title: "Re-scan", systemImage: "magnifyingglass", identifier: "rescan")
        case .assignRecipient:
            return .init(title: "Assign", systemImage: "person.badge.plus", identifier: "assign")
        case .registrationSlotTaken:
            return nil
        }
    }

    /// What the lock is for, and that it may be used already when it was
    /// found on the chain and no read has said yet.
    nonisolated static func explanation(
        _ lock: UnfinishedAssetLock,
        identityLabel: (Data) -> String
    ) -> String {
        let purpose = purpose(lock.action, identityLabel: identityLabel)
        guard lock.status == .recoveredFromChain else { return purpose }
        return purpose + " Found on the chain: Platform may already have used it."
    }

    /// Why the lock's transaction is not final yet, and what happens next.
    nonisolated static func text(for reason: AssetLockStuckReason) -> String {
        switch reason {
        case .notConnected:
            return "Waiting for a connection to the Core network. The app sends it as soon as there is one."
        case .inputContested:
            return "Another confirmed transaction spent one of its coins, so it may never confirm. "
                + "The app keeps checking."
        case .tooManyInputs:
            return "It spends more inputs than Platform accepts, so it cannot be sent."
        case .sendUnconfirmed:
            return "It could not be sent again, and it is not known whether it reached the network before. "
                + "The app keeps trying."
        case .notCredited:
            return "Platform would not credit it, so the app does not send it by itself."
        case .other:
            return "The last attempt to finish it failed. The app keeps trying."
        case .belowMinimum:
            return "It holds less than a new identity needs now, so the app does not send it. "
                + "You can take its coins back."
        }
    }

    private nonisolated static func purpose(
        _ action: UnfinishedAssetLock.Action,
        identityLabel: (Data) -> String
    ) -> String {
        switch action {
        case .registerIdentity(let identityIndex):
            return "Registers the identity at slot #\(identityIndex)."
        case .registrationSlotTaken(let identityIndex):
            return "Cannot be resumed: slot #\(identityIndex), which this lock registers, already holds "
                + "another identity."
        case .topUpIdentity(let identityId):
            return "Tops up \(identityLabel(identityId))."
        case .loadIdentity(let identityIndex):
            return "Tops up the identity at slot #\(identityIndex), which is not on this device. "
                + "Re-scan for identities to load it, then resume."
        case .assignRecipient:
            return "Records no identity. Choose the one it tops up."
        }
    }
}

/// What the user should know about the rows above: that Platform is still
/// being asked, or gave no answer, so a listed lock may be used already.
struct UnfinishedAssetLocksNotes: View {
    let isListed: Bool
    let isChecking: Bool
    let unanswered: UnfinishedAssetLocksRefresh
    let errors: [String]

    var body: some View {
        let notes = isListed && !isChecking ? Self.notes(for: unanswered) : []
        if (isListed && isChecking) || !notes.isEmpty || !errors.isEmpty {
            Section {
                if isListed && isChecking {
                    HStack(spacing: 8) {
                        ProgressView().controlSize(.small)
                        Text("Asking Platform which of these asset locks are already used…")
                    }
                    .accessibilityElement(children: .combine)
                    .accessibilityIdentifier("unfinishedLocks.checking")
                }
                ForEach(notes, id: \.self) { note in
                    Text(note).accessibilityIdentifier("unfinishedLocks.unanswered")
                }
                ForEach(errors, id: \.self) { error in
                    Text("The unfinished asset locks could not be read or checked: \(error)")
                        .foregroundColor(.red)
                        .accessibilityIdentifier("unfinishedLocks.error")
                }
            }
            .font(.footnote)
            .foregroundColor(.secondary)
        }
    }

    nonisolated static func notes(for unanswered: UnfinishedAssetLocksRefresh) -> [String] {
        var notes: [String] = []
        if unanswered.readFailed > 0 {
            notes.append(
                "Platform did not answer for \(unanswered.readFailed) of the asset locks, so a listed one "
                    + "may be used already. Pull to refresh to ask again."
            )
        }
        if unanswered.notServed > 0 {
            notes.append(
                "This network cannot tell yet whether an asset lock is used (\(unanswered.notServed) not "
                    + "checked), so a listed one may be used already. Resuming a used lock pays nothing twice."
            )
        }
        return notes
    }
}

/// Keeps the list of unfinished locks current, and shows how a resumed top-up
/// ended. Put on the list itself, which is there while it has no such lock.
///
/// The stored lock and identity rows are used for one thing: that they
/// changed. The model then asks Rust again.
struct UnfinishedAssetLocksUpdates: ViewModifier {
    @ObservedObject var registrations: RegistrationCoordinator
    @ObservedObject var topUps: IdentityTopUpCoordinator
    @ObservedObject var model: UnfinishedAssetLocksModel
    let wallets: [ManagedPlatformWallet]
    let identityIds: [Data]
    let identityLabel: (Data) -> String
    @Query private var storedLocks: [PersistentAssetLock]

    /// The model is per manager, so another one means another network, whose
    /// wallets can have the same ids.
    private struct Scope: Equatable {
        let model: ObjectIdentifier
        let walletIds: [Data]
    }

    private struct ProofWait: Equatable {
        let scope: Scope
        let isWaiting: Bool
    }

    private struct StoredState: Equatable {
        struct Lock: Equatable {
            let statusRaw: Int
            /// Recorded by the first resume of a lock rebuilt from the chain.
            /// Another such lock is offered another slot from then on.
            let identityIndexRaw: Int32
        }

        let locks: [String: Lock]
        let identityIds: [Data]
    }

    func body(content: Content) -> some View {
        content
            .task(id: scope) {
                await model.refresh(from: wallets)
            }
            // The reason a lock is stuck lives in Rust's memory only, so
            // nothing stored changes with it.
            .task(id: ProofWait(scope: scope, isWaiting: model.isWaitingForProofs)) {
                while model.isWaitingForProofs, (try? await Task.sleep(for: .seconds(5))) != nil {
                    await model.reload(from: wallets)
                }
            }
            .onChange(of: storedState) { _, _ in
                Task { await model.reload(from: wallets) }
            }
            // A flow that ended may have learned that its lock is used. Watched
            // apart, so one that starts at the same moment does not hide it.
            // One that starts takes its slot from the locks rebuilt from the
            // chain, which Rust then offers another.
            .onChange(of: registrations.runningSlots) { before, now in
                let hasEnded = !before.isSubset(of: now)
                Task {
                    if hasEnded {
                        await model.refresh(from: wallets)
                    } else {
                        await model.reload(from: wallets)
                    }
                }
            }
            .onChange(of: topUps.endedCount) { _, _ in
                Task { await model.refresh(from: wallets) }
            }
            .alert(item: outcome) { outcome in
                Alert(
                    title: Text(Self.title(of: outcome)),
                    message: Text(Self.message(of: outcome, identityLabel: identityLabel)),
                    dismissButton: .default(Text("OK"))
                )
            }
    }

    private var scope: Scope {
        Scope(model: ObjectIdentifier(model), walletIds: wallets.map(\.walletId))
    }

    private var storedState: StoredState {
        StoredState(
            locks: Dictionary(
                storedLocks.map {
                    ($0.outPointHex, .init(statusRaw: $0.statusRaw, identityIndexRaw: $0.identityIndexRaw))
                },
                uniquingKeysWith: { first, _ in first }
            ),
            identityIds: identityIds
        )
    }

    /// The oldest result the user has not seen.
    private var outcome: Binding<IdentityTopUpCoordinator.Outcome?> {
        let shown = topUps.outcomes.first
        return Binding(
            get: { shown },
            set: { if $0 == nil, let shown { topUps.acknowledge(shown.id) } }
        )
    }

    nonisolated static func title(of outcome: IdentityTopUpCoordinator.Outcome) -> String {
        switch outcome.result {
        case .toppedUp: return "Top-up finished"
        case .failed(let failure): return failure.title
        }
    }

    nonisolated static func message(
        of outcome: IdentityTopUpCoordinator.Outcome,
        identityLabel: (Data) -> String
    ) -> String {
        switch outcome.result {
        case .toppedUp(let result):
            return "\(identityLabel(result.identityId)) now has "
                + "\(SendViewModel.formatCredits(result.newBalance))."
        case .failed(let failure) where failure.holdsSlot:
            return failure.message + " The lock itself pays only once: if it is still listed after the "
                + "check with Platform, you can resume it again."
        case .failed(let failure):
            return failure.message
        }
    }
}
