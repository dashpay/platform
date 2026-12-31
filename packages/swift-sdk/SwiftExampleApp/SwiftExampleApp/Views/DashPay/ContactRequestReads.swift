import Combine
import SwiftUI
import SwiftDashSDK

/// Why a read of contact requests may have missed some.
enum ContactRequestReadIssue: Equatable {
    /// It left some for a later read or could not keep them, or it failed for a
    /// reason the app has words of its own for.
    case known(String)
    /// It failed; the wallet's text says why. `reading`: what could not be read.
    case failed(String, reading: String)

    /// Of a read that threw `error`. Nil for a network that has no such
    /// requests yet, which is expected.
    init?(_ error: Error, reading: String = "Contact requests") {
        switch error as? PlatformWalletError {
        case .protocolVersionNotActive:
            return nil
        case .sdkPinnedBelowProtocolVersion:
            self = .known(ContactRequestSubmissionOutcome.sdkPinnedMessage)
        default:
            if let missing = ContactRequestRouteReader.missingRecoveryPhrase(error) {
                self = .known("Contact requests could not be read: \(missing)")
            } else {
                self = .failed(PlatformRefusalText.describe(error), reading: reading)
            }
        }
    }

    var isFailure: Bool {
        if case .failed = self { return true }
        return false
    }

    /// For a screen that has the requests read and no list of them.
    var text: String {
        switch self {
        case .known(let sentence): return sentence
        case .failed(let detail, let reading): return "\(reading) could not be read: \(detail)"
        }
    }
}

/// What a list says of the issues of one refresh. No sentence stands twice.
struct ContactRequestReadNotice: Equatable {
    let text: String
    /// Whether it says that a read failed, with the wallet's text.
    let isFailure: Bool

    /// Nil when there is no issue.
    init?(_ issues: [ContactRequestReadIssue]) {
        var sentences: [String] = []
        // Of the first one alone: one cause, as no connection, fails every read
        var failure: String?
        for issue in issues {
            switch issue {
            case .known(let sentence):
                if !sentences.contains(sentence) { sentences.append(sentence) }
            case .failed(let detail, _):
                failure = failure ?? detail
            }
        }
        if let failure {
            // Which says as much
            sentences.removeAll {
                $0 == KeyExchangeContactRefreshNotice.notCompleteMessage
                    || $0 == KeyExchangeContactRefreshNotice.blockedMessage
            }
            sentences.insert(
                "Contact requests could not be read, so this list may be incomplete. \(failure)", at: 0)
        }
        guard !sentences.isEmpty else { return nil }
        text = sentences.joined(separator: "\n")
        isFailure = failure != nil
    }
}

/// How far the contact requests of each identity were read since the app
/// started. The private ones are read only when a list is refreshed, and the
/// first read takes a while, so an empty list alone does not say that there are
/// none. Not state of a view: a read goes on when its screen is left.
@MainActor
final class ContactRequestReads: ObservableObject {
    static let shared = ContactRequestReads()

    enum State: Equatable {
        case notRead
        case reading
        /// The last read may have missed some; the text says why.
        case incomplete(String)
        /// The same for a read that failed (`ContactRequestReadNotice.isFailure`).
        case failed(String)
        /// The last read went to the end. Only then does an empty list mean
        /// that there is nothing.
        case complete

        /// What a list says of it. One with rows does not mention that nothing
        /// was read yet.
        func text(isListEmpty: Bool) -> String? {
            switch self {
            case .notRead:
                return isListEmpty
                    ? "Not read yet. Private contact requests are read when this list is refreshed, and "
                        + "that has not happened since the app was started."
                    : nil
            case .reading:
                return "Reading contact requests. The first time can take a minute."
            case .incomplete(let reason), .failed(let reason):
                return reason
            case .complete:
                return nil
            }
        }

        /// The control to read, nil where there is none to offer.
        func control(isListEmpty: Bool) -> String? {
            switch self {
            case .notRead: return isListEmpty ? "Read now" : nil
            case .incomplete, .failed: return "Read again"
            case .reading, .complete: return nil
            }
        }

        /// How the text is marked: a read that failed, or a list that may miss
        /// some. Nil while one runs.
        var mark: FailureMark? {
            switch self {
            case .failed: return .failed
            case .notRead, .incomplete: return .unsettled
            case .reading, .complete: return nil
            }
        }

