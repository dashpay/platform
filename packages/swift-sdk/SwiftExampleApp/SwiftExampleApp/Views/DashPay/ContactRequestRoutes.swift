import Foundation
import SwiftDashSDK
import SwiftUI

/// What a screen knows of the route Rust names for a contact
/// (`ManagedPlatformWallet.contactRequestRoute`).
enum ContactRequestRouteState: Equatable {
    case loading
    case loaded(ContactRequestRoute)
    /// It could not be read; the message says why.
    case failed(String)

    var route: ContactRequestRoute? {
        if case .loaded(let route) = self { return route }
        return nil
    }
}

/// What the app says of a route. Rust picks it; nothing here does.
extension ContactRequestRoute {
    /// The keys the identity has to add before a request can go out, which
    /// `DashPayKeysCard` offers.
    var missingKeys: DashPayKeysKind? {
        switch self {
        case .classical, .keyExchange: return nil
        case .keyExchangeKeysMissing: return .keyExchange
        case .classicalKeysMissing: return .classical
        }
    }

    /// What a screen shows beside its send, nil where the older requests go
    /// out as before.
    var note: String? {
        switch self {
        case .classical: return nil
        case .keyExchange: return Self.privateAndPaidNote
        case .keyExchangeKeysMissing, .classicalKeysMissing: return missingKeys?.addFirstMessage
        }
    }

    static let privateAndPaidNote = "This request is private and paid from this wallet's "
        + "shielded balance. Nothing on chain names either of you."

    /// Shown when the route right before a send is not the one the user saw.
    static let changedMessage = "How this contact can be reached has changed, so nothing was "
        + "sent. Look at it again, then try once more."
}

/// Says beside a send how the contact is reached: that it is being found out,
/// why it could not be, that the request is private and paid for, or which keys
/// are missing. Shows nothing where the older requests go out as before.
struct ContactRequestRouteNote: View {
    let state: ContactRequestRouteState
    let identifierPrefix: String
    let onRetry: () -> Void

    var body: some View {
        switch state {
        case .loading:
            HStack(spacing: 8) {
                ProgressView()
                Text("Checking how to reach this contact…")
            }
            .accessibilityIdentifier("\(identifierPrefix).loading")
        case .loaded(let route):
            if let note = route.note {
                Text(note)
                    .foregroundColor(route.missingKeys == nil ? nil : .orange)
                    .accessibilityIdentifier("\(identifierPrefix).note")
            }
        case .failed(let message):
            Text(message)
                .foregroundColor(.red)
                .accessibilityIdentifier("\(identifierPrefix).error")
            Button("Retry", action: onRetry)
                .accessibilityIdentifier("\(identifierPrefix).retry")
        }
    }
}

/// What a send or accept reads first could not be read, in plain words: the
/// contact requests, the route, or the contact's username.
struct ContactReadError: LocalizedError, Equatable {
    /// The answer to a tap that asked to send: it says that nothing was.
    let message: String
    /// For a screen that only read. Nobody asked it to send anything.
    let messageOfRead: String

    var errorDescription: String? { message }
}

extension ContactReadError {
    init(problem: String, rest: String) {
        self.init(message: "\(problem), so nothing was sent. \(rest)", messageOfRead: "\(problem). \(rest)")
    }

    /// The text of `error` for a screen that only read.
    static func text(ofRead error: Error) -> String {
        (error as? ContactReadError)?.messageOfRead ?? PlatformRefusalText.describe(error)
    }
}

/// Asks Rust how a contact request goes, in the order it needs: the requests
/// through key exchanges are read first, because until that read has run since
/// the app started the route and the older sends are refused (code 74), and
/// asking again alone does not help. So a retry of this is enough.
enum ContactRequestRouteReader {
    /// `sync` runs the read and gives why it is unfinished, nil when it is not
    /// or the network has no key exchanges. An unfinished read stops nothing
    /// by itself: Rust says whether the route needs it. Every error of the
    /// route is a `ContactReadError`, whose text starts with plain words: the
    /// wallet's own can be a bare transport error.
    @MainActor
    static func read(
        sync: () async -> ContactReadError?,
        route: () async throws -> ContactRequestRoute
    ) async throws -> ContactRequestRoute {
        let unfinished = await sync()
        do {
            return try await route()
        } catch PlatformWalletError.privateContactStoreNotRead {
            throw unfinished ?? ContactReadError(
                message: ContactRequestSubmissionOutcome.privateStoreNotReadMessage,
                messageOfRead: "Still reading private contact requests. Try again in a moment.")
        } catch {
            throw failed(error)
        }
    }

