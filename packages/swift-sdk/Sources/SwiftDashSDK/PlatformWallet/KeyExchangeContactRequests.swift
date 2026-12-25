import DashSDKFFI
import Foundation

// DashPay contact requests through a key exchange (protocol version 16,
// `privateContactRequestV2`), which that version adds beside `contactRequest`
// and `privateContactRequest`. Rust decides the route for an identity
// (`IdentityWallet::contact_request_route`), sends and accepts requests
// (`PlatformWallet::send_private_contact_request_v2`,
// `send_private_contact_request_v2_from_qr`, `accept_contact_request_v2`), and
// reads and tracks them (`IdentityWallet::sync_private_contact_requests_v2`);
// this file only bridges. The persister stores them as it stores every other
// contact request, so a view that lists those lists these.

/// How an identity sends a contact request to a contact now, or accepts one
/// from it (`ContactRequestRouteFFI`).
public enum ContactRequestRoute: Sendable, Equatable {
    /// DashPay's older request types, public or private: the only ones that
    /// give the contact a key Core can pay.
    case classical
    /// Through a key exchange, paid from shielded notes.
    case keyExchange
    /// The request has to go through a key exchange, and the identity lacks a
    /// key for one. Add its key exchange keys first.
    case keyExchangeKeysMissing

    init(ffi raw: UInt8) throws {
        switch raw {
        case 0: self = .classical
        case 1: self = .keyExchange
        case 2: self = .keyExchangeKeysMissing
        default:
            throw PlatformWalletError.deserialization("Unknown contact request route \(raw)")
        }
    }
}

/// What one read of the contact requests through a key exchange found, as
/// Rust counted it.
///
/// The read left nothing for a later one when `entriesNotYet`,
/// `entriesNotServed`, `identitiesWaitingCount`, `unpersistedIdentityCount`
/// and `identitiesReplacedCount` are all 0.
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

    init(ffi: PrivateContactRequestV2SyncReportFFI, requests: [ContactRequest]) {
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
    /// left.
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
            return KeyExchangeContactRequestsResult(
                ffi: report, requests: ContactRequest.owned(from: array))
        }.result
        await manager?.finishNativeOp()
        return try outcome.get()
    }

    /// How `identityId`, one of this wallet's identities, sends a contact
    /// request to `contactId` now, or accepts one from it. Rust reads the
    /// network's DashPay contract and both identities, proved, on every call.
    /// Without a `contactId` only the identity's own side is judged: ask again
    /// once the contact is known. Bridges
    /// `platform_wallet_get_contact_request_route`.
    ///
    /// Holds its manager's native-operation admission until Rust returns.
    ///
    /// - Throws: `.invalidParameter` if either id is not 32 bytes,
    ///   `.invalidHandle` while the manager shuts down, `.notFound` for a
    ///   wallet handle Rust does not know, `.identityNotFound` for an identity
    ///   not held by this wallet, and SDK errors if the contract cannot be read.
    public func contactRequestRoute(
        identityId: Identifier,
        contactId: Identifier? = nil
    ) async throws -> ContactRequestRoute {
        try await readContactRequestRoute(
            identityId: identityId, contactId: contactId, qrURI: nil)
    }

    /// `contactRequestRoute(identityId:contactId:)` to the identity whose
    /// auto-accept QR text is `qrURI`.
    public func contactRequestRoute(
        identityId: Identifier,
        qrURI: String
    ) async throws -> ContactRequestRoute {
        try await readContactRequestRoute(identityId: identityId, contactId: nil, qrURI: qrURI)
    }

    private func readContactRequestRoute(
        identityId: Identifier,
        contactId: Identifier?,
        qrURI: String?
    ) async throws -> ContactRequestRoute {
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "identityId must be 32 bytes, got \(identityId.count)"
            )
        }
        if let contactId, contactId.count != 32 {
            throw PlatformWalletError.invalidParameter(
                "contactId must be 32 bytes, got \(contactId.count)"
            )
        }
        let handle = self.handle
        // Held strongly for the call, so the manager outlives the finish.
        let manager = self.manager
        try await manager?.admitNativeOp("contactRequestRoute")
        // `result` waits for the task however the caller is cancelled, so
        // the admission ends only once Rust returned.
        let outcome = await Task.detached(priority: .userInitiated) {
            [self] () -> ContactRequestRoute in
            var raw: UInt8 = 0
            try withExtendedLifetime(self) {
                try identityId.withFFIBytes { idPtr in
                    try KeyDerivation.withOptionalCString(qrURI) { uriPtr in
                        func read(_ contactPtr: UnsafePointer<UInt8>?) throws {
                            try platform_wallet_get_contact_request_route(
                                handle,
                                idPtr,
                                contactPtr,
                                uriPtr,
                                &raw
                            ).check()
                        }
                        if let contactId {
                            try contactId.withFFIBytes { try read($0) }
                        } else {
                            try read(nil)
                        }
                    }
                }
            }
            return try ContactRequestRoute(ffi: raw)
        }.result
        await manager?.finishNativeOp()
        return try outcome.get()
    }
}

