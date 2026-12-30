import Foundation
import DashSDKFFI

/// One aggregated masternode, surfaced by the Rust query
/// `platform_wallet_manager_list_masternodes` (grouped by proTxHash over
/// the wallet's retained provider special transactions). A value
/// snapshot; the SwiftData mirror is `PersistentMasternode`.
///
/// All aggregation / DIP-3 decoding happens in Rust — this is pure
/// bridging.
/// Provenance of a [`PlatformMasternode`] record. Raw values are the FFI
/// wire values.
public enum MasternodeSource: UInt8, Sendable, Hashable {
    /// Aggregated from a wallet's own retained provider transactions.
    case wallet = 0
    /// Deliberately tracked by the user, independent of every wallet.
    case tracked = 1
}

public struct PlatformMasternode: Sendable {
    /// proTxHash (32 raw wire bytes) — the group key / registration txid.
    public let proTxHash: Data
    public let hasRegistration: Bool
    public let registrationHeight: UInt32
    /// Stable cross-type registration-order position (sort key).
    public let orderIndex: UInt32
    /// 1-based index within this masternode's type — pairs with
    /// `isEvonode` to render "Evonode N" / "Masternode N".
    public let typeIndex: UInt32
    public let isEvonode: Bool
    public let revoked: Bool
    public let revocationReason: UInt16
    /// DML-derived status discriminant (0 Active … 3 Unknown). `3`
    /// (Unknown) means the persist layer should keep the prior value.
    public let status: UInt8
    public let txCount: UInt32
    public let collateralTxid: Data?
    public let collateralVout: UInt32
    public let ownerKeyHash: Data?
    public let votingKeyHash: Data?
    public let serviceAddress: String?
    /// Platform HTTP (DAPI gRPC) port from the latest ProRegTx / ProUpServTx
    /// — evonodes only, `nil` for a regular masternode. With the
    /// `serviceAddress` host this addresses the node's own DAPI; see
    /// `platformDAPIAddress`.
    public let platformHTTPPort: UInt16?
    /// Base58 owner / voting P2PKH addresses (Rust-encoded for the
    /// network) — the join key for a provider-key account's address rows.
    public let ownerAddress: String?
    public let votingAddress: String?
    /// Operator BLS public key (48 raw bytes), or nil.
    public let operatorPublicKey: Data?
    /// Platform node id (hash160, 20 bytes) for evonodes, or nil.
    public let platformNodeId: Data?
    /// Base58 payout address (Rust-encoded), or nil for a non-standard /
    /// unseen payout script.
    public let payoutAddress: String?
    /// Base58 P2PKH pseudo-address of `hash160(operator BLS key)`, or nil.
    /// The join key for operator-key ownership against persisted addresses.
    public let operatorPseudoAddress: String?
    /// Base58 P2PKH address of the platform node id (evonode), or nil.
    public let platformNodeAddress: String?

    /// Operator / platform key ownership, resolved in Rust by
    /// derive-and-compare (these keys have no on-chain address). Tag is
    /// 10 (operator) / 11 (platform); meaningful only when `inWallet`.
    public let operatorInWallet: Bool
    public let operatorAccountType: UInt8
    public let operatorKeyIndex: UInt32
    public let platformInWallet: Bool
    public let platformAccountType: UInt8
    public let platformKeyIndex: UInt32
    /// Whether Rust could actually check platform-node ownership for this
    /// query (the wallet's derived platform-node index had entries). When
    /// false, `platformInWallet` is "unchecked" (empty/not-yet-rehydrated
    /// pool) and the persister must retain the prior value instead of
    /// clobbering it. When true, `platformInWallet` is definitive (true OR
    /// false), so an on-chain rotation to an external key correctly clears it.
    public let platformOwnershipChecked: Bool
    /// Where this record came from: one of the wallet's own masternodes,
    /// or a node the user tracks independently of every wallet.
    public let source: MasternodeSource
    /// User label of a tracked masternode (`nil` for wallet records and
    /// unnamed tracked ones).
    public let label: String?
}

