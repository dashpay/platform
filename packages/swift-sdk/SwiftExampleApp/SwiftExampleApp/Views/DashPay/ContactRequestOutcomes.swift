import Foundation
import SwiftDashSDK

/// How a contact request send or accept that threw ended, for the DashPay
/// views. Follows `SendViewModel`: a shielded spend whose result could not be
/// confirmed (code 18) may already be on chain (Rust keeps its notes
/// reserved), and so may a state transition the SDK could not confirm after
/// it may have been accepted (code 20), so the view keeps either pending and
/// never offers a fresh submission; the next sync settles it. A private
/// request that was paid for and is not read back yet (code 71 classed as
/// maybe sent) is pending too, and says that it is paid. For a public
/// request the wallet holds the pair itself after a 20, the signed transition
/// kept, until a public contact request sync settles it, and refuses every
/// later request or accept to it with code 76. A pair Rust reports as held for
/// an earlier private request (code 71 classed as not sent), which a public
/// send or accept can also meet, or for an earlier key exchange (code 124),
/// sent nothing new. The app holds the contact for none of these: it tells the
/// outcome, and what it offers next is the wallet's to say (`ContactStanding`).
/// Unrestored private payments (code 72) hold the wallet, not one contact: the
/// view shows "setting up" until the wallet's readiness reads restored, or why
/// the last restoration failed; no sync lifts it. A private store read that did not
/// finish (code 74) sent nothing and is not pending: the user may try again.
/// Every other error is an ordinary failure the user may retry; a storage
/// backend that cannot protect private payments (73) and an SDK pinned below
/// the protocol version (75) are shown as configuration problems.
enum ContactRequestSubmissionOutcome: Equatable {
    /// The private send or reply may have gone through: do not submit again.
    case mayHaveGoneThrough
    /// The private request is paid for and settled, and not read back yet: do
    /// not submit again. A sync of the store it is in reads it.
    case paidNotReadBack
    /// The wallet holds the pair for a private request; nothing was sent.
    case privateRequestPending
    /// An earlier key exchange with the contact is paid for and unconfirmed;
    /// nothing new was sent.
    case keyExchangePending
    /// The wallet holds the pair for a public request whose outcome is not
    /// proved yet (code 76); nothing was signed. A public contact request
    /// sync settles it.
    case publicRequestUnconfirmed
    /// The wallet's private payments are not restored yet; nothing was sent.
    /// Restoring them, not a private sync, lifts it.
    case privatePaymentsNotRestored
    /// The private store read every contact request runs first did not
    /// finish; nothing was sent, and trying again continues it.
    case privateStoreNotRead
    /// It failed; the message is the error's.
    case failed(String)

    /// Whether the call this is the outcome of may have paid.
    var mayHaveBeenSent: Bool { self == .mayHaveGoneThrough || self == .paidNotReadBack }

    /// Whether `error`, which ended so, is a read that failed: one that succeeds
    /// later leaves nothing of it to say.
    func isFailedRead(_ error: Error) -> Bool { error is ContactReadError || self == .privateStoreNotRead }

    /// How its text is marked: unsettled where a request, this one or an earlier
    /// one, may have gone out, and failed where nothing did.
    var mark: FailureMark {
        switch self {
        case .mayHaveGoneThrough, .paidNotReadBack, .privateRequestPending, .keyExchangePending,
             .publicRequestUnconfirmed:
            return .unsettled
        case .privatePaymentsNotRestored, .privateStoreNotRead, .failed:
            return .failed
        }
    }

    static let mayHaveGoneThroughMessage = "This may have gone through. It shows up "
        + "after the next sync confirms it; do not submit it again."

    /// A public request or accept that may have gone through, as the
    /// wallet holds it until a sync settles its outcome.
    static let publicRequestUnconfirmedMessage = "This request may have gone through; "
        + "it is being checked. The next sync settles it."

    static let privateRequestPendingMessage = "A private request to this contact is "
        + "pending. It clears once the request is read back from the private store, "
        + "or once its payment can no longer land, which can take a while. Sync "
        + "private requests to check."

    /// The wallet holds the pair for a request through a key exchange, which
    /// another sync ends than the older private kind.
    static let keyExchangeRequestPendingMessage = "Your private request to this contact is "
        + "still settling. It clears once the request is read back. Sync requests to check."

    static let paidNotReadBackMessage = "Your request is paid for, but it has not been read "
        + "back yet. It shows up after the next sync of requests; do not send it again."