        /// By which a test finds the text.
        var identifier: String {
            switch self {
            case .reading: return "dashpay.requests.reading"
            case .notRead: return "dashpay.requests.notRead"
            case .failed: return "dashpay.requests.readFailed"
            case .incomplete, .complete: return "dashpay.requests.privateRefreshNotice"
            }
        }
    }

    /// What a read came to.
    struct Outcome {
        /// The identities the wallet had loaded when it started. It read for no
        /// other, and Rust answers a read with nobody to read for as one that
        /// left nothing.
        let readFor: Set<AnyHashable>
        /// Why some requests may be missing, nil when none are.
        let notice: ContactRequestReadNotice?
        /// The same for each identity whose own requests the read missed.
        var missed: [AnyHashable: ContactRequestReadNotice] = [:]
        /// Those whose private requests were read to the end, whatever came of the public
        /// ones: a request through a key exchange that was not settled needs no more.
        var readPrivately: Set<AnyHashable> = []
        /// Why the shielded sync that was to settle a request did not end, nil when it did
        /// or was not asked for. It says nothing of what was read.
        var settleFailure: String?

        /// Why the private requests of `identity` may be missing some, nil once they were
        /// read to the end.
        func textOfPrivateRead(of identity: AnyHashable) -> String? {
            readPrivately.contains(identity) ? nil : state(of: identity).text(isListEmpty: false)
        }

        /// Why the syncs did not do all that a contact of `identity` waits for, nil when they
        /// did. A public request (`isPublic`) is settled by the read of the public ones, and
        /// one through a private store needs no word about that.
        func settleFailure(of identity: AnyHashable, isPublic: Bool) -> String? {
            let unread = isPublic
                ? state(of: identity).text(isListEmpty: false) : textOfPrivateRead(of: identity)
            return unread ?? settleFailure
        }

        func state(of identity: AnyHashable) -> State {
            if let notice = missed[identity] ?? notice {
                return notice.isFailure ? .failed(notice.text) : .incomplete(notice.text)
            }
            return readFor.contains(identity) ? .complete : .notRead
        }
    }

    private struct Reads {
        var running = 0
        var last = State.notRead
        /// How many have started, and which of them `last` is of: a slow one can
        /// end after one that started later.
        var started = 0
        var lastIsOf = 0
    }

    /// By the identity's stored row: one that was deleted and restored has a new
    /// row, and nothing was read for it.
    @Published private var reads: [AnyHashable: Reads] = [:]

    func state(of identity: AnyHashable) -> State {
        guard let read = reads[identity] else { return .notRead }
        return read.running > 0 ? .reading : read.last
    }

    /// Runs `read` for `identities`.
    @discardableResult
    func read(for identities: Set<AnyHashable>, _ read: () async -> Outcome) async -> Outcome {
        var numbers: [AnyHashable: Int] = [:]
        for identity in identities {
            reads[identity, default: Reads()].running += 1
            reads[identity]?.started += 1
            numbers[identity] = reads[identity]?.started
        }
        let outcome = await read()
        for (identity, number) in numbers {
            guard var read = reads[identity] else { continue }
            read.running -= 1
            if number > read.lastIsOf {
                read.lastIsOf = number
                read.last = outcome.state(of: identity)
            }
            reads[identity] = read
        }
        return outcome
    }
}

/// What a read of the public requests did not cover.
struct PublicRequestsMissed {
    /// The identities Platform could not be read for, in one direction or both.
    var notRead: Set<Data> = []
    /// Those whose requests were read and did not all reach the store.
    var notSaved: Set<Data> = []
    /// Whether Platform answered for none of the wallet's identities.
    var isAll = false

    init(notRead: Set<Data> = [], notSaved: Set<Data> = [], isAll: Bool = false) {
        (self.notRead, self.notSaved, self.isAll) = (notRead, notSaved, isAll)
    }

    init(_ result: PublicContactRequestsResult) {
        self.init(
            notRead: Set(result.failedIdentities + result.degradedIdentities),
            notSaved: Set(result.unpersistedIdentities), isAll: result.reachedNone)
    }

    func issue(of identityId: Data) -> ContactRequestReadIssue? {
        guard !isAll, !notRead.contains(identityId) else {
            let who = isAll ? "answered for none of this wallet's identities" : "did not answer for this identity"
            return .failed("Platform \(who). Try again in a moment.", reading: "Public requests")
        }
        return notSaved.contains(identityId)
            ? .known(KeyExchangeContactRefreshNotice.notSavedMessage(identities: 1)) : nil
    }
}

