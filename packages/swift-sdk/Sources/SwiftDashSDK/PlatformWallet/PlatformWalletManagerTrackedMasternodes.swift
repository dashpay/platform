import DashSDKFFI
import Foundation

/// What the host can do with a masternode given the key roles it holds for
/// it. Computed in Rust (`platform_wallet_masternode_capabilities`) so iOS
/// and Android gate actions identically.
public struct MasternodeCapabilities: Sendable, Equatable {
    /// Withdraw the owner identity's claimable balance (owner key or the
    /// payout-address key).
    public let canWithdraw: Bool
    /// Cast governance / contested-resource votes.
    public let canVote: Bool
    /// Sign ProUpServTx (operator BLS key).
    public let canUpdateService: Bool
    /// Prove which Tenderdash node this is (no wallet action uses it).
    public let identifiesPlatformNode: Bool

    /// Capabilities for the key roles the host holds.
    public init(holding roles: Set<MasternodeKeyRole>) {
        let mask = roles.reduce(UInt8(0)) { $0 | (1 << $1.rawValue) }
        var bits: UInt8 = 0
        var result = platform_wallet_masternode_capabilities(mask, &bits)
        platform_wallet_ffi_result_free(&result)
        canWithdraw = bits & 1 != 0
        canVote = bits & (1 << 1) != 0
        canUpdateService = bits & (1 << 2) != 0
        identifiesPlatformNode = bits & (1 << 3) != 0
    }
}

extension PlatformWalletManager {
    /// Whether tracked masternodes survive an app restart with the
    /// configured persistence backend. When `false` (a host that didn't
    /// wire the tracked-masternode persistence callbacks), tracking still
    /// works but is session-scoped.
    public var trackedMasternodesAreDurable: Bool {
        persistenceCapabilities.contains(
            PlatformWalletPersistenceCapabilities.trackedMasternodes)
    }

    /// Track the masternode `proTxHash` (32 WIRE-order bytes, as
    /// `MasternodeLocateMatch.proTxHash` carries it) independently of any
    /// wallet, with an optional label. Local — seeds the record from the
    /// current masternode list; call `refreshTrackedMasternode` afterwards
    /// for the Platform / registration details. Returns the new record
    /// (`source == .tracked`). Throws `.invalidParameter` when already
    /// tracked.
    @discardableResult
    public func trackMasternode(
        proTxHash: Data,
        label: String? = nil
    ) throws -> PlatformMasternode {
        try trackedEntryCall(proTxHash: proTxHash) { handle, hashPtr, out, count in
            if let label, !label.isEmpty {
                return label.withCString { cLabel in
                    platform_wallet_manager_track_masternode(handle, hashPtr, cLabel, out, count)
                }
            }
            return platform_wallet_manager_track_masternode(handle, hashPtr, nil, out, count)
        }
    }

