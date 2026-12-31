import SwiftDashSDK
import SwiftUI

/// What an unsettled request to a contact is, for the text about it alone
/// (`unsettledContactRequest`). That there is one is the word of
/// `latestContactRequests`.
enum UnsettledContactRequest: Equatable {
    /// A `contactRequest` whose outcome is not proved yet
    case publicRequest
    /// A `privateContactRequest` that is paid for or on its way
    case olderPrivate
    case throughKeyExchange
    /// The wallet did not say which
    case notNamed
}

/// How the requests between an identity and a contact stand, by the wallet's answer
/// (`PlatformWalletManager.latestContactRequests`). Every control that sends to the
/// contact, and the sentence beside it, follows this and what runs now
/// (`ContactRequestActivity`). The app holds a contact for no other reason.
enum ContactStanding: Equatable {
    /// The wallet was not asked since the last attempt for the contact began or ended.
    case notAsked
    /// It could not say.
    case unknown
    /// It has to restore its private payments first, and the text says how that goes.
    case restoring(String)
    /// A request to the contact, of any kind, is on its way or may still arrive.
    case unsettled(UnsettledContactRequest)
    /// Nothing is on its way as far as the wallet has read, and it has not read every
    /// request between the two.
    case notReadYet
    /// Nothing is on its way, and everything is read.
    case settled(LatestContactRequests)

    /// `latest`: the wallet's answer, nil when it could not say. `restoring`: what to say
    /// while its private payments are not restored. That comes first: it can be newer than
    /// the answer, which then does not know of payments that may still arrive.
    /// `unsettled` is asked only where it words the text.
    init(
        _ latest: LatestContactRequests?, restoring: String?, unsettled: () -> UnsettledContactRequest
    ) {
        if let restoring {
            self = .restoring(restoring)
        } else if let latest {
            self = latest.isSettled
                ? .settled(latest) : latest.rotation == .notReadYet ? .notReadYet : .unsettled(unsettled())
        } else {
            self = .unknown
        }
    }

    /// Whether a first request, or a reply, may be offered. Also where the wallet has not
    /// read everything yet: each of them reads the requests first and is refused where
    /// something is left that matters, and the older kinds do not need every read.
    var offersSubmission: Bool {
        switch self {
        case .settled, .notReadYet: return true
        case .notAsked, .unknown, .restoring, .unsettled: return false
        }
    }

    /// Whether another request may follow the latest one.
    var offersRotation: Bool {
        if case .settled(let latest) = self { return latest.rotation == .possible }
        return false
    }

    /// Whether the text of `wait` says all there is about an earlier request. What the
    /// last attempt was told of one adds nothing then.
    var speaksForEarlierRequest: Bool {
        switch self {
        case .restoring, .unsettled: return true
        case .notAsked, .unknown, .notReadYet, .settled: return false
        }
    }

    var isUnsettled: Bool {
        if case .unsettled = self { return true }
        return false
    }

    /// Whether the wallet has a request of the identity to the contact.
    var hasOurRequest: Bool {
        if case .settled(let latest) = self { return latest.sent != .none }
        return false
    }

    /// What the contact waits for, nil where nothing stands in the way of a request.
    var wait: ContactRequestWait? {
        switch self {
        case .notAsked, .settled, .notReadYet:
            return nil
        case .unknown:
            return ContactRequestWait(text: Self.unknownMessage, control: .syncPrivate)
        case .restoring(let text):
            return ContactRequestWait(text: text, control: nil)
        case .unsettled(.publicRequest):
            return ContactRequestWait(
                text: ContactRequestSubmissionOutcome.publicRequestUnconfirmedMessage, control: .checkPublic)
        case .unsettled(.olderPrivate):
            return ContactRequestWait(
                text: ContactRequestSubmissionOutcome.privateRequestPendingMessage, control: .syncPrivate)
        case .unsettled(.throughKeyExchange):
            return ContactRequestWait(
                text: ContactRequestSubmissionOutcome.keyExchangeRequestPendingMessage, control: .syncPrivate)
        case .unsettled(.notNamed):
            return ContactRequestWait(text: Self.unsettledMessage, control: .syncPrivate)
        }
    }

    static let unknownMessage = "Could not read whether a private request to "
        + "this contact is pending. Sync private requests to check again."

    static let notReadYetMessage = "The wallet has not read all requests to this contact yet. Sync private "
        + "requests first."