extension PlatformMasternode {
    /// The node's own DAPI endpoint, `https://<service host>:<platformHTTPPort>`
    /// — the same shape the SDK builds for its seed address list — or `nil`
    /// when either half is unknown (regular masternode, no service address
    /// seen, or a payload without platform fields). The Core P2P port in
    /// `serviceAddress` is intentionally dropped: DAPI listens on the
    /// platform HTTP port.
    public var platformDAPIAddress: String? {
        guard let platformHTTPPort, let host = serviceHost else { return nil }
        // An IPv6 literal must be bracketed in a URI authority.
        let authorityHost = host.contains(":") && !host.hasPrefix("[") ? "[\(host)]" : host
        return "https://\(authorityHost):\(platformHTTPPort)"
    }

    /// Host half of `serviceAddress` (`"1.2.3.4:9999"` → `"1.2.3.4"`,
    /// `"[2001:db8::1]:9999"` → `"[2001:db8::1]"`, `"2001:db8::1:9999"` →
    /// `"2001:db8::1"`), or `nil`.
    public var serviceHost: String? {
        guard let serviceAddress else { return nil }
        if serviceAddress.hasPrefix("[") {
            // Bracketed IPv6 literal — the host is everything through `]`.
            guard let close = serviceAddress.firstIndex(of: "]") else { return nil }
            return String(serviceAddress[...close])
        }
        guard let colon = serviceAddress.lastIndex(of: ":") else { return serviceAddress }
        return String(serviceAddress[..<colon])
    }
}

extension PlatformWalletManager {
    /// Aggregate the wallet's masternodes from Rust. Empty when the wallet
    /// has none or the manager isn't configured. Pure marshalling — no
    /// aggregation or payload decoding on the Swift side.
    public func masternodes(for walletId: Data) -> [PlatformMasternode] {
        guard isConfigured, handle != NULL_HANDLE, walletId.count == 32 else {
            return []
        }

        var outEntries: UnsafePointer<MasternodeEntryV2FFI>?
        var outCount: UInt = 0

        let ffiResult = walletId.withUnsafeBytes { (raw: UnsafeRawBufferPointer) -> PlatformWalletFFIResult in
            let base = raw.baseAddress?.assumingMemoryBound(to: UInt8.self)
            return platform_wallet_manager_list_masternodes_v2(
                handle,
                base,
                &outEntries,
                &outCount
            )
        }

        let result = PlatformWalletResult(ffiResult)
        guard result.isSuccess else {
            recordLastError(PlatformWalletError(result: result))
            return []
        }

        guard let entries = outEntries, outCount > 0 else {
            return []
        }

        defer {
            platform_wallet_manager_free_masternodes_v2(
                UnsafeMutablePointer(mutating: entries),
                outCount
            )
        }

        return Self.masternodeModels(from: entries, count: Int(outCount))
    }

    /// Decode a Rust-owned `MasternodeEntryV2FFI` array into value models —
    /// shared by the wallet list, the tracked list, and the tracked
    /// track/refresh calls. `nonisolated` so detached marshalling tasks can
    /// run it off the main actor.
    nonisolated static func masternodeModels(
        from entries: UnsafePointer<MasternodeEntryV2FFI>,
        count: Int
    ) -> [PlatformMasternode] {
        (0..<count).map { i in
            let entryV2 = entries[i]
            var entry = entryV2.v1
            let proTx = withUnsafeBytes(of: &entry.pro_tx_hash) { Data($0) }
            let collateralTxid = entry.has_collateral
                ? withUnsafeBytes(of: &entry.collateral_txid) { Data($0) }
                : nil
            let ownerHash = entry.has_owner_key_hash
                ? withUnsafeBytes(of: &entry.owner_key_hash) { Data($0) }
                : nil
            let votingHash = entry.has_voting_key_hash
                ? withUnsafeBytes(of: &entry.voting_key_hash) { Data($0) }
                : nil
            return PlatformMasternode(
                proTxHash: proTx,
                hasRegistration: entry.has_registration,
                registrationHeight: entry.registration_height,
                orderIndex: entry.order_index,
                typeIndex: entry.type_index,
                isEvonode: entry.is_evonode,
                revoked: entry.revoked,
                revocationReason: entry.revocation_reason,
                status: entry.status,
                txCount: entry.tx_count,
                collateralTxid: collateralTxid,
                collateralVout: entry.has_collateral ? entry.collateral_vout : 0,
                ownerKeyHash: ownerHash,
                votingKeyHash: votingHash,
                serviceAddress: entry.service_address.map { String(cString: $0) },
                platformHTTPPort: entry.has_platform_http_port ? entry.platform_http_port : nil,
                ownerAddress: entry.owner_address.map { String(cString: $0) },
                votingAddress: entry.voting_address.map { String(cString: $0) },
                operatorPublicKey: entry.has_operator_key
                    ? withUnsafeBytes(of: &entry.operator_public_key) { Data($0) }
                    : nil,
                platformNodeId: entry.has_platform_node_id
                    ? withUnsafeBytes(of: &entry.platform_node_id) { Data($0) }
                    : nil,
                payoutAddress: entry.payout_address.map { String(cString: $0) },
                operatorPseudoAddress: entry.operator_pseudo_address.map { String(cString: $0) },
                platformNodeAddress: entry.platform_node_address.map { String(cString: $0) },
                operatorInWallet: entry.operator_in_wallet,
                operatorAccountType: entry.operator_account_type,
                operatorKeyIndex: entry.operator_key_index,
                platformInWallet: entry.platform_in_wallet,
                platformAccountType: entry.platform_account_type,
                platformKeyIndex: entry.platform_key_index,
                platformOwnershipChecked: entry.platform_ownership_checked,
                source: MasternodeSource(rawValue: entryV2.source) ?? .wallet,
                label: entryV2.label.map { String(cString: $0) }
            )
        }
    }