/// The calls of one refresh, apart from it so that tests can answer them.
struct ContactRequestReadCalls {
    /// The identities the wallet has loaded.
    let loadedIdentities: @MainActor () async throws -> [Data]
    /// The DashPay sync of every wallet, which settles a public request awaiting
    /// its outcome.
    let syncEveryWallet: @MainActor () async -> Void
    /// The public requests of this wallet alone, and which of its identities the
    /// read missed. The sync of every wallet does not say that, so this one is
    /// made in every refresh.
    let syncPublicRequests: @MainActor () async throws -> PublicRequestsMissed
    /// The older private store.
    let syncOlderPrivateRequests: @MainActor () async -> ContactRequestReadIssue?
    /// A shielded sync that begins after the read before it, and gives why it did not end.
    /// Nil where nothing waits to be settled.
    var settleByShieldedSync: (@MainActor () async -> String?)?
    /// The requests through key exchanges.
    let syncKeyExchangeRequests: @MainActor () async -> ContactRequestReadIssue?

    /// Reads for `identities`, the identity id of each stored row. With
    /// `settleByShieldedSync` it runs every sync that can settle a request to a contact,
    /// and the order matters:
    ///
    /// 1. The DashPay sync settles a public request.
    /// 2. The read of the older private store finds one of those that arrived. The wallet
    ///    waits on for it until the next shielded sync drops the record of its payment.
    /// 3. That sync also gives up a payment, of either private kind, that cannot land any
    ///    more. No read does.
    /// 4. The read of the requests through key exchanges has to reach the block of the last
    ///    payment that the shielded sync found.
    @MainActor
    func read(for identities: [AnyHashable: Data]) async -> ContactRequestReads.Outcome {
        // Before anything is read: one loaded meanwhile was not read for. None
        // when the wallet cannot say.
        let loaded = Set((try? await loadedIdentities()) ?? [])
        await syncEveryWallet()
        var issues = [await syncOlderPrivateRequests()].compactMap { $0 }
        let settleFailure = await settleByShieldedSync?()
        if let issue = await syncKeyExchangeRequests() { issues.append(issue) }
        let isReadPrivately = issues.isEmpty
        var missed = PublicRequestsMissed()
        do {
            missed = try await syncPublicRequests()
        } catch {
            if let issue = ContactRequestReadIssue(error) { issues.append(issue) }
        }
        let readFor = identities.filter { loaded.contains($0.value) }
        return ContactRequestReads.Outcome(
            readFor: Set(readFor.keys),
            notice: ContactRequestReadNotice(issues),
            missed: readFor.compactMapValues { identityId in
                missed.issue(of: identityId).flatMap { ContactRequestReadNotice(issues + [$0]) }
            },
            readPrivately: isReadPrivately ? Set(readFor.keys) : [],
            settleFailure: settleFailure)
    }
}

/// A shielded sync that begins after this was called. A pass drops the record of a payment
/// whose request was read back as it begins, so one that runs already is of no use: it is
/// waited for first. A call made while one runs starts none and returns at once, and one
/// that began in between is as good as its own.
struct ShieldedSettlingPass {
    let isSyncing: @MainActor () throws -> Bool
    let sync: @MainActor () async throws -> Void
    var pause: @MainActor () async -> Void = pauseBetweenPolls

    static let stillRunningMessage = "The shielded sync is still running. What this contact waits for can only "
        + "clear once it has ended."

    /// Runs it, and gives why it did not end.
    @MainActor
    func run() async -> String? {
        do {
            guard try await isIdle() else { return Self.stillRunningMessage }
            try await sync()
            return try await isIdle() ? nil : Self.stillRunningMessage
        } catch {
            return "The shielded sync failed: \(PlatformRefusalText.describe(error))"
        }
    }

    @MainActor
    private func isIdle() async throws -> Bool { try await isSyncIdle(isSyncing, pause: pause) }
}

/// How often it is asked whether a pass of a sync still runs: for a minute.
let syncPolls = 120

@MainActor
func pauseBetweenPolls() async { try? await Task.sleep(for: .milliseconds(500)) }

/// Waits for the pass of a sync that runs, and says whether none does any more. `isSyncing`
/// asks the wallet: the manager's published flags are polled and can miss a pass.
@MainActor
func isSyncIdle(
    _ isSyncing: @MainActor () throws -> Bool, pause: @MainActor () async -> Void = pauseBetweenPolls
) async throws -> Bool {
    for _ in 0..<syncPolls {
        guard try isSyncing() else { return true }
        await pause()
    }
    return try !isSyncing()
}