    /// Why a read of the requests through key exchanges that ended without an
    /// error is unfinished, in a form where the user can try again. Rust counts
    /// an identity whose request was not saved as not read.
    static func unfinished(secureStoreLocked: Bool, unpersistedIdentityCount: UInt32) -> ContactReadError? {
        if secureStoreLocked {
            let locked = "Your contact requests could not be opened because this device's secure storage was locked."
            let unlock = "Unlock the device, then try again."
            return ContactReadError(
                message: "\(locked) Nothing was sent. \(unlock)", messageOfRead: "\(locked) \(unlock)")
        }
        guard unpersistedIdentityCount > 0 else { return nil }
        return ContactReadError(
            problem: "Your contact requests were read but could not be saved", rest: "Try again.")
    }

    /// The same for a read that failed, nil when the network has no key
    /// exchanges yet.
    static func unfinished(after error: Error) -> ContactReadError? {
        if case PlatformWalletError.protocolVersionNotActive = error { return nil }
        return failed(error)
    }

    private static func failed(_ error: Error) -> ContactReadError {
        ContactReadError(
            problem: "Your contact requests could not be read",
            rest: missingRecoveryPhrase(error) ?? "Try again. \(PlatformRefusalText.describe(error))")
    }

    /// The same for the lookup of a username that comes before the route.
    static func nameNotLookedUp(_ username: String, after error: Error) -> ContactReadError {
        ContactReadError(
            problem: "\(username) could not be looked up",
            rest: "Try again. \(PlatformRefusalText.describe(error))")
    }

    /// Plain words for the one error of the read that trying again never
    /// mends, nil for any other (code 31): no recovery phrase is stored, and
    /// the wallet knows the requests it sent by a key that comes from it. The
    /// requests received are kept all the same.
    static func missingRecoveryPhrase(_ error: Error) -> String? {
        guard case PlatformWalletError.signingKeyUnavailable = error else { return nil }
        return "This wallet's recovery phrase is not stored on this device, and the wallet needs it to "
            + "tell which requests it sent."
    }
}

/// The identity `username` names, nil when there is none.
@MainActor
func contactIdentity(wallet: ManagedPlatformWallet, username: String) async throws -> Identifier? {
    do {
        return try await wallet.resolveDpnsName(username)
    } catch {
        throw ContactRequestRouteReader.nameNotLookedUp(username, after: error)
    }
}

/// How `identityId` sends a contact request to `contactId` now, or replies to
/// one from it, after the read Rust needs first (`ContactRequestRouteReader`).
@MainActor
func contactRequestRoute(
    wallet: ManagedPlatformWallet,
    identityId: Identifier,
    contactId: Identifier
) async throws -> ContactRequestRoute {
    try await ContactRequestRouteReader.read(
        sync: {
            do {
                let result = try await wallet.syncKeyExchangeContactRequests(
                    secretStore: KeyExchangeSecretStore())
                return ContactRequestRouteReader.unfinished(
                    secureStoreLocked: result.wrappingKeyUnavailable,
                    unpersistedIdentityCount: result.unpersistedIdentityCount)
            } catch {
                return ContactRequestRouteReader.unfinished(after: error)
            }
        },
        route: {
            try await wallet.contactRequestRoute(identityId: identityId, contactId: contactId)
        }
    )
}

/// What a tap on **Send Request** does, after a look whether the contact sent a
/// request that waits for an answer.
enum FirstRequestStep: Equatable {
    case send
    /// Theirs waits: the user is asked whether to accept it instead.
    case askFirst
    /// The look failed, and nothing goes out past it; the message says so.
    case stop(String)