    /// Which masternode-withdrawal signing keys this wallet holds for the
    /// masternode `proTxHash` (stored WIRE order), plus its registered payout
    /// address. Seedless and local — no resolver, no network. The same
    /// resolution `masternodeWithdraw` signs with, so a UI that gates its
    /// Withdraw button / destination field on this can never enable a path
    /// the claim then refuses.
    ///
    /// `ownerKeyIndexHint`: a durable `ProviderOwnerKeys` index the host
    /// already knows for this owner key (the persisted
    /// `PersistentMasternode.ownerKeyIndex`, or its own address join). Rust
    /// verifies it by derivation before falling back to the pool-depth scan,
    /// so restored wallets whose in-memory pool has no watermark still
    /// resolve an owner key above the default window. Pass `nil` when unknown.
    public func masternodeWithdrawalKeys(
        walletId: Data,
        proTxHash: Data,
        ownerKeyIndexHint: UInt32? = nil
    ) throws -> MasternodeWithdrawalKeys {
        guard isConfigured, handle != NULL_HANDLE,
            walletId.count == 32, proTxHash.count == 32
        else {
            throw PlatformWalletError.invalidParameter(
                "Manager not configured, or wallet id / proTxHash not 32 bytes")
        }

        var out = MasternodeWithdrawalKeysFFI()
        let ffiResult = walletId.withUnsafeBytes { (widRaw: UnsafeRawBufferPointer) -> PlatformWalletFFIResult in
            proTxHash.withUnsafeBytes { (ptRaw: UnsafeRawBufferPointer) -> PlatformWalletFFIResult in
                platform_wallet_manager_masternode_withdrawal_keys(
                    handle,
                    widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                    ptRaw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                    ownerKeyIndexHint != nil,
                    ownerKeyIndexHint ?? 0,
                    &out
                )
            }
        }
        let result = PlatformWalletResult(ffiResult)
        guard result.isSuccess else {
            throw PlatformWalletError(result: result)
        }
        defer {
            if let payout = out.payout_address {
                platform_wallet_string_free(payout)
            }
        }
        return MasternodeWithdrawalKeys(
            ownerKeyIndex: out.owner_key_in_wallet ? out.owner_key_index : nil,
            transferKeyInWallet: out.transfer_key_in_wallet,
            payoutAddress: out.payout_address.map { String(cString: $0) }
        )
    }