    /// The wallet refused a request because of another one to the contact: it
    /// is being sent right now, or it is not settled.
    static let earlierRequestSettlingMessage = "Another private request to this contact is still "
        + "being sent, or may already be paid for, so nothing new was sent. Sync requests before "
        + "you try again."

    /// The wallet found the request it was asked to send.
    static let alreadySentMessage = "This contact already has your request. Nothing new was "
        + "sent, and nothing was paid."

    static let settingUpPrivatePaymentsMessage = "Setting up this wallet's private "
        + "payments. Contact requests wait until it finishes."

    /// The wallet's last restoration of its private payments failed.
    static func restoreFailedMessage(_ reason: String) -> String {
        "Restoring this wallet's private payments failed: \(reason). Contact requests "
            + "wait until a restore succeeds."
    }

    /// The app could not open the shielded store, which restores the
    /// wallet's private payments.
    static func shieldedStoreFailedMessage(_ reason: String) -> String {
        "The shielded store could not be opened: \(reason). Contact requests wait "
            + "until it opens."
    }

    static let privateStoreNotReadMessage = "Still reading private contact requests. "
        + "Nothing was sent; try again in a moment."

    /// Code 73 is a configuration error of the app's storage, which both
    /// declares what a private payment needs; shown as such.
    static let recoveryUnsupportedMessage = "This storage backend can't protect "
        + "private payments, so private contact requests are off."

    /// Code 75 is the developer's setting: only raising or removing the SDK's
    /// protocol version pin lifts it.
    static let sdkPinnedMessage = "This build's SDK is pinned below the protocol "
        + "version private contact requests need. Raise or remove the SDK's protocol "
        + "version pin."

    /// The wallet refused to send or accept publicly (code 68): the requests
    /// between the two are private.
    static let needsPrivateReplyMessage = "Your requests with this contact are private, and "
        + "a public one would show that you are connected. To accept theirs, try again: you are "
        + "then asked about a private reply. To send one, turn on Send privately."

    /// The wallet found that the public request it was waiting on had arrived
    /// (code 131), and did not send the private one: the two identities are
    /// linked on chain already.
    static let publicRequestDeliveredMessage = "Your earlier public request to this contact did "
        + "arrive, so it is already public that you are connected. A private request cannot hide "
        + "that. To send one as well, tap Send Request, then Send again."

    /// The notice shown while the wallet's private payments are not
    /// restored: why opening the shielded store failed, why the last
    /// restoration failed, or that they are being set up.
    static func restoringMessage(restoreFailure: String?, shieldedStoreFailure: String?) -> String {
        if let shieldedStoreFailure { return shieldedStoreFailedMessage(shieldedStoreFailure) }
        if let restoreFailure { return restoreFailedMessage(restoreFailure) }
        return settingUpPrivatePaymentsMessage
    }

    /// Shown when the wallet refused a request because DashPay on this
    /// network takes no new documents of its type (code 118).
    static let closedToNewRequestsMessage = "Contact requests are not available on this network: "
        + "DashPay here takes no new requests of this kind. Nothing was signed or sent. "
        + "Your existing contacts work as before."

    /// Reads Rust's payment class first: a failure it classes as maybe sent
    /// or holding an asset lock may have gone through, whatever its case.
    /// Only the two contact-request holds are told apart before it, because
    /// each carries a marker the class does not: the views mark that contact
    /// pending (an earlier private request in flight, which Rust classes not
    /// sent and not retryable, or this one, classed maybe sent because it is
    /// paid for) or unconfirmed (a public request, classed maybe sent),
    /// instead of showing a generic failure or "may have gone through".
    ///
    /// `route` is the one a send or an accept was called on, nil while none
    /// was. Then a read that comes first failed and nothing was sent, whatever
    /// class the error carries: Rust gives every wallet failure one, and that
    /// of a failed name lookup is maybe sent. A call through a key exchange
    /// pays, so a failure of it with no class is unconfirmed, as on every
    /// payment screen (`PaymentFailure`), one of another type than the SDK's
    /// too, except where the call was refused before it reached the wallet.
    ///
    /// Whenever nothing was sent, the text of the outcome says so before the
    /// wallet's own (`sayingNothingSent`), which can be a bare transport error.
    static func of(
        _ error: Error,
        sentOn route: ContactRequestRoute?
    ) -> ContactRequestSubmissionOutcome {
        guard let route else { return nothingSent(refusal(error)) }
        if let walletError = error as? PlatformWalletError {
            if walletError.payment == nil {
                // The wallet classes each of its failures, so these two were
                // refused before the call reached it
                switch walletError {
                case .invalidHandle:
                    return .failed(walletClosingMessage)
                case .invalidParameter:
                    return nothingSent(refusal(error))
                default:
                    break
                }
            }
            switch walletError {
            case .privateContactRequestPending:
                return walletError.delivery == .maybeSent ? .paidNotReadBack : .privateRequestPending
            case .publicContactRequestUnconfirmed:
                return .publicRequestUnconfirmed
            default:
                break
            }
            if route == .keyExchange, PaymentFailure.holdsSubmission(after: walletError) {
                return .mayHaveGoneThrough
            }
            switch walletError.delivery {
            case .maybeSent, .lockHeld:
                return .mayHaveGoneThrough
            case .notSent:
                return nothingSent(refusal(error))
            case nil:
                break
            }
        } else if route == .keyExchange {
            return .mayHaveGoneThrough
        }
        return refusal(error)
    }

