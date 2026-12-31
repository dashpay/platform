import DashSDKFFI
import Foundation

// DashPay contact requests through a key exchange (protocol version 16,
// `privateContactRequestV2`), which that version adds beside `contactRequest`
// and `privateContactRequest`. Rust decides which kind an identity sends a
// contact (`IdentityWallet::contact_request_route`), sends and accepts them
// (`PlatformWallet::send_private_contact_request_v2`,
// `accept_contact_request_v2`), and reads them, opens them with the exchanges
// it keeps and tracks them as contact requests and contacts
// (`IdentityWallet::sync_private_contact_requests_v2`); this file only
// bridges. The persister stores them as it stores every other contact
// request, so a view that lists those lists these.
//
// The order for a host, for every send and accept, of the older kinds too:
// `syncKeyExchangeContactRequests`, then `contactRequestRoute`, then the send
// the route names. Before that read has run in the process the route and the
// older sends may throw `PlatformWalletError.privateContactStoreNotRead`, and
// calling them again does not help.

/// How an identity sends a contact request to a contact now, or replies to one
/// from it (`CONTACT_REQUEST_ROUTE_*`).
public enum ContactRequestRoute: Sendable, Equatable {
    /// With DashPay's older request types, public or private: the calls that
    /// were there before protocol version 16.
    case classical
    /// Through a key exchange, paid from shielded notes:
    /// `PlatformWalletManager.sendKeyExchangeContactRequest`, with the scanned
    /// text for a contact code, and `acceptContactRequestThroughKeyExchange`.
    case keyExchange
    /// Not yet: the request has to go through a key exchange, and the identity
    /// lacks a key for one. Add its key exchange keys first
    /// (`ManagedPlatformWallet.prePersistKeyExchangeKeys`).
    case keyExchangeKeysMissing
    /// Not yet: the contact holds only the classical DashPay keys, which the
    /// identity lacks. Add those first
    /// (`ManagedPlatformWallet.prePersistClassicalDashPayKeys`).
    case classicalKeysMissing

    init(ffi route: UInt8) throws {
        switch route {
        case UInt8(CONTACT_REQUEST_ROUTE_CLASSICAL): self = .classical
        case UInt8(CONTACT_REQUEST_ROUTE_KEY_EXCHANGE): self = .keyExchange
        case UInt8(CONTACT_REQUEST_ROUTE_KEY_EXCHANGE_KEYS_MISSING): self = .keyExchangeKeysMissing
        case UInt8(CONTACT_REQUEST_ROUTE_CLASSICAL_KEYS_MISSING): self = .classicalKeysMissing
        default:
            throw PlatformWalletError.deserialization("Unknown contact request route \(route)")
        }
    }
}

/// Which request through a key exchange is wanted: the user's to say
/// (`KEY_EXCHANGE_REQUEST_INTENT_*`).
public enum KeyExchangeRequestIntent: Sendable, Equatable {
    /// The first one to the contact. One already sent is the answer, and
    /// nothing is paid for it again.
    case first
    /// Another one, after one already sent, which gives the contact a new
    /// shielded address. The outcome says whether this call paid: an earlier
    /// rotation that was never reported can be the answer once, as
    /// `KeyExchangeRequestOutcome.alreadySent`, and nothing is paid for it. The
    /// next call pays again, so send it only on the user's explicit wish.
    case rotation

    var ffi: UInt8 {
        switch self {
        case .first: return UInt8(KEY_EXCHANGE_REQUEST_INTENT_FIRST)
        case .rotation: return UInt8(KEY_EXCHANGE_REQUEST_INTENT_ROTATION)
        }
    }
}

/// How a send through a key exchange ended (`KEY_EXCHANGE_REQUEST_OUTCOME_*`),
/// with the request the contact has.
public enum KeyExchangeRequestOutcome: Sendable {
    /// This call paid for the request, and the wallet read it back.
    case sent(ContactRequest)
    /// The wallet had sent this request before. Nothing was paid.
    case alreadySent(ContactRequest)