    static func after(theirRequestWaits: () throws -> Bool) -> FirstRequestStep {
        do {
            return try theirRequestWaits() ? .askFirst : .send
        } catch {
            return .stop("It could not be read whether this contact sent you a request, so nothing was "
                + "sent. Try again. \(PlatformRefusalText.describe(error))")
        }
    }
}

/// What the wallet has of a request the user accepts, looked up after the read
/// that comes before every route. That read can find a reply this identity sent
/// before, for one that was held or before a restart. The two are contacts from
/// then on, and the request is no longer among the incoming ones.
enum RequestToAccept<Request> {
    /// It waits for an answer.
    case waiting(Request)
    /// It is answered: the wallet has its sender as a contact. Nothing is left
    /// to send.
    case answered
    /// The wallet has neither.
    case missing

    /// `isContact` is asked only where there is no `incoming` request.
    static func find(
        incoming: () throws -> Request?,
        isContact: () throws -> Bool
    ) rethrows -> RequestToAccept {
        if let request = try incoming() { return .waiting(request) }
        return try isContact() ? .answered : .missing
    }
}

/// The request from `senderId` that `identityId` accepts (`RequestToAccept`).
/// Ask for the route first, as that is what reads the requests.
@MainActor
func requestToAccept(
    wallet: ManagedPlatformWallet,
    identityId: Identifier,
    senderId: Identifier
) throws -> RequestToAccept<ContactRequest> {
    let managed = try wallet.managedIdentity(identityId: identityId)
    return try .find(
        incoming: { try managed.getIncomingContactRequest(senderId: senderId) },
        isContact: { try managed.isContactEstablished(contactId: senderId) })
}

extension PlatformWalletManager {
    /// Sends a contact request through a key exchange with the keys in this
    /// device's Keychain, from the wallet's first shielded account. A first one
    /// that may be paid for is remembered (`ContactRequestActivity.tracking`).
    func sendContactRequestThroughKeyExchange(
        wallet: ManagedPlatformWallet,
        from identityId: Identifier,
        to contactId: Identifier,
        intent: KeyExchangeRequestIntent,
        accountLabel: String? = nil
    ) async throws -> KeyExchangeRequestOutcome {
        func send() async throws -> KeyExchangeRequestOutcome {
            try await sendKeyExchangeContactRequest(
                walletId: wallet.walletId,
                resolver: MnemonicResolver(),
                secretStore: KeyExchangeSecretStore(),
                senderIdentityId: identityId,
                recipientIdentityId: contactId,
                intent: intent,
                accountLabel: accountLabel
            )
        }
        switch intent {
        case .first:
            return try await ContactRequestActivity.shared.tracking(
                ContactRequestPair(identityId: identityId, contactId: contactId), send)
        case .rotation:
            return try await send()
        }
    }

    /// Accepts `request`, the one of `pair`'s contact, through a key exchange,
    /// paid for and remembered as the send is.
    func acceptThroughKeyExchange(
        wallet: ManagedPlatformWallet,
        request: ContactRequest,
        of pair: ContactRequestPair
    ) async throws {
        try await ContactRequestActivity.shared.tracking(pair) {
            _ = try await acceptContactRequestThroughKeyExchange(
                walletId: wallet.walletId,
                resolver: MnemonicResolver(),
                secretStore: KeyExchangeSecretStore(),
                request: request
            )
        }
    }
}

/// The text of a contact QR code (`dash:?du=<username>&dapk=<key>`).
enum ContactQRCode {
    static let unreadableMessage = "This is not a contact QR code: it names no username."

    /// The username the code names, nil when it names none. Read as Rust's
    /// `parse_dashpay_contact_uri` reads it, so that the route is asked for
    /// the identity the older send would pick. Rust still checks the code
    /// itself in that send; this only finds out whom to ask about.
    static func username(in uri: String) -> String? {
        let scheme = "dash:"
        guard uri.hasPrefix(scheme) else { return nil }
        let rest = uri.dropFirst(scheme.count)
        let query = rest.firstIndex(of: "?").map { rest[rest.index(after: $0)...] } ?? rest
        let username = query.split(separator: "&")
            .filter { $0.hasPrefix("du=") }
            .last?
            .dropFirst("du=".count)
        guard let username, !username.isEmpty else { return nil }
        return String(username)
    }
}
