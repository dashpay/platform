import Foundation
import DashSDKFFI

/// A managed wallet created by `PlatformWalletManager`.
///
/// Provides access to sub-wallets (platform addresses, core, identity, etc.)
/// and lock-free balance reads.
///
/// `@unchecked Sendable`: the only instance state is an immutable
/// `Handle` (UInt64), an immutable 32-byte `walletId` and a weak
/// `manager` reference written once at `init` (weak loads are atomic).
/// All mutable state lives behind the Rust-side
/// `Arc<RwLock<WalletManager<...>>>`, which is already thread-safe. Making
/// the class Sendable lets call sites `await` async FFI methods from
/// `@MainActor` contexts without having to juggle `Task.detached { ... }`
/// wrappers.
public final class ManagedPlatformWallet: @unchecked Sendable {
    let handle: Handle

    /// The 32-byte wallet identifier.
    public let walletId: Data

    /// The manager that made this wallet, `nil` for one made outside a
    /// manager. Weak, so a wallet does not keep its manager alive. Handed to
    /// `platformAddressWallet()`, whose async calls hold this manager's
    /// native-operation admission so its `shutdown()` waits for them.
    weak var manager: PlatformWalletManager?

    init(handle: Handle, walletId: Data, manager: PlatformWalletManager? = nil) {
        self.handle = handle
        self.walletId = walletId
        self.manager = manager
    }

    deinit {
        _ = platform_wallet_destroy(handle)
    }

    /// Read a managed identity's credit balance from Platform and persist it.
    /// This read-only operation requires no signer or wallet unlock.
    public func refreshIdentityBalance(identityId: Identifier) async throws -> UInt64 {
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter("identityId must be 32 bytes")
        }
        return try await Task.detached(priority: .userInitiated) { [self] in
            try withExtendedLifetime(self) {
                var balance: UInt64 = 0
                let result = identityId.withUnsafeBytes { bytes in
                    platform_wallet_refresh_identity_balance(
                        handle,
                        bytes.bindMemory(to: UInt8.self).baseAddress!,
                        &balance
                    )
                }
                try result.check()
                return balance
            }
        }.value
    }

    // MARK: - Balance (lock-free)

    /// Wallet balance breakdown. These are atomic reads — no lock contention.
    public struct WalletBalance {
        /// The wallet's confirmed balance, for display and accounting. It is
        /// not what a payment can spend now: it counts the wallet's own change
        /// in the mempool before that change is confirmed or
        /// InstantSend-locked, and a payment does not spend such a coin. Gate
        /// a send on ``ManagedCoreWallet/pooledSpendableBalance(accountType:accountIndex:)``.
        public let spendable: UInt64
        public let unconfirmed: UInt64
        public let immature: UInt64
        public let locked: UInt64

        public var total: UInt64 {
            spendable + unconfirmed + immature + locked
        }
    }

    /// Read the current balance (lock-free atomic reads).
    public func balance() throws -> WalletBalance {
        var spendable: UInt64 = 0
        var unconfirmed: UInt64 = 0
        var immature: UInt64 = 0
        var locked: UInt64 = 0

        let result = platform_wallet_get_balance(
            handle,
            &spendable,
            &unconfirmed,
            &immature,
            &locked
        )

        try result.check()

        return WalletBalance(
            spendable: spendable,
            unconfirmed: unconfirmed,
            immature: immature,
            locked: locked
        )
    }

    // MARK: - Locked outpoints

    /// A transaction output: the txid's raw 32 bytes (the order the FFI
    /// carries, as `PersistentTxo.outpoint`) and the output index.
    public struct Outpoint: Hashable, Sendable {
        public let txid: Data
        public let vout: UInt32

        public init(txid: Data, vout: UInt32) {
            self.txid = txid
            self.vout = vout
        }
    }

    /// The outpoints this wallet keeps out of coin selection: the collateral
    /// of the masternode registrations the wallet has seen in a block (or
    /// that created their collateral), and every outpoint locked with
    /// `lockOutpoint`. An entry may name a coin the
    /// wallet does not hold yet; the coin arrives locked.
    public func lockedOutpoints() throws -> [Outpoint] {
        var entries: UnsafePointer<OutPointFFI>?
        var count: UInt = 0
        let result = platform_wallet_locked_outpoints(handle, &entries, &count)
        try result.check()
        guard let entries, count > 0 else { return [] }
        defer {
            platform_wallet_locked_outpoints_free(UnsafeMutablePointer(mutating: entries), count)
        }
        return (0..<Int(count)).map { index in
            Outpoint(txid: hashData(entries[index].txid), vout: entries[index].vout)
        }
    }

    /// Lock `outpoint`, so no send, asset lock or special-transaction fee
    /// spends it until `unlockOutpoint`. Returns `true` when it was not
    /// locked before. The lock is persisted before this returns.
    @discardableResult
    public func lockOutpoint(_ outpoint: Outpoint) async throws -> Bool {
        try await setOutpointLock(outpoint, locked: true)
    }

    /// Unlock `outpoint`, so coin selection may spend it again. Unlocking a
    /// masternode collateral lets a send spend it, and spending it ends the
    /// masternode registration. Returns `true` when it was locked. The
    /// unlock is persisted before this returns.
    @discardableResult
    public func unlockOutpoint(_ outpoint: Outpoint) async throws -> Bool {
        try await setOutpointLock(outpoint, locked: false)
    }

    private func setOutpointLock(_ outpoint: Outpoint, locked: Bool) async throws -> Bool {
        guard outpoint.txid.count == 32 else {
            throw PlatformWalletError.invalidParameter("txid must be 32 bytes")
        }
        return try await Task.detached(priority: .userInitiated) { [self] in
            try withExtendedLifetime(self) {
                var entry = OutPointFFI()
                Swift.withUnsafeMutableBytes(of: &entry.txid) { dst in
                    outpoint.txid.withUnsafeBytes { src in dst.copyMemory(from: src) }
                }
                entry.vout = outpoint.vout
                var changed = false
                let result = locked
                    ? platform_wallet_lock_outpoint(handle, &entry, &changed)
                    : platform_wallet_unlock_outpoint(handle, &entry, &changed)
                try result.check()
                return changed
            }
        }.value
    }

    // MARK: - Sub-wallet access

    /// Get the platform address wallet for BLAST sync, transfers, and withdrawals.
    ///
    /// Each call returns a new handle (cheap clone — all Arc internals).
    /// The caller is responsible for the returned object's lifetime. The
    /// address wallet's async calls are counted against this wallet's
    /// manager's `shutdown()` (see `ManagedPlatformAddressWallet`).
    public func platformAddressWallet() throws -> ManagedPlatformAddressWallet {
        var platformHandle: Handle = NULL_HANDLE

        let result = platform_wallet_get_platform(handle, &platformHandle)

        try result.check()

        return ManagedPlatformAddressWallet(handle: platformHandle, manager: manager)
    }

    /// Get the core wallet for UTXO management, addresses, and transactions.
    public func coreWallet() throws -> ManagedCoreWallet {
        var coreHandle: Handle = NULL_HANDLE

        let result = platform_wallet_get_core(handle, &coreHandle)
        try result.check()

        return ManagedCoreWallet(handle: coreHandle)
    }

    /// Get the asset lock manager for building and tracking asset locks.
    public func assetLockManager() throws -> ManagedAssetLockManager {
        var assetLockHandle: Handle = NULL_HANDLE

        let result = platform_wallet_get_asset_locks(handle, &assetLockHandle)
        try result.check()

        return ManagedAssetLockManager(handle: assetLockHandle)
    }

    /// The Platform addresses the tracked asset lock at the outpoint was built
    /// to pay by an external Platform-address funding
    /// (`ManagedPlatformAddressWallet.fundFromAssetLockExternal`), in the order
    /// the wallet stores them. The one entry whose `credits` is `nil` is the
    /// remainder, which returns to this wallet. `nil` when the lock records
    /// none or is not tracked: that does not say the lock is the wallet's own,
    /// since an external payment tracked before recipients were recorded
    /// records none either.
    ///
    /// Show them before
    /// `ManagedPlatformAddressWallet.resumeFundFromAssetLockToRecordedRecipients`,
    /// which pays what the lock records when that call runs, and before
    /// `ManagedPlatformAddressWallet.refundUnpayableExternalFunding`, which
    /// takes this list as the one the user confirmed. Bridges
    /// `platform_wallet_get_asset_lock_platform_address_recipients`; it waits
    /// for the wallet's in-memory state, so call it off the main actor.
    ///
    /// `txid` is the 32-byte raw txid (wire order).
    public func assetLockPlatformAddressRecipients(
        txid: Data,
        vout: UInt32
    ) throws -> [PlatformAddressDestinationFunding]? {
        guard txid.count == 32 else {
            throw PlatformWalletError.invalidParameter("txid must be 32 bytes, got \(txid.count)")
        }
        var txidTuple = Self.byteTuple32(txid)
        var found = false
        var rows: UnsafeMutablePointer<AssetLockPlatformAddressRecipientFFI>?
        var count: UInt = 0
        try platform_wallet_get_asset_lock_platform_address_recipients(
            handle, &txidTuple, vout, &found, &rows, &count
        ).check()
        defer { platform_wallet_free_asset_lock_platform_address_recipients(rows, count) }
        guard found else { return nil }
        return UnsafeBufferPointer(start: rows, count: Int(count)).map(Self.recordedRecipient)
    }

    /// One recorded recipient row: the first `address_len` bytes are the
    /// address (21 or 33 by its type), the rest is padding.
    static func recordedRecipient(
        _ row: AssetLockPlatformAddressRecipientFFI
    ) -> PlatformAddressDestinationFunding {
        let storageBytes = Swift.withUnsafeBytes(of: row.address) { Data($0.prefix(Int(row.address_len))) }
        return PlatformAddressDestinationFunding(
            destination: PlatformAddressDestination(storageBytes: storageBytes),
            credits: row.has_amount ? row.amount_credits : nil
        )
    }

    // MARK: - Persistence

    /// Store the changesets the storage backend refused for now again.
    public func flushPersist() throws {
        let result = platform_wallet_flush_persist(handle)

        try result.check()
    }

    /// Load persisted state and apply it to the in-memory wallet.
    public func loadAndApplyPersisted() throws {
        let result = platform_wallet_load_and_apply_persisted(handle)

        try result.check()
    }

    // MARK: - Identity registration (address-funded)

    /// One contributing address for an address-funded identity.
    ///
    /// Nonces are resolved on the Rust side at submit time (the SDK
    /// fetches each address's on-chain nonce right before building
    /// the transition), so callers do not need to track them.
    public struct IdentityAddressInput: Sendable {
        /// `0` = P2PKH, `1` = P2SH. Mirrors the Rust-side
        /// `PlatformAddress` discriminant.
        public let addressType: UInt8
        /// 20-byte address hash.
        public let hash: Data
        /// Credits to spend from this address.
        public let credits: UInt64

        public init(addressType: UInt8, hash: Data, credits: UInt64) {
            self.addressType = addressType
            self.hash = hash
            self.credits = credits
        }
    }

    /// Optional refund output paired with the address inputs.
    ///
    /// The 20-byte hash names a P2PKH or P2SH address only, and from
    /// protocol version 16 neither may be credited. Pass a change output
    /// through the `outputDestination:` overloads, whose
    /// `PlatformAddressDestinationCredit` names an address of any type.
    public struct IdentityAddressOutput: Sendable {
        public let addressType: UInt8
        public let hash: Data
        public let credits: UInt64

        public init(addressType: UInt8, hash: Data, credits: UInt64) {
            self.addressType = addressType
            self.hash = hash
            self.credits = credits
        }
    }

    /// One already-derived public key the caller wants the new identity
    /// to register. Marshalled into `IdentityPubkeyFFI` at the FFI
    /// boundary by `registerIdentityFromAddresses`.
    ///
    /// A new identity's own keys come from
    /// `provisionNewIdentity(withClassicalDashPayKeys:)`, or at a slot the
    /// caller has from `prePersistIdentityKeysForRegistration(identityIndex:)`,
    /// which return them as Rust decided them (through the resolver, so it
    /// also works for watch-only wallets). Threading these through to
    /// Rust avoids the prior pubkey-derivation pass inside
    /// `platform_wallet_register_identity_with_signer` that fails on
    /// watch-only wallets where Rust has no in-process xpriv loaded.
    public struct IdentityPubkey: Sendable, Equatable {
        public let keyId: UInt32
        public let keyType: KeyType
        public let purpose: KeyPurpose
        public let securityLevel: SecurityLevel
        /// Serialized public key bytes (33 bytes for compressed
        /// secp256k1; 48 for BLS; etc.).
        public let pubkeyBytes: Data
        public let readOnly: Bool
        /// Optional contract-bounds restriction. Bounds are valid
        /// for any purpose only when present and only if consensus
        /// allows that purpose / contract / document-type shape.
        /// `nil` is valid for every purpose, including Encryption /
        /// Decryption keys.
        public let contractBounds: ContractBounds?
        /// Optional usage limit (protocol version 14): the credits this
        /// key may take from the identity over its whole lifetime. Only
        /// AUTHENTICATION keys below MASTER may carry one. `nil` leaves
        /// the key unbudgeted.
        public let totalBudget: UInt64?
        /// Optional usage limit (protocol version 14): the block time in
        /// milliseconds from which this key can no longer sign. `nil`
        /// leaves the key without an expiry.
        public let expiresAt: UInt64?

        public init(
            keyId: UInt32,
            keyType: KeyType,
            purpose: KeyPurpose,
            securityLevel: SecurityLevel,
            pubkeyBytes: Data,
            readOnly: Bool = false,
            contractBounds: ContractBounds? = nil,
            totalBudget: UInt64? = nil,
            expiresAt: UInt64? = nil
        ) {
            self.keyId = keyId
            self.keyType = keyType
            self.purpose = purpose
            self.securityLevel = securityLevel
            self.pubkeyBytes = pubkeyBytes
            self.readOnly = readOnly
            self.contractBounds = contractBounds
            self.totalBudget = totalBudget
            self.expiresAt = expiresAt
        }
    }

    /// The keys a new identity registers, as
    /// `prePersistIdentityKeysForRegistration(identityIndex:)` returns them,
    /// and Rust's answer to whether a host may add the classical DashPay pair
    /// after them.
    public struct NewIdentityKeySet: Sendable, Equatable {
        /// The new identity's own keys, in key id order, as Rust decided them.
        public let keys: [IdentityPubkey]
        /// Whether the classical DashPay pair (an ENCRYPTION and a DECRYPTION
        /// secp256k1 key bound to DashPay's `contactRequest` documents) may be
        /// registered after `keys`: Rust's answer at the same proved protocol
        /// version the keys were derived at (`true` where the network has no
        /// key exchange contract, `false` from protocol version 16, where
        /// every registration refuses the pair). A host adds the pair only
        /// when this is `true`, and never infers it from the keys.
        public let takesClassicalDashPayKeys: Bool

        public init(keys: [IdentityPubkey], takesClassicalDashPayKeys: Bool) {
            self.keys = keys
            self.takesClassicalDashPayKeys = takesClassicalDashPayKeys
        }
    }

    /// A new identity the wallet provisioned, as
    /// `provisionNewIdentity(withClassicalDashPayKeys:)` returns it: the
    /// identity index (slot) the wallet picked and holds for it, and the keys
    /// it registers there, as Rust decided them.
    public struct ProvisionedIdentity: Sendable, Equatable {
        /// The identity index the keys were derived at: the slot the
        /// registration, invitation claim or creation from the shielded pool
        /// registers at.
        public let identityIndex: UInt32
        /// The keys, in key id order: the new identity's own keys, then the
        /// classical DashPay pair when `includesClassicalDashPayKeys`.
        /// Registered unchanged.
        public let keys: [IdentityPubkey]
        /// The credits an asset lock funding an identity create with exactly
        /// `keys` must hold, by Rust's estimate at the network's protocol
        /// version.
        public let fundingMinimumCredits: UInt64
        /// Whether the network takes the classical DashPay pair, as
        /// `NewIdentityKeySet.takesClassicalDashPayKeys` says it: `true` where
        /// it has no key exchange contract, `false` from protocol version 16.
        public let takesClassicalDashPayKeys: Bool
        /// Whether the classical DashPay pair (an ENCRYPTION and a DECRYPTION
        /// secp256k1 key of MEDIUM level bound to DashPay's `contactRequest`
        /// documents) is among `keys`, as their last two: it was asked for and
        /// the network takes it.
        public let includesClassicalDashPayKeys: Bool

        public init(
            identityIndex: UInt32,
            keys: [IdentityPubkey],
            fundingMinimumCredits: UInt64,
            takesClassicalDashPayKeys: Bool,
            includesClassicalDashPayKeys: Bool
        ) {
            self.identityIndex = identityIndex
            self.keys = keys
            self.fundingMinimumCredits = fundingMinimumCredits
            self.takesClassicalDashPayKeys = takesClassicalDashPayKeys
            self.includesClassicalDashPayKeys = includesClassicalDashPayKeys
        }
    }

    /// Swift mirror of `dpp::identity::identity_public_key::contract_bounds::ContractBounds`.
    /// Pinned to three variants (no `MultipleContractsOfSameOwner`)
    /// to match the Rust enum's currently-supported shape.
    public enum ContractBounds: Sendable, Equatable {
        /// Key may be used within a specific contract (any
        /// document type). Maps to `kind == 1` on the FFI side.
        case singleContract(id: Data)
        /// Key may be used within a specific contract AND a
        /// specific document type. Maps to `kind == 2` on the
        /// FFI side.
        case singleContractDocumentType(id: Data, documentTypeName: String)
        /// AUTHENTICATION key bound to a contract group. `id` is the
        /// 32-byte contract GROUP id, and there is never a document
        /// type. Maps to `kind == 3` on the FFI side.
        case contractGroup(id: Data)
    }

    /// Inspectable fields of a parsed raw `IdentityUpdateTransition`.
    /// The keys intentionally reuse `IdentityPubkey` so callers can
    /// validate and hand them back to `updateIdentity(...)` unchanged.
    public struct ParsedIdentityUpdateTransition: Sendable, Equatable {
        public let identityId: Identifier
        public let addPublicKeys: [IdentityPubkey]
        public let disablePublicKeyIds: [UInt32]

        public init(
            identityId: Identifier,
            addPublicKeys: [IdentityPubkey],
            disablePublicKeyIds: [UInt32]
        ) {
            self.identityId = identityId
            self.addPublicKeys = addPublicKeys
            self.disablePublicKeyIds = disablePublicKeyIds
        }
    }

    /// One transition inside a parsed `BatchTransition`, in batch order.
    ///
    /// `action` is the rs-dpp action name (`Create`, `Replace`, `Delete`,
    /// `Transfer`, `Purchase`, `UpdatePrice`, `IndexOnlyDelete` for
    /// documents; `Burn`, `Mint`, `Transfer`, `Freeze`, `Unfreeze`,
    /// `DestroyFrozenFunds`, `Claim`, `EmergencyAction`, `ConfigUpdate`,
    /// `DirectPurchase`, `SetPriceForDirectPurchase` for tokens; `Transfer`,
    /// `SetPrice`, `WithdrawOffer`, `Purchase` for fee shares).
    public enum ParsedBatchedTransition: Sendable, Equatable {
        /// A document transition within `dataContractId` / `documentType`.
        case document(Document)
        /// A token transition on `tokenId` at `tokenContractPosition` of
        /// `dataContractId`.
        case token(Token)
        /// A fee share transition on the fee shares of `dataContractId`
        /// (protocol version 16).
        case feeShares(FeeShares)

        /// A document transition. `amount` is a purchase price or an
        /// update-price value; `recipientId` is a transfer's new owner.
        public struct Document: Sendable, Equatable {
            public let dataContractId: Identifier
            public let documentType: String
            public let documentId: Identifier
            public let action: String
            public let amount: UInt64?
            public let recipientId: Identifier?
            /// Whether the fields above describe every material field. A
            /// `Create`, `Replace` or `IndexOnlyDelete` carries document
            /// data that has no typed projection, so it is never complete.
            public let complete: Bool
            /// The material fields not covered above (the document data, a
            /// prefunded voting balance), rendered for display; `nil` when
            /// `complete`. **A row with `complete == false` must not be
            /// approved from the typed fields alone; render `details`.**
            public let details: String?

            public init(
                dataContractId: Identifier, documentType: String, documentId: Identifier,
                action: String, amount: UInt64?, recipientId: Identifier?,
                complete: Bool, details: String?
            ) {
                self.dataContractId = dataContractId
                self.documentType = documentType
                self.documentId = documentId
                self.action = action
                self.amount = amount
                self.recipientId = recipientId
                self.complete = complete
                self.details = details
            }
        }

        /// A token transition. `amount` is the transferred / minted /
        /// burned token count or a direct purchase's total agreed price;
        /// `recipientId` is a transfer's recipient, a mint's issued-to
        /// identity, or the frozen identity of a freeze / unfreeze /
        /// destroy. Interpret both against `action`: a `Freeze` sheet
        /// says "freeze the tokens of X", not "send to X". `tokenCount`
        /// is a `DirectPurchase`'s token count.
        public struct Token: Sendable, Equatable {
            public let dataContractId: Identifier
            public let tokenId: Identifier
            public let tokenContractPosition: UInt16
            public let action: String
            public let amount: UInt64?
            public let recipientId: Identifier?
            public let tokenCount: UInt64?
            /// Whether the fields above describe every material field.
            /// `ConfigUpdate`, `EmergencyAction`, `SetPriceForDirectPurchase`
            /// and `Claim` never are, nor is any transition carrying a note
            /// or group-action info.
            public let complete: Bool
            /// The material fields not covered above (the config change and
            /// who it grants or revokes, the emergency action, the price
            /// schedule, the distribution type, notes, group action),
            /// rendered for display; `nil` when `complete`. **A row with
            /// `complete == false` must not be approved from the typed
            /// fields alone; render `details`.**
            public let details: String?

            public init(
                dataContractId: Identifier, tokenId: Identifier, tokenContractPosition: UInt16,
                action: String, amount: UInt64?, recipientId: Identifier?, tokenCount: UInt64?,
                complete: Bool, details: String?
            ) {
                self.dataContractId = dataContractId
                self.tokenId = tokenId
                self.tokenContractPosition = tokenContractPosition
                self.action = action
                self.amount = amount
                self.recipientId = recipientId
                self.tokenCount = tokenCount
                self.complete = complete
                self.details = details
            }
        }

        /// A fee share transition: it acts on the fee shares of
        /// `dataContractId`, of which a contract has one set. Rust fills the
        /// three optional values by `action`:
        ///
        /// - `Transfer`: `shares` moved to `counterpartyId`, the recipient;
        /// - `SetPrice`: `shares` offered at `credits` for one share;
        /// - `WithdrawOffer`: none of the three is set;
        /// - `Purchase`: `shares` bought from `counterpartyId`, the
        ///   **seller**, for at most `credits` in all.
        ///
        /// Interpret them against `action`: a `Purchase` sheet says "buy
        /// from X for at most N", not "send to X".
        public struct FeeShares: Sendable, Equatable {
            public let dataContractId: Identifier
            public let action: String
            /// The number of shares the transition names.
            public let shares: UInt64?
            /// The price of one share (`SetPrice`) or the most credits the
            /// signer agrees to pay in all (`Purchase`).
            public let credits: UInt64?
            /// The recipient (`Transfer`) or the seller (`Purchase`).
            public let counterpartyId: Identifier?
            /// Whether the fields above describe every material field. Every
            /// field of a fee share transition is a number or an identity,
            /// so Rust reports one complete.
            public let complete: Bool
            /// Rendered material fields the typed fields do not cover; `nil`
            /// when `complete`.
            public let details: String?

            public init(
                dataContractId: Identifier, action: String, shares: UInt64?, credits: UInt64?,
                counterpartyId: Identifier?, complete: Bool, details: String?
            ) {
                self.dataContractId = dataContractId
                self.action = action
                self.shares = shares
                self.credits = credits
                self.counterpartyId = counterpartyId
                self.complete = complete
                self.details = details
            }
        }

        /// The data contract the transition acts within.
        public var dataContractId: Identifier {
            switch self {
            case .document(let row): return row.dataContractId
            case .token(let row): return row.dataContractId
            case .feeShares(let row): return row.dataContractId
            }
        }

        /// The rs-dpp action name.
        public var action: String {
            switch self {
            case .document(let row): return row.action
            case .token(let row): return row.action
            case .feeShares(let row): return row.action
            }
        }

        /// Whether the typed fields describe every material field. When
        /// `false`, `details` must be rendered before approval.
        public var complete: Bool {
            switch self {
            case .document(let row): return row.complete
            case .token(let row): return row.complete
            case .feeShares(let row): return row.complete
            }
        }

        /// The rendered material fields the typed fields do not cover.
        public var details: String? {
            switch self {
            case .document(let row): return row.details
            case .token(let row): return row.details
            case .feeShares(let row): return row.details
            }
        }
    }

    /// Inspectable fields of a parsed `BatchTransition`.
    public struct ParsedBatchTransition: Sendable, Equatable {
        /// The identity whose keys sign and whose credits pay.
        public let ownerId: Identifier
        /// One entry per batched transition, in order.
        public let transitions: [ParsedBatchedTransition]

        public init(ownerId: Identifier, transitions: [ParsedBatchedTransition]) {
            self.ownerId = ownerId
            self.transitions = transitions
        }
    }

    /// Inspectable fields of a parsed `IdentityCreditTransferTransition`.
    public struct ParsedCreditTransferTransition: Sendable, Equatable {
        public let identityId: Identifier
        public let recipientId: Identifier
        public let amount: UInt64

        public init(identityId: Identifier, recipientId: Identifier, amount: UInt64) {
            self.identityId = identityId
            self.recipientId = recipientId
            self.amount = amount
        }
    }

    /// Inspectable fields of a parsed `DataContractCreateTransition` or
    /// `DataContractUpdateTransition`.
    public struct ParsedDataContractTransition: Sendable, Equatable {
        public let contractId: Identifier
        public let ownerId: Identifier
        /// Document type names the contract defines, as the contract
        /// orders them.
        public let documentTypeNames: [String]

        public init(contractId: Identifier, ownerId: Identifier, documentTypeNames: [String]) {
            self.contractId = contractId
            self.ownerId = ownerId
            self.documentTypeNames = documentTypeNames
        }
    }

    /// The typed summary of one parsed state transition, discriminated
    /// by kind so callers branch on the payload instead of on thrown
    /// errors. Kinds this SDK has no describer for arrive as `.other` with
    /// the decoded transition in `ParsedStateTransition.details`.
    ///
    /// Nothing here may be treated as ready to sign unless
    /// `ParsedStateTransition.complete` is `true`; otherwise render its
    /// `details` and each `.batch` row's `details`.
    public enum ParsedStateTransitionKind: Sendable, Equatable {
        /// Key registration / revocation (`IdentityUpdateTransition`).
        case identityUpdate(ParsedIdentityUpdateTransition)
        /// Document and token operations (`BatchTransition`).
        case batch(ParsedBatchTransition)
        /// `IdentityCreditTransferTransition`.
        case creditTransfer(ParsedCreditTransferTransition)
        /// `DataContractCreateTransition`.
        case dataContractCreate(ParsedDataContractTransition)
        /// `DataContractUpdateTransition`.
        case dataContractUpdate(ParsedDataContractTransition)
        /// Any other kind; see `ParsedStateTransition.kindName`.
        case other
    }

    /// One parsed state transition (a `dash-st:` payload or a DashPay
    /// Connect `sign` request), decoded whatever its kind.
    ///
    /// `serialized` holds the decoded transition re-serialized in tagged
    /// DPP framing; after approval, sign these rather than the input so
    /// what was shown is what is signed. A `sign` request must
    /// arrive with `isSigned == false` and `ownerId` equal to the
    /// wallet's own identity; both checks are the caller's.
    public struct ParsedStateTransition: Sendable, Equatable {
        /// rs-dpp `StateTransition::name()`, e.g. `IdentityUpdate`,
        /// `DocumentsBatch([Create, TokenTransfer])`, `MasternodeVote`.
        public let kindName: String
        /// The identity the transition acts for; `nil` for the
        /// asset-lock-funded and shielded kinds, which name none.
        public let ownerId: Identifier?
        /// Whether the transition already carries a signature.
        public let isSigned: Bool
        /// Percentage added to the processing fee Platform charges (`0` =
        /// none; `65535` is about 656 times the base processing fee). Part
        /// of the signed bytes: show a non-zero value on the sheet, and
        /// refuse values above what the wallet is willing to pay.
        public let userFeeIncrease: UInt16
        /// Whether `kind` shows every material field (computed in Rust).
        /// When `false`, render `details` and the batch rows' `details`.
        public let complete: Bool
        /// The decoded bytes, tagged.
        public let serialized: Data
        /// A single-line dump with every dApp-controlled string quoted: of
        /// the whole transition for `.other` and for a data contract create
        /// or update. `nil` otherwise.
        public let details: String?
        /// The typed summary.
        public let kind: ParsedStateTransitionKind

        public init(
            kindName: String,
            ownerId: Identifier?,
            isSigned: Bool,
            userFeeIncrease: UInt16,
            complete: Bool,
            serialized: Data,
            details: String?,
            kind: ParsedStateTransitionKind
        ) {
            self.kindName = kindName
            self.ownerId = ownerId
            self.isSigned = isSigned
            self.userFeeIncrease = userFeeIncrease
            self.complete = complete
            self.serialized = serialized
            self.details = details
            self.kind = kind
        }
    }

    /// Result of a successful identity registration.
    public struct CreatedIdentity: Sendable {
        /// 32-byte identity id.
        public let identityId: Data
        /// Fully-populated `ManagedIdentity` wrapping the new
        /// identity's Rust-side handle. Carries the DPP `Identity`
        /// (public keys, balance, revision) plus the wallet-level
        /// metadata (`identity_index`, labels, block-time stamps).
        /// The returned handle is owned by this object — it is
        /// released automatically when the `ManagedIdentity`
        /// deinitializes.
        public let identity: ManagedIdentity
    }

    /// Register a new identity funded by Platform-address balances,
    /// using TWO external `SignerHandle`s — one for the new identity's
    /// state-transition keys, one for the input platform addresses'
    /// funding-contribution signatures.
    ///
    /// This is the preferred path: the wallet's mnemonic stays in
    /// Keychain throughout, and every signature crosses the FFI
    /// through one of the supplied signers (typically two views of
    /// the same `KeychainSigner` — see the convenience overload
    /// below). Per `swift-sdk/CLAUDE.md`, the seed must not cross
    /// the FFI boundary just so Rust can finish an operation.
    ///
    /// The two-handle FFI shape unblocks watch-only wallets and
    /// future Keychain-backed platform-address keys (each role can
    /// route to its own backing store) without an ABI change later.
    ///
    /// The first input, the lowest address, pays the registration fee from
    /// the balance it keeps, so the caller must leave it enough. The
    /// `registerIdentityFromAddresses(accountIndex:amountCredits:...)`
    /// overloads let the wallet select inputs that do.
    ///
    /// - Parameters:
    ///   - inputs: contributing address rows describing each input
    ///     platform address + the credit amount to spend from it.
    ///   - output: optional refund output.
    ///   - identityIndex: BIP-9 identity index in the HD tree.
    ///   - identityPubkeys: Already-derived pubkeys for the new
    ///     identity (typically produced by
    ///     `provisionNewIdentity(withClassicalDashPayKeys:)` or
    ///     `prePersistIdentityKeysForRegistration(identityIndex:)`,
    ///     whose rows carry the roles Rust gave them). Threading the pubkeys in unblocks
    ///     watch-only wallets — Rust no longer needs the seed to
    ///     build the placeholder identity.
    ///   - identitySigner: signer whose `.handle` produces signatures
    ///     for the new identity's authentication keys. Borrowed for
    ///     the duration of the call.
    ///   - addressSigner: signer whose `.handle` produces signatures
    ///     for each input platform address. Borrowed for the
    ///     duration of the call. May be the same instance as
    ///     `identitySigner`.
    public func registerIdentityFromAddresses(
        inputs: [IdentityAddressInput],
        output: IdentityAddressOutput?,
        identityIndex: UInt32,
        identityPubkeys: [IdentityPubkey],
        identitySigner: KeychainSigner,
        addressSigner: KeychainSigner
    ) async throws -> CreatedIdentity {
        try await registerIdentityFromAddresses(
            inputs: inputs, output: output, identityIndex: identityIndex,
            identityPubkeys: identityPubkeys, identitySigner: identitySigner,
            addressSigner: addressSigner, waitEvidence: .discard
        ).value
    }

    /// ``registerIdentityFromAddresses(inputs:output:identityIndex:identityPubkeys:identitySigner:addressSigner:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the new
    /// identity. Refuses, fails and succeeds exactly as the plain call does.
    public func registerIdentityFromAddressesWithWaitResult(
        inputs: [IdentityAddressInput],
        output: IdentityAddressOutput?,
        identityIndex: UInt32,
        identityPubkeys: [IdentityPubkey],
        identitySigner: KeychainSigner,
        addressSigner: KeychainSigner
    ) async throws -> WalletWriteResult<CreatedIdentity> {
        let (value, evidence) = try await registerIdentityFromAddresses(
            inputs: inputs, output: output, identityIndex: identityIndex,
            identityPubkeys: identityPubkeys, identitySigner: identitySigner,
            addressSigner: addressSigner, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func registerIdentityFromAddresses<Evidence>(
        inputs: [IdentityAddressInput],
        output: IdentityAddressOutput?,
        identityIndex: UInt32,
        identityPubkeys: [IdentityPubkey],
        identitySigner: KeychainSigner,
        addressSigner: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: CreatedIdentity, evidence: Evidence) {
        guard !inputs.isEmpty else {
            throw PlatformWalletError.invalidParameter("inputs is empty")
        }
        guard !identityPubkeys.isEmpty else {
            throw PlatformWalletError.invalidParameter("identityPubkeys is empty")
        }
        // Reject malformed address hashes up front for the same
        // reason `topUpFromAddresses` does — `.prefix(20)` below
        // would silently truncate / zero-pad and point the FFI at
        // a different address.
        for input in inputs {
            guard input.hash.count == 20 else {
                throw PlatformWalletError.invalidParameter(
                    "input hash must be 20 bytes, got \(input.hash.count)"
                )
            }
        }
        if let output, output.hash.count != 20 {
            throw PlatformWalletError.invalidParameter(
                "output hash must be 20 bytes, got \(output.hash.count)"
            )
        }
        return try await registerIdentityFromAddresses(
            inputs: inputs,
            changeOutput: .fixed(output),
            identityIndex: identityIndex,
            identityPubkeys: identityPubkeys,
            identitySigner: identitySigner,
            addressSigner: addressSigner,
            waitEvidence: waitEvidence
        )
    }

    /// Register a new identity funded by Platform-address balances, with a
    /// change output of any address type.
    ///
    /// The typed sibling of
    /// `registerIdentityFromAddresses(inputs:output:identityIndex:identityPubkeys:identitySigner:addressSigner:)`:
    /// the change output, when there is one, is a
    /// `PlatformAddressDestinationCredit` whose destination (storage bytes,
    /// 21 or 33) can name a P2PQKH or P2PQSH address. An
    /// `IdentityAddressOutput` holds a 20-byte hash and so a P2PKH or P2SH
    /// address only, which protocol version 16 no longer credits. Bridges
    /// `platform_wallet_register_identity_with_signer_typed`; Rust decodes
    /// the destination and refuses a malformed one, and the protocol decides
    /// which address types may be credited. Inputs, keys and signers as for
    /// the fixed-size overload.
    public func registerIdentityFromAddresses(
        inputs: [IdentityAddressInput],
        outputDestination: PlatformAddressDestinationCredit?,
        identityIndex: UInt32,
        identityPubkeys: [IdentityPubkey],
        identitySigner: KeychainSigner,
        addressSigner: KeychainSigner
    ) async throws -> CreatedIdentity {
        try await registerIdentityFromAddresses(
            inputs: inputs, outputDestination: outputDestination, identityIndex: identityIndex,
            identityPubkeys: identityPubkeys, identitySigner: identitySigner,
            addressSigner: addressSigner, waitEvidence: .discard
        ).value
    }

    /// ``registerIdentityFromAddresses(inputs:outputDestination:identityIndex:identityPubkeys:identitySigner:addressSigner:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the new
    /// identity. Refuses, fails and succeeds exactly as the plain call does.
    public func registerIdentityFromAddressesWithWaitResult(
        inputs: [IdentityAddressInput],
        outputDestination: PlatformAddressDestinationCredit?,
        identityIndex: UInt32,
        identityPubkeys: [IdentityPubkey],
        identitySigner: KeychainSigner,
        addressSigner: KeychainSigner
    ) async throws -> WalletWriteResult<CreatedIdentity> {
        let (value, evidence) = try await registerIdentityFromAddresses(
            inputs: inputs, outputDestination: outputDestination, identityIndex: identityIndex,
            identityPubkeys: identityPubkeys, identitySigner: identitySigner,
            addressSigner: addressSigner, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func registerIdentityFromAddresses<Evidence>(
        inputs: [IdentityAddressInput],
        outputDestination: PlatformAddressDestinationCredit?,
        identityIndex: UInt32,
        identityPubkeys: [IdentityPubkey],
        identitySigner: KeychainSigner,
        addressSigner: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: CreatedIdentity, evidence: Evidence) {
        guard !inputs.isEmpty else {
            throw PlatformWalletError.invalidParameter("inputs is empty")
        }
        guard !identityPubkeys.isEmpty else {
            throw PlatformWalletError.invalidParameter("identityPubkeys is empty")
        }
        // The inputs are fixed-size rows: a hash of another length would be
        // truncated or zero-padded into the 20-byte field (see the
        // fixed-size overload).
        for input in inputs {
            guard input.hash.count == 20 else {
                throw PlatformWalletError.invalidParameter(
                    "input hash must be 20 bytes, got \(input.hash.count)"
                )
            }
        }
        return try await registerIdentityFromAddresses(
            inputs: inputs,
            changeOutput: .typed(outputDestination),
            identityIndex: identityIndex,
            identityPubkeys: identityPubkeys,
            identitySigner: identitySigner,
            addressSigner: addressSigner,
            waitEvidence: waitEvidence
        )
    }

    /// Register a new identity funded by Platform-address balances the
    /// wallet selects, so that the identity is created holding
    /// `amountCredits`.
    ///
    /// Bridges `platform_wallet_register_identity_with_signer_auto`: Rust
    /// picks the inputs among the Platform Payment addresses of
    /// `accountIndex`, reading their balances from Platform, so that they give
    /// the identity `amountCredits` and the first input (the lowest address,
    /// which pays the fee) keeps at least the fee Rust estimates for the
    /// identity's keys at the network's protocol version. The fee is paid on
    /// top of `amountCredits`. No change output.
    ///
    /// Keys and signers as for the explicit-input overloads. A selection Rust
    /// cannot make is refused before anything is signed, as not sent:
    /// `.noSelectableInputs` when no address of the account can be an input,
    /// and the wallet's other selection errors (no covering selection whose
    /// first input keeps the fee, more inputs than one transition takes)
    /// with their codes.
    public func registerIdentityFromAddresses(
        accountIndex: UInt32,
        amountCredits: UInt64,
        identityIndex: UInt32,
        identityPubkeys: [IdentityPubkey],
        identitySigner: KeychainSigner,
        addressSigner: KeychainSigner
    ) async throws -> CreatedIdentity {
        try await registerIdentityFromAddresses(
            accountIndex: accountIndex, amountCredits: amountCredits, identityIndex: identityIndex,
            identityPubkeys: identityPubkeys, identitySigner: identitySigner,
            addressSigner: addressSigner, waitEvidence: .discard
        ).value
    }

    /// ``registerIdentityFromAddresses(accountIndex:amountCredits:identityIndex:identityPubkeys:identitySigner:addressSigner:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the new
    /// identity. Refuses, fails and succeeds exactly as the plain call does.
    public func registerIdentityFromAddressesWithWaitResult(
        accountIndex: UInt32,
        amountCredits: UInt64,
        identityIndex: UInt32,
        identityPubkeys: [IdentityPubkey],
        identitySigner: KeychainSigner,
        addressSigner: KeychainSigner
    ) async throws -> WalletWriteResult<CreatedIdentity> {
        let (value, evidence) = try await registerIdentityFromAddresses(
            accountIndex: accountIndex, amountCredits: amountCredits, identityIndex: identityIndex,
            identityPubkeys: identityPubkeys, identitySigner: identitySigner,
            addressSigner: addressSigner, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func registerIdentityFromAddresses<Evidence>(
        accountIndex: UInt32,
        amountCredits: UInt64,
        identityIndex: UInt32,
        identityPubkeys: [IdentityPubkey],
        identitySigner: KeychainSigner,
        addressSigner: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: CreatedIdentity, evidence: Evidence) {
        guard !identityPubkeys.isEmpty else {
            throw PlatformWalletError.invalidParameter("identityPubkeys is empty")
        }
        return try await registerIdentityFromAddresses(
            inputs: [],
            changeOutput: .auto(accountIndex: accountIndex, amountCredits: amountCredits),
            identityIndex: identityIndex,
            identityPubkeys: identityPubkeys,
            identitySigner: identitySigner,
            addressSigner: addressSigner,
            waitEvidence: waitEvidence
        )
    }

    /// Convenience overload of the wallet-selected registration: one
    /// `KeychainSigner` for both signing roles, as the explicit-input
    /// convenience overloads do.
    public func registerIdentityFromAddresses(
        accountIndex: UInt32,
        amountCredits: UInt64,
        identityIndex: UInt32,
        identityPubkeys: [IdentityPubkey],
        signer: KeychainSigner
    ) async throws -> CreatedIdentity {
        try await registerIdentityFromAddresses(
            accountIndex: accountIndex,
            amountCredits: amountCredits,
            identityIndex: identityIndex,
            identityPubkeys: identityPubkeys,
            identitySigner: signer,
            addressSigner: signer
        )
    }

    /// The one-signer convenience overload with the evidence of its waits.
    public func registerIdentityFromAddressesWithWaitResult(
        accountIndex: UInt32,
        amountCredits: UInt64,
        identityIndex: UInt32,
        identityPubkeys: [IdentityPubkey],
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<CreatedIdentity> {
        try await registerIdentityFromAddressesWithWaitResult(
            accountIndex: accountIndex,
            amountCredits: amountCredits,
            identityIndex: identityIndex,
            identityPubkeys: identityPubkeys,
            identitySigner: signer,
            addressSigner: signer
        )
    }

    /// What an address-funded registration takes besides its keys and
    /// signers, by the entry point that takes it.
    private enum RegistrationChangeOutput: Sendable {
        /// Explicit inputs and a change output named by a 20-byte hash:
        /// `platform_wallet_register_identity_with_signer`.
        case fixed(IdentityAddressOutput?)
        /// Explicit inputs and a typed change output:
        /// `platform_wallet_register_identity_with_signer_typed`.
        case typed(PlatformAddressDestinationCredit?)
        /// No explicit inputs: the wallet selects them among the addresses of
        /// `accountIndex` for `amountCredits`, with no change output:
        /// `platform_wallet_register_identity_with_signer_auto`.
        case auto(accountIndex: UInt32, amountCredits: UInt64)
    }

    /// Shared body of the registration wrappers, after their validation.
    /// `inputs` is empty for `.auto`, which takes none.
    private func registerIdentityFromAddresses<Evidence>(
        inputs: [IdentityAddressInput],
        changeOutput: RegistrationChangeOutput,
        identityIndex: UInt32,
        identityPubkeys: [IdentityPubkey],
        identitySigner: KeychainSigner,
        addressSigner: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: CreatedIdentity, evidence: Evidence) {
        let handle = self.handle
        let identitySignerHandle = identitySigner.handle
        let addressSignerHandle = addressSigner.handle

        return try await Task.detached(
            priority: .userInitiated
        ) { () -> (value: CreatedIdentity, evidence: Evidence) in
            let ffiInputs = inputs.map { input -> IdentityFundingInputFFI in
                var hashTuple = hashTupleInit()
                withUnsafeMutableBytes(of: &hashTuple) { raw in
                    let src = input.hash.prefix(20)
                    for (i, byte) in src.enumerated() {
                        raw[i] = byte
                    }
                }
                return IdentityFundingInputFFI(
                    address_type: input.addressType,
                    hash: hashTuple,
                    credits: input.credits
                )
            }

            var outputFFI: IdentityFundingOutputFFI = {
                if case .fixed(let output?) = changeOutput {
                    var hashTuple = hashTupleInit()
                    withUnsafeMutableBytes(of: &hashTuple) { raw in
                        let src = output.hash.prefix(20)
                        for (i, byte) in src.enumerated() {
                            raw[i] = byte
                        }
                    }
                    return IdentityFundingOutputFFI(
                        has_output: true,
                        address_type: output.addressType,
                        hash: hashTuple,
                        credits: output.credits
                    )
                } else {
                    return IdentityFundingOutputFFI(
                        has_output: false,
                        address_type: 0,
                        hash: hashTupleInit(),
                        credits: 0
                    )
                }
            }()

            var outIdentityId: (
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
            ) = (
                0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0
            )
            var outIdentityHandle: Handle = NULL_HANDLE

            // Stage each pubkey into a contiguous, owning buffer so
            // the `pubkey_bytes` pointers we hand to Rust stay valid
            // for the full duration of the FFI call. Building two
            // parallel arrays — one of `Data` keeping the bytes
            // alive, one of `IdentityPubkeyFFI` rows pointing into
            // them — and pinning both via nested
            // `withUnsafeBufferPointer` is the simplest shape that
            // matches the Rust side's borrow-for-the-call contract.
            let pubkeyBuffers: [Data] = identityPubkeys.map { $0.pubkeyBytes }

            // `KeychainSigner` registers itself with the Rust signer as a
            // `passUnretained` ctx and destroys the handle in `deinit`, and
            // Swift lifetimes end at last use, not at scope end: capturing
            // the signers, or a bare `_ = identitySigner`, is no fence.
            // `withExtendedLifetime` pins both signers across the whole
            // synchronous FFI call (either entry point, signing, broadcast
            // and wait), and the wallet with them: its `deinit` destroys
            // `handle`.
            return try waitEvidence.walletCall({ waitResultOut in
                try withExtendedLifetime((self, identitySigner, addressSigner)) {
                    try ffiInputs.withUnsafeBufferPointer { inputsBuf in
                        try withUnsafePointer(to: &outputFFI) { outputPtr in
                            try pubkeyBuffers.withUnsafeBufferPointer { _ -> PlatformWalletFFIResult in
                                // For each row, withUnsafeBytes pins ONE Data
                                // at a time, so we have to assemble the FFI
                                // row array under nested pinning. We use a
                                // recursive helper-via-fold by building the
                                // array of FFI rows lazily through nested
                                // `withUnsafeBytes` calls.
                                return try Self.withPubkeyFFIArray(
                                    identityPubkeys,
                                    buffers: pubkeyBuffers
                                ) { ffiRowsPtr, ffiRowsCount in
                                    switch changeOutput {
                                    case .fixed:
                                        return platform_wallet_register_identity_with_signer_with_wait_result(
                                            handle,
                                            identityIndex,
                                            ffiRowsPtr,
                                            UInt(ffiRowsCount),
                                            identitySignerHandle,
                                            addressSignerHandle,
                                            inputsBuf.baseAddress,
                                            UInt(inputsBuf.count),
                                            outputPtr,
                                            &outIdentityId,
                                            &outIdentityHandle,
                                            waitResultOut
                                        )
                                    case .typed(let destination):
                                        return PlatformAddressDestinationMarshalling
                                            .withOptionalCreditRow(destination) { destinationPtr in
                                                platform_wallet_register_identity_with_signer_typed_with_wait_result(
                                                    handle,
                                                    identityIndex,
                                                    ffiRowsPtr,
                                                    UInt(ffiRowsCount),
                                                    identitySignerHandle,
                                                    addressSignerHandle,
                                                    inputsBuf.baseAddress,
                                                    UInt(inputsBuf.count),
                                                    destinationPtr,
                                                    &outIdentityId,
                                                    &outIdentityHandle,
                                                    waitResultOut
                                                )
                                            }
                                    case .auto(let accountIndex, let amountCredits):
                                        return platform_wallet_register_identity_with_signer_auto_with_wait_result(
                                            handle,
                                            identityIndex,
                                            ffiRowsPtr,
                                            UInt(ffiRowsCount),
                                            identitySignerHandle,
                                            addressSignerHandle,
                                            accountIndex,
                                            amountCredits,
                                            &outIdentityId,
                                            &outIdentityHandle,
                                            waitResultOut
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }, value: {
                guard outIdentityHandle != NULL_HANDLE else {
                    throw PlatformWalletError.walletOperation("identity handle not returned", payment: .handbackFailure)
                }
                return CreatedIdentity(
                    identityId: withUnsafeBytes(of: outIdentityId) { Data($0) },
                    identity: ManagedIdentity(handle: outIdentityHandle)
                )
            })
        }.value
    }

    /// Convenience overload — uses the same `KeychainSigner` for both
    /// the identity-key role and the platform-address role. The
    /// trampoline dispatches by `key_type` byte (KeyType discriminants
    /// 0–13 → `PersistentPublicKey` lookup; `0xFF` → 20-byte address
    /// hash lookup), so a single Swift signer can serve both. This
    /// matches today's iOS wallet shape; the two-signer overload
    /// above is the building block for future watch-only / hardware
    /// flows.
    public func registerIdentityFromAddresses(
        inputs: [IdentityAddressInput],
        output: IdentityAddressOutput?,
        identityIndex: UInt32,
        identityPubkeys: [IdentityPubkey],
        signer: KeychainSigner
    ) async throws -> CreatedIdentity {
        try await registerIdentityFromAddresses(
            inputs: inputs,
            output: output,
            identityIndex: identityIndex,
            identityPubkeys: identityPubkeys,
            identitySigner: signer,
            addressSigner: signer
        )
    }

    /// The one-signer convenience overload with the evidence of its waits.
    public func registerIdentityFromAddressesWithWaitResult(
        inputs: [IdentityAddressInput],
        output: IdentityAddressOutput?,
        identityIndex: UInt32,
        identityPubkeys: [IdentityPubkey],
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<CreatedIdentity> {
        try await registerIdentityFromAddressesWithWaitResult(
            inputs: inputs,
            output: output,
            identityIndex: identityIndex,
            identityPubkeys: identityPubkeys,
            identitySigner: signer,
            addressSigner: signer
        )
    }

    /// Convenience overload of the typed registration: one `KeychainSigner`
    /// for both signing roles, as the fixed-size convenience overload does.
    public func registerIdentityFromAddresses(
        inputs: [IdentityAddressInput],
        outputDestination: PlatformAddressDestinationCredit?,
        identityIndex: UInt32,
        identityPubkeys: [IdentityPubkey],
        signer: KeychainSigner
    ) async throws -> CreatedIdentity {
        try await registerIdentityFromAddresses(
            inputs: inputs,
            outputDestination: outputDestination,
            identityIndex: identityIndex,
            identityPubkeys: identityPubkeys,
            identitySigner: signer,
            addressSigner: signer
        )
    }

    /// The one-signer convenience overload with the evidence of its waits.
    public func registerIdentityFromAddressesWithWaitResult(
        inputs: [IdentityAddressInput],
        outputDestination: PlatformAddressDestinationCredit?,
        identityIndex: UInt32,
        identityPubkeys: [IdentityPubkey],
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<CreatedIdentity> {
        try await registerIdentityFromAddressesWithWaitResult(
            inputs: inputs,
            outputDestination: outputDestination,
            identityIndex: identityIndex,
            identityPubkeys: identityPubkeys,
            identitySigner: signer,
            addressSigner: signer
        )
    }

    // MARK: - Identity top-up (address-funded)

    /// Top up an identity's credit balance from one or more Platform
    /// addresses, whoever owns the identity (one of this wallet's or
    /// someone else's), using an external `KeychainSigner` for the
    /// per-address funding signatures.
    ///
    /// Bridges `platform_wallet_top_up_identity_from_addresses_with_signer`:
    /// Rust fetches the identity from Platform, never adds it to the
    /// wallet's identities, and updates the balance of an identity the
    /// wallet manages, so the caller does not decide whether the identity
    /// is its own.
    ///
    /// Top-up state-transitions are signed entirely with the input
    /// addresses' private keys (no IdentityCreate to sign), so unlike
    /// `registerIdentityFromAddresses` only one signer is required —
    /// the same `KeychainSigner` you use for registration's
    /// `addressSigner` role. An identity Platform does not know throws
    /// `PlatformWalletError.identityNotFound` before anything is signed.
    ///
    /// - Parameters:
    ///   - identityId: 32-byte identity id of the existing identity
    ///     to top up.
    ///   - inputs: contributing address rows describing each input
    ///     platform address + the credit amount to spend from it.
    ///   - addressSigner: signer whose `.handle` produces signatures
    ///     for each input platform address. Borrowed for the
    ///     duration of the call.
    ///
    /// - Returns: the identity's new credit balance.
    public func topUpIdentityFromAddresses(
        identityId: Data,
        inputs: [IdentityAddressInput],
        addressSigner: KeychainSigner
    ) async throws -> UInt64 {
        try await topUpFromAddresses(
            identityId: identityId,
            inputs: inputs,
            addressSigner: addressSigner,
            waitEvidence: .discard,
            call: addressTopUpExports.any
        ).value
    }

    /// ``topUpIdentityFromAddresses(identityId:inputs:addressSigner:)`` with
    /// the evidence of its waits (``WalletWriteEvidence``) beside the new
    /// balance. Refuses, fails and succeeds exactly as the plain call does.
    public func topUpIdentityFromAddressesWithWaitResult(
        identityId: Data,
        inputs: [IdentityAddressInput],
        addressSigner: KeychainSigner
    ) async throws -> WalletWriteResult<UInt64> {
        let (value, evidence) = try await topUpFromAddresses(
            identityId: identityId,
            inputs: inputs,
            addressSigner: addressSigner,
            waitEvidence: .keepWalletWrite,
            call: addressTopUpExports.any
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    /// Top up an identity this wallet manages from one or more Platform
    /// addresses.
    ///
    /// **Deprecated:** use `topUpIdentityFromAddresses`, which tops up any
    /// identity and updates a managed one's balance the same way. This
    /// method differs only in throwing `PlatformWalletError.identityNotFound`
    /// for an identity the wallet does not manage, before Platform is asked,
    /// and `PlatformWalletError.identityBalanceUnavailable` (retryable) when
    /// Platform does not show the wallet's identity yet. Arguments and
    /// signer handling match `topUpIdentityFromAddresses`.
    ///
    /// - Returns: the new credit balance reported by Platform.
    @available(*, deprecated, message: "Use topUpIdentityFromAddresses")
    public func topUpFromAddresses(
        identityId: Data,
        inputs: [IdentityAddressInput],
        addressSigner: KeychainSigner
    ) async throws -> UInt64 {
        try await topUpFromAddresses(
            identityId: identityId,
            inputs: inputs,
            addressSigner: addressSigner,
            waitEvidence: .discard,
            call: addressTopUpExports.managed
        ).value
    }

    /// Top up an identity this wallet does **not** manage (someone
    /// else's) from one or more Platform addresses.
    ///
    /// **Deprecated:** now the same operation as
    /// `topUpIdentityFromAddresses`, which tops up any identity; use that
    /// instead.
    ///
    /// Bridges `platform_wallet_top_up_external_identity_from_addresses_with_signer`:
    /// Rust fetches the identity from Platform and never adds it to the
    /// wallet's identities, so nothing about it is persisted here either.
    /// Arguments, signer handling and error mapping match
    /// `topUpFromAddresses`; an identity Platform does not know throws
    /// `PlatformWalletError.identityNotFound` before anything is signed.
    ///
    /// - Returns: the identity's new credit balance reported by Platform.
    @available(*, deprecated, message: "Use topUpIdentityFromAddresses")
    public func topUpExternalIdentityFromAddresses(
        identityId: Data,
        inputs: [IdentityAddressInput],
        addressSigner: KeychainSigner
    ) async throws -> UInt64 {
        try await topUpFromAddresses(
            identityId: identityId,
            inputs: inputs,
            addressSigner: addressSigner,
            waitEvidence: .discard,
            call: addressTopUpExports.external
        ).value
    }

    /// The address-funded top-up exports each public wrapper hands its
    /// arguments to: their `_with_wait_result` forms, which a null
    /// `wait_result_json_out` turns into the plain form. A stored property so
    /// tests can swap in fakes and see which export a wrapper dispatches to.
    struct AddressTopUpExports {
        var any: AddressTopUpCall =
            platform_wallet_top_up_identity_from_addresses_with_signer_with_wait_result
        var managed: AddressTopUpCall = platform_wallet_top_up_from_addresses_with_signer_with_wait_result
        var external: AddressTopUpCall =
            platform_wallet_top_up_external_identity_from_addresses_with_signer_with_wait_result
    }

    var addressTopUpExports = AddressTopUpExports()

    /// Signature shared by the address-funded top-up exports, the last
    /// argument being `wait_result_json_out`.
    typealias AddressTopUpCall = @Sendable (
        Handle,
        UnsafePointer<IdentityIdBytes>?,
        UnsafePointer<IdentityFundingInputFFI>?,
        UInt,
        OpaquePointer?,
        UnsafeMutablePointer<UInt64>?,
        UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?
    ) -> PlatformWalletFFIResult

    typealias IdentityIdBytes = (
        UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
        UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
        UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
        UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
    )

    /// Guards and marshalling shared by the address-funded top-ups and their
    /// `...WithWaitResult` forms; `call` is the export to hand the marshalled
    /// arguments to. `internal` so tests can observe the marshalling.
    func topUpFromAddresses<Evidence>(
        identityId: Data,
        inputs: [IdentityAddressInput],
        addressSigner: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>,
        call: @escaping AddressTopUpCall
    ) async throws -> (value: UInt64, evidence: Evidence) {
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "identityId must be 32 bytes, got \(identityId.count)"
            )
        }
        // Reject malformed address hashes up front. Earlier
        // revisions used `.prefix(20)` on the FFI build below,
        // which silently truncates oversize hashes and zero-pads
        // undersized ones — pointing the FFI at a different
        // address than the caller intended. A clean precondition
        // here surfaces the failure as a recoverable error.
        for input in inputs {
            guard input.hash.count == 20 else {
                throw PlatformWalletError.invalidParameter(
                    "input hash must be 20 bytes, got \(input.hash.count)"
                )
            }
        }

        let handle = self.handle
        let addressSignerHandle = addressSigner.handle

        return try await Task.detached(priority: .userInitiated) {
            () -> (value: UInt64, evidence: Evidence) in
            var idTuple: IdentityIdBytes = (
                0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0
            )
            withUnsafeMutableBytes(of: &idTuple) { raw in
                for (i, byte) in identityId.prefix(32).enumerated() {
                    raw[i] = byte
                }
            }

            let ffiInputs = inputs.map { input -> IdentityFundingInputFFI in
                var hashTuple = hashTupleInit()
                withUnsafeMutableBytes(of: &hashTuple) { raw in
                    let src = input.hash.prefix(20)
                    for (i, byte) in src.enumerated() {
                        raw[i] = byte
                    }
                }
                return IdentityFundingInputFFI(
                    address_type: input.addressType,
                    hash: hashTuple,
                    credits: input.credits
                )
            }

            var newBalance: UInt64 = 0

            // `KeychainSigner` registers itself with the Rust signer as a
            // `passUnretained` ctx and destroys the handle in `deinit`, and
            // Swift lifetimes end at last use, not at scope end — a bare
            // `_ = addressSigner` is no fence. `withExtendedLifetime` pins
            // it across the whole synchronous FFI call (lookup, signing,
            // broadcast and wait) and its buffer pinning. The wallet is
            // pinned with it: its `deinit` destroys `handle`.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, addressSigner)) {
                    ffiInputs.withUnsafeBufferPointer { inputsBuf in
                        withUnsafePointer(to: &idTuple) { idPtr in
                            // An empty list goes over as `(NULL, 0)`; Rust
                            // refuses it as an invalid parameter.
                            call(
                                handle,
                                idPtr,
                                inputsBuf.isEmpty ? nil : inputsBuf.baseAddress,
                                UInt(inputsBuf.count),
                                addressSignerHandle,
                                &newBalance,
                                waitResultOut
                            )
                        }
                    }
                }
            }, value: { newBalance })
        }.value
    }

    /// Pin every pubkey buffer simultaneously and call `body` with a
    /// freshly-built `[IdentityPubkeyFFI]` whose `pubkey_bytes`
    /// pointers all reference the pinned bytes. Recursive shape
    /// because Swift's `withUnsafeBytes` only pins one `Data` at a
    /// time — recursing pins them in order, then runs `body` once at
    /// the deepest frame where every buffer is alive simultaneously.
    ///
    /// `pubkeys[i]` must align with `buffers[i]` (the latter is a
    /// pre-extracted `[Data]` of the same `pubkeyBytes` values, kept
    /// separately so the recursive helper doesn't need to see the
    /// full Swift wrapper struct).
    ///
    /// Throws `PlatformWalletError.invalidParameter`, before `body` runs,
    /// for a key whose contract-bounds id is not 32 bytes.
    // `internal` (not `fileprivate`) so the shielded identity-create-from-pool wrapper in
    // `PlatformWalletManagerShieldedSync.swift` can reuse this exact `[IdentityPubkeyFFI]` pinning
    // helper rather than duplicating the recursive lifetime dance.
    static func withPubkeyFFIArray<R>(
        _ pubkeys: [IdentityPubkey],
        buffers: [Data],
        _ body: (UnsafePointer<IdentityPubkeyFFI>?, Int) throws -> R
    ) throws -> R {
        precondition(pubkeys.count == buffers.count, "pubkeys / buffers length mismatch")
        var rows: [IdentityPubkeyFFI] = []
        rows.reserveCapacity(pubkeys.count)
        return try pinNext(0, &rows, pubkeys, buffers, body)
    }

    /// Inner recursion for `withPubkeyFFIArray`. `index` advances
    /// through `pubkeys`; on each step we pin the next `Data` via
    /// `withUnsafeBytes`, append a matching FFI row, and recurse.
    /// At index == count we hand the assembled row array off to
    /// `body` under one combined pinning frame.
    ///
    /// Contract-bounds pinning extends the same pattern: when the
    /// row carries any bound we open a nested `withUnsafeBytes` (for
    /// the 32-byte contract or group id) and a `withCString` (for the
    /// document type, if any) so the pointers we hand the FFI stay
    /// valid for the entire `body` invocation. Rows without bounds
    /// drop straight through to the next level of recursion.
    private static func pinNext<R>(
        _ index: Int,
        _ rows: inout [IdentityPubkeyFFI],
        _ pubkeys: [IdentityPubkey],
        _ buffers: [Data],
        _ body: (UnsafePointer<IdentityPubkeyFFI>?, Int) throws -> R
    ) throws -> R {
        if index == pubkeys.count {
            return try rows.withUnsafeBufferPointer { rowsBuf in
                try body(rowsBuf.baseAddress, rowsBuf.count)
            }
        }
        let pk = pubkeys[index]
        return try buffers[index].withUnsafeBytes { (raw: UnsafeRawBufferPointer) -> R in
            let basePtr = raw.bindMemory(to: UInt8.self).baseAddress
            return try pinContractBounds(pk.contractBounds) { kind, idPtr, docTypePtr in
                rows.append(
                    IdentityPubkeyFFI(
                        key_id: pk.keyId,
                        key_type: pk.keyType.ffiValue,
                        purpose: pk.purpose.ffiValue,
                        security_level: pk.securityLevel.ffiValue,
                        pubkey_bytes: basePtr,
                        pubkey_len: UInt(raw.count),
                        read_only: pk.readOnly,
                        contract_bounds_kind: kind,
                        contract_bounds_id: idPtr,
                        contract_bounds_document_type: docTypePtr,
                        has_total_budget: pk.totalBudget != nil,
                        total_budget: pk.totalBudget ?? 0,
                        has_expires_at: pk.expiresAt != nil,
                        expires_at: pk.expiresAt ?? 0
                    )
                )
                return try pinNext(index + 1, &rows, pubkeys, buffers, body)
            }
        }
    }

    /// Pin the contract-bounds id buffer + optional document-type
    /// CString, hand the resulting `(kind, idPtr, docTypePtr)` to
    /// `body`. Mirrors the recursive style the rest of the
    /// pubkey-array marshalling uses so the lifetimes nest cleanly
    /// inside `pinNext`.
    private static func pinContractBounds<R>(
        _ bounds: ContractBounds?,
        _ body: (UInt8, UnsafePointer<UInt8>?, UnsafePointer<CChar>?) throws -> R
    ) throws -> R {
        switch bounds {
        case .none:
            return try body(0, nil, nil)
        case .singleContract(let id):
            return try withContractBoundsId(id, "singleContract") { idPtr in
                try body(1, idPtr, nil)
            }
        case .singleContractDocumentType(let id, let documentTypeName):
            return try withContractBoundsId(id, "singleContractDocumentType") { idPtr in
                try documentTypeName.withCString { docTypePtr in
                    try body(2, idPtr, docTypePtr)
                }
            }
        case .contractGroup(let id):
            return try withContractBoundsId(id, "contractGroup") { idPtr in
                try body(3, idPtr, nil)
            }
        }
    }

    /// Run `body` with a pointer to a contract-bounds id. Rust reads
    /// exactly 32 bytes off `contract_bounds_id`, so any other length
    /// throws `PlatformWalletError.invalidParameter` naming the bounds
    /// case, before `body` runs.
    private static func withContractBoundsId<R>(
        _ id: Data,
        _ kind: String,
        _ body: (UnsafePointer<UInt8>) throws -> R
    ) throws -> R {
        guard id.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "ContractBounds.\(kind) id must be exactly 32 bytes (got \(id.count))"
            )
        }
        return try id.withFFIBytes(body)
    }
}

/// All-zero 20-byte tuple — used as the `hash` field default when
/// building `IdentityFundingInputFFI` / `IdentityFundingOutputFFI`.
private func hashTupleInit() -> (
    UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
    UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
) {
    (
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0
    )
}

// MARK: - Identity discovery (HD gap-limit scan)

extension ManagedPlatformWallet {
    /// One MASTER identity-authentication keypair preview, derived
    /// at the DIP-9 identity-authentication path for a given
    /// identity index. Returned by
    /// `previewIdentityRegistrationKeys()` so the UI can surface
    /// which (public, private) keys the discovery scan is walking
    /// when it finds nothing — useful when debugging "why can't my
    /// wallet see this identity?" cases.
    ///
    /// Matches the key material `discoverIdentities` actually
    /// probes: ECDSA key at
    /// `m/9'/coin'/5'/0'/ECDSA'/identity_index'/0'`. Derivation is
    /// performed entirely on the Rust side against the already-
    /// loaded wallet seed; Swift only marshals the result.
    public struct IdentityRegistrationKeyPreview: Sendable, Identifiable {
        /// Identity index (BIP-9 position under the identity branch).
        public let identityIndex: UInt32
        /// Full derivation path string, e.g.
        /// `m/9'/1'/5'/0'/0'/0'/0'`.
        public let derivationPath: String
        /// Compressed public key bytes (raw — 33 bytes for ECDSA
        /// secp256k1). Use `publicKeyHex` for display, `publicKeyData`
        /// for keychain metadata / SwiftData rows.
        public let publicKeyData: Data
        /// Compressed public key bytes as lowercase hex (33 bytes →
        /// 66 hex chars). Convenience over `publicKeyData`.
        public let publicKeyHex: String
        /// Private key in WIF (Wallet Import Format) — network-aware,
        /// compressed. Matches how other views in the example app
        /// accept / display private keys.
        public let privateKeyWIF: String
        /// Raw 32-byte ECDSA private-key scalar. Sensitive material —
        /// the intended use is to immediately persist into the iOS
        /// Keychain via
        /// `KeychainManager.storeIdentityPrivateKey(_:derivationPath:metadata:)`
        /// and drop the local reference. The pre-registration helper
        /// `prePersistIdentityKeysForRegistration` does this for the
        /// caller; surface it here too so other diagnostic views can
        /// inspect / re-stash a key without a second derivation pass.
        public let privateKeyData: Data

        public var id: UInt32 { identityIndex }
    }

    /// Derive the first `count` MASTER identity-authentication
    /// keypairs this wallet would probe during a discovery scan,
    /// starting at `startIndex`.
    ///
    /// This is a read-only preview — nothing is persisted, nothing
    /// is registered on Platform, the wallet's cached
    /// `last_scanned_index` is untouched. The keys are exactly what
    /// `discoverIdentities` internally derives and hashes to query
    /// Platform's unique-pubkey-hash index, so the UI can show the
    /// user "here are the keys we scanned for" when a scan comes
    /// back empty.
    ///
    /// All derivation policy (ECDSA key type, DIP-9 path shape,
    /// MASTER-slot key index, network-aware WIF version byte) lives
    /// on the Rust side; Swift is a thin marshaller. Nothing on the
    /// caller needs to know the mnemonic — the wallet's loaded seed
    /// is reused.
    ///
    /// - Parameters:
    ///   - startIndex: First identity index to derive. Default `0`.
    ///   - count: How many consecutive identity indices to derive.
    ///     Pass `nil` to defer to the Rust default
    ///     (`IDENTITY_GAP_LIMIT`, currently 5) so the preview
    ///     aligns with the scan window `discoverIdentities` walks.
    ///   - storage: `WalletStorage` instance used by the resolver
    ///     callback to read the BIP-39 mnemonic from iOS Keychain.
    ///     Defaults to a fresh `WalletStorage()` — overridable for
    ///     tests.
    ///
    /// - Throws: `PlatformWalletError` if the wallet handle is
    ///   invalid or Rust-side derivation fails.
    ///
    /// # Key source: chosen by wallet capability (Rust-side)
    ///
    /// A [`MnemonicResolver`] is always passed, but Rust decides whether
    /// to use it based on the in-process wallet's shape — it's a
    /// *capability*, not a command. For wallets that hold resident
    /// private keys (e.g. created from a raw seed via
    /// `createWallet(seed:)`, or whose mnemonic was never persisted to
    /// `WalletStorage`), Rust derives the preview rows from the
    /// in-process wallet and never consults the resolver. The resolver
    /// is consulted only when the in-process wallet lacks resident keys
    /// (the iOS Keychain-backed `ExternalSignable` shape whose seed
    /// lives in Keychain, not in the `WalletManager`): Rust resolves the
    /// mnemonic on demand (keyed by this wallet's own `walletId`) and
    /// derives the rows from it — the same mechanism the scan and
    /// registration use. The local `resolver` is pinned across the
    /// synchronous FFI call with `withExtendedLifetime`.
    public func previewIdentityRegistrationKeys(
        startIndex: UInt32 = 0,
        count: UInt32? = nil,
        storage: WalletStorage = WalletStorage()
    ) throws -> [IdentityRegistrationKeyPreview] {
        // `-1` tells Rust to pick the crate-level IDENTITY_GAP_LIMIT
        // default. Any supplied value passes through as-is, clamped
        // to `Int32.max` defensively — the preview scan caps well
        // below that in practice.
        let countOrNeg1: Int32
        if let count {
            countOrNeg1 = count > UInt32(Int32.max) ? Int32.max : Int32(count)
        } else {
            countOrNeg1 = -1
        }

        // The resolver reads the mnemonic from iOS Keychain on demand,
        // pinned by Rust to this wallet handle's own `walletId`. Its FFI
        // ctx is a `passUnretained` pointer (see the type's "Lifetime
        // contract"), and Swift object lifetimes end at last use — not
        // at scope end — so the last use of `resolver` (evaluating
        // `resolver.handle` as an argument) would otherwise let ARC
        // deallocate it while Rust is still mid-call, dangling the ctx.
        // `withExtendedLifetime` pins it for the whole synchronous FFI
        // call + result marshalling. Same shape as `discoverIdentities`.
        let resolver = MnemonicResolver(storage: storage)

        return try withExtendedLifetime(resolver) {
            var out = IdentityKeyPreviewsFFI()
            let result = platform_wallet_preview_identity_registration_keys(
                handle,
                resolver.handle,
                startIndex,
                countOrNeg1,
                &out
            )
            // Free the Rust-owned array whether we succeeded or bailed
            // out — the free function is a no-op on the zero struct.
            defer { platform_wallet_preview_identity_registration_keys_free(&out) }

            try result.check()

            guard let base = out.items, out.count > 0 else {
                return []
            }

            var previews: [IdentityRegistrationKeyPreview] = []
            previews.reserveCapacity(Int(out.count))
            for i in 0..<Int(out.count) {
                let row = base[i]

                let path: String = row.derivation_path.map { String(cString: $0) } ?? ""
                let wif: String = row.private_key_wif.map { String(cString: $0) } ?? ""

                let pubData: Data
                let pubHex: String
                if let pubPtr = row.public_key, row.public_key_len > 0 {
                    pubData = Data(bytes: pubPtr, count: Int(row.public_key_len))
                    pubHex = pubData.map { String(format: "%02x", $0) }.joined()
                } else {
                    pubData = Data()
                    pubHex = ""
                }

                // Inline 32-byte tuple → owned `Data`. We copy because
                // the underlying tuple is freed when the FFI struct is
                // released by the deferred free call.
                var pkTuple = row.private_key_bytes
                let pkData = withUnsafeBytes(of: &pkTuple) { Data($0) }

                previews.append(
                    IdentityRegistrationKeyPreview(
                        identityIndex: row.identity_index,
                        derivationPath: path,
                        publicKeyData: pubData,
                        publicKeyHex: pubHex,
                        privateKeyWIF: wif,
                        privateKeyData: pkData
                    )
                )
            }
            return previews
        }
    }

    /// The private key for one of this wallet's core (Layer-1)
    /// addresses, in the two forms the developer UI renders it.
    public struct CoreAddressPrivateKey: Sendable {
        /// Lowercase hex of the raw 32-byte secp256k1 scalar (64 chars).
        public let hex: String
        /// Private key in WIF (Wallet Import Format) — network-aware,
        /// compressed. Matches how other views in the example app
        /// accept / display private keys.
        public let wif: String
    }

    /// Reveal the private key for one of this wallet's tracked core
    /// addresses, returned as hex + WIF.
    ///
    /// Routes through the resolver-based FFI
    /// `platform_wallet_address_private_key`. All of the
    /// address-lookup + derivation-path work happens on the Rust side;
    /// Swift only supplies the `MnemonicResolver` (so Rust can pull the
    /// BIP-39 mnemonic on demand for the app's external-signable
    /// wallets — the seed never round-trips into a Swift `String`) and
    /// marshals the resulting strings back out. The same
    /// capability-selected key-source contract as
    /// `previewIdentityRegistrationKeys` applies: the resolver is
    /// consulted only when the in-process wallet lacks resident keys.
    ///
    /// - Parameters:
    ///   - address: the core address string to reveal the key for. Must
    ///     be one of this wallet's tracked addresses.
    ///   - storage: defaults to a fresh `WalletStorage()` — overridable
    ///     for tests. Used by the resolver vtable to read the mnemonic.
    /// - Throws: `PlatformWalletError` if the address is not tracked by
    ///   this wallet, the handle is invalid, or derivation fails.
    public func coreAddressPrivateKey(
        address: String,
        storage: WalletStorage = WalletStorage()
    ) throws -> CoreAddressPrivateKey {
        try revealAddressPrivateKey(
            address: address, storage: storage, using: platform_wallet_address_private_key)
    }

    /// The derivation path of `address` within the BIP-44 account 0 scan of
    /// Rust's `PlatformWallet::find_bip44_address_path`, such as
    /// `m/44'/5'/0'/0/7`, or nil when the scan does not reach it. The scan
    /// uses public keys only, so the mnemonic is never read.
    ///
    /// - Throws: `PlatformWalletError.notFound` if the wallet has no BIP-44
    ///   account 0, so the scan could not run. `PlatformWalletError` if the
    ///   address is not valid on this wallet's network or the handle is
    ///   invalid.
    public func findBIP44AddressPath(address: String) throws -> String? {
        try KeyDerivation.requireNoNUL(address, "Address")
        var out: UnsafeMutablePointer<CChar>? = nil
        try address.withCString { addressPtr in
            try platform_wallet_find_bip44_address_path(handle, addressPtr, &out).check()
        }
        guard let path = out else { return nil }
        defer { platform_wallet_free_string(path) }
        return String(cString: path)
    }

    /// The extended public key of BIP-44 account 0, as an `xpub…` or `tpub…`
    /// string, from Rust's `PlatformWallet::bip44_account_xpub`.
    ///
    /// - Throws: `PlatformWalletError.notFound` if the wallet has no BIP-44
    ///   account 0. `PlatformWalletError` if the handle is invalid.
    public func bip44AccountXpub() throws -> String {
        try KeyDerivation.ownedString("platform_wallet_bip44_account_xpub") { out in
            try platform_wallet_bip44_account_xpub(handle, &out).check()
        }
    }

    /// Reveal the private key of `address` at the path
    /// `findBIP44AddressPath(address:)` finds, returned as hex + WIF.
    ///
    /// Routes through `platform_wallet_bip44_address_private_key`, with the
    /// same key source as `coreAddressPrivateKey(address:storage:)`.
    ///
    /// - Throws: `PlatformWalletError.notFound` if the wallet has no BIP-44
    ///   account 0. `PlatformWalletError` if the scan does not reach the
    ///   address, the handle is invalid, or derivation fails.
    public func bip44AddressPrivateKey(
        address: String,
        storage: WalletStorage = WalletStorage()
    ) throws -> CoreAddressPrivateKey {
        try revealAddressPrivateKey(
            address: address, storage: storage, using: platform_wallet_bip44_address_private_key)
    }

    /// Runs `reveal`, one of the resolver-based address key functions, and
    /// returns the key it writes.
    private func revealAddressPrivateKey(
        address: String,
        storage: WalletStorage,
        using reveal: (
            Handle,
            UnsafeMutablePointer<MnemonicResolverHandle>?,
            UnsafePointer<CChar>?,
            UnsafeMutablePointer<AddressPrivateKeyFFI>?
        ) -> PlatformWalletFFIResult
    ) throws -> CoreAddressPrivateKey {
        // The C string would end at an embedded NUL, so Rust would answer
        // for the prefix.
        try KeyDerivation.requireNoNUL(address, "Address")
        // Same resolver lifetime rationale as
        // `previewIdentityRegistrationKeys`: `withExtendedLifetime`
        // pins the resolver across the whole synchronous FFI call so
        // ARC can't deallocate its `passUnretained` ctx mid-call.
        let resolver = MnemonicResolver(storage: storage)

        return try withExtendedLifetime(resolver) {
            var out = AddressPrivateKeyFFI()
            let result = address.withCString { addressPtr in
                reveal(handle, resolver.handle, addressPtr, &out)
            }
            // Free the Rust-owned (zeroizing) strings whether we
            // succeeded or bailed — the free function no-ops on the
            // zero struct.
            defer { platform_wallet_address_private_key_free(&out) }

            try result.check()

            let hex = out.private_key_hex.map { String(cString: $0) } ?? ""
            let wif = out.private_key_wif.map { String(cString: $0) } ?? ""
            return CoreAddressPrivateKey(hex: hex, wif: wif)
        }
    }

    /// Which provider key-material account to derive from. Raw values
    /// match the account `type_tag`s the host already renders with
    /// (`PersistentAccount.accountType` 10 = operator, 11 = platform
    /// node), so callers pass the same discriminator they display.
    public enum ProviderKeyKind: UInt8, Sendable {
        /// BLS masternode operator keys (`ProviderOperatorKeys`, tag 10).
        case operatorBLS = 10
        /// Ed25519 platform-node keys (`ProviderPlatformKeys`, tag 11).
        case platformNodeEdDSA = 11
        /// secp256k1 masternode voting keys (`ProviderVotingKeys`, tag 8).
        case votingECDSA = 8
        /// secp256k1 masternode owner keys (`ProviderOwnerKeys`, tag 9).
        case ownerECDSA = 9
    }

    /// One provider key derived at a single index, in the hex forms the
    /// developer UI renders.
    public struct ProviderDerivedKey: Sendable {
        /// The key index that was derived (`#0..`).
        public let index: UInt32
        /// Lowercase hex of the raw curve public key in MODERN (IETF)
        /// serialization — 96 chars for a BLS-48 operator key (the bytes a
        /// ProRegTx operator field carries), 64 for an Ed25519-32
        /// platform-node key.
        public let publicKeyHex: String
        /// Lowercase hex of the SAME BLS G1 point in the Dash LEGACY
        /// serialization (96 chars). `nil` for Ed25519 platform-node keys
        /// (no legacy variant). Serialized on the Rust side — never
        /// transformed in Swift.
        public let legacyPublicKeyHex: String?
        /// Lowercase hex of the 20-byte platform node id (`hash160` of
        /// the Ed25519 public key, the ProRegTx `platform_node_id`).
        /// `nil` for operator keys, which have no node id.
        public let nodeIdHex: String?
        /// Lowercase hex of the raw 32-byte private scalar, present only
        /// when the reveal requested it. BLS / Ed25519 keys have no WIF,
        /// so for those this is the only private form.
        public let privateKeyHex: String?
        /// P2PKH address of the key. Non-nil only for the secp256k1
        /// families (``ProviderKeyKind/votingECDSA`` /
        /// ``ProviderKeyKind/ownerECDSA``), whose keys appear on-chain as
        /// the ProRegTx voting / owner addresses.
        public let address: String?
        /// WIF encoding of the private key, on the same terms as
        /// ``privateKeyHex``. Encoded on the Rust side so the network byte
        /// and compression flag have one home.
        public let privateKeyWIF: String?

        /// Public memberwise init so hosts can build display rows from the
        /// persisted platform-node core-address rows (typed
        /// `PersistentCoreAddress` entries with `keyType == 2`) without a
        /// fresh FFI derivation — the synthesized memberwise init is
        /// internal and unreachable from the app module.
        public init(
            index: UInt32,
            publicKeyHex: String,
            legacyPublicKeyHex: String?,
            nodeIdHex: String?,
            privateKeyHex: String?,
            address: String? = nil,
            privateKeyWIF: String? = nil
        ) {
            self.index = index
            self.publicKeyHex = publicKeyHex
            self.legacyPublicKeyHex = legacyPublicKeyHex
            self.nodeIdHex = nodeIdHex
            self.privateKeyHex = privateKeyHex
            self.address = address
            self.privateKeyWIF = privateKeyWIF
        }
    }

    /// Derive this wallet's provider key of `kind` at `index`, returned
    /// as hex (public key, optional node id, optional private key).
    ///
    /// Routes through the resolver-based FFI
    /// `platform_wallet_provider_key_at_index`. All of the derivation
    /// (which curve, hardened vs non-hardened, whether a seed is even
    /// needed) happens on the Rust side; Swift only supplies the
    /// `MnemonicResolver` and marshals the resulting strings back out.
    ///
    /// The resolver is only *consulted* when Rust actually needs a seed:
    /// an operator (BLS) public listing derives straight from the
    /// account xpub and never fires the keychain read, whereas a
    /// platform-node (Ed25519, SLIP-10 hardened-only) key needs the seed
    /// even for its public key. Passing the resolver here is therefore
    /// always safe — it stays dormant unless Rust calls it.
    ///
    /// - Parameters:
    ///   - kind: operator (BLS) or platform-node (Ed25519) keys.
    ///   - index: the key index to derive (`#0..`).
    ///   - includePrivate: also return the raw private scalar.
    ///   - storage: defaults to a fresh `WalletStorage()` — overridable
    ///     for tests. Used by the resolver vtable to read the mnemonic.
    /// - Throws: `PlatformWalletError` if the wallet has no account of
    ///   that kind, the handle is invalid, or derivation fails.
    public func providerKeyAtIndex(
        kind: ProviderKeyKind,
        index: UInt32,
        includePrivate: Bool,
        storage: WalletStorage = WalletStorage()
    ) throws -> ProviderDerivedKey {
        // Same resolver lifetime rationale as `coreAddressPrivateKey`:
        // `withExtendedLifetime` pins the resolver across the whole
        // synchronous FFI call so ARC can't deallocate its
        // `passUnretained` ctx mid-call.
        let resolver = MnemonicResolver(storage: storage)

        return try withExtendedLifetime(resolver) {
            var out = ProviderKeyAtIndexFFI()
            let result = platform_wallet_provider_key_at_index(
                handle,
                resolver.handle,
                kind.rawValue,
                index,
                includePrivate,
                &out
            )
            // Free the Rust-owned strings (the private-key hex is
            // zeroized inside) whether we succeeded or bailed — the free
            // function no-ops on the zero struct.
            defer { platform_wallet_provider_key_at_index_free(&out) }

            try result.check()

            let publicKeyHex = out.public_key_hex.map { String(cString: $0) } ?? ""
            let legacyPublicKeyHex = out.legacy_public_key_hex.map { String(cString: $0) }
            let nodeIdHex = out.node_id_hex.map { String(cString: $0) }
            let privateKeyHex = out.private_key_hex.map { String(cString: $0) }
            let address = out.address.map { String(cString: $0) }
            let privateKeyWIF = out.private_key_wif.map { String(cString: $0) }
            return ProviderDerivedKey(
                index: out.index,
                publicKeyHex: publicKeyHex,
                legacyPublicKeyHex: legacyPublicKeyHex,
                nodeIdHex: nodeIdHex,
                privateKeyHex: privateKeyHex,
                address: address,
                privateKeyWIF: privateKeyWIF
            )
        }
    }

    /// Compute the 20-byte Tenderdash platform node id
    /// (`SHA256(ed25519 pubkey)[..20]`, rust-dashcore #884) for a raw
    /// 32-byte Ed25519 public key, via the pure Rust helper
    /// `platform_wallet_platform_node_id_from_ed25519_pubkey`.
    ///
    /// The node id is exactly what a ProRegTx `platform_node_id` field
    /// carries; hosts use this to render the node id of a persisted
    /// platform-node public key (which stores only the pubkey) without
    /// re-implementing the SHA-256 digest. Pure bridge — no wallet handle,
    /// no key material beyond the public key.
    ///
    /// - Returns: the 20-byte node id, or `nil` when `publicKey` is not
    ///   exactly 32 bytes or the FFI rejects it.
    public static func platformNodeId(fromEd25519PublicKey publicKey: Data) -> Data? {
        guard publicKey.count == 32 else { return nil }
        var out = Data(count: 20)
        let ok = out.withUnsafeMutableBytes { outRaw -> Bool in
            publicKey.withUnsafeBytes { pkRaw -> Bool in
                platform_wallet_platform_node_id_from_ed25519_pubkey(
                    pkRaw.bindMemory(to: UInt8.self).baseAddress,
                    UInt(pkRaw.count),
                    outRaw.bindMemory(to: UInt8.self).baseAddress
                )
            }
        }
        return ok ? out : nil
    }

    /// An identity key derived from this wallet's seed at a slot by
    /// ``deriveIdentityAuthKeyAtSlot(identityIndex:keyId:keyType:expectedPublicKeyData:network:storage:)``.
    public struct DerivedIdentityKey: Sendable {
        /// The key's type, as asked for.
        public let keyType: KeyType
        /// Identity index (position under the identity branch).
        public let identityIndex: UInt32
        /// Key index at the slot.
        public let keyIndex: UInt32
        /// The key's derivation path as Rust formats it for the key type,
        /// e.g. `m/9'/1'/5'/0'/0'/0'/0'` for an ECDSA key and
        /// `m/9'/1'/5'/0'/5'/0'/0'` for an ML_DSA_65 key; the key's
        /// derivation breadcrumb.
        public let derivationPath: String
        /// The key's data as an identity holds it: the secp256k1 key for
        /// `ECDSA_SECP256K1`, its 20-byte HASH160 for `ECDSA_HASH160`, the
        /// 20-byte HASH160 of an Ed25519 key for `EDDSA_25519_HASH160`, the
        /// public key (or its hash) of a post-quantum key, the encapsulation
        /// key of an ML-KEM key, the compressed point of an `ECDSA_P384` key,
        /// the ML-DSA-65 key then the compressed P-384 point of an
        /// `ML_DSA_65_ECDSA_P384` key, or the ML-KEM-768 encapsulation key
        /// then the compressed P-384 point of an `ML_KEM_768_ECDH_P384` key.
        ///
        /// A checked derive (`expectedPublicKeyData` given) returns the
        /// expected data verbatim, so an `ECDSA_SECP256K1` key comes back in
        /// the encoding the identity holds it in: 33 bytes compressed, or the
        /// 65-byte uncompressed form when the identity holds it so. An
        /// unchecked derive returns the 33-byte compressed key.
        public let publicKeyData: Data
        /// The key's 20-byte public key hash as Rust defines it (dpp's
        /// `IdentityPublicKey::public_key_hash`), the hash an identity is found
        /// by: ``publicKeyData`` itself, unchanged, for `ECDSA_HASH160` and
        /// `EDDSA_25519_HASH160` (their 20 bytes are already a HASH160), and
        /// RIPEMD160(SHA256) of it for every other type. Do not hash
        /// ``publicKeyData`` again.
        public let publicKeyHash: Data
        /// The private key in the form Rust takes it for the key's type: 32
        /// bytes for a secp256k1 scalar or an ML-DSA or SLH-DSA seed, 48 for
        /// a P-384 scalar, 64 for an ML-KEM seed, 80 for an
        /// `ML_DSA_65_ECDSA_P384` key (the ML-DSA-65 seed, then the P-384
        /// scalar), 112 for an `ML_KEM_768_ECDH_P384` key (the ML-KEM seed,
        /// then the P-384 scalar). Its length is whatever Rust handed back for the type.
        /// Sensitive material: persist it into the Keychain and drop the
        /// reference.
        public let privateKeyData: Data

        /// ``publicKeyData`` as lowercase hex.
        public var publicKeyHex: String { publicKeyData.toHexString() }

        /// ``publicKeyHash`` as lowercase hex.
        public var publicKeyHashHex: String { publicKeyHash.toHexString() }
    }

    /// Derive the identity key of `keyType` at an arbitrary
    /// `(identityIndex, keyId)` slot, as the wallet derives that key type —
    /// the building block the "add key to existing identity" flow and the
    /// key-health repair run on.
    ///
    /// Routes through the resolver-based FFI
    /// `dash_sdk_derive_identity_key_of_type_at_slot_with_resolver`. Rust
    /// pulls the BIP-39 mnemonic across the FFI on demand via the
    /// `MnemonicResolver` callback (whose `resolve` function reads
    /// from iOS Keychain through `WalletStorage`); the seed never
    /// lives in a Swift `String` outside the resolver trampoline's
    /// stack frame, satisfying the `swift-sdk/CLAUDE.md` "no
    /// mnemonic round-tripping" rule. Rust picks the derivation (DIP-9's
    /// ECDSA path, the hardened tree for a post-quantum, ML-KEM or composite
    /// type, the P-384 tree for `ECDSA_P384`) from the key type; Swift passes
    /// the byte through.
    ///
    /// With `expectedPublicKeyData` (the identity key's data as stored),
    /// Rust hands the key back only when the derived key is that key, and
    /// throws `PlatformWalletError.notFound` when the wallet derives another
    /// key at the slot, so a mismatched key is never returned to be stored.
    ///
    /// Callers building the `addPublicKeys` payload for
    /// `updateIdentity(...)` should:
    ///   1. Call `KeychainManager.storeIdentityPrivateKey(_:
    ///      derivationPath:metadata:)` with the private bytes so
    ///      the `KeychainSigner` trampoline can sign the resulting
    ///      transition.
    ///   2. Build an `IdentityPubkey` from the public key bytes +
    ///      the chosen `purpose / securityLevel / keyType` and
    ///      hand it to `wallet.updateIdentity(addPublicKeys:...,
    ///      signer:)`.
    ///
    /// - Parameters:
    ///   - identityIndex: identity index in the HD tree.
    ///   - keyId: hardened key index. Caller picks
    ///     `max(existingKeyIds) + 1` to extend an existing identity.
    ///   - keyType: the key's DPP key type; ECDSA secp256k1 by default.
    ///   - expectedPublicKeyData: the identity key's data to check the
    ///     derived key against, or `nil` for no check. Must not be empty.
    ///   - network: the wallet's network — selects the coin-type slot in
    ///     the derivation path.
    ///   - storage: defaults to a fresh `WalletStorage()` —
    ///     overridable for tests. Used by the resolver vtable.
    ///
    /// - Throws: `PlatformWalletError` from the FFI on any failure:
    ///   `invalidParameter` for a key type the wallet does not derive (BLS,
    ///   a script hash) or a bad slot, `notFound` when the derived
    ///   key is not `expectedPublicKeyData`'s key, `walletOperation` when the
    ///   mnemonic is missing or the derivation fails.
    ///
    /// Not tied to the main actor: it touches no UI state, the resolver it
    /// makes reads the Keychain through `WalletStorage`, and the call is
    /// synchronous, so a caller that runs many derivations (the key health
    /// check) runs them off the main actor.
    public func deriveIdentityAuthKeyAtSlot(
        identityIndex: UInt32,
        keyId: UInt32,
        keyType: KeyType = .ecdsaSecp256k1,
        expectedPublicKeyData: Data? = nil,
        network: Network,
        storage: WalletStorage = WalletStorage()
    ) throws -> DerivedIdentityKey {
        // The FFI takes a 32-byte wallet id which the resolver uses
        // to look up the mnemonic in iOS Keychain. Pin to
        // `self.walletId` here — the method is already scoped to
        // this `ManagedPlatformWallet` instance, so accepting a
        // separate `walletId` parameter would let a caller derive
        // a key from one wallet's mnemonic while attributing it
        // to a different wallet's `ManagedPlatformWallet`. Defensive
        // length guard for the (unexpected but possible) case where
        // the instance was constructed with a malformed wallet id.
        guard self.walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be 32 bytes, got \(self.walletId.count)"
            )
        }
        // An empty buffer has no address to hand over, and passing none
        // would turn the requested check into no check.
        if let expectedPublicKeyData, expectedPublicKeyData.isEmpty {
            throw PlatformWalletError.invalidParameter("expectedPublicKeyData must not be empty")
        }
        let resolver = MnemonicResolver(storage: storage)

        var key = DerivedIdentityKeyFFI()
        // Frees on every path; the free wipes the private key first.
        defer { dash_sdk_derived_identity_key_free(&key) }

        // `withExtendedLifetime` pins the resolver across the synchronous
        // FFI call so ARC cannot deallocate its `passUnretained` ctx while
        // Rust is still calling back into it (same rationale as
        // `coreAddressPrivateKey`).
        let result = withExtendedLifetime(resolver) {
            self.walletId.withUnsafeBytes { walletBytes -> PlatformWalletFFIResult in
                let walletPtr = walletBytes.bindMemory(to: UInt8.self).baseAddress!
                guard let expected = expectedPublicKeyData else {
                    return dash_sdk_derive_identity_key_of_type_at_slot_with_resolver(
                        network.ffiValue, walletPtr, resolver.handle, keyType.rawValue,
                        identityIndex, keyId, nil, 0, &key
                    )
                }
                return expected.withUnsafeBytes { expectedRaw -> PlatformWalletFFIResult in
                    dash_sdk_derive_identity_key_of_type_at_slot_with_resolver(
                        network.ffiValue, walletPtr, resolver.handle, keyType.rawValue,
                        identityIndex, keyId,
                        expectedRaw.bindMemory(to: UInt8.self).baseAddress,
                        UInt(expectedRaw.count), &key
                    )
                }
            }
        }
        try result.check()

        guard let privatePtr = key.private_key, key.private_key_len > 0,
              let publicPtr = key.public_key_data, key.public_key_data_len > 0,
              let pathPtr = key.derivation_path
        else {
            throw PlatformWalletError.nullPointer(
                "dash_sdk_derive_identity_key_of_type_at_slot_with_resolver returned an empty key"
            )
        }
        // Copied before the deferred free wipes and releases the Rust bytes.
        return DerivedIdentityKey(
            keyType: keyType,
            identityIndex: identityIndex,
            keyIndex: keyId,
            derivationPath: String(cString: pathPtr),
            publicKeyData: Data(bytes: publicPtr, count: Int(key.public_key_data_len)),
            publicKeyHash: withUnsafeBytes(of: key.public_key_hash) { Data($0) },
            privateKeyData: Data(bytes: privatePtr, count: Int(key.private_key_len))
        )
    }

    /// A DashPay Connect key derived at a DIP-13 sub-feature path (see
    /// `deriveConnectKey(subFeature:identityId:leaf:network:storage:)` and
    /// `deriveConnectKey(subFeature:identityId:leaf:purpose:rotation:network:storage:)`).
    public struct ConnectDerivedKey: Sendable, Equatable {
        /// 33-byte compressed secp256k1 public key.
        public let publicKeyData: Data
        /// 32-byte private scalar. Hand it to the Keychain (or encrypt it
        /// to the app) and drop this value as soon as possible.
        public let privateKeyData: Data

        public init(publicKeyData: Data, privateKeyData: Data) {
            self.publicKeyData = publicKeyData
            self.privateKeyData = privateKeyData
        }
    }

    /// DIP-13 sub-features DashPay Connect v2 keys live under
    /// (`m/9'/coin'/5'/<subFeature>'/0'/identityId'/leaf'[/purpose'/rotation']`).
    /// Registered by the DIP-13 amendment dashpay/dips#191.
    public enum ConnectSubFeature: Sendable {
        /// Session authentication key: the leaf is the connect request id
        /// (`hash256` of the app's ephemeral public key); no purpose level.
        case sessionAuthentication
        /// App encryption key pair: the leaf is the id of the data
        /// contract the key is bound to; the purpose level is
        /// `ConnectKeyPurpose.encryption` or `.decryption`, followed by a
        /// `rotation'` level.
        case appEncryption

        /// The DIP-13 sub-feature index the FFI derives under.
        var ffiValue: UInt32 {
            switch self {
            case .sessionAuthentication: return UInt32(CONNECT_KEY_SUB_FEATURE_SESSION_AUTHENTICATION)
            case .appEncryption: return UInt32(CONNECT_KEY_SUB_FEATURE_APP_ENCRYPTION)
            }
        }
    }

    /// The `purpose'` level of the app-encryption path: the DPP
    /// purpose discriminant of the half being derived. Only these two
    /// exist in the DIP-13 amendment, so the type makes any other value
    /// (in particular `0`, which would collide with the FFI's "no purpose
    /// level") unrepresentable.
    public enum ConnectKeyPurpose: Sendable {
        case encryption
        case decryption

        /// The DPP `KeyPurpose` the derived half is registered under.
        public var keyPurpose: KeyPurpose {
            switch self {
            case .encryption: return .encryption
            case .decryption: return .decryption
            }
        }

        /// The `purpose'` level the FFI derives under.
        var ffiValue: UInt32 {
            switch self {
            case .encryption: return UInt32(CONNECT_KEY_PURPOSE_ENCRYPTION)
            case .decryption: return UInt32(CONNECT_KEY_PURPOSE_DECRYPTION)
            }
        }
    }

    /// Derive the DashPay Connect session authentication key at
    /// `m/9'/coin'/5'/6'/0'/<identityId>'/<leaf>'` from this wallet's seed,
    /// resolved on demand through the `MnemonicResolver` (the mnemonic never
    /// lives in a Swift `String` outside the resolver trampoline; see
    /// `deriveIdentityAuthKeyAtSlot`).
    ///
    /// `identityId` and `leaf` (the connect request id) are DIP-14 256-bit
    /// hardened children, so nothing wallet-local is an input and two
    /// devices restored from one seed derive the same key. Only
    /// `.sessionAuthentication` derives here: app encryption keys need a
    /// purpose and rotation, so `.appEncryption` throws `invalidParameter`;
    /// use `deriveConnectKey(subFeature:identityId:leaf:purpose:rotation:network:storage:)`.
    ///
    /// - Parameters:
    ///   - subFeature: `.sessionAuthentication`.
    ///   - identityId: the identity's 32-byte id.
    ///   - leaf: the 32-byte connect request id.
    ///   - network: the wallet's network, which selects the coin type.
    ///   - storage: defaults to a fresh `WalletStorage()`; overridable
    ///     for tests. Used by the resolver vtable.
    @MainActor
    public func deriveConnectKey(
        subFeature: ConnectSubFeature,
        identityId: Identifier,
        leaf: Data,
        network: Network,
        storage: WalletStorage = WalletStorage()
    ) throws -> ConnectDerivedKey {
        try deriveConnectKeyThroughFFI(
            identityId: identityId, leaf: leaf, leafName: "leaf", storage: storage
        ) { walletBytes, resolver, identityBytes, leafBytes, out in
            dash_sdk_derive_connect_key_v2_with_resolver(
                network.ffiValue, walletBytes, resolver, subFeature.ffiValue,
                identityBytes, leafBytes, 0, 0, out
            )
        }
    }

    /// Derive one half of a DashPay Connect app encryption pair at
    /// `m/9'/coin'/5'/7'/0'/<identityId>'/<leaf>'/<purpose>'/<rotation>'`
    /// from this wallet's seed, resolved on demand like
    /// `deriveConnectKey(subFeature:identityId:leaf:network:storage:)`.
    ///
    /// `rotation` is required: `0` is the identity's first pair for the
    /// contract and each later rotation a fresh pair, up to `2^31 - 1`
    /// (larger values throw `invalidParameter`). Keys registered before
    /// DIP-13 gained the rotation level come from
    /// `deriveLegacyAppEncryptionKey(identityId:contractId:purpose:network:storage:)`.
    /// Only `.appEncryption` derives here; `.sessionAuthentication` throws
    /// `invalidParameter`.
    ///
    /// - Parameters:
    ///   - subFeature: `.appEncryption`.
    ///   - identityId: the identity's 32-byte id.
    ///   - leaf: the 32-byte id of the contract the key is bound to.
    ///   - purpose: the half of the pair to derive.
    ///   - rotation: the `rotation'` level, `0` first.
    ///   - network: the wallet's network, which selects the coin type.
    ///   - storage: defaults to a fresh `WalletStorage()`; overridable
    ///     for tests. Used by the resolver vtable.
    @MainActor
    public func deriveConnectKey(
        subFeature: ConnectSubFeature,
        identityId: Identifier,
        leaf: Data,
        purpose: ConnectKeyPurpose,
        rotation: UInt32,
        network: Network,
        storage: WalletStorage = WalletStorage()
    ) throws -> ConnectDerivedKey {
        try deriveConnectKeyThroughFFI(
            identityId: identityId, leaf: leaf, leafName: "leaf", storage: storage
        ) { walletBytes, resolver, identityBytes, leafBytes, out in
            dash_sdk_derive_connect_key_v2_with_resolver(
                network.ffiValue, walletBytes, resolver, subFeature.ffiValue,
                identityBytes, leafBytes, purpose.ffiValue, rotation, out
            )
        }
    }

    /// Derive one half of a DashPay Connect app encryption pair at the
    /// pre-rotation layout
    /// `m/9'/coin'/5'/7'/0'/<identityId>'/<contractId>'/<purpose>'`, which
    /// has no `rotation'` level. Only for recognising keys registered on
    /// testnet/devnet before DIP-13 gained that level; derive new keys with
    /// `deriveConnectKey(subFeature:identityId:leaf:purpose:rotation:network:storage:)`.
    ///
    /// - Parameters:
    ///   - identityId: the identity's 32-byte id.
    ///   - contractId: the 32-byte id of the contract the key is bound to.
    ///   - purpose: the half of the pair to derive.
    ///   - network: the wallet's network, which selects the coin type.
    ///   - storage: defaults to a fresh `WalletStorage()`; overridable
    ///     for tests. Used by the resolver vtable.
    @MainActor
    public func deriveLegacyAppEncryptionKey(
        identityId: Identifier,
        contractId: Data,
        purpose: ConnectKeyPurpose,
        network: Network,
        storage: WalletStorage = WalletStorage()
    ) throws -> ConnectDerivedKey {
        try deriveConnectKeyThroughFFI(
            identityId: identityId, leaf: contractId, leafName: "contractId", storage: storage
        ) { walletBytes, resolver, identityBytes, contractBytes, out in
            dash_sdk_derive_legacy_app_encryption_key_with_resolver(
                network.ffiValue, walletBytes, resolver, identityBytes,
                contractBytes, purpose.ffiValue, out
            )
        }
    }

    /// Shared marshalling for the connect-key derives: validates the id
    /// lengths, pins the resolver across the call, and copies the key out
    /// before the deferred free zeroizes it.
    @MainActor
    private func deriveConnectKeyThroughFFI(
        identityId: Identifier,
        leaf: Data,
        leafName: String,
        storage: WalletStorage,
        derive: (
            UnsafePointer<UInt8>,
            UnsafeMutablePointer<MnemonicResolverHandle>?,
            UnsafePointer<UInt8>,
            UnsafePointer<UInt8>,
            UnsafeMutablePointer<ConnectDerivedKeyFFI>
        ) -> PlatformWalletFFIResult
    ) throws -> ConnectDerivedKey {
        guard self.walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be 32 bytes, got \(self.walletId.count)"
            )
        }
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "identityId must be 32 bytes, got \(identityId.count)"
            )
        }
        guard leaf.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "\(leafName) must be 32 bytes, got \(leaf.count)"
            )
        }
        let resolver = MnemonicResolver(storage: storage)

        var out = ConnectDerivedKeyFFI()
        defer { dash_sdk_derive_connect_key_free(&out) }

        // `withExtendedLifetime` pins the resolver across the synchronous
        // FFI call so ARC cannot deallocate its `passUnretained` ctx while
        // Rust is still calling back into it.
        let result = withExtendedLifetime(resolver) {
            self.walletId.withUnsafeBytes { walletBytes -> PlatformWalletFFIResult in
                identityId.withUnsafeBytes { identityBytes -> PlatformWalletFFIResult in
                    leaf.withUnsafeBytes { leafBytes -> PlatformWalletFFIResult in
                        derive(
                            walletBytes.bindMemory(to: UInt8.self).baseAddress!,
                            resolver.handle,
                            identityBytes.bindMemory(to: UInt8.self).baseAddress!,
                            leafBytes.bindMemory(to: UInt8.self).baseAddress!,
                            &out
                        )
                    }
                }
            }
        }
        try result.check()

        // Copy out of the inline tuples: the deferred free zeroizes them.
        return ConnectDerivedKey(
            publicKeyData: Self.tupleData(out.public_key_bytes),
            privateKeyData: Self.tupleData(out.private_key_bytes)
        )
    }

    /// Derive the keys a new identity registers at `identityIndex`, store
    /// each private key in the Keychain, and return the keys, ready for the
    /// registration call that follows.
    ///
    /// Rust decides the keys (`platform_wallet_derive_and_persist_new_identity_keys`)
    /// from the protocol version the network proves now: how many there are,
    /// each key's type, purpose and security level, and the path it is
    /// derived at. The network and the wallet come from this wallet's handle.
    /// The returned rows carry Rust's values unchanged, in key id order, so the
    /// caller neither counts nor labels the keys.
    ///
    /// With them comes Rust's answer, at the same proved protocol version the
    /// keys were derived at, to whether the classical DashPay pair may be
    /// registered after them (`NewIdentityKeySet.takesClassicalDashPayKeys`):
    /// a host adds the pair after `keys` only when it is `true`. Where the
    /// network has the key exchange contract (protocol version 16 on) it is
    /// `false`: the keys already hold the two a new identity uses for key
    /// exchanges, and every registration refuses the pair
    /// (`PlatformWalletError.newIdentityClassicalDashPayKeys`).
    ///
    /// Why the keys are stored before registration: the `KeychainSigner`
    /// that signs the registration finds a private key by its public key,
    /// and the `PersistentPublicKey` rows are only written by the persister
    /// callback once Platform accepted the identity. Each key is stored
    /// through the [`IdentityKeyPersister`] callback under the identity id
    /// `pending` with its key type, so the signer finds it by its public key
    /// (`KeychainManager.retrieveIdentityPrivateKey(publicKeyHex:)`) and signs
    /// it in its own scheme, during registration and afterwards. The
    /// mnemonic is read through the [`MnemonicResolver`] callback, keyed by
    /// this wallet's id, and never reaches Swift outside the resolver.
    ///
    /// The call blocks on the network, so it runs on a detached task, off
    /// the caller's actor.
    ///
    /// - Parameters:
    ///   - identityIndex: The identity index the registration will use.
    ///   - keychain: Where the private keys are stored. Defaults to
    ///     `KeychainManager.shared`, which the registration's
    ///     `KeychainSigner` reads.
    ///   - storage: Where the resolver reads the mnemonic. Defaults to a
    ///     fresh `WalletStorage()`.
    /// Keys reach the Keychain only while this wallet is the one the manager
    /// holds: Rust checks it before each persister callback, and a
    /// `PlatformWalletManager.deleteWallet` that starts meanwhile waits for the
    /// last callback to return. The persister therefore writes the Keychain
    /// and nothing else; it calls no wallet or manager API.
    ///
    /// - Returns: The keys, one [`IdentityPubkey`] per key in key id order,
    ///   and whether the classical DashPay pair may follow them.
    /// - Throws: `PlatformWalletError`. Nothing is sent by this call. With
    ///   the wallet's `.notSent` class: `.networkProtocolVersionUnsupported`
    ///   for a network version this build has no tables for (code 81),
    ///   `.sdkPinnedBelowProtocolVersion` for keys the SDK's pinned version
    ///   cannot build (75), `.notFound` for a wallet removed or re-created
    ///   while its keys were stored (98), and `.unknown` when the network's
    ///   version could not be proved or the resolver gave another wallet's
    ///   seed (99). Refused at the FFI boundary, with no class: `.nullPointer`
    ///   (3), `.notFound` for a wallet handle Rust does not know (98) and
    ///   `.walletOperation` when the resolver or a Keychain write fails (6).
    ///   Keys stored before a failure stay in the Keychain; a later call
    ///   writes the same key at the same path over its item.
    @discardableResult
    public func prePersistIdentityKeysForRegistration(
        identityIndex: UInt32,
        keychain: KeychainManager = .shared,
        storage: WalletStorage = WalletStorage()
    ) async throws -> NewIdentityKeySet {
        let handle = self.handle
        let resolver = MnemonicResolver(storage: storage)
        let persister = IdentityKeyPersister(keychain: keychain)
        return try await Task.detached(priority: .userInitiated) { [self] () -> NewIdentityKeySet in
            // Pins the wallet (its handle), the resolver and the persister
            // for the synchronous call: Rust calls back into both through
            // `passUnretained` contexts.
            try withExtendedLifetime((self, resolver, persister)) {
                var out = NewIdentityKeysFFI()
                let result = platform_wallet_derive_and_persist_new_identity_keys(
                    handle,
                    identityIndex,
                    resolver.handle,
                    persister.handle,
                    &out
                )
                defer { platform_wallet_new_identity_keys_free(&out) }
                try result.check()

                let keySet = try Self.newIdentityKeySet(fromNewIdentityKeys: out)
                try Self.requireEveryKeyPersisted(
                    persister.persistedKeys.map(\.keyId),
                    keys: keySet.keys,
                    export: "derive_and_persist_new_identity_keys"
                )
                return keySet
            }
        }.value
    }

    /// Provision a new identity of this wallet: the wallet picks the identity
    /// index (slot) it takes and holds it, derives the keys it registers
    /// there, stores each private key in the Keychain, and returns the slot
    /// with the keys, for the registration, the invitation claim or the
    /// creation from the shielded pool to register unchanged at that slot.
    /// Bridges `platform_wallet_provision_new_identity`.
    ///
    /// Rust decides everything (`IdentityWallet::provision_new_identity_keys`):
    ///
    /// - The slot: the lowest identity index that no identity the wallet
    ///   stores, no registration asset lock it tracks and has not consumed,
    ///   and no other provisioning in this process takes, so a slot given
    ///   back is taken again by the next call. Before its keys are derived the slot
    ///   is looked up on Platform the way identity discovery looks an index
    ///   up, and a slot an identity is registered at (by another device of
    ///   the same seed, or by an attempt of an earlier run whose outcome the
    ///   wallet never learned) stays held while the next one is taken. Two
    ///   calls at the same moment never get the same slot. The hold is in
    ///   memory only: it ends when the flow that registers at the slot fails
    ///   with nothing sent, when this call fails, or when the caller gives the
    ///   slot back (``releaseProvisionedIdentitySlot(_:)``), and otherwise
    ///   lasts until the process ends.
    /// - The keys: those `prePersistIdentityKeysForRegistration(identityIndex:)`
    ///   gives at that slot, at the protocol version the network proves now.
    ///   With `withClassicalDashPayKeys`, the classical DashPay pair (an
    ///   ENCRYPTION and a DECRYPTION secp256k1 key of MEDIUM level bound to
    ///   DashPay's `contactRequest` documents) follows them at the next two
    ///   key ids where the network takes it (before protocol version 16).
    ///   Where it has the key exchange contract no pair is added: the keys
    ///   already hold the two for key exchanges, and every registration
    ///   refuses the pair. An invitation reclaim passes `false`.
    ///
    /// Each key, the pair's included, is stored as
    /// `prePersistIdentityKeysForRegistration(identityIndex:)` stores it:
    /// through the [`IdentityKeyPersister`] callback under the identity id
    /// `pending`, so the signer finds it by its public key
    /// (`KeychainManager.retrieveIdentityPrivateKey(publicKeyHex:)`) during
    /// registration and afterwards. The mnemonic is read through the
    /// [`MnemonicResolver`] callback, keyed by this wallet's id. Keys reach
    /// the Keychain only while this wallet is the one the manager holds, so
    /// the persister writes the Keychain and nothing else.
    ///
    /// A caller that then registers nothing at the slot (the user cancelled,
    /// or one of its own checks refused the attempt) gives it back with
    /// ``releaseProvisionedIdentitySlot(_:)`` before it returns. A caller that
    /// registers at a slot it already has, such as the resume of a tracked
    /// asset lock (the lock's slot), uses
    /// `prePersistIdentityKeysForRegistration(identityIndex:)` instead.
    ///
    /// The call blocks on the network, so it runs on a detached task, off
    /// the caller's actor.
    ///
    /// - Parameters:
    ///   - withClassicalDashPayKeys: Whether to add the classical DashPay
    ///     pair where the network takes it.
    ///   - keychain: Where the private keys are stored. Defaults to
    ///     `KeychainManager.shared`, which the registration's
    ///     `KeychainSigner` reads.
    ///   - storage: Where the resolver reads the mnemonic. Defaults to a
    ///     fresh `WalletStorage()`.
    /// - Returns: The slot, one [`IdentityPubkey`] per key in key id order,
    ///   the funding minimum for all of them, and Rust's answers on the pair.
    /// - Throws: `PlatformWalletError`, as
    ///   `prePersistIdentityKeysForRegistration(identityIndex:)` throws,
    ///   `.unknown` for a wallet with no identity index left (99), and the
    ///   SDK's error when Platform could not be asked whether the slot is
    ///   free. Nothing is sent by this call. On a failure the slot is no longer held, and keys
    ///   stored before it stay in the Keychain; the same slot provisioned
    ///   again writes the same keys over them.
    @discardableResult
    public func provisionNewIdentity(
        withClassicalDashPayKeys: Bool,
        keychain: KeychainManager = .shared,
        storage: WalletStorage = WalletStorage()
    ) async throws -> ProvisionedIdentity {
        let handle = self.handle
        let resolver = MnemonicResolver(storage: storage)
        let persister = IdentityKeyPersister(keychain: keychain)
        return try await Task.detached(priority: .userInitiated) { [self] () -> ProvisionedIdentity in
            // Pins the wallet (its handle), the resolver and the persister
            // for the synchronous call: Rust calls back into both through
            // `passUnretained` contexts.
            try withExtendedLifetime((self, resolver, persister)) {
                var out = ProvisionedIdentityFFI()
                let result = platform_wallet_provision_new_identity(
                    handle,
                    withClassicalDashPayKeys,
                    resolver.handle,
                    persister.handle,
                    &out
                )
                defer { platform_wallet_provisioned_identity_free(&out) }
                try result.check()

                let provisioned = try Self.provisionedIdentity(fromProvisioned: out)
                try Self.requireEveryKeyPersisted(
                    persister.persistedKeys.map(\.keyId),
                    keys: provisioned.keys,
                    export: "provision_new_identity"
                )
                return provisioned
            }
        }.value
    }

    /// Give back the slot ``provisionNewIdentity(withClassicalDashPayKeys:keychain:storage:)``
    /// handed out at `identityIndex`, for a caller that will register nothing
    /// there: the user cancelled, or one of the caller's own checks refused
    /// the attempt before any registration was asked for. Bridges
    /// `platform_wallet_release_provisioned_identity_slot`
    /// (`IdentityWallet::release_provisioned_identity_slot`): the wallet's
    /// in-memory hold on the slot ends, so the next provisioning may take it
    /// again and its identity fills the gap; the release alone fills
    /// nothing. Keys stored for the slot stay in the Keychain; the same keys
    /// are derived there again.
    ///
    /// Only that hold ends: an identity the wallet stores or a registration
    /// asset lock it tracks at the slot keeps it, and Platform is asked again
    /// before the slot is provisioned. Never call it while a registration,
    /// invitation claim, invitation reclaim or creation from the shielded pool
    /// at the slot may run, nor after one returned: that flow ends the hold
    /// itself when nothing was sent. Never call it for a slot this caller did
    /// not provision, such as a resumed lock's.
    ///
    /// The call waits for the wallet's lock, so it runs on a detached task,
    /// off the caller's actor.
    ///
    /// - Returns: Whether a hold was ended.
    /// - Throws: `PlatformWalletError`, refused at the FFI boundary with no
    ///   class: `.nullPointer` (3), `.notFound` for a wallet handle Rust does
    ///   not know (98), and `.walletOperation` when called inside the Rust
    ///   runtime (6).
    @discardableResult
    public func releaseProvisionedIdentitySlot(_ identityIndex: UInt32) async throws -> Bool {
        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) { [self] () -> Bool in
            // Pins the wallet, whose `deinit` destroys `handle`, for the call.
            try withExtendedLifetime(self) {
                var released = false
                try platform_wallet_release_provisioned_identity_slot(
                    handle,
                    identityIndex,
                    &released
                ).check()
                return released
            }
        }.value
    }

    /// The [`ProvisionedIdentity`] of `identity`, as
    /// `platform_wallet_provision_new_identity` returns it: the slot, the
    /// funding minimum and Rust's answers on the classical DashPay pair
    /// unchanged, and the rows as ``identityPubkeys(fromNewIdentityKeys:export:)``
    /// reads them. Throws as that function does.
    static func provisionedIdentity(fromProvisioned identity: ProvisionedIdentityFFI) throws -> ProvisionedIdentity {
        ProvisionedIdentity(
            identityIndex: identity.identity_index,
            keys: try identityPubkeys(fromNewIdentityKeys: identity.keys, export: "provision_new_identity"),
            fundingMinimumCredits: identity.keys.funding_minimum_credits,
            takesClassicalDashPayKeys: identity.keys.takes_classical_dashpay_keys,
            includesClassicalDashPayKeys: identity.includes_classical_dashpay_keys
        )
    }

    /// Every returned key must have reached the Keychain, or the signer
    /// could not sign for it. Rust calls the persister once per key, in key
    /// id order, so `persistedKeyIds` are the key ids of `keys`; otherwise
    /// this throws `PlatformWalletError.walletOperation`, naming `export`.
    static func requireEveryKeyPersisted(
        _ persistedKeyIds: [UInt32],
        keys: [IdentityPubkey],
        export: String
    ) throws {
        guard persistedKeyIds == keys.map(\.keyId) else {
            throw PlatformWalletError.walletOperation(
                "\(export) returned keys \(keys.map(\.keyId)) but persisted \(persistedKeyIds)"
            )
        }
    }

    /// The [`NewIdentityKeySet`] of `keys`, as
    /// `platform_wallet_derive_and_persist_new_identity_keys` returns them:
    /// the rows as ``identityPubkeys(fromNewIdentityKeys:)`` reads them, and
    /// Rust's `takes_classical_dashpay_keys` unchanged. Throws as that
    /// function does.
    static func newIdentityKeySet(fromNewIdentityKeys keys: NewIdentityKeysFFI) throws -> NewIdentityKeySet {
        NewIdentityKeySet(
            keys: try identityPubkeys(fromNewIdentityKeys: keys),
            takesClassicalDashPayKeys: keys.takes_classical_dashpay_keys
        )
    }

    /// The [`IdentityPubkey`] rows of `keys`, as
    /// `platform_wallet_derive_and_persist_new_identity_keys` returns them:
    /// each row's key id, key type, purpose, security level, public key
    /// bytes and contract bounds, copied unchanged and in order. The bounds
    /// are registered with the key, so a key Rust bound (the two a new
    /// identity holds for key exchanges, bound to the key exchange
    /// contract's `keyExchange` type) is never registered unbound. The
    /// private key fields are not read: the rows of that export carry none.
    ///
    /// Throws `PlatformWalletError.walletOperation` for a broken FFI
    /// contract rather than registering something other than what Rust
    /// decided: no rows, a row without public key bytes, a type, purpose
    /// or security level byte this SDK does not know, or contract bounds of
    /// a kind this SDK does not know or of a document type without a valid
    /// UTF-8 name. Each message names `export`, the export that returned the
    /// rows.
    static func identityPubkeys(
        fromNewIdentityKeys keys: NewIdentityKeysFFI,
        export: String = "derive_and_persist_new_identity_keys"
    ) throws -> [IdentityPubkey] {
        guard let items = keys.items, keys.count > 0 else {
            throw PlatformWalletError.walletOperation(
                "\(export) returned no keys"
            )
        }
        return try UnsafeBufferPointer(start: items, count: Int(keys.count)).map { row in
            guard let publicKey = row.public_key, row.public_key_len > 0 else {
                throw PlatformWalletError.walletOperation(
                    "\(export) returned an empty public key for "
                    + "keyId=\(row.key_id)"
                )
            }
            guard
                let keyType = KeyType(rawValue: row.key_type),
                let purpose = KeyPurpose(rawValue: row.purpose),
                let securityLevel = SecurityLevel(rawValue: row.security_level)
            else {
                throw PlatformWalletError.walletOperation(
                    "\(export) returned unknown enum bytes "
                    + "(keyType=\(row.key_type), purpose=\(row.purpose), "
                    + "securityLevel=\(row.security_level)) for keyId=\(row.key_id)"
                )
            }
            let contractBounds = try Self.decodedContractBounds(
                kind: row.contract_bounds_kind,
                id: row.contract_bounds_id,
                documentType: row.contract_bounds_document_type
            ) { broken -> PlatformWalletError in
                switch broken {
                case .unknownKind(let kind):
                    return .walletOperation(
                        "\(export) returned unknown contract-bounds kind "
                        + "\(kind) for keyId=\(row.key_id)"
                    )
                case .missingDocumentType:
                    return .walletOperation(
                        "\(export) returned document type bounds without "
                        + "a valid UTF-8 document type for keyId=\(row.key_id)"
                    )
                }
            }
            return IdentityPubkey(
                keyId: row.key_id,
                keyType: keyType,
                purpose: purpose,
                securityLevel: securityLevel,
                pubkeyBytes: Data(bytes: publicKey, count: Int(row.public_key_len)),
                readOnly: false,
                contractBounds: contractBounds
            )
        }
    }

    /// Whether the identity `identityId` of this wallet has yet to add a key
    /// for key exchanges (protocol version 16). Bridges
    /// `platform_wallet_identity_needs_key_exchange_keys`: Rust answers
    /// (`IdentityWallet::identity_needs_key_exchange_keys`) `true` where the
    /// network proves a protocol version with key exchanges and the identity,
    /// as the network holds it, lacks an enabled key an exchange can be
    /// written to or one that can sign an exchange, and `false` where the
    /// network has no key exchanges. No seed is read.
    /// ``prePersistKeyExchangeKeys(identityId:keychain:storage:)`` gives the
    /// keys it lacks.
    ///
    /// The call blocks on the network, so it runs on a detached task, off the
    /// caller's actor.
    ///
    /// - Throws: `PlatformWalletError`, nothing sent: `.invalidParameter` for
    ///   an `identityId` that is not 32 bytes, before Rust is called;
    ///   `.nullPointer` (3), `.notFound` for a wallet handle Rust does not
    ///   know (98), `.identityNotFound` for an identity this wallet does not
    ///   hold, on every network (7), `.walletOperation` when called inside the
    ///   Rust runtime (6), and `.unknown` for a wallet removed or re-created
    ///   during the call, for an identity without an identity index where a
    ///   key is needed, or when the network's version could not be proved
    ///   (99).
    public func identityNeedsKeyExchangeKeys(identityId: Identifier) async throws -> Bool {
        try await identityNeedsKeys(
            identityId: identityId,
            asking: platform_wallet_identity_needs_key_exchange_keys
        )
    }

    /// Derive the keys the identity `identityId` of this wallet lacks for key
    /// exchanges (protocol version 16), store each private key in the
    /// Keychain, and return the keys, ready for the identity update that adds
    /// them. Bridges `platform_wallet_key_exchange_keys`.
    ///
    /// Rust decides (`IdentityWallet::key_exchange_key_slot`): keys are given
    /// where the network proves a protocol version with key exchanges and the
    /// identity, as the network holds it now, lacks an enabled key of either
    /// role, the key an exchange is written to (an `ML_KEM_768_ECDH_P384`
    /// DECRYPTION key of MEDIUM level) and the key that signs the exchanges
    /// it writes (an `ECDSA_P384` AUTHENTICATION key of MEDIUM level),
    /// whichever it lacks. Where none is needed this returns `[]`, and neither
    /// the resolver nor the persister is called: `[]` means no update is
    /// needed, so do not call `updateIdentity` with no keys.
    /// ``identityNeedsKeyExchangeKeys(identityId:)`` asks the same without
    /// reading the seed.
    ///
    /// The rows carry their key ids, which the wallet picks after the
    /// identity's highest (the recipient key first), and their bounds to the
    /// key exchange contract's `keyExchange` type. Pass them to
    /// `updateIdentity(identityId:addPublicKeys:signer:)` unchanged.
    ///
    /// Each private key is in the Keychain before this returns, stored through
    /// the [`IdentityKeyPersister`] callback, so the update's `KeychainSigner`
    /// makes the signing key's proof of possession with it, and later signs
    /// the exchanges the identity writes with it. Each item names
    /// `identityId` as its owner from the moment it is stored, so removing the
    /// identity from the device removes the keys even if the update adding
    /// them never landed. The mnemonic is read through the
    /// [`MnemonicResolver`] callback, keyed by this wallet's id, checked to be
    /// the wallet's own and wiped once the keys are derived. As for a new
    /// identity's keys, the persister writes the Keychain and nothing else: it
    /// runs while Rust holds the wallet's lifecycle gate.
    ///
    /// Two devices can plan the same key ids. If Rust's refresh before the
    /// update sees those keys already held, it refuses before signing
    /// (`PlatformWalletError.identityUpdateKeysAlreadyHeld`, code 106, not
    /// sent): plan again by calling this again. Concurrent updates can still
    /// race after the refresh; handle the update's outcome by its payment
    /// class.
    ///
    /// The call blocks on the network, so it runs on a detached task, off the
    /// caller's actor.
    ///
    /// - Parameters:
    ///   - identityId: The identity to add the keys to; this wallet must hold it.
    ///   - keychain: Where the private keys are stored. Defaults to
    ///     `KeychainManager.shared`, which the update's `KeychainSigner` reads.
    ///   - storage: Where the resolver reads the mnemonic. Defaults to a
    ///     fresh `WalletStorage()`.
    /// - Returns: One [`IdentityPubkey`] per key, in key id order, or `[]`.
    /// - Throws: `PlatformWalletError`. Nothing is sent by this call.
    ///   `.invalidParameter` for an `identityId` that is not 32 bytes, before
    ///   the resolver or the persister is made or Rust is called.
    ///   `.identityNotFound` for an identity this wallet does not hold (7).
    ///   With the wallet's `.notSent` class: `.sdkPinnedBelowProtocolVersion`
    ///   for an SDK pinned below the version that brought a key type (75),
    ///   `.notFound` for a wallet removed or re-created while its keys were
    ///   derived or stored (98), and `.unknown` when the resolver gave another
    ///   wallet's seed, the wallet was removed or re-created before its
    ///   identity was read, the identity has no identity index, or the
    ///   network's version could not be proved (99). Refused at the FFI
    ///   boundary, with no class: `.nullPointer` (3), `.notFound` for a wallet
    ///   handle Rust does not know (98) and `.walletOperation` when called
    ///   inside the Rust runtime, or when the resolver or a Keychain write
    ///   fails (6). Keys stored before a failure stay in the Keychain.
    public func prePersistKeyExchangeKeys(
        identityId: Identifier,
        keychain: KeychainManager = .shared,
        storage: WalletStorage = WalletStorage()
    ) async throws -> [IdentityPubkey] {
        try await prePersistAddedKeys(
            identityId: identityId,
            keychain: keychain,
            storage: storage,
            export: "key_exchange_keys",
            from: platform_wallet_key_exchange_keys
        )
    }

    /// Whether the identity `identityId` of this wallet has yet to add a
    /// classical DashPay key: an enabled secp256k1 key it can send a
    /// `contactRequest` or a `privateContactRequest` with, or one such a
    /// request can be encrypted to. Bridges
    /// `platform_wallet_identity_needs_classical_dashpay_keys`: Rust answers
    /// (`IdentityWallet::identity_needs_classical_dashpay_keys`) on the
    /// identity as the network holds it, the same at every protocol version.
    /// An identity created from version 16 lacks both. No seed is read.
    /// ``prePersistClassicalDashPayKeys(identityId:keychain:storage:)`` gives
    /// the keys it lacks.
    ///
    /// The call blocks on the network, so it runs on a detached task, off the
    /// caller's actor.
    ///
    /// - Throws: As ``identityNeedsKeyExchangeKeys(identityId:)`` does.
    public func identityNeedsClassicalDashPayKeys(identityId: Identifier) async throws -> Bool {
        try await identityNeedsKeys(
            identityId: identityId,
            asking: platform_wallet_identity_needs_classical_dashpay_keys
        )
    }

    /// Derive the classical DashPay keys the identity `identityId` of this
    /// wallet lacks, store each private key in the Keychain, and return the
    /// keys, ready for the identity update that adds them. Bridges
    /// `platform_wallet_classical_dashpay_keys`.
    ///
    /// Rust decides (`IdentityWallet::classical_dashpay_key_slot`) which of
    /// the two secp256k1 keys it lacks, ENCRYPTION and DECRYPTION, their key
    /// ids and their bounds to DashPay's `contactRequest` type. Pass the rows
    /// to `updateIdentity(identityId:addPublicKeys:signer:)` unchanged. `[]`
    /// means none is needed: do not call `updateIdentity` then. The keys are
    /// stored, and the mnemonic read, as
    /// ``prePersistKeyExchangeKeys(identityId:keychain:storage:)`` does it.
    ///
    /// An identity that also lacks its keys for key exchanges is offered the
    /// same key ids by both calls until one update has landed: add one kind,
    /// then ask for the other.
    ///
    /// - Parameters:
    ///   - identityId: The identity to add the keys to; this wallet must hold it.
    ///   - keychain: Where the private keys are stored. Defaults to
    ///     `KeychainManager.shared`, which the update's `KeychainSigner` reads.
    ///   - storage: Where the resolver reads the mnemonic. Defaults to a
    ///     fresh `WalletStorage()`.
    /// - Returns: One [`IdentityPubkey`] per key, in key id order, or `[]`.
    /// - Throws: As ``prePersistKeyExchangeKeys(identityId:keychain:storage:)``
    ///   does, and `.identityKeysUpdateRefused` (119) where Platform, at the
    ///   protocol version the network proves, would refuse the keys in an
    ///   identity update: nothing was derived and the mnemonic was not read.
    ///   Nothing is sent by this call.
    public func prePersistClassicalDashPayKeys(
        identityId: Identifier,
        keychain: KeychainManager = .shared,
        storage: WalletStorage = WalletStorage()
    ) async throws -> [IdentityPubkey] {
        try await prePersistAddedKeys(
            identityId: identityId,
            keychain: keychain,
            storage: storage,
            export: "classical_dashpay_keys",
            from: platform_wallet_classical_dashpay_keys
        )
    }

    /// An export that says whether an identity lacks keys of one kind.
    private typealias IdentityNeedsKeysExport = @Sendable (
        Handle, UnsafePointer<UInt8>?, UnsafeMutablePointer<Bool>?
    ) -> PlatformWalletFFIResult

    /// An export that gives the keys of one kind an identity lacks, their
    /// private keys to the persister.
    private typealias AddedKeysExport = @Sendable (
        Handle,
        UnsafePointer<UInt8>?,
        UnsafeMutablePointer<MnemonicResolverHandle>?,
        UnsafeMutablePointer<IdentityKeyPersisterHandle>?,
        UnsafeMutablePointer<NewIdentityKeysFFI>?
    ) -> PlatformWalletFFIResult

    /// Asks `needsKeys` about the identity `identityId`, off the caller's
    /// actor.
    private func identityNeedsKeys(
        identityId: Identifier,
        asking needsKeys: @escaping IdentityNeedsKeysExport
    ) async throws -> Bool {
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter("identityId must be 32 bytes")
        }
        let handle = self.handle
        let idBytes: [UInt8] = try identityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        return try await Task.detached(priority: .userInitiated) { [self] () -> Bool in
            // Pins the wallet, whose `deinit` destroys `handle`, for the call.
            try withExtendedLifetime(self) {
                var needs = false
                try idBytes.withUnsafeBufferPointer { idBp in
                    try needsKeys(
                        handle,
                        idBp.baseAddress!,
                        &needs
                    ).check()
                }
                return needs
            }
        }.value
    }

    /// The keys `addedKeys` gives for the identity `identityId`, each private
    /// key in the Keychain, off the caller's actor. `export` names the export
    /// in the message of a broken FFI contract.
    private func prePersistAddedKeys(
        identityId: Identifier,
        keychain: KeychainManager,
        storage: WalletStorage,
        export: String,
        from addedKeys: @escaping AddedKeysExport
    ) async throws -> [IdentityPubkey] {
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter("identityId must be 32 bytes")
        }
        let handle = self.handle
        let idBytes: [UInt8] = try identityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let resolver = MnemonicResolver(storage: storage)
        // The keys are owned by the identity from the moment they are stored.
        let persister = IdentityKeyPersister(keychain: keychain, identityId: identityId)
        return try await Task.detached(priority: .userInitiated) { [self] () -> [IdentityPubkey] in
            // Pins the wallet (its handle), the resolver and the persister
            // for the synchronous call: Rust calls back into both through
            // `passUnretained` contexts.
            try withExtendedLifetime((self, resolver, persister)) {
                var out = NewIdentityKeysFFI()
                let result = idBytes.withUnsafeBufferPointer { idBp in
                    addedKeys(
                        handle,
                        idBp.baseAddress!,
                        resolver.handle,
                        persister.handle,
                        &out
                    )
                }
                defer { platform_wallet_new_identity_keys_free(&out) }
                try result.check()

                let pubkeys = try Self.addedPubkeys(fromKeys: out, export: export)
                try Self.requireEveryKeyPersisted(
                    persister.persistedKeys.map(\.keyId),
                    keys: pubkeys,
                    export: export
                )
                return pubkeys
            }
        }.value
    }

    /// The [`IdentityPubkey`] rows of `keys`, as `export`
    /// (`platform_wallet_key_exchange_keys` or
    /// `platform_wallet_classical_dashpay_keys`) returns them: none when Rust
    /// gave no rows (the identity lacks none), otherwise each row as
    /// ``identityPubkeys(fromNewIdentityKeys:)`` reads it, with its key id and
    /// its bounds, in order.
    static func addedPubkeys(
        fromKeys keys: NewIdentityKeysFFI,
        export: String
    ) throws -> [IdentityPubkey] {
        guard keys.count > 0 else { return [] }
        return try identityPubkeys(fromNewIdentityKeys: keys, export: export)
    }

    /// The credits an asset lock funding a new identity of this wallet must
    /// hold, for a screen to show before any key is derived. Bridges
    /// `platform_wallet_new_identity_funding_minimum`: Rust estimates it, at
    /// the protocol version the network proves now, for the keys a new
    /// identity registers there, and with the classical DashPay pair a host
    /// registers after them (an ENCRYPTION and a DECRYPTION secp256k1 key
    /// bound to DashPay's `contactRequest` documents) when
    /// `includeDashPayKeys`. No seed is read.
    ///
    /// Where the network has key exchanges (protocol version 16 on),
    /// `includeDashPayKeys` adds nothing: a new identity registers no pair
    /// there, and every registration refuses one. Ask
    /// ``newIdentityTakesClassicalDashPayKeys()`` first, and pass `true` only
    /// where it answers `true`.
    ///
    /// A lock holds duffs: the credits divided by 1,000, rounded up, is the
    /// smallest lock that holds them. `registerIdentityWithFunding` refuses a
    /// lock below the figure for the keys it is given with
    /// `PlatformWalletError.identityFundingBelowMinimum`, before anything is
    /// built.
    ///
    /// The call blocks on the network, so it runs on a detached task, off the
    /// caller's actor.
    ///
    /// - Throws: `PlatformWalletError`, nothing sent: `.notFound` for a wallet
    ///   handle Rust does not know, `.walletOperation` when called inside the
    ///   Rust runtime, and the wallet's errors: `.networkProtocolVersionUnsupported`
    ///   (81), `.sdkPinnedBelowProtocolVersion` (75), or the SDK's error when
    ///   the network's version could not be proved.
    public func newIdentityFundingMinimumCredits(includeDashPayKeys: Bool) async throws -> UInt64 {
        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) { [self] () -> UInt64 in
            // Pins the wallet, whose `deinit` destroys `handle`, for the call.
            try withExtendedLifetime(self) {
                var credits: UInt64 = 0
                try platform_wallet_new_identity_funding_minimum(
                    handle,
                    includeDashPayKeys,
                    &credits
                ).check()
                return credits
            }
        }.value
    }

    /// Whether a new identity of this wallet may register the classical
    /// DashPay pair (an ENCRYPTION and a DECRYPTION secp256k1 key of MEDIUM
    /// security level bound to DashPay's `contactRequest` documents) after
    /// its keys, for a screen to decide whether to offer the pair before any
    /// key is derived. Bridges
    /// `platform_wallet_new_identity_takes_classical_dashpay_keys`: Rust
    /// answers at the protocol version the network proves now, `true` where
    /// the network has no key exchange contract and `false` where it has
    /// (protocol version 16 on), as every registration refuses the pair there
    /// (`PlatformWalletError.newIdentityClassicalDashPayKeys`). No seed is
    /// read.
    ///
    /// Once the keys are derived, follow
    /// `NewIdentityKeySet.takesClassicalDashPayKeys` (or
    /// `ProvisionedIdentity.takesClassicalDashPayKeys`) instead: it is the
    /// same answer at the version the keys were derived at. Never infer it from
    /// the keys or the funding minimum.
    ///
    /// The call blocks on the network, so it runs on a detached task, off the
    /// caller's actor.
    ///
    /// - Throws: `PlatformWalletError`, nothing sent: `.nullPointer` (3),
    ///   `.notFound` for a wallet handle Rust does not know (98),
    ///   `.walletOperation` when called inside the Rust runtime (6),
    ///   `.networkProtocolVersionUnsupported` for a network version this build
    ///   has no tables for (81), or the SDK's error when the network's version
    ///   could not be proved.
    public func newIdentityTakesClassicalDashPayKeys() async throws -> Bool {
        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) { [self] () -> Bool in
            // Pins the wallet, whose `deinit` destroys `handle`, for the call.
            try withExtendedLifetime(self) {
                var takes = false
                try platform_wallet_new_identity_takes_classical_dashpay_keys(
                    handle,
                    &takes
                ).check()
                return takes
            }
        }.value
    }

    // ----------------------------------------------------------------
    // prePersistPlatformAddressPrivateKeysForRegistration — REMOVED
    // ----------------------------------------------------------------
    //
    // Platform-address private keys are NEVER persisted. The FFI
    // signer trampoline derives them on demand per signing call from
    // `(mnemonic-in-Keychain, derivation-path-in-SwiftData)` via
    // `dash_sdk_sign_with_mnemonic_and_path` and zeroes the buffers
    // immediately. See `KeychainSigner.swift`'s `key_type == 0xFF`
    // branch.
    //
    // Identity keys still go through `prePersistIdentityKeysForRegistration`
    // above — those ARE intended to live in Keychain as primary
    // storage.

    /// Scan the wallet's DIP-9 identity authentication derivation
    /// tree for registered identities and fold any matches into the
    /// local identity manager.
    ///
    /// For each identity index in the scan range, derives the MASTER
    /// authentication public key at key index 0 and asks Platform
    /// "is there an identity registered with this pubkey hash?"
    /// (unique-hash lookup). Stops after `gapLimit` consecutive
    /// misses. Newly-discovered identities are persisted via the
    /// existing identity persister callback, so SwiftData `@Query`
    /// views refresh automatically once this call returns.
    ///
    /// - Parameters:
    ///   - startIndex: Pass `nil` (the default) to resume from the
    ///     wallet's cached last-scanned index. Pass `0` (or any
    ///     explicit `UInt32`) to start a full rescan from that
    ///     index. The cached index is never rewound — an explicit
    ///     `startIndex` below the cache just re-walks that range.
    ///   - gapLimit: Maximum consecutive empty identity indices to
    ///     tolerate before stopping. Defaults to the Rust default
    ///     (`IDENTITY_GAP_LIMIT`, currently 5) when omitted.
    ///   - storage: `WalletStorage` instance used by the resolver
    ///     callback to read the BIP-39 mnemonic from iOS Keychain.
    ///     Defaults to a fresh `WalletStorage()` — overridable for
    ///     tests.
    /// - Returns: The identifiers of any identities the scan
    ///   discovered that weren't already in the local manager.
    ///   Identities already tracked are not re-reported.
    ///
    /// # Key source: chosen by wallet capability (Rust-side)
    ///
    /// A [`MnemonicResolver`] is always passed to the FFI, but Rust
    /// decides whether to use it based on the in-process wallet's shape
    /// — it's a *capability*, not a command. iOS Keychain-backed
    /// `ExternalSignable` wallets keep their seed in Keychain, not in
    /// the `WalletManager`, so the resident derive would fail with
    /// `External signable wallet has no private key`; for those, Rust
    /// resolves the mnemonic on demand (keyed by this wallet's own
    /// `walletId`) and derives the scan keys from it — the same
    /// mechanism identity registration uses. The resolver is consulted
    /// only when the in-process wallet lacks resident keys: wallets that
    /// hold resident private keys (e.g. created from a raw seed via
    /// `createWallet(seed:)`, or whose mnemonic was never persisted to
    /// `WalletStorage`) keep scanning via the in-process derive and
    /// never touch the resolver. No mnemonic / derivation pipeline runs
    /// in Swift; this stays a thin bridge per `swift-sdk/CLAUDE.md`.
    public func discoverIdentities(
        startIndex: UInt32? = nil,
        gapLimit: UInt32? = nil,
        storage: WalletStorage = WalletStorage()
    ) async throws -> [Identifier] {
        let handle = self.handle
        let startArg: Int64 = startIndex.map(Int64.init) ?? -1
        let gapArg: UInt32 = gapLimit ?? 0
        // The resolver reads the mnemonic from iOS Keychain on demand;
        // Rust pins it to this wallet handle's own `walletId`, so no
        // wallet-id argument is passed. `MnemonicResolver` is
        // `@unchecked Sendable`; capture it in the detached closure and
        // wrap the FFI call in `withExtendedLifetime` so ARC keeps it
        // alive for the synchronous call's duration (its FFI ctx is a
        // `passUnretained` pointer — see the type's "Lifetime
        // contract").
        let resolver = MnemonicResolver(storage: storage)
        return try await Task.detached(priority: .userInitiated) {
            () -> [Identifier] in
            try withExtendedLifetime(resolver) {
                var found = DiscoveredIdentityIdsFFI()
                let result = platform_wallet_discover_identities(
                    handle,
                    resolver.handle,
                    startArg,
                    gapArg,
                    &found
                )
                defer { platform_wallet_discover_identities_free(&found) }
                try result.check()
                guard let base = found.ids, found.count > 0 else {
                    return []
                }
                var ids: [Identifier] = []
                ids.reserveCapacity(Int(found.count))
                for i in 0..<Int(found.count) {
                    var tuple = base[i]
                    let data = Swift.withUnsafeBytes(of: &tuple) { Data($0) }
                    ids.append(data)
                }
                return ids
            }
        }.value
    }

    /// Load the identity registered for this wallet at a single,
    /// known BIP-9 identity index and fold it into the local identity
    /// manager.
    ///
    /// Derives the MASTER authentication public key at key index 0 for
    /// the given `identityIndex` and asks Platform "is there an identity
    /// registered with this pubkey hash?" (unique-hash lookup). Unlike
    /// `discoverIdentities`, this probes exactly ONE index rather than
    /// gap-limit scanning a range — the two share the same DIP-9 MASTER
    /// slot, so they resolve the same identity at the same index. If an
    /// identity is found it is persisted via the existing identity
    /// persister callback, so SwiftData `@Query` views refresh
    /// automatically once this call returns.
    ///
    /// - Parameters:
    ///   - identityIndex: The BIP-9 identity index to probe.
    ///   - storage: `WalletStorage` instance used by the resolver
    ///     callback to read the BIP-39 mnemonic from iOS Keychain.
    ///     Defaults to a fresh `WalletStorage()` — overridable for
    ///     tests.
    /// - Returns: The identifier of the identity registered at
    ///   `identityIndex`, or `nil` if none is registered there.
    ///
    /// # Key source: chosen by wallet capability (Rust-side)
    ///
    /// A [`MnemonicResolver`] is always passed to the FFI, but Rust
    /// decides whether to use it based on the in-process wallet's shape
    /// — it's a *capability*, not a command. iOS Keychain-backed
    /// `ExternalSignable` wallets keep their seed in Keychain, not in
    /// the `WalletManager`, so the resident derive would fail with
    /// `External signable wallet has no private key`; for those, Rust
    /// resolves the mnemonic on demand (keyed by this wallet's own
    /// `walletId`) and derives the probe key from it — the same
    /// mechanism identity discovery and registration use. Wallets that
    /// hold resident private keys keep probing via the in-process
    /// derive and never touch the resolver. No mnemonic / derivation
    /// pipeline runs in Swift; this stays a thin bridge per
    /// `swift-sdk/CLAUDE.md`.
    public func loadIdentity(
        atIndex identityIndex: UInt32,
        storage: WalletStorage = WalletStorage()
    ) async throws -> Identifier? {
        let handle = self.handle
        // The resolver reads the mnemonic from iOS Keychain on demand;
        // Rust pins it to this wallet handle's own `walletId`, so no
        // wallet-id argument is passed. `MnemonicResolver` is
        // `@unchecked Sendable`; capture it in the detached closure and
        // wrap the FFI call in `withExtendedLifetime` so ARC keeps it
        // alive for the synchronous call's duration (its FFI ctx is a
        // `passUnretained` pointer — see the type's "Lifetime
        // contract").
        let resolver = MnemonicResolver(storage: storage)
        return try await Task.detached(priority: .userInitiated) {
            () -> Identifier? in
            try withExtendedLifetime(resolver) {
                var found = false
                var idBytes = [UInt8](repeating: 0, count: 32)
                let result = idBytes.withUnsafeMutableBufferPointer {
                    idBuf -> PlatformWalletFFIResult in
                    platform_wallet_load_identity_at_index(
                        handle,
                        resolver.handle,
                        identityIndex,
                        &found,
                        idBuf.baseAddress!
                    )
                }
                try result.check()
                guard found else { return nil }
                return Data(idBytes)
            }
        }.value
    }
}

// MARK: - DPNS operations

/// Simple search-result struct surfaced by `searchDpnsNames`. Mirrors
/// the Rust `DpnsSearchResultFFI` row shape in a Sendable Swift value.
public struct DpnsSearchResult: Sendable, Equatable, Identifiable {
    public let identityId: Identifier
    public let fullName: String
    /// Unique per row: a single identity can own several names that
    /// match a prefix, and a contested name shares `fullName` across
    /// contenders — so neither field alone is unique. Combine both.
    public var id: String { "\(fullName)|\(identityId.toBase58String())" }
}

extension ManagedPlatformWallet {
    /// Register a DPNS name for `identityId` on Platform using an
    /// externally-supplied `KeychainSigner`.
    ///
    /// Architecturally aligned with
    /// `registerIdentityFromAddresses(...identitySigner:addressSigner:)`:
    /// every signature on this path crosses the FFI boundary via the
    /// Swift-side signer's vtable, so the wallet's own seed never
    /// participates. Required for watch-only wallets restored from
    /// SwiftData state (where the seed lives in iOS Keychain rather
    /// than the in-process `WalletManager`).
    ///
    /// Goes through `IdentityWallet::register_name_with_external_signer`,
    /// which on success:
    ///   1. broadcasts the DPNS preorder + domain documents (signing
    ///      via the supplied `signer.handle`),
    ///   2. appends the new `DpnsNameInfo` to
    ///      `ManagedIdentity.dpns_names`, or, for a contested name
    ///      (not owned until its contest ends), its normalized label to
    ///      `ManagedIdentity.contested_dpns_names`,
    ///   3. queues the updated identity in the persister so the
    ///      SwiftData `PersistentIdentity` row refreshes via the
    ///      `on_persist_identities_fn` callback.
    ///
    /// The Rust side picks the HIGH/CRITICAL authentication key the
    /// document state transition requires from the identity's own
    /// `public_keys` map; the signer's role is to sign with whatever
    /// key was picked.
    ///
    /// `maxContestFund` is the most, in credits, the identity pays into
    /// the contest a contested name joins, and the identity must hold it;
    /// `nil` states the current fund to join, read just before signing. A
    /// name that joins no contest ignores it.
    ///
    /// Returns the full domain name (e.g. `"alice.dash"`).
    @discardableResult
    public func registerDpnsName(
        identityId: Identifier,
        name: String,
        signer: KeychainSigner,
        maxContestFund: UInt64? = nil
    ) async throws -> String {
        try await registerDpnsName(
            identityId: identityId, name: name, signer: signer, maxContestFund: maxContestFund,
            waitEvidence: .discard
        ).value
    }

    /// ``registerDpnsName(identityId:name:signer:maxContestFund:)`` with the
    /// evidence of its waits (``WalletWriteEvidence``) beside the full
    /// domain name. Refuses, fails and succeeds exactly as the plain call
    /// does.
    ///
    /// A registration sends up to three transitions, and its evidence lists
    /// them in the order they were sent:
    /// ``WalletWriteStep/dpnsExpiringPreorderDelete``, only when a pending
    /// preorder about to expire was deleted first;
    /// ``WalletWriteStep/dpnsPreorder``; and ``WalletWriteStep/dpnsDomain``.
    /// The preorder step is ``WalletWriteAbsentWait/earlierResultAdopted``
    /// when a pending preorder an earlier registration left was revealed
    /// again: this call sent no preorder and waited for none. Every other
    /// step holds what its wait established, and no step gives another
    /// absent reason. Read a step with
    /// ``WalletWriteEvidence/waitEvidence(for:)`` or by its name, not by its
    /// position.
    public func registerDpnsNameWithWaitResult(
        identityId: Identifier,
        name: String,
        signer: KeychainSigner,
        maxContestFund: UInt64? = nil
    ) async throws -> WalletWriteResult<String> {
        let (value, evidence) = try await registerDpnsName(
            identityId: identityId, name: name, signer: signer, maxContestFund: maxContestFund,
            waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func registerDpnsName<Evidence>(
        identityId: Identifier,
        name: String,
        signer: KeychainSigner,
        maxContestFund: UInt64?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: String, evidence: Evidence) {
        let handle = self.handle
        // Take the raw signer handle outside the Task. `KeychainSigner`
        // uses `passUnretained` for its FFI ctx, so the pointer is only
        // safe while the Swift `signer` object is alive: the task pins it
        // with `withExtendedLifetime` across the call (see the "Lifetime
        // contract" note on `KeychainSigner`).
        let signerHandle = signer.handle
        // Capture the 32-byte payload by value into a Sendable
        // `[UInt8]` so the detached Task can hand a fresh pointer
        // back to the FFI.
        let idBytes: [UInt8] = try identityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        // `0` asks the Rust side for the current fund to join.
        let contestFund = maxContestFund ?? 0
        return try await Task.detached(priority: .userInitiated) {
            [self] () -> (value: String, evidence: Evidence) in
            var outPtr: UnsafeMutablePointer<CChar>? = nil
            defer { if let p = outPtr { platform_wallet_string_free(p) } }
            // Pins the signer (a `passUnretained` ctx, destroyed in its
            // `deinit`) and the wallet (whose `deinit` destroys `handle`)
            // across the whole synchronous FFI call.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    idBytes.withUnsafeBufferPointer { idBp -> PlatformWalletFFIResult in
                        name.withCString { namePtr in
                            platform_wallet_register_dpns_name_with_signer_with_wait_result(
                                handle,
                                idBp.baseAddress!,
                                namePtr,
                                contestFund,
                                signerHandle,
                                &outPtr,
                                waitResultOut
                            )
                        }
                    }
                }
            }, value: {
                guard let p = outPtr else {
                    throw PlatformWalletError.walletOperation(
                        "register_dpns_name_with_signer returned a null full-domain-name pointer",
                        payment: .handbackFailure
                    )
                }
                return String(cString: p)
            })
        }.value
    }

    /// Resolve a DPNS name (`"alice"` or `"alice.dash"`) to an
    /// identity id. Returns `nil` when the name is unregistered.
    public func resolveDpnsName(_ name: String) async throws -> Identifier? {
        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) { () -> Identifier? in
            var buf = [UInt8](repeating: 0, count: 32)
            var found = false
            let result = buf.withUnsafeMutableBufferPointer { bp -> PlatformWalletFFIResult in
                name.withCString { namePtr in
                    platform_wallet_resolve_dpns_name(
                        handle,
                        namePtr,
                        bp.baseAddress!,
                        &found
                    )
                }
            }
            try result.check()
            guard found else { return nil }
            return Data(buf)
        }.value
    }

    /// Prefix-search DPNS documents on Platform.
    ///
    /// `limit == 0` defers to the SDK's default cap (currently 10).
    public func searchDpnsNames(
        prefix: String,
        limit: UInt32 = 0
    ) async throws -> [DpnsSearchResult] {
        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) { () -> [DpnsSearchResult] in
            var outPtr: UnsafeMutablePointer<DpnsSearchResultFFI>? = nil
            var outCount: UInt = 0
            let result = prefix.withCString { prefixPtr in
                platform_wallet_search_dpns_names(
                    handle,
                    prefixPtr,
                    limit,
                    &outPtr,
                    &outCount
                )
            }
            try result.check()
            guard let ptr = outPtr, outCount > 0 else {
                return []
            }
            defer { dpns_search_results_free(ptr, outCount) }
            var results: [DpnsSearchResult] = []
            results.reserveCapacity(Int(outCount))
            for i in 0..<Int(outCount) {
                let entry = ptr[i]
                let label = entry.label.map { String(cString: $0) } ?? ""
                var idTuple = entry.identity_id
                let identityId = Swift.withUnsafeBytes(of: &idTuple) { Data($0) }
                results.append(.init(identityId: identityId, fullName: label))
            }
            return results
        }.value
    }
}

// MARK: - DPNS name cache sync

extension ManagedPlatformWallet {
    /// Fetch DPNS usernames owned by `identityId` from Platform and
    /// merge them into the local cache
    /// (`ManagedIdentity.dpns_names`). Returns the number of
    /// newly-added labels.
    ///
    /// Prefer this over `sdk.dpnsGetUsername(...)` — this path goes
    /// through the wallet's identity changeset so the
    /// `PersistentIdentity` row refreshes via the persister
    /// callback, and subsequent reads can come off the local cache
    /// via `ManagedIdentity.getDpnsNames()` without an RPC.
    @discardableResult
    public func syncDpnsNames(identityId: Identifier) async throws -> UInt32 {
        let handle = self.handle
        let idBytes: [UInt8] = try identityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        return try await Task.detached(priority: .userInitiated) { () -> UInt32 in
            var added: UInt32 = 0
            let result = idBytes.withUnsafeBufferPointer { bp in
                platform_wallet_sync_dpns_names(handle, bp.baseAddress!, &added)
            }
            try result.check()
            return added
        }.value
    }

    /// Fetch the current vote state for a contested DPNS label
    /// `identityId` is contending for. Returns `nil` when the
    /// lookup doesn't hit (contest doesn't exist, identity isn't
    /// contending, or contest already resolved).
    ///
    /// Ephemeral — never cached. Vote tallies, winner state, and
    /// contender set change throughout the voting period, so the
    /// caller asks fresh whenever it needs the details. Safe to
    /// call on pull-to-refresh. Prefer this over
    /// `sdk.dpnsGetContestedVoteState` directly so the unified
    /// DashPay/DPNS read surface stays consistent across the UI.
    public func fetchContestVoteState(
        identityId: Identifier,
        label: String
    ) async throws -> ContestVoteState? {
        let handle = self.handle
        let idBytes: [UInt8] = try identityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        return try await Task.detached(priority: .userInitiated) {
            () -> ContestVoteState? in
            var state = ContestVoteStateFFI()
            var found = false
            let result = idBytes.withUnsafeBufferPointer { idBp -> PlatformWalletFFIResult in
                label.withCString { labelPtr in
                    platform_wallet_fetch_contest_vote_state(
                        handle,
                        idBp.baseAddress!,
                        labelPtr,
                        &state,
                        &found
                    )
                }
            }
            defer { contest_vote_state_ffi_free(&state) }
            try result.check()
            guard found else { return nil }
            return ContestVoteState(ffi: state)
        }.value
    }

    /// Fetch the labels of DPNS contests `identityId` is currently
    /// contending for (voting period active, not resolved) and
    /// replace `ManagedIdentity.contested_dpns_names` wholesale.
    ///
    /// Use this as the read source for contested-name lists —
    /// resolved contests automatically drop out of the local cache
    /// because Rust writes a full snapshot, not a dedup-append.
    /// Contest metadata (contenders, vote state, end time) isn't
    /// cached; callers that need those details should still query
    /// `Sdk::get_contested_dpns_vote_state` directly since they
    /// change throughout the voting period.
    @discardableResult
    public func syncContestedDpnsNames(identityId: Identifier) async throws -> UInt32 {
        let handle = self.handle
        let idBytes: [UInt8] = try identityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        return try await Task.detached(priority: .userInitiated) { () -> UInt32 in
            var count: UInt32 = 0
            let result = idBytes.withUnsafeBufferPointer { bp in
                platform_wallet_sync_contested_dpns_names(
                    handle,
                    bp.baseAddress!,
                    &count
                )
            }
            try result.check()
            return count
        }.value
    }
}

// MARK: - DashPay contact requests + payments

extension ManagedPlatformWallet {
    /// Return a Swift-owned `ManagedIdentity` handle for `identityId`
    /// by looking it up inside this wallet's `IdentityManager`.
    ///
    /// The returned handle is a snapshot clone — it doesn't track
    /// further Rust-side mutations on the live identity. Call again
    /// after each sync round to pick up fresh contact-request state
    /// etc. Throws `.identityNotFound` when the wallet doesn't know
    /// this identity.
    public func managedIdentity(identityId: Identifier) throws -> ManagedIdentity {
        var outHandle: Handle = NULL_HANDLE
        let result = try identityId.withFFIBytes { idPtr in
            platform_wallet_get_managed_identity(
                handle,
                idPtr,
                &outHandle
            )
        }
        try result.check()
        return ManagedIdentity(handle: outHandle)
    }

    /// Sync received contact requests for every managed identity on
    /// this wallet from Platform. Returns wrappers for each
    /// newly-discovered request (an empty array when nothing new
    /// arrived).
    @discardableResult
    public func syncContactRequests() async throws -> [ContactRequest] {
        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) { () -> [ContactRequest] in
            var array = ContactRequestHandleArray()
            let result = platform_wallet_sync_contact_requests(handle, &array)
            try result.check()
            defer { platform_wallet_contact_request_handle_array_free(&array) }
            return ContactRequest.owned(from: array)
        }.value
    }

    /// Send a contact request using an externally-supplied
    /// `KeychainSigner` for the document state-transition.
    ///
    /// Architecturally aligned with the other `_with_signer` flows
    /// (DPNS register, identity register, ...). Required for
    /// watch-only wallets and the architecturally correct path per
    /// `swift-sdk/CLAUDE.md` — no signing happens via the wallet's
    /// own seed on this path.
    ///
    /// CAVEAT — ECDH derivation: the contact-request encryption step
    /// still derives the sender's ECDH private key from the wallet
    /// seed Rust-side. Watch-only wallets will fail at that step
    /// until a follow-up FFI pushes ECDH across as well.
    ///
    /// `intent` is the user's to say. The outcome says whether this call sent the
    /// request the contact now has, and why one it sent carries no shielded address.
    /// `shieldedAddress` is the user's to say too: whether it gives the contact one.
    public func sendContactRequest(
        senderIdentityId: Identifier,
        recipientIdentityId: Identifier,
        intent: ContactRequestIntent,
        shieldedAddress: ShieldedAddressChoice = .give,
        accountLabel: String? = nil,
        autoAcceptProof: Data? = nil,
        signer: KeychainSigner
    ) async throws -> ContactRequestOutcome {
        try await sendContactRequest(
            senderIdentityId: senderIdentityId, recipientIdentityId: recipientIdentityId,
            intent: intent, shieldedAddress: shieldedAddress, accountLabel: accountLabel,
            autoAcceptProof: autoAcceptProof, signer: signer, waitEvidence: .discard
        ).value
    }

    /// ``sendContactRequest(senderIdentityId:recipientIdentityId:intent:shieldedAddress:accountLabel:autoAcceptProof:signer:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// outcome, the missing shielded address's reason included, as the plain
    /// call returns it. Refuses, fails and succeeds exactly as the plain
    /// call does. An error does not by itself mean that nothing was sent:
    /// read its payment class (`PlatformWalletError.payment`).
    ///
    /// Its one step, when there is one, is
    /// ``WalletWriteStep/dashpayContactRequest``. With `.sent` it holds what
    /// the wait for the request established. With `.alreadySent` this call
    /// sent nothing: the step carries
    /// ``WalletWriteAbsentWait/earlierResultAdopted`` where a proved read of
    /// this call returned the very request the call hands out (the same
    /// sender, recipient, account reference and kind), and the evidence has
    /// no steps where the wallet only tracked that request as sent already,
    /// a send that read one request and is handed a newer one tracked
    /// meanwhile included. No steps say that this call holds no result of a
    /// wait, and no more: never that nothing was sent, and not that any call
    /// waited for the request.
    public func sendContactRequestWithWaitResult(
        senderIdentityId: Identifier,
        recipientIdentityId: Identifier,
        intent: ContactRequestIntent,
        shieldedAddress: ShieldedAddressChoice = .give,
        accountLabel: String? = nil,
        autoAcceptProof: Data? = nil,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<ContactRequestOutcome> {
        let (value, evidence) = try await sendContactRequest(
            senderIdentityId: senderIdentityId, recipientIdentityId: recipientIdentityId,
            intent: intent, shieldedAddress: shieldedAddress, accountLabel: accountLabel,
            autoAcceptProof: autoAcceptProof, signer: signer, waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func sendContactRequest<Evidence>(
        senderIdentityId: Identifier,
        recipientIdentityId: Identifier,
        intent: ContactRequestIntent,
        shieldedAddress: ShieldedAddressChoice,
        accountLabel: String?,
        autoAcceptProof: Data?,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: ContactRequestOutcome, evidence: Evidence) {
        let handle = self.handle
        let signerHandle = signer.handle
        // Resolver-backed core signer: the contact-request crypto (friendship
        // xpub, ECDH shared secret, DIP-15 accountReference) is derived through
        // the Keychain mnemonic resolver Rust-side, so no resident seed is
        // needed and watch-only / external-signable wallets work.
        let coreSigner = MnemonicResolver()
        let senderBytes: [UInt8] = try senderIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let recipientBytes: [UInt8] = try recipientIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let accountLabel = accountLabel
        let autoAcceptProof = autoAcceptProof

        return try await Task.detached(priority: .userInitiated) {
            () -> (value: ContactRequestOutcome, evidence: Evidence) in
            var outHandle: Handle = NULL_HANDLE
            var outcome = UInt8.max
            var missingAddress = MissingShieldedAddressFFI()
            // `withExtendedLifetime` keeps the wallet, the document signer and the
            // resolver alive across the synchronous FFI call — the optimizer
            // can otherwise drop them mid-call and a vtable callback would
            // use-after-free.
            return try waitEvidence.walletCall({ waitResultOut -> PlatformWalletFFIResult in
                withExtendedLifetime((self, signer, coreSigner)) {
                    senderBytes.withUnsafeBufferPointer {
                        senderBp -> PlatformWalletFFIResult in
                        recipientBytes.withUnsafeBufferPointer { recipientBp -> PlatformWalletFFIResult in
                            let callWithLabel: (UnsafePointer<CChar>?) -> PlatformWalletFFIResult = {
                                labelPtr in
                                if let autoAcceptProof, !autoAcceptProof.isEmpty {
                                    return autoAcceptProof.withUnsafeBytes { rawBuf in
                                        let bytesPtr = rawBuf.baseAddress?
                                            .assumingMemoryBound(to: UInt8.self)
                                        return platform_wallet_send_contact_request_with_signer_with_wait_result(
                                            handle,
                                            senderBp.baseAddress!,
                                            recipientBp.baseAddress!,
                                            intent.ffi,
                                            shieldedAddress.leavesOut,
                                            labelPtr,
                                            bytesPtr,
                                            UInt(autoAcceptProof.count),
                                            signerHandle,
                                            coreSigner.handle,
                                            &outHandle,
                                            &outcome,
                                            &missingAddress,
                                            waitResultOut
                                        )
                                    }
                                } else {
                                    return platform_wallet_send_contact_request_with_signer_with_wait_result(
                                        handle,
                                        senderBp.baseAddress!,
                                        recipientBp.baseAddress!,
                                        intent.ffi,
                                        shieldedAddress.leavesOut,
                                        labelPtr,
                                        nil,
                                        0,
                                        signerHandle,
                                        coreSigner.handle,
                                        &outHandle,
                                        &outcome,
                                        &missingAddress,
                                        waitResultOut
                                    )
                                }
                            }
                            if let accountLabel {
                                return accountLabel.withCString { callWithLabel($0) }
                            } else {
                                return callWithLabel(nil)
                            }
                        }
                    }
                }
            }, value: {
                // The request may have been sent by now
                try PlatformWalletError.readingPaidOutput {
                    try ContactRequestOutcome(
                        ffi: outcome, request: ContactRequest(handle: outHandle), missingAddress: missingAddress)
                }
            })
        }.value
    }

    /// The text of the contact code that
    /// `showContactCode(ownerIdentityId:username:)` shows, without its kind, its
    /// expiry and whether it was recorded: use that one to show a code. It throws
    /// as that one does.
    public func buildAutoAcceptQR(
        ownerIdentityId: Identifier,
        username: String
    ) async throws -> String {
        try await showContactCode(ownerIdentityId: ownerIdentityId, username: username).code
    }

    /// Send a public contact request to the owner of `uri`, the text of a scanned
    /// contact code (`dash:?du=<username>&dapk=<key>`), where the route names
    /// DashPay's older types (`ContactRequestRoute.classical`). Rust reads the code,
    /// looks its username up and asks the route again. A request that has to go
    /// another way is refused as `.invalidParameter`, with nothing sent:
    /// `PlatformWalletManager.sendKeyExchangeContactRequest` with the scanned text
    /// sends the one through a key exchange. `ContactRequest.hasContactCodeProof()`
    /// says whether the request carries the proof that it came from the code; one
    /// already sent is returned as it was sent. `intent` and `shieldedAddress` are as
    /// for `sendContactRequest`.
    public func sendContactRequestFromQR(
        senderIdentityId: Identifier,
        uri: String,
        intent: ContactRequestIntent,
        shieldedAddress: ShieldedAddressChoice = .give,
        signer: KeychainSigner
    ) async throws -> ContactRequestOutcome {
        try await sendContactRequestFromQR(
            senderIdentityId: senderIdentityId, uri: uri, intent: intent,
            shieldedAddress: shieldedAddress, signer: signer, waitEvidence: .discard
        ).value
    }

    /// ``sendContactRequestFromQR(senderIdentityId:uri:intent:shieldedAddress:signer:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// outcome, the missing shielded address's reason included, as the plain
    /// call returns it. Refuses, fails and succeeds exactly as the plain
    /// call does. An error does not by itself mean that nothing was sent:
    /// read its payment class (`PlatformWalletError.payment`).
    ///
    /// Its one step, when there is one, is
    /// ``WalletWriteStep/dashpayContactRequest``. With `.sent` it holds what
    /// the wait for the request established. With `.alreadySent` this call
    /// sent nothing: the step carries
    /// ``WalletWriteAbsentWait/earlierResultAdopted`` where a proved read of
    /// this call returned the very request the call hands out (the same
    /// sender, recipient, account reference and kind), and the evidence has
    /// no steps where the wallet only tracked that request as sent already,
    /// a send that read one request and is handed a newer one tracked
    /// meanwhile included. No steps say that this call holds no result of a
    /// wait, and no more: never that nothing was sent, and not that any call
    /// waited for the request.
    public func sendContactRequestFromQRWithWaitResult(
        senderIdentityId: Identifier,
        uri: String,
        intent: ContactRequestIntent,
        shieldedAddress: ShieldedAddressChoice = .give,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<ContactRequestOutcome> {
        let (value, evidence) = try await sendContactRequestFromQR(
            senderIdentityId: senderIdentityId, uri: uri, intent: intent,
            shieldedAddress: shieldedAddress, signer: signer, waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func sendContactRequestFromQR<Evidence>(
        senderIdentityId: Identifier,
        uri: String,
        intent: ContactRequestIntent,
        shieldedAddress: ShieldedAddressChoice,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: ContactRequestOutcome, evidence: Evidence) {
        let handle = self.handle
        let signerHandle = signer.handle
        let coreSigner = MnemonicResolver()
        let senderBytes: [UInt8] = try senderIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }

        return try await Task.detached(priority: .userInitiated) {
            () -> (value: ContactRequestOutcome, evidence: Evidence) in
            var outHandle: Handle = NULL_HANDLE
            var outcome = UInt8.max
            var missingAddress = MissingShieldedAddressFFI()
            return try waitEvidence.walletCall({ waitResultOut -> PlatformWalletFFIResult in
                withExtendedLifetime((self, signer, coreSigner)) {
                    senderBytes.withUnsafeBufferPointer { senderBp -> PlatformWalletFFIResult in
                        uri.withCString { uriPtr in
                            platform_wallet_send_contact_request_from_qr_with_wait_result(
                                handle,
                                senderBp.baseAddress!,
                                uriPtr,
                                intent.ffi,
                                shieldedAddress.leavesOut,
                                signerHandle,
                                coreSigner.handle,
                                &outHandle,
                                &outcome,
                                &missingAddress,
                                waitResultOut
                            )
                        }
                    }
                }
            }, value: {
                // The request may have been sent by now
                try PlatformWalletError.readingPaidOutput {
                    try ContactRequestOutcome(
                        ffi: outcome, request: ContactRequest(handle: outHandle), missingAddress: missingAddress)
                }
            })
        }.value
    }

    // MARK: - DashPay invitations (DIP-13)

    /// Upper bound, in duffs, on the amount an invitation voucher may lock —
    /// the Rust-enforced cap `createInvitation` rejects above. Read it rather
    /// than restating it: Rust owns the value, and a client-side copy diverges
    /// the moment the constant moves.
    public static var maxInvitationDuffs: UInt64 {
        platform_wallet_invitation_max_duffs()
    }

    /// Fixed floor, in duffs, under every invitation voucher. Not the minimum
    /// a new one needs, which depends on the network: ask
    /// ``invitationMinimumDuffs()`` for the amount `createInvitation` takes.
    public static var minInvitationDuffs: UInt64 {
        platform_wallet_invitation_min_duffs()
    }

    /// The smallest amount, in duffs, `createInvitation` funds a voucher with
    /// from this wallet, for a screen to show and check first. Bridges
    /// `platform_wallet_invitation_minimum_duffs`: Rust's figure for what a
    /// claim needs to register a new identity's keys at the protocol version
    /// the network proves now, or at the latest this build knows when that
    /// costs more. No seed is read.
    ///
    /// The call blocks on the network, so it runs on a detached task, off the
    /// caller's actor.
    ///
    /// - Throws: `PlatformWalletError`, nothing sent: `.notFound` for a wallet
    ///   handle Rust does not know, `.walletOperation` when called inside the
    ///   Rust runtime, `.networkProtocolVersionUnsupported` (81), or the SDK's
    ///   error when the network's version could not be proved.
    public func invitationMinimumDuffs() async throws -> UInt64 {
        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) { [self] () -> UInt64 in
            // Pins the wallet, whose `deinit` destroys `handle`, for the call.
            try withExtendedLifetime(self) {
                var duffs: UInt64 = 0
                try platform_wallet_invitation_minimum_duffs(handle, &duffs).check()
                return duffs
            }
        }.value
    }

    /// Read-only preview of a `dashpay://invite` link, decoded via
    /// `parseInvitation(uri:)` without claiming it. Drives the claim sheet's
    /// pre-claim summary + the contact-bootstrap decision.
    public struct InvitationPreview: Sendable {
        /// The link decoded structurally. When false, every other field is unset
        /// and the link is malformed / unreadable.
        public let structurallyValid: Bool
        /// The link carried an `islock`, so the claim will build an InstantSend
        /// proof; `false` is a ChainLock-confirmed invite (still claimable). Not a
        /// claimability gate — the proof is reconstructed at claim time.
        public let isInstant: Bool
        /// The link carried inviter METADATA (a username, display name, or
        /// avatar). Presence does NOT mean the contact bootstrap is available:
        /// a metadata-only link (display-name/avatar without a `du` username)
        /// still sets this flag while `inviterUsername` stays nil, and the
        /// bootstrap needs the username. Gate contact features on a non-nil
        /// `inviterUsername`, not on this flag.
        public let hasInviter: Bool
        /// Always nil: the legacy link carries only the inviter's username, not an
        /// identity id (resolve it via `resolveDpnsName` at contact-bootstrap).
        public let inviterId: Data?
        /// Inviter DPNS username when the link carried `du`, else nil — the
        /// contact-bootstrap precondition (may be nil even when `hasInviter`).
        public let inviterUsername: String?
        /// Always 0: the amount isn't in the link (it carries the funding txid,
        /// not the proof). Read it with ``invitationClaimStatus(uri:)``.
        public let amountDuffs: UInt64
        /// Always 0: the legacy link carries no expiry field.
        public let expiryUnix: UInt32
        /// Inviter display name (`display-name`) when the link carried one.
        public let inviterDisplayName: String?
        /// Inviter avatar URL (`avatar-url`, percent-decoded) when the link
        /// carried one. Unvalidated — treat as untrusted input.
        public let inviterAvatarURL: String?
    }

    /// The invitee's pre-claim view of an invitation, from
    /// ``invitationClaimStatus(uri:)``.
    public struct InvitationClaimStatus: Sendable, Equatable {
        /// The identity the claim would create (32 bytes).
        public let prospectiveIdentityId: Data
        /// Value of the credit output the voucher key controls (duffs). This is
        /// the tier signal: the link does not say whether it funds a contested
        /// or a non-contested username, the amount the inviter locked does.
        public let amountDuffs: UInt64
        /// The claim would submit an InstantSend proof.
        public let isInstant: Bool
        /// The funding transaction is chain-locked. `false` together with
        /// `isInstant == false` is a ChainLock-only invitation that cannot be
        /// claimed until its funding transaction is chain-locked.
        public let isChainLocked: Bool
        /// An identity already exists at `prospectiveIdentityId` — the
        /// invitation was claimed. `false` does NOT prove the voucher is
        /// unspent (a reclaim top-up consumes it without creating this
        /// identity), so the claim can still fail late.
        public let alreadyClaimed: Bool
        /// Whether this wallet made the claim: `true` only when the wallet
        /// records the invitation's identity in one of its registration
        /// slots, `false` whenever `alreadyClaimed` is false, and `nil` for
        /// any other claimed invitation (no key the identity holds decides
        /// it). Always `nil` for a claimed invitation from
        /// ``invitationClaimStatus(uri:)``, which does not ask.
        public let claimedByThisWallet: Bool?

        /// `claimedByThisWallet` defaults to unknown; Rust reports `false`
        /// for an unclaimed invitation.
        public init(
            prospectiveIdentityId: Data,
            amountDuffs: UInt64,
            isInstant: Bool,
            isChainLocked: Bool,
            alreadyClaimed: Bool,
            claimedByThisWallet: Bool? = nil
        ) {
            self.prospectiveIdentityId = prospectiveIdentityId
            self.amountDuffs = amountDuffs
            self.isInstant = isInstant
            self.isChainLocked = isChainLocked
            self.alreadyClaimed = alreadyClaimed
            self.claimedByThisWallet = claimedByThisWallet
        }

        init(_ ffi: InvitationClaimStatusFFI) {
            let claimedByThisWallet: Bool?
            switch ffi.claimed_by_this_wallet {
            case UInt8(INVITATION_CLAIMED_BY_THIS_WALLET_NO): claimedByThisWallet = false
            case UInt8(INVITATION_CLAIMED_BY_THIS_WALLET_YES): claimedByThisWallet = true
            default: claimedByThisWallet = nil
            }
            self.init(
                prospectiveIdentityId: withUnsafeBytes(of: ffi.prospective_identity_id) { Data($0) },
                amountDuffs: ffi.amount_duffs,
                isInstant: ffi.is_instant,
                isChainLocked: ffi.is_chain_locked,
                alreadyClaimed: ffi.already_claimed,
                claimedByThisWallet: claimedByThisWallet
            )
        }
    }

    /// Create a DashPay invitation (DIP-13): fund a one-time asset-lock voucher
    /// at the invitation derivation path and return a shareable
    /// `dashpay://invite` link.
    ///
    /// **The returned link contains the voucher private key — it is a bearer
    /// credential.** Do NOT log it, and copy it with a sensitive-pasteboard flag
    /// so it isn't synced across devices.
    ///
    /// Pass `inviterIdentityId` + `inviterUsername` to opt into the
    /// contact-bootstrap (the link then carries the inviter so the invitee can
    /// send a contact request back); pass `nil` for both for a pure funding
    /// voucher. `nowUnix` is the current unix time in seconds (e.g.
    /// `UInt32(Date().timeIntervalSince1970)`); the advisory expiry is derived
    /// Rust-side as `nowUnix + MAX_INVITATION_TTL_SECS` (~24h). A zero `nowUnix`
    /// is rejected.
    ///
    /// Builds an L1 asset-lock transaction Rust-side from the `fundingAccount`
    /// (which must have spendable Core UTXOs), so this is a long-running call.
    /// Only the Core-side `MnemonicResolver` is used (no identity signer): pure
    /// voucher creation registers no identity.
    public func createInvitation(
        amountDuffs: UInt64,
        fundingAccount: UInt32,
        inviterIdentityId: Identifier?,
        inviterUsername: String?,
        nowUnix: UInt32
    ) async throws -> String {
        if inviterIdentityId != nil && inviterUsername == nil {
            throw PlatformWalletError.invalidParameter(
                "inviterUsername is required when inviterIdentityId is provided"
            )
        }
        let handle = self.handle
        let coreSigner = MnemonicResolver()
        // Pre-extract the inviter id bytes (nil ⇒ pure funding voucher). The FFI
        // takes the `*const u8` 32-byte identity-id shape shared with
        // `read_identifier`.
        let inviterBytes: [UInt8]? = try inviterIdentityId.map { try $0.toFFIByteArray() }
        let username = inviterUsername
        return try await Task.detached(priority: .userInitiated) { () -> String in
            var outURI: UnsafeMutablePointer<CChar>?
            // `out_outpoint` is required by the FFI. The funding outpoint is not
            // returned by this wrapper (the persistence layer tracks it via the
            // asset-lock manager), and nothing here reads it: a successful call
            // that hands back no URI throws Rust's handback class, never a held lock.
            var outOutpoint = OutPointFFI()
            let result: PlatformWalletFFIResult = withExtendedLifetime(coreSigner) {
                () -> PlatformWalletFFIResult in
                // Pin the optional inviter-id buffer + username CString, then call.
                func callWithInviter(
                    _ idPtr: UnsafePointer<UInt8>?
                ) -> PlatformWalletFFIResult {
                    ManagedPlatformWallet.withOptionalCString(username) { usernamePtr in
                        platform_wallet_create_invitation(
                            handle,
                            amountDuffs,
                            fundingAccount,
                            idPtr,
                            usernamePtr,
                            nowUnix,
                            coreSigner.handle,
                            &outURI,
                            &outOutpoint
                        )
                    }
                }
                if let inviterBytes {
                    return inviterBytes.withUnsafeBufferPointer { bp in
                        callWithInviter(bp.baseAddress)
                    }
                } else {
                    return callWithInviter(nil)
                }
            }
            try result.check()
            guard let outURI else {
                // The call succeeded, so the voucher lock was funded and
                // recorded (reclaimable from Sent invitations). Only the
                // wallet knows whether it is still resumable, and this guard
                // cannot ask it: Rust's handback class, never a held lock.
                throw PlatformWalletError.nullPointer(
                    "createInvitation returned a null URI",
                    payment: .handbackFailure
                )
            }
            let uri = String(cString: outURI)
            platform_wallet_string_free(outURI)
            return uri
        }.value
    }

    /// Claim a DashPay invitation (DIP-13): register a NEW identity for the
    /// invitee, funded by the imported voucher carried in `uri`.
    ///
    /// This is ordinary identity registration whose *funding* is imported from
    /// the link — so, exactly like `registerIdentityWithFunding`, the caller
    /// MUST pre-derive `identityPubkeys` (the invitee's own new-identity keys)
    /// AND pre-persist each key's private material to the Keychain (via
    /// `provisionNewIdentity(withClassicalDashPayKeys:)`, which also picks
    /// `identityIndex`) BEFORE calling; `signer` produces
    /// the per-identity-key witnesses. The asset-lock's outer signature uses the
    /// imported raw voucher key, so no Core-side resolver signer is needed here.
    ///
    /// `nowUnix` is retained for C ABI compatibility but currently ignored:
    /// the legacy invitation link carries no expiry field, so claim has no
    /// time gate. The contact-bootstrap ("establish contact with the
    /// sender?") is NOT done here — after a successful claim the UI asks the
    /// invitee and, on confirm, calls `sendContactRequest` for the reciprocal.
    ///
    /// Nothing is broadcast when Platform would refuse the claim and charge
    /// the voucher: it throws `.invitationClaimedByThisWallet` (the wallet
    /// already records the invitation's identity; load that identity),
    /// `.assetLockAlreadyConsumed` (claimed by an identity the wallet does not
    /// record: whose it is is unknown, usually someone else's, possibly an
    /// earlier claim of this wallet whose result was lost before it was
    /// recorded; no key the identity holds decides it),
    /// `.invitationKeysAlreadyRegistered` with no consensus error (another
    /// identity holds these keys)
    /// or `.invitationNotReady` (retry once synced). The same
    /// `.invitationKeysAlreadyRegistered` carrying a consensus error is
    /// different: a key was registered after the lookup, Platform refused
    /// the broadcast, and the voucher may have been charged.
    /// `.assetLockNotChainLocked` with a `.notSent` payment means nothing was
    /// sent: retry once the funding transaction propagates or is
    /// chain-locked. With `.maybeSent`, the claim submitted with its islock
    /// proof was refused (stale islock, input cap, or a size verdict that may
    /// be a node's) and no ChainLock fallback could be built yet: the claim
    /// may have been sent, so check whether the invitation's identity exists
    /// before claiming again. A node that has not seen an earlier landed claim
    /// lets the retry through; Platform then refuses it, and the identity is
    /// returned as the claim's result when it carries exactly these keys, or
    /// reported as `.invitationClaimedByThisWallet` / `.assetLockAlreadyConsumed`
    /// as above when it does not. Those two carry `.notSent` when the
    /// preflight found the identity and `.maybeSent` when Platform refused
    /// the claim; neither is retryable.
    ///
    /// `.invitationVoucherTooSmall` is Platform's refusal of a voucher that
    /// does not pay for the new identity: this attempt did not consume it.
    ///
    /// Returns the freshly-registered invitee `ManagedIdentity`.
    public func claimInvitation(
        uri: String,
        identityIndex: UInt32,
        identityPubkeys: [ManagedPlatformWallet.IdentityPubkey],
        signer: KeychainSigner,
        nowUnix: UInt32
    ) async throws -> ManagedIdentity {
        try await claimInvitation(
            uri: uri, identityIndex: identityIndex, identityPubkeys: identityPubkeys,
            signer: signer, nowUnix: nowUnix, waitEvidence: .discard
        ).value
    }

    /// ``claimInvitation(uri:identityIndex:identityPubkeys:signer:nowUnix:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// new identity. Refuses, fails and succeeds exactly as the plain call
    /// does. An error does not by itself mean that nothing was sent: read
    /// its payment class (`PlatformWalletError.payment`), and the
    /// invitation's claim status before claiming again.
    ///
    /// A claim is one state transition, the identity create the voucher pays
    /// for. Its step, ``WalletWriteStep/identityCreate``, holds what the
    /// wait established where a submission of this call created the
    /// identity. Where the wallet adopted a claim that had landed already
    /// (Platform refused this one because the voucher is spent, and a proved
    /// read found, at the invitation's id, an identity carrying exactly the
    /// keys submitted), nothing was waited for and the step carries the
    /// reason instead: ``WalletWriteAbsentWait/earlierResultAdopted`` where
    /// this call's one submission was refused outright, and
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead`` where the refusal
    /// came after a submission of this call whose result is not known.
    /// Either read shows that such an identity exists, and not which state
    /// transition created it. A claim never carries
    /// ``WalletWriteAbsentWait/provedByLaterRead``.
    public func claimInvitationWithWaitResult(
        uri: String,
        identityIndex: UInt32,
        identityPubkeys: [ManagedPlatformWallet.IdentityPubkey],
        signer: KeychainSigner,
        nowUnix: UInt32
    ) async throws -> WalletWriteResult<ManagedIdentity> {
        let (value, evidence) = try await claimInvitation(
            uri: uri, identityIndex: identityIndex, identityPubkeys: identityPubkeys,
            signer: signer, nowUnix: nowUnix, waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func claimInvitation<Evidence>(
        uri: String,
        identityIndex: UInt32,
        identityPubkeys: [ManagedPlatformWallet.IdentityPubkey],
        signer: KeychainSigner,
        nowUnix: UInt32,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: ManagedIdentity, evidence: Evidence) {
        guard !identityPubkeys.isEmpty else {
            throw PlatformWalletError.invalidParameter("identityPubkeys is empty")
        }
        let handle = self.handle
        let signerHandle = signer.handle
        let pubkeys = identityPubkeys
        return try await Task.detached(priority: .userInitiated) {
            () -> (value: ManagedIdentity, evidence: Evidence) in
            var idTuple: (
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
            ) = (
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            )
            var outManagedHandle: Handle = NULL_HANDLE
            let pubkeyBuffers: [Data] = pubkeys.map { $0.pubkeyBytes }
            return try waitEvidence.walletCall({ waitResultOut -> PlatformWalletFFIResult in
                try withExtendedLifetime((self, signer)) { () -> PlatformWalletFFIResult in
                    try uri.withCString { uriPtr in
                        try ManagedPlatformWallet.withPubkeyFFIArray(
                            pubkeys,
                            buffers: pubkeyBuffers
                        ) { ffiRowsPtr, ffiRowsCount in
                            platform_wallet_claim_invitation_with_wait_result(
                                handle,
                                uriPtr,
                                identityIndex,
                                ffiRowsPtr,
                                UInt(ffiRowsCount),
                                signerHandle,
                                nowUnix,
                                &idTuple,
                                &outManagedHandle,
                                waitResultOut
                            )
                        }
                    }
                }
            }, value: {
                // On Success the managed-identity handle must be non-NULL; wrapping
                // NULL_HANDLE would defer the failure to a harder-to-debug point.
                guard outManagedHandle != NULL_HANDLE else {
                    throw PlatformWalletError.walletOperation(
                        "FFI returned success but managed-identity handle was NULL",
                        payment: .handbackFailure
                    )
                }
                return ManagedIdentity(handle: outManagedHandle)
            })
        }.value
    }

    /// The identity id this invitation WOULD create, without claiming it.
    ///
    /// Platform derives a created identity's id from the asset-lock outpoint,
    /// so fetching an identity under the returned id answers "has this
    /// invitation already been used?" before the invitee picks a username and
    /// enters their PIN — the only other way to find out is the claim itself,
    /// which reports it as a raw "asset lock … already completely used".
    ///
    /// Unlike ``parseInvitation(uri:)`` this hits the network: the funding
    /// transaction is refetched to locate the credit output the voucher
    /// controls. It claims nothing and mutates no wallet state.
    ///
    /// Two throws are definitive: a malformed link (`invalidParameter`) and a
    /// link for the other network (`invalidNetwork`) can never be claimed by
    /// this wallet. Every other throw is undetermined (a funding tx that has
    /// not propagated, transport failure) and must be treated as "proceed",
    /// never as an answer either way.
    public func invitationProspectiveIdentityId(uri: String) async throws -> Data {
        // `self` stays alive for the whole call: a deinit mid-call would
        // destroy the handle the FFI is still using.
        return try await Task.detached(priority: .userInitiated) { [self] () -> Data in
            try withExtendedLifetime(self) {
                var idTuple: (
                    UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                    UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                    UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                    UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
                ) = (
                    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
                )
                let result = uri.withCString { uriPtr in
                    platform_wallet_invitation_prospective_identity_id(handle, uriPtr, &idTuple)
                }
                try result.check()
                return withUnsafeBytes(of: idTuple) { Data($0) }
            }
        }.value
    }

    /// What an invitation is worth and whether it was already claimed, without
    /// claiming it — one funding-tx fetch and one identity fetch.
    ///
    /// Same error contract as ``invitationProspectiveIdentityId(uri:)``: a
    /// malformed link (`ErrorInvalidParameter`) and a link for the other
    /// network (`ErrorInvalidNetwork`) are definitive; every other throw is
    /// undetermined (not propagated yet, transport failure) and must not be
    /// read as an answer either way.
    public func invitationClaimStatus(uri: String) async throws -> InvitationClaimStatus {
        // `self` stays alive for the whole call (up to ~12 s of funding-tx
        // retries): a deinit mid-call would destroy the handle in use.
        return try await Task.detached(priority: .userInitiated) { [self] () -> InvitationClaimStatus in
            try withExtendedLifetime(self) {
                var out = InvitationClaimStatusFFI()
                let result = uri.withCString { uriPtr in
                    platform_wallet_invitation_claim_status(handle, uriPtr, &out)
                }
                try result.check()
                return InvitationClaimStatus(out)
            }
        }.value
    }

    /// ``invitationClaimStatus(uri:)``, plus whether this wallet made the
    /// claim (``InvitationClaimStatus/claimedByThisWallet``): `true` only for
    /// an identity the wallet records, `nil` for any other claimed
    /// invitation. Same error contract as ``invitationClaimStatus(uri:)``.
    public func invitationClaimStatusForThisWallet(uri: String) async throws -> InvitationClaimStatus {
        // `self` stays alive for the whole call (up to ~12 s of funding-tx
        // retries): a deinit mid-call would destroy the handle in use.
        return try await Task.detached(priority: .userInitiated) { [self] () -> InvitationClaimStatus in
            try withExtendedLifetime(self) {
                var out = InvitationClaimStatusFFI()
                let result = uri.withCString { uriPtr in
                    platform_wallet_invitation_claim_status_for_identity(handle, uriPtr, &out)
                }
                try result.check()
                return InvitationClaimStatus(out)
            }
        }.value
    }

    /// Whether an invitation's voucher looks large enough to claim now, from
    /// ``invitationAmountCheck(amountDuffs:)``.
    public struct InvitationAmountCheck: Equatable, Sendable {
        /// Rust's estimate, in duffs, of what a claim takes from the voucher
        /// at the network's protocol version.
        public let estimatedDuffs: UInt64
        /// The voucher is below the estimate. The estimate errs high, so the
        /// claim may still succeed: warn, never refuse it or drop the link.
        public let mayBeTooSmall: Bool

        public init(estimatedDuffs: UInt64, mayBeTooSmall: Bool) {
            self.estimatedDuffs = estimatedDuffs
            self.mayBeTooSmall = mayBeTooSmall
        }
    }

    /// Whether an invitation holding `amountDuffs`
    /// (``InvitationClaimStatus/amountDuffs``) looks large enough to claim
    /// now, for a screen to warn first. Advice only: Platform decides, and its
    /// refusal (`.invitationVoucherTooSmall`) does not consume the voucher.
    /// Bridges `platform_wallet_invitation_amount_check`.
    ///
    /// The call blocks on the network, so it runs on a detached task, off the
    /// caller's actor. Throws as ``invitationMinimumDuffs()`` does.
    public func invitationAmountCheck(amountDuffs: UInt64) async throws -> InvitationAmountCheck {
        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) { [self] () -> InvitationAmountCheck in
            // Pins the wallet, whose `deinit` destroys `handle`, for the call.
            try withExtendedLifetime(self) {
                var estimatedDuffs: UInt64 = 0
                var mayBeTooSmall = false
                try platform_wallet_invitation_amount_check(
                    handle, amountDuffs, &estimatedDuffs, &mayBeTooSmall
                ).check()
                return InvitationAmountCheck(
                    estimatedDuffs: estimatedDuffs, mayBeTooSmall: mayBeTooSmall)
            }
        }.value
    }

    /// Read-only preview of a DashPay invitation link (DIP-13): decode a
    /// `dashpay://invite` URI and surface its metadata WITHOUT claiming it — no
    /// network, no identity registered. The claim UI uses this to show the
    /// amount, sender, and expiry before the user commits, and to decide whether
    /// to offer the "establish contact with <sender>?" bootstrap.
    ///
    /// A malformed link is reported as `structurallyValid == false` rather than
    /// throwing, so the UI can render a clean "invalid link" state.
    public func parseInvitation(uri: String) throws -> InvitationPreview {
        var out = InvitationPreviewFFI()
        let result = uri.withCString { uriPtr in
            platform_wallet_parse_invitation(uriPtr, &out)
        }
        try result.check()
        // The Rust side heap-allocates the inviter C strings when the link
        // carries them; free them once we've copied them into Swift.
        defer {
            if out.inviter_username != nil {
                platform_wallet_string_free(out.inviter_username)
            }
            if out.inviter_display_name != nil {
                platform_wallet_string_free(out.inviter_display_name)
            }
            if out.inviter_avatar_url != nil {
                platform_wallet_string_free(out.inviter_avatar_url)
            }
        }
        // Always nil, matching the documented contract: the legacy link
        // carries no inviter identity id (the ABI's `inviter_id` is
        // deliberately all-zero), and surfacing a zero sentinel here would let
        // a consumer skip the required DPNS username resolution.
        let inviterId: Data? = nil
        let inviterUsername: String? = out.inviter_username.map { String(cString: $0) }
        return InvitationPreview(
            structurallyValid: out.structurally_valid,
            isInstant: out.is_instant,
            hasInviter: out.has_inviter,
            inviterId: inviterId,
            inviterUsername: inviterUsername,
            amountDuffs: out.amount_duffs,
            expiryUnix: out.expiry_unix,
            inviterDisplayName: out.inviter_display_name.map { String(cString: $0) },
            inviterAvatarURL: out.inviter_avatar_url.map { String(cString: $0) }
        )
    }

    /// Accept an incoming contact request using an externally-supplied
    /// `KeychainSigner` for the reciprocal request's document
    /// state-transition. Gives the contact, and why a reply this call sent carries
    /// no shielded address. `shieldedAddress`: whether the reply gives the contact one.
    public func acceptContactRequest(
        _ request: ContactRequest,
        shieldedAddress: ShieldedAddressChoice = .give,
        signer: KeychainSigner
    ) async throws -> AcceptedContactRequest {
        try await acceptContactRequest(
            request, shieldedAddress: shieldedAddress, signer: signer, waitEvidence: .discard
        ).value
    }

    /// ``acceptContactRequest(_:shieldedAddress:signer:)`` with the evidence
    /// of its wait (``WalletWriteEvidence``) beside the contact and the
    /// missing shielded address's reason, as the plain call returns them.
    /// Refuses, fails and succeeds exactly as the plain call does. An error
    /// does not by itself mean that nothing was sent: read its payment class
    /// (`PlatformWalletError.payment`).
    ///
    /// An accept sends one state transition at most, its reply. Its step,
    /// ``WalletWriteStep/dashpayContactRequest``, holds what the wait for
    /// the reply established, or
    /// ``WalletWriteAbsentWait/earlierResultAdopted`` where this call found
    /// the reply on Platform with a proved read. An accept that sent no
    /// reply, because the wallet tracked one already, has evidence with no
    /// steps: this call holds no result of a wait. That does not say that no
    /// reply was sent, nor that any call waited for it.
    public func acceptContactRequestWithWaitResult(
        _ request: ContactRequest,
        shieldedAddress: ShieldedAddressChoice = .give,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<AcceptedContactRequest> {
        let (value, evidence) = try await acceptContactRequest(
            request, shieldedAddress: shieldedAddress, signer: signer, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func acceptContactRequest<Evidence>(
        _ request: ContactRequest,
        shieldedAddress: ShieldedAddressChoice,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: AcceptedContactRequest, evidence: Evidence) {
        let walletHandle = self.handle
        let requestHandle = request.handle
        let signerHandle = signer.handle
        // Resolver-backed core signer: the reciprocal request's contact crypto
        // (ECDH + external-account registration) is derived through the Keychain
        // mnemonic resolver Rust-side, so no resident seed is needed.
        let coreSigner = MnemonicResolver()
        return try await Task.detached(priority: .userInitiated) {
            () -> (value: AcceptedContactRequest, evidence: Evidence) in
            var outHandle: Handle = NULL_HANDLE
            var missingAddress = MissingShieldedAddressFFI()
            // Keep the wallet, the request and both signers alive across the FFI call
            // (vtable callbacks fire during it); a bare `_ = ...` lets the optimizer
            // drop them.
            return try waitEvidence.walletCall({ waitResultOut -> PlatformWalletFFIResult in
                withExtendedLifetime((self, request, signer, coreSigner)) {
                    platform_wallet_accept_contact_request_with_signer_with_wait_result(
                        walletHandle,
                        requestHandle,
                        shieldedAddress.leavesOut,
                        signerHandle,
                        coreSigner.handle,
                        &outHandle,
                        &missingAddress,
                        waitResultOut
                    )
                }
            }, value: {
                // The reply may have been sent by now
                try PlatformWalletError.readingPaidOutput {
                    try AcceptedContactRequest(handle: outHandle, missingAddress: missingAddress)
                }
            })
        }.value
    }

    /// Ignore a contact sender (per-sender mute, = block, reversible).
    ///
    /// Drops the sender's pending incoming request and suppresses ALL of
    /// their requests (including rotated ones) from the main pending list
    /// on every future sync sweep. Ignore is **local-only** — no on-chain
    /// artifact; it's persisted through the changeset → SwiftData pipeline
    /// so it survives a relaunch. Reverse with `unignoreContactSender`.
    public func ignoreContactSender(
        ourIdentityId: Identifier,
        contactIdentityId: Identifier
    ) async throws {
        let handle = self.handle
        let ourBytes: [UInt8] = try ourIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let contactBytes: [UInt8] = try contactIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        try await Task.detached(priority: .userInitiated) {
            let result = ourBytes.withUnsafeBufferPointer {
                ourBp -> PlatformWalletFFIResult in
                contactBytes.withUnsafeBufferPointer { contactBp in
                    platform_wallet_ignore_contact_sender(
                        handle,
                        ourBp.baseAddress!,
                        contactBp.baseAddress!
                    )
                }
            }
            try result.check()
        }.value
    }

    /// Un-ignore a contact sender (reverse `ignoreContactSender`).
    ///
    /// Removes the sender from the ignore set and rewinds the received
    /// sync cursor so the next sweep re-fetches their on-chain requests
    /// (otherwise the cursor has already passed them and they'd never
    /// reappear). A no-op when the sender wasn't ignored.
    public func unignoreContactSender(
        ourIdentityId: Identifier,
        contactIdentityId: Identifier
    ) async throws {
        let handle = self.handle
        let ourBytes: [UInt8] = try ourIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let contactBytes: [UInt8] = try contactIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        try await Task.detached(priority: .userInitiated) {
            let result = ourBytes.withUnsafeBufferPointer {
                ourBp -> PlatformWalletFFIResult in
                contactBytes.withUnsafeBufferPointer { contactBp in
                    platform_wallet_unignore_contact_sender(
                        handle,
                        ourBp.baseAddress!,
                        contactBp.baseAddress!
                    )
                }
            }
            try result.check()
        }.value
    }

    /// Query Platform for contact requests sent by `identityId`.
    public func fetchSentContactRequests(
        identityId: Identifier
    ) async throws -> [ContactRequest] {
        let handle = self.handle
        let idBytes: [UInt8] = try identityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        return try await Task.detached(priority: .userInitiated) { () -> [ContactRequest] in
            var array = ContactRequestHandleArray(handles: nil, count: 0)
            let result = idBytes.withUnsafeBufferPointer { idBp in
                platform_wallet_fetch_sent_contact_requests(
                    handle,
                    idBp.baseAddress!,
                    &array
                )
            }
            try result.check()
            defer { platform_wallet_contact_request_handle_array_free(&array) }
            return ContactRequest.owned(from: array)
        }.value
    }

    /// Runs `call` with the two 32-byte identity pointers and the memo as a C
    /// string (nil without one), keeping `coreSigner` alive across it.
    ///
    /// `withExtendedLifetime` (not a bare `_ = coreSigner`) keeps the resolver
    /// alive across the synchronous FFI call — the optimizer can otherwise drop
    /// it mid-call and the vtable callback would use-after-free.
    private static func withContactPaymentArguments(
        from fromBytes: [UInt8],
        to toBytes: [UInt8],
        memo: String?,
        coreSigner: MnemonicResolver,
        _ call: (UnsafePointer<UInt8>, UnsafePointer<UInt8>, UnsafePointer<CChar>?) -> PlatformWalletFFIResult
    ) -> PlatformWalletFFIResult {
        withExtendedLifetime(coreSigner) {
            fromBytes.withUnsafeBufferPointer { fromBp in
                toBytes.withUnsafeBufferPointer { toBp in
                    if let memo {
                        return memo.withCString { call(fromBp.baseAddress!, toBp.baseAddress!, $0) }
                    }
                    return call(fromBp.baseAddress!, toBp.baseAddress!, nil)
                }
            }
        }
    }

    /// Reserve a Core payout address for a DashPay contact without
    /// requiring transparent funds. Call only after confirming a withdrawal:
    /// each successful call consumes an address shared with Core sends. The
    /// SDK persists the reservation before returning it. Once the contact
    /// watches no unused address, an earlier one is returned again, so an
    /// address does not identify a payout.
    /// This does not submit a payment or record its history.
    public func reserveDashPayPaymentAddress(
        fromIdentityId: Identifier,
        toContactIdentityId: Identifier
    ) async throws -> String {
        let handle = self.handle
        let fromBytes = try fromIdentityId.withFFIBytes { Array(UnsafeBufferPointer(start: $0, count: 32)) }
        let toBytes = try toContactIdentityId.withFFIBytes { Array(UnsafeBufferPointer(start: $0, count: 32)) }
        let resolver = MnemonicResolver()
        return try await Task.detached(priority: .userInitiated) { () -> String in
            var address: UnsafeMutablePointer<CChar>?
            let result = withExtendedLifetime(resolver) {
                fromBytes.withUnsafeBufferPointer { from in
                    toBytes.withUnsafeBufferPointer { to in
                        platform_wallet_reserve_dashpay_payment_address(
                            handle, from.baseAddress!, to.baseAddress!, resolver.handle, &address
                        )
                    }
                }
            }
            try result.check()
            guard let address else {
                throw PlatformWalletError.invalidParameter("Missing reserved DashPay address")
            }
            defer { platform_wallet_string_free(address) }
            return String(cString: address)
        }.value
    }

    /// Send a Dash payment to an established DashPay contact.
    /// `amountDuffs` is in duffs (1 DASH = 100_000_000 duffs).
    /// Returns the 32-byte transaction id plus the exact network fee
    /// (duffs) of the broadcast transaction, computed Rust-side as
    /// Σ(selected input values) − Σ(output values) — so any sub-dust
    /// change the builder folds into the fee is reflected, not the
    /// builder's size-based estimate.
    ///
    /// Prerequisite: `register_external_contact_account` must have
    /// run for the `(fromIdentityId, toContactIdentityId)` pair on
    /// the Rust side. The Rust side handles that automatically when
    /// contacts are established via `acceptContactRequest`.
    @discardableResult
    public func sendDashPayPayment(
        fromIdentityId: Identifier,
        toContactIdentityId: Identifier,
        amountDuffs: UInt64,
        memo: String? = nil
    ) async throws -> (txid: Data, feeDuffs: UInt64) {
        let handle = self.handle
        let fromBytes: [UInt8] = try fromIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let toBytes: [UInt8] = try toContactIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let memoCopy = memo
        // Resolver-backed core signer owns mnemonic access for the lifetime
        // of this call. Each funding-input ECDSA signature happens atomically
        // inside the resolver vtable (mnemonic fetched from Keychain, key
        // derived, digest signed, buffers zeroed) — the seed never becomes
        // resident and no private key leaves Swift.
        let coreSigner = MnemonicResolver()
        return try await Task.detached(priority: .userInitiated) { () -> (txid: Data, feeDuffs: UInt64) in
            var feeDuffs: UInt64 = 0
            var txidTuple: (
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
            ) = (
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            )
            let result = Self.withContactPaymentArguments(
                from: fromBytes, to: toBytes, memo: memoCopy, coreSigner: coreSigner
            ) { fromPtr, toPtr, memoPtr in
                platform_wallet_send_dashpay_payment(
                    handle,
                    fromPtr,
                    toPtr,
                    amountDuffs,
                    memoPtr,
                    coreSigner.handle,
                    &txidTuple,
                    &feeDuffs
                )
            }
            try result.check()
            let txid = Swift.withUnsafeBytes(of: &txidTuple) { Data($0) }
            return (txid: txid, feeDuffs: feeDuffs)
        }.value
    }

    /// Sign a Dash payment to an established DashPay contact without
    /// broadcasting it, so the exact network fee and total can be shown
    /// before the user confirms.
    ///
    /// Pass the result to exactly one of `sendPreparedDashPayPayment(_:)` or
    /// `abandonPreparedDashPayPayment(_:)`. Until then its inputs stay
    /// reserved. A payment held while the wallet processes many blocks is
    /// refused at send with `.staleReservationToken` (nothing sent,
    /// everything released): prepare it again.
    public func prepareDashPayPayment(
        fromIdentityId: Identifier,
        toContactIdentityId: Identifier,
        amountDuffs: UInt64,
        memo: String? = nil
    ) async throws -> PreparedDashPayPayment {
        let handle = self.handle
        let fromBytes: [UInt8] = try fromIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let toBytes: [UInt8] = try toContactIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let memoCopy = memo
        // Same signer lifetime contract as `sendDashPayPayment`.
        let coreSigner = MnemonicResolver()
        return try await Task.detached(priority: .userInitiated) { [self] () -> PreparedDashPayPayment in
            try withExtendedLifetime(self) {
                var paymentHandle: Handle = 0
                var feeDuffs: UInt64 = 0
                var totalDuffs: UInt64 = 0
                var txidTuple: FFIByteTuple32 = (
                    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
                )
                let result = Self.withContactPaymentArguments(
                    from: fromBytes, to: toBytes, memo: memoCopy, coreSigner: coreSigner
                ) { fromPtr, toPtr, memoPtr in
                    platform_wallet_prepare_dashpay_payment(
                        handle,
                        fromPtr,
                        toPtr,
                        amountDuffs,
                        memoPtr,
                        coreSigner.handle,
                        &paymentHandle,
                        &feeDuffs,
                        &totalDuffs,
                        &txidTuple
                    )
                }
                try result.check()
                return PreparedDashPayPayment(
                    handle: paymentHandle,
                    amountDuffs: amountDuffs,
                    feeDuffs: feeDuffs,
                    totalDuffs: totalDuffs,
                    txid: hashData(txidTuple)
                )
            }
        }.value
    }

    /// Broadcast a prepared contact payment and record it. Consumes
    /// `payment` whatever the outcome. Returns the 32-byte txid and the
    /// fee, which is the one the prepared payment showed.
    ///
    /// Throws `.staleReservationToken`, nothing sent, when another
    /// payment to the same contact took this payment's address while it
    /// waited: prepare it again. Throws
    /// `.transactionBroadcastUnconfirmed` when the transaction may have
    /// reached the network: `payment.txid` names it, to watch for instead of
    /// paying again.
    @discardableResult
    public func sendPreparedDashPayPayment(
        _ payment: PreparedDashPayPayment
    ) async throws -> (txid: Data, feeDuffs: UInt64) {
        let handle = self.handle
        let paymentHandle = try payment.take()
        return try await Task.detached(priority: .userInitiated) { [self] () -> (txid: Data, feeDuffs: UInt64) in
            try withExtendedLifetime(self) {
                var feeDuffs: UInt64 = 0
                var txidTuple: FFIByteTuple32 = (
                    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
                )
                try platform_wallet_send_prepared_dashpay_payment(
                    handle,
                    paymentHandle,
                    &txidTuple,
                    &feeDuffs
                ).check()
                let txid = Swift.withUnsafeBytes(of: &txidTuple) { Data($0) }
                return (txid: txid, feeDuffs: feeDuffs)
            }
        }.value
    }

    /// Drop a prepared contact payment without sending it: its inputs are
    /// released. A payment the wallet's removal or re-creation already
    /// dropped has nothing left to release, and abandoning it succeeds.
    public func abandonPreparedDashPayPayment(_ payment: PreparedDashPayPayment) async throws {
        let paymentHandle = try payment.take()
        await Task.detached(priority: .userInitiated) {
            platform_wallet_prepared_dashpay_payment_free(paymentHandle)
        }.value
    }
}

// MARK: - DashPay Profile operations

extension ManagedPlatformWallet {
    /// Read the cached DashPay profile for `identityId` directly from
    /// this wallet's live state.
    ///
    /// Convenient for UI layers that track identities by ID and don't
    /// hold a live `ManagedIdentity` handle. A loaded wallet holds the
    /// profile it stored last, before any sync. Returns `nil` when the
    /// identity has no cached profile, which until a sync has read it does
    /// not say that it has none; throws `.notFound`, with a
    /// message naming the identity, when the wallet doesn't hold it.
    ///
    /// Sync, lock-free — call `syncDashPayProfiles()` first when you
    /// want the freshest on-chain data.
    public func getDashPayProfile(identityId: Identifier) throws -> DashPayProfile? {
        var ffiProfile = DashPayProfileFFI()
        var hasProfile: Bool = false

        let result = try identityId.withFFIBytes { idPtr in
            platform_wallet_get_dashpay_profile(
                handle,
                idPtr,
                &ffiProfile,
                &hasProfile
            )
        }
        defer { dashpay_profile_ffi_free(&ffiProfile) }

        try result.check()
        guard hasProfile else { return nil }
        return DashPayProfile(ffi: ffiProfile)
    }

    /// Read the cached profile of a **contact** (by contact identity id)
    /// under `ownerIdentityId`, from this wallet's live state.
    ///
    /// Returns `nil` when the owner has no cached entry for that contact, or
    /// the contact published no profile on Platform. The cache is populated by
    /// the background contact-profile sync and covers established contacts and
    /// pending senders. For a contact that is itself one of the wallet's own
    /// identities, use `getDashPayProfile(identityId:)` (its own profile is
    /// authoritative) — the contact cache intentionally skips such ids.
    /// For an identity that is not (yet) a cached contact,
    /// `PlatformWalletManager.fetchDashPayProfile(identityId:)` reads its
    /// profile from Platform.
    ///
    /// Sync, lock-free read of the in-memory cache.
    public func getContactProfile(
        ownerIdentityId: Identifier,
        contactIdentityId: Identifier
    ) throws -> DashPayProfile? {
        var ffiProfile = DashPayProfileFFI()
        var hasProfile: Bool = false

        let result = try ownerIdentityId.withFFIBytes { ownerPtr in
            try contactIdentityId.withFFIBytes { contactPtr in
                platform_wallet_get_contact_profile(
                    handle,
                    ownerPtr,
                    contactPtr,
                    &ffiProfile,
                    &hasProfile
                )
            }
        }
        defer { dashpay_profile_ffi_free(&ffiProfile) }

        try result.check()
        guard hasProfile else { return nil }
        return DashPayProfile(ffi: ffiProfile)
    }

    /// Read the DashPay payment history for `identityId` directly
    /// from this wallet's live state.
    ///
    /// Convenient for UI layers that track identities by ID and don't
    /// hold a live `ManagedIdentity` handle. Throws
    /// `.identityNotFound` when the wallet doesn't know this
    /// identity; returns an empty array when no payments have been
    /// recorded.
    ///
    /// Sync, lock-free read of the in-memory cache. To land the rows
    /// in SwiftData for `@Query` consumption, go through
    /// `PlatformWalletManager.refreshDashPayPayments(walletId:identityId:)`
    /// instead.
    public func getDashPayPayments(identityId: Identifier) throws -> [DashPayPayment] {
        try managedIdentity(identityId: identityId).getDashPayPayments()
    }

    /// Refresh every managed identity's DashPay profile cache from
    /// Platform.
    ///
    /// Returns the number of identities for which a `profile` document
    /// was found on-chain. Identities with no on-chain profile have
    /// their local cache cleared (if any). Throws when the profiles
    /// cannot be fetched, leaving every cached profile as it was.
    ///
    /// Blocks the Rust side on an 8 MB tokio worker until the sync
    /// completes — expected to be driven from an async context so the
    /// main thread isn't blocked on proof verification.
    @discardableResult
    public func syncDashPayProfiles() async throws -> UInt32 {
        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) { () -> UInt32 in
            var syncedCount: UInt32 = 0
            let result = platform_wallet_sync_dashpay_profiles(
                handle,
                &syncedCount
            )
            try result.check()
            return syncedCount
        }.value
    }

    /// Create a new DashPay profile using an externally-supplied
    /// `KeychainSigner` for the document state-transition.
    ///
    /// Architecturally aligned with `registerDpnsName(...signer:)` —
    /// the wallet's own seed never participates Rust-side.
    @discardableResult
    public func createDashPayProfile(
        identityId: Identifier,
        update: DashPayProfileUpdate,
        signer: KeychainSigner
    ) async throws -> DashPayProfile {
        try await submitDashPayProfileWithSigner(
            identityId: identityId,
            update: update,
            doCreate: true,
            signer: signer,
            waitEvidence: .discard
        ).value
    }

    /// ``createDashPayProfile(identityId:update:signer:)`` with the evidence
    /// of its wait (``WalletWriteEvidence``) beside the profile. Refuses,
    /// fails and succeeds exactly as the plain call does. An error does not
    /// by itself mean that nothing was sent: read its payment class
    /// (`PlatformWalletError.payment`), and sync the profiles before writing
    /// again.
    ///
    /// A profile write is one state transition, and its step holds what the
    /// wait for it established: ``WalletWriteStep/dashpayProfileCreate``. A
    /// profile write that succeeds always sent and waited, so its steps are
    /// never empty.
    public func createDashPayProfileWithWaitResult(
        identityId: Identifier,
        update: DashPayProfileUpdate,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<DashPayProfile> {
        let (value, evidence) = try await submitDashPayProfileWithSigner(
            identityId: identityId,
            update: update,
            doCreate: true,
            signer: signer,
            waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    /// Update an existing DashPay profile using an
    /// externally-supplied `KeychainSigner`.
    @discardableResult
    public func updateDashPayProfile(
        identityId: Identifier,
        update: DashPayProfileUpdate,
        signer: KeychainSigner
    ) async throws -> DashPayProfile {
        try await submitDashPayProfileWithSigner(
            identityId: identityId,
            update: update,
            doCreate: false,
            signer: signer,
            waitEvidence: .discard
        ).value
    }

    /// ``updateDashPayProfile(identityId:update:signer:)`` with the evidence
    /// of its wait (``WalletWriteEvidence``) beside the profile. Refuses,
    /// fails and succeeds exactly as the plain call does. An error does not
    /// by itself mean that nothing was sent: read its payment class
    /// (`PlatformWalletError.payment`), and sync the profiles before writing
    /// again.
    ///
    /// A profile write is one state transition, and its step holds what the
    /// wait for it established: ``WalletWriteStep/dashpayProfileReplace``. A
    /// profile write that succeeds always sent and waited, so its steps are
    /// never empty.
    public func updateDashPayProfileWithWaitResult(
        identityId: Identifier,
        update: DashPayProfileUpdate,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<DashPayProfile> {
        let (value, evidence) = try await submitDashPayProfileWithSigner(
            identityId: identityId,
            update: update,
            doCreate: false,
            signer: signer,
            waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    /// Shared submit path for the signer-driven profile flows and their
    /// `...WithWaitResult` forms. Mirrors `submitDashPayProfile` but routes
    /// through
    /// `platform_wallet_create_or_update_dashpay_profile_with_addresses_with_signer_with_wait_result`,
    /// passing each payment address as its keep / set / remove operation.
    private func submitDashPayProfileWithSigner<Evidence>(
        identityId: Identifier,
        update: DashPayProfileUpdate,
        doCreate: Bool,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: DashPayProfile, evidence: Evidence) {
        let handle = self.handle
        let signerHandle = signer.handle
        let idBytes: [UInt8] = try identityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let displayName = update.displayName
        let publicMessage = update.publicMessage
        let avatarUrl = update.avatarUrl
        let avatarBytes = update.avatarBytes

        return try await Task.detached(priority: .userInitiated) {
            () -> (value: DashPayProfile, evidence: Evidence) in
            var outProfile = DashPayProfileFFI()
            // Freed on every path, once the profile is read.
            defer { dashpay_profile_ffi_free(&outProfile) }

            // Pin the KeychainSigner across the whole synchronous FFI call:
            // Rust holds a `passUnretained` ctx pointer to it via `signerHandle`,
            // so a bare `_ = signer` keepalive can be released under -O before the
            // call returns. `withExtendedLifetime` keeps ARC holding it for the
            // call's duration (matches the other *_with_signer wrappers). The
            // wallet is pinned the same way: its `deinit` destroys `handle`.
            return try waitEvidence.walletCall({ waitResultOut -> PlatformWalletFFIResult in
                withExtendedLifetime((self, signer)) {
                    idBytes.withUnsafeBufferPointer {
                        idBp -> PlatformWalletFFIResult in
                        let idPtr = idBp.baseAddress!
                        return invokeWithOptionalCStrings(
                            displayName,
                            publicMessage,
                            avatarUrl
                        ) { namePtr, msgPtr, urlPtr -> PlatformWalletFFIResult in
                            return update.corePaymentAddress.withFFI { core in
                                update.platformPaymentAddress.withFFI { platform in
                                    update.shieldedAddress.withFFI { shielded in
                                        (avatarBytes ?? Data()).withUnsafeBytes { bytes in
                                            platform_wallet_create_or_update_dashpay_profile_with_addresses_with_signer_with_wait_result(
                                                handle, idPtr, namePtr, msgPtr, urlPtr,
                                                bytes.baseAddress?.assumingMemoryBound(to: UInt8.self),
                                                UInt(bytes.count), core, platform, shielded,
                                                doCreate, signerHandle, &outProfile,
                                                waitResultOut
                                            )
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }, value: {
                DashPayProfile(ffi: outProfile)
            })
        }.value
    }

    /// Outcome of `setDashPayContactInfo`: with any outcome local state was
    /// updated, but the cross-device document publish may be deferred or
    /// skipped. A thrown `PlatformWalletError.contactInfoNotFullyReadable`
    /// (saved details this wallet cannot read in full) changed nothing
    /// locally or on Platform.
    /// Mirrors the Rust `ContactInfoPublishOutcome` / the FFI
    /// `CONTACT_INFO_*` discriminants.
    public enum ContactInfoPublishOutcome: Sendable {
        /// Published on Platform — synced cross-device.
        case published
        /// Saved locally; publish deferred by DIP-15 until the identity
        /// has at least two established contacts.
        case deferredUntilTwoContacts
        /// Saved locally; publish not possible for a watch-only identity.
        case skippedWatchOnly
    }

    /// Set the owner-private alias / note / hidden flag for an
    /// established contact and publish the self-encrypted
    /// `contactInfo` document. Local state (and hence
    /// the SwiftData contact rows) updates immediately; the network
    /// write is deferred by the Rust side under DIP-15's
    /// ≥2-established-contacts privacy rule.
    @discardableResult
    public func setDashPayContactInfo(
        identityId: Identifier,
        contactId: Identifier,
        alias: String?,
        note: String?,
        hidden: Bool,
        signer: KeychainSigner
    ) async throws -> ContactInfoPublishOutcome {
        try await setDashPayContactInfo(
            identityId: identityId, contactId: contactId, alias: alias, note: note, hidden: hidden,
            signer: signer, waitEvidence: .discard
        ).value
    }

    /// ``setDashPayContactInfo(identityId:contactId:alias:note:hidden:signer:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// outcome. Refuses, fails and succeeds exactly as the plain call does.
    /// An error does not by itself mean that nothing was sent: read its
    /// payment class (`PlatformWalletError.payment`).
    ///
    /// With `.published` its one step holds what the wait for the contact
    /// info document established:
    /// ``WalletWriteStep/dashpayContactInfoCreate`` where the contact had no
    /// document yet, ``WalletWriteStep/dashpayContactInfoReplace`` where its
    /// document was rewritten. The two outcomes that store the edit and
    /// publish nothing (`.deferredUntilTwoContacts`, `.skippedWatchOnly`)
    /// have evidence with no steps: nothing was sent, and the outcome says
    /// why.
    public func setDashPayContactInfoWithWaitResult(
        identityId: Identifier,
        contactId: Identifier,
        alias: String?,
        note: String?,
        hidden: Bool,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<ContactInfoPublishOutcome> {
        let (value, evidence) = try await setDashPayContactInfo(
            identityId: identityId, contactId: contactId, alias: alias, note: note, hidden: hidden,
            signer: signer, waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func setDashPayContactInfo<Evidence>(
        identityId: Identifier,
        contactId: Identifier,
        alias: String?,
        note: String?,
        hidden: Bool,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: ContactInfoPublishOutcome, evidence: Evidence) {
        let handle = self.handle
        let signerHandle = signer.handle
        // Resolver-backed core signer: the contactInfo seal/find-existing crypto
        // is derived through the Keychain mnemonic resolver Rust-side, so no
        // resident seed is needed.
        let coreSigner = MnemonicResolver()
        let idBytes: [UInt8] = try identityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let contactBytes: [UInt8] = try contactId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }

        let (outcomeRaw, evidence) = try await Task.detached(priority: .userInitiated) {
            () -> (value: UInt8, evidence: Evidence) in
            var outcomeRaw: UInt8 = 0
            // Keep the wallet, whose `deinit` destroys `handle`, and both signers
            // alive across the FFI call (vtable callbacks fire during it); a bare
            // `_ = ...` lets the optimizer drop them.
            return try waitEvidence.walletCall({ waitResultOut -> PlatformWalletFFIResult in
                withExtendedLifetime((self, signer, coreSigner)) {
                    idBytes.withUnsafeBufferPointer { idBp in
                        contactBytes.withUnsafeBufferPointer { contactBp in
                            invokeWithOptionalCStrings(alias, note, nil) { aliasPtr, notePtr, _ in
                                platform_wallet_set_dashpay_contact_info_with_signer_with_wait_result(
                                    handle,
                                    idBp.baseAddress!,
                                    contactBp.baseAddress!,
                                    aliasPtr,
                                    notePtr,
                                    hidden,
                                    signerHandle,
                                    coreSigner.handle,
                                    &outcomeRaw,
                                    waitResultOut
                                )
                            }
                        }
                    }
                }
            }, value: {
                outcomeRaw
            })
        }.value

        let outcome: ContactInfoPublishOutcome
        switch outcomeRaw {
        case UInt8(CONTACT_INFO_DEFERRED_UNTIL_TWO_CONTACTS):
            outcome = .deferredUntilTwoContacts
        case UInt8(CONTACT_INFO_SKIPPED_WATCH_ONLY):
            outcome = .skippedWatchOnly
        default:
            outcome = .published
        }
        return (outcome, evidence)
    }

}

// MARK: - In-memory state (Wallet Memory Explorer)

/// Snapshot of the in-memory state a `ManagedPlatformWallet` holds
/// for diagnostic display. Returned by
/// `ManagedPlatformWallet.inMemorySummary()`. Mirrors
/// `PlatformWalletMemorySummaryFFI` on the Rust side.
public struct InMemoryWalletSummary: Sendable {
    /// Number of signing-capable identities the wallet manages
    /// (i.e. lives in `wallet_identities[wallet_id]`).
    public let identitiesCount: Int
    /// Number of read-only / observed identities
    /// (`out_of_wallet_identities`).
    public let watchedCount: Int
    /// One past the wallet's highest already-registered identity
    /// index — the resume position the gap-limit scanner uses next.
    /// `0` when the wallet has no managed identities yet.
    public let lastScannedIndex: UInt32
    /// 32-byte primary identity id, or `nil` when no primary is set.
    ///
    /// Always `nil` from the Rust side now — primary-identity
    /// selection moved to the UI layer. The field is retained on
    /// this snapshot struct so existing call sites keep compiling;
    /// the Wallet Memory Explorer view should source the user's
    /// pick from app state rather than from this struct.
    public let primaryIdentityId: Identifier?
    /// Number of asset locks tracked in
    /// `PlatformWalletInfo.tracked_asset_locks`.
    public let trackedAssetLocksCount: Int

    public init(
        identitiesCount: Int,
        watchedCount: Int,
        lastScannedIndex: UInt32,
        primaryIdentityId: Identifier?,
        trackedAssetLocksCount: Int
    ) {
        self.identitiesCount = identitiesCount
        self.watchedCount = watchedCount
        self.lastScannedIndex = lastScannedIndex
        self.primaryIdentityId = primaryIdentityId
        self.trackedAssetLocksCount = trackedAssetLocksCount
    }
}

extension ManagedPlatformWallet {
    /// List the ids of every identity the wallet currently manages
    /// (signing-capable identities — not watched ones).
    ///
    /// Reads `info.identity_manager.identities` directly. This is
    /// what the in-memory state holds *right now*; differs from
    /// SwiftData's `PersistentIdentity` query when the wallet hasn't
    /// rehydrated all of its persisted identities into memory.
    public func inMemoryIdentityIds() throws -> [Identifier] {
        try readIdentifierArray { array in
            platform_wallet_list_in_memory_identity_ids(handle, &array)
        }
    }

    /// List the ids of every watched (read-only / observed) identity
    /// the wallet currently knows about. Reads
    /// `info.identity_manager.watched_identities` directly.
    public func inMemoryWatchedIdentityIds() throws -> [Identifier] {
        try readIdentifierArray { array in
            platform_wallet_list_in_memory_watched_identity_ids(handle, &array)
        }
    }

    /// Read a one-shot summary of the wallet's in-memory state — the
    /// counts and watermarks the Wallet Memory Explorer view surfaces
    /// at the top of the per-wallet detail screen.
    public func inMemorySummary() throws -> InMemoryWalletSummary {
        var ffi = PlatformWalletMemorySummaryFFI()

        let result = platform_wallet_get_in_memory_summary(handle, &ffi)
        try result.check()

        return InMemoryWalletSummary(
            identitiesCount: Int(ffi.identities_count),
            watchedCount: Int(ffi.watched_count),
            lastScannedIndex: ffi.last_scanned_index,
            // Primary-identity selection no longer lives on the Rust
            // side; UI layer owns it now.
            primaryIdentityId: nil,
            trackedAssetLocksCount: Int(ffi.tracked_asset_locks_count)
        )
    }
}

/// Run `body` with three optional C-string pointers, each `nil` when
/// the corresponding input string is `nil`. Swift's `withCString` has
/// closure-bounded lifetime, so this helper keeps all three buffers
/// alive across a single FFI call without deeply nested ternaries.
///
/// Deliberately non-escaping: the closure runs synchronously while
/// the enclosing `withCString` frames are live.
private func invokeWithOptionalCStrings<R>(
    _ a: String?,
    _ b: String?,
    _ c: String?,
    body: (UnsafePointer<CChar>?, UnsafePointer<CChar>?, UnsafePointer<CChar>?) -> R
) -> R {
    func step2(
        _ aPtr: UnsafePointer<CChar>?,
        _ bPtr: UnsafePointer<CChar>?
    ) -> R {
        if let c {
            return c.withCString { cPtr in body(aPtr, bPtr, cPtr) }
        } else {
            return body(aPtr, bPtr, nil)
        }
    }

    func step1(_ aPtr: UnsafePointer<CChar>?) -> R {
        if let b {
            return b.withCString { bPtr in step2(aPtr, bPtr) }
        } else {
            return step2(aPtr, nil)
        }
    }

    if let a {
        return a.withCString { aPtr in step1(aPtr) }
    } else {
        return step1(nil)
    }
}

// MARK: - Identity transfer / withdraw / update — external-signer wrappers

/// One recipient row for
/// `transferCreditsToAddresses(fromIdentityId:recipients:signer:)`.
///
/// The 20-byte hash names a P2PKH or P2SH address only, and from protocol
/// version 16 neither may be credited. Pay through
/// `transferCreditsToAddresses(fromIdentityId:destinations:signer:)`, whose
/// `PlatformAddressDestinationCredit` names an address of any type.
public struct PlatformAddressCreditOutput: Sendable {
    /// Discriminant: `0 = P2PKH`, `1 = P2SH`. Mirrors the Rust-side
    /// `PlatformAddress` enum variant tag.
    public let addressType: UInt8
    /// 20-byte address hash.
    public let hash: Data
    /// Credits to transfer to this address.
    public let credits: UInt64

    public init(addressType: UInt8, hash: Data, credits: UInt64) {
        self.addressType = addressType
        self.hash = hash
        self.credits = credits
    }
}

extension ManagedPlatformWallet {
    /// Transfer `amount` credits from `fromIdentityId` to
    /// `toIdentityId` using the supplied `KeychainSigner` for the
    /// identity-state-transition signature.
    ///
    /// Architecturally aligned with `registerDpnsName(...signer:)` —
    /// no signing happens via the wallet's own seed Rust-side, so
    /// watch-only wallets work end-to-end on this path.
    ///
    /// The transfer is one of the wallet's pending operations
    /// (`PlatformWalletManager.pendingOperations(walletId:)`), as a
    /// withdrawal is (`withdrawCredits`). While its outcome is not known, a
    /// second transfer of the same sender, whoever it is to, throws
    /// `PlatformWalletError.pendingOperationInProgress` and nothing is
    /// signed. `.earlierOperationExecuted` means an earlier transfer of this
    /// sender turned out to have executed; calling again transfers again.
    /// `.earlierOperationUnattributed` means that nothing shows whether it
    /// did: the user checks the balance before calling again.
    /// After an error whose `payment` class is `.maybeSent`, a node's own
    /// refusal included, do not transfer again until the operation is
    /// resolved or the user gives up on it.
    public func transferCredits(
        fromIdentityId: Identifier,
        toIdentityId: Identifier,
        amount: UInt64,
        signer: KeychainSigner
    ) async throws {
        try await transferCredits(
            fromIdentityId: fromIdentityId, toIdentityId: toIdentityId, amount: amount,
            signer: signer, waitEvidence: .discard)
    }

    /// ``transferCredits(fromIdentityId:toIdentityId:amount:signer:)`` with
    /// the evidence of its waits (``WalletWriteEvidence``), or why the call
    /// handed out none (``WalletWriteEvidenceError``): returning at all means
    /// the transfer succeeded. Refuses, fails and succeeds exactly as the
    /// plain call does, pending operation included.
    ///
    /// Its one step, ``WalletWriteStep/identityCreditTransfer``, holds what
    /// the wait established, or ``WalletWriteAbsentWait/provedByLaterRead``
    /// when the wait returned no verified result (it failed, or the node
    /// refused the transition on arrival) and a proved block then held this
    /// call's own transition with result code 0. Only that block shows that
    /// the transfer executed, so the step never carries
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead``.
    public func transferCreditsWithWaitResult(
        fromIdentityId: Identifier,
        toIdentityId: Identifier,
        amount: UInt64,
        signer: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await transferCredits(
            fromIdentityId: fromIdentityId, toIdentityId: toIdentityId, amount: amount,
            signer: signer, waitEvidence: .keepWalletWrite)
    }

    private func transferCredits<Evidence>(
        fromIdentityId: Identifier,
        toIdentityId: Identifier,
        amount: UInt64,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        let handle = self.handle
        let signerHandle = signer.handle
        let fromBytes: [UInt8] = try fromIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let toBytes: [UInt8] = try toIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        return try await Task.detached(priority: .userInitiated) { () -> Evidence in
            // Pins the signer (a `passUnretained` ctx, destroyed in its
            // `deinit`) and the wallet (whose `deinit` destroys `handle`)
            // across the whole synchronous FFI call; a bare `_ = signer` is
            // no fence.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    fromBytes.withUnsafeBufferPointer { fromBp -> PlatformWalletFFIResult in
                        toBytes.withUnsafeBufferPointer { toBp in
                            platform_wallet_transfer_credits_with_signer_with_wait_result(
                                handle,
                                fromBp.baseAddress!,
                                toBp.baseAddress!,
                                amount,
                                signerHandle,
                                waitResultOut
                            )
                        }
                    }
                }
            }, value: {}).evidence
        }.value
    }

    /// Transfer credits from `fromIdentityId` to one or more platform
    /// addresses using the supplied `KeychainSigner`.
    ///
    /// Returns the sender's remaining balance after the transfer. It can
    /// still be the one from before when the transfer is proved to have
    /// executed and the balance could not be read yet: the wallet stores it
    /// later.
    ///
    /// The transfer is one of the wallet's pending operations
    /// (`PlatformWalletManager.pendingOperations(walletId:)`), as a transfer
    /// to an identity is (`transferCredits`). While its outcome is not known,
    /// a second transfer of the same sender to Platform addresses, whichever
    /// they are, throws `PlatformWalletError.pendingOperationInProgress` and
    /// nothing is signed. `.earlierOperationExecuted` means an earlier one
    /// turned out to have executed; calling again transfers again.
    /// `.earlierOperationUnattributed` means that nothing shows whether it
    /// did: the user checks the balance before calling again.
    /// After an error whose `payment` class is `.maybeSent`, a node's own
    /// refusal included, do not transfer again until the operation is
    /// resolved or the user gives up on it.
    @discardableResult
    public func transferCreditsToAddresses(
        fromIdentityId: Identifier,
        recipients: [PlatformAddressCreditOutput],
        signer: KeychainSigner
    ) async throws -> UInt64 {
        try await transferCreditsToAddresses(
            fromIdentityId: fromIdentityId, recipients: recipients, signer: signer,
            waitEvidence: .discard
        ).value
    }

    /// ``transferCreditsToAddresses(fromIdentityId:recipients:signer:)`` with
    /// the evidence of its waits (``WalletWriteEvidence``) beside the sender's
    /// remaining balance. Refuses, fails and succeeds exactly as the plain
    /// call does, pending operation included.
    ///
    /// Its one step, ``WalletWriteStep/identityCreditTransferToAddresses``,
    /// holds what the wait established, or
    /// ``WalletWriteAbsentWait/provedByLaterRead`` when the wait returned no
    /// verified result and proved reads then showed that the transfer
    /// executed.
    public func transferCreditsToAddressesWithWaitResult(
        fromIdentityId: Identifier,
        recipients: [PlatformAddressCreditOutput],
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<UInt64> {
        let (value, evidence) = try await transferCreditsToAddresses(
            fromIdentityId: fromIdentityId, recipients: recipients, signer: signer,
            waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func transferCreditsToAddresses<Evidence>(
        fromIdentityId: Identifier,
        recipients: [PlatformAddressCreditOutput],
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: UInt64, evidence: Evidence) {
        guard !recipients.isEmpty else {
            throw PlatformWalletError.invalidParameter("recipients is empty")
        }
        let handle = self.handle
        let signerHandle = signer.handle
        let fromBytes: [UInt8] = try fromIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }

        // Materialize recipients into FFI rows. Each `hash` Data must
        // contribute a 20-byte tuple to the FFI struct; pad/truncate
        // would silently corrupt addresses, so reject on mismatch.
        var ffiRows: [PlatformAddressCreditOutputFFI] = []
        ffiRows.reserveCapacity(recipients.count)
        for r in recipients {
            guard r.hash.count == 20 else {
                throw PlatformWalletError.walletOperation(
                    "PlatformAddressCreditOutput.hash must be exactly 20 bytes (got \(r.hash.count))"
                )
            }
            // Build a 20-byte tuple from the hash data.
            let bytes = [UInt8](r.hash)
            let tuple = (
                bytes[0], bytes[1], bytes[2], bytes[3], bytes[4],
                bytes[5], bytes[6], bytes[7], bytes[8], bytes[9],
                bytes[10], bytes[11], bytes[12], bytes[13], bytes[14],
                bytes[15], bytes[16], bytes[17], bytes[18], bytes[19]
            )
            ffiRows.append(
                PlatformAddressCreditOutputFFI(
                    address_type: r.addressType,
                    hash: tuple,
                    credits: r.credits
                )
            )
        }
        let rows = ffiRows
        return try await Task.detached(priority: .userInitiated) {
            () -> (value: UInt64, evidence: Evidence) in
            var newBalance: UInt64 = 0
            // Pins the signer (a `passUnretained` ctx, destroyed in its
            // `deinit`) and the wallet (whose `deinit` destroys `handle`)
            // across the whole synchronous FFI call; a bare `_ = signer` is
            // no fence.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    fromBytes.withUnsafeBufferPointer {
                        fromBp -> PlatformWalletFFIResult in
                        rows.withUnsafeBufferPointer { rowsBp in
                            platform_wallet_transfer_credits_to_addresses_with_signer_with_wait_result(
                                handle,
                                fromBp.baseAddress!,
                                rowsBp.baseAddress,
                                UInt(rowsBp.count),
                                signerHandle,
                                &newBalance,
                                waitResultOut
                            )
                        }
                    }
                }
            }, value: { newBalance })
        }.value
    }

    /// Transfer credits from `fromIdentityId` to one or more platform
    /// addresses of any address type, using the supplied `KeychainSigner`.
    ///
    /// The typed sibling of
    /// `transferCreditsToAddresses(fromIdentityId:recipients:signer:)`: each
    /// recipient is a `PlatformAddressDestinationCredit` whose destination
    /// (storage bytes, 21 or 33) can name a P2PQKH or P2PQSH address. A
    /// `PlatformAddressCreditOutput` holds a 20-byte hash and so a P2PKH or
    /// P2SH address only, which protocol version 16 no longer credits.
    /// Bridges `platform_wallet_transfer_credits_to_addresses_with_signer_typed`;
    /// Rust decodes every destination and refuses a malformed or repeated
    /// one, and the protocol decides which address types may be credited.
    /// How many recipients a transfer needs is Rust's rule too: an empty
    /// list goes over as it is and the payment API refuses it.
    ///
    /// Returns the sender's remaining balance after the transfer, and is a
    /// pending operation, both as for that sibling.
    @discardableResult
    public func transferCreditsToAddresses(
        fromIdentityId: Identifier,
        destinations: [PlatformAddressDestinationCredit],
        signer: KeychainSigner
    ) async throws -> UInt64 {
        try await transferCreditsToAddresses(
            fromIdentityId: fromIdentityId, destinations: destinations, signer: signer,
            waitEvidence: .discard
        ).value
    }

    /// ``transferCreditsToAddresses(fromIdentityId:destinations:signer:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the
    /// sender's remaining balance. Refuses, fails and succeeds exactly as the
    /// plain call does, and holds the same step as
    /// ``transferCreditsToAddressesWithWaitResult(fromIdentityId:recipients:signer:)``.
    public func transferCreditsToAddressesWithWaitResult(
        fromIdentityId: Identifier,
        destinations: [PlatformAddressDestinationCredit],
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<UInt64> {
        let (value, evidence) = try await transferCreditsToAddresses(
            fromIdentityId: fromIdentityId, destinations: destinations, signer: signer,
            waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func transferCreditsToAddresses<Evidence>(
        fromIdentityId: Identifier,
        destinations: [PlatformAddressDestinationCredit],
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: UInt64, evidence: Evidence) {
        let handle = self.handle
        let signerHandle = signer.handle
        let fromBytes: [UInt8] = try fromIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let rows = destinations
        return try await Task.detached(priority: .userInitiated) {
            () -> (value: UInt64, evidence: Evidence) in
            var newBalance: UInt64 = 0
            // Pins the signer (a `passUnretained` ctx, destroyed in its
            // `deinit`) and the wallet (whose `deinit` destroys `handle`)
            // across the whole synchronous FFI call.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    fromBytes.withUnsafeBufferPointer { fromBp -> PlatformWalletFFIResult in
                        PlatformAddressDestinationMarshalling.withCreditRows(rows) { rowsBp in
                            platform_wallet_transfer_credits_to_addresses_with_signer_typed_with_wait_result(
                                handle,
                                fromBp.baseAddress,
                                rowsBp.baseAddress,
                                UInt(rowsBp.count),
                                signerHandle,
                                &newBalance,
                                waitResultOut
                            )
                        }
                    }
                }
            }, value: { newBalance })
        }.value
    }

    /// Withdraw `amount` credits from `identityId` to `toAddress` (a
    /// network-aware Dash P2PKH address string) using the supplied
    /// `KeychainSigner` for the identity-state-transition signature.
    ///
    /// The Core fee rate is fixed at `WithdrawalFees.defaultCoreFeePerByte`
    /// (144 duffs/byte); this method takes no rate. From protocol version 14
    /// the Core fee is taken out of `amount`, so at that rate the minimum
    /// withdrawal is 28,360,000 credits (versions 12 and 13: 1,000,000).
    /// Nothing here checks the minimum: a smaller amount is signed and
    /// broadcast, and the node refuses it.
    ///
    /// The withdrawal is one of the wallet's pending operations
    /// (`PlatformWalletManager.pendingOperations(walletId:)`): Rust keeps
    /// its signed bytes before sending them, sends the same bytes again
    /// after a restart, and reports its outcome through
    /// `lastResolvedPendingOperation` once it is proved. While its outcome
    /// is not known, a second withdrawal of the same identity throws
    /// `PlatformWalletError.pendingOperationInProgress` and nothing is
    /// signed. `.earlierOperationExecuted` means an earlier withdrawal
    /// turned out to have executed; calling again withdraws again.
    /// `.earlierOperationUnattributed` means that nothing shows whether it
    /// did: the user checks the balance before calling again. An error
    /// whose `payment` class is `.maybeSent`, a node's own refusal
    /// included, usually leaves the operation open: do not withdraw again
    /// until it is resolved or the user gives up on it. The class does not
    /// say whether the record is open: a withdrawal proved to have failed in
    /// a block carries the same class, and its record is closed unless
    /// the proved balance is still to be stored, so read
    /// `pendingOperations(walletId:)` to know.
    public func withdrawCredits(
        identityId: Identifier,
        amount: UInt64,
        toAddress: String,
        signer: KeychainSigner
    ) async throws {
        try await withdrawCredits(
            identityId: identityId, amount: amount, toAddress: toAddress, signer: signer,
            waitEvidence: .discard)
    }

    /// ``withdrawCredits(identityId:amount:toAddress:signer:)`` with the
    /// evidence of its waits (``WalletWriteEvidence``), or why the call handed
    /// out none (``WalletWriteEvidenceError``): returning at all means the
    /// withdrawal succeeded. Refuses, fails and succeeds exactly as the plain
    /// call does, pending operation included.
    ///
    /// Its one step, ``WalletWriteStep/identityCreditWithdrawal``, holds
    /// what the wait established. Where the wait returned no verified result
    /// and proved reads then showed that the withdrawal executed, it carries
    /// no wait and one of two reasons, by what those reads showed:
    /// ``WalletWriteAbsentWait/provedByLaterRead`` where a proved block
    /// holds this call's own transition with result code 0, and
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead`` where the nonce it
    /// signed is used and Platform stores a withdrawal document with its
    /// amount and script. The second does not tell this call's withdrawal
    /// from another that leaves the same document.
    public func withdrawCreditsWithWaitResult(
        identityId: Identifier,
        amount: UInt64,
        toAddress: String,
        signer: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await withdrawCredits(
            identityId: identityId, amount: amount, toAddress: toAddress, signer: signer,
            waitEvidence: .keepWalletWrite)
    }

    private func withdrawCredits<Evidence>(
        identityId: Identifier,
        amount: UInt64,
        toAddress: String,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        let handle = self.handle
        let signerHandle = signer.handle
        let idBytes: [UInt8] = try identityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        return try await Task.detached(priority: .userInitiated) { () -> Evidence in
            // Pins the signer (a `passUnretained` ctx, destroyed in its
            // `deinit`) and the wallet (whose `deinit` destroys `handle`)
            // across the whole synchronous FFI call; a bare `_ = signer` is
            // no fence.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    idBytes.withUnsafeBufferPointer {
                        idBp -> PlatformWalletFFIResult in
                        toAddress.withCString { addrPtr in
                            platform_wallet_withdraw_credits_with_signer_with_wait_result(
                                handle,
                                idBp.baseAddress!,
                                amount,
                                addrPtr,
                                signerHandle,
                                waitResultOut
                            )
                        }
                    }
                }
            }, value: {}).evidence
        }.value
    }

    /// Update an identity by adding new public keys and/or disabling
    /// existing key IDs, signing the resulting
    /// `IdentityUpdateTransition` with the identity's MASTER auth key
    /// via the supplied `KeychainSigner`.
    ///
    /// An added key of a type that signs, such as `ecdsaSecp256k1`, signs
    /// the update too, to prove who holds it. Its private key MUST already
    /// be in the signer's store BEFORE calling this, also when
    /// `externalKeyIds` names it. A key of a hash type, such as the
    /// `ecdsaHash160` login key of a browser, or of an encryption type
    /// proves nothing: store its private key only if this wallet is to use
    /// the key later.
    ///
    /// `externalKeyIds` names the added keys that are not the key the
    /// wallet derives at the identity's index and the key's id: a key
    /// generated or received outside the wallet, or derived at another
    /// path, such as an app's session key. They are stored without a
    /// derivation path, so `KeychainSigner` does not take them for keys it
    /// can derive. Name every such key: any other added key of type
    /// `ecdsaSecp256k1`, `ecdsaHash160` or `eddsa25519Hash160` is stored with
    /// the path of its slot unchecked. A key of another type the wallet
    /// derives, such as `mlDsa65`, gets it only when Rust, reading the
    /// wallet's seed once Platform accepted, derives that very key there. An
    /// id that names no added key throws before anything is signed.
    public func updateIdentity(
        identityId: Identifier,
        addPublicKeys: [ManagedPlatformWallet.IdentityPubkey] = [],
        externalKeyIds: [UInt32] = [],
        disablePublicKeyIds: [UInt32] = [],
        signer: KeychainSigner
    ) async throws {
        try await updateIdentity(
            identityId: identityId, addPublicKeys: addPublicKeys, externalKeyIds: externalKeyIds,
            disablePublicKeyIds: disablePublicKeyIds, signer: signer, waitEvidence: .discard)
    }

    /// ``updateIdentity(identityId:addPublicKeys:externalKeyIds:disablePublicKeyIds:signer:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the update succeeded. Refuses, fails and succeeds exactly as
    /// the plain call does.
    ///
    /// Its one step, ``WalletWriteStep/identityUpdate``, always holds what
    /// the wait established: this write gives no absent reason.
    public func updateIdentityWithWaitResult(
        identityId: Identifier,
        addPublicKeys: [ManagedPlatformWallet.IdentityPubkey] = [],
        externalKeyIds: [UInt32] = [],
        disablePublicKeyIds: [UInt32] = [],
        signer: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await updateIdentity(
            identityId: identityId, addPublicKeys: addPublicKeys, externalKeyIds: externalKeyIds,
            disablePublicKeyIds: disablePublicKeyIds, signer: signer, waitEvidence: .keepWalletWrite)
    }

    private func updateIdentity<Evidence>(
        identityId: Identifier,
        addPublicKeys: [ManagedPlatformWallet.IdentityPubkey],
        externalKeyIds: [UInt32],
        disablePublicKeyIds: [UInt32],
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        let handle = self.handle
        let signerHandle = signer.handle
        let idBytes: [UInt8] = try identityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let addPubkeys = addPublicKeys
        let externalIds = externalKeyIds
        let disableIds = disablePublicKeyIds
        // The signer's own store: the seed must be the one its keys come from.
        let resolver = MnemonicResolver(storage: signer.mnemonicStorage)
        return try await Task.detached(priority: .userInitiated) { [self] () -> Evidence in
            // Mirror the registration FFI's pubkey-pinning pattern via
            // `withPubkeyFFIArray` so each `pubkey_bytes` pointer the
            // FFI sees stays valid for the call duration.
            let pubkeyBuffers: [Data] = addPubkeys.map { $0.pubkeyBytes }
            // The signer and the resolver are called back through raw
            // pointers for the whole call, and the wallet's `deinit` destroys
            // `handle`.
            return try waitEvidence.walletCall({ waitResultOut in
                try withExtendedLifetime((self, signer, resolver)) {
                    try idBytes.withUnsafeBufferPointer {
                        idBp -> PlatformWalletFFIResult in
                        try externalIds.withUnsafeBufferPointer { externalBp -> PlatformWalletFFIResult in
                            try disableIds.withUnsafeBufferPointer { disableBp -> PlatformWalletFFIResult in
                                if addPubkeys.isEmpty {
                                    return platform_wallet_update_identity_with_signer_with_wait_result(
                                        handle,
                                        idBp.baseAddress!,
                                        nil,
                                        0,
                                        externalIds.isEmpty ? nil : externalBp.baseAddress,
                                        UInt(externalIds.count),
                                        disableIds.isEmpty ? nil : disableBp.baseAddress,
                                        UInt(disableIds.count),
                                        signerHandle,
                                        resolver.handle,
                                        waitResultOut
                                    )
                                }
                                return try ManagedPlatformWallet.withPubkeyFFIArray(
                                    addPubkeys,
                                    buffers: pubkeyBuffers
                                ) { ffiRowsPtr, ffiRowsCount in
                                    platform_wallet_update_identity_with_signer_with_wait_result(
                                        handle,
                                        idBp.baseAddress!,
                                        ffiRowsPtr,
                                        UInt(ffiRowsCount),
                                        externalIds.isEmpty ? nil : externalBp.baseAddress,
                                        UInt(externalIds.count),
                                        disableIds.isEmpty ? nil : disableBp.baseAddress,
                                        UInt(disableIds.count),
                                        signerHandle,
                                        resolver.handle,
                                        waitResultOut
                                    )
                                }
                            }
                        }
                    }
                }
            }, value: {}).evidence
        }.value
    }

    /// Why the wallet does not let one of an identity's keys be disabled on its
    /// own, or `nil` when it may be, for a view that offers the action. Every
    /// rule is Rust's (`IdentityWallet::key_disable_refusal`), judged on the
    /// identity as the wallet holds it; `updateIdentity` refreshes the identity
    /// and checks again before anything is signed.
    ///
    /// - Throws: `PlatformWalletError` when the wallet or the identity is unknown.
    public func identityKeyDisableRefusal(identityId: Identifier, keyId: UInt32) async throws -> String? {
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter("identityId must be 32 bytes")
        }
        let handle = self.handle
        let idBytes = [UInt8](identityId)
        return try await Task.detached(priority: .userInitiated) { [self] in
            // Pins the wallet, whose `deinit` destroys `handle`, for the call.
            try withExtendedLifetime(self) {
                var refusal: UnsafeMutablePointer<CChar>?
                try idBytes.withUnsafeBufferPointer { id in
                    platform_wallet_identity_key_disable_refusal(handle, id.baseAddress!, keyId, &refusal)
                }.check()
                guard let refusal else { return nil }
                defer { platform_wallet_string_free(refusal) }
                return String(cString: refusal)
            }
        }.value
    }

    /// Raise the usage limits of one of an identity's keys (protocol
    /// version 14), signing the resulting `IdentityKeyLimitsUpdate` with
    /// the identity's MASTER key (or a CRITICAL authentication key that
    /// carries no limits and no contract bounds) via the supplied
    /// `KeychainSigner`.
    ///
    /// Limits only ever go up. `addBudget` is added to the key's total
    /// budget AND to what is left of it, in credits; `expiresAt` moves the
    /// key's expiry to that block time in milliseconds and must be later
    /// than the one the key carries. At least one of the two must be given.
    /// A disabled key, a limit the key does not already have, a zero top-up
    /// and an expiry that is not later are refused before anything is
    /// signed, because Platform would refuse them and charge for it.
    ///
    /// A caller that showed a preview first signs with
    /// `updateIdentityKeyLimits(asReviewed:signer:)`
    /// instead, which signs exactly what that preview showed or nothing.
    ///
    /// No identity revision is claimed or bumped. The cached key and its
    /// `PersistentPublicKey` row follow through the persist-identity-keys
    /// callback, the same way an added key does.
    public func updateIdentityKeyLimits(
        identityId: Identifier,
        keyId: UInt32,
        addBudget: UInt64? = nil,
        expiresAt: UInt64? = nil,
        signer: KeychainSigner
    ) async throws {
        try await updateIdentityKeyLimits(
            identityId: identityId, keyId: keyId, addBudget: addBudget, expiresAt: expiresAt,
            signer: signer, waitEvidence: .discard)
    }

    /// ``updateIdentityKeyLimits(identityId:keyId:addBudget:expiresAt:signer:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the update succeeded. Refuses, fails and succeeds exactly as
    /// the plain call does.
    ///
    /// Its one step, ``WalletWriteStep/identityKeyLimitsUpdate``, always
    /// holds what the wait established: this write gives no absent reason.
    public func updateIdentityKeyLimitsWithWaitResult(
        identityId: Identifier,
        keyId: UInt32,
        addBudget: UInt64? = nil,
        expiresAt: UInt64? = nil,
        signer: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await updateIdentityKeyLimits(
            identityId: identityId, keyId: keyId, addBudget: addBudget, expiresAt: expiresAt,
            signer: signer, waitEvidence: .keepWalletWrite)
    }

    private func updateIdentityKeyLimits<Evidence>(
        identityId: Identifier,
        keyId: UInt32,
        addBudget: UInt64?,
        expiresAt: UInt64?,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter("identityId must be 32 bytes")
        }
        guard addBudget != nil || expiresAt != nil else {
            throw PlatformWalletError.walletOperation(
                "updateIdentityKeyLimits needs a budget to add or a new expiry"
            )
        }
        let idBytes = [UInt8](identityId)
        let budgetToAdd = addBudget
        let newExpiresAt = expiresAt
        return try await Task.detached(priority: .userInitiated) { [self] () -> Evidence in
            // Pin the wallet and the signer through the synchronous FFI call:
            // Rust calls back into the signer from a worker, and each object
            // destroys its native handle in `deinit`.
            try withExtendedLifetime((self, signer)) {
                try waitEvidence.walletCall({ waitResultOut in
                    idBytes.withUnsafeBufferPointer {
                        idBp -> PlatformWalletFFIResult in
                        platform_wallet_update_identity_key_limits_with_signer_with_wait_result(
                            handle,
                            idBp.baseAddress!,
                            keyId,
                            budgetToAdd != nil,
                            budgetToAdd ?? 0,
                            newExpiresAt != nil,
                            newExpiresAt ?? 0,
                            signer.handle,
                            waitResultOut
                        )
                    }
                }, value: {}).evidence
            }
        }.value
    }

    /// Raise the limits of the key `reviewed` names, of the identity it
    /// names, to exactly what it shows: the preview
    /// `previewIdentityKeyLimitsUpdate` returned and the caller showed.
    /// The preview carries its target, so it cannot raise another key.
    /// Rust signs that new total, that expiry and that signing key, or
    /// nothing: when the wallet's identity moved since the preview, so the
    /// same change would now sign other limits or another key, it throws
    /// before anything is signed. Preview again and show the new values.
    public func updateIdentityKeyLimits(
        asReviewed reviewed: IdentityKeyLimitsUpdatePreview,
        signer: KeychainSigner
    ) async throws {
        try await updateIdentityKeyLimits(
            asReviewed: reviewed, signer: signer, waitEvidence: .discard)
    }

    /// ``updateIdentityKeyLimits(asReviewed:signer:)`` with the evidence of
    /// its wait (``WalletWriteEvidence``), or why the call handed out none
    /// (``WalletWriteEvidenceError``): returning at all means the update
    /// succeeded. Refuses, fails and succeeds exactly as the plain call
    /// does.
    ///
    /// Its one step, ``WalletWriteStep/identityKeyLimitsUpdate``, always
    /// holds what the wait established: this write gives no absent reason.
    public func updateIdentityKeyLimitsWithWaitResult(
        asReviewed reviewed: IdentityKeyLimitsUpdatePreview,
        signer: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await updateIdentityKeyLimits(
            asReviewed: reviewed, signer: signer, waitEvidence: .keepWalletWrite)
    }

    private func updateIdentityKeyLimits<Evidence>(
        asReviewed reviewed: IdentityKeyLimitsUpdatePreview,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        guard reviewed.identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter("identityId must be 32 bytes")
        }
        let reviewedFFI = IdentityKeyLimitsUpdatePreviewFFI(reviewed)
        return try await Task.detached(priority: .userInitiated) { [self] () -> Evidence in
            // Pinned as in `updateIdentityKeyLimits(identityId:keyId:addBudget:expiresAt:signer:)`.
            try withExtendedLifetime((self, signer)) {
                var preview = reviewedFFI
                return try waitEvidence.walletCall({ waitResultOut in
                    platform_wallet_update_identity_key_limits_as_reviewed_with_signer_with_wait_result(
                        handle,
                        &preview,
                        signer.handle,
                        waitResultOut
                    )
                }, value: {}).evidence
            }
        }.value
    }

    /// Fetch one of this wallet's identities from Platform with a proof and
    /// fold it into the wallet (`IdentityWallet::refresh_identity`). Keys
    /// added or changed on another client are taken in, a node behind what
    /// the wallet already holds cannot roll an update back, and changed key
    /// rows are handed to the persist-identity-keys callback. A failed
    /// store of those rows is thrown and leaves the wallet's copy as it was,
    /// so a retry still includes those keys.
    ///
    /// Rust reads the wallet's seed through `storage` when the identity
    /// holds a key no refresh has checked since the wallet was loaded. A key
    /// added on another device with the same recovery phrase is then stored
    /// with its derivation path, and this device can sign with it. The seed
    /// is read without a prompt; when it cannot be read, the refresh still
    /// succeeds and the next one tries again. A failed store of these paths
    /// is thrown after the wallet took the refresh in, and the next refresh
    /// checks the keys again.
    public func refreshIdentity(
        identityId: Identifier,
        storage: WalletStorage = WalletStorage()
    ) async throws {
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter("identityId must be 32 bytes")
        }
        let idBytes = [UInt8](identityId)
        let resolver = MnemonicResolver(storage: storage)
        try await Task.detached(priority: .userInitiated) { [self] in
            // The resolver is called back through a raw pointer for the whole call.
            try withExtendedLifetime((self, resolver)) {
                let result = idBytes.withUnsafeBufferPointer { idBp in
                    platform_wallet_refresh_identity(handle, idBp.baseAddress!, resolver.handle)
                }
                try result.check()
            }
        }.value
    }

    /// What `updateIdentityKeyLimits` would do for the same arguments, as
    /// `previewIdentityKeyLimitsUpdate` reports it. All values come from
    /// Rust; credits and block time milliseconds, as on the key.
    public struct IdentityKeyLimitsUpdatePreview: Equatable, Sendable {
        /// The identity whose key the update raises.
        public let identityId: Identifier
        /// The key the update raises.
        public let keyId: UInt32
        /// The key that would sign the update.
        public let signingKeyId: UInt32
        /// The total budget the key carries now, `nil` when it has none.
        public let currentTotalBudget: UInt64?
        /// The expiry the key carries now, `nil` when it has none.
        public let currentExpiresAt: UInt64?
        /// The total budget the update would set, `nil` when no budget
        /// was asked to be added.
        public let newTotalBudget: UInt64?
        /// The expiry the update would set, `nil` when none was asked for.
        public let newExpiresAt: UInt64?

        public init(
            identityId: Identifier,
            keyId: UInt32,
            signingKeyId: UInt32,
            currentTotalBudget: UInt64?,
            currentExpiresAt: UInt64?,
            newTotalBudget: UInt64?,
            newExpiresAt: UInt64?
        ) {
            self.identityId = identityId
            self.keyId = keyId
            self.signingKeyId = signingKeyId
            self.currentTotalBudget = currentTotalBudget
            self.currentExpiresAt = currentExpiresAt
            self.newTotalBudget = newTotalBudget
            self.newExpiresAt = newExpiresAt
        }

        init(ffi: IdentityKeyLimitsUpdatePreviewFFI) {
            var idTuple = ffi.identity_id
            let identityId = withUnsafeBytes(of: &idTuple) { Data($0) }
            self.init(
                identityId: identityId,
                keyId: ffi.key_id,
                signingKeyId: ffi.signing_key_id,
                currentTotalBudget: ffi.has_current_total_budget ? ffi.current_total_budget : nil,
                currentExpiresAt: ffi.has_current_expires_at ? ffi.current_expires_at : nil,
                newTotalBudget: ffi.has_new_total_budget ? ffi.new_total_budget : nil,
                newExpiresAt: ffi.has_new_expires_at ? ffi.new_expires_at : nil
            )
        }
    }

    /// Ask the wallet what raising the limits of one of an identity's keys
    /// would do, without signing or sending anything: which key would sign,
    /// the limits the key carries, and the limits `addBudget` (credits) and
    /// `expiresAt` (block time in milliseconds) would set.
    ///
    /// With neither given it answers whether the key can be raised at all,
    /// which is what a form asks before it offers the action. A refusal is
    /// thrown with Rust's reason as `localizedDescription`. Every rule is
    /// decided in `platform-wallet`
    /// (`IdentityWallet::preview_identity_key_limits_update`), and
    /// `updateIdentityKeyLimits` runs the same preview.
    public func previewIdentityKeyLimitsUpdate(
        identityId: Identifier,
        keyId: UInt32,
        addBudget: UInt64? = nil,
        expiresAt: UInt64? = nil,
        signer: KeychainSigner
    ) async throws -> IdentityKeyLimitsUpdatePreview {
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter("identityId must be 32 bytes")
        }
        let idBytes = [UInt8](identityId)
        let budgetToAdd = addBudget
        let newExpiresAt = expiresAt
        return try await Task.detached(priority: .userInitiated) { [self] in
            // Pinned as in `updateIdentityKeyLimits`: the preview asks the
            // signer which keys it holds through a callback.
            try withExtendedLifetime((self, signer)) {
                var out = IdentityKeyLimitsUpdatePreviewFFI()
                let result = idBytes.withUnsafeBufferPointer {
                    idBp -> PlatformWalletFFIResult in
                    platform_wallet_preview_identity_key_limits_update(
                        handle,
                        idBp.baseAddress!,
                        keyId,
                        budgetToAdd != nil,
                        budgetToAdd ?? 0,
                        newExpiresAt != nil,
                        newExpiresAt ?? 0,
                        signer.handle,
                        &out
                    )
                }
                try result.check()
                return IdentityKeyLimitsUpdatePreview(ffi: out)
            }
        }.value
    }

    /// The latest expiry a key limits update may give one of an identity's
    /// keys now, block time in milliseconds, for a form to start its date
    /// picker from; `nil` when the network does not bound the expiry of such
    /// a key. Bridges `platform_wallet_latest_key_expiry`: which keys are
    /// bounded, by how much and from when is Rust's answer
    /// (`IdentityWallet::latest_key_expiry`). It bounds the expiry alone:
    /// `previewIdentityKeyLimitsUpdate` still judges the change. Asks the
    /// network nothing; `refreshIdentity` moves the time it counts from.
    ///
    /// - Throws: `PlatformWalletError` when the wallet, the identity or the
    ///   key is unknown, or no block time was proved for the identity yet.
    public func latestKeyExpiry(identityId: Identifier, keyId: UInt32) async throws -> UInt64? {
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter("identityId must be 32 bytes")
        }
        let handle = self.handle
        let idBytes = [UInt8](identityId)
        return try await Task.detached(priority: .userInitiated) { [self] in
            // Pins the wallet, whose `deinit` destroys `handle`, for the call.
            try withExtendedLifetime(self) {
                var hasLatest = false
                var latest: UInt64 = 0
                try idBytes.withUnsafeBufferPointer { id in
                    platform_wallet_latest_key_expiry(handle, id.baseAddress!, keyId, &hasLatest, &latest)
                }.check()
                return hasLatest ? latest : nil
            }
        }.value
    }

    /// The bounds the network holds a temporary classical key to, as
    /// `temporaryClassicalKeyBounds()` reports them (a temporary classical
    /// key as dpp defines one: an ECDSA P-384 key above MEDIUM with an
    /// expiry; an ECDSA secp256k1 key with an expiry is not one). Both values
    /// come from Rust, which reads them from the tables of the protocol
    /// version the network runs; `nil` means the network holds such a key to
    /// no bound of that kind (before protocol version 16).
    public struct TemporaryClassicalKeyBounds: Equatable, Sendable {
        /// Longest the key may last, in milliseconds, counted from the time
        /// of the block that adds the key or moves its expiry.
        public let maxLifetimeMilliseconds: UInt64?
        /// Most credits the key may carry as its total budget.
        public let maxTotalBudget: UInt64?

        public init(maxLifetimeMilliseconds: UInt64?, maxTotalBudget: UInt64?) {
            self.maxLifetimeMilliseconds = maxLifetimeMilliseconds
            self.maxTotalBudget = maxTotalBudget
        }

        init(ffi: TemporaryClassicalKeyBoundsFFI) {
            self.init(
                maxLifetimeMilliseconds: ffi.has_max_lifetime_ms ? ffi.max_lifetime_ms : nil,
                maxTotalBudget: ffi.has_max_total_budget ? ffi.max_total_budget : nil
            )
        }
    }

    /// The bounds the network holds a temporary classical key to as of this
    /// call, for a screen to show and to check a request against before it
    /// asks for a key. Bridges
    /// `platform_wallet_temporary_classical_key_bounds`: Rust reads them at
    /// the protocol version the network proves now
    /// (`IdentityWallet::temporary_classical_key_bounds`). Nothing is signed
    /// or sent, and the wallet and the network still judge the key itself.
    ///
    /// The call blocks on the network, so it runs on a detached task, off the
    /// caller's actor.
    ///
    /// - Throws: `PlatformWalletError`: `.notFound` for a wallet handle Rust
    ///   does not know, `.walletOperation` when called inside the Rust
    ///   runtime, `.networkProtocolVersionUnsupported` (81), or the
    ///   SDK's error when the network's version could not be proved. The
    ///   bounds are then not known.
    public func temporaryClassicalKeyBounds() async throws -> TemporaryClassicalKeyBounds {
        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) { [self] in
            // Pins the wallet, whose `deinit` destroys `handle`, for the call.
            try withExtendedLifetime(self) {
                var out = TemporaryClassicalKeyBoundsFFI()
                try platform_wallet_temporary_classical_key_bounds(handle, &out).check()
                return TemporaryClassicalKeyBounds(ffi: out)
            }
        }.value
    }

    /// A key type an identity update may add, as
    /// `addableIdentityKeyTypes(purpose:securityLevel:)` reports it.
    public struct AddableKeyType: Equatable, Sendable {
        public let keyType: KeyType
        /// The network takes such a key without an expiry and without a
        /// budget.
        public let lasting: Bool
        /// The network takes such a key with an expiry and a total budget,
        /// within `temporaryClassicalKeyBounds()` where they apply.
        public let temporary: Bool

        public init(keyType: KeyType, lasting: Bool, temporary: Bool) {
            self.keyType = keyType
            self.lasting = lasting
            self.temporary = temporary
        }

        init(ffi: AddableKeyTypeFFI) throws {
            guard let keyType = KeyType(rawValue: ffi.key_type) else {
                throw PlatformWalletError.deserialization(
                    "Unknown addable key type \(ffi.key_type)")
            }
            self.init(keyType: keyType, lasting: ffi.lasting, temporary: ffi.temporary)
        }
    }

    /// The key types an identity update may add for `purpose` at
    /// `securityLevel`, among those the wallet derives and signs with, for a
    /// screen to offer. The first one is the type to preselect. Empty when no
    /// key of the wallet's may be added there.
    ///
    /// Bridges `platform_wallet_addable_identity_key_types`: Rust judges each
    /// type at the protocol version the network proves now and orders them
    /// (`IdentityWallet::addable_key_types`, which also lists what it does not
    /// judge). Nothing is signed or sent, and the wallet and the network still
    /// judge the key itself.
    ///
    /// The call blocks on the network, so it runs on a detached task, off the
    /// caller's actor.
    ///
    /// - Throws: `PlatformWalletError`, as `temporaryClassicalKeyBounds()`
    ///   does. The types are then not known.
    public func addableIdentityKeyTypes(
        purpose: KeyPurpose,
        securityLevel: SecurityLevel
    ) async throws -> [AddableKeyType] {
        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) { [self] in
            // Pins the wallet, whose `deinit` destroys `handle`, for the call.
            try withExtendedLifetime(self) {
                var types: UnsafeMutablePointer<AddableKeyTypeFFI>?
                var count: UInt = 0
                try platform_wallet_addable_identity_key_types(
                    handle, purpose.rawValue, securityLevel.rawValue, &types, &count
                ).check()
                defer { platform_wallet_free_addable_identity_key_types(types, count) }
                return try Self.addableKeyTypes(types, count: count)
            }
        }.value
    }

    static func addableKeyTypes(
        _ types: UnsafeMutablePointer<AddableKeyTypeFFI>?, count: UInt
    ) throws -> [AddableKeyType] {
        try UnsafeBufferPointer(start: types, count: Int(count)).map(AddableKeyType.init(ffi:))
    }

    /// Parse a raw `IdentityUpdateTransition` from DPP bytes without
    /// signing or broadcasting it. Accepts both standard tagged bytes
    /// and Yappr's tagless `dash-st:` framing.
    public func parseIdentityUpdateTransition(_ bytes: Data) throws -> ParsedIdentityUpdateTransition {
        guard !bytes.isEmpty else {
            throw PlatformWalletError.deserialization(
                "IdentityUpdateTransition bytes are empty"
            )
        }

        var out = ParsedIdentityUpdateFFI(
            identity_id: (
                0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0
            ),
            add_public_keys: nil,
            add_public_keys_count: 0,
            disable_public_key_ids: nil,
            disable_public_key_ids_count: 0
        )

        let result = bytes.withUnsafeBytes { rawBuffer -> PlatformWalletFFIResult in
            let byteBuffer = rawBuffer.bindMemory(to: UInt8.self)
            return platform_wallet_parse_identity_update_transition(
                byteBuffer.baseAddress,
                UInt(byteBuffer.count),
                &out
            )
        }
        try result.check()
        defer { platform_wallet_parse_identity_update_transition_free(&out) }

        return try Self.makeParsedIdentityUpdateTransition(from: out)
    }

    /// Parse a raw DPP state transition handed to the wallet by a dApp
    /// (a DashConnect `dash-st:` link / QR or a DashPay Connect `sign`
    /// request) without signing or broadcasting it. Every kind decodes;
    /// the result carries a typed summary for identity updates, batches,
    /// credit transfers and data contract create / update, and `.other`
    /// with the raw kind name for everything else, so the approval
    /// sheet can describe what is asked and the user decides. Accepts
    /// both standard tagged bytes and Yappr's tagless framing; the
    /// returned `serialized` bytes are always tagged.
    ///
    /// The wallet never signs bytes a web page handed it blind. A
    /// `sign` request must be unsigned and for the wallet's own
    /// identity; check `isSigned` and `ownerId` before showing the
    /// sheet, then sign `serialized` after approval.
    public func parseStateTransition(_ bytes: Data) throws -> ParsedStateTransition {
        try Self.parseStateTransition(bytes)
    }

    /// ``parseStateTransition(_:)`` without a wallet: the parse reads only
    /// the bytes. ``StateTransitionEvent/parsedStateTransition()`` decodes
    /// a subscription's transitions with it.
    public static func parseStateTransition(_ bytes: Data) throws -> ParsedStateTransition {
        guard !bytes.isEmpty else {
            throw PlatformWalletError.deserialization(
                "State transition bytes are empty"
            )
        }

        // Imported C structs zero-initialize, which is exactly the
        // FFI's documented default (`kind == 0`, no owned buffers).
        var out = ParsedStateTransitionFFI()

        let result = bytes.withUnsafeBytes { rawBuffer -> PlatformWalletFFIResult in
            let byteBuffer = rawBuffer.bindMemory(to: UInt8.self)
            return platform_wallet_parse_state_transition(
                byteBuffer.baseAddress,
                UInt(byteBuffer.count),
                &out
            )
        }
        try result.check()
        defer { platform_wallet_parse_state_transition_free(&out) }

        return try Self.makeParsedStateTransition(from: out)
    }

    /// Copy a fixed-size C byte tuple — how Swift imports a `uint8_t[N]`
    /// field — out of an FFI struct into `Data`. The tuples are plain
    /// bytes, so the value's raw representation is exactly the array it
    /// stands for, and `Data` copies before the FFI free wipes the source.
    fileprivate static func tupleData<Tuple>(_ tuple: Tuple) -> Data {
        Swift.withUnsafeBytes(of: tuple) { Data($0) }
    }

    // `internal` so the projection can be covered directly from a
    // hand-built C struct; every production caller reaches it through
    // a live FFI parse.
    static func makeParsedStateTransition(
        from ffi: ParsedStateTransitionFFI
    ) throws -> ParsedStateTransition {
        let kind: ParsedStateTransitionKind
        switch ffi.kind {
        case UInt8(PARSED_STATE_TRANSITION_KIND_IDENTITY_UPDATE):
            kind = .identityUpdate(
                try makeParsedIdentityUpdateTransition(from: ffi.identity_update)
            )
        case UInt8(PARSED_STATE_TRANSITION_KIND_BATCH):
            kind = .batch(try makeParsedBatchTransition(from: ffi.batch))
        case UInt8(PARSED_STATE_TRANSITION_KIND_CREDIT_TRANSFER):
            kind = .creditTransfer(
                ParsedCreditTransferTransition(
                    identityId: tupleData(ffi.credit_transfer.identity_id),
                    recipientId: tupleData(ffi.credit_transfer.recipient_id),
                    amount: ffi.credit_transfer.amount
                )
            )
        case UInt8(PARSED_STATE_TRANSITION_KIND_DATA_CONTRACT_CREATE):
            kind = .dataContractCreate(
                try makeParsedDataContractTransition(from: ffi.data_contract)
            )
        case UInt8(PARSED_STATE_TRANSITION_KIND_DATA_CONTRACT_UPDATE):
            kind = .dataContractUpdate(
                try makeParsedDataContractTransition(from: ffi.data_contract)
            )
        case UInt8(PARSED_STATE_TRANSITION_KIND_OTHER):
            kind = .other
        default:
            throw PlatformWalletError.deserialization(
                "Unknown parsed state-transition kind \(ffi.kind)"
            )
        }

        guard let kindNamePtr = ffi.kind_name,
              let kindName = String(validatingCString: kindNamePtr) else {
            throw PlatformWalletError.deserialization(
                "Parsed state transition is missing a valid UTF-8 kind name"
            )
        }

        let ownerId: Identifier? = ffi.has_owner_id ? tupleData(ffi.owner_id) : nil

        let serialized: Data
        if let serializedPtr = ffi.serialized, ffi.serialized_len > 0 {
            serialized = Data(bytes: serializedPtr, count: Int(ffi.serialized_len))
        } else {
            serialized = Data()
        }

        let details: String?
        if let detailsPtr = ffi.details {
            guard let rendered = String(validatingCString: detailsPtr) else {
                throw PlatformWalletError.deserialization(
                    "Parsed state transition details are not valid UTF-8"
                )
            }
            details = rendered
        } else {
            details = nil
        }

        return ParsedStateTransition(
            kindName: kindName,
            ownerId: ownerId,
            isSigned: ffi.is_signed,
            userFeeIncrease: ffi.user_fee_increase,
            complete: ffi.complete,
            serialized: serialized,
            details: details,
            kind: kind
        )
    }

    private static func makeParsedBatchTransition(
        from ffi: ParsedBatchFFI
    ) throws -> ParsedBatchTransition {
        let ownerId = tupleData(ffi.owner_id)

        var transitions: [ParsedBatchedTransition] = []
        if let pointer = ffi.transitions, ffi.transitions_count > 0 {
            let buffer = UnsafeBufferPointer(start: pointer, count: Int(ffi.transitions_count))
            transitions = try buffer.enumerated().map { index, entry in
                try makeParsedBatchedTransition(from: entry, index: index)
            }
        }
        return ParsedBatchTransition(ownerId: ownerId, transitions: transitions)
    }

    static func makeParsedBatchedTransition(
        from entry: ParsedBatchedTransitionFFI,
        index: Int
    ) throws -> ParsedBatchedTransition {
        guard let actionPtr = entry.action,
              let action = String(validatingCString: actionPtr) else {
            throw PlatformWalletError.deserialization(
                "Batched transition \(index) is missing a valid UTF-8 action name"
            )
        }
        let dataContractId = tupleData(entry.data_contract_id)
        let amount: UInt64? = entry.has_amount ? entry.amount : nil
        let recipientId: Identifier? = entry.has_recipient ? tupleData(entry.recipient_id) : nil
        let details: String?
        if let detailsPtr = entry.details {
            guard let rendered = String(validatingCString: detailsPtr) else {
                throw PlatformWalletError.deserialization(
                    "Batched transition \(index) details are not valid UTF-8"
                )
            }
            details = rendered
        } else {
            details = nil
        }

        switch entry.family {
        case UInt8(PARSED_BATCHED_TRANSITION_FAMILY_DOCUMENT):
            guard let documentTypePtr = entry.document_type,
                  let documentType = String(validatingCString: documentTypePtr) else {
                throw PlatformWalletError.deserialization(
                    "Batched document transition \(index) is missing a valid UTF-8 document type"
                )
            }
            return .document(
                .init(
                    dataContractId: dataContractId,
                    documentType: documentType,
                    documentId: tupleData(entry.document_id),
                    action: action,
                    amount: amount,
                    recipientId: recipientId,
                    complete: entry.complete,
                    details: details
                ))
        case UInt8(PARSED_BATCHED_TRANSITION_FAMILY_TOKEN):
            return .token(
                .init(
                    dataContractId: dataContractId,
                    tokenId: tupleData(entry.token_id),
                    tokenContractPosition: entry.token_contract_position,
                    action: action,
                    amount: amount,
                    recipientId: recipientId,
                    tokenCount: entry.has_token_count ? entry.token_count : nil,
                    complete: entry.complete,
                    details: details
                ))
        case UInt8(PARSED_BATCHED_TRANSITION_FAMILY_FEE_SHARES):
            // Rust reuses the row's three optional values for a fee share
            // transition: the shares travel as the token count, the price as
            // the amount and the other identity as the recipient.
            return .feeShares(
                .init(
                    dataContractId: dataContractId,
                    action: action,
                    shares: entry.has_token_count ? entry.token_count : nil,
                    credits: amount,
                    counterpartyId: recipientId,
                    complete: entry.complete,
                    details: details
                ))
        default:
            throw PlatformWalletError.deserialization(
                "Unknown batched transition family \(entry.family) at index \(index)"
            )
        }
    }

    private static func makeParsedDataContractTransition(
        from ffi: ParsedDataContractFFI
    ) throws -> ParsedDataContractTransition {
        var names: [String] = []
        if let pointer = ffi.document_type_names, ffi.document_type_names_count > 0 {
            let buffer = UnsafeBufferPointer(start: pointer, count: Int(ffi.document_type_names_count))
            names = try buffer.enumerated().map { index, namePtr in
                guard let namePtr, let name = String(validatingCString: namePtr) else {
                    throw PlatformWalletError.deserialization(
                        "Data contract document type name \(index) is not valid UTF-8"
                    )
                }
                return name
            }
        }
        return ParsedDataContractTransition(
            contractId: tupleData(ffi.contract_id),
            ownerId: tupleData(ffi.owner_id),
            documentTypeNames: names
        )
    }

    private static func makeParsedIdentityUpdateTransition(
        from ffi: ParsedIdentityUpdateFFI
    ) throws -> ParsedIdentityUpdateTransition {
        var identityTuple = ffi.identity_id
        let identityId = Swift.withUnsafeBytes(of: &identityTuple) { Data($0) }

        let addPublicKeys: [IdentityPubkey]
        if let pointer = ffi.add_public_keys, ffi.add_public_keys_count > 0 {
            let buffer = UnsafeBufferPointer(start: pointer, count: Int(ffi.add_public_keys_count))
            addPublicKeys = try buffer.enumerated().map { index, entry in
                try Self.makeParsedIdentityPubkey(from: entry, index: index)
            }
        } else {
            addPublicKeys = []
        }

        let disablePublicKeyIds: [UInt32]
        if let pointer = ffi.disable_public_key_ids, ffi.disable_public_key_ids_count > 0 {
            disablePublicKeyIds = Array(
                UnsafeBufferPointer(
                    start: pointer,
                    count: Int(ffi.disable_public_key_ids_count)
                )
            )
        } else {
            disablePublicKeyIds = []
        }

        return ParsedIdentityUpdateTransition(
            identityId: identityId,
            addPublicKeys: addPublicKeys,
            disablePublicKeyIds: disablePublicKeyIds
        )
    }

    static func makeParsedIdentityPubkey(
        from entry: ParsedIdentityUpdatePublicKeyFFI,
        index: Int
    ) throws -> IdentityPubkey {
        guard let keyType = KeyType(rawValue: entry.key_type),
              let purpose = KeyPurpose(rawValue: entry.purpose),
              let securityLevel = SecurityLevel(rawValue: entry.security_level) else {
            throw PlatformWalletError.deserialization(
                "Unknown IdentityUpdateTransition public-key enum discriminant at index \(index)"
            )
        }

        let pubkeyBytes: Data
        if let dataPtr = entry.data_ptr {
            pubkeyBytes = Data(bytes: dataPtr, count: Int(entry.data_len))
        } else if entry.data_len == 0 {
            pubkeyBytes = Data()
        } else {
            throw PlatformWalletError.deserialization(
                "IdentityUpdateTransition public key \(index) had a null data pointer for \(entry.data_len) bytes"
            )
        }

        let contractBounds = try parsedContractBounds(from: entry, index: index)

        return IdentityPubkey(
            keyId: entry.key_id,
            keyType: keyType,
            purpose: purpose,
            securityLevel: securityLevel,
            pubkeyBytes: pubkeyBytes,
            readOnly: entry.read_only,
            contractBounds: contractBounds,
            totalBudget: entry.has_total_budget ? entry.total_budget : nil,
            expiresAt: entry.has_expires_at ? entry.expires_at : nil
        )
    }

    // `internal` (not `private`) so the kind-tag decode can be covered
    // directly: every production caller reaches it through a live FFI
    // parse, which a unit test has no handle for.
    static func parsedContractBounds(
        from entry: ParsedIdentityUpdatePublicKeyFFI,
        index: Int
    ) throws -> ContractBounds? {
        try decodedContractBounds(
            kind: entry.contract_bounds_kind,
            id: entry.contract_bounds_id,
            documentType: entry.contract_bounds_document_type
        ) { broken -> PlatformWalletError in
            switch broken {
            case .unknownKind(let kind):
                return .deserialization(
                    "Unknown IdentityUpdateTransition contract-bounds kind \(kind) at key \(index)"
                )
            case .missingDocumentType:
                return .deserialization(
                    "IdentityUpdateTransition contract bounds at key \(index) are missing a valid UTF-8 document type"
                )
            }
        }
    }

    /// What is wrong with contract bounds a key row carries.
    enum BrokenContractBounds {
        /// A kind this SDK does not know.
        case unknownKind(UInt8)
        /// Kind 2 (a document type of a contract) without a document type
        /// name, or with one that is not valid UTF-8.
        case missingDocumentType
    }

    /// The contract bounds of a key row, from the three fields Rust encodes
    /// them in (`encode_contract_bounds` in `rs-platform-wallet-ffi`):
    /// `kind` 0 none, 1 a whole contract, 2 a document type of a contract,
    /// 3 a contract group; `id` the 32-byte contract (or group) id, the
    /// tuple Swift imports a `[u8; 32]` as; `documentType` the
    /// NUL-terminated UTF-8 document type name for kind 2. The one decoder
    /// for every row that carries them. Bounds that are broken are thrown as the error `refuse` makes
    /// for them, so each caller keeps its own error and message.
    static func decodedContractBounds<IdTuple>(
        kind: UInt8,
        id: IdTuple,
        documentType: UnsafePointer<CChar>?,
        refuse: (BrokenContractBounds) -> PlatformWalletError
    ) throws -> ContractBounds? {
        switch kind {
        case 0:
            return nil
        case 1:
            return .singleContract(id: tupleData(id))
        case 2:
            guard let documentType,
                  let documentTypeName = String(validatingCString: documentType) else {
                throw refuse(.missingDocumentType)
            }
            return .singleContractDocumentType(id: tupleData(id), documentTypeName: documentTypeName)
        case 3:
            return .contractGroup(id: tupleData(id))
        default:
            throw refuse(.unknownKind(kind))
        }
    }

    /// Create + broadcast a new data contract owned by
    /// `ownerIdentityId`. Returns the 32-byte contract id once
    /// Platform confirms the transition.
    ///
    /// Replaces the older `sdk.dataContractCreate(...)` call site:
    /// the rs-sdk-ffi runtime's mobile-tuned default thread stack
    /// is too small for `rs-drive`'s post-broadcast GroveDB proof
    /// recursion (`EXC_BAD_ACCESS` at the `Op::decode` prologue).
    /// The platform-wallet runtime uses an 8 MB worker stack and
    /// fits the recursion comfortably. Architecturally this also
    /// follows the `swift-sdk/CLAUDE.md` "high-level operations
    /// go through platform-wallet" rule — contract creation
    /// spans an identity (the owner), needs the wallet's signer,
    /// and changes persistent state.
    ///
    /// JSON shapes (every input beyond `documentSchemasJSON` is
    /// optional — pass `nil` to skip):
    ///   - `documentSchemasJSON`: object keyed by document type
    ///     name; `"{}"` for token-only contracts.
    ///   - `tokenSchemasJSON`: object keyed by stringified slot
    ///     index. Caller supplies the three-level
    ///     `$formatVersion: "0"` tags (`TokenConfiguration` /
    ///     `TokenConfigurationConvention` /
    ///     `TokenConfigurationLocalization`); the V1 deserializer
    ///     can't dispatch without them.
    ///   - `groupsJSON`: object keyed by stringified group
    ///     position.
    ///   - `keywordsJSON`: JSON array of strings.
    ///   - `description`: plain string.
    ///   - `contractConfigJSON`: `DataContractConfig` JSON. The
    ///     library injects `$formatVersion: "0"` if missing so a
    ///     bare flags dict round-trips cleanly.
    ///
    /// Lifetime contract: the `signer` instance must stay alive for the
    /// synchronous FFI call (Rust holds a `passUnretained` ctx pointer to
    /// the underlying `KeychainSigner`). The wrapper pins it and the wallet
    /// with `withExtendedLifetime` across the call, so callers need no
    /// keepalive of their own.
    public func createDataContract(
        ownerIdentityId: Identifier,
        documentSchemasJSON: String,
        tokenSchemasJSON: String? = nil,
        groupsJSON: String? = nil,
        keywordsJSON: String? = nil,
        description: String? = nil,
        contractConfigJSON: String? = nil,
        signer: KeychainSigner
    ) async throws -> Identifier {
        try await createDataContract(
            ownerIdentityId: ownerIdentityId, documentSchemasJSON: documentSchemasJSON,
            tokenSchemasJSON: tokenSchemasJSON, groupsJSON: groupsJSON, keywordsJSON: keywordsJSON,
            description: description, contractConfigJSON: contractConfigJSON, signer: signer,
            waitEvidence: .discard
        ).value
    }

    /// ``createDataContract(ownerIdentityId:documentSchemasJSON:tokenSchemasJSON:groupsJSON:keywordsJSON:description:contractConfigJSON:signer:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the
    /// new contract's id. Refuses, fails and succeeds exactly as the plain
    /// call does.
    public func createDataContractWithWaitResult(
        ownerIdentityId: Identifier,
        documentSchemasJSON: String,
        tokenSchemasJSON: String? = nil,
        groupsJSON: String? = nil,
        keywordsJSON: String? = nil,
        description: String? = nil,
        contractConfigJSON: String? = nil,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<Identifier> {
        let (value, evidence) = try await createDataContract(
            ownerIdentityId: ownerIdentityId, documentSchemasJSON: documentSchemasJSON,
            tokenSchemasJSON: tokenSchemasJSON, groupsJSON: groupsJSON, keywordsJSON: keywordsJSON,
            description: description, contractConfigJSON: contractConfigJSON, signer: signer,
            waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func createDataContract<Evidence>(
        ownerIdentityId: Identifier,
        documentSchemasJSON: String,
        tokenSchemasJSON: String?,
        groupsJSON: String?,
        keywordsJSON: String?,
        description: String?,
        contractConfigJSON: String?,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: Identifier, evidence: Evidence) {
        let handle = self.handle
        let signerHandle = signer.handle
        let idBytes: [UInt8] = try ownerIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        return try await Task.detached(priority: .userInitiated) {
            [self] () -> (value: Identifier, evidence: Evidence) in
            // Pin every borrowed payload across the FFI call: the
            // owner-id bytes, the required documents string, and
            // each optional JSON / description string. The Rust
            // side dereferences the C-string pointers
            // synchronously inside `block_on_worker`, so the
            // `withCString` scopes here are sufficient — the
            // pointers don't need to outlive the call.
            var contractIdBytes = [UInt8](repeating: 0, count: 32)

            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    idBytes.withUnsafeBufferPointer { idBp -> PlatformWalletFFIResult in
                        documentSchemasJSON.withCString { docsPtr in
                            Self.withOptionalCString(tokenSchemasJSON) { tokensPtr in
                                Self.withOptionalCString(groupsJSON) { groupsPtr in
                                    Self.withOptionalCString(keywordsJSON) { keywordsPtr in
                                        Self.withOptionalCString(description) { descriptionPtr in
                                            Self.withOptionalCString(contractConfigJSON) { configPtr in
                                                contractIdBytes.withUnsafeMutableBufferPointer { outBp in
                                                    platform_wallet_create_data_contract_with_signer_with_wait_result(
                                                        handle,
                                                        idBp.baseAddress!,
                                                        docsPtr,
                                                        tokensPtr,
                                                        groupsPtr,
                                                        keywordsPtr,
                                                        descriptionPtr,
                                                        configPtr,
                                                        signerHandle,
                                                        outBp.baseAddress!,
                                                        waitResultOut
                                                    )
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }, value: {
                Data(contractIdBytes)
            })
        }.value
    }

    /// Update an existing data contract owned by `ownerIdentityId`
    /// and broadcast the change to Platform.
    ///
    /// Companion to `createDataContract`. The wallet fetches the
    /// live contract from Platform, checks that `ownerIdentityId`
    /// owns it, raises its version by one, and merges the supplied
    /// sections onto it: document types, tokens and groups are
    /// added or replaced key by key (omitted keys keep their
    /// on-chain definition), and keywords, description and config
    /// replace the live ones only when supplied. The caller does
    /// NOT track contract version state. Every JSON input has the
    /// same shape as `createDataContract`. Platform decides whether
    /// the update is allowed when it is broadcast;
    /// `previewDataContractUpdate` reports what the same arguments
    /// would change without broadcasting.
    ///
    /// `contractId` is the id of the existing contract to update.
    /// Returns the (unchanged) contract id of the updated contract.
    ///
    /// `expectedCurrentVersion` is the contract version the caller
    /// reviewed (`DataContractUpdatePreview.currentVersion`). When
    /// it is set and the live contract is at another version, Rust
    /// refuses the update before any nonce is read; review again.
    /// `nil` (passed to Rust as `0`, never a real contract version)
    /// updates whatever version is live.
    ///
    /// A broadcast whose result could not be confirmed throws
    /// `ErrorTransactionBroadcastUnconfirmed`: the update may have
    /// executed.
    ///
    /// Lifetime contract: the `signer` instance MUST stay alive for the
    /// duration of the synchronous FFI call inside this async wrapper
    /// (Rust holds a `passUnretained` ctx pointer to the underlying
    /// `KeychainSigner`). The wrapper pins it with
    /// `withExtendedLifetime(signer)` around the full marshalling
    /// chain, so callers need no keepalive of their own.
    public func updateDataContract(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentSchemasJSON: String,
        tokenSchemasJSON: String? = nil,
        groupsJSON: String? = nil,
        keywordsJSON: String? = nil,
        description: String? = nil,
        contractConfigJSON: String? = nil,
        expectedCurrentVersion: UInt32? = nil,
        signer: KeychainSigner
    ) async throws -> Identifier {
        try await updateDataContract(
            ownerIdentityId: ownerIdentityId, contractId: contractId,
            documentSchemasJSON: documentSchemasJSON, tokenSchemasJSON: tokenSchemasJSON,
            groupsJSON: groupsJSON, keywordsJSON: keywordsJSON, description: description,
            contractConfigJSON: contractConfigJSON, expectedCurrentVersion: expectedCurrentVersion,
            signer: signer, waitEvidence: .discard
        ).value
    }

    /// ``updateDataContract(ownerIdentityId:contractId:documentSchemasJSON:tokenSchemasJSON:groupsJSON:keywordsJSON:description:contractConfigJSON:expectedCurrentVersion:signer:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the
    /// contract's id. Refuses, fails and succeeds exactly as the plain call
    /// does.
    public func updateDataContractWithWaitResult(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentSchemasJSON: String,
        tokenSchemasJSON: String? = nil,
        groupsJSON: String? = nil,
        keywordsJSON: String? = nil,
        description: String? = nil,
        contractConfigJSON: String? = nil,
        expectedCurrentVersion: UInt32? = nil,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<Identifier> {
        let (value, evidence) = try await updateDataContract(
            ownerIdentityId: ownerIdentityId, contractId: contractId,
            documentSchemasJSON: documentSchemasJSON, tokenSchemasJSON: tokenSchemasJSON,
            groupsJSON: groupsJSON, keywordsJSON: keywordsJSON, description: description,
            contractConfigJSON: contractConfigJSON, expectedCurrentVersion: expectedCurrentVersion,
            signer: signer, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func updateDataContract<Evidence>(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentSchemasJSON: String,
        tokenSchemasJSON: String?,
        groupsJSON: String?,
        keywordsJSON: String?,
        description: String?,
        contractConfigJSON: String?,
        expectedCurrentVersion: UInt32?,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: Identifier, evidence: Evidence) {
        try Self.requireDataContractUpdateIdentifiers(
            ownerIdentityId: ownerIdentityId,
            contractId: contractId
        )
        try Self.requireNoNULInDataContractUpdateArguments(
            documentSchemasJSON: documentSchemasJSON,
            tokenSchemasJSON: tokenSchemasJSON,
            groupsJSON: groupsJSON,
            keywordsJSON: keywordsJSON,
            description: description,
            contractConfigJSON: contractConfigJSON
        )
        let handle = self.handle
        let signerHandle = signer.handle
        // 0 is the FFI's "no check" value, so an explicit 0 would silently
        // update whatever version is live. Contract versions start at 1.
        if expectedCurrentVersion == 0 {
            throw PlatformWalletError.invalidParameter("expectedCurrentVersion must be greater than zero")
        }
        let expectedVersion: UInt32 = expectedCurrentVersion ?? 0
        let ownerBytes: [UInt8] = try ownerIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let contractBytes: [UInt8] = try contractId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        return try await Task.detached(priority: .userInitiated) {
            [self] () -> (value: Identifier, evidence: Evidence) in
            // Pin every borrowed payload across the FFI call: the
            // owner-id + contract-id bytes, the required documents
            // string, and each optional JSON / description string.
            // Rust dereferences the C-string pointers synchronously
            // inside `block_on_worker`, so the `withCString` scopes
            // here are sufficient — the pointers don't need to
            // outlive the call.
            var contractIdBytes = [UInt8](repeating: 0, count: 32)

            // Pin `signer` for the whole FFI call. A bare `_ = signer`
            // may be elided under -O, releasing the signer before Rust
            // dereferences `signerHandle`; `withExtendedLifetime`
            // guarantees it, as in `createDocument`.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    ownerBytes.withUnsafeBufferPointer { ownerBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp -> PlatformWalletFFIResult in
                            documentSchemasJSON.withCString { docsPtr in
                                Self.withOptionalCString(tokenSchemasJSON) { tokensPtr in
                                    Self.withOptionalCString(groupsJSON) { groupsPtr in
                                        Self.withOptionalCString(keywordsJSON) { keywordsPtr in
                                            Self.withOptionalCString(description) { descriptionPtr in
                                                Self.withOptionalCString(contractConfigJSON) { configPtr in
                                                    contractIdBytes.withUnsafeMutableBufferPointer { outBp in
                                                        platform_wallet_update_data_contract_with_signer_with_wait_result(
                                                            handle,
                                                            ownerBp.baseAddress!,
                                                            contractBp.baseAddress!,
                                                            docsPtr,
                                                            tokensPtr,
                                                            groupsPtr,
                                                            keywordsPtr,
                                                            descriptionPtr,
                                                            configPtr,
                                                            expectedVersion,
                                                            signerHandle,
                                                            outBp.baseAddress!,
                                                            waitResultOut
                                                        )
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }, value: {
                Data(contractIdBytes)
            })
        }.value
    }

    /// Report what `updateDataContract`, called with the same
    /// arguments, would change in the contract `contractId`, without
    /// signing or broadcasting anything.
    ///
    /// Routes through `IdentityWallet::preview_data_contract_update`
    /// (via `platform_wallet_preview_data_contract_update`): the
    /// wallet fetches the live contract, checks that
    /// `ownerIdentityId` owns it, merges the supplied sections onto
    /// it and builds the updated contract as the update does, then
    /// compares the two. It consumes no nonce. JSON that does not
    /// parse or a schema the contract parser rejects is the same
    /// error the update would give.
    ///
    /// The preview says what changes, not whether Platform accepts
    /// the update: the network checks the contract update rules when
    /// the update is broadcast. `hasChanges` is computed by Rust.
    public func previewDataContractUpdate(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentSchemasJSON: String,
        tokenSchemasJSON: String? = nil,
        groupsJSON: String? = nil,
        keywordsJSON: String? = nil,
        description: String? = nil,
        contractConfigJSON: String? = nil
    ) async throws -> DataContractUpdatePreview {
        try Self.requireDataContractUpdateIdentifiers(
            ownerIdentityId: ownerIdentityId,
            contractId: contractId
        )
        try Self.requireNoNULInDataContractUpdateArguments(
            documentSchemasJSON: documentSchemasJSON,
            tokenSchemasJSON: tokenSchemasJSON,
            groupsJSON: groupsJSON,
            keywordsJSON: keywordsJSON,
            description: description,
            contractConfigJSON: contractConfigJSON
        )
        let handle = self.handle
        let ownerBytes: [UInt8] = try ownerIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let contractBytes: [UInt8] = try contractId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        return try await Task.detached(priority: .userInitiated) { [self] in
            // Receives an owned JSON C string on success; freed with
            // `platform_wallet_string_free` on every path.
            var previewJsonPtr: UnsafeMutablePointer<CChar>? = nil
            defer { if let p = previewJsonPtr { platform_wallet_string_free(p) } }

            // Pin the wallet (whose deinit destroys the handle) and every
            // borrowed payload across the FFI call. Rust dereferences the
            // C-string pointers synchronously inside `block_on_worker`,
            // so the `withCString` scopes are long enough.
            let result = withExtendedLifetime(self) {
                ownerBytes.withUnsafeBufferPointer { ownerBp -> PlatformWalletFFIResult in
                    contractBytes.withUnsafeBufferPointer { contractBp -> PlatformWalletFFIResult in
                        documentSchemasJSON.withCString { docsPtr in
                            Self.withOptionalCString(tokenSchemasJSON) { tokensPtr in
                                Self.withOptionalCString(groupsJSON) { groupsPtr in
                                    Self.withOptionalCString(keywordsJSON) { keywordsPtr in
                                        Self.withOptionalCString(description) { descriptionPtr in
                                            Self.withOptionalCString(contractConfigJSON) { configPtr in
                                                platform_wallet_preview_data_contract_update(
                                                    handle,
                                                    ownerBp.baseAddress!,
                                                    contractBp.baseAddress!,
                                                    docsPtr,
                                                    tokensPtr,
                                                    groupsPtr,
                                                    keywordsPtr,
                                                    descriptionPtr,
                                                    configPtr,
                                                    &previewJsonPtr
                                                )
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            try result.check()
            // On success the Rust side always writes the JSON; a null
            // pointer is an FFI contract violation.
            guard let jsonPtr = previewJsonPtr else {
                throw PlatformWalletError.walletOperation(
                    "preview_data_contract_update returned no preview JSON"
                )
            }
            return try DataContractUpdatePreview.decode(fromJSON: String(cString: jsonPtr))
        }.value
    }

    /// Refuse an identifier argument of `updateDataContract` or
    /// `previewDataContractUpdate` that is not 32 bytes, with a
    /// `PlatformWalletError.invalidParameter` naming the argument, before
    /// any other work. `withFFIBytes` would refuse it too, but without the
    /// name. Checks only that the ids can cross the boundary, as
    /// `refreshIdentityBalance` does.
    static func requireDataContractUpdateIdentifiers(
        ownerIdentityId: Identifier,
        contractId: Identifier
    ) throws {
        guard ownerIdentityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "ownerIdentityId must be 32 bytes, got \(ownerIdentityId.count)"
            )
        }
        guard contractId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "contractId must be 32 bytes, got \(contractId.count)"
            )
        }
    }

    /// Refuse a string argument of `updateDataContract` or
    /// `previewDataContractUpdate` that holds a NUL. `withCString` hands
    /// Rust a C string that ends at the first NUL, so Rust would preview or
    /// update with a prefix of the argument. Throws
    /// `PlatformWalletError.invalidParameter` naming the first such
    /// argument. Checks only that the strings can cross the boundary; what
    /// they say is the wallet's and Platform's to judge.
    static func requireNoNULInDataContractUpdateArguments(
        documentSchemasJSON: String,
        tokenSchemasJSON: String?,
        groupsJSON: String?,
        keywordsJSON: String?,
        description: String?,
        contractConfigJSON: String?
    ) throws {
        let arguments: [(name: String, value: String?)] = [
            ("documentSchemasJSON", documentSchemasJSON),
            ("tokenSchemasJSON", tokenSchemasJSON),
            ("groupsJSON", groupsJSON),
            ("keywordsJSON", keywordsJSON),
            ("description", description),
            ("contractConfigJSON", contractConfigJSON)
        ]
        for argument in arguments {
            if let value = argument.value {
                try KeyDerivation.requireNoNUL(value, argument.name)
            }
        }
    }

    /// Create + broadcast a new revision-1 document on `contractId`'s
    /// `documentType`, owned by `ownerIdentityId`. Returns the 32-byte
    /// document id and the confirmed document's canonical query-side
    /// JSON once Platform confirms the transition.
    ///
    /// The returned JSON is DPP's canonical representation of the
    /// confirmed document — the same bytes a DOC-01 list query
    /// (`dash_sdk_document_search`) returns: `$formatVersion` present,
    /// `$id`/`$ownerId` as base58 strings, binary properties as base64,
    /// and unset system fields as `null`. Callers persist this verbatim
    /// so the local cache matches the on-chain document rather than the
    /// user's raw form input. (A single-document `documentGet` fetch
    /// uses a different, per-field shape.)
    ///
    /// Routes through `IdentityWallet::create_document_with_signer`
    /// (via `platform_wallet_create_document_with_signer`), the
    /// production document-create path. The Rust side fetches the
    /// on-chain contract, builds the document from `propertiesJSON`,
    /// selects an AUTHENTICATION + ECDSA key whose security level
    /// satisfies the document type's requirement, broadcasts on the
    /// platform-wallet 8 MB worker stack, and waits for confirmation.
    /// This deliberately does NOT use the rs-sdk-ffi test-signer
    /// builder path (`dash_sdk_document_create` /
    /// `dash_sdk_document_put_to_platform_and_wait`): per
    /// `swift-sdk/CLAUDE.md`, the state-transition flow lives in the
    /// `platform-wallet` library and the signing key never crosses
    /// into Swift logic.
    ///
    /// `propertiesJSON` is a JSON object keyed by property name.
    /// Byte-array fields must be encoded as hex strings and identifier
    /// fields as base58 strings (the Rust schema-driven sanitize step
    /// converts them to native bytes / identifiers). Pass `"{}"` for a
    /// document type with no required properties.
    ///
    /// `maxContestFund` is the most, in credits, the owner pays into the
    /// contest a contested document joins, and the owner must hold it;
    /// `nil` states the current fund to join, read just before signing. A
    /// document that joins no contest ignores it.
    ///
    /// `actionFeeAgreement` is what the owner agrees to pay in action fees,
    /// from `SDK.documentActionFeeQuote(serializedContract:documentType:action:feeMultiplier:)`
    /// over the contract the user was shown. `nil` agrees to nothing, and
    /// Platform then refuses the write where the document type charges for it
    /// (see ``DocumentActionFeeAgreement``).
    ///
    /// Lifetime contract: the `signer` instance MUST stay alive for the
    /// duration of the synchronous FFI call inside this async wrapper
    /// (Rust holds a `passUnretained` ctx pointer to the underlying
    /// `KeychainSigner`). The wrapper pins it with
    /// `withExtendedLifetime(signer)` around the full marshalling chain —
    /// a bare `_ = signer` is unreliable (the optimizer may elide it).
    public func createDocument(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        propertiesJSON: String,
        signer: KeychainSigner,
        maxContestFund: UInt64? = nil,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> (Identifier, String) {
        try await createDocument(
            ownerIdentityId: ownerIdentityId, contractId: contractId, documentType: documentType,
            propertiesJSON: propertiesJSON, signer: signer, maxContestFund: maxContestFund,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .discard
        ).value
    }

    /// ``createDocument(ownerIdentityId:contractId:documentType:propertiesJSON:signer:maxContestFund:actionFeeAgreement:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the
    /// document's id and canonical JSON. Refuses, fails and succeeds exactly
    /// as the plain call does.
    public func createDocumentWithWaitResult(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        propertiesJSON: String,
        signer: KeychainSigner,
        maxContestFund: UInt64? = nil,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> WalletWriteResult<(Identifier, String)> {
        let (value, evidence) = try await createDocument(
            ownerIdentityId: ownerIdentityId, contractId: contractId, documentType: documentType,
            propertiesJSON: propertiesJSON, signer: signer, maxContestFund: maxContestFund,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func createDocument<Evidence>(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        propertiesJSON: String,
        signer: KeychainSigner,
        maxContestFund: UInt64?,
        actionFeeAgreement: DocumentActionFeeAgreement?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: (Identifier, String), evidence: Evidence) {
        let handle = self.handle
        let signerHandle = signer.handle
        // `0` asks the Rust side for the current fund to join.
        let contestFund = maxContestFund ?? 0
        let ownerBytes: [UInt8] = try ownerIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let contractBytes: [UInt8] = try contractId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        return try await Task.detached(priority: .userInitiated) {
            [self] () -> (value: (Identifier, String), evidence: Evidence) in
            // Pin every borrowed payload across the FFI call: the
            // owner-id + contract-id bytes, the document-type name,
            // and the properties JSON. Rust dereferences the
            // C-string pointers synchronously inside
            // `block_on_worker`, so the `withCString` scopes here are
            // sufficient — the pointers don't need to outlive the
            // call.
            var documentIdBytes = [UInt8](repeating: 0, count: 32)
            // Receives an owned canonical-document JSON C string on
            // success; freed on every path by the `defer` below.
            var documentJsonPtr: UnsafeMutablePointer<CChar>? = nil
            defer { if let p = documentJsonPtr { platform_wallet_string_free(p) } }

            // Pin `signer` for the whole FFI call. A bare `_ = signer` is
            // unreliable folklore — the optimizer may elide it in -O and
            // release the signer before Rust dereferences `signerHandle`
            // (especially in a detached task), causing a use-after-free.
            // `withExtendedLifetime` guarantees it, matching the other
            // `*_with_signer` wrappers in this file.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    ownerBytes.withUnsafeBufferPointer { ownerBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp -> PlatformWalletFFIResult in
                            documentType.withCString { typePtr in
                                propertiesJSON.withCString { propsPtr in
                                    documentIdBytes.withUnsafeMutableBufferPointer { outBp in
                                        actionFeeAgreement.withFFIPointer { agreementPtr -> PlatformWalletFFIResult in
                                            platform_wallet_create_document_with_signer_with_wait_result(
                                                handle,
                                                ownerBp.baseAddress!,
                                                contractBp.baseAddress!,
                                                typePtr,
                                                propsPtr,
                                                contestFund,
                                                agreementPtr,
                                                signerHandle,
                                                outBp.baseAddress!,
                                                &documentJsonPtr,
                                                waitResultOut
                                            )
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }, value: {
                // On a successful broadcast the Rust side always writes the
                // canonical JSON; a null pointer here is an FFI/ABI contract
                // violation. Fail loudly rather than persist an empty body as
                // if it were the canonical document.
                guard let jsonPtr = documentJsonPtr else {
                    throw PlatformWalletError.walletOperation(
                        "create_document_with_signer returned no canonical document JSON",
                        payment: .handbackFailure
                    )
                }
                let canonicalJSON = String(cString: jsonPtr)
                return (Data(documentIdBytes), canonicalJSON)
            })
        }.value
    }

    /// Replace + broadcast `documentId`'s properties on `contractId`'s
    /// `documentType`, signed as `ownerIdentityId`: the document's owner
    /// or, on a type with permissions, an identity of the wallet the
    /// type's rules may grant the replace. Returns the 32-byte document
    /// id and the proved document's canonical query-side JSON (now at the
    /// bumped revision). On a type with permissions the proof shows the
    /// resulting document, not that this submission executed: another
    /// identity's write may leave the same document.
    ///
    /// Sibling to `createDocument`. Routes through
    /// `IdentityWallet::replace_document_with_signer` (via
    /// `platform_wallet_document_replace`): the Rust side fetches the
    /// current document, applies `propertiesJSON` (the full replacement
    /// property object, same hex/base58 encoding rules as create),
    /// bumps the revision, selects the signing identity's AUTHENTICATION
    /// key that the document type's security level requires and `signer`
    /// can sign with, broadcasts on the platform-wallet 8 MB worker stack,
    /// and waits for confirmation. No key is chosen in Swift, so an
    /// identity restored from its wallet mnemonic (whose private keys
    /// the `KeychainSigner` derives on demand) signs too.
    /// Callers persist the returned JSON verbatim so the local cache
    /// matches the on-chain document.
    ///
    /// Lifetime contract: identical to `createDocument` — the `signer`
    /// is pinned with `withExtendedLifetime` across the synchronous FFI
    /// call (Rust holds a `passUnretained` ctx pointer to the
    /// underlying `KeychainSigner`).
    ///
    /// `actionFeeAgreement` is what the signing identity agrees to pay for
    /// the replace, as `createDocument` takes it.
    public func replaceDocument(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        propertiesJSON: String,
        signer: KeychainSigner,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> (Identifier, String) {
        try await replaceDocument(
            ownerIdentityId: ownerIdentityId, contractId: contractId, documentType: documentType,
            documentId: documentId, propertiesJSON: propertiesJSON, signer: signer,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .discard
        ).value
    }

    /// ``replaceDocument(ownerIdentityId:contractId:documentType:documentId:propertiesJSON:signer:actionFeeAgreement:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the
    /// document's id and canonical JSON. Refuses, fails and succeeds exactly
    /// as the plain call does.
    public func replaceDocumentWithWaitResult(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        propertiesJSON: String,
        signer: KeychainSigner,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> WalletWriteResult<(Identifier, String)> {
        let (value, evidence) = try await replaceDocument(
            ownerIdentityId: ownerIdentityId, contractId: contractId, documentType: documentType,
            documentId: documentId, propertiesJSON: propertiesJSON, signer: signer,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func replaceDocument<Evidence>(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        propertiesJSON: String,
        signer: KeychainSigner,
        actionFeeAgreement: DocumentActionFeeAgreement?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: (Identifier, String), evidence: Evidence) {
        let handle = self.handle
        let signerHandle = signer.handle
        let ownerBytes: [UInt8] = try ownerIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let contractBytes: [UInt8] = try contractId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let documentBytes: [UInt8] = try documentId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        return try await Task.detached(priority: .userInitiated) {
            [self] () -> (value: (Identifier, String), evidence: Evidence) in
            var documentIdBytes = [UInt8](repeating: 0, count: 32)
            var documentJsonPtr: UnsafeMutablePointer<CChar>? = nil
            defer { if let p = documentJsonPtr { platform_wallet_string_free(p) } }

            // Pin `signer` for the whole FFI call (see `createDocument`
            // for why a bare `_ = signer` is unreliable under -O).
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    ownerBytes.withUnsafeBufferPointer { ownerBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp -> PlatformWalletFFIResult in
                            documentType.withCString { typePtr in
                                documentBytes.withUnsafeBufferPointer { docBp -> PlatformWalletFFIResult in
                                    propertiesJSON.withCString { propsPtr in
                                        documentIdBytes.withUnsafeMutableBufferPointer { outBp in
                                            actionFeeAgreement.withFFIPointer { agreementPtr -> PlatformWalletFFIResult in
                                                platform_wallet_document_replace_with_wait_result(
                                                    handle,
                                                    ownerBp.baseAddress!,
                                                    contractBp.baseAddress!,
                                                    typePtr,
                                                    docBp.baseAddress!,
                                                    propsPtr,
                                                    agreementPtr,
                                                    signerHandle,
                                                    outBp.baseAddress!,
                                                    &documentJsonPtr,
                                                    waitResultOut
                                                )
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }, value: {
                guard let jsonPtr = documentJsonPtr else {
                    throw PlatformWalletError.walletOperation(
                        "document_replace returned no canonical document JSON",
                        payment: .handbackFailure
                    )
                }
                let canonicalJSON = String(cString: jsonPtr)
                return (Data(documentIdBytes), canonicalJSON)
            })
        }.value
    }

    /// Delete + broadcast `documentId` on `contractId`'s `documentType`,
    /// owned by `ownerIdentityId`. Returns the deleted document's
    /// 32-byte id once Platform confirms the transition. Rust selects
    /// the owner's AUTHENTICATION key that the document type's security
    /// level requires and `signer` can sign with.
    ///
    /// Sibling to `createDocument`. Routes through
    /// `IdentityWallet::delete_document_with_signer` (via
    /// `platform_wallet_document_delete`). Delete returns no document
    /// body, so there is no canonical JSON — callers remove the local
    /// `PersistentDocument` row by id.
    ///
    /// `actionFeeAgreement` is what the owner agrees to pay for
    /// the delete, as `createDocument` takes it.
    public func deleteDocument(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        signer: KeychainSigner,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> Identifier {
        try await deleteDocument(
            ownerIdentityId: ownerIdentityId, contractId: contractId, documentType: documentType,
            documentId: documentId, signer: signer,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .discard
        ).value
    }

    /// ``deleteDocument(ownerIdentityId:contractId:documentType:documentId:signer:actionFeeAgreement:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the
    /// deleted document's id. Refuses, fails and succeeds exactly as the
    /// plain call does.
    public func deleteDocumentWithWaitResult(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        signer: KeychainSigner,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> WalletWriteResult<Identifier> {
        let (value, evidence) = try await deleteDocument(
            ownerIdentityId: ownerIdentityId, contractId: contractId, documentType: documentType,
            documentId: documentId, signer: signer,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func deleteDocument<Evidence>(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        signer: KeychainSigner,
        actionFeeAgreement: DocumentActionFeeAgreement?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: Identifier, evidence: Evidence) {
        let handle = self.handle
        let signerHandle = signer.handle
        let ownerBytes: [UInt8] = try ownerIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let contractBytes: [UInt8] = try contractId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let documentBytes: [UInt8] = try documentId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        return try await Task.detached(priority: .userInitiated) {
            [self] () -> (value: Identifier, evidence: Evidence) in
            var documentIdBytes = [UInt8](repeating: 0, count: 32)

            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    ownerBytes.withUnsafeBufferPointer { ownerBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp -> PlatformWalletFFIResult in
                            documentType.withCString { typePtr in
                                documentBytes.withUnsafeBufferPointer { docBp -> PlatformWalletFFIResult in
                                    documentIdBytes.withUnsafeMutableBufferPointer { outBp in
                                        actionFeeAgreement.withFFIPointer { agreementPtr -> PlatformWalletFFIResult in
                                            platform_wallet_document_delete_with_wait_result(
                                                handle,
                                                ownerBp.baseAddress!,
                                                contractBp.baseAddress!,
                                                typePtr,
                                                docBp.baseAddress!,
                                                agreementPtr,
                                                signerHandle,
                                                outBp.baseAddress!,
                                                waitResultOut
                                            )
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }, value: {
                Data(documentIdBytes)
            })
        }.value
    }

    /// Delete + broadcast a document by its values. Returns the deleted
    /// document's 32-byte id once Platform confirms the transition. Rust
    /// selects the owner's AUTHENTICATION key that the document type's
    /// security level requires and `signer` can sign with.
    ///
    /// The delete an `indexOnly` document type needs: it keeps no document
    /// row, so the transition carries the values that identify its entries
    /// and `deleteDocument(...)` (ids only) is refused for it. Any other
    /// document type is refused here before anything is signed.
    /// Take `documentId` from the document as a search returns it (its
    /// `$id`), not from `createDocument`'s result, which can differ:
    /// Platform identifies the entries by their values and does not match
    /// `documentId` against them. `propertiesJSON` is the document's own
    /// properties as it was created with them, in `createDocument`'s
    /// format. A type whose entries commit to `$createdAt` also needs that
    /// timestamp as a `"$createdAt"` number of milliseconds in the same
    /// object; no other `$` field and no property the type does not declare
    /// is accepted. A refusal before anything is signed has delivery
    /// `.notSent`; only a failure from signing onward can be `.maybeSent`.
    /// Routes through
    /// `IdentityWallet::delete_document_by_values_with_signer` (via
    /// `platform_wallet_document_delete_by_values`).
    ///
    /// `actionFeeAgreement` is what the owner agrees to pay for
    /// the delete, as `createDocument` takes it.
    public func deleteDocument(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        propertiesJSON: String,
        signer: KeychainSigner,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> Identifier {
        try await deleteDocument(
            ownerIdentityId: ownerIdentityId, contractId: contractId, documentType: documentType,
            documentId: documentId, propertiesJSON: propertiesJSON, signer: signer,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .discard
        ).value
    }

    /// ``deleteDocument(ownerIdentityId:contractId:documentType:documentId:propertiesJSON:signer:actionFeeAgreement:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the
    /// deleted document's id. Refuses, fails and succeeds exactly as the
    /// plain call does.
    public func deleteDocumentWithWaitResult(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        propertiesJSON: String,
        signer: KeychainSigner,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> WalletWriteResult<Identifier> {
        let (value, evidence) = try await deleteDocument(
            ownerIdentityId: ownerIdentityId, contractId: contractId, documentType: documentType,
            documentId: documentId, propertiesJSON: propertiesJSON, signer: signer,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func deleteDocument<Evidence>(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        propertiesJSON: String,
        signer: KeychainSigner,
        actionFeeAgreement: DocumentActionFeeAgreement?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: Identifier, evidence: Evidence) {
        let handle = self.handle
        let signerHandle = signer.handle
        let ownerBytes: [UInt8] = try ownerIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let contractBytes: [UInt8] = try contractId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let documentBytes: [UInt8] = try documentId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        return try await Task.detached(priority: .userInitiated) {
            [self] () -> (value: Identifier, evidence: Evidence) in
            var documentIdBytes = [UInt8](repeating: 0, count: 32)

            // The wallet too: its `deinit` destroys the handle the call uses.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    ownerBytes.withUnsafeBufferPointer { ownerBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp -> PlatformWalletFFIResult in
                            documentType.withCString { typePtr in
                                documentBytes.withUnsafeBufferPointer { docBp -> PlatformWalletFFIResult in
                                    propertiesJSON.withCString { propsPtr in
                                        documentIdBytes.withUnsafeMutableBufferPointer { outBp in
                                            actionFeeAgreement.withFFIPointer { agreementPtr -> PlatformWalletFFIResult in
                                                platform_wallet_document_delete_by_values_with_wait_result(
                                                    handle,
                                                    ownerBp.baseAddress!,
                                                    contractBp.baseAddress!,
                                                    typePtr,
                                                    docBp.baseAddress!,
                                                    propsPtr,
                                                    agreementPtr,
                                                    signerHandle,
                                                    outBp.baseAddress!,
                                                    waitResultOut
                                                )
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }, value: {
                Data(documentIdBytes)
            })
        }.value
    }

    /// Rust owns eligibility, key selection, one submission and lifecycle observations.
    public func eraseDocumentAndObserve(
        submittingIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        signer: KeychainSigner
    ) async throws -> DocumentEraseOutcome {
        try await eraseDocumentAndObserve(
            submittingIdentityId: submittingIdentityId, contractId: contractId,
            documentType: documentType, documentId: documentId, signer: signer,
            waitEvidence: .discard
        ).value
    }

    /// ``eraseDocumentAndObserve(submittingIdentityId:contractId:documentType:documentId:signer:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the
    /// outcome. An erase that submitted nothing has evidence with no steps.
    /// Refuses, fails and succeeds exactly as the plain call does.
    public func eraseDocumentAndObserveWithWaitResult(
        submittingIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<DocumentEraseOutcome> {
        let (value, evidence) = try await eraseDocumentAndObserve(
            submittingIdentityId: submittingIdentityId, contractId: contractId,
            documentType: documentType, documentId: documentId, signer: signer,
            waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func eraseDocumentAndObserve<Evidence>(
        submittingIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: DocumentEraseOutcome, evidence: Evidence) {
        guard submittingIdentityId.count == 32, contractId.count == 32, documentId.count == 32 else {
            throw PlatformWalletError.invalidParameter("Identifiers must be 32 bytes")
        }
        return try await Task.detached(priority: .userInitiated) {
            [self] () -> (value: DocumentEraseOutcome, evidence: Evidence) in
            var output = DocumentEraseOutcomeFFI()
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    submittingIdentityId.withUnsafeBytes { owner in
                        contractId.withUnsafeBytes { contract in
                            documentType.withCString { type in
                                documentId.withUnsafeBytes { document in
                                    platform_wallet_document_erase_and_observe_with_wait_result(
                                        self.handle,
                                        owner.bindMemory(to: UInt8.self).baseAddress!,
                                        contract.bindMemory(to: UInt8.self).baseAddress!,
                                        type,
                                        document.bindMemory(to: UInt8.self).baseAddress!,
                                        signer.handle,
                                        &output,
                                        waitResultOut
                                    )
                                }
                            }
                        }
                    }
                }
            }, value: {
                return try DocumentEraseOutcome(ffi: output)
            })
        }.value
    }

    /// Transfer + broadcast `documentId` on `contractId`'s
    /// `documentType` to `recipientId`, signed as `ownerIdentityId`: the
    /// document's owner or, on a type with permissions, an identity of the
    /// wallet the type's rules may grant the transfer. Returns the 32-byte
    /// document id and the proved document's canonical JSON (now
    /// reflecting the new owner). On a type with permissions the proof
    /// shows the resulting document, not that this submission executed:
    /// another identity's write may leave the same document. Rust selects
    /// the signing identity's AUTHENTICATION key that the document type's
    /// security level requires and `signer` can sign with.
    ///
    /// Sibling to `createDocument`. Routes through
    /// `IdentityWallet::transfer_document_with_signer` (via
    /// `platform_wallet_document_transfer`). Only valid for a document
    /// type whose schema marks it `transferable`; the caller gates the
    /// action against that flag.
    ///
    /// `actionFeeAgreement` is what the signing identity agrees to pay for
    /// the transfer, as `createDocument` takes it.
    public func transferDocument(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        recipientId: Identifier,
        signer: KeychainSigner,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> (Identifier, String) {
        try await transferDocument(
            ownerIdentityId: ownerIdentityId, contractId: contractId, documentType: documentType,
            documentId: documentId, recipientId: recipientId, signer: signer,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .discard
        ).value
    }

    /// ``transferDocument(ownerIdentityId:contractId:documentType:documentId:recipientId:signer:actionFeeAgreement:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the
    /// document's id and canonical JSON. Refuses, fails and succeeds exactly
    /// as the plain call does.
    public func transferDocumentWithWaitResult(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        recipientId: Identifier,
        signer: KeychainSigner,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> WalletWriteResult<(Identifier, String)> {
        let (value, evidence) = try await transferDocument(
            ownerIdentityId: ownerIdentityId, contractId: contractId, documentType: documentType,
            documentId: documentId, recipientId: recipientId, signer: signer,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func transferDocument<Evidence>(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        recipientId: Identifier,
        signer: KeychainSigner,
        actionFeeAgreement: DocumentActionFeeAgreement?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: (Identifier, String), evidence: Evidence) {
        let handle = self.handle
        let signerHandle = signer.handle
        let ownerBytes: [UInt8] = try ownerIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let contractBytes: [UInt8] = try contractId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let documentBytes: [UInt8] = try documentId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let recipientBytes: [UInt8] = try recipientId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        return try await Task.detached(priority: .userInitiated) {
            [self] () -> (value: (Identifier, String), evidence: Evidence) in
            var documentIdBytes = [UInt8](repeating: 0, count: 32)
            var documentJsonPtr: UnsafeMutablePointer<CChar>? = nil
            defer { if let p = documentJsonPtr { platform_wallet_string_free(p) } }

            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    ownerBytes.withUnsafeBufferPointer { ownerBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp -> PlatformWalletFFIResult in
                            documentType.withCString { typePtr in
                                documentBytes.withUnsafeBufferPointer { docBp -> PlatformWalletFFIResult in
                                    recipientBytes.withUnsafeBufferPointer { recipBp -> PlatformWalletFFIResult in
                                        documentIdBytes.withUnsafeMutableBufferPointer { outBp in
                                            actionFeeAgreement.withFFIPointer { agreementPtr -> PlatformWalletFFIResult in
                                                platform_wallet_document_transfer_with_wait_result(
                                                    handle,
                                                    ownerBp.baseAddress!,
                                                    contractBp.baseAddress!,
                                                    typePtr,
                                                    docBp.baseAddress!,
                                                    recipBp.baseAddress!,
                                                    agreementPtr,
                                                    signerHandle,
                                                    outBp.baseAddress!,
                                                    &documentJsonPtr,
                                                    waitResultOut
                                                )
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }, value: {
                guard let jsonPtr = documentJsonPtr else {
                    throw PlatformWalletError.walletOperation(
                        "document_transfer returned no canonical document JSON",
                        payment: .handbackFailure
                    )
                }
                let canonicalJSON = String(cString: jsonPtr)
                return (Data(documentIdBytes), canonicalJSON)
            })
        }.value
    }

    /// Set (update) the trade price of `documentId` on `contractId`'s
    /// `documentType` to `price` credits, signed as `ownerIdentityId`:
    /// the document's owner or, on a type with permissions, an identity
    /// of the wallet the type's rules may grant the price update. Returns
    /// the 32-byte document id and the proved document's canonical JSON
    /// (now carrying `$price`). On a type with permissions the proof shows
    /// the resulting document, not that this submission executed: another
    /// identity's write may leave the same document. Rust selects the
    /// signing identity's AUTHENTICATION key that the document type's
    /// security level requires and `signer` can sign with.
    ///
    /// Sibling to `createDocument`. Routes through
    /// `IdentityWallet::set_document_price_with_signer` (via
    /// `platform_wallet_document_set_price`). Only valid for a document
    /// type whose schema enables a trade mode; the caller gates the
    /// action against that flag.
    ///
    /// `actionFeeAgreement` is what the signing identity agrees to pay for
    /// the price update, as `createDocument` takes it.
    public func setDocumentPrice(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        price: UInt64,
        signer: KeychainSigner,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> (Identifier, String) {
        try await setDocumentPrice(
            ownerIdentityId: ownerIdentityId, contractId: contractId, documentType: documentType,
            documentId: documentId, price: price, signer: signer,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .discard
        ).value
    }

    /// ``setDocumentPrice(ownerIdentityId:contractId:documentType:documentId:price:signer:actionFeeAgreement:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the
    /// document's id and canonical JSON. Refuses, fails and succeeds exactly
    /// as the plain call does.
    public func setDocumentPriceWithWaitResult(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        price: UInt64,
        signer: KeychainSigner,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> WalletWriteResult<(Identifier, String)> {
        let (value, evidence) = try await setDocumentPrice(
            ownerIdentityId: ownerIdentityId, contractId: contractId, documentType: documentType,
            documentId: documentId, price: price, signer: signer,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func setDocumentPrice<Evidence>(
        ownerIdentityId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        price: UInt64,
        signer: KeychainSigner,
        actionFeeAgreement: DocumentActionFeeAgreement?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: (Identifier, String), evidence: Evidence) {
        let handle = self.handle
        let signerHandle = signer.handle
        let ownerBytes: [UInt8] = try ownerIdentityId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let contractBytes: [UInt8] = try contractId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let documentBytes: [UInt8] = try documentId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        return try await Task.detached(priority: .userInitiated) {
            [self] () -> (value: (Identifier, String), evidence: Evidence) in
            var documentIdBytes = [UInt8](repeating: 0, count: 32)
            var documentJsonPtr: UnsafeMutablePointer<CChar>? = nil
            defer { if let p = documentJsonPtr { platform_wallet_string_free(p) } }

            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    ownerBytes.withUnsafeBufferPointer { ownerBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp -> PlatformWalletFFIResult in
                            documentType.withCString { typePtr in
                                documentBytes.withUnsafeBufferPointer { docBp -> PlatformWalletFFIResult in
                                    documentIdBytes.withUnsafeMutableBufferPointer { outBp in
                                        actionFeeAgreement.withFFIPointer { agreementPtr -> PlatformWalletFFIResult in
                                            platform_wallet_document_set_price_with_wait_result(
                                                handle,
                                                ownerBp.baseAddress!,
                                                contractBp.baseAddress!,
                                                typePtr,
                                                docBp.baseAddress!,
                                                price,
                                                agreementPtr,
                                                signerHandle,
                                                outBp.baseAddress!,
                                                &documentJsonPtr,
                                                waitResultOut
                                            )
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }, value: {
                guard let jsonPtr = documentJsonPtr else {
                    throw PlatformWalletError.walletOperation(
                        "document_set_price returned no canonical document JSON",
                        payment: .handbackFailure
                    )
                }
                let canonicalJSON = String(cString: jsonPtr)
                return (Data(documentIdBytes), canonicalJSON)
            })
        }.value
    }

    /// Purchase + broadcast for-sale `documentId` on `contractId`'s
    /// `documentType` for `price` credits, with `purchaserId` as the
    /// buyer (and new owner). Returns the 32-byte document id and the
    /// confirmed document's canonical JSON (now owned by the purchaser)
    /// once Platform confirms the transition. Rust selects the
    /// purchaser's AUTHENTICATION key that the document type's security
    /// level requires and `signer` can sign with.
    ///
    /// Sibling to `createDocument`. Routes through
    /// `IdentityWallet::purchase_document_with_signer` (via
    /// `platform_wallet_document_purchase`). Consensus rejects a
    /// purchase where the buyer is the current owner — the caller's UI
    /// gates against that self-buy case.
    ///
    /// `actionFeeAgreement` is what the purchaser agrees to pay for
    /// the purchase, as `createDocument` takes it.
    public func purchaseDocument(
        purchaserId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        price: UInt64,
        signer: KeychainSigner,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> (Identifier, String) {
        try await purchaseDocument(
            purchaserId: purchaserId, contractId: contractId, documentType: documentType,
            documentId: documentId, price: price, signer: signer,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .discard
        ).value
    }

    /// ``purchaseDocument(purchaserId:contractId:documentType:documentId:price:signer:actionFeeAgreement:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the
    /// document's id and canonical JSON. Refuses, fails and succeeds exactly
    /// as the plain call does.
    public func purchaseDocumentWithWaitResult(
        purchaserId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        price: UInt64,
        signer: KeychainSigner,
        actionFeeAgreement: DocumentActionFeeAgreement? = nil
    ) async throws -> WalletWriteResult<(Identifier, String)> {
        let (value, evidence) = try await purchaseDocument(
            purchaserId: purchaserId, contractId: contractId, documentType: documentType,
            documentId: documentId, price: price, signer: signer,
            actionFeeAgreement: actionFeeAgreement, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func purchaseDocument<Evidence>(
        purchaserId: Identifier,
        contractId: Identifier,
        documentType: String,
        documentId: Identifier,
        price: UInt64,
        signer: KeychainSigner,
        actionFeeAgreement: DocumentActionFeeAgreement?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: (Identifier, String), evidence: Evidence) {
        let handle = self.handle
        let signerHandle = signer.handle
        let purchaserBytes: [UInt8] = try purchaserId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let contractBytes: [UInt8] = try contractId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        let documentBytes: [UInt8] = try documentId.withFFIBytes { ptr in
            Array(UnsafeBufferPointer(start: ptr, count: 32))
        }
        return try await Task.detached(priority: .userInitiated) {
            [self] () -> (value: (Identifier, String), evidence: Evidence) in
            var documentIdBytes = [UInt8](repeating: 0, count: 32)
            var documentJsonPtr: UnsafeMutablePointer<CChar>? = nil
            defer { if let p = documentJsonPtr { platform_wallet_string_free(p) } }

            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    purchaserBytes.withUnsafeBufferPointer { purchaserBp -> PlatformWalletFFIResult in
                        contractBytes.withUnsafeBufferPointer { contractBp -> PlatformWalletFFIResult in
                            documentType.withCString { typePtr in
                                documentBytes.withUnsafeBufferPointer { docBp -> PlatformWalletFFIResult in
                                    documentIdBytes.withUnsafeMutableBufferPointer { outBp in
                                        actionFeeAgreement.withFFIPointer { agreementPtr -> PlatformWalletFFIResult in
                                            platform_wallet_document_purchase_with_wait_result(
                                                handle,
                                                purchaserBp.baseAddress!,
                                                contractBp.baseAddress!,
                                                typePtr,
                                                docBp.baseAddress!,
                                                price,
                                                agreementPtr,
                                                signerHandle,
                                                outBp.baseAddress!,
                                                &documentJsonPtr,
                                                waitResultOut
                                            )
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }, value: {
                guard let jsonPtr = documentJsonPtr else {
                    throw PlatformWalletError.walletOperation(
                        "document_purchase returned no canonical document JSON",
                        payment: .handbackFailure
                    )
                }
                let canonicalJSON = String(cString: jsonPtr)
                return (Data(documentIdBytes), canonicalJSON)
            })
        }.value
    }

    /// Run `body` with a NUL-terminated C string for `value`, or
    /// `nil` when `value` is nil. Mirrors the `withCString`
    /// pattern but terminates the chain when the optional is
    /// absent so the FFI receives a NULL pointer.
    fileprivate static func withOptionalCString<R>(
        _ value: String?,
        _ body: (UnsafePointer<CChar>?) -> R
    ) -> R {
        if let value = value {
            return value.withCString { body($0) }
        }
        return body(nil)
    }

    /// Register a new asset-lock-funded identity using an external
    /// `KeychainSigner`. Asset-lock proof is built Rust-side from
    /// `amountDuffs` (wallet must have spendable Core UTXOs).
    ///
    /// `accountIndex` addresses the *standard* families: the asset
    /// lock POOLS the BIP44 and BIP32 accounts at that index together
    /// with every DashPay contact-receiving account (change returns
    /// to BIP44). The index does NOT restrict which DashPay receiving
    /// accounts contribute, so the caller must not present it as an
    /// account-scoped funding or privacy choice. CoinJoin funding
    /// remains drain-only and is not reachable here.
    ///
    /// Caller MUST derive `identityPubkeys` and store their private keys
    /// in the Keychain with
    /// `provisionNewIdentity(withClassicalDashPayKeys:)` (which also picks
    /// `identityIndex`) or `prePersistIdentityKeysForRegistration(identityIndex:)`
    /// BEFORE calling this, otherwise the IdentityCreate signature can't
    /// complete.
    ///
    /// An `amountDuffs` below what `identityPubkeys` need at the network's
    /// protocol version, by Rust's estimate, throws
    /// `PlatformWalletError.identityFundingBelowMinimum` (its minimum
    /// included) before any asset lock is built or funded.
    /// `newIdentityFundingMinimumCredits(includeDashPayKeys:)` gives the
    /// figure ahead of time.
    ///
    /// Throws `PlatformWalletError.unfinishedAssetLocks`, with nothing built,
    /// while any registration lock of the wallet is unfinished, whatever its
    /// slot: that registration may still execute, and then both pay. The slot
    /// at `identityIndex` is free again then. Resume the earlier lock
    /// (`unfinishedAssetLocks()` says how), or, once the user agreed to a
    /// warning that names the locks, acknowledge each
    /// (`acknowledgeUnfinishedAssetLock`), provision a slot and its keys again
    /// and call with those: a new payment. While another registration, a
    /// resume or an invitation taken back is running and was not sent yet, a
    /// call is refused after that too, with `.invalidParameter` and nothing
    /// built: call again once that one was sent or has ended.
    ///
    /// Throws `PlatformWalletError.assetLockAlreadyConsumed` once, with nothing
    /// built and the class `.notSent`, when that check finds that Platform has
    /// used an earlier registration lock: the user may be repeating a
    /// registration that went through. Its identity is in the wallet by then
    /// where it could be read. Show the message; a new payment goes ahead.
    ///
    /// A registration that was sent is a pending operation until its outcome is
    /// proved, after a restart too. Until then this throws
    /// `PlatformWalletError.pendingOperationInProgress` with nothing built or
    /// signed; `.earlierOperationExecuted` says once that an earlier one, paid by
    /// another lock, turns out to have registered its identity, and
    /// `.earlierOperationUnattributed` that nothing shows whether it did.
    ///
    /// Returns `(identityId, ManagedIdentity)` for the freshly
    /// registered identity.
    public func registerIdentityWithFunding(
        amountDuffs: UInt64,
        accountIndex: UInt32,
        identityIndex: UInt32,
        identityPubkeys: [ManagedPlatformWallet.IdentityPubkey],
        signer: KeychainSigner
    ) async throws -> (Identifier, ManagedIdentity) {
        try await registerIdentityWithFunding(
            amountDuffs: amountDuffs, accountIndex: accountIndex, identityIndex: identityIndex,
            identityPubkeys: identityPubkeys, signer: signer, waitEvidence: .discard
        ).value
    }

    /// ``registerIdentityWithFunding(amountDuffs:accountIndex:identityIndex:identityPubkeys:signer:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the
    /// new identity. Refuses, fails and succeeds exactly as the plain call
    /// does.
    ///
    /// Its step, ``WalletWriteStep/identityCreate``, holds what the wait for
    /// the identity create established. Where this call's wait returned no
    /// verified result and proved reads then showed the registration, it
    /// carries no wait and one of two reasons, by what those reads showed:
    /// ``WalletWriteAbsentWait/provedByLaterRead`` where a proved block
    /// holds this call's own transition with result code 0, and
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead`` where the reads
    /// found only its effect, an identity at the lock's id that holds a key
    /// this call signed. The second does not tell this call's registration
    /// from another one the same lock paid for. This call builds a new lock,
    /// so it never takes over an earlier attempt's registration and never
    /// carries ``WalletWriteAbsentWait/earlierResultAdopted``: only a resume
    /// of a lock does
    /// (``resumeIdentityWithAssetLockWithWaitResult(outPointTxid:outPointVout:identityIndex:identityPubkeys:signer:consumeInvitationVoucher:)``).
    public func registerIdentityWithFundingWithWaitResult(
        amountDuffs: UInt64,
        accountIndex: UInt32,
        identityIndex: UInt32,
        identityPubkeys: [ManagedPlatformWallet.IdentityPubkey],
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<(Identifier, ManagedIdentity)> {
        let (value, evidence) = try await registerIdentityWithFunding(
            amountDuffs: amountDuffs, accountIndex: accountIndex, identityIndex: identityIndex,
            identityPubkeys: identityPubkeys, signer: signer, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func registerIdentityWithFunding<Evidence>(
        amountDuffs: UInt64,
        accountIndex: UInt32,
        identityIndex: UInt32,
        identityPubkeys: [ManagedPlatformWallet.IdentityPubkey],
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: (Identifier, ManagedIdentity), evidence: Evidence) {
        guard !identityPubkeys.isEmpty else {
            throw PlatformWalletError.invalidParameter("identityPubkeys is empty")
        }
        let handle = self.handle
        let signerHandle = signer.handle
        let pubkeys = identityPubkeys
        // Create a `MnemonicResolver` owned for the lifetime of the
        // FFI call — Rust constructs a `MnemonicResolverCoreSigner`
        // from this handle to sign the asset-lock proof's
        // credit-spending signature on the IdentityCreate transition.
        // The resolver's vtable callback fetches the mnemonic from
        // Keychain, derives the priv key at the credit-output path,
        // signs the digest, and zeroes — atomic per call. No priv
        // key ever lives in Rust memory across operations. Rust reads the
        // seed through the same resolver at two more points: before the
        // lock is built, for each earlier registration lock Platform proves
        // used, to take its identity into the wallet; and once Platform
        // accepted the identity, to check the registered keys it does not
        // stamp with a derivation breadcrumb by type alone (ML_DSA_65)
        // against the seed. Both reads are inside the synchronous call
        // below, so `withExtendedLifetime` covers them.
        let coreSigner = MnemonicResolver()
        return try await Task.detached(priority: .userInitiated) {
            () -> (value: (Identifier, ManagedIdentity), evidence: Evidence) in
            var idTuple: (
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
            ) = (
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            )
            var outManagedHandle: Handle = NULL_HANDLE
            // Pin each pubkey buffer simultaneously via the existing
            // helper, then hand the assembled row array to the FFI.
            //
            // `withExtendedLifetime` is the canonical Swift idiom for
            // "keep this ARC-managed object alive across an FFI call
            // that captures a raw handle to it". `_ = signer` /
            // `_ = coreSigner` is folklore; the optimizer may elide
            // the discard in -O builds, releasing the resolver mid-
            // FFI-call → use-after-free in the vtable callback.
            let pubkeyBuffers: [Data] = pubkeys.map { $0.pubkeyBytes }
            return try waitEvidence.walletCall({ waitResultOut in
                try withExtendedLifetime((self, signer, coreSigner)) {
                    try ManagedPlatformWallet.withPubkeyFFIArray(
                        pubkeys,
                        buffers: pubkeyBuffers
                    ) { ffiRowsPtr, ffiRowsCount in
                        platform_wallet_register_identity_with_funding_signer_with_wait_result(
                            handle,
                            amountDuffs,
                            accountIndex,
                            identityIndex,
                            ffiRowsPtr,
                            UInt(ffiRowsCount),
                            signerHandle,
                            coreSigner.handle,
                            &idTuple,
                            &outManagedHandle,
                            waitResultOut
                        )
                    }
                }
            }, value: {
                // Defend against an FFI contract violation: on Success
                // `outManagedHandle` must be non-NULL. Wrapping
                // `NULL_HANDLE` would push the failure to a later, harder-
                // to-debug point (`ManagedIdentity.deinit` calling
                // `managed_identity_destroy(NULL)` or any downstream FFI
                // accessor crashing on a NULL slot).
                guard outManagedHandle != NULL_HANDLE else {
                    throw PlatformWalletError.walletOperation(
                        "FFI returned success but managed-identity handle was NULL",
                        payment: .handbackFailure
                    )
                }
                // Copy the 32-byte tuple into a Data via withUnsafeBytes.
                let identityId = Swift.withUnsafeBytes(of: idTuple) { Data($0) }
                return (identityId, ManagedIdentity(handle: outManagedHandle))
            })
        }.value
    }

    /// Resume identity registration from an existing tracked asset lock.
    ///
    /// Sibling to
    /// [`registerIdentityWithFunding(amountDuffs:identityIndex:identityPubkeys:signer:)`]:
    /// the wallet-balance variant builds a fresh asset-lock transaction;
    /// this variant picks up a lock that's already tracked (status
    /// `InstantSendLocked` / `ChainLocked`) and drives whatever stages
    /// remain. Use case is crash recovery — a prior attempt left the
    /// lock in storage but the IdentityCreate transition never landed,
    /// and the user picks the lock from the
    /// "Fund from unused Asset Lock" surface in `CreateIdentityView`.
    ///
    /// `outPointTxid` is the 32-byte raw txid (little-endian wire order,
    /// same shape as `OutPointFFI.txid` on the Rust side and what
    /// `PersistentAssetLock.outPointHex` reverses for display); the
    /// caller is responsible for decoding back from the display-order
    /// hex before passing in.
    ///
    /// Caller MUST derive `identityPubkeys` and store their private keys
    /// in the Keychain BEFORE calling this, the same precondition as
    /// `registerIdentityWithFunding`: for an ordinary registration lock with
    /// `prePersistIdentityKeysForRegistration(identityIndex:)` at the slot
    /// `PlatformWalletManager.trackedAssetLocks(for:)` gives for the lock
    /// (`registrationIndex`; provisioning picks another slot, which the lock
    /// refuses). Only an invitation reclaimed
    /// with `consumeInvitationVoucher: true` registers at a new slot, and
    /// takes `provisionNewIdentity(withClassicalDashPayKeys: false)`.
    ///
    /// Returns `(identityId, ManagedIdentity)` for the freshly
    /// registered identity. When an earlier registration paid by this lock was
    /// sent and executed, that is the identity it registered, and nothing is
    /// signed. While its outcome is not known, this throws
    /// `PlatformWalletError.pendingOperationInProgress`, unless nothing else
    /// moves that registration: then it is signed again, at its own slot and
    /// with its own keys, and its identity is returned. While another
    /// registration of the wallet is running and was not sent yet, it throws
    /// `.invalidParameter` with the lock kept.
    ///
    /// `consumeInvitationVoucher` is the explicit authorization to consume an
    /// `IdentityInvitation`-typed lock (a DashPay bearer voucher whose key is
    /// shared in the invitation link). Defaults to `false`: generic resume
    /// surfaces are refused invitation locks by the Rust funding resolver.
    /// Only the invitation reclaim flow passes `true`.
    ///
    /// A lock pays the registration of the identity slot it was built for,
    /// with the keys the wallet derives at that slot. Rust refuses, before
    /// the lock is relayed or anything is signed:
    /// - an `identityIndex` other than the tracked registration lock's
    ///   recorded registration index
    ///   (`PlatformWalletError.assetLockRegistrationSlotMismatch`, code 114,
    ///   not sent, the lock still tracked): resume it with the recorded slot.
    ///   An invitation lock reclaimed with `consumeInvitationVoucher: true`
    ///   registers at any free slot. A lock rebuilt from the chain, whose slot is not
    ///   known, takes any slot with no identity in the wallet or on Platform and
    ///   no other unfinished registration, and records it before anything is sent.
    /// - `identityPubkeys` that are not all the keys the wallet derives at
    ///   that slot for their key ids and types
    ///   (`PlatformWalletError.identityKeysNotDerivedAtSlot`, code 115, the
    ///   lock named as held while a resume can still take it on): derive the
    ///   keys at the lock's slot again and resume with them.
    ///
    /// Neither is retryable as it is. The rule lives in Rust; this wrapper
    /// checks neither. For the key check Rust asks the mnemonic resolver for
    /// the seed once, before anything is relayed or signed.
    public func resumeIdentityWithAssetLock(
        outPointTxid: Data,
        outPointVout: UInt32,
        identityIndex: UInt32,
        identityPubkeys: [ManagedPlatformWallet.IdentityPubkey],
        signer: KeychainSigner,
        consumeInvitationVoucher: Bool = false
    ) async throws -> (Identifier, ManagedIdentity) {
        try await resumeIdentityWithAssetLock(
            outPointTxid: outPointTxid, outPointVout: outPointVout, identityIndex: identityIndex,
            identityPubkeys: identityPubkeys, signer: signer,
            consumeInvitationVoucher: consumeInvitationVoucher, waitEvidence: .discard
        ).value
    }

    /// ``resumeIdentityWithAssetLock(outPointTxid:outPointVout:identityIndex:identityPubkeys:signer:consumeInvitationVoucher:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the
    /// new identity. Refuses, fails and succeeds exactly as the plain call
    /// does.
    ///
    /// Its step, ``WalletWriteStep/identityCreate``, holds what the wait for
    /// the identity create established, or the reason there is none:
    /// ``WalletWriteAbsentWait/earlierResultAdopted`` where an earlier
    /// attempt had registered the identity and this call sent nothing; and,
    /// where this call's wait returned no verified result and proved reads
    /// then showed the registration,
    /// ``WalletWriteAbsentWait/provedByLaterRead`` where a proved block
    /// holds this call's own transition with result code 0, and
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead`` where the reads
    /// found only its effect, an identity at the lock's id that holds a key
    /// this call signed. The second does not tell this call's registration
    /// from another one the same lock paid for.
    public func resumeIdentityWithAssetLockWithWaitResult(
        outPointTxid: Data,
        outPointVout: UInt32,
        identityIndex: UInt32,
        identityPubkeys: [ManagedPlatformWallet.IdentityPubkey],
        signer: KeychainSigner,
        consumeInvitationVoucher: Bool = false
    ) async throws -> WalletWriteResult<(Identifier, ManagedIdentity)> {
        let (value, evidence) = try await resumeIdentityWithAssetLock(
            outPointTxid: outPointTxid, outPointVout: outPointVout, identityIndex: identityIndex,
            identityPubkeys: identityPubkeys, signer: signer,
            consumeInvitationVoucher: consumeInvitationVoucher, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func resumeIdentityWithAssetLock<Evidence>(
        outPointTxid: Data,
        outPointVout: UInt32,
        identityIndex: UInt32,
        identityPubkeys: [ManagedPlatformWallet.IdentityPubkey],
        signer: KeychainSigner,
        consumeInvitationVoucher: Bool,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: (Identifier, ManagedIdentity), evidence: Evidence) {
        guard outPointTxid.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "outPointTxid must be exactly 32 bytes (was \(outPointTxid.count))"
            )
        }
        guard !identityPubkeys.isEmpty else {
            throw PlatformWalletError.invalidParameter("identityPubkeys is empty")
        }
        let handle = self.handle
        let signerHandle = signer.handle
        let pubkeys = identityPubkeys
        // Same `MnemonicResolver` lifetime + vtable rationale as
        // `registerIdentityWithFunding` — the credit-output private key
        // is fetched per-call from Keychain, signed, zeroed; no priv
        // key ever lives in Rust memory across operations. Rust also
        // reads the seed through it before submitting, inside the same
        // synchronous call, to check the keys against the lock's slot.
        let coreSigner = MnemonicResolver()
        return try await Task.detached(priority: .userInitiated) {
            () -> (value: (Identifier, ManagedIdentity), evidence: Evidence) in
            var idTuple: (
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
            ) = (
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            )
            var outManagedHandle: Handle = NULL_HANDLE
            var txidTuple: (
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
            ) = (
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            )
            outPointTxid.withUnsafeBytes { src in
                Swift.withUnsafeMutableBytes(of: &txidTuple) { dst in
                    dst.copyMemory(from: src)
                }
            }
            var outPoint = OutPointFFI(txid: txidTuple, vout: outPointVout)
            let pubkeyBuffers: [Data] = pubkeys.map { $0.pubkeyBytes }
            // `withExtendedLifetime` pins `signer` and `coreSigner`
            // through the closure body. The FFI call inside is
            // synchronous (Rust uses `block_on_worker` under the
            // hood), so the closure returns before the lifetime
            // wrapper exits — invariant holds. If anyone refactors
            // this to spawn an unawaited Task inside, the resolver
            // could be dropped mid-flight and Rust would see a
            // dangling pointer; keep the FFI call inline.
            return try waitEvidence.walletCall({ waitResultOut in
                try withExtendedLifetime((self, signer, coreSigner)) {
                    try ManagedPlatformWallet.withPubkeyFFIArray(
                        pubkeys,
                        buffers: pubkeyBuffers
                    ) { ffiRowsPtr, ffiRowsCount in
                        platform_wallet_resume_identity_with_existing_asset_lock_signer_with_wait_result(
                            handle,
                            &outPoint,
                            identityIndex,
                            ffiRowsPtr,
                            UInt(ffiRowsCount),
                            signerHandle,
                            coreSigner.handle,
                            consumeInvitationVoucher,
                            &idTuple,
                            &outManagedHandle,
                            waitResultOut
                        )
                    }
                }
            }, value: {
                // FFI contract: on Success `outManagedHandle` is non-NULL.
                // Same defense as `registerIdentityWithFunding`.
                guard outManagedHandle != NULL_HANDLE else {
                    throw PlatformWalletError.walletOperation(
                        "FFI returned success but managed-identity handle was NULL",
                        payment: .handbackFailure
                    )
                }
                let identityId = Swift.withUnsafeBytes(of: idTuple) { Data($0) }
                return (identityId, ManagedIdentity(handle: outManagedHandle))
            })
        }.value
    }

    /// Top up an existing identity by building and broadcasting a **new
    /// Core asset lock** from the wallet's own balance — the top-up twin of
    /// [`registerIdentityWithFunding(amountDuffs:accountIndex:identityIndex:identityPubkeys:signer:)`].
    ///
    /// Simpler than registration: an `IdentityTopUp` creates no identity
    /// keys, so there is no per-identity-key `KeychainSigner` and no pubkey
    /// array — the transition is signed entirely by the asset lock's
    /// Core-side key via a `MnemonicResolver`. `accountIndex` addresses the
    /// *standard* families: the asset lock POOLS the BIP44 and BIP32
    /// accounts at that index together with every DashPay contact-receiving
    /// account (change returns to BIP44), and does NOT restrict which
    /// DashPay receiving accounts contribute — the same contract as
    /// registration.
    ///
    /// `amountDuffs` must meet the Rust-side minimum top-up asset-lock
    /// balance; a smaller amount is rejected, with an error that names the
    /// minimum, before any lock is built. Returns the identity's post-transition
    /// credit balance; the local `ManagedIdentity` balance is updated inside
    /// the FFI call.
    ///
    /// Throws `PlatformWalletError.unfinishedAssetLocks`, with nothing built,
    /// while an unfinished lock of the wallet pays this identity: that top-up
    /// may still execute, and then both pay. Resume it with
    /// `resumeTopUpToRecordedRecipient`, or, once the user agreed to a warning
    /// that names the locks, acknowledge each
    /// (`acknowledgeUnfinishedAssetLock`) and call again: a new payment. Of two
    /// top-ups of one identity started at once, one is refused this way.
    ///
    /// Throws `PlatformWalletError.assetLockAlreadyConsumed` once, with nothing
    /// built and the class `.notSent`, when that check finds that Platform has
    /// used an earlier lock that paid this identity: the user may be repeating a
    /// top-up that went through. The identity's balance is read again first.
    /// Show the message; the same call made again goes ahead.
    public func topUpIdentityWithFunding(
        identityId: Data,
        amountDuffs: UInt64,
        accountIndex: UInt32
    ) async throws -> UInt64 {
        try await topUpIdentityWithFunding(
            identityId: identityId, amountDuffs: amountDuffs, accountIndex: accountIndex,
            waitEvidence: .discard
        ).value
    }

    /// ``topUpIdentityWithFunding(identityId:amountDuffs:accountIndex:)`` with
    /// the evidence of its waits (``WalletWriteEvidence``) beside the new
    /// balance. Refuses, fails and succeeds exactly as the plain call does.
    public func topUpIdentityWithFundingWithWaitResult(
        identityId: Data,
        amountDuffs: UInt64,
        accountIndex: UInt32
    ) async throws -> WalletWriteResult<UInt64> {
        let (value, evidence) = try await topUpIdentityWithFunding(
            identityId: identityId, amountDuffs: amountDuffs, accountIndex: accountIndex,
            waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func topUpIdentityWithFunding<Evidence>(
        identityId: Data,
        amountDuffs: UInt64,
        accountIndex: UInt32,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: UInt64, evidence: Evidence) {
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "identityId must be 32 bytes, got \(identityId.count)"
            )
        }
        let handle = self.handle
        // Core-side asset-lock signer. Same `MnemonicResolver` lifetime +
        // vtable rationale as `registerIdentityWithFunding`: the
        // credit-output private key is fetched per-call from Keychain,
        // signed, and zeroed — no private key ever lives in Rust memory
        // across operations.
        let coreSigner = MnemonicResolver()
        return try await Task.detached(priority: .userInitiated) {
            () -> (value: UInt64, evidence: Evidence) in
            var idTuple: (
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
            ) = (
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            )
            withUnsafeMutableBytes(of: &idTuple) { raw in
                for (i, byte) in identityId.prefix(32).enumerated() {
                    raw[i] = byte
                }
            }

            var newBalance: UInt64 = 0
            // `withExtendedLifetime` pins `coreSigner` across the
            // synchronous FFI call (Rust uses `block_on_worker`). Keep the
            // call inline — an unawaited Task inside would let the resolver
            // drop mid-flight and dangle its trampoline ctx pointer.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, coreSigner)) {
                    withUnsafePointer(to: &idTuple) { idPtr in
                        platform_wallet_top_up_identity_with_funding_signer_with_wait_result(
                            handle,
                            idPtr,
                            amountDuffs,
                            accountIndex,
                            coreSigner.handle,
                            &newBalance,
                            waitResultOut
                        )
                    }
                }
            }, value: { newBalance })
        }.value
    }

    /// Recover a stuck top-up by consuming an already-tracked Core asset
    /// lock — the top-up twin of
    /// [`resumeIdentityWithAssetLock(outPointTxid:outPointVout:identityIndex:identityPubkeys:signer:)`].
    ///
    /// Use case is crash recovery: a prior `topUpIdentityWithFunding`
    /// confirmed its lock on Core but the `IdentityTopUp` never reached
    /// Platform (app killed / network drop). This picks up that lock by
    /// outpoint and completes the top-up against `identityId`. It is also
    /// the DashPay invitation "reclaim into an existing identity" path —
    /// see `consumeInvitationVoucher`.
    ///
    /// `outPointTxid` is the 32-byte raw txid (little-endian wire order,
    /// same shape as `OutPointFFI.txid`; the caller decodes from
    /// display-order hex first). Returns the post-transition credit balance.
    ///
    /// If the lock was already consumed on Platform (double-resume), the FFI
    /// surfaces an opaque consensus rejection — the caller should classify
    /// and message it ("asset lock already consumed") rather than showing
    /// the raw error.
    ///
    /// `consumeInvitationVoucher` is the explicit authorization to consume an
    /// `IdentityInvitation`-typed lock (a DashPay bearer voucher whose key is
    /// shared in the invitation link). Defaults to `false`: generic top-up
    /// crash-recovery surfaces are refused invitation locks by the Rust
    /// funding resolver. Only the invitation reclaim flow passes `true`. While
    /// a registration paid by the same invitation may still execute, this
    /// throws `PlatformWalletError.pendingOperationInProgress` and sends nothing.
    public func resumeTopUpWithAssetLock(
        identityId: Data,
        outPointTxid: Data,
        outPointVout: UInt32,
        consumeInvitationVoucher: Bool = false
    ) async throws -> UInt64 {
        try await resumeTopUpWithAssetLock(
            identityId: identityId, outPointTxid: outPointTxid, outPointVout: outPointVout,
            consumeInvitationVoucher: consumeInvitationVoucher, waitEvidence: .discard
        ).value
    }

    /// ``resumeTopUpWithAssetLock(identityId:outPointTxid:outPointVout:consumeInvitationVoucher:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the new
    /// balance. Refuses, fails and succeeds exactly as the plain call does.
    public func resumeTopUpWithAssetLockWithWaitResult(
        identityId: Data,
        outPointTxid: Data,
        outPointVout: UInt32,
        consumeInvitationVoucher: Bool = false
    ) async throws -> WalletWriteResult<UInt64> {
        let (value, evidence) = try await resumeTopUpWithAssetLock(
            identityId: identityId, outPointTxid: outPointTxid, outPointVout: outPointVout,
            consumeInvitationVoucher: consumeInvitationVoucher, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func resumeTopUpWithAssetLock<Evidence>(
        identityId: Data,
        outPointTxid: Data,
        outPointVout: UInt32,
        consumeInvitationVoucher: Bool,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: UInt64, evidence: Evidence) {
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "identityId must be 32 bytes, got \(identityId.count)"
            )
        }
        guard outPointTxid.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "outPointTxid must be exactly 32 bytes (was \(outPointTxid.count))"
            )
        }
        let handle = self.handle
        // Same `MnemonicResolver` rationale as `topUpIdentityWithFunding`.
        let coreSigner = MnemonicResolver()
        return try await Task.detached(priority: .userInitiated) {
            () -> (value: UInt64, evidence: Evidence) in
            var idTuple: (
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
            ) = (
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            )
            withUnsafeMutableBytes(of: &idTuple) { raw in
                for (i, byte) in identityId.prefix(32).enumerated() {
                    raw[i] = byte
                }
            }
            var txidTuple: (
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
            ) = (
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            )
            outPointTxid.withUnsafeBytes { src in
                Swift.withUnsafeMutableBytes(of: &txidTuple) { dst in
                    dst.copyMemory(from: src)
                }
            }
            var outPoint = OutPointFFI(txid: txidTuple, vout: outPointVout)

            var newBalance: UInt64 = 0
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, coreSigner)) {
                    withUnsafePointer(to: &idTuple) { idPtr in
                        platform_wallet_topup_identity_with_existing_asset_lock_signer_with_wait_result(
                            handle,
                            &outPoint,
                            idPtr,
                            coreSigner.handle,
                            consumeInvitationVoucher,
                            &newBalance,
                            waitResultOut
                        )
                    }
                }
            }, value: { newBalance })
        }.value
    }

    /// Outcome of `resumeTopUpToRecordedRecipient`: the identity the lock
    /// paid (32 bytes; in this wallet or not) and its balance as proved by
    /// this top-up.
    public struct IdentityTopUpResult: Equatable, Sendable {
        public let identityId: Data
        public let newBalance: UInt64

        public init(identityId: Data, newBalance: UInt64) {
            self.identityId = identityId
            self.newBalance = newBalance
        }
    }

    /// Top up someone else's identity — `identityId` (32 bytes), one this
    /// wallet does not manage — from a new Core asset lock funded by the
    /// wallet's balance. Wraps
    /// `platform_wallet_top_up_external_identity_with_funding_signer`: Rust
    /// fetches the identity from Platform, records it on the lock's row
    /// before the broadcast and adds nothing to the wallet (an identity the
    /// wallet already holds gets its local balance updated). Returns the
    /// identity's proved post-transition balance. `accountIndex` has the same
    /// meaning as in `topUpIdentityWithFunding`.
    ///
    /// Refused before anything is built: an amount below Platform's top-up
    /// minimum (`invalidParameter`), an identity Platform does not know
    /// (`identityNotFound`), a lookup that failed (`identityLookupFailed`), an
    /// unfinished lock of the wallet that pays the same identity
    /// (`unfinishedAssetLocks`, see below), such a lock found used by that check
    /// (`assetLockAlreadyConsumed`, once, as in `topUpIdentityWithFunding`),
    /// and a store that does not declare
    /// `PlatformWalletPersistenceCapabilities.assetLockIdentityRecipients`
    /// with atomic changesets and asset-lock funding indices.
    ///
    /// `maxFeeDuffs` is the highest Core miner fee the asset lock may pay, the
    /// fee the user approved; `nil` for none. A lock that would pay more is
    /// refused before anything is tracked or sent, with
    /// `PlatformWalletError.assetLockFeeAboveCeiling` carrying its fee.
    ///
    /// `onAssetLockBuilt` receives the outpoint of the lock this call built as
    /// soon as it is built, before the lock's row is stored or it is
    /// broadcast, so the app can record a top-up in flight that survives the
    /// process being killed during the call. It follows
    /// `AssetLockBuiltHandler`'s contract: it runs on the SDK's runtime
    /// thread, inside the native call; record the outpoint (durably, if it has
    /// to survive a restart) and return promptly, and call no wallet or SDK
    /// function from it. Only if native did not reach it at build time is it
    /// called once the native call returns, before the balance is returned or
    /// the error thrown; it is never called twice, and not at all when nothing
    /// was built. It is a recovery aid, not proof of what was paid.
    /// A lock reported at build time can still be removed before anything was
    /// sent, when its row could not be stored: the call then throws
    /// `assetLockAbandonedBeforeSend` with the lock's inputs released, so drop
    /// the record and never resume that outpoint; a new call cannot pay twice,
    /// and the error's `payment?.isRetryable` says whether the store's failure
    /// was transient or a permanent refusal.
    /// A failure for which no outpoint was reported is safe to retry, with two
    /// exceptions. `transactionBroadcastUnconfirmed`: check the tracked locks
    /// for one before funding another. `unfinishedAssetLocks`: this call paid
    /// nothing, but an earlier lock pays the identity and may still execute;
    /// resume it, or, once the user agreed to a warning that names the locks,
    /// acknowledge each (`acknowledgeUnfinishedAssetLock`), and a new call then
    /// pays a second time when the earlier top-up executes too. Once an
    /// outpoint was reported, do not retry with a new lock, or the identity
    /// may be paid twice, except as listed:
    /// - `transactionBroadcastRejected`: Core rejected the lock and it was
    ///   removed with its inputs released; a new call is safe.
    /// - `assetLockAbandonedBeforeSend`: the lock was removed before anything
    ///   was sent, as above; drop the record, never resume that outpoint, and
    ///   a new call is safe.
    /// - `transactionBroadcastUnconfirmed`: the lock may be on the network,
    ///   or its row may come back after a restart while its inputs stay
    ///   reserved. Never build a new lock; resume that outpoint with
    ///   `resumeTopUpToRecordedRecipient`, after the next launch if it is not
    ///   tracked now, whatever the resume answers.
    /// - any other error: resume that outpoint the same way. A resume
    ///   answering `assetLockNotTracked` means only that this wallet does not
    ///   track the outpoint now: the lock may still be on the network (the
    ///   wallet may have been removed after Core accepted it, and a reimport
    ///   finds it only after the rescan), so it is no reason to build a new
    ///   lock. Only `transactionBroadcastRejected` and
    ///   `assetLockAbandonedBeforeSend` license a new call.
    /// In both resume cases a row that is `recoveredFromChain` by then is
    /// resumed only by the user's explicit recovery, as below.
    ///
    /// A process that dies during the call before `onAssetLockBuilt` ran, or before the app recorded its outpoint,
    /// loses it, although the lock may already be on the network or used. So on every launch, before offering a
    /// new top-up, reconcile the recorded outpoints and the tracked locks that record an
    /// `identityRecipient`: resume each one whose status is still pending (`built` through `chainLocked`). A
    /// `recoveredFromChain` lock may already have been used on Platform, which the wallet cannot tell: do not
    /// resume it at launch, show it as neither paid nor pending, and let the user start its recovery: the same
    /// `resumeTopUpToRecordedRecipient`, which Platform refuses with `assetLockAlreadyConsumed` if the outpoint
    /// was already used, so it cannot pay twice. None of these rows licenses building a replacement lock.
    /// An outpoint the app recorded whose resume still answers `assetLockNotTracked` once the wallet has synced
    /// may be a lock whose row was never stored (the process died between the report and the store) or one the
    /// wallet has not restored yet; the SDK cannot tell which, so never fund a new top-up for it automatically:
    /// keep the record and leave to the user whether to pay again.
    ///
    /// The native call runs to completion even if the calling task is
    /// cancelled, and its outcome is still delivered.
    public func topUpExternalIdentityWithFunding(
        identityId: Data,
        amountDuffs: UInt64,
        accountIndex: UInt32,
        maxFeeDuffs: UInt64? = nil,
        onAssetLockBuilt: @escaping AssetLockBuiltHandler
    ) async throws -> UInt64 {
        try await topUpExternalIdentityWithFunding(
            identityId: identityId, amountDuffs: amountDuffs, accountIndex: accountIndex,
            maxFeeDuffs: maxFeeDuffs, onAssetLockBuilt: onAssetLockBuilt, waitEvidence: .discard
        ).value
    }

    /// ``topUpExternalIdentityWithFunding(identityId:amountDuffs:accountIndex:maxFeeDuffs:onAssetLockBuilt:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the new
    /// balance. Refuses, fails, reports the built lock and succeeds exactly as
    /// the plain call does.
    public func topUpExternalIdentityWithFundingWithWaitResult(
        identityId: Data,
        amountDuffs: UInt64,
        accountIndex: UInt32,
        maxFeeDuffs: UInt64? = nil,
        onAssetLockBuilt: @escaping AssetLockBuiltHandler
    ) async throws -> WalletWriteResult<UInt64> {
        let (value, evidence) = try await topUpExternalIdentityWithFunding(
            identityId: identityId, amountDuffs: amountDuffs, accountIndex: accountIndex,
            maxFeeDuffs: maxFeeDuffs, onAssetLockBuilt: onAssetLockBuilt, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func topUpExternalIdentityWithFunding<Evidence>(
        identityId: Data,
        amountDuffs: UInt64,
        accountIndex: UInt32,
        maxFeeDuffs: UInt64?,
        onAssetLockBuilt: @escaping AssetLockBuiltHandler,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: UInt64, evidence: Evidence) {
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "identityId must be 32 bytes, got \(identityId.count)"
            )
        }
        let handle = self.handle
        // Same `MnemonicResolver` rationale as `topUpIdentityWithFunding`.
        let coreSigner = MnemonicResolver()
        let report = AssetLockBuiltOnce(onAssetLockBuilt)
        let (outcome, built) = await Task.detached(priority: .userInitiated) {
            () -> (Result<(value: UInt64, evidence: Evidence), Error>, AssetLockBuiltOutPoint?) in
            var idTuple = ManagedPlatformWallet.byteTuple32(identityId)
            var newBalance: UInt64 = 0
            var outPoint = OutPointFFI()
            // `withExtendedLifetime` pins `coreSigner`, and the wallet whose
            // `deinit` destroys `handle`, across the synchronous FFI call;
            // keep the call inline. The outcome, with its evidence, is held
            // until the outpoint was handed over.
            let outcome = Result {
                try waitEvidence.walletCall({ waitResultOut in
                    withExtendedLifetime((self, coreSigner)) {
                        withAssetLockBuiltCallback(report.deliver) { onBuilt, onBuiltContext in
                            platform_wallet_top_up_external_identity_with_funding_signer_with_wait_result(
                                handle,
                                &idTuple,
                                amountDuffs,
                                maxFeeDuffs ?? .max,
                                accountIndex,
                                coreSigner.handle,
                                &newBalance,
                                &outPoint,
                                onBuilt,
                                onBuiltContext,
                                waitResultOut
                            )
                        }
                    }
                }, value: { newBalance })
            }
            return (outcome, AssetLockBuiltOutPoint(reported: outPoint))
        }.value
        return try Self.deliverTopUpOutcome(outcome, built: built, to: report.deliver)
    }

    /// Report the built outpoint, if any, then return the outcome or throw
    /// its error: a failed top-up that built a lock must hand its outpoint
    /// over before the error, since the outpoint is what the caller resumes.
    static func deliverTopUpOutcome<Value>(
        _ outcome: Result<Value, Error>,
        built: AssetLockBuiltOutPoint?,
        to onAssetLockBuilt: (AssetLockBuiltOutPoint) -> Void
    ) throws -> Value {
        if let built {
            onAssetLockBuilt(built)
        }
        return try outcome.get()
    }

    /// Resume an interrupted identity top-up to the identity its lock pays.
    /// The caller names no identity, so a recovery cannot pay someone else's
    /// top-up into one of this wallet's identities. Wraps
    /// `platform_wallet_resume_identity_top_up_to_recorded_recipient_signer`:
    /// a bound top-up lock pays the wallet's identity at its registration
    /// index, an unbound one the identity its row recorded
    /// (`identityRecipient` on the tracked-lock lists), whether or not this
    /// wallet holds it. Rust decides which locks it resumes; nothing is
    /// filtered here.
    ///
    /// `outPointTxid` is the 32-byte raw txid (wire order, as in
    /// `resumeTopUpWithAssetLock`). Errors: `assetLockNotTracked`,
    /// `assetLockAlreadyConsumed`, `identityNotFound` for a bound lock whose
    /// identity the wallet has not loaded yet (resume once identities are
    /// synced), `assetLockRecipientUnknown` for an unbound lock recording no
    /// identity (assign one with `assignTopUpRecipient` first), and
    /// `assetLockFundingMismatch` for a lock that is not an identity top-up.
    /// The native call runs to completion even if the calling task is
    /// cancelled, and its outcome is still delivered.
    public func resumeTopUpToRecordedRecipient(
        outPointTxid: Data,
        outPointVout: UInt32
    ) async throws -> IdentityTopUpResult {
        try await resumeTopUpToRecordedRecipient(
            outPointTxid: outPointTxid, outPointVout: outPointVout, waitEvidence: .discard
        ).value
    }

    /// ``resumeTopUpToRecordedRecipient(outPointTxid:outPointVout:)`` with the
    /// evidence of its waits (``WalletWriteEvidence``) beside the paid
    /// identity and its balance. Refuses, fails and succeeds exactly as the
    /// plain call does.
    ///
    /// Its one step, ``WalletWriteStep/identityTopUp``, holds what the wait
    /// for the top-up established. A resume takes over no earlier result: a
    /// lock that is already consumed is refused with
    /// `PlatformWalletError.assetLockAlreadyConsumed` and hands out no
    /// evidence, so the step never carries
    /// ``WalletWriteAbsentWait/earlierResultAdopted``.
    public func resumeTopUpToRecordedRecipientWithWaitResult(
        outPointTxid: Data,
        outPointVout: UInt32
    ) async throws -> WalletWriteResult<IdentityTopUpResult> {
        let (value, evidence) = try await resumeTopUpToRecordedRecipient(
            outPointTxid: outPointTxid, outPointVout: outPointVout, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func resumeTopUpToRecordedRecipient<Evidence>(
        outPointTxid: Data,
        outPointVout: UInt32,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: IdentityTopUpResult, evidence: Evidence) {
        guard outPointTxid.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "outPointTxid must be exactly 32 bytes (was \(outPointTxid.count))"
            )
        }
        let handle = self.handle
        // Same `MnemonicResolver` rationale as `topUpIdentityWithFunding`.
        let coreSigner = MnemonicResolver()
        return try await Task.detached(priority: .userInitiated) {
            () -> (value: IdentityTopUpResult, evidence: Evidence) in
            var outPoint = ManagedPlatformWallet.outPointFFI(txid: outPointTxid, vout: outPointVout)
            var paidIdentity = ManagedPlatformWallet.byteTuple32(Data(count: 32))
            var newBalance: UInt64 = 0
            // `withExtendedLifetime` pins `coreSigner`, and the wallet whose
            // `deinit` destroys `handle`, across the synchronous FFI call;
            // keep the call inline.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, coreSigner)) {
                    platform_wallet_resume_identity_top_up_to_recorded_recipient_signer_with_wait_result(
                        handle,
                        &outPoint,
                        coreSigner.handle,
                        &paidIdentity,
                        &newBalance,
                        waitResultOut
                    )
                }
            }, value: {
                IdentityTopUpResult(
                    identityId: Swift.withUnsafeBytes(of: paidIdentity) { Data($0) },
                    newBalance: newBalance
                )
            })
        }.value
    }

    /// Assign `identityId` (32 bytes) as the identity the unassigned unbound
    /// top-up lock at the outpoint pays, as the user chose it, then resume it
    /// with `resumeTopUpToRecordedRecipient`. Wraps
    /// `platform_wallet_assign_identity_top_up_recipient`. A lock is
    /// unassigned when it records no identity. The tracked-lock lists flag one
    /// `identityRecipientUnassigned` only at a live status; a
    /// `RecoveredFromChain` lock is not flagged but is assigned the same way,
    /// so test for a missing `identityRecipient`, not the flag.
    ///
    /// The assignment is permanent. Rust looks the identity up on Platform
    /// first: one Platform does not know is `identityNotFound` and nothing is
    /// assigned. A lock already recording another identity is
    /// `assetLockRecipientMismatch`; the same identity again is a no-op;
    /// a lock already used is `assetLockAlreadyConsumed`, one not tracked is
    /// `assetLockNotTracked`, one that is not an unbound top-up is
    /// `assetLockFundingMismatch`; a failed Platform lookup is
    /// `identityLookupFailed`. A store that refused the write stored nothing
    /// of this call, but its backend may already record another recipient.
    /// No error establishes that the lock is unassigned (the store may have
    /// committed before the lock was found swept, consumed or recording another
    /// identity): after any error, read the tracked lock before offering
    /// another recipient.
    ///
    /// A lock that records no identity was not built with one (it was rebuilt
    /// from the chain or recovered from a host's record), so Platform may
    /// already have used it, which the wallet cannot tell. Whatever its
    /// status, it is assigned only with `acknowledgeUnknownConsumption`, after
    /// telling the user so, and is `assetLockConsumptionUnknown` otherwise.
    /// Assigning the recorded identity again needs no acknowledgement. Platform uses an outpoint
    /// once: if it already used this one, the resume is refused there with
    /// `assetLockAlreadyConsumed`, and nothing is paid twice.
    public func assignTopUpRecipient(
        outPointTxid: Data,
        outPointVout: UInt32,
        identityId: Data,
        acknowledgeUnknownConsumption: Bool
    ) async throws {
        guard outPointTxid.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "outPointTxid must be exactly 32 bytes (was \(outPointTxid.count))"
            )
        }
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "identityId must be 32 bytes, got \(identityId.count)"
            )
        }
        let handle = self.handle
        try await Task.detached(priority: .userInitiated) {
            var outPoint = ManagedPlatformWallet.outPointFFI(txid: outPointTxid, vout: outPointVout)
            var idTuple = ManagedPlatformWallet.byteTuple32(identityId)
            try platform_wallet_assign_identity_top_up_recipient(
                handle,
                &outPoint,
                &idTuple,
                acknowledgeUnknownConsumption
            ).check()
        }.value
    }

    /// `bytes` (exactly 32) as the tuple the FFI takes for a `[u8; 32]`.
    private static func byteTuple32(_ bytes: Data) -> FFIByteTuple32 {
        var tuple: FFIByteTuple32 = (
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
        )
        bytes.withUnsafeBytes { src in
            Swift.withUnsafeMutableBytes(of: &tuple) { dst in
                dst.copyMemory(from: src)
            }
        }
        return tuple
    }

    /// The FFI outpoint for a 32-byte wire-order txid and an output index.
    static func outPointFFI(txid: Data, vout: UInt32) -> OutPointFFI {
        OutPointFFI(txid: byteTuple32(txid), vout: vout)
    }
}

// MARK: - Deferred (BIP70/BIP270) signed payments

extension ManagedPlatformWallet {

    /// Build and sign a Core payment to `recipients` WITHOUT broadcasting,
    /// reserving the funding UTXOs and returning a `SignedCoreTransaction`
    /// whose `reservationToken` later drives `broadcastSigned` (merchant server
    /// acked) or `releaseReservation` (abandoned / server nacked).
    ///
    /// The BIP70/BIP270 counterpart to the immediate build-and-send path: those
    /// protocols sign, POST the raw bytes to a merchant server, and broadcast
    /// only on ack, which a single build-sign-broadcast call cannot express.
    /// The whole build is one atomic native operation — select + reserve + sign
    /// + register under the wallet-manager lock — so once this returns the
    /// reservation holds the inputs and the token operates on them later.
    ///
    /// The returned object OWNS the token: `close()` (or its `deinit` backstop)
    /// releases it, so a payment that is neither broadcast nor released is
    /// never orphaned. Consuming the token via `broadcastSigned` /
    /// `releaseReservation` makes that release a native no-op.
    ///
    /// Process-death note: the reservation is in-memory. An app crash between
    /// this call and `broadcastSigned` drops it on restart and the UTXOs become
    /// spendable again.
    ///
    /// Funding defaults to `.allSpendable`: BIP44 + BIP32 + every DashPay
    /// contact-receiving account, change returning to BIP44. Pass an explicit
    /// `accountType` to restrict the payment to one family.
    ///
    /// Kotlin parity: `ManagedPlatformWallet.buildSignedPayment`
    /// (`ManagedPlatformWallet.kt`).
    public func buildSignedPayment(
        recipients: [(address: String, amountDuffs: UInt64)],
        network: Network,
        accountType: CoreTransactionBuilder.AccountType = .allSpendable,
        accountIndex: UInt32 = 0
    ) throws -> SignedCoreTransaction {
        guard !recipients.isEmpty else {
            throw PlatformWalletError.invalidParameter("recipients must not be empty")
        }
        guard recipients.allSatisfy({ $0.amountDuffs > 0 }) else {
            throw PlatformWalletError.invalidParameter("every recipient amount must be positive")
        }

        let builder = try CoreTransactionBuilder(network: network)
        for recipient in recipients {
            try builder.addOutput(address: recipient.address, amountDuffs: recipient.amountDuffs)
        }
        return try builder.finalizeSignedPayment(
            wallet: self,
            accountType: accountType,
            accountIndex: accountIndex
        )
    }

    /// Broadcast the deferred payment behind `token` (from
    /// `buildSignedPayment`) and return its txid — the "merchant server acked"
    /// arm. Consumes the token: rather than double-broadcasting, an unusable
    /// token throws one of the three sibling errors —
    /// `.staleReservationToken` (aged out), `.reservationTokenConsumed`
    /// (unknown / already consumed), `.reservationWalletMismatch` (a different
    /// wallet generation) — or `.notFound` when the wallet was removed. None is
    /// retryable in place; rebuild the payment.
    ///
    /// Callers holding a `SignedCoreTransaction` should prefer the object
    /// overload: with the bare token, the source object must stay alive until
    /// this call returns, or its `deinit` backstop can release the reservation
    /// mid-broadcast.
    ///
    /// Kotlin parity: `ManagedPlatformWallet.broadcastSigned(token)`
    /// (`ManagedPlatformWallet.kt`).
    public func broadcastSigned(token: UInt64) throws -> String {
        try coreWallet().broadcastSignedPayment(token: token)
    }

    /// Broadcast `payment` and return its txid — the object-owning form of
    /// `broadcastSigned`. Prefer it over passing the bare
    /// `SignedCoreTransaction.reservationToken`: the token's lifetime is
    /// coupled to the object's, so a caller that extracts the `UInt64` and
    /// drops the object races the `deinit` backstop and can find the
    /// reservation released mid-broadcast. This overload keeps the object alive
    /// across the whole native call and disarms the backstop once the token is
    /// consumed.
    ///
    /// On a throw the payment stays armed, and its backstop later runs the
    /// (idempotent, harmless) release.
    ///
    /// Kotlin parity: `ManagedPlatformWallet.broadcastSigned(payment)`
    /// (`ManagedPlatformWallet.kt`).
    public func broadcastSigned(_ payment: SignedCoreTransaction) throws -> String {
        try withExtendedLifetime(payment) {
            let txid = try broadcastSigned(token: payment.reservationToken)
            payment.close()
            return txid
        }
    }

    /// Release the funding reservation behind `token` (from
    /// `buildSignedPayment`) — the "payment abandoned / merchant server nacked"
    /// arm — returning the reserved UTXOs to spendable. Idempotent: releasing
    /// an unknown / already-broadcast / already-released token is a silent
    /// no-op, so it is always safe to call defensively.
    ///
    /// Kotlin parity: `ManagedPlatformWallet.releaseReservation(token)`
    /// (`ManagedPlatformWallet.kt`).
    public func releaseReservation(token: UInt64) throws {
        try core_wallet_signed_payment_release(token).check()
    }

    /// Release `payment`'s funding reservation — the object-owning form of
    /// `releaseReservation`; see `broadcastSigned(_:)` for why it is preferred
    /// over the bare-token form.
    ///
    /// Kotlin parity: `ManagedPlatformWallet.releaseReservation(payment)`
    /// (`ManagedPlatformWallet.kt`).
    public func releaseReservation(_ payment: SignedCoreTransaction) throws {
        try withExtendedLifetime(payment) {
            try releaseReservation(token: payment.reservationToken)
            payment.close()
        }
    }
}

extension IdentityKeyLimitsUpdatePreviewFFI {
    /// The C form of a preview, handed back to the update so Rust can check
    /// it still signs what was shown.
    /// `preview.identityId` must be 32 bytes; the caller checks it.
    init(_ preview: ManagedPlatformWallet.IdentityKeyLimitsUpdatePreview) {
        var identityId: (
            UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
            UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
            UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
            UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
        ) = (0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
             0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)
        withUnsafeMutableBytes(of: &identityId) { $0.copyBytes(from: preview.identityId.prefix(32)) }
        self.init(
            identity_id: identityId,
            key_id: preview.keyId,
            signing_key_id: preview.signingKeyId,
            has_current_total_budget: preview.currentTotalBudget != nil,
            current_total_budget: preview.currentTotalBudget ?? 0,
            has_current_expires_at: preview.currentExpiresAt != nil,
            current_expires_at: preview.currentExpiresAt ?? 0,
            has_new_total_budget: preview.newTotalBudget != nil,
            new_total_budget: preview.newTotalBudget ?? 0,
            has_new_expires_at: preview.newExpiresAt != nil,
            new_expires_at: preview.newExpiresAt ?? 0
        )
    }
}
