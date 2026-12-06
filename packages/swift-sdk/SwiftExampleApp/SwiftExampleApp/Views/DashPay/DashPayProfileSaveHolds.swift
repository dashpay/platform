import Foundation

/// Holds an identity's DashPay profile editor while a save runs and after
/// one that may have gone through (`PaymentFailure.holdsSubmission`):
/// another Save would pay for a second replacement (or create). Every editor
/// reads this one store, whichever screen opened it, and keeps Save off with
/// the hold's message, also when the editor that saved was swiped away.
///
/// Released once a DashPay sync pass that started after the save has
/// completed (`DashPaySyncPassGate`), which fetched the published profile;
/// `releases` then changes, so a screen reads the profile again before the
/// next edit starts from it. ← Kotlin app `ProfileSaveHolds`.
@MainActor
final class DashPayProfileSaveHolds: ObservableObject {
    static let shared = DashPayProfileSaveHolds()

    @Published private(set) var messages: [Data: String] = [:]
    /// Changes on every release.
    @Published private(set) var releases = 0
    private var watchers: [Data: Task<Void, Never>] = [:]
    /// The current hold of each identity, so a late `finish` drops nothing newer.
    private var tokens: [Data: UUID] = [:]

    static let runningMessage =
        "A profile save is running. Wait for its result before saving again."

    func message(for identityId: Data) -> String? { messages[identityId] }

    /// Hold `identityId` while its paid save runs; pass the result to `finish`
    /// or replace it with `hold`.
    func begin(_ identityId: Data) -> UUID {
        watchers[identityId]?.cancel()
        watchers[identityId] = nil
        let token = UUID()
        tokens[identityId] = token
        messages[identityId] = Self.runningMessage
        return token
    }

    /// Drop the hold `begin` returned `token` for (the save succeeded or
    /// sent nothing), unless a newer hold replaced it.
    func finish(_ identityId: Data, _ token: UUID) {
        guard tokens[identityId] == token else { return }
        tokens[identityId] = nil
        messages[identityId] = nil
    }

    /// Hold `identityId` with `message` until `readLastSync` (the manager's
    /// last completed pass time, nil when the read failed) shows a pass that
    /// started after this call has completed.
    func hold(
        _ identityId: Data,
        message: String,
        intervalNanoseconds: UInt64 = 2_000_000_000,
        readLastSync: @escaping @MainActor () -> UInt64?
    ) {
        messages[identityId] = message
        let token = UUID()
        tokens[identityId] = token
        watchers[identityId]?.cancel()
        // The baseline is read now, at the save, not when the task runs.
        var gate = DashPaySyncPassGate()
        _ = gate.observe(readLastSync())
        watchers[identityId] = Task { [weak self] in
            while !gate.observe(readLastSync()) {
                try? await Task.sleep(nanoseconds: intervalNanoseconds)
                if Task.isCancelled { return }
            }
            guard let self, self.tokens[identityId] == token else { return }
            self.tokens[identityId] = nil
            self.messages[identityId] = nil
            self.watchers[identityId] = nil
            self.releases += 1
        }
    }
}

/// Whether a DashPay sync pass that started after the first observation has
/// completed. Fed the manager's last completed pass time: the first value is
/// the baseline, and each change to a new nonzero value is one more pass. The
/// first may be the pass already running at the baseline, so the second is
/// the first that surely started after it. Compared for change, not order;
/// nil (a failed read) is ignored and never the baseline. Once passed it
/// stays passed. ← Kotlin app `OwnProfileCheckGate`.
struct DashPaySyncPassGate {
    private var lastSeen: UInt64?
    private var changes = 0

    mutating func observe(_ lastSyncUnixSeconds: UInt64?) -> Bool {
        if let value = lastSyncUnixSeconds {
            if let seen = lastSeen {
                if value != 0, value != seen {
                    lastSeen = value
                    changes += 1
                }
            } else {
                lastSeen = value
            }
        }
        return changes >= 2
    }
}