/// Reads what Requests and Contacts show, for every identity of `identity`'s
/// wallet. `settles`: a contact waits for a request to be settled, so every sync that can
/// do that runs (`ContactRequestReadCalls.read`).
@MainActor
func refreshContactRequests(
    of identity: PersistentIdentity, walletManager: PlatformWalletManager, settles: Bool = false
) async {
    _ = await readContactRequests(of: identity, walletManager: walletManager, settles: settles)
}

/// `refreshContactRequests`, with what it came to.
@MainActor
private func readContactRequests(
    of identity: PersistentIdentity, walletManager: PlatformWalletManager, settles: Bool
) async -> ContactRequestReads.Outcome {
    let walletId = identity.wallet?.walletId
    let activity = ContactRequestActivity.shared
    var identities: [AnyHashable: Data] = [identity.persistentModelID: identity.identityId]
    for other in identity.wallet?.identities ?? [] { identities[other.persistentModelID] = other.identityId }
    let outcome = await ContactRequestReads.shared.read(for: Set(identities.keys)) {
        guard let wallet = walletId.flatMap({ walletManager.wallet(for: $0) }) else {
            await attachOrStartSync(walletManager)
            return ContactRequestReads.Outcome(readFor: [], notice: ContactRequestReadNotice(
                [.known("No wallet is loaded for this identity, so its private contact requests cannot be read.")]))
        }
        var calls = ContactRequestReadCalls(
            loadedIdentities: {
                // Not on the main thread: it waits for the wallet's lock
                try await Task.detached { try wallet.inMemoryIdentityIds() }.value
            },
            syncEveryWallet: { await attachOrStartSync(walletManager) },
            syncPublicRequests: { PublicRequestsMissed(try await wallet.syncContactRequestsReporting()) },
            syncOlderPrivateRequests: { await syncPrivateContactRequests(wallet) },
            syncKeyExchangeRequests: { await syncKeyExchangeContactRequests(wallet) })
        if settles {
            let pass = ShieldedSettlingPass(
                isSyncing: { try walletManager.isShieldedSyncing() },
                sync: { try await walletManager.syncShieldedNow() })
            calls.settleByShieldedSync = { await pass.run() }
        }
        let start = activity.moment
        let outcome = await calls.read(for: identities)
        for row in outcome.readPrivately {
            if let identityId = identities[row] { activity.endReadFailures(of: identityId, readAt: start) }
        }
        return outcome
    }
    activity.noteSync()
    return outcome
}

/// Runs every sync that can settle what `pair` waits for, as the text beside the control
/// asks, and keeps at `place` why one of them failed. It is the same refresh as that of the
/// lists, so whichever of them ran, every screen goes by it.
@MainActor
func settleContactRequests(
    of identity: PersistentIdentity, with pair: ContactRequestPair, at place: ContactRequestActivity.Place,
    walletManager: PlatformWalletManager
) async {
    let activity = ContactRequestActivity.shared
    let start = activity.moment
    let wallet = identity.wallet.flatMap { walletManager.wallet(for: $0.walletId) }
    let isPublic = unsettledContactRequest(wallet, of: pair) == .publicRequest
    let outcome = await readContactRequests(of: identity, walletManager: walletManager, settles: true)
    activity.keepSync(
        outcome.settleFailure(of: identity.persistentModelID, isPublic: isPublic), of: pair, at: place,
        startedAt: start)
}

/// Says at the top of a list that its requests are being read, or that some may
/// be missing and why, with the control to read them.
struct ContactRequestReadSection: View {
    let state: ContactRequestReads.State
    let isListEmpty: Bool
    let onRead: () -> Void

    var body: some View {
        if let text = state.text(isListEmpty: isListEmpty) {
            Section {
                HStack(spacing: 10) {
                    if state == .reading { ProgressView() }
                    Text(text)
                        .font(.caption)
                        .foregroundColor(state.mark?.tint ?? .secondary)
                        .accessibilityIdentifier(state.identifier)
                }
                if let control = state.control(isListEmpty: isListEmpty) {
                    Button(control, action: onRead)
                        .font(.caption)
                        .accessibilityIdentifier("dashpay.requests.read")
                }
            }
        }
    }
}