extension PlatformWalletManager {
    /// Send a contact request through a key exchange from `senderIdentityId`
    /// to `recipientIdentityId`, paid from `account`'s shielded notes so
    /// nothing on chain names either identity. One payment writes the request,
    /// and the key exchange when the two have none; sending again to an
    /// identity that has one rotates the shielded payment address. Bridges
    /// `platform_wallet_manager_send_private_contact_request_v2`.
    ///
    /// `resolver` supplies the Orchard spend authority and the sender's keys
    /// Rust-side; no identity signer is needed. `secretStore` keeps the
    /// wrapping key.
    ///
    /// Refusals before payment carry `payment.delivery == .notSent` with the
    /// codes listed on `sendKeyExchange` (`.keyExchangePending`,
    /// `.keyExchangeSigningKeyMissing`, `.keyExchangeRecipientUnavailable`,
    /// `.keyExchangeNoShieldedFunds`, `.keyExchangeShieldedBalanceNotKnown`,
    /// `.keyExchangeSigningTurnedOff`, `.keyExchangeReadNotSettled`) and
    /// `.privateContactRequestPending` while an earlier request is pending.
    /// Do not send again on `.shieldedSpendUnconfirmed` (the payment may
    /// already be on chain) or `.privateContactRequestPending` with
    /// `payment.delivery == .maybeSent` (the request is paid for and not read
    /// back yet; a later `syncKeyExchangeContactRequests` reads it).
    public func sendKeyExchangeContactRequest(
        walletId: Data,
        resolver: MnemonicResolver,
        secretStore: KeyExchangeSecretStore,
        account: UInt32 = 0,
        senderIdentityId: Identifier,
        recipientIdentityId: Identifier,
        accountLabel: String? = nil
    ) async throws -> ContactRequest {
        let handle = try keyExchangeContactRequestManagerHandle(
            walletId: walletId,
            resolver: resolver
        )
        try admitNativeOp("sendKeyExchangeContactRequest")
        defer { finishNativeOp() }
        let requestHandle: Handle = try await Task.detached(priority: .userInitiated) {
            () -> Handle in
            var outHandle: Handle = NULL_HANDLE
            // Keep the resolver and the store alive across the FFI call,
            // whose callbacks fire during it.
            try withExtendedLifetime((resolver, secretStore)) {
                try walletId.withFFIBytes { widPtr in
                    try senderIdentityId.withFFIBytes { senderPtr in
                        try recipientIdentityId.withFFIBytes { recipientPtr in
                            try KeyDerivation.withOptionalCString(accountLabel) { labelPtr in
                                try platform_wallet_manager_send_private_contact_request_v2(
                                    handle,
                                    widPtr,
                                    resolver.handle,
                                    secretStore.handle,
                                    account,
                                    senderPtr,
                                    recipientPtr,
                                    labelPtr,
                                    &outHandle
                                ).check()
                            }
                        }
                    }
                }
            }
            guard outHandle != NULL_HANDLE else {
                throw PlatformWalletError.walletOperation(
                    "contact request handle not returned",
                    payment: .handbackFailure
                )
            }
            return outHandle
        }.value
        return ContactRequest(handle: requestHandle)
    }