    static let walletClosingMessage = "The wallet is being closed, so nothing was sent. "
        + "Try again once it is open."

    /// `outcome` with a text that says so where the error's own does not.
    private static func nothingSent(
        _ outcome: ContactRequestSubmissionOutcome
    ) -> ContactRequestSubmissionOutcome {
        guard case .failed(let message) = outcome else { return outcome }
        return .failed(sayingNothingSent(message))
    }

    /// `message` after "Nothing was sent.", unless it says so itself.
    private static func sayingNothingSent(_ message: String) -> String {
        let saysSo = ["nothing was sent", "nothing new was sent", "nothing was signed or sent"]
            .contains { message.localizedCaseInsensitiveContains($0) }
        return saysSo ? message : "Nothing was sent. \(message)"
    }

    /// `text` for a contact with an earlier request that may have been sent.
    static func sayingNothingNewSent(_ text: String) -> String {
        guard let sent = text.range(of: "othing was sent") else { return text }
        return text.replacingCharacters(in: sent, with: "othing new was sent")
    }

    /// The outcome of an attempt that sent nothing.
    private static func refusal(_ error: Error) -> ContactRequestSubmissionOutcome {
        if let walletError = error as? PlatformWalletError {
            switch walletError {
            case .keyExchangePending:
                return .keyExchangePending
            case .privateContactPaymentsNotRestored:
                return .privatePaymentsNotRestored
            case .privateContactStoreNotRead:
                return .privateStoreNotRead
            case .privateContactRecoveryUnsupported:
                return .failed(recoveryUnsupportedMessage)
            case .sdkPinnedBelowProtocolVersion:
                return .failed(sdkPinnedMessage)
            case .privateContactRequestNeedsPrivateReply:
                return .failed(needsPrivateReplyMessage)
            case .publicContactRequestAlreadyDelivered:
                return .failed(publicRequestDeliveredMessage)
            case .documentTypeClosedToNewDocuments:
                // The wallet's own check, made with the DashPay contract it
                // proved, refused before signing.
                return .failed(closedToNewRequestsMessage)
            case .shieldedTipRecipientMismatch:
                // Of a send from a scanned code alone
                return .failed(ContactCodeTexts.nameMoved)
            default:
                break
            }
        }
        return .failed(PlatformRefusalText.describe(error))
    }

    /// The whole text of `error`, which ended so.
    func text(for error: Error) -> String {
        switch self {
        case .mayHaveGoneThrough:
            return PlatformRefusalText.instruction(
                Self.mayHaveGoneThroughMessage, withRefusalOf: error)
        case .paidNotReadBack:
            return Self.paidNotReadBackMessage
        case .privateRequestPending, .keyExchangePending:
            return Self.earlierRequestSettlingMessage
        case .publicRequestUnconfirmed:
            return PlatformRefusalText.instruction(
                Self.publicRequestUnconfirmedMessage, withRefusalOf: error)
        case .privatePaymentsNotRestored:
            return Self.sayingNothingSent(Self.settingUpPrivatePaymentsMessage)
        case .privateStoreNotRead:
            return Self.privateStoreNotReadMessage
        case .failed(let message):
            return message
        }
    }

    /// `text(for:)` of an accept. `wasCalled`: the accept itself threw, not what
    /// is read before it, whose text speaks for itself.
    func textOfAccept(for error: Error, wasCalled: Bool) -> String {
        guard wasCalled, case .failed(let message) = self else { return text(for: error) }
        return "Accept failed: \(message)"
    }

