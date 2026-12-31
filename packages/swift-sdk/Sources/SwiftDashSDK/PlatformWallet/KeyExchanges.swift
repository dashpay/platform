import DashSDKFFI
import Foundation

// Key exchanges (protocol version 16): the private entries two identities
// make a contact with. Rust reads, checks, writes and keeps them
// (`IdentityWallet::sync_key_exchanges`, `PlatformWallet::send_key_exchange`);
// this file only bridges. An exchange's secret stays in Rust, wrapped under a
// key the `KeyExchangeSecretStore` keeps; neither it nor the exchange's id is
// handed to Swift.

/// Whether a read of key exchanges, or of what is written under them, is
/// complete, and whether reading again can get further
/// (`KEY_EXCHANGE_READ_*`). Rust decides it for the read as a whole. Decide from
/// this alone what to do next: the counts beside it only say why.
public enum KeyExchangeReadDisposition: Sendable, Equatable {
    /// Everything the network held for the wallet's identities is read.
    case complete
    /// Something is left that another read right now would stop at again.
    /// Something else has to change first: the secure store is unlocked, a node
    /// that was behind catches up, or a secret that could not be opened can be.
    case blocked
    /// Something is left that another read may reach. Rust read a second time by
    /// itself where that helps, so do not loop.
    case readAgain

    init(ffi disposition: UInt8) throws {
        switch disposition {
        case UInt8(KEY_EXCHANGE_READ_COMPLETE): self = .complete
        case UInt8(KEY_EXCHANGE_READ_BLOCKED): self = .blocked
        case UInt8(KEY_EXCHANGE_READ_AGAIN): self = .readAgain
        default:
            throw PlatformWalletError.deserialization("Unknown read disposition \(disposition)")
        }
    }
}

/// What one key exchange sync found, as Rust counted it. `disposition` says
/// whether exchanges may be missing.
public struct KeyExchangeSyncResult: Equatable, Sendable {
    /// Entries processed, over all pages.
    public let entriesRead: UInt64
    /// Exchanges the sync added, one per identity that is a party to one.
    public let exchangesOpened: UInt64
    /// Entries left for a later sync.
    public let deferredEntries: UInt64
    /// Entries the sync's proved counts hold that no page served yet.
    public let entriesNotServed: UInt64
    /// The buckets whose pages were read.
    public let bucketsReadCount: UInt32
    /// Identities removed, or removed and loaded again, while the sync read
    /// for them.
    public let identitiesReplacedCount: UInt32
    /// Whether an exchange was left for later because the secure store was
    /// locked. Sync again once the device is unlocked.
    public let wrappingKeyUnavailable: Bool
    /// Whether the sync is complete, and whether another one can get further.
    public let disposition: KeyExchangeReadDisposition

    init(ffi: KeyExchangeSyncReportFFI) throws {
        self.entriesRead = ffi.entries_read
        self.exchangesOpened = ffi.exchanges_opened
        self.deferredEntries = ffi.deferred_entries
        self.entriesNotServed = ffi.entries_not_served
        self.bucketsReadCount = ffi.buckets_read_count
        self.identitiesReplacedCount = ffi.identities_replaced_count
        self.wrappingKeyUnavailable = ffi.wrapping_key_unavailable
        self.disposition = try KeyExchangeReadDisposition(ffi: ffi.disposition)
    }
}

/// A key exchange one of the wallet's identities keeps: read from its bucket,
/// proved and checked by Rust. Named by where its entry is (`bucket`,
/// `position`), never by its id.
public struct KeyExchange: Equatable, Sendable {
    /// The other party of the exchange.
    public let counterpartyId: Identifier
    /// Whether the identity that keeps the exchange wrote it; otherwise it
    /// was written to it.
    public let initiatedByOwner: Bool
    /// The initiator's key that signed the exchange.
    public let initiatorKeyId: UInt32
    /// The recipient's key the exchange was written to.
    public let recipientKeyId: UInt32
    /// The bucket the entry is in.
    public let bucket: UInt8
    /// The entry's position in its bucket.
    public let position: UInt64
    /// The height of the block that appended the entry.
    public let blockHeight: UInt64
    /// The time of that block, in milliseconds since the Unix epoch.
    public let blockTimeMs: UInt64

    init(ffi: KeyExchangeFFI) {
        self.counterpartyId = withUnsafeBytes(of: ffi.counterparty_id) { Data($0) }
        self.initiatedByOwner = ffi.initiated_by_owner
        self.initiatorKeyId = ffi.initiator_key_id
        self.recipientKeyId = ffi.recipient_key_id
        self.bucket = ffi.bucket
        self.position = ffi.position
        self.blockHeight = ffi.block_height
        self.blockTimeMs = ffi.block_time_ms
    }

    /// The rows of an array Rust filled, copied out. The caller frees the
    /// array.
    static func rows(of array: KeyExchangeArrayFFI) -> [KeyExchange] {
        guard let items = array.items, array.count > 0 else { return [] }
        return UnsafeBufferPointer(start: items, count: Int(array.count)).map(KeyExchange.init(ffi:))
    }
}