    init(ffi outcome: UInt8, request: ContactRequest) throws {
        switch outcome {
        case UInt8(KEY_EXCHANGE_REQUEST_OUTCOME_SENT): self = .sent(request)
        case UInt8(KEY_EXCHANGE_REQUEST_OUTCOME_ALREADY_SENT): self = .alreadySent(request)
        default:
            throw PlatformWalletError.deserialization(
                "Unknown contact request outcome \(outcome)")
        }
    }

    public var request: ContactRequest {
        switch self {
        case .sent(let request), .alreadySent(let request): return request
        }
    }
}

/// What one read of the contact requests through a key exchange found, as
/// Rust counted it. A read that ends without an error can still have left some
/// for a later one: `disposition` says so.
public struct KeyExchangeContactRequestsResult: Sendable {
    /// The requests now tracked that were not before: from a new sender, or in
    /// place of an older request of theirs.
    public let requests: [ContactRequest]
    /// Entries read, over all pages.
    public let entriesRead: UInt64
    /// Requests opened and kept, those in an identity's own direction
    /// included. Not the number of requests to show: that is `requests`.
    public let requestsOpened: UInt64
    /// Entries that opened but hold no request the type takes.
    public let requestsRejected: UInt64
    /// Entries left for a later read.
    public let entriesNotYet: UInt64
    /// Entries proved to exist that no page served yet.
    public let entriesNotServed: UInt64
    /// The buckets whose pages were read.
    public let bucketsReadCount: UInt32
    /// Identities that read nothing, because their exchanges were never read
    /// to the end yet, this read's included. Read again.
    public let identitiesWaitingCount: UInt32
    /// Identities with a request that was not stored; the next read tracks it.
    public let unpersistedIdentityCount: UInt32
    /// Identities removed, or removed and loaded again, while the read read
    /// for them. Read again.
    public let identitiesReplacedCount: UInt32
    /// Whether an entry, or an exchange one may be under, was left for later
    /// because the secure store was locked. Read again once the device is
    /// unlocked.
    public let wrappingKeyUnavailable: Bool

    /// Whether the read is complete, or requests may be missing, and whether
    /// reading again can get further. Never read that off the counts.
    public let disposition: KeyExchangeReadDisposition

    init(ffi: PrivateContactRequestV2SyncReportFFI, requests: [ContactRequest]) throws {
        self.requests = requests
        self.entriesRead = ffi.entries_read
        self.requestsOpened = ffi.requests_opened
        self.requestsRejected = ffi.requests_rejected
        self.entriesNotYet = ffi.entries_not_yet
        self.entriesNotServed = ffi.entries_not_served
        self.bucketsReadCount = ffi.buckets_read_count
        self.identitiesWaitingCount = ffi.identities_waiting_count
        self.unpersistedIdentityCount = ffi.unpersisted_identity_count
        self.identitiesReplacedCount = ffi.identities_replaced_count
        self.wrappingKeyUnavailable = ffi.wrapping_key_unavailable
        self.disposition = try KeyExchangeReadDisposition(ffi: ffi.disposition)
    }
}