    /// Send a contact request through a key exchange to the owner of an
    /// auto-accept QR (`dash:?du=<username>&dapk=<key>`), paid from
    /// `account`'s shielded notes. Bridges
    /// `platform_wallet_manager_send_private_contact_request_v2_from_qr`.
    ///
    /// Refusals before payment and "do not send again" outcomes
    /// (`.shieldedSpendUnconfirmed`, `.privateContactRequestPending` with
    /// `payment.delivery == .maybeSent`) follow
    /// `sendKeyExchangeContactRequest(walletId:resolver:secretStore:account:senderIdentityId:recipientIdentityId:accountLabel:)`.
    public func sendKeyExchangeContactRequest(
        walletId: Data,
        resolver: MnemonicResolver,
        secretStore: KeyExchangeSecretStore,
        account: UInt32 = 0,
        senderIdentityId: Identifier,
        qrURI: String
    ) async throws -> ContactRequest {
        let handle = try keyExchangeContactRequestManagerHandle(
            walletId: walletId,
            resolver: resolver
        )
        try admitNativeOp("sendKeyExchangeContactRequestFromQR")
        defer { finishNativeOp() }
        let requestHandle: Handle = try await Task.detached(priority: .userInitiated) {
            () -> Handle in
            var outHandle: Handle = NULL_HANDLE
            try withExtendedLifetime((resolver, secretStore)) {
                try walletId.withFFIBytes { widPtr in
                    try senderIdentityId.withFFIBytes { senderPtr in
                        try qrURI.withCString { uriPtr in
                            try platform_wallet_manager_send_private_contact_request_v2_from_qr(
                                handle,
                                widPtr,
                                resolver.handle,
                                secretStore.handle,
                                account,
                                senderPtr,
                                uriPtr,
                                &outHandle
                            ).check()
                        }
                    }
                }
            }
            guard outHandle != NULL_HANDLE else {
                throw PlatformWalletError.walletOperation(
                    "contact request handle not returned",
                    payment: .handbackFailure
                )
            }
            return outHandle
        }.value
        return ContactRequest(handle: requestHandle)
    }

    /// Accept an incoming contact request of any type by replying through a
    /// key exchange, paid from `account`'s shielded notes (a reply already
    /// sent is adopted with nothing paid). Bridges
    /// `platform_wallet_manager_accept_contact_request_v2`.
    ///
    /// Refusals before payment and "do not send again" outcomes
    /// (`.shieldedSpendUnconfirmed`, `.privateContactRequestPending` with
    /// `payment.delivery == .maybeSent`) follow
    /// `sendKeyExchangeContactRequest(walletId:resolver:secretStore:account:senderIdentityId:recipientIdentityId:accountLabel:)`.
    public func acceptContactRequestThroughKeyExchange(
        walletId: Data,
        resolver: MnemonicResolver,
        secretStore: KeyExchangeSecretStore,
        account: UInt32 = 0,
        request: ContactRequest
    ) async throws -> EstablishedContact {
        let handle = try keyExchangeContactRequestManagerHandle(
            walletId: walletId,
            resolver: resolver
        )
        try admitNativeOp("acceptContactRequestThroughKeyExchange")
        defer { finishNativeOp() }
        let requestHandle = request.handle
        let establishedHandle: Handle = try await Task.detached(priority: .userInitiated) {
            () -> Handle in
            var outHandle: Handle = NULL_HANDLE
            // Keep the resolver, store, and request alive across the FFI call.
            try withExtendedLifetime((resolver, secretStore, request)) {
                try walletId.withFFIBytes { widPtr in
                    try platform_wallet_manager_accept_contact_request_v2(
                        handle,
                        widPtr,
                        resolver.handle,
                        secretStore.handle,
                        account,
                        requestHandle,
                        &outHandle
                    ).check()
                }
            }
            guard outHandle != NULL_HANDLE else {
                throw PlatformWalletError.walletOperation(
                    "established contact handle not returned",
                    payment: .handbackFailure
                )
            }
            return outHandle
        }.value
        return EstablishedContact(handle: establishedHandle)
    }

    private func keyExchangeContactRequestManagerHandle(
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