    /// `text(for:)` of the request to the inviter, after the invitation was
    /// claimed: the identity stays, whatever became of the request.
    func textAfterClaim(for error: Error) -> String {
        "Identity claimed. Contact request: \(text(for: error))"
    }
}

extension MissingShieldedAddress {
    /// What to say beside "sent" of a request of one of the older types that went out
    /// without a shielded address, nil where there is nothing to tell. Rust says which
    /// reasons are news.
    var textForUser: String? {
        guard !isExpected else { return nil }
        let why = switch reason {
        case .networkDoesNotCarryIt: "the network does not support it yet"
        case .builtWithoutShielded: "this app was built without shielded support"
        case .shieldedNotSetUp: "this wallet's shielded balance was not set up when the request was sent"
        case .identityNotProved: "this wallet could not confirm that the identity comes from its recovery phrase"
        case .identityChanged: "the identity changed while the request was being made"
        case .noShieldedAccount: "this identity has no shielded account"
        case .notWanted: "you chose not to give them one"
        }
        return "This contact did not get a shielded address to pay you at, because \(why)."
    }
}

/// What a sheet that sends a contact request tells the user before it closes,
/// with nothing left to submit.
struct ContactRequestClosingNotice: Equatable {
    let title: String
    let message: String

    /// The way another request would go out, where the notice offers one: for the
    /// older types alone. Another one through a key exchange is sent from the
    /// contact's page.
    var sendsAgain: ContactRequestActivity.Submission.Way?

    static let alreadySent = ContactRequestClosingNotice(
        title: "Already sent", message: ContactRequestSubmissionOutcome.alreadySentMessage)

    /// The contact has a request, and `submission`, one of an older type, was not
    /// sent. Says what **Send again** is for and what it costs. Once a request came or
    /// went privately (`isPrivatePair`, where the wallet has a `privateContact`) the
    /// next one goes so too: the wallet refuses a public one, which would show that
    /// the two are connected.
    static func alreadySent(
        offeringAgain submission: ContactRequestActivity.Submission, isPrivatePair: Bool,
        shieldedAddress: ShieldedAddressChoice = .give
    ) -> Self {
        let way = isPrivatePair ? .privately : submission.way
        let price = switch way {
        case .privately: "It is paid from this wallet's shielded balance, about 0.002 DASH each time."
        case .publicly: "Its fee is paid from this identity's credits each time."
        }
        let addresses = switch shieldedAddress {
        case .give: "It carries the same Dash addresses as before; only the shielded address in it is new."
        case .leaveOut:
            "It carries the same Dash addresses as before and no shielded address, also where they had one."
        }
        return .init(
            title: alreadySent.title,
            message: "\(alreadySent.message)\n\nIf \(submission.contactName) cannot pay you, you can send the "
                + "request again. \(price) \(addresses)",
            sendsAgain: way)
    }

    /// `submission` went out, or arrived.
    static func sent(_ submission: ContactRequestActivity.Submission) -> ContactRequestClosingNotice {
        ContactRequestClosingNotice(title: "Sent", message: submission.sentText)
    }

    /// The notice after `submission`, one of an older type, was sent: nil where the
    /// sheet only closes, as its contact got a shielded address with it or there is
    /// nothing to tell of `missing`.
    static func sent(
        _ submission: ContactRequestActivity.Submission, without missing: MissingShieldedAddress?
    ) -> ContactRequestClosingNotice? {
        missing?.textForUser.map { .init(title: "Sent", message: "\(submission.sentText) \($0)") }
    }

    /// The notice after a send or accept that ended in `outcome` with `error`:
    /// nil when it sent nothing, which leaves the sheet open.
    static func after(
        _ outcome: ContactRequestSubmissionOutcome, error: Error
    ) -> ContactRequestClosingNotice? {
        switch outcome {
        case .mayHaveGoneThrough, .paidNotReadBack:
            return ContactRequestClosingNotice(title: "Submitted", message: outcome.text(for: error))
        case .privateRequestPending, .keyExchangePending, .publicRequestUnconfirmed,
             .privatePaymentsNotRestored, .privateStoreNotRead, .failed:
            return nil
        }
    }
}

