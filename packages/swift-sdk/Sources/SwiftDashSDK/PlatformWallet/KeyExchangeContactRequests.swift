import DashSDKFFI
import Foundation

// DashPay contact requests through a key exchange (protocol version 16,
// `privateContactRequestV2`), which that version adds beside `contactRequest`
// and `privateContactRequest`. Rust reads them, opens them with the exchanges it keeps
// and tracks them as contact requests and contacts
// (`IdentityWallet::sync_private_contact_requests_v2`); this file only
// bridges. The persister stores them as it stores every other contact
// request, so a view that lists those lists these.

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
}