/// A key exchange a send wrote and spent notes for.
public struct KeyExchangeSendResult: Equatable, Sendable {
    /// Whether Rust read the entry back from its bucket, proved, and keeps
    /// the exchange. When false the notes are spent and the entry is not read
    /// back yet: write nothing under the exchange and do not send again; a
    /// later `syncKeyExchanges` reads it, and `keyExchanges(ownerId:)` then
    /// lists it.
    public let proved: Bool
    /// The bucket the entry was appended to.
    public let bucket: UInt8
    /// The initiator's key that signed the exchange.
    public let initiatorKeyId: UInt32
    /// The recipient's key the exchange was written to.
    public let recipientKeyId: UInt32

    init(ffi: KeyExchangeSentFFI) {
        self.proved = ffi.proved
        self.bucket = ffi.bucket
        self.initiatorKeyId = ffi.initiator_key_id
        self.recipientKeyId = ffi.recipient_key_id
    }
}

extension ManagedPlatformWallet {
    /// Read the key exchange buckets of every identity of this wallet and
    /// keep the exchanges written to them or by them. Bridges
    /// `platform_wallet_sync_key_exchanges`.
    ///
    /// The keys that open the entries stay in the Keychain mnemonic resolver
    /// Rust-side. Each exchange's secret is kept wrapped under the key
    /// `secretStore` holds. A locked store ends nothing: the result's
    /// `wrappingKeyUnavailable` is set and a later sync keeps what this one
    /// left. One sync runs at a time per wallet.
    ///
    /// The call holds its manager's native-operation admission until Rust
    /// returned: `shutdown()` waits for it, `deleteWallet` is refused
    /// meanwhile (so a sync cannot store a wrapping key for a wallet deleted
    /// under it), and it is refused once a shutdown began. A lock during a
    /// sync is Rust's to handle: the key is forgotten, and a page read after
    /// it asks the secure store again.
    ///
    /// - Throws: `.invalidHandle` while the manager shuts down,
    ///   `.invalidParameter` for a resolver that does not hold this
    ///   wallet's seed (no bucket is read), `.notFound` for a wallet handle
    ///   Rust does not know, and the SDK's errors for a page or an identity
    ///   that could not be read.
    public func syncKeyExchanges(
        secretStore: KeyExchangeSecretStore
    ) async throws -> KeyExchangeSyncResult {
        let handle = self.handle
        let coreSigner = MnemonicResolver()
        // Held strongly for the call, so the manager outlives the finish.
        let manager = self.manager
        try await manager?.admitNativeOp("syncKeyExchanges")
        // `result` waits for the task however the caller is cancelled, so
        // the admission ends only once Rust returned.
        let outcome = await Task.detached(priority: .userInitiated) { [self] () -> KeyExchangeSyncResult in
            var report = KeyExchangeSyncReportFFI()
            // Keep the resolver and the store alive across the synchronous
            // FFI call, whose callbacks fire during it, and the wallet, whose
            // `deinit` destroys `handle`.
            try withExtendedLifetime((self, coreSigner, secretStore)) {
                try platform_wallet_sync_key_exchanges(
                    handle,
                    coreSigner.handle,
                    secretStore.handle,
                    &report
                ).check()
            }
            return try KeyExchangeSyncResult(ffi: report)
        }.result
        await manager?.finishNativeOp()
        return try outcome.get()
    }

    /// The key exchanges `ownerId`, one of this wallet's identities, keeps,
    /// newest first. Bridges `platform_wallet_get_key_exchanges`: a read of
    /// Rust's memory, so it lists what the last `syncKeyExchanges` left.
    ///
    /// - Throws: `.identityNotFound` for an identity this wallet does not
    ///   hold, `.notFound` for a wallet handle Rust does not know.
    public func keyExchanges(ownerId: Identifier) throws -> [KeyExchange] {
        var array = KeyExchangeArrayFFI()
        let handle = self.handle
        let result = try ownerId.withFFIBytes { ownerPtr in
            platform_wallet_get_key_exchanges(handle, ownerPtr, &array)
        }
        defer { platform_wallet_key_exchange_array_free(&array) }
        try result.check()
        return KeyExchange.rows(of: array)
    }

    /// Drop the key exchange wrapping key Rust holds for this session: the
    /// next sync or send asks the secure store for the key again.
    /// `PlatformWalletManager.lockWallet(walletId:)` calls it for a loaded
    /// wallet; call it directly from a lock flow that does not go through
    /// that. Bridges
    /// `platform_wallet_forget_key_exchange_wrapping_key`.
    public func forgetKeyExchangeWrappingKey() throws {
        try platform_wallet_forget_key_exchange_wrapping_key(handle).check()
    }
}

