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
            sentences.removeAll { $0 == KeyExchangeContactRefreshNotice.notCompleteMessage }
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
    func read(for identities: Set<AnyHashable>, _ read: () async -> Outcome) async {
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
                read.last = if let notice = outcome.notice {
                    notice.isFailure ? .failed(notice.text) : .incomplete(notice.text)
                } else {
                    outcome.readFor.contains(identity) ? .complete : .notRead
                }
            }
            reads[identity] = read
        }
    }
}

/// The calls of one refresh, apart from it so that tests can answer them.
struct ContactRequestReadCalls {
    /// The identities the wallet has loaded.
    let loadedIdentities: @MainActor () async throws -> [Data]
    /// The DashPay sync of every wallet, which settles a public request awaiting
    /// its outcome. Whether it ran for this call and succeeded for all of them:
    /// it says no more than that.
    let syncEveryWallet: @MainActor () async -> Bool
    /// The public requests of this wallet alone. Throws only where they could be
    /// read for none of its identities.
    let syncPublicRequests: @MainActor () async throws -> Void
    /// Both private stores.
    let syncPrivateRequests: @MainActor () async -> [ContactRequestReadIssue]

    /// Reads for `identities`, the identity id of each stored row.
    @MainActor
    func read(for identities: [AnyHashable: Data]) async -> ContactRequestReads.Outcome {
        // Before anything is read: one loaded meanwhile was not read for. None
        // when the wallet cannot say.
        let loaded = Set((try? await loadedIdentities()) ?? [])
        let hasReadPublic = await syncEveryWallet()
        var issues = await syncPrivateRequests()
        // Not after another failure: one is enough to say, and with no
        // connection each takes its time
        if !hasReadPublic, !issues.contains(where: \.isFailure) {
            do {
                try await syncPublicRequests()
            } catch {
                if let issue = ContactRequestReadIssue(error) { issues.append(issue) }
            }
        }
        return ContactRequestReads.Outcome(
            readFor: Set(identities.filter { loaded.contains($0.value) }.keys),
            notice: ContactRequestReadNotice(issues))
    }

    /// `read`, and once more where it left only entries that arrived while it
    /// ran (`KeyExchangeContactRequestsResult.leftOnlyNewerEntries`). Never a
    /// third time: on a busy network there may always be some.
    @MainActor
    static func readingNewerEntries<Result>(
        _ read: () async throws -> Result, leftOnlyNewer: (Result) -> Bool
    ) async throws -> Result {
        let first = try await read()
        return leftOnlyNewer(first) ? try await read() : first
    }
}

/// Reads what Requests and Contacts show, for every identity of `identity`'s
/// wallet.
@MainActor
func refreshContactRequests(of identity: PersistentIdentity, walletManager: PlatformWalletManager) async {
    let walletId = identity.wallet?.walletId
    var identities: [AnyHashable: Data] = [identity.persistentModelID: identity.identityId]
    for other in identity.wallet?.identities ?? [] { identities[other.persistentModelID] = other.identityId }
    await ContactRequestReads.shared.read(for: Set(identities.keys)) {
        guard let wallet = walletId.flatMap({ walletManager.wallet(for: $0) }) else {
            await attachOrStartSync(walletManager)
            return ContactRequestReads.Outcome(readFor: [], notice: ContactRequestReadNotice(
                [.known("No wallet is loaded for this identity, so its private contact requests cannot be read.")]))
        }
        let calls = ContactRequestReadCalls(
            loadedIdentities: {
                // Not on the main thread: it waits for the wallet's lock
                try await Task.detached { try wallet.inMemoryIdentityIds() }.value
            },
            syncEveryWallet: { await attachOrStartSync(walletManager) },
            syncPublicRequests: { try await wallet.syncContactRequests() },
            syncPrivateRequests: { await privateContactRequestIssues(wallet) })
        let start = ContactRequestActivity.shared.moment
        let outcome = await calls.read(for: identities)
        if outcome.notice == nil {
            for (row, identityId) in identities where outcome.readFor.contains(row) {
                ContactRequestActivity.shared.endRefusals(of: identityId, readAt: start)
            }
        }
        return outcome
    }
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