    /// Said where nobody tapped anything yet.
    static let hasOurRequestMessage = "This contact already has a request from you."

    static let unsettledMessage = "An earlier request to this contact is not settled yet. Sync private "
        + "requests to check."
}

/// What a contact waits for, in words, and what the user can do about it.
struct ContactRequestWait: Equatable {
    /// How the sync is named. Each is the same one, which runs all that can settle a
    /// request (`refreshContactRequests`).
    enum Control {
        /// Beside a public request that awaits its outcome
        case checkPublic
        case syncPrivate

        var title: String {
            switch self {
            case .checkPublic: return "Check again"
            case .syncPrivate: return "Sync private requests"
            }
        }
    }

    let text: String
    /// Nil where no sync settles it: private payments that are being restored.
    let control: Control?
    /// Nil where nothing is on its way as far as the wallet knows.
    var mark: FailureMark? = .unsettled
}

extension LatestContactRequests {
    /// Whether nothing from the identity to the contact, of any kind, is on its way, and
    /// every request between the two is read. The wallet gives these three answers only
    /// then (`KeyExchangeRotationReadiness`).
    var isSettled: Bool {
        switch rotation {
        case .possible, .nothingToFollow, .referencesUsedUp: return true
        case .earlierUnsettled, .notReadYet: return false
        }
    }
}

/// How far the wallet's private payments are restored, as last read.
struct PrivatePaymentsStanding: Equatable {
    var readiness: PrivateContactReadiness?
    /// Why the last restoration failed, nil when none did.
    var restoreFailure: String?
    /// Why the shielded store could not be opened, nil when it is open.
    var storeFailure: String?

    /// What to say while they are not restored. The wallet's readiness decides. Where it could
    /// not be read, a store that did not open says as much.
    var restoringText: String? {
        guard !(readiness?.privatePaymentsRestored ?? (storeFailure == nil)) else { return nil }
        return ContactRequestSubmissionOutcome.restoringMessage(
            restoreFailure: restoreFailure, shieldedStoreFailure: storeFailure)
    }
}

/// What the wallet answers about the contacts of one screen. A question that comes
/// while one runs is asked once that ended: the wallet may wait for its shielded store,
/// which a scan can hold, and syncs end every few seconds.
@MainActor
final class ContactRequestAnswers: ObservableObject {
    /// The wallet's calls, apart from the screen so that tests can answer them.
    struct Calls {
        /// Reads how far the private payments are restored, after what was read last.
        let payments: @MainActor (PrivatePaymentsStanding) -> PrivatePaymentsStanding
        /// Asks about contacts of one identity at once: an answer for each, in their order.
        let latest: @MainActor ([ContactRequestPair]) async throws -> [LatestContactRequests]
        /// Asked only about a contact with something unsettled.
        let unsettled: @MainActor (ContactRequestPair) -> UnsettledContactRequest
    }

    private struct Answer {
        /// Nil when the wallet could not say.
        let latest: LatestContactRequests?
        let unsettled: UnsettledContactRequest
        /// `ContactRequestActivity.moment` when it was asked.
        let moment: Int
    }

    @Published private var answers: [ContactRequestPair: Answer] = [:]
    /// The last answer that said something. How the requests went does not change by a
    /// question that failed.
    private var lastKnown: [ContactRequestPair: LatestContactRequests] = [:]
    @Published private(set) var payments = PrivatePaymentsStanding()

    private var isAsking = false
    private var next: (pairs: [ContactRequestPair], calls: Calls)?

    /// How the requests of `pair` stand. An answer from before the last attempt for them
    /// began or ended says nothing.
    func standing(of pair: ContactRequestPair, _ activity: ContactRequestActivity) -> ContactStanding {
        guard let answer = answers[pair], !activity.hasAttempt(for: pair, after: answer.moment) else {
            return .notAsked
        }
        return ContactStanding(answer.latest, restoring: payments.restoringText) { answer.unsettled }
    }

    /// Whether the wallet was asked about `pair`, whatever came since.
    func isAsked(about pair: ContactRequestPair) -> Bool { answers[pair] != nil }

    /// Whether a contact's page has a section for a rotation: this identity's latest
    /// request went through a key exchange, or the wallet could not say yet how the one it
    /// sent went. The section then says that.
    func showsRotation(of pair: ContactRequestPair, hasSentRequest: Bool) -> Bool {
        if let known = lastKnown[pair] { return known.sent == .throughKeyExchange }
        return hasSentRequest && isAsked(about: pair)
    }