    /// Claim (withdraw) `amountCredits` from a masternode's Platform
    /// identity to L1, signed with the wallet key `signingKey` derived
    /// through the Keychain-backed mnemonic resolver (the seed never becomes
    /// resident — same path as core sends). Returns the identity's remaining
    /// balance; throws on failure (surfaced to the confirmation UI).
    ///
    /// - `.owner`: Platform pays the registered payout address;
    ///   `destinationAddress` must be nil (Rust refuses one).
    /// - `.transfer`: `destinationAddress` (base58, this wallet's network)
    ///   is the destination; nil ⇒ the registered payout address.
    ///
    /// `ownerKeyIndexHint`: as on `masternodeWithdrawalKeys` — verified, not
    /// trusted.
    ///
    /// Outcomes: only a failure before anything was sent throws an ordinary
    /// error and may be retried. Once the withdrawal may have reached a node,
    /// any outcome short of proof that it executed (a failed result wait,
    /// a balance alone, a node's refusal or a consensus verdict) throws
    /// `PlatformWalletError.masternodeWithdrawalUnconfirmed`: the claim may
    /// have executed and a retry signs a second withdrawal, so callers must
    /// NOT retry until they have re-read the claimable balance.
    ///
    /// Pure bridge — the whole orchestration (masternode lookup, identity
    /// fetch, key selection + guards, derivation, sign, broadcast, result
    /// wait) lives in `platform-wallet` behind this one FFI call, per
    /// CLAUDE.md. The FFI blocks on the network round-trip, so it runs on a
    /// detached task. `proTxHash` is passed in stored WIRE order; Rust
    /// reverses it to the display-order identity id.
    ///
    /// The call is one of the manager's admitted native operations:
    /// `shutdown()` waits for a running withdrawal before it destroys the
    /// native manager. A withdrawal started once shutdown has begun throws
    /// `PlatformWalletError.invalidParameter` (the manager is no longer
    /// configured) and reaches no native call.
    public func masternodeWithdraw(
        walletId: Data,
        proTxHash: Data,
        amountCredits: UInt64,
        signingKey: MasternodeWithdrawalSigningKey,
        destinationAddress: String? = nil,
        ownerKeyIndexHint: UInt32? = nil
    ) async throws -> UInt64 {
        try await masternodeWithdraw(
            walletId: walletId, proTxHash: proTxHash, amountCredits: amountCredits,
            signingKey: signingKey, destinationAddress: destinationAddress,
            ownerKeyIndexHint: ownerKeyIndexHint, waitEvidence: .discard
        ).value
    }

    /// ``masternodeWithdraw(walletId:proTxHash:amountCredits:signingKey:destinationAddress:ownerKeyIndexHint:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// remaining balance. Refuses, fails and succeeds exactly as the plain
    /// call does, `.masternodeWithdrawalUnconfirmed` included.
    ///
    /// Its one step, ``WalletWriteStep/identityCreditWithdrawal``, always
    /// holds what the wait established: a masternode withdrawal succeeds
    /// only with a result of its wait, so this write gives no absent reason.
    public func masternodeWithdrawWithWaitResult(
        walletId: Data,
        proTxHash: Data,
        amountCredits: UInt64,
        signingKey: MasternodeWithdrawalSigningKey,
        destinationAddress: String? = nil,
        ownerKeyIndexHint: UInt32? = nil
    ) async throws -> WalletWriteResult<UInt64> {
        let (value, evidence) = try await masternodeWithdraw(
            walletId: walletId, proTxHash: proTxHash, amountCredits: amountCredits,
            signingKey: signingKey, destinationAddress: destinationAddress,
            ownerKeyIndexHint: ownerKeyIndexHint, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func masternodeWithdraw<Evidence>(
        walletId: Data,
        proTxHash: Data,
        amountCredits: UInt64,
        signingKey: MasternodeWithdrawalSigningKey,
        destinationAddress: String?,
        ownerKeyIndexHint: UInt32?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: UInt64, evidence: Evidence) {
        guard isConfigured, handle != NULL_HANDLE,
            walletId.count == 32, proTxHash.count == 32
        else {
            throw PlatformWalletError.invalidParameter(
                "Manager not configured, or wallet id / proTxHash not 32 bytes")
        }

        let useOwnerKey = signingKey == .owner
        let calls = nativeMasternodeWithdrawalCalls
        // Admitted through the native call and the conversion of its result,
        // the evidence included, as `castMasternodeContestedResourceVote` is:
        // `shutdown()` waits for it instead of destroying the manager under
        // it.
        return try await withAdmittedNativeOperation("masternodeWithdraw") {
            handle -> (value: UInt64, evidence: Evidence) in
            // Resolver-backed signer: the mnemonic is fetched from the
            // Keychain inside the resolver vtable Rust-side. Kept alive
            // across the synchronous FFI call, whose callback fires during it.
            let resolver = MnemonicResolver()
            var outBalance: UInt64 = 0
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime(resolver) { () -> PlatformWalletFFIResult in
                    walletId.withUnsafeBytes { (widRaw: UnsafeRawBufferPointer) -> PlatformWalletFFIResult in
                        proTxHash.withUnsafeBytes { (ptRaw: UnsafeRawBufferPointer) -> PlatformWalletFFIResult in
                            func call(_ destPtr: UnsafePointer<CChar>?) -> PlatformWalletFFIResult {
                                calls.withdraw(
                                    handle,
                                    widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                                    ptRaw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                                    amountCredits,
                                    useOwnerKey,
                                    destPtr,
                                    ownerKeyIndexHint != nil,
                                    ownerKeyIndexHint ?? 0,
                                    resolver.handle,
                                    &outBalance,
                                    waitResultOut
                                )
                            }
                            if let destinationAddress {
                                return destinationAddress.withCString { call($0) }
                            }
                            return call(nil)
                        }
                    }
                }
            }, value: { outBalance })
        }
    }