    /// Stop tracking. Returns whether a row existed. Keys the app stored
    /// for this node live in ITS secure storage and are the app's to
    /// delete.
    @discardableResult
    public func untrackMasternode(proTxHash: Data) throws -> Bool {
        guard isConfigured, handle != NULL_HANDLE, proTxHash.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "Manager not configured, or proTxHash not 32 bytes")
        }
        var removed = false
        let ffiResult = proTxHash.withUnsafeBytes { (raw: UnsafeRawBufferPointer) -> PlatformWalletFFIResult in
            platform_wallet_manager_untrack_masternode(
                handle, raw.baseAddress?.assumingMemoryBound(to: UInt8.self), &removed)
        }
        let result = PlatformWalletResult(ffiResult)
        guard result.isSuccess else {
            throw PlatformWalletError(result: result)
        }
        return removed
    }

    /// Rename a tracked masternode (`nil` / blank clears the label).
    public func setTrackedMasternodeLabel(proTxHash: Data, label: String?) throws {
        guard isConfigured, handle != NULL_HANDLE, proTxHash.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "Manager not configured, or proTxHash not 32 bytes")
        }
        let ffiResult = proTxHash.withUnsafeBytes { (raw: UnsafeRawBufferPointer) -> PlatformWalletFFIResult in
            let hashPtr = raw.baseAddress?.assumingMemoryBound(to: UInt8.self)
            if let label, !label.isEmpty {
                return label.withCString { cLabel in
                    platform_wallet_manager_set_tracked_masternode_label(handle, hashPtr, cLabel)
                }
            }
            return platform_wallet_manager_set_tracked_masternode_label(handle, hashPtr, nil)
        }
        let result = PlatformWalletResult(ffiResult)
        guard result.isSuccess else {
            throw PlatformWalletError(result: result)
        }
    }

    /// Every tracked masternode (`source == .tracked`), status resolved
    /// against the CURRENT masternode list, sorted by when they were
    /// tracked. Empty when nothing is tracked or the manager isn't
    /// configured. Throws when the stored list cannot be read, which is not
    /// an empty one. Same record shape as `masternodes(for:)`, so list UIs
    /// render both with one code path.
    public func trackedMasternodes() throws -> [PlatformMasternode] {
        guard isConfigured, handle != NULL_HANDLE else { return [] }
        var outEntries: UnsafePointer<MasternodeEntryV2FFI>?
        var outCount: UInt = 0
        let ffiResult = platform_wallet_manager_list_tracked_masternodes(
            handle, &outEntries, &outCount)
        let result = PlatformWalletResult(ffiResult)
        guard result.isSuccess else {
            throw PlatformWalletError(result: result)
        }
        guard let entries = outEntries, outCount > 0 else { return [] }
        defer {
            platform_wallet_manager_free_masternodes_v2(
                UnsafeMutablePointer(mutating: entries), outCount)
        }
        return Self.masternodeModels(from: entries, count: Int(outCount))
    }

    /// Refresh everything the wallet layer can learn about a tracked
    /// masternode — its list entry (only while the masternode list follows
    /// the chain; while SPV catches up the cached entry stays and the
    /// returned status is Unknown (`3`)), its Platform owner / operator
    /// identities (owner + payout key hashes, claimable balance) and, once,
    /// its ProRegTx (registration height, collateral). Network; runs on a
    /// detached task. Partial results are kept even when a step fails (the
    /// error is still thrown).
    @discardableResult
    public func refreshTrackedMasternode(proTxHash: Data) async throws -> PlatformMasternode {
        guard isConfigured, handle != NULL_HANDLE, proTxHash.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "Manager not configured, or proTxHash not 32 bytes")
        }
        let handle = self.handle
        return try await Task.detached(priority: .userInitiated) { () -> PlatformMasternode in
            var outEntries: UnsafePointer<MasternodeEntryV2FFI>?
            var outCount: UInt = 0
            let ffiResult = proTxHash.withUnsafeBytes { (raw: UnsafeRawBufferPointer) -> PlatformWalletFFIResult in
                platform_wallet_manager_refresh_tracked_masternode(
                    handle,
                    raw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                    &outEntries,
                    &outCount)
            }
            let result = PlatformWalletResult(ffiResult)
            guard result.isSuccess else {
                throw PlatformWalletError(result: result)
            }
            guard let entries = outEntries, outCount > 0 else {
                throw PlatformWalletError.notFound("refresh returned no record")
            }
            defer {
                platform_wallet_manager_free_masternodes_v2(
                    UnsafeMutablePointer(mutating: entries), outCount)
            }
            guard let record = Self.masternodeModels(from: entries, count: Int(outCount)).first
            else {
                throw PlatformWalletError.notFound("refresh returned no record")
            }
            return record
        }.value
    }

    /// Withdraw from a TRACKED masternode's owner identity with a
    /// host-supplied key. `role` is `.owner` (pays the registered payout
    /// address; `destinationAddress` must be nil) or `.ownerPayout`
    /// (destination optional, defaults to the payout address itself).
    /// `key` is the private key text as the user holds it — WIF or 64-char
    /// hex; it is passed through for this one signing call and never
    /// retained. Returns the identity's new balance in credits.
    ///
    /// `.masternodeWithdrawalUnconfirmed` carries the same do-NOT-retry
    /// contract as the wallet-scoped withdraw: re-read the claimable
    /// balance before anything else.
    ///
    /// The call is one of the manager's admitted native operations:
    /// `shutdown()` waits for a running withdrawal before it destroys the
    /// native manager. A withdrawal started once shutdown has begun throws
    /// `PlatformWalletError.invalidParameter` (the manager is no longer
    /// configured) and reaches no native call.
    public func trackedMasternodeWithdraw(
        proTxHash: Data,
        amountCredits: UInt64,
        role: MasternodeKeyRole,
        key: String,
        destinationAddress: String? = nil
    ) async throws -> UInt64 {
        try await trackedMasternodeWithdraw(
            proTxHash: proTxHash, amountCredits: amountCredits, role: role, key: key,
            destinationAddress: destinationAddress, waitEvidence: .discard
        ).value
    }

    /// ``trackedMasternodeWithdraw(proTxHash:amountCredits:role:key:destinationAddress:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// new balance. Refuses, fails and succeeds exactly as the plain call
    /// does, `.masternodeWithdrawalUnconfirmed` included.
    ///
    /// Its one step, ``WalletWriteStep/identityCreditWithdrawal``, always
    /// holds what the wait established: this write gives no absent reason.
    public func trackedMasternodeWithdrawWithWaitResult(
        proTxHash: Data,
        amountCredits: UInt64,
        role: MasternodeKeyRole,
        key: String,
        destinationAddress: String? = nil
    ) async throws -> WalletWriteResult<UInt64> {
        let (value, evidence) = try await trackedMasternodeWithdraw(
            proTxHash: proTxHash, amountCredits: amountCredits, role: role, key: key,
            destinationAddress: destinationAddress, waitEvidence: .keepWalletWrite)
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func trackedMasternodeWithdraw<Evidence>(
        proTxHash: Data,
        amountCredits: UInt64,
        role: MasternodeKeyRole,
        key: String,
        destinationAddress: String?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: UInt64, evidence: Evidence) {
        guard isConfigured, handle != NULL_HANDLE, proTxHash.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "Manager not configured, or proTxHash not 32 bytes")
        }
        let calls = nativeMasternodeWithdrawalCalls
        // Admitted through the native call and the conversion of its result,
        // the evidence included, as `castMasternodeContestedResourceVote` is:
        // `shutdown()` waits for it instead of destroying the manager under
        // it. The key text is captured by the admitted task and pinned by its
        // `withCString` for the call.
        return try await withAdmittedNativeOperation("trackedMasternodeWithdraw") {
            handle -> (value: UInt64, evidence: Evidence) in
            var newBalance: UInt64 = 0
            return try waitEvidence.walletCall({ waitResultOut in
                proTxHash.withUnsafeBytes { (raw: UnsafeRawBufferPointer) -> PlatformWalletFFIResult in
                    let hashPtr = raw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    return key.withCString { cKey in
                        if let destination = destinationAddress {
                            return destination.withCString { cDest in
                                calls.trackedWithdraw(
                                    handle, hashPtr, amountCredits, role.rawValue, cKey, cDest,
                                    &newBalance, waitResultOut)
                            }
                        }
                        return calls.trackedWithdraw(
                            handle, hashPtr, amountCredits, role.rawValue, cKey, nil, &newBalance,
                            waitResultOut)
                    }
                }
            }, value: { newBalance })
        }
    }

    /// Unban / update-service for a tracked masternode: broadcast a
    /// ProUpServTx re-asserting its current service values — which revives
    /// it if it is PoSe-banned — signed with the host-vaulted operator key
    /// text (64-char hex or 32-byte base64). The L1 network fee is funded
    /// from `walletId`'s core funds, so this call — unlike
    /// `trackedMasternodeWithdraw` — also signs wallet inputs through the
    /// mnemonic resolver.
    ///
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
    public func trackedMasternodeUpdateService(
        walletId: Data,
        proTxHash: Data,
        operatorKey: String,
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
            // Resolver-backed signer for the funding inputs; the operator
            // key itself is the host-supplied text, never the wallet's.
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
                        operatorKey.withCString { cKey -> PlatformWalletFFIResult in
                            func call(_ payoutPtr: UnsafePointer<CChar>?) -> PlatformWalletFFIResult {
                                platform_wallet_manager_tracked_masternode_update_service(
                                    handle,
                                    widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                                    ptRaw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                                    cKey,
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
            }
            let result = PlatformWalletResult(ffiResult)
            guard result.isSuccess else {
                throw PlatformWalletError(result: result)
            }
            return Swift.withUnsafeBytes(of: &txidTuple) { Data($0) }
        }.value
    }

    /// Prepare — but do not broadcast — the same ProUpServTx
    /// `trackedMasternodeUpdateService` would send, so the host can show the
    /// transaction before the user commits to it.
    ///
    /// Ownership matches `masternodePrepareUpdateService`: the returned
    /// token holds a signed transaction with reserved inputs — broadcast it,
    /// or let it deinit, which abandons it and releases the reservation.
    public func trackedMasternodePrepareUpdateService(
        walletId: Data,
        proTxHash: Data,
        operatorKey: String,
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
                        operatorKey.withCString { cKey -> PlatformWalletFFIResult in
                            func call(_ payoutPtr: UnsafePointer<CChar>?) -> PlatformWalletFFIResult {
                                platform_wallet_manager_tracked_masternode_prepare_update_service(
                                    handle,
                                    widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                                    ptRaw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                                    cKey,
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
            }
            let result = PlatformWalletResult(ffiResult)
            guard result.isSuccess else {
                throw PlatformWalletError(result: result)
            }
            return outHandle
        }.value

        return try FinalizedCoreTransaction(handle: transactionHandle)
    }

    // MARK: - Shared marshalling

    /// One-entry-call helper for FFI functions returning a masternode
    /// entry array.
    private func trackedEntryCall(
        proTxHash: Data,
        _ call: (
            Handle,
            UnsafePointer<UInt8>?,
            UnsafeMutablePointer<UnsafePointer<MasternodeEntryV2FFI>?>,
            UnsafeMutablePointer<UInt>
        ) -> PlatformWalletFFIResult
    ) throws -> PlatformMasternode {
        guard isConfigured, handle != NULL_HANDLE, proTxHash.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "Manager not configured, or proTxHash not 32 bytes")
        }
        var outEntries: UnsafePointer<MasternodeEntryV2FFI>?
        var outCount: UInt = 0
        let ffiResult = proTxHash.withUnsafeBytes { (raw: UnsafeRawBufferPointer) -> PlatformWalletFFIResult in
            call(
                handle,
                raw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                &outEntries,
                &outCount)
        }
        let result = PlatformWalletResult(ffiResult)
        guard result.isSuccess else {
            throw PlatformWalletError(result: result)
        }
        guard let entries = outEntries, outCount > 0 else {
            throw PlatformWalletError.notFound("no record returned")
        }
        defer {
            platform_wallet_manager_free_masternodes_v2(
                UnsafeMutablePointer(mutating: entries), outCount)
        }
        guard let record = Self.masternodeModels(from: entries, count: Int(outCount)).first else {
            throw PlatformWalletError.notFound("no record returned")
        }
        return record
    }
}