    /// How the latest requests of `pair` went, also where a later question failed or an
    /// attempt began since. For what a page shows of the past, never for a control.
    func lastKnown(of pair: ContactRequestPair) -> LatestContactRequests? { lastKnown[pair] }

    /// Asks the wallet about `pairs`, contacts of one identity, and tells `activity` what it says.
    func ask(about pairs: [ContactRequestPair], _ activity: ContactRequestActivity, _ calls: Calls) async {
        next = (pairs, calls)
        guard !isAsking else { return }
        isAsking = true
        defer { isAsking = false }
        while let (pairs, calls) = next {
            next = nil
            if answers.keys.contains(where: { !pairs.contains($0) }) {
                answers = answers.filter { pairs.contains($0.key) }
            }
            guard !pairs.isEmpty else { continue }
            let now = calls.payments(payments)
            if now != payments { payments = now }
            await answer(pairs, activity, calls)
        }
    }

    private func answer(
        _ pairs: [ContactRequestPair], _ activity: ContactRequestActivity, _ calls: Calls
    ) async {
        let moment = activity.moment
        var latest: [LatestContactRequests] = []
        do {
            latest = try await calls.latest(pairs)
        } catch {
            // Also an answer this app does not know: never "possible"
            SDKLogger.error("The wallet did not say how the latest contact requests went: \(error)")
        }
        // One change for the screen
        var answers = answers
        for (index, pair) in pairs.enumerated() {
            let latest = latest.indices.contains(index) ? latest[index] : nil
            let isUnsettled = latest?.rotation == .earlierUnsettled
            answers[pair] = Answer(
                latest: latest, unsettled: isUnsettled ? calls.unsettled(pair) : .notNamed, moment: moment)
            guard let latest else { continue }
            lastKnown[pair] = latest
            if !activity.hasAttempt(for: pair, after: moment) { activity.settle(pair, by: latest) }
        }
        self.answers = answers
    }
}

/// Asks the wallet about `pairs`: when they change, when an attempt began or ended on
/// any screen, and whenever a sync ended that can settle a request, whoever started it.
private struct ContactRequestAsker: ViewModifier {
    let answers: ContactRequestAnswers
    let walletId: Data?
    let pairs: [ContactRequestPair]

    @ObservedObject private var activity = ContactRequestActivity.shared
    @EnvironmentObject private var walletManager: PlatformWalletManager
    /// Observed for its bind: binding the shielded account restores the wallet's private
    /// payments.
    @EnvironmentObject private var shieldedService: ShieldedService
    /// Read for why the shielded store could not be opened.
    @EnvironmentObject private var walletManagerStore: WalletManagerStore

    /// The questions asked by the timer since the private payments were last read
    /// restored (`PrivatePaymentsRecovery.recheckDelay`).
    @State private var rechecks = 0

    func body(content: Content) -> some View {
        content
            .onChange(of: pairs, initial: true) { _, _ in ask() }
            .onChange(of: activity.running) { _, _ in ask() }
            .onChange(of: activity.syncs) { _, _ in ask() }
            .onChange(of: walletManager.dashPaySyncIsSyncing) { _, syncing in if !syncing { ask() } }
            // Drops the record of a payment that was read back, and one that cannot land
            .onChange(of: shieldedService.isSyncing) { _, syncing in if !syncing { ask() } }
            // A quick pass ends before it shows as running
            .onChange(of: walletManager.lastShieldedSyncEvent?.syncUnixSeconds) { _, _ in ask() }
            .onChange(of: shieldedService.isBound) { _, _ in ask() }
            // A restoration that the wallet deferred behind a busy store completes later
            // and changes nothing that a view observes
            .task(id: rechecks) {
                guard rechecks > 0 else { return }
                let due = await PrivatePaymentsRecovery.waitForRecheck(
                    after: answers.payments.readiness, attempt: rechecks - 1,
                    sleep: { try await Task.sleep(for: $0) })
                if due { ask() }
            }
    }