    /// Unban / update-service: broadcast a ProUpServTx re-asserting this
    /// wallet-owned masternode's current service values — which revives it
    /// if it is PoSe-banned. Pure bridge — the whole orchestration (list
    /// lookup, operator-key derive + match, payout rule, funding, BLS
    /// payload sign, input sign, broadcast) lives in `platform-wallet`
    /// behind this one FFI call, per CLAUDE.md.
    ///
    /// - `operatorKeyIndex`: the wallet's operator-key index for this
    ///   masternode — the record's `operatorKeyIndex` join field.
    /// - `platformP2PPort`: pass it for every evonode; must be nil for a
    ///   regular masternode. Required when the evonode's list entry is
    ///   pre-v3 (the list does not carry it); for a v3 entry it is optional
    ///   and must match a Platform P2P port the entry lists. Once V24 is
    ///   active, a pre-v3 evonode's update writes it into the evonode's new
    ///   v3 address map, after which this call re-asserts it and cannot
    ///   change it; on mainnet that update takes only port 26656.
    /// - `operatorPayoutAddress`: must be nil when the masternode's
    ///   registered `operatorReward` is 0, and must be given when it is
    ///   not — the payload REPLACES the operator payout script on-chain.
    ///
    /// Returns the ProUpServTx txid (32 wire-order bytes). A
    /// `.transactionBroadcastUnconfirmed` error means the outcome is
    /// ambiguous — never retry; the wallet reconciles through sync.
    public func masternodeUpdateService(
        walletId: Data,
        proTxHash: Data,
        operatorKeyIndex: UInt32,
        platformP2PPort: UInt16? = nil,
        operatorPayoutAddress: String? = nil
    ) async throws -> Data {
        guard isConfigured, handle != NULL_HANDLE,
            walletId.count == 32, proTxHash.count == 32
        else {
            throw PlatformWalletError.invalidParameter(
                "Manager not configured, or wallet id / proTxHash not 32 bytes")
        }

        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) { () -> Data in
            // Resolver-backed signer: derives the operator key (and signs
            // the funding inputs) with the mnemonic fetched from the
            // Keychain inside the resolver vtable Rust-side. Kept alive
            // across the synchronous FFI call, whose callback fires during it.
            let resolver = MnemonicResolver()
            var txidTuple: (
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
                UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
            ) = (
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            )
            let ffiResult = withExtendedLifetime(resolver) { () -> PlatformWalletFFIResult in
                walletId.withUnsafeBytes { (widRaw: UnsafeRawBufferPointer) -> PlatformWalletFFIResult in
                    proTxHash.withUnsafeBytes { (ptRaw: UnsafeRawBufferPointer) -> PlatformWalletFFIResult in
                        func call(_ payoutPtr: UnsafePointer<CChar>?) -> PlatformWalletFFIResult {
                            platform_wallet_manager_masternode_update_service(
                                handle,
                                widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                                ptRaw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                                operatorKeyIndex,
                                platformP2PPort != nil,
                                platformP2PPort ?? 0,
                                payoutPtr,
                                resolver.handle,
                                &txidTuple
                            )
                        }
                        if let operatorPayoutAddress {
                            return operatorPayoutAddress.withCString { call($0) }
                        }
                        return call(nil)
                    }
                }
            }
            let result = PlatformWalletResult(ffiResult)
            guard result.isSuccess else {
                throw PlatformWalletError(result: result)
            }
            return Swift.withUnsafeBytes(of: &txidTuple) { Data($0) }
        }.value
    }

    /// Prepare — but do not broadcast — the same ProUpServTx
    /// `masternodeUpdateService` would send, so the host can show the
    /// transaction before the user commits to it.
    ///
    /// The returned token owns a signed transaction whose inputs are
    /// reserved: broadcast it with
    /// `ManagedCoreWallet.broadcastTransactionWithOutcome(_:)`, or let it
    /// deinit — which abandons it and releases the reservation. Its `fee`
    /// and `serializedData()` describe exactly what a broadcast would send.
    public func masternodePrepareUpdateService(
        walletId: Data,
        proTxHash: Data,
        operatorKeyIndex: UInt32,
        platformP2PPort: UInt16? = nil,
        operatorPayoutAddress: String? = nil
    ) async throws -> FinalizedCoreTransaction {
        guard isConfigured, handle != NULL_HANDLE,
            walletId.count == 32, proTxHash.count == 32
        else {
            throw PlatformWalletError.invalidParameter(
                "Manager not configured, or wallet id / proTxHash not 32 bytes")
        }

        let handle = self.handle
        // Only the raw handle crosses the task boundary; the owning token is
        // built here, so a thrown error can't strand it.
        let transactionHandle = try await Task.detached(priority: .userInitiated) { () -> Handle in
            let resolver = MnemonicResolver()
            var outHandle: Handle = NULL_HANDLE
            let ffiResult = withExtendedLifetime(resolver) { () -> PlatformWalletFFIResult in
                walletId.withUnsafeBytes { (widRaw: UnsafeRawBufferPointer) -> PlatformWalletFFIResult in
                    proTxHash.withUnsafeBytes { (ptRaw: UnsafeRawBufferPointer) -> PlatformWalletFFIResult in
                        func call(_ payoutPtr: UnsafePointer<CChar>?) -> PlatformWalletFFIResult {
                            platform_wallet_manager_masternode_prepare_update_service(
                                handle,
                                widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                                ptRaw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                                operatorKeyIndex,
                                platformP2PPort != nil,
                                platformP2PPort ?? 0,
                                payoutPtr,
                                resolver.handle,
                                &outHandle
                            )
                        }
                        if let operatorPayoutAddress {
                            return operatorPayoutAddress.withCString { call($0) }
                        }
                        return call(nil)
                    }
                }
            }
            let result = PlatformWalletResult(ffiResult)
            guard result.isSuccess else {
                throw PlatformWalletError(result: result)
            }
            return outHandle
        }.value

        return try FinalizedCoreTransaction(handle: transactionHandle)
    }
}