/// The DashPay views' readiness refresh, one flow for the request list and
/// Add Contact. The wallet owns the recovery: on a store already open, a
/// repeat `configureShielded` retries restoring every wallet whose private
/// payments are still held, a restoration that failed after the store
/// opened included, and defers it to a task while a scan holds the store.
/// So a refresh asks for it whenever the payments are not restored, or the
/// store did not open, and only then reads the readiness it shows: the
/// readiness is read after the attempt, never cached from before it. While
/// the payments stay unrestored (a deferred restoration completes later,
/// changing nothing a view observes but the end of the shielded scan that
/// held the store), the view keeps refreshing on a timer for as long as it
/// is shown, and again when a shielded sync pass ends, so the gate lifts
/// without a bind, a restart or a submitted request. The views change no
/// hold themselves.
enum PrivatePaymentsRecovery {
    /// The cadence of the automatic refreshes while the payments stay
    /// unrestored: every `fastRecheckInterval` for the first `fastRechecks`
    /// of them (a minute), then every `slowRecheckInterval`, for as long as
    /// the view is shown. It never stops on a count: a shielded scan can hold
    /// the store for minutes, and the wallet runs a restoration it deferred
    /// only once the scan frees it. Each refresh is local and cheap, reads of
    /// in-memory wallet state and a repeat `configureShielded` that checks
    /// which wallets are still held and queues at most one deferred
    /// restoration per wallet, with no network call, so an open-ended poll at
    /// this cadence costs little. It stops when the readiness reads restored
    /// or the view goes away; a view for another identity starts its own.
    static let fastRechecks = 20
    static let fastRecheckInterval: Duration = .seconds(3)
    static let slowRecheckInterval: Duration = .seconds(15)

    /// Whether a refresh asks the wallet to retry before it reads the
    /// readiness it shows: the store did not open last time, or the last
    /// readiness read says the payments are not restored.
    static func retries(readiness: PrivateContactReadiness?, storeFailure: String?) -> Bool {
        storeFailure != nil || readiness?.privatePaymentsRestored == false
    }

    /// The pause before the next automatic refresh after `attempt` of them,
    /// or nil when there is none: the readiness reads restored, or no read
    /// succeeded yet (left to the refresh the view makes anyway).
    static func recheckDelay(after readiness: PrivateContactReadiness?, attempt: Int) -> Duration? {
        guard readiness?.privatePaymentsRestored == false else { return nil }
        return attempt < fastRechecks ? fastRecheckInterval : slowRecheckInterval
    }

    /// Wait for the next automatic refresh and say whether to make it: false
    /// at once when none is due (`recheckDelay`), false when the wait is cut
    /// short (`sleep` throws, as the view's task does when the view goes
    /// away), true otherwise. The views pass `Task.sleep`.
    @MainActor
    static func waitForRecheck(
        after readiness: PrivateContactReadiness?,
        attempt: Int,
        sleep: (Duration) async throws -> Void
    ) async -> Bool {
        guard let delay = recheckDelay(after: readiness, attempt: attempt) else { return false }
        do {
            try await sleep(delay)
        } catch {
            return false
        }
        return !Task.isCancelled
    }

    /// One refresh. `lastReadiness` is the readiness the view shows now;
    /// `readReadiness` reads the wallet's (with the reason a restoration
    /// failed); `configureAgain` asks the wallet to retry and returns why the
    /// store did not open, or nil. When `retries` says so, the wallet is asked
    /// first and the readiness is read after it; otherwise it is read once.
    @MainActor
    static func refresh(
        lastReadiness: PrivateContactReadiness?,
        storeFailure: String?,
        readReadiness: () -> (readiness: PrivateContactReadiness?, restoreFailure: String?),
        configureAgain: () -> String?
    ) -> (readiness: PrivateContactReadiness?, restoreFailure: String?, storeFailure: String?) {
        var storeFailure = storeFailure
        if retries(readiness: lastReadiness, storeFailure: storeFailure) {
            storeFailure = configureAgain()
            let read = readReadiness()
            return (read.readiness, read.restoreFailure, storeFailure)
        }
        let read = readReadiness()
        if retries(readiness: read.readiness, storeFailure: storeFailure) {
            storeFailure = configureAgain()
            let again = readReadiness()
            return (again.readiness, again.restoreFailure, storeFailure)
        }
        return (read.readiness, read.restoreFailure, storeFailure)
    }
}