    private func ask() {
        let pairs = pairs
        Task { @MainActor in
            await answers.ask(about: pairs, activity, calls)
            guard !pairs.isEmpty else { return }
            let readiness = answers.payments.readiness
            if PrivatePaymentsRecovery.recheckDelay(after: readiness, attempt: rechecks) != nil {
                rechecks += 1
            } else if readiness?.privatePaymentsRestored == true {
                rechecks = 0
            }
        }
    }

    private var calls: ContactRequestAnswers.Calls {
        let wallet = walletId.flatMap { walletManager.wallet(for: $0) }
        let identityId = pairs.first?.identityId
        return .init(
            payments: { [walletManager, walletManagerStore] last in
                guard let identityId else { return last }
                let read = PrivatePaymentsRecovery.refresh(
                    lastReadiness: last.readiness,
                    storeFailure: walletManagerStore.shieldedStoreFailure(of: walletManager),
                    readReadiness: { privateContactReadiness(wallet: wallet, identityId: identityId) },
                    configureAgain: { walletManagerStore.configureShieldedAgain(walletManager) })
                // A readiness that could not be read keeps what the last one said
                return PrivatePaymentsStanding(
                    readiness: read.readiness ?? last.readiness,
                    restoreFailure: read.readiness == nil ? last.restoreFailure : read.restoreFailure,
                    storeFailure: read.storeFailure)
            },
            latest: { [walletManager, walletId] in
                try await latestContactRequests(walletManager, walletId: walletId, of: $0)
            },
            unsettled: { unsettledContactRequest(wallet, of: $0) })
    }
}

extension View {
    /// Keeps `answers` about `pairs`, contacts of one identity of the wallet `walletId`.
    func asksWallet(
        about pairs: [ContactRequestPair], walletId: Data?, into answers: ContactRequestAnswers
    ) -> some View {
        modifier(ContactRequestAsker(answers: answers, walletId: walletId, pairs: pairs))
    }
}

/// How the requests of `pair` stand at this moment, for what is decided in the middle
/// of a send that has no screen of its contact.
@MainActor
func contactStandingNow(
    of pair: ContactRequestPair, wallet: ManagedPlatformWallet, _ walletManager: PlatformWalletManager
) async -> ContactStanding {
    let latest = try? await latestContactRequests(walletManager, walletId: wallet.walletId, of: [pair]).first
    let payments = privateContactReadiness(wallet: wallet, identityId: pair.identityId)
    let restoring = PrivatePaymentsStanding(
        readiness: payments.readiness, restoreFailure: payments.restoreFailure).restoringText
    return ContactStanding(latest, restoring: restoring) { unsettledContactRequest(wallet, of: pair) }
}

/// How the latest requests of each of `pairs`, contacts of one identity, went, as the
/// wallet has read them.
@MainActor
func latestContactRequests(
    _ walletManager: PlatformWalletManager, walletId: Data?, of pairs: [ContactRequestPair]
) async throws -> [LatestContactRequests] {
    guard let identityId = pairs.first?.identityId else { return [] }
    guard let walletId else { throw PlatformWalletError.walletOperation("No loaded wallet for the identity") }
    return try await walletManager.latestContactRequests(
        walletId: walletId, identityId: identityId, contactIds: pairs.map(\.contactId))
}

/// Which request the wallet waits for. It only words a text: a read that fails here
/// frees nothing.
@MainActor
func unsettledContactRequest(
    _ wallet: ManagedPlatformWallet?, of pair: ContactRequestPair
) -> UnsettledContactRequest {
    guard let wallet else { return .notNamed }
    return unsettledContactRequest(
        publicUnconfirmed: {
            try wallet.publicContactRequestUnconfirmed(senderId: pair.identityId, recipientId: pair.contactId)
        },
        keyExchangePending: {
            // A new snapshot of the identity for each read
            try wallet.managedIdentity(identityId: pair.identityId)
                .isKeyExchangeRequestPending(contactId: pair.contactId)
        },
        privatePairHeld: { try wallet.privatePairHeld(senderId: pair.identityId, recipientId: pair.contactId) })
}

func unsettledContactRequest(
    publicUnconfirmed: () throws -> Bool,
    keyExchangePending: () throws -> Bool,
    privatePairHeld: () throws -> Bool
) -> UnsettledContactRequest {
    do {
        if try publicUnconfirmed() { return .publicRequest }
        if try keyExchangePending() { return .throughKeyExchange }
        return try privatePairHeld() ? .olderPrivate : .notNamed
    } catch {
        return .notNamed
    }
}