/// Which wallet key signs a masternode (evonode) credit withdrawal.
public enum MasternodeWithdrawalSigningKey: Sendable, Equatable {
    /// The `ProviderOwnerKeys` key — pays the registered payout address only.
    case owner
    /// The payout-script (identity `TRANSFER`) key — any destination.
    case transfer
}

/// Preflight for a masternode credit withdrawal: which signing keys this
/// wallet holds and where an owner-key claim is paid. See
/// `PlatformWalletManager.masternodeWithdrawalKeys(walletId:proTxHash:)`.
public struct MasternodeWithdrawalKeys: Sendable, Equatable {
    /// `ProviderOwnerKeys` index of the masternode's owner key when this
    /// wallet holds it; `nil` otherwise.
    public let ownerKeyIndex: UInt32?
    /// This wallet holds the payout-script key, so the destination may be
    /// changed.
    public let transferKeyInWallet: Bool
    /// Registered payout address, or `nil` when the node has no encodable
    /// payout script.
    public let payoutAddress: String?

    public init(ownerKeyIndex: UInt32?, transferKeyInWallet: Bool, payoutAddress: String?) {
        self.ownerKeyIndex = ownerKeyIndex
        self.transferKeyInWallet = transferKeyInWallet
        self.payoutAddress = payoutAddress
    }

    public var ownerKeyInWallet: Bool { ownerKeyIndex != nil }

    /// At least one wallet-held key can sign a withdrawal.
    public var canWithdraw: Bool { ownerKeyInWallet || transferKeyInWallet }

    /// The destination may differ from the payout address.
    public var canChooseDestination: Bool { transferKeyInWallet }

    /// The key a claim should sign with: the transfer key when available
    /// (it permits any destination), else the owner key.
    public var preferredSigningKey: MasternodeWithdrawalSigningKey? {
        if transferKeyInWallet { return .transfer }
        if ownerKeyInWallet { return .owner }
        return nil
    }
}