extension PlatformWalletManager {
    /// Write a key exchange from `initiatorIdentityId`, one of the wallet's
    /// identities, to `recipientIdentityId`, paying for it from `account`'s
    /// shielded notes, so nothing on chain names either identity. Bridges
    /// `platform_wallet_manager_send_key_exchange`.
    ///
    /// `resolver` supplies the Orchard spend authority and the initiator's
    /// keys, which stay Rust-side. `secretStore` keeps the wrapping key: the
    /// send reads the wallet's buckets before it pays and again after.
    ///
    /// Rust refuses before anything is paid, each with `payment.delivery`
    /// `.notSent`: `.keyExchangeAlreadyEstablished`, `.keyExchangePending`,
    /// `.keyExchangeSigningKeyMissing`, `.keyExchangeRecipientUnavailable`,
    /// `.keyExchangeNoShieldedFunds`, `.keyExchangeShieldedBalanceNotKnown`
    /// (run the shielded sync first), `.keyExchangeSigningTurnedOff`,
    /// `.identityLookupFailed` (retry the signing key lookup by sending again), and
    /// `.keyExchangeReadNotSettled`, whose `payment.isRetryable` says whether
    /// to call again. `.shieldedSpendUnconfirmed` means the payment may
    /// already be on chain: do not send again.
    public func sendKeyExchange(
        walletId: Data,
        resolver: MnemonicResolver,
        secretStore: KeyExchangeSecretStore,
        account: UInt32 = 0,
        initiatorIdentityId: Identifier,
        recipientIdentityId: Identifier
    ) async throws -> KeyExchangeSendResult {
        try await sendKeyExchange(
            walletId: walletId, resolver: resolver, secretStore: secretStore, account: account,
            initiatorIdentityId: initiatorIdentityId, recipientIdentityId: recipientIdentityId,
            waitEvidence: .discard
        ).value
    }

    /// ``sendKeyExchange(walletId:resolver:secretStore:account:initiatorIdentityId:recipientIdentityId:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// result, as the plain call returns it. Refuses, fails and succeeds
    /// exactly as the plain call does. An error does not by itself mean that
    /// nothing was sent: read its payment class
    /// (`PlatformWalletError.payment`). After `.shieldedSpendUnconfirmed`
    /// the payment may already be on chain: do not send it again.
    ///
    /// A key exchange is one state transition, the private document create
    /// that appends it. Its step, ``WalletWriteStep/keyExchange``, holds
    /// what the wait for that payment established. A send that succeeds
    /// always paid and waited, so its steps are never empty.
    ///
    /// It is paid from the shielded pool. A ``WalletWriteStep/keyExchange``
    /// step that holds a wait means this call paid: the payment was
    /// submitted and its wait came back. The proof in that wait shows the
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
    public func sendKeyExchangeWithWaitResult(
        walletId: Data,
        resolver: MnemonicResolver,
        secretStore: KeyExchangeSecretStore,
        account: UInt32 = 0,
        initiatorIdentityId: Identifier,
        recipientIdentityId: Identifier
    ) async throws -> WalletWriteResult<KeyExchangeSendResult> {
        let (value, evidence) = try await sendKeyExchange(
            walletId: walletId, resolver: resolver, secretStore: secretStore, account: account,
            initiatorIdentityId: initiatorIdentityId, recipientIdentityId: recipientIdentityId,
            waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func sendKeyExchange<Evidence>(
        walletId: Data,
        resolver: MnemonicResolver,
        secretStore: KeyExchangeSecretStore,
        account: UInt32,
        initiatorIdentityId: Identifier,
        recipientIdentityId: Identifier,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: KeyExchangeSendResult, evidence: Evidence) {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle("PlatformWalletManager not configured")
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter("walletId must be exactly 32 bytes")
        }
        guard resolver.handle != nil else {
            throw PlatformWalletError.invalidParameter("MnemonicResolver has no handle")
        }
        let handle = self.handle
        // Counted as the other native manager operations are, so a teardown
        // waits for this call to return before it frees the manager.
        try admitNativeOp("sendKeyExchange")
        defer { finishNativeOp() }
        return try await Task.detached(priority: .userInitiated) {
            () -> (value: KeyExchangeSendResult, evidence: Evidence) in
            var sent = KeyExchangeSentFFI()
            // Guaranteed keepalive of the resolver and the store across the
            // FFI call, whose callbacks fire during it.
            return try waitEvidence.walletCall({ waitResultOut -> PlatformWalletFFIResult in
                try withExtendedLifetime((resolver, secretStore)) {
                    try walletId.withFFIBytes { widPtr in
                        try initiatorIdentityId.withFFIBytes { initiatorPtr in
                            try recipientIdentityId.withFFIBytes { recipientPtr in
                                platform_wallet_manager_send_key_exchange_with_wait_result(
                                    handle,
                                    widPtr,
                                    resolver.handle,
                                    secretStore.handle,
                                    account,
                                    initiatorPtr,
                                    recipientPtr,
                                    &sent,
                                    waitResultOut
                                )
                            }
                        }
                    }
                }
            }, value: {
                return KeyExchangeSendResult(ffi: sent)
            })
        }.value
    }
}