extension ManagedPlatformWallet {
    /// Read DashPay's contact requests through a key exchange for every
    /// identity of this wallet, and track them as contact requests and
    /// contacts. Bridges `platform_wallet_sync_private_contact_requests_v2`.
    ///
    /// Rust reads the key exchanges first, as `syncKeyExchanges(secretStore:)`
    /// does, so that needs no call before this one. When that fails, the
    /// requests under the exchanges read before are still read and tracked,
    /// and its error is thrown. A locked store ends nothing: the result's
    /// `wrappingKeyUnavailable` is set and a later read opens what this one
    /// left. Where only entries that arrived meanwhile were left, Rust reads once
    /// more by itself.
    ///
    /// The call holds its manager's native-operation admission until Rust
    /// returned, as `syncKeyExchanges(secretStore:)` does. What it tracked
    /// before an error stays tracked.
    ///
    /// - Throws: `.protocolVersionNotActive` below protocol version 16, which
    ///   has no key exchanges, `.invalidHandle` while the manager shuts down,
    ///   `.invalidParameter` for a resolver that does not hold this wallet's
    ///   seed (no bucket is read), `.notFound` for a wallet handle Rust does
    ///   not know, and the SDK's errors for a page that could not be read.
    public func syncKeyExchangeContactRequests(
        secretStore: KeyExchangeSecretStore
    ) async throws -> KeyExchangeContactRequestsResult {
        let handle = self.handle
        let coreSigner = MnemonicResolver()
        // Held strongly for the call, so the manager outlives the finish.
        let manager = self.manager
        try await manager?.admitNativeOp("syncKeyExchangeContactRequests")
        // `result` waits for the task however the caller is cancelled, so
        // the admission ends only once Rust returned.
        let outcome = await Task.detached(priority: .userInitiated) {
            [self] () -> KeyExchangeContactRequestsResult in
            var array = ContactRequestHandleArray()
            var report = PrivateContactRequestV2SyncReportFFI()
            // Keep the resolver and the store alive across the synchronous
            // FFI call, whose callbacks fire during it, and the wallet, whose
            // `deinit` destroys `handle`.
            let result = withExtendedLifetime((self, coreSigner, secretStore)) {
                platform_wallet_sync_private_contact_requests_v2(
                    handle,
                    coreSigner.handle,
                    secretStore.handle,
                    &array,
                    &report
                )
            }
            defer { platform_wallet_contact_request_handle_array_free(&array) }
            try result.check()
            return try KeyExchangeContactRequestsResult(
                ffi: report, requests: ContactRequest.owned(from: array))
        }.result
        await manager?.finishNativeOp()
        return try outcome.get()
    }

    /// How `identityId`, one of this wallet's identities, sends a contact
    /// request to `contactId` now, or replies to one from it. Rust decides, so
    /// a host holds no protocol version of its own; it reads the network's
    /// DashPay contract and both identities, proved, on every call. Bridges
    /// `platform_wallet_get_contact_request_route`.
    ///
    /// Without a `contactId` only the identity's own side is judged: ask again
    /// once the contact is known. Nothing is sent or paid. The call holds its
    /// manager's native-operation admission until Rust returned.
    ///
    /// - Throws: `.privateContactStoreNotRead` until
    ///   `syncKeyExchangeContactRequests(secretStore:)` has run in this
    ///   process, where the two identities may share a key exchange: run it and
    ///   ask again. `.identityNotFound` for an identity this wallet does not
    ///   hold, `.notFound` for a wallet handle Rust does not know,
    ///   `.invalidHandle` while the manager shuts down, `.invalidParameter`
    ///   for an id that is not 32 bytes, and the SDK's errors for a read that
    ///   failed.
    public func contactRequestRoute(
        identityId: Identifier,
        contactId: Identifier? = nil
    ) async throws -> ContactRequestRoute {
        let handle = self.handle
        // Held strongly for the call, so the manager outlives the finish.
        let manager = self.manager
        try await manager?.admitNativeOp("contactRequestRoute")
        // `result` waits for the task however the caller is cancelled, so
        // the admission ends only once Rust returned.
        let outcome = await Task.detached(priority: .userInitiated) {
            [self] () -> ContactRequestRoute in
            var route = UInt8.max
            // Keep the wallet alive: its `deinit` destroys `handle`.
            try withExtendedLifetime(self) {
                try identityId.withFFIBytes { identityPtr in
                    guard let contactId else {
                        try platform_wallet_get_contact_request_route(
                            handle, identityPtr, nil, &route
                        ).check()
                        return
                    }
                    try contactId.withFFIBytes { contactPtr in
                        try platform_wallet_get_contact_request_route(
                            handle, identityPtr, contactPtr, &route
                        ).check()
                    }
                }
            }
            return try ContactRequestRoute(ffi: route)
        }.result
        await manager?.finishNativeOp()
        return try outcome.get()
    }
}

