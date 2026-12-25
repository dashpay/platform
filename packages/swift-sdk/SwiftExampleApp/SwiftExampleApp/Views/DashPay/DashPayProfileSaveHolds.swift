import Combine
import Foundation

/// Holds an identity's DashPay profile editor while a save runs and after
/// one that may have gone through (`PaymentFailure.holdsSubmission`):
/// another Save would pay for a second replacement (or create). Every editor
/// reads this one store, whichever screen opened it, and keeps Save off with
/// the hold's message, also when the editor that saved was swiped away.
///
/// A save reserves its identity before its first suspension and is refused
/// while any hold exists. The reservation is released when the paid call
/// succeeded or sent nothing; that identity's `releases(for:)` then changes,
/// so screens read the profile again and an editor seeded before it closes.
/// After a save that may have gone through, the hold stays until the app
/// restarts: only an identity-scoped wallet check could settle it (#6187).
/// ← Kotlin app `ProfileSaveHolds`.
@MainActor
final class DashPayProfileSaveHolds: ObservableObject {
    static let shared = DashPayProfileSaveHolds()

    @Published private(set) var messages: [Data: String] = [:]
    /// Release count per identity: changes on each release of that identity.
    @Published private(set) var releaseCounts: [Data: Int] = [:]
    /// The reservation of each identity, so a late `finish` drops nothing newer.
    private var tokens: [Data: UUID] = [:]

    static let runningMessage =
        "A profile save is running. Wait for its result before saving again."
    static let heldUntilRestart =
        "Editing this profile stays off until the app restarts."

    func message(for identityId: Data) -> String? { messages[identityId] }

    /// How often `identityId`'s reservation was released; 0 for none (or nil).
    func releases(for identityId: Data?) -> Int {
        identityId.flatMap { releaseCounts[$0] } ?? 0
    }

    /// Reserve `identityId` for a save; nil while it holds any hold. Pass the
    /// token to `finish` or `holdUntilRestart`.
    func reserve(_ identityId: Data) -> UUID? {
        guard messages[identityId] == nil else { return nil }
        let token = UUID()
        tokens[identityId] = token
        messages[identityId] = Self.runningMessage
        return token
    }

    /// Drop the reservation `token` (the save succeeded or sent nothing),
    /// unless it is no longer held.
    func finish(_ identityId: Data, _ token: UUID) {
        guard tokens[identityId] == token else { return }
        tokens[identityId] = nil
        messages[identityId] = nil
        releaseCounts[identityId, default: 0] += 1
    }

    /// Keep the reservation `token` held with `message` until the app
    /// restarts; nothing if it is no longer held.
    func holdUntilRestart(_ identityId: Data, _ token: UUID, message: String) {
        guard tokens[identityId] == token else { return }
        tokens[identityId] = nil
        messages[identityId] = "\(message)\n\(Self.heldUntilRestart)"
    }
}