/// How the user answers a contact's request, from **Accept** on Requests and from
/// Add Contact's collision alert. This is the one place that says whether an
/// answer is paid from the shielded balance, and so whether the user is asked
/// first: no screen looks at the kind of a request for that.
///
/// It repeats what the wallet says (`of(route:repliesPrivately:sendPrivately:)`).
/// Which reply a request takes stays the wallet's: an accept made as
/// `publicReply`, about which nobody was asked, is refused with nothing sent
/// (`PlatformWalletError.privateContactRequestNeedsPrivateReply`) where the wallet
/// finds that it needs a private one after all.
enum CollisionAccept: Equatable {
    /// Reply through a key exchange, paid from the shielded balance (protocol
    /// version 16).
    case throughKeyExchange
    /// Reply with one of the older private requests, paid from the shielded
    /// balance.
    case privateReply
    /// Reply with a `contactRequest` document, for an ordinary document fee.
    case publicReply

    /// The accept on `route`. `repliesPrivately`: the wallet answers their request
    /// privately on the older route, as it came privately
    /// (`walletRepliesPrivately`). `sendPrivately`: the user chose a private request
    /// in Add Contact, so the reply is private even to a request that came publicly:
    /// a public one would publish this user as its owner and the contact as its
    /// recipient, against that choice.
    static func of(
        route: ContactRequestRoute?, repliesPrivately: Bool, sendPrivately: Bool = false
    ) -> CollisionAccept {
        if route == .keyExchange { return .throughKeyExchange }
        return repliesPrivately || sendPrivately ? .privateReply : .publicReply
    }

    /// Whether the reply is paid from the shielded balance. The user agrees to
    /// that before it goes out.
    var isPaidFromShieldedBalance: Bool { self != .publicReply }

    /// The route it goes out on.
    var route: ContactRequestRoute { self == .throughKeyExchange ? .keyExchange : .classical }

    /// How the reply goes out.
    var way: ContactRequestActivity.Submission.Way { isPaidFromShieldedBalance ? .privately : .publicly }

    /// The alert's accept button.
    var buttonTitle: String { isPaidFromShieldedBalance ? "Accept privately" : "Accept" }

    /// The alert's message.
    var message: String {
        isPaidFromShieldedBalance
            ? "This person already sent you a request. Accept it with a private reply "
                + "instead? The reply is paid from this wallet's shielded balance, and no "
                + "public request names you as its sender."
            : "This person already sent you a request. Accept it instead?"
    }
}

/// What the request list's private-store refresh tells the user. A network
/// that does not serve the store yet (before protocol version 15) is expected
/// and stays quiet; an operational failure, or requests not read to the end or
/// not saved, is shown so the user knows to refresh again.
enum PrivateContactRefreshNotice {
    /// The notice a pass that ended without an error leaves, or nil when every
    /// request was read and reached disk.
    static func notice(unpersistedIdentityCount: UInt32, isComplete: Bool) -> String? {
        guard unpersistedIdentityCount > 0 else {
            return isComplete ? nil : KeyExchangeContactRefreshNotice.notCompleteMessage
        }
        return "Private requests for \(unpersistedIdentityCount) "
            + (unpersistedIdentityCount == 1 ? "identity were" : "identities were")
            + " read but not saved. Pull to refresh again."
    }
}

/// What the request list's refresh tells the user about the contact requests
/// that come through a key exchange. A network without key exchanges (before
/// protocol version 16) is expected and stays quiet.
enum KeyExchangeContactRefreshNotice {
    /// Rust left some for a later read, as when a node was behind.
    static let notCompleteMessage = "Not every contact request could be read yet, so some may be "
        + "missing. Try again in a moment."

    /// The same where another read would stop at the same place now.
    static let blockedMessage = "Not every contact request could be read, so some may be missing. Reading "
        + "again right now does not help. Try again later."

    static let secureStoreLockedMessage = "Some contact requests could not be opened because this "
        + "device's secure storage was locked. Unlock the device, then pull to refresh again."

    /// The notice a pass that ended without an error leaves, or nil. Whether some
    /// may be missing is the wallet's word (`disposition`). The two others only
    /// choose the text.
    static func notice(
        of disposition: KeyExchangeReadDisposition, secureStoreLocked: Bool, unpersistedIdentityCount: UInt32
    ) -> String? {
        guard disposition != .complete else { return nil }
        if secureStoreLocked { return secureStoreLockedMessage }
        guard unpersistedIdentityCount > 0 else {
            return disposition == .blocked ? blockedMessage : notCompleteMessage
        }
        return notSavedMessage(identities: unpersistedIdentityCount)
    }

    static func notSavedMessage(identities count: UInt32) -> String {
        "Contact requests for \(count) " + (count == 1 ? "identity were" : "identities were")
            + " read but not saved. Pull to refresh again."
    }
}