extension ManagedIdentity {
    /// Whether a contact request through a key exchange from this identity to
    /// `contactId` is being paid for, or was paid for and is not read back yet.
    /// Show the contact as pending while it is. Bridges
    /// `managed_identity_is_key_exchange_request_pending`.
    ///
    /// This identity is a snapshot, so take a new one
    /// (`ManagedPlatformWallet.managedIdentity(identityId:)`) for each read.
    /// A `ManagedPlatformWallet.syncKeyExchangeContactRequests` that reads the
    /// request ends it. One that returns without doing so says nothing about
    /// the payment, so read this again after each.
    ///
    /// `ManagedPlatformWallet.privatePairHeld(senderId:recipientId:)` is true
    /// for these requests and for the older private ones: that is the read
    /// that says whether to offer a send. This one tells the two apart, as a
    /// different sync ends each.
    ///
    /// A payment that never executes leaves it true until the next send through
    /// a key exchange to the contact. Rust decides about such a send itself: it
    /// refuses one while the earlier payment may still land, and a `.first`
    /// finds a request that did.
    ///
    /// After a restart it is true again for a payment that may still land, once
    /// the wallet is bound to its shielded store. It is false for one that was
    /// seen to execute and whose request was not read back before the restart.
    public func isKeyExchangeRequestPending(contactId: Identifier) throws -> Bool {
        var pending = false
        try contactId.withFFIBytes { idPtr in
            try managed_identity_is_key_exchange_request_pending(handle, idPtr, &pending).check()
        }
        return pending
    }
}

extension PlatformWalletManager {
    /// Send a contact request through a key exchange from `senderIdentityId`,
    /// one of the wallet's identities, to `recipientIdentityId`, paid from
    /// `account`'s shielded notes, so nothing on chain names either identity.
    /// One payment writes the request, and the key exchange it is written
    /// under when the two have none. Bridges
    /// `platform_wallet_manager_send_private_contact_request_v2`.
    ///
    /// `intent` is the user's: `.first` adds a contact and finds a request
    /// already sent, `.rotation` sends another one. The result says whether this
    /// call paid.
    /// `resolver` supplies the Orchard spend authority and the sender's keys,
    /// which stay Rust-side; no identity signer is needed. `secretStore` keeps
    /// the wrapping key.
    ///
    /// Read `payment?.delivery` of what it throws before the case:
    /// - `.notSent`: refused before the payment. `payment?.isRetryable` says
    ///   whether the same call may be run again. The cases are those of
    ///   `sendKeyExchange` (`.keyExchangeNoShieldedFunds`,
    ///   `.keyExchangeShieldedBalanceNotKnown`, `.keyExchangeSigningKeyMissing`,
    ///   `.keyExchangeRecipientUnavailable`, `.keyExchangePending`,
    ///   `.keyExchangeReadNotSettled`, `.keyExchangeSigningTurnedOff`),
    ///   `.keyExchangeRequestsUsedUp`, and `.privateContactRequestPending` for
    ///   an earlier request to the contact that is not settled.
    /// - `.maybeSent`: do not send again. `.privateContactRequestPending` is
    ///   then this request, paid for and not read back yet, which a later
    ///   `syncKeyExchangeContactRequests` reads; `.shieldedSpendUnconfirmed`
    ///   means the payment may already be on chain.
    public func sendKeyExchangeContactRequest(
        walletId: Data,
        resolver: MnemonicResolver,
        secretStore: KeyExchangeSecretStore,
        account: UInt32 = 0,
        senderIdentityId: Identifier,
        recipientIdentityId: Identifier,
        intent: KeyExchangeRequestIntent,
        accountLabel: String? = nil
    ) async throws -> KeyExchangeRequestOutcome {
        try await sendKeyExchangeContactRequest(
            walletId: walletId, resolver: resolver, secretStore: secretStore, account: account,
            senderIdentityId: senderIdentityId, recipientIdentityId: recipientIdentityId,
            intent: intent, accountLabel: accountLabel, waitEvidence: .discard
        ).value
    }

    /// ``sendKeyExchangeContactRequest(walletId:resolver:secretStore:account:senderIdentityId:recipientIdentityId:intent:accountLabel:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// outcome, as the plain call returns it. Refuses, fails and succeeds
    /// exactly as the plain call does. An error does not by itself mean that
    /// nothing was sent: read its payment class
    /// (`PlatformWalletError.payment`). After a `.maybeSent` error
    /// (`.privateContactRequestPending` for this request,
    /// `.shieldedSpendUnconfirmed`) do not send again.
    ///
    /// The request is one state transition, a private document create that
    /// appends the request and, where the request starts one, its key
    /// exchange. Its step,
    /// ``WalletWriteStep/dashpayKeyExchangeContactRequest``, holds what the
    /// wait for that payment established when this call paid. Where the
    /// wallet had sent the request and nothing was paid, the evidence has no
    /// steps, which says that this call holds no result of a wait, never
    /// that nothing was sent.
    ///
    /// It is paid from the shielded pool. A
    /// ``WalletWriteStep/dashpayKeyExchangeContactRequest`` step that holds
    /// a wait means this call paid: the payment was submitted and its wait
    /// came back. ``WalletWriteAbsentWait/earlierResultAdopted`` or no steps
    /// mean that this call paid nothing. The proof in that wait shows the
    /// state the payment affects (its notes spent), which alone does not
    /// prove that this transition executed; a verified receipt of its
    /// success, when the node sent one, does: the step's
    /// ``WaitEvidence/executionProved`` says which. Once the wait came back,
    /// the wallet marks the payment's notes spent. They stay reserved until
    /// the next scan or shielded sync settles them in two cases: the
    /// confirmed activity row did not reach the host, or that local
    /// spent-state update failed. After a thrown `.shieldedSpendUnconfirmed`
    /// the notes stay reserved until a shielded sync settles them. The app
    /// must not start another write for it, but the wallet may rebroadcast
    /// the same saved transition during a later shielded sync, so it can
    /// still land later; that is not a second payment.
    public func sendKeyExchangeContactRequestWithWaitResult(
        walletId: Data,
        resolver: MnemonicResolver,
        secretStore: KeyExchangeSecretStore,
        account: UInt32 = 0,
        senderIdentityId: Identifier,
        recipientIdentityId: Identifier,
        intent: KeyExchangeRequestIntent,
        accountLabel: String? = nil
    ) async throws -> WalletWriteResult<KeyExchangeRequestOutcome> {
        let (value, evidence) = try await sendKeyExchangeContactRequest(
            walletId: walletId, resolver: resolver, secretStore: secretStore, account: account,
            senderIdentityId: senderIdentityId, recipientIdentityId: recipientIdentityId,
            intent: intent, accountLabel: accountLabel, waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func sendKeyExchangeContactRequest<Evidence>(
        walletId: Data,
        resolver: MnemonicResolver,
        secretStore: KeyExchangeSecretStore,
        account: UInt32,
        senderIdentityId: Identifier,
        recipientIdentityId: Identifier,
        intent: KeyExchangeRequestIntent,
        accountLabel: String?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: KeyExchangeRequestOutcome, evidence: Evidence) {
        if let accountLabel { try KeyDerivation.requireNoNUL(accountLabel, "accountLabel") }
        let handle = try keyExchangeContactRequestHandle(walletId: walletId, resolver: resolver)
        // Counted as the other native manager operations are, so a teardown
        // waits for this call to return before it frees the manager.
        try admitNativeOp("sendKeyExchangeContactRequest")
        defer { finishNativeOp() }
        return try await Task.detached(priority: .userInitiated) {
            () -> (value: KeyExchangeRequestOutcome, evidence: Evidence) in
            var requestHandle: Handle = NULL_HANDLE
            var outcome = UInt8.max
            // Guaranteed keepalive of the resolver and the store across the
            // FFI call, whose callbacks fire during it.
            return try waitEvidence.walletCall({ waitResultOut -> PlatformWalletFFIResult in
                try withExtendedLifetime((resolver, secretStore)) {
                    try walletId.withFFIBytes { widPtr in
                        try senderIdentityId.withFFIBytes { senderPtr in
                            try recipientIdentityId.withFFIBytes { recipientPtr in
                                KeyDerivation.withOptionalCString(accountLabel) { labelPtr in
                                    platform_wallet_manager_send_private_contact_request_v2_with_wait_result(
                                        handle,
                                        widPtr,
                                        resolver.handle,
                                        secretStore.handle,
                                        account,
                                        senderPtr,
                                        recipientPtr,
                                        intent.ffi,
                                        labelPtr,
                                        &requestHandle,
                                        &outcome,
                                        waitResultOut
                                    )
                                }
                            }
                        }
                    }
                }
            }, value: {
                return try PlatformWalletError.readingPaidOutput {
                    try KeyExchangeRequestOutcome(
                        ffi: outcome, request: ContactRequest(handle: requestHandle))
                }
            })
        }.value
    }

    /// Send a first contact request through a key exchange from `senderIdentityId`
    /// to `recipientIdentityId`, the owner of `contactCode`, the text of a scanned
    /// contact code, where the route says so (`ContactRequestRoute.keyExchange`).
    /// It is paid for, answered
    /// and refused as
    /// `sendKeyExchangeContactRequest(walletId:resolver:secretStore:account:senderIdentityId:recipientIdentityId:intent:accountLabel:)`
    /// with `.first`. Bridges
    /// `platform_wallet_manager_send_private_contact_request_v2_from_code`.
    ///
    /// `recipientIdentityId` is the identity the user was asked about. Rust looks the
    /// code's username up again, and refuses as `.shieldedTipRecipientMismatch`,
    /// `.notSent`, where it names another identity by now: ask the user again, about
    /// that one.
    ///
    /// The request carries the proof that it came from the code where the code holds
    /// a key for this kind of request: `ContactRequest.hasContactCodeProof()` of the
    /// outcome's request says whether it does.
    ///
    /// It throws as that send does. A code that cannot be read, one whose username
    /// names no identity, and a request that has to go with one of DashPay's older
    /// types, which `ManagedPlatformWallet.sendContactRequestFromQR` sends, are
    /// refused as `.notSent`.
    public func sendKeyExchangeContactRequest(
        walletId: Data,
        resolver: MnemonicResolver,
        secretStore: KeyExchangeSecretStore,
        account: UInt32 = 0,
        senderIdentityId: Identifier,
        recipientIdentityId: Identifier,
        contactCode: String
    ) async throws -> KeyExchangeRequestOutcome {
        try await sendKeyExchangeContactRequest(
            walletId: walletId, resolver: resolver, secretStore: secretStore, account: account,
            senderIdentityId: senderIdentityId, recipientIdentityId: recipientIdentityId,
            contactCode: contactCode, waitEvidence: .discard
        ).value
    }

    /// ``sendKeyExchangeContactRequest(walletId:resolver:secretStore:account:senderIdentityId:recipientIdentityId:contactCode:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// outcome, as the plain call returns it. Refuses, fails and succeeds
    /// exactly as the plain call does. An error does not by itself mean that
    /// nothing was sent: read its payment class
    /// (`PlatformWalletError.payment`). After a `.maybeSent` error
    /// (`.privateContactRequestPending` for this request,
    /// `.shieldedSpendUnconfirmed`) do not send again.
    ///
    /// The request is one state transition, a private document create that
    /// appends the request and, where the request starts one, its key
    /// exchange. Its step,
    /// ``WalletWriteStep/dashpayKeyExchangeContactRequest``, holds what the
    /// wait for that payment established when this call paid. Where the
    /// wallet had sent the request and nothing was paid, the evidence has no
    /// steps, which says that this call holds no result of a wait, never
    /// that nothing was sent.
    ///
    /// It is paid from the shielded pool. A
    /// ``WalletWriteStep/dashpayKeyExchangeContactRequest`` step that holds
    /// a wait means this call paid: the payment was submitted and its wait
    /// came back. ``WalletWriteAbsentWait/earlierResultAdopted`` or no steps
    /// mean that this call paid nothing. The proof in that wait shows the
    /// state the payment affects (its notes spent), which alone does not
    /// prove that this transition executed; a verified receipt of its
    /// success, when the node sent one, does: the step's
    /// ``WaitEvidence/executionProved`` says which. Once the wait came back,
    /// the wallet marks the payment's notes spent. They stay reserved until
    /// the next scan or shielded sync settles them in two cases: the
    /// confirmed activity row did not reach the host, or that local
    /// spent-state update failed. After a thrown `.shieldedSpendUnconfirmed`
    /// the notes stay reserved until a shielded sync settles them. The app
    /// must not start another write for it, but the wallet may rebroadcast
    /// the same saved transition during a later shielded sync, so it can
    /// still land later; that is not a second payment.
    public func sendKeyExchangeContactRequestWithWaitResult(
        walletId: Data,
        resolver: MnemonicResolver,
        secretStore: KeyExchangeSecretStore,
        account: UInt32 = 0,
        senderIdentityId: Identifier,
        recipientIdentityId: Identifier,
        contactCode: String
    ) async throws -> WalletWriteResult<KeyExchangeRequestOutcome> {
        let (value, evidence) = try await sendKeyExchangeContactRequest(
            walletId: walletId, resolver: resolver, secretStore: secretStore, account: account,
            senderIdentityId: senderIdentityId, recipientIdentityId: recipientIdentityId,
            contactCode: contactCode, waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func sendKeyExchangeContactRequest<Evidence>(
        walletId: Data,
        resolver: MnemonicResolver,
        secretStore: KeyExchangeSecretStore,
        account: UInt32,
        senderIdentityId: Identifier,
        recipientIdentityId: Identifier,
        contactCode: String,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: KeyExchangeRequestOutcome, evidence: Evidence) {
        // The C text would end at it
        try KeyDerivation.requireNoNUL(contactCode, "contactCode")
        let handle = try keyExchangeContactRequestHandle(walletId: walletId, resolver: resolver)
        try admitNativeOp("sendKeyExchangeContactRequestFromCode")
        defer { finishNativeOp() }
        return try await Task.detached(priority: .userInitiated) {
            () -> (value: KeyExchangeRequestOutcome, evidence: Evidence) in
            var requestHandle: Handle = NULL_HANDLE
            var outcome = UInt8.max
            // Guaranteed keepalive of the resolver and the store across the
            // FFI call, whose callbacks fire during it.
            return try waitEvidence.walletCall({ waitResultOut -> PlatformWalletFFIResult in
                try withExtendedLifetime((resolver, secretStore)) {
                    try walletId.withFFIBytes { widPtr in
                        try senderIdentityId.withFFIBytes { senderPtr in
                            try recipientIdentityId.withFFIBytes { recipientPtr in
                                platform_wallet_manager_send_private_contact_request_v2_from_code_with_wait_result(
                                    handle,
                                    widPtr,
                                    resolver.handle,
                                    secretStore.handle,
                                    account,
                                    senderPtr,
                                    recipientPtr,
                                    contactCode,
                                    &requestHandle,
                                    &outcome,
                                    waitResultOut
                                )
                            }
                        }
                    }
                }
            }, value: {
                return try PlatformWalletError.readingPaidOutput {
                    try KeyExchangeRequestOutcome(
                        ffi: outcome, request: ContactRequest(handle: requestHandle))
                }
            })
        }.value
    }

    /// Accept `request`, a contact request of any type to one of the wallet's
    /// identities, with a request through a key exchange to its sender, paid
    /// from `account`'s shielded notes. A request the wallet already sent to
    /// that identity, of any type, is taken as the reply, and nothing is paid:
    /// Rust does not say which of the two it was, so do not tell the user that
    /// a fee was paid. Bridges
    /// `platform_wallet_manager_accept_contact_request_v2`.
    ///
    /// `resolver` and `secretStore` as for
    /// `sendKeyExchangeContactRequest(walletId:resolver:secretStore:account:senderIdentityId:recipientIdentityId:intent:accountLabel:)`,
    /// and it throws as that does.
    public func acceptContactRequestThroughKeyExchange(
        walletId: Data,
        resolver: MnemonicResolver,
        secretStore: KeyExchangeSecretStore,
        account: UInt32 = 0,
        request: ContactRequest
    ) async throws -> EstablishedContact {
        try await acceptContactRequestThroughKeyExchange(
            walletId: walletId, resolver: resolver, secretStore: secretStore, account: account,
            request: request, waitEvidence: .discard
        ).value
    }

    /// ``acceptContactRequestThroughKeyExchange(walletId:resolver:secretStore:account:request:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// contact, as the plain call returns it. Refuses, fails and succeeds
    /// exactly as the plain call does. An error does not by itself mean that
    /// nothing was sent: read its payment class
    /// (`PlatformWalletError.payment`). After a `.maybeSent` error
    /// (`.privateContactRequestPending` for this request,
    /// `.shieldedSpendUnconfirmed`) do not send again.
    ///
    /// An accept sends one state transition at most, its reply. Its step,
    /// ``WalletWriteStep/dashpayKeyExchangeContactRequest``, holds what the
    /// wait for the reply's payment established. Where a request sent before
    /// was adopted as the reply and nothing was paid, the step is
    /// ``WalletWriteStep/dashpayContactRequest`` with
    /// ``WalletWriteAbsentWait/earlierResultAdopted`` for a public request
    /// that a proved read of this call returned, and the evidence has no
    /// steps for one the wallet only tracked. So the evidence says what the
    /// plain call does not: whether this call paid for a reply. No steps
    /// never mean that no reply was sent.
    ///
    /// It is paid from the shielded pool. A
    /// ``WalletWriteStep/dashpayKeyExchangeContactRequest`` step that holds
    /// a wait means this call paid: the payment was submitted and its wait
    /// came back. ``WalletWriteAbsentWait/earlierResultAdopted`` or no steps
    /// mean that this call paid nothing. The proof in that wait shows the
    /// state the payment affects (its notes spent), which alone does not
    /// prove that this transition executed; a verified receipt of its
    /// success, when the node sent one, does: the step's
    /// ``WaitEvidence/executionProved`` says which. Once the wait came back,
    /// the wallet marks the payment's notes spent. They stay reserved until
    /// the next scan or shielded sync settles them in two cases: the
    /// confirmed activity row did not reach the host, or that local
    /// spent-state update failed. After a thrown `.shieldedSpendUnconfirmed`
    /// the notes stay reserved until a shielded sync settles them. The app
    /// must not start another write for it, but the wallet may rebroadcast
    /// the same saved transition during a later shielded sync, so it can
    /// still land later; that is not a second payment.
    public func acceptContactRequestThroughKeyExchangeWithWaitResult(
        walletId: Data,
        resolver: MnemonicResolver,
        secretStore: KeyExchangeSecretStore,
        account: UInt32 = 0,
        request: ContactRequest
    ) async throws -> WalletWriteResult<EstablishedContact> {
        let (value, evidence) = try await acceptContactRequestThroughKeyExchange(
            walletId: walletId, resolver: resolver, secretStore: secretStore, account: account,
            request: request, waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func acceptContactRequestThroughKeyExchange<Evidence>(
        walletId: Data,
        resolver: MnemonicResolver,
        secretStore: KeyExchangeSecretStore,
        account: UInt32,
        request: ContactRequest,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: EstablishedContact, evidence: Evidence) {
        let handle = try keyExchangeContactRequestHandle(walletId: walletId, resolver: resolver)
        try admitNativeOp("acceptContactRequestThroughKeyExchange")
        defer { finishNativeOp() }
        return try await Task.detached(priority: .userInitiated) {
            () -> (value: EstablishedContact, evidence: Evidence) in
            var establishedHandle: Handle = NULL_HANDLE
            // The request too: its `deinit` destroys the handle.
            return try waitEvidence.walletCall({ waitResultOut -> PlatformWalletFFIResult in
                try withExtendedLifetime((resolver, secretStore, request)) {
                    try walletId.withFFIBytes { widPtr in
                        platform_wallet_manager_accept_contact_request_v2_with_wait_result(
                            handle,
                            widPtr,
                            resolver.handle,
                            secretStore.handle,
                            account,
                            request.handle,
                            &establishedHandle,
                            waitResultOut
                        )
                    }
                }
            }, value: {
                return EstablishedContact(handle: establishedHandle)
            })
        }.value
    }

    /// The manager handle the calls above take, once their arguments are
    /// ones Rust can be asked with.
    private func keyExchangeContactRequestHandle(
        walletId: Data,
        resolver: MnemonicResolver
    ) throws -> Handle {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle("PlatformWalletManager not configured")
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter("walletId must be exactly 32 bytes")
        }
        guard resolver.handle != nil else {
            throw PlatformWalletError.invalidParameter("MnemonicResolver has no handle")
        }
        return handle
    }
}
