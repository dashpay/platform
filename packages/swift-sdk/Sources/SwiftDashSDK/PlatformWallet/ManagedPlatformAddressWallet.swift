import Foundation
import DashSDKFFI

/// Platform address wallet for balance queries, transfers, and withdrawals.
///
/// Obtained via `ManagedPlatformWallet.platformAddressWallet()`.
/// Background BLAST syncing is owned by `PlatformWalletManager`.
///
/// Shutdown: the async calls (the transfers, the withdrawals and their
/// preflights, the balance history and every P2PQKH call) hold the
/// native-operation admission of the manager the wallet came from, from
/// before their native call until their result is converted, as the
/// manager's own async calls do. That manager's `shutdown()` waits for
/// them, its synchronous native entry points (`deleteWallet`, ...) refuse
/// meanwhile, and once its shutdown has begun they throw
/// `PlatformWalletError.invalidHandle` without reaching native code.
/// Cancelling the calling task does not end the admission early. The
/// asset-lock fundings, fresh or resumed, are not admitted (see
/// `fundFromAssetLock`), nor are the synchronous reads, which read memory
/// and write nothing. Each `...WithWaitResult` form is admitted, or not, as
/// its plain form is. A wallet whose manager was released, or that no
/// manager made, runs every call unadmitted.
///
/// `@unchecked Sendable`: the underlying Rust handle is guarded by
/// `platform-wallet-ffi`'s internal `HandleStorage` (parking_lot RwLock),
/// so dispatching method calls across threads is safe. The Swift side
/// only borrows the opaque pointer. `manager` is written once at `init`
/// (weak loads are atomic).
public final class ManagedPlatformAddressWallet: @unchecked Sendable {
    let handle: Handle

    /// The manager whose native-operation admission the async calls hold;
    /// `nil` for a wallet no manager made. Weak, so an address wallet does
    /// not keep its manager alive.
    weak var manager: PlatformWalletManager?

    init(handle: Handle, manager: PlatformWalletManager? = nil) {
        self.handle = handle
        self.manager = manager
    }

    deinit {
        platform_address_wallet_destroy(handle).discard()
    }

    // MARK: - Balance queries

    /// Platform address with its credit balance.
    public struct AddressBalance: Sendable {
        /// Address type (0 = P2PKH).
        public let addressType: UInt8
        /// 20-byte address hash.
        public let hash: Data
        /// Credit balance.
        public let balance: UInt64
    }

    /// Get total platform credits across all addresses, the wallet's own
    /// P2PQKH ones (`p2pqkhBalance()`) included.
    ///
    /// A P2PQKH address no proof has spoken for yet adds nothing: while
    /// `p2pqkhBalance().unprovenAddresses` is above zero, the total may leave
    /// credits out.
    public func totalCredits() throws -> UInt64 {
        var credits: UInt64 = 0
        try platform_address_wallet_total_credits(handle, &credits).check()
        return credits
    }

    /// The per-input minimum credit amount (`min_input_amount`) the chain
    /// enforces for address-funds transitions, read from the wallet's
    /// current platform version on the Rust side.
    ///
    /// This is the same floor the Rust transfer/withdraw auto-selectors use
    /// to drop sub-minimum "dust" inputs (DPP rejects any address-funds
    /// input below it, so an address whose balance is under this can't be
    /// spent on its own). UI that gates a transfer/withdraw should sum only
    /// balances `>= this` so the enabled/disabled decision matches what
    /// Rust will actually consume — rather than mirroring the `100_000`
    /// protocol constant in Swift, which would drift if the version
    /// changed it.
    public func minInputAmount() throws -> UInt64 {
        var amount: UInt64 = 0
        try platform_address_wallet_min_input_amount(handle, &amount).check()
        return amount
    }

    /// The per-output minimum credit amount (`min_output_amount`) the chain
    /// enforces for address-funds transitions, read from the wallet's
    /// current platform version on the Rust side.
    ///
    /// DPP rejects any address-funds output below this floor, so a transfer
    /// that sends a single output under it fails structure validation after
    /// submit. UI that gates a transfer should require the requested amount
    /// to reach this (and explain why when it doesn't) so the
    /// enabled/disabled decision matches what DPP will accept — rather than
    /// mirroring the protocol constant in Swift, which would drift if the
    /// version changed it. Companion to `minInputAmount()`.
    public func minOutputAmount() throws -> UInt64 {
        var amount: UInt64 = 0
        try platform_address_wallet_min_output_amount(handle, &amount).check()
        return amount
    }

    /// The wallet's P2PKH platform addresses with their cached balances.
    ///
    /// Not the wallet's full balance: its own post-quantum (P2PQKH)
    /// addresses are left out. `p2pqkhAddresses()` lists those, and
    /// `totalCredits()` counts both.
    public func addressesWithBalances() throws -> [AddressBalance] {
        var entriesPtr: UnsafeMutablePointer<AddressBalanceEntryFFI>?
        var count: UInt = 0
        try platform_address_wallet_addresses_with_balances(handle, &entriesPtr, &count).check()

        defer {
            platform_address_wallet_free_address_balances(entriesPtr, count)
        }

        guard let entries = entriesPtr, count > 0 else {
            return []
        }

        return (0..<Int(count)).map { i in
            let entry = entries[i]
            let hashData = withUnsafeBytes(of: entry.address.hash) { Data($0) }
            return AddressBalance(
                addressType: entry.address.address_type,
                hash: hashData,
                balance: entry.balance
            )
        }
    }

    // MARK: - Balance history

    /// One balance change of a wallet address in Platform's recent (not yet
    /// compacted) zone. Part of `BalanceHistory`.
    public struct BalanceHistoryEntry: Sendable, Equatable {
        public enum Change: Sendable, Equatable {
            /// The block set the balance to this many credits.
            case set(UInt64)
            /// The block added this many credits.
            case added(UInt64)
        }

        public let blockHeight: UInt64
        /// Address type, the first byte of the address's storage form
        /// (0 = P2PKH, 1 = P2SH, 2 = P2PQKH, 3 = P2PQSH).
        public let addressType: UInt8
        /// Address hash: 20 bytes for P2PKH and P2SH, 32 for P2PQKH and
        /// P2PQSH.
        public let hash: Data
        /// DIP-0018 bech32m form of the address on the wallet's network,
        /// encoded by Rust.
        public let address: String
        public let change: Change
    }

    /// One compacted balance change of a wallet address: a block range merged
    /// into one change. Part of `BalanceHistory`.
    public struct CompactedBalanceHistoryEntry: Sendable, Equatable {
        /// One addition inside the range.
        public struct Addition: Sendable, Equatable {
            public let blockHeight: UInt64
            public let credits: UInt64
        }

        public enum Change: Sendable, Equatable {
            /// The range ended with the balance set to this many credits.
            case setFinal(UInt64)
            /// The range only added to the balance: `total` (computed in
            /// Rust) and each addition, newest block first.
            case additions(total: UInt64, entries: [Addition])
        }

        public let startBlockHeight: UInt64
        public let endBlockHeight: UInt64
        /// Address type, the first byte of the address's storage form
        /// (0 = P2PKH, 1 = P2SH, 2 = P2PQKH, 3 = P2PQSH).
        public let addressType: UInt8
        /// Address hash: 20 bytes for P2PKH and P2SH, 32 for P2PQKH and
        /// P2PQSH.
        public let hash: Data
        /// DIP-0018 bech32m form of the address on the wallet's network,
        /// encoded by Rust.
        public let address: String
        public let change: Change
    }

    /// The balance change history of this wallet's platform addresses, from
    /// one `balanceHistory(includeCompacted:minProvedHeight:)` call.
    public struct BalanceHistory: Sendable, Equatable {
        /// Changes in Platform's recent (not yet compacted) zone, newest
        /// block first.
        public let recent: [BalanceHistoryEntry]
        /// Compacted ranges, newest range first. Empty unless compacted
        /// history was asked for; no block here is also in `recent`.
        public let compacted: [CompactedBalanceHistoryEntry]
        /// The height the read reached (decided in Rust). Pass it as the
        /// `minProvedHeight` of the next read of a history that shows this
        /// one, so that read never uses an older page.
        public let provedHeight: UInt64
    }

    /// Runs the blocking history export off Swift's cooperative pool, like
    /// `SDK.performBlockingQuery`: each call parks a GCD thread, not a
    /// cooperative one, for its network round trips.
    private static let historyQueue = DispatchQueue(
        label: "org.dash.swift-dash-sdk.platform-address-history",
        qos: .userInitiated,
        attributes: .concurrent)

    /// Balance changes of this wallet's platform addresses: the P2PKH ones of
    /// every platform payment account and its own post-quantum (P2PQKH) ones.
    /// Reads the recent zone, and the compacted zone too when
    /// `includeCompacted` is set.
    ///
    /// `minProvedHeight` is the `provedHeight` of the history already shown
    /// (0 for a first read): the read starts its height floor there, so it
    /// never uses a page older than what is on screen. A read that cannot
    /// get a page at its floor throws
    /// `PlatformWalletError.balanceHistoryInconsistentHeights` (code 83):
    /// every attempt for one page got a successfully fetched,
    /// proof-verified reply, each below the floor. Errors from the SDK itself
    /// (its own stale-node rejection, transport or proof failures) keep
    /// their existing mapping.
    ///
    /// Paging, the wallet-address filter, the height floor and its retries,
    /// the reconciliation of the two zones (a recent block a compacted range
    /// covers shows once, in `compacted`), the ordering, each range's total
    /// and each address's bech32m form all happen in `platform-wallet`
    /// (`PlatformAddressWallet::balance_history`). Each page is
    /// proof-verified, so the call goes through the network.
    public func balanceHistory(includeCompacted: Bool, minProvedHeight: UInt64) async throws -> BalanceHistory {
        try await withManagerAdmission("platformAddressBalanceHistory") {
            try await withCheckedThrowingContinuation { continuation in
                Self.historyQueue.async { [self] in
                    do {
                        // `self` is captured strongly: `deinit` destroys the
                        // handle, so the wallet must outlive the FFI call.
                        let history = try withExtendedLifetime(self) {
                            try Self.readBalanceHistory(
                                handle: handle, includeCompacted: includeCompacted,
                                minProvedHeight: minProvedHeight)
                        }
                        continuation.resume(returning: history)
                    } catch {
                        continuation.resume(throwing: error)
                    }
                }
            }
        }
    }

    /// Call the history export and copy both arrays into Swift values,
    /// freeing them before returning on every path.
    private static func readBalanceHistory(
        handle: Handle, includeCompacted: Bool, minProvedHeight: UInt64
    ) throws -> BalanceHistory {
        var recentPtr: UnsafeMutablePointer<TypedAddressBalanceChangeEntryFFI>?
        var recentCount: UInt = 0
        var compactedPtr: UnsafeMutablePointer<TypedCompactedAddressBalanceChangeEntryFFI>?
        var compactedCount: UInt = 0
        var provedHeight: UInt64 = 0
        try platform_address_wallet_balance_history_typed(
            handle, includeCompacted, minProvedHeight, &recentPtr, &recentCount, &compactedPtr,
            &compactedCount, &provedHeight
        ).check()
        defer {
            platform_address_wallet_free_balance_history_typed(
                recentPtr, recentCount, compactedPtr, compactedCount)
        }
        return BalanceHistory(
            recent: try recentEntries(recentPtr, count: recentCount),
            compacted: try compactedEntries(compactedPtr, count: compactedCount),
            provedHeight: provedHeight
        )
    }

    static func recentEntries(
        _ entries: UnsafeMutablePointer<TypedAddressBalanceChangeEntryFFI>?, count: UInt
    ) throws -> [BalanceHistoryEntry] {
        guard let entries, count > 0 else { return [] }
        return try (0..<Int(count)).map { i in
            let entry = entries[i]
            let change: BalanceHistoryEntry.Change
            switch entry.kind {
            case 0: change = .set(entry.credits)  // ADDRESS_BALANCE_CHANGE_KIND_FFI_SET
            case 1: change = .added(entry.credits)  // ADDRESS_BALANCE_CHANGE_KIND_FFI_ADDED
            default:
                throw PlatformWalletError.deserialization(
                    "Unknown balance change kind \(entry.kind)"
                )
            }
            let (addressType, hash) = try typeAndHash(
                ofStorageBytes: withUnsafeBytes(of: entry.address) {
                    Data($0.prefix(Int(entry.address_len)))
                })
            return BalanceHistoryEntry(
                blockHeight: entry.block_height,
                addressType: addressType,
                hash: hash,
                address: try addressString(entry.address_bech32m),
                change: change
            )
        }
    }

    static func compactedEntries(
        _ entries: UnsafeMutablePointer<TypedCompactedAddressBalanceChangeEntryFFI>?, count: UInt
    ) throws -> [CompactedBalanceHistoryEntry] {
        guard let entries, count > 0 else { return [] }
        return try (0..<Int(count)).map { i in
            let entry = entries[i]
            let change: CompactedBalanceHistoryEntry.Change
            switch entry.kind {
            case 0:  // COMPACTED_ADDRESS_BALANCE_CHANGE_KIND_FFI_SET_FINAL
                change = .setFinal(entry.credits)
            case 1:  // COMPACTED_ADDRESS_BALANCE_CHANGE_KIND_FFI_ADDITIONS
                var additions: [CompactedBalanceHistoryEntry.Addition] = []
                if let additionsPtr = entry.additions, entry.additions_count > 0 {
                    additions = (0..<Int(entry.additions_count)).map { j in
                        CompactedBalanceHistoryEntry.Addition(
                            blockHeight: additionsPtr[j].block_height,
                            credits: additionsPtr[j].credits
                        )
                    }
                }
                change = .additions(total: entry.credits, entries: additions)
            default:
                throw PlatformWalletError.deserialization(
                    "Unknown compacted balance change kind \(entry.kind)"
                )
            }
            let (addressType, hash) = try typeAndHash(
                ofStorageBytes: withUnsafeBytes(of: entry.address) {
                    Data($0.prefix(Int(entry.address_len)))
                })
            return CompactedBalanceHistoryEntry(
                startBlockHeight: entry.start_block_height,
                endBlockHeight: entry.end_block_height,
                addressType: addressType,
                hash: hash,
                address: try addressString(entry.address_bech32m),
                change: change
            )
        }
    }

    /// A history entry's storage bytes split into the type byte and the hash.
    private static func typeAndHash(ofStorageBytes bytes: Data) throws -> (UInt8, Data) {
        guard let addressType = bytes.first else {
            throw PlatformWalletError.deserialization("Balance history entry without an address")
        }
        return (addressType, Data(bytes.dropFirst()))
    }

    /// Copy a history entry's Rust-encoded address string.
    private static func addressString(_ pointer: UnsafeMutablePointer<CChar>?) throws -> String {
        guard let pointer else {
            throw PlatformWalletError.deserialization("Balance history entry without an address")
        }
        return String(cString: pointer)
    }

    // MARK: - Transfer

    /// One recipient row for `transfer(accountIndex:outputs:signer:)`.
    ///
    /// The 20-byte hash names a P2PKH address only, and from protocol version
    /// 16 no P2PKH or P2SH address may be credited, so a transfer to these
    /// outputs is then refused. Pay through
    /// `transfer(accountIndex:destinations:signer:)`, whose
    /// `PlatformAddressDestinationCredit` names an address of any type.
    public struct TransferOutput: Sendable {
        /// Must be `0` (P2PKH). The platform-address transfer surface
        /// supports P2PKH only: the Rust `TryFrom<PlatformAddressFFI>`
        /// backing `parse_outputs`/`parse_explicit_inputs*` rejects
        /// `address_type = 1` (P2SH) because inputs are signed by a
        /// P2PKH-only `Signer<PlatformAddress>` and recipients on this
        /// surface are always P2PKH. The field stays `UInt8` to mirror the
        /// Rust discriminant layout, but `1` will be rejected by the FFI.
        public let addressType: UInt8
        /// 20-byte address hash.
        public let hash: Data
        /// Credits to send to this address.
        public let credits: UInt64

        public init(addressType: UInt8, hash: Data, credits: UInt64) {
            self.addressType = addressType
            self.hash = hash
            self.credits = credits
        }
    }

    /// Updated balance for an address after a transfer.
    public struct UpdatedBalance: Sendable {
        public let addressType: UInt8
        public let hash: Data
        public let balance: UInt64
        public let nonce: UInt32
        public let accountIndex: UInt32
        public let addressIndex: UInt32
    }

    /// Transfer credits between platform addresses.
    ///
    /// Input selection, the `Σ inputs == Σ outputs` balancing, fee strategy,
    /// and nonce resolution all happen inside the Rust `platform-wallet` crate.
    /// This wrapper marshals the recipient outputs and drives
    /// `platform_address_wallet_transfer` with `INPUT_SELECTION_TYPE_AUTO`:
    ///
    /// - The Rust auto-selector resolves the requested `accountIndex` (key
    ///   class 0), picks the smallest balance-descending covering prefix of its
    ///   funded addresses (skipping sub-`min_input_amount` dust and any address
    ///   that is also a recipient — DPP forbids the same address as both input
    ///   and output), and **partially consumes** the last selected input so the
    ///   surplus stays on the source address. There is no separate change
    ///   output and no change address: the credit-balance model leaves residual
    ///   credits in place on the source addresses.
    /// - The fee strategy is left empty (`nil, 0`); the FFI maps that to
    ///   `[DeductFromInput(0)]`, which the Auto path supports — each recipient
    ///   gets exactly its requested amount and the on-chain fee is deducted from
    ///   the lex-smallest selected input's remaining balance (the selector
    ///   reserves the fee headroom on that input).
    ///
    /// The wrapper still rejects empty/duplicate recipients and a recipient sum
    /// that overflows `UInt64` before the Task detach, so callers get a
    /// synchronous error; the Rust side enforces the same invariants plus typed
    /// diagnostics for insufficient / dust-only / output-collision balances.
    ///
    /// The signer must be able to sign for the auto-selected inputs — i.e.
    /// the `KeychainSigner` resolves their derivation paths via SwiftData + the
    /// wallet mnemonic (the `0xFF` branch in `KeychainSigner.swift`).
    ///
    /// The transfer is one of the wallet's pending operations
    /// (`PlatformWalletManager.pendingOperations(walletId:)`). While its
    /// outcome is not known, a second transfer from the same account, and any
    /// spend from an address it takes from, throws
    /// `PlatformWalletError.pendingOperationInProgress` and nothing is
    /// signed. `.earlierOperationExecuted` means an earlier transfer from
    /// this account turned out to have executed; calling again transfers
    /// again. `.earlierOperationUnattributed` means that nothing shows whether
    /// it did: the user checks the balance before calling again. After an
    /// error whose `payment` class is `.maybeSent`, a node's own refusal
    /// included, do not transfer again until the operation is resolved or the
    /// user gives up on it.
    ///
    /// Returns the addresses that changed. It is empty when the transfer was
    /// proved to have executed by other means than its result, which alone
    /// brings the balances. The wallet's rows then hold them already, or get
    /// them later: the pending operation stays open until they do.
    @discardableResult
    public func transfer(
        accountIndex: UInt32,
        outputs: [TransferOutput],
        signer: KeychainSigner
    ) async throws -> [UpdatedBalance] {
        try await transfer(
            accountIndex: accountIndex, outputs: outputs, signer: signer, waitEvidence: .discard
        ).value
    }

    /// ``transfer(accountIndex:outputs:signer:)`` with the evidence of its
    /// wait (``WalletWriteEvidence``) beside the updated balances. Refuses,
    /// fails and succeeds exactly as the plain call does.
    ///
    /// Its one step, ``WalletWriteStep/addressFundsTransfer``, holds what
    /// the wait established, or ``WalletWriteAbsentWait/provedByLaterRead``
    /// when the wait returned no verified result (it failed, or the node
    /// refused the transition on arrival) and a proved block then held this
    /// call's own transition with result code 0. Only that block shows that
    /// the transfer executed, so the step never carries
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead``.
    public func transferWithWaitResult(
        accountIndex: UInt32,
        outputs: [TransferOutput],
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await transfer(
            accountIndex: accountIndex, outputs: outputs, signer: signer,
            waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func transfer<Evidence>(
        accountIndex: UInt32,
        outputs: [TransferOutput],
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        guard !outputs.isEmpty else {
            throw PlatformWalletError.invalidParameter("outputs is empty")
        }

        // Reject duplicate recipient addresses. Rust's parse_outputs inserts
        // into a `BTreeMap<PlatformAddress, Credits>` keyed by address, so a
        // duplicate would silently overwrite earlier entries. We key on `hash`
        // only: P2PKH/P2SH share the same 20-byte hash space, so the same hash
        // with different `addressType` is still ambiguous.
        let outputHashes = Set(outputs.map { $0.hash })
        guard outputHashes.count == outputs.count else {
            throw PlatformWalletError.invalidParameter(
                "Duplicate recipient addresses in outputs"
            )
        }

        // Validate hashes + reject a recipient sum that overflows UInt64
        // before the Task detach (the protocol's sum check would otherwise
        // reject it Rust-side after the detach + signer pin).
        var totalRecipientCredits: UInt64 = 0
        for out in outputs {
            guard out.hash.count == 20 else {
                throw PlatformWalletError.walletOperation(
                    "TransferOutput.hash must be exactly 20 bytes (got \(out.hash.count))"
                )
            }
            let sum = totalRecipientCredits.addingReportingOverflow(out.credits)
            if sum.overflow {
                throw PlatformWalletError.invalidParameter(
                    "Output credits sum overflowed UInt64"
                )
            }
            totalRecipientCredits = sum.partialValue
        }

        // Marshal the recipient outputs. Rust canonicalises to a
        // `BTreeMap<PlatformAddress, Credits>`, so insertion order here is
        // irrelevant — the Auto path resolves its own fee index against the
        // lex-sorted map.
        let ffiOutputs: [AddressBalanceEntryFFI] = outputs.map { out in
            AddressBalanceEntryFFI(
                address: PlatformAddressFFI(
                    address_type: out.addressType,
                    hash: Self.hashTuple(from: out.hash)
                ),
                balance: out.credits,
                nonce: 0,
                account_index: 0,
                address_index: 0,
                // Request path: names an output amount, carries no
                // persisted balance — the height pin is meaningless here.
                as_of_height: 0
            )
        }

        let handle = self.handle
        let signerHandle = signer.handle
        let outRows = ffiOutputs

        return try await runAdmittedDetached("platformAddressTransfer") {
            () -> (value: [UpdatedBalance], evidence: Evidence) in
            var changeset = PlatformAddressChangeSetFFI(updated: nil, updated_count: 0)
            // `withExtendedLifetime((self, signer))` pins the wallet, whose
            // `deinit` destroys `handle`, and the resolver-backed signer for
            // the entire FFI call. `KeychainSigner` registers its vtable ctx via
            // `Unmanaged.passUnretained(self)`, so a bare `_ = signer` can be
            // elided by the -O optimizer and drop the signer mid-call, causing a
            // use-after-free in the synchronous Rust vtable callback. Mirrors the
            // `withdraw` / `fundFromAssetLock` wrappers.
            //
            // The AUTO path owns input selection and its own fee strategy
            // (`[DeductFromInput(0)]`), so inputs are `nil, 0` (auto-select) and
            // the fee strategy is `nil, 0` (FFI defaults it to
            // `[DeductFromInput(0)]`); mirrors the `withdraw` wrapper.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    outRows.withUnsafeBufferPointer { outBp -> PlatformWalletFFIResult in
                        platform_address_wallet_transfer_with_wait_result(
                            handle,
                            accountIndex,
                            INPUT_SELECTION_TYPE_AUTO,
                            nil,
                            0,
                            nil,
                            0,
                            outBp.baseAddress,
                            UInt(outBp.count),
                            nil,
                            0,
                            signerHandle,
                            &changeset,
                            waitResultOut
                        )
                    }
                }
            }, value: {
                defer { platform_address_wallet_free_changeset(&changeset) }
                return Self.decodeChangeset(&changeset)
            })
        }
    }

    /// Transfer credits between platform addresses, paying destinations of
    /// any address type.
    ///
    /// The typed sibling of `transfer(accountIndex:outputs:signer:)`: each
    /// destination is a `PlatformAddressDestination` (the address's storage
    /// bytes, 21 or 33), so a P2PQKH or P2PQSH address can be paid. A
    /// `TransferOutput` holds a 20-byte hash and so a P2PKH address only,
    /// which protocol version 16 no longer credits. Bridges
    /// `platform_address_wallet_transfer_typed` with AUTO input selection and
    /// the default fee strategy, as the fixed-size overload does.
    ///
    /// Pure marshalling: Rust decodes every destination and refuses a
    /// malformed or repeated one before anything is selected or signed, and
    /// the wallet and the protocol decide which address types may be
    /// credited. Inputs are chosen and signed as for the fixed-size overload.
    /// Those are P2PKH addresses only;
    /// `transferWithP2pqkh(accountIndex:inputs:destinations:signer:storage:)`
    /// spends from the wallet's P2PQKH ones too. It is a pending operation of
    /// the wallet as that overload is, with the same errors and the same
    /// return.
    @discardableResult
    public func transfer(
        accountIndex: UInt32,
        destinations: [PlatformAddressDestinationCredit],
        signer: KeychainSigner
    ) async throws -> [UpdatedBalance] {
        try await transfer(
            accountIndex: accountIndex, destinations: destinations, signer: signer,
            waitEvidence: .discard
        ).value
    }

    /// ``transfer(accountIndex:destinations:signer:)`` with the evidence of
    /// its wait (``WalletWriteEvidence``) beside the updated balances.
    /// Refuses, fails and succeeds exactly as the plain call does.
    ///
    /// Its one step, ``WalletWriteStep/addressFundsTransfer``, holds what
    /// the wait established, or ``WalletWriteAbsentWait/provedByLaterRead``
    /// when the wait returned no verified result (it failed, or the node
    /// refused the transition on arrival) and a proved block then held this
    /// call's own transition with result code 0. Only that block shows that
    /// the transfer executed, so the step never carries
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead``.
    public func transferWithWaitResult(
        accountIndex: UInt32,
        destinations: [PlatformAddressDestinationCredit],
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await transfer(
            accountIndex: accountIndex, destinations: destinations, signer: signer,
            waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func transfer<Evidence>(
        accountIndex: UInt32,
        destinations: [PlatformAddressDestinationCredit],
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        let handle = self.handle
        let signerHandle = signer.handle
        let rows = destinations

        return try await runAdmittedDetached("platformAddressTransfer") {
            () -> (value: [UpdatedBalance], evidence: Evidence) in
            var changeset = PlatformAddressChangeSetFFI(updated: nil, updated_count: 0)
            // `withExtendedLifetime((self, signer))` pins the wallet, whose handle the call
            // uses, and the resolver-backed signer for the entire FFI call.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    PlatformAddressDestinationMarshalling.withCreditRows(rows) { outBp in
                        platform_address_wallet_transfer_typed_with_wait_result(
                            handle,
                            accountIndex,
                            INPUT_SELECTION_TYPE_AUTO,
                            nil,
                            0,
                            nil,
                            0,
                            outBp.baseAddress,
                            UInt(outBp.count),
                            nil,
                            0,
                            signerHandle,
                            &changeset,
                            waitResultOut
                        )
                    }
                }
            }, value: {
                defer { platform_address_wallet_free_changeset(&changeset) }
                return Self.decodeChangeset(&changeset)
            })
        }
    }

    /// Copy a 20-byte `Data` into the fixed-size tuple shape the FFI expects.
    private static func hashTuple(
        from data: Data
    ) -> (
        UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
        UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
    ) {
        let b = [UInt8](data)
        precondition(b.count == 20, "hashTuple requires a 20-byte Data")
        return (
            b[0], b[1], b[2], b[3], b[4],
            b[5], b[6], b[7], b[8], b[9],
            b[10], b[11], b[12], b[13], b[14],
            b[15], b[16], b[17], b[18], b[19]
        )
    }

    // MARK: - Withdraw

    /// Result of `preflightWithdrawal(accountIndex:coreFeePerByte:)`: whether an
    /// AUTO withdrawal of the account can succeed, and — when it can — the net
    /// credits paid out and the reserved transition fee.
    /// What `preflightTransferWithP2pqkh` reports: the fee a transfer whose
    /// inputs Rust chooses would keep, and the most it could send. Every
    /// figure is Rust's.
    public struct TransferPreflight: Sendable, Equatable {
        /// `true` when the account can fund the destinations as given. The
        /// plan's figures are `0` when `false`.
        public let canTransfer: Bool
        /// The most the transfer can be charged, the archive fee included:
        /// what the row that pays the fee keeps for it. Show it as the fee,
        /// and pass it as `maxFeeCredits` to the transfer.
        public let feeReserve: UInt64
        /// How many addresses the transfer draws from.
        public let inputCount: UInt32
        /// How many of them are P2PQKH addresses.
        public let p2pqkhInputCount: UInt32
        /// The largest amount the first destination in address order can
        /// carry with the others as given: with one destination, the most
        /// that can be sent to it. `nil` when Rust could not work it out
        /// (the account can fund no transfer to these destinations, or the
        /// balances could not be read): an unknown limit is not a limit of
        /// zero.
        public let maxSendable: UInt64?
        /// Rust's explanation of why `canTransfer == false`, taken as it is
        /// from the result message; `nil` when `canTransfer == true`.
        public let reason: String?

        init(_ row: TransferPreflightFFI, message: String?) {
            canTransfer = row.can_transfer
            feeReserve = row.fee_reserve
            inputCount = row.input_count
            p2pqkhInputCount = row.p2pqkh_input_count
            // Rust writes 0 for a figure it could not work out.
            maxSendable = row.max_sendable > 0 ? row.max_sendable : nil
            reason = row.can_transfer ? nil : message
        }
    }

    public struct WithdrawalPreflight: Sendable {
        /// `true` when the account can fund an AUTO withdrawal at the current
        /// platform version; `false` for any "can't fund" case (dust-only,
        /// largest input can't cover the fee, net below the minimum
        /// withdrawal, too many inputs, or net above the maximum withdrawal).
        /// The numeric fields are `0` when `false`.
        public let canWithdraw: Bool
        /// Credits the withdrawal reserves for Core (`Σ withdrawable inputs −
        /// estimatedFee` for a full-balance withdrawal, the amount for an
        /// amount withdrawal). From protocol version 14 the Core fee at the
        /// preflight's `coreFeePerByte` comes out of it, so the L1 payout is
        /// lower than this. `0` when `canWithdraw == false`.
        public let netWithdrawable: UInt64
        /// The address-credit-withdrawal transition fee reserved on the
        /// fee-source input. `0` when `canWithdraw == false`.
        public let estimatedFee: UInt64
        /// The Rust side's user-presentable explanation of *why*
        /// `canWithdraw == false`, surfaced verbatim from the FFI result
        /// message (`PlatformWalletError`'s `Display`). Covers both the
        /// permanent "can't fund" cases (dust-only, fee/minimum headroom, too
        /// many inputs, above the maximum) AND the transient "can't confirm
        /// right now" case (the on-chain balance query failed to reach a node
        /// or verify — retryable). `nil` when `canWithdraw == true`. This is the
        /// single source of the reason — the UI must show it rather than
        /// re-deriving a classification in Swift (which would mean mirroring
        /// protocol decisions on the wrong side of the FFI boundary).
        public let reason: String?
        /// How many addresses the withdrawal draws from. Reported only by
        /// `preflightWithdrawal(accountIndex:amountCredits:coreFeePerByte:)`,
        /// `nil` otherwise; `0` when `canWithdraw == false`.
        public let inputCount: UInt32?
        /// The smallest amount a withdrawal may carry at the chosen Core fee
        /// rate, as Rust computed it. Reported only by the amount preflight;
        /// `nil` otherwise, and when Rust could not determine it (the
        /// balances could not be read, or the account cannot fund any
        /// withdrawal).
        public let minWithdrawable: UInt64?
        /// The largest amount the account can withdraw in one transition, as
        /// Rust computed it. Reported only by the amount preflight; `nil`
        /// otherwise, and when Rust could not determine it. Never `0`: an
        /// unknown limit is not a limit of zero.
        public let maxWithdrawable: UInt64?

        /// The row of a full-balance preflight, with the message of its
        /// result, which is the reason when nothing can be withdrawn.
        init(_ row: WithdrawalPreflightFFI, message: String?) {
            canWithdraw = row.can_withdraw
            netWithdrawable = row.net_withdrawable
            estimatedFee = row.estimated_fee
            reason = row.can_withdraw ? nil : message
            inputCount = nil
            minWithdrawable = nil
            maxWithdrawable = nil
        }

        /// The row of an amount preflight, with the message of its result.
        init(_ row: WithdrawalAmountPreflightFFI, message: String?) {
            canWithdraw = row.can_withdraw
            netWithdrawable = row.amount
            estimatedFee = row.estimated_fee
            reason = row.can_withdraw ? nil : message
            inputCount = row.input_count
            // Rust writes 0 for a bound it could not work out (the balances
            // could not be read, or the account cannot fund any withdrawal);
            // that is "unknown", not a limit of zero.
            minWithdrawable = row.min_withdrawable == 0 ? nil : row.min_withdrawable
            maxWithdrawable = row.max_withdrawable == 0 ? nil : row.max_withdrawable
        }
    }

    /// Preflight an AUTO withdrawal of a platform-payment account WITHOUT
    /// signing, broadcasting, or consuming a Core receive address.
    ///
    /// This runs the **same** Rust planning phase the real `withdraw(...)` path
    /// executes (`PlatformAddressWallet::preflight_withdrawal`): it drops
    /// sub-`min_input_amount` dust, estimates the transition fee from the
    /// selected input count, reserves it on the largest-balance input, and
    /// verifies the net clears the minimum withdrawal amount. Gating a UI
    /// submit button on `canWithdraw` keeps it in lockstep with what the spend
    /// path will accept — a small-but-non-dust account that can't cover the fee
    /// reports `canWithdraw == false` here instead of failing after sign.
    ///
    /// The fee estimate depends only on the input/output **counts**, not on any
    /// destination script, so this needs no Core address and touches no receive
    /// pool. It does, however, issue **one DAPI proof query**
    /// (`AddressInfo::fetch_many`) to read the account's authoritative on-chain
    /// balances — the same query the spend path makes again, plans from, and
    /// signs with no further read — so the gate can never approve what the
    /// spend then rejects, even when the wallet's cached balance is stale or
    /// doubled. Because it makes a network
    /// round trip and verifies a GroveDB proof, it **must not run on the main
    /// actor**; this method is `async` and dispatches the FFI call onto a
    /// detached task. Callers driving it from input changes (account/fee
    /// selection) should cancel-and-replace any in-flight call so a slow
    /// response for the previous input can't clobber a newer one.
    ///
    /// A genuine "can't fund" is a normal result (`canWithdraw == false`), NOT
    /// a thrown error. A **transient** network / proof-verification failure is
    /// likewise reported as `canWithdraw == false` (with the SDK error's
    /// message as `reason`) rather than a thrown error — from the UI's
    /// perspective it's "can't confirm right now, retry," not a broken handle.
    /// Only a structural failure — a bad handle or a missing account at
    /// `accountIndex` — throws.
    ///
    /// `coreFeePerByte` must be the rate passed to `withdraw(...)`: from
    /// protocol version 14 the Core fee is carved out of the withdrawn amount,
    /// so the minimum net the preflight enforces is the protocol floor plus
    /// the Core fee at that rate. It has no default, so a preflight cannot
    /// check a different rate from the one the withdrawal submits; pass
    /// `WithdrawalFees.defaultCoreFeePerByte` to both unless the user picks
    /// another rate. Rust reads `0` as that default rate (144), not as a
    /// zero fee, in the preflight and the withdrawal alike. The
    /// platform-side transition fee the preflight reserves does not depend
    /// on it.
    public func preflightWithdrawal(
        accountIndex: UInt32,
        coreFeePerByte: UInt32
    ) async throws -> WithdrawalPreflight {
        // Pin the handle so the detached task's capture is a plain scalar
        // (`Handle` is a raw pointer/int); the caller guarantees this
        // `ManagedPlatformAddressWallet` outlives the awaited call.
        let handle = self.handle
        return try await runAdmittedDetached("platformAddressPreflightWithdrawal") {
            () -> WithdrawalPreflight in
            var out = WithdrawalPreflightFFI(
                can_withdraw: false,
                net_withdrawable: 0,
                estimated_fee: 0
            )
            // The can-withdraw, can't-fund, and can't-confirm-right-now (transient
            // network/proof) outcomes all return a Success-coded result; only a
            // structural failure (bad handle / missing account) is an error code.
            // The non-withdrawable results carry the Rust reason in `message`,
            // which we surface verbatim as `reason`. We construct the result
            // wrapper explicitly (rather than `.check()`) so we can read `.message`
            // BEFORE the wrapper deinits and frees the underlying C string;
            // `throwIfError()` still throws on the structural-failure codes.
            let result = PlatformWalletResult(
                platform_address_wallet_preflight_withdrawal(
                    handle,
                    accountIndex,
                    coreFeePerByte,
                    &out
                )
            )
            try result.throwIfError()
            // Read the message while the wrapper is still alive.
            return WithdrawalPreflight(out, message: result.message)
        }
    }

    /// Preflight a withdrawal of exactly `amountCredits` from a
    /// platform-payment account, without signing, broadcasting or consuming
    /// a Core receive address.
    ///
    /// Rust plans it with the planner `withdraw(accountIndex:coreAddress:
    /// amountCredits:coreFeePerByte:signer:)` runs: it reads the account's
    /// on-chain balances, takes addresses largest first until they cover the
    /// amount and the transition fee, and pays the fee from what stays on the
    /// largest one. `amountCredits` is what leaves Platform; from protocol
    /// version 14 the Core fee at `coreFeePerByte` comes out of it.
    ///
    /// The result's `netWithdrawable` is the amount, `estimatedFee` the
    /// transition fee paid on top of it, and `inputCount` the number of
    /// addresses drawn from. When the amount is outside what the account can
    /// withdraw, `canWithdraw` is `false`, `reason` says so, and
    /// `minWithdrawable` / `maxWithdrawable` carry the range Rust computed;
    /// show those rather than deriving a limit in Swift.
    ///
    /// Like the full-balance preflight, this makes one DAPI proof query, must
    /// not run on the main actor, throws only for a structural failure, and
    /// takes `coreFeePerByte` without a default.
    public func preflightWithdrawal(
        accountIndex: UInt32,
        amountCredits: UInt64,
        coreFeePerByte: UInt32
    ) async throws -> WithdrawalPreflight {
        let handle = self.handle
        return try await runAdmittedDetached("platformAddressPreflightWithdrawal") {
            () -> WithdrawalPreflight in
            var out = WithdrawalAmountPreflightFFI(
                can_withdraw: false,
                amount: 0,
                estimated_fee: 0,
                input_count: 0,
                min_withdrawable: 0,
                max_withdrawable: 0
            )
            // Built explicitly, not with `.check()`, so `message` can be read
            // before the wrapper frees it (see the preflight above).
            let result = PlatformWalletResult(
                platform_address_wallet_preflight_withdrawal_amount(
                    handle,
                    accountIndex,
                    amountCredits,
                    coreFeePerByte,
                    &out
                )
            )
            try result.throwIfError()
            return WithdrawalPreflight(out, message: result.message)
        }
    }

    /// `coreAddress` as the withdrawal exports take it: trimmed, and refused
    /// when empty or holding a NUL byte.
    ///
    /// A Swift String can carry an embedded NUL that survives into the
    /// `withCString` buffer; Rust's `CStr::from_ptr(...).to_str()` stops at
    /// the first NUL, so `valid\0suffix` would withdraw to `valid` while the
    /// Swift value differs.
    static func coreAddressArgument(_ coreAddress: String) throws -> String {
        let trimmed = coreAddress.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            throw PlatformWalletError.invalidParameter("coreAddress is empty")
        }
        guard !trimmed.utf8.contains(0) else {
            throw PlatformWalletError.invalidParameter(
                "coreAddress contains an embedded NUL byte"
            )
        }
        return trimmed
    }

    /// Withdraw this platform-payment account's withdrawable credit
    /// balance to a Core L1 address (less the transition fee).
    ///
    /// `AddressCreditWithdrawalTransition` has no change output, so the
    /// on-chain fee is deducted from the inputs. We drive the Rust side
    /// with `INPUT_SELECTION_TYPE_AUTO`, which on `accountIndex` selects
    /// every funded address whose balance clears the per-input minimum
    /// (sub-minimum "dust" addresses are skipped so they can't sink the
    /// whole transition) and **owns its own fee strategy**: it picks the
    /// largest-balance selected input as the fee source and emits the
    /// matching `DeductFromInput(<that input's index>)`, ignoring whatever
    /// fee strategy the caller passes. We therefore pass an empty strategy
    /// here — anything we passed would be discarded. The auto-selector
    /// withdraws `balance − estimated_fee` from the fee-source input and
    /// the full balance from every other input; without that reservation a
    /// full-balance withdraw would leave zero remaining on the fee-source
    /// input and the chain would reject the transition with
    /// `fee_fully_covered = false`.
    ///
    /// Only P2PKH addresses are withdrawn from;
    /// `withdrawWithP2pqkh(accountIndex:coreAddress:coreFeePerByte:signer:storage:)`
    /// takes from the wallet's P2PQKH ones too.
    ///
    /// `coreAddress` is a base58 Core address (e.g. `yXV…` on testnet,
    /// `X…` on mainnet). It is parsed **and network-checked on the
    /// Rust side** against the wallet's own network by
    /// `platform_address_wallet_withdraw_to_address` — a wrong-network
    /// address fails fast with a typed error before any signing.
    ///
    /// `coreFeePerByte` is the Core L1 fee rate (duffs/byte) of the
    /// eventual L1 payout transaction: a non-zero Fibonacci rate, usually
    /// `WithdrawalFees.defaultCoreFeePerByte`; Rust reads `0` as that
    /// default rate (144), not as a zero fee. It has no default, as in
    /// `preflightWithdrawal(...)`, so pass the rate the preflight checked.
    /// That Core fee is separate from
    /// the Platform transition fee and, from protocol version 14, comes out
    /// of the withdrawn amount.
    ///
    /// The signer must be able to sign for the selected inputs — i.e.
    /// the `KeychainSigner` resolves their derivation paths via
    /// SwiftData + the wallet mnemonic (the `0xFF` branch in
    /// `KeychainSigner.swift`). Pass `KeychainSigner(modelContainer:network:)`.
    ///
    /// The withdrawal is one of the wallet's pending operations
    /// (`PlatformWalletManager.pendingOperations(walletId:)`), closed once
    /// Platform is proved to have executed it; Core pays it out later. While
    /// its outcome is not known, a second withdrawal from the same account,
    /// and any spend from an address it takes from, throws
    /// `PlatformWalletError.pendingOperationInProgress` and nothing is
    /// signed. `.earlierOperationExecuted` means an earlier withdrawal from
    /// this account turned out to have executed; calling again withdraws
    /// again. `.earlierOperationUnattributed` means that nothing shows whether
    /// it did: the user checks the balance before calling again. After an
    /// error whose `payment` class is `.maybeSent`, a node's own refusal
    /// included, do not withdraw again until the operation is resolved or the
    /// user gives up on it.
    ///
    /// Returns the per-address `UpdatedBalance`s the Rust changeset
    /// reports (drained inputs read `0`; the fee-source input retains the
    /// reserved-fee remainder until the chain books the fee). It is empty
    /// when the withdrawal was proved to have executed by other means than
    /// its result, which alone brings the balances. The wallet's rows then
    /// hold them already, or get them later: the pending operation stays open
    /// until they do.
    @discardableResult
    public func withdraw(
        accountIndex: UInt32,
        coreAddress: String,
        coreFeePerByte: UInt32,
        signer: KeychainSigner
    ) async throws -> [UpdatedBalance] {
        try await withdraw(
            accountIndex: accountIndex, coreAddress: coreAddress, coreFeePerByte: coreFeePerByte,
            signer: signer, waitEvidence: .discard
        ).value
    }

    /// ``withdraw(accountIndex:coreAddress:coreFeePerByte:signer:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// updated balances. Refuses, fails and succeeds exactly as the plain
    /// call does.
    ///
    /// Its one step, ``WalletWriteStep/addressCreditWithdrawal``, holds what
    /// the wait established, or ``WalletWriteAbsentWait/provedByLaterRead``
    /// when the wait returned no verified result (it failed, or the node
    /// refused the transition on arrival) and a proved block then held this
    /// call's own transition with result code 0. Only that block shows that
    /// the withdrawal executed, so the step never carries
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead``.
    public func withdrawWithWaitResult(
        accountIndex: UInt32,
        coreAddress: String,
        coreFeePerByte: UInt32,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await withdraw(
            accountIndex: accountIndex, coreAddress: coreAddress, coreFeePerByte: coreFeePerByte,
            signer: signer, waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func withdraw<Evidence>(
        accountIndex: UInt32,
        coreAddress: String,
        coreFeePerByte: UInt32,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        let trimmed = try Self.coreAddressArgument(coreAddress)

        let handle = self.handle
        let signerHandle = signer.handle
        let address = trimmed
        let feePerByte = coreFeePerByte

        return try await runAdmittedDetached("platformAddressWithdraw") {
            () -> (value: [UpdatedBalance], evidence: Evidence) in
            // The AUTO path owns its own fee strategy (largest-balance
            // input as the fee source) and ignores the caller's, so we
            // pass an empty strategy (`nil, 0`); see this wrapper's doc
            // comment.
            var changeset = PlatformAddressChangeSetFFI(updated: nil, updated_count: 0)
            // `withExtendedLifetime((self, signer))` pins the wallet, whose
            // `deinit` destroys `handle`, and the resolver-backed signer for
            // the entire FFI call. Mirrors the
            // `fundFromAssetLock` wrapper: a bare `_ = signer` can be
            // elided by the -O optimizer and drop the signer mid-call,
            // causing a use-after-free in the vtable callback.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    address.withCString { addrCStr in
                        platform_address_wallet_withdraw_to_address_with_wait_result(
                            handle,
                            accountIndex,
                            INPUT_SELECTION_TYPE_AUTO,
                            nil,
                            0,
                            nil,
                            0,
                            addrCStr,
                            feePerByte,
                            nil,
                            0,
                            signerHandle,
                            &changeset,
                            waitResultOut
                        )
                    }
                }
            }, value: {
                defer { platform_address_wallet_free_changeset(&changeset) }
                return Self.decodeChangeset(&changeset)
            })
        }
    }

    /// Withdraw exactly `amountCredits` from this platform-payment account
    /// to a Core L1 address, with Rust choosing the input addresses.
    ///
    /// `amountCredits` is what leaves Platform. Rust takes the account's
    /// addresses largest first until they cover the amount and the
    /// transition fee, and pays the fee from what stays on the largest one;
    /// nothing about the selection is decided here. An amount the account
    /// cannot meet throws `PlatformWalletError.withdrawalAmountOutOfRange`
    /// before anything is signed. Preflight with
    /// `preflightWithdrawal(accountIndex:amountCredits:coreFeePerByte:)`,
    /// using the same `coreFeePerByte`, to show the fee and the range first.
    ///
    /// `coreAddress`, `coreFeePerByte`, `signer`, the refusals for an earlier
    /// operation and the returned balances are as in
    /// `withdraw(accountIndex:coreAddress:coreFeePerByte:signer:)`.
    @discardableResult
    public func withdraw(
        accountIndex: UInt32,
        coreAddress: String,
        amountCredits: UInt64,
        coreFeePerByte: UInt32,
        signer: KeychainSigner
    ) async throws -> [UpdatedBalance] {
        try await withdraw(
            accountIndex: accountIndex, coreAddress: coreAddress, amountCredits: amountCredits,
            coreFeePerByte: coreFeePerByte, signer: signer, waitEvidence: .discard
        ).value
    }

    /// ``withdraw(accountIndex:coreAddress:amountCredits:coreFeePerByte:signer:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// updated balances. Refuses, fails and succeeds exactly as the plain
    /// call does.
    ///
    /// Its one step, ``WalletWriteStep/addressCreditWithdrawal``, holds what
    /// the wait established, or ``WalletWriteAbsentWait/provedByLaterRead``
    /// when the wait returned no verified result (it failed, or the node
    /// refused the transition on arrival) and a proved block then held this
    /// call's own transition with result code 0. Only that block shows that
    /// the withdrawal executed, so the step never carries
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead``.
    public func withdrawWithWaitResult(
        accountIndex: UInt32,
        coreAddress: String,
        amountCredits: UInt64,
        coreFeePerByte: UInt32,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await withdraw(
            accountIndex: accountIndex, coreAddress: coreAddress, amountCredits: amountCredits,
            coreFeePerByte: coreFeePerByte, signer: signer, waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func withdraw<Evidence>(
        accountIndex: UInt32,
        coreAddress: String,
        amountCredits: UInt64,
        coreFeePerByte: UInt32,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        let trimmed = try Self.coreAddressArgument(coreAddress)

        let handle = self.handle
        let signerHandle = signer.handle

        return try await runAdmittedDetached("platformAddressWithdraw") {
            () -> (value: [UpdatedBalance], evidence: Evidence) in
            var changeset = PlatformAddressChangeSetFFI(updated: nil, updated_count: 0)
            // `withExtendedLifetime` keeps the wallet and the signer alive
            // across the FFI call; see the full-balance overload.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    trimmed.withCString { addrCStr in
                        platform_address_wallet_withdraw_amount_to_address_with_wait_result(
                            handle,
                            accountIndex,
                            amountCredits,
                            addrCStr,
                            coreFeePerByte,
                            signerHandle,
                            &changeset,
                            waitResultOut
                        )
                    }
                }
            }, value: {
                defer { platform_address_wallet_free_changeset(&changeset) }
                return Self.decodeChangeset(&changeset)
            })
        }
    }

    /// Explicit withdrawal input for the partial-amount `withdraw` overload:
    /// withdraw exactly `credits` from this address. The transition fee is
    /// deducted by the chain from the address's REMAINING on-chain balance
    /// (`balance − credits`), so the fee-source input (index 0 under the
    /// default `DeductFromInput(0)` strategy) must keep at least the fee
    /// after the withdrawal — an exact-balance input is rejected with
    /// `fee_fully_covered = false`.
    public struct WithdrawalInput: Sendable {
        /// Must be `0` (P2PKH) — same Rust `TryFrom<PlatformAddressFFI>`
        /// constraint as transfer inputs.
        public let addressType: UInt8
        /// 20-byte address hash.
        public let hash: Data
        /// Credits to withdraw from this address (its share of the gross amount).
        public let credits: UInt64

        public init(addressType: UInt8, hash: Data, credits: UInt64) {
            self.addressType = addressType
            self.hash = hash
            self.credits = credits
        }
    }

    /// Partial-amount withdrawal: withdraw exactly `Σ inputs.credits` (the
    /// gross amount) to `coreAddress`, drawing the listed amounts from the
    /// listed addresses (`INPUT_SELECTION_TYPE_EXPLICIT`). Unlike the AUTO
    /// overload above, the Platform transition fee does not reduce it: that
    /// fee comes out of the fee-source input's remaining balance. From
    /// protocol version 14 the Core fee (190 bytes × the effective
    /// `coreFeePerByte`, with `0` read as 144) is taken out of the gross
    /// amount, so `coreAddress` receives the sum minus that fee. The Rust
    /// side re-fetches and hard-checks every input's on-chain balance before
    /// signing, so a stale caller-side balance fails with a typed error
    /// rather than a wrong-amount withdrawal.
    ///
    /// Same `coreAddress` parsing/network rules, signer requirements and
    /// refusals for an earlier operation as the AUTO overload.
    @discardableResult
    public func withdraw(
        accountIndex: UInt32,
        coreAddress: String,
        inputs: [WithdrawalInput],
        coreFeePerByte: UInt32,
        signer: KeychainSigner
    ) async throws -> [UpdatedBalance] {
        try await withdraw(
            accountIndex: accountIndex, coreAddress: coreAddress, inputs: inputs,
            coreFeePerByte: coreFeePerByte, signer: signer, waitEvidence: .discard
        ).value
    }

    /// ``withdraw(accountIndex:coreAddress:inputs:coreFeePerByte:signer:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// updated balances. Refuses, fails and succeeds exactly as the plain
    /// call does.
    ///
    /// Its one step, ``WalletWriteStep/addressCreditWithdrawal``, holds what
    /// the wait established, or ``WalletWriteAbsentWait/provedByLaterRead``
    /// when the wait returned no verified result (it failed, or the node
    /// refused the transition on arrival) and a proved block then held this
    /// call's own transition with result code 0. Only that block shows that
    /// the withdrawal executed, so the step never carries
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead``.
    public func withdrawWithWaitResult(
        accountIndex: UInt32,
        coreAddress: String,
        inputs: [WithdrawalInput],
        coreFeePerByte: UInt32,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await withdraw(
            accountIndex: accountIndex, coreAddress: coreAddress, inputs: inputs,
            coreFeePerByte: coreFeePerByte, signer: signer, waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func withdraw<Evidence>(
        accountIndex: UInt32,
        coreAddress: String,
        inputs: [WithdrawalInput],
        coreFeePerByte: UInt32,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        let trimmed = try Self.coreAddressArgument(coreAddress)
        guard !inputs.isEmpty else {
            throw PlatformWalletError.invalidParameter("inputs is empty")
        }
        for input in inputs {
            guard input.addressType == 0 else {
                throw PlatformWalletError.invalidParameter(
                    "only P2PKH (addressType 0) withdrawal inputs are supported"
                )
            }
            guard input.hash.count == 20 else {
                throw PlatformWalletError.invalidParameter(
                    "withdrawal input hash must be 20 bytes, got \(input.hash.count)"
                )
            }
            guard input.credits > 0 else {
                throw PlatformWalletError.invalidParameter(
                    "withdrawal input credits must be > 0"
                )
            }
        }

        let handle = self.handle
        let signerHandle = signer.handle
        let address = trimmed
        let feePerByte = coreFeePerByte
        let inputRows = inputs

        return try await runAdmittedDetached("platformAddressWithdraw") {
            () -> (value: [UpdatedBalance], evidence: Evidence) in
            let ffiInputs = inputRows.map { input -> ExplicitInputFFI in
                ExplicitInputFFI(
                    address: PlatformAddressFFI(
                        address_type: input.addressType,
                        hash: Self.hashTuple(from: input.hash)
                    ),
                    balance: input.credits
                )
            }
            var changeset = PlatformAddressChangeSetFFI(updated: nil, updated_count: 0)
            // Fee strategy nil/0 → the Rust default `DeductFromInput(0)`:
            // the first input is the fee source. Callers order inputs so
            // index 0 carries the fee headroom.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer)) {
                    address.withCString { addrCStr in
                        ffiInputs.withUnsafeBufferPointer { inputBp in
                            platform_address_wallet_withdraw_to_address_with_wait_result(
                                handle,
                                accountIndex,
                                INPUT_SELECTION_TYPE_EXPLICIT,
                                inputBp.baseAddress,
                                UInt(inputBp.count),
                                nil,
                                0,
                                addrCStr,
                                feePerByte,
                                nil,
                                0,
                                signerHandle,
                                &changeset,
                                waitResultOut
                            )
                        }
                    }
                }
            }, value: {
                defer { platform_address_wallet_free_changeset(&changeset) }
                return Self.decodeChangeset(&changeset)
            })
        }
    }

    // MARK: - Fund from Core asset lock

    /// Recipient entry for `fundFromAssetLock(...)` and
    /// `fundFromAssetLockExternal(...)`.
    ///
    /// Exactly one entry per call must have `credits = nil` — that
    /// address receives the remainder after explicit outputs and fees
    /// (the asset lock is consumed in full, so a remainder bucket is
    /// mandatory).
    ///
    /// There is deliberately no `isExternal` flag here: whether a
    /// recipient may be a third party is decided by WHICH entry point
    /// you call, not per row. The same convention as the shielded
    /// funding surface, and it keeps "am I allowed to pay a stranger?"
    /// a single, auditable decision at the call site rather than a
    /// property buried in one element of an array.
    ///
    /// The 20-byte hash names a P2PKH address only, and from protocol version
    /// 16 no P2PKH or P2SH address may be credited. Fund through the
    /// `destinations:` overloads, whose `PlatformAddressDestinationFunding`
    /// names an address of any type.
    public struct FundFromAssetLockRecipient: Sendable {
        /// Must be `0` (P2PKH). Funding recipients flow through the same
        /// P2PKH-only Rust `TryFrom<PlatformAddressFFI>` as transfer
        /// inputs/outputs, so `1` (P2SH) is rejected (also enforced
        /// up-front by `fundFromAssetLockPreflight`). The field stays
        /// `UInt8` to mirror the Rust discriminant layout.
        public let addressType: UInt8
        /// 20-byte address hash.
        public let hash: Data
        /// Explicit credit amount, or `nil` to receive the remainder.
        public let credits: UInt64?

        public init(addressType: UInt8, hash: Data, credits: UInt64?) {
            self.addressType = addressType
            self.hash = hash
            self.credits = credits
        }
    }

    /// Fund this wallet's platform addresses from a Core L1 asset lock,
    /// orchestrated entirely on the Rust side (build asset-lock tx →
    /// wait for IS-lock or fall back to ChainLock → submit
    /// `AddressFundingFromAssetLockTransition` → consume the lock on
    /// success). The asset-lock private key never crosses the FFI
    /// boundary — both Core-side derivation and the outer ST signature
    /// route through a local `MnemonicResolver`.
    ///
    /// - Parameters:
    ///   - amountDuffs: Amount to lock in Core duffs.
    ///   - fundingAccountIndex: standard-family source index — the asset
    ///     lock POOLS the BIP44 and BIP32 accounts at that index together
    ///     with every DashPay receiving account (change returns to BIP44);
    ///     the index does not restrict which DashPay receiving accounts
    ///     contribute. CoinJoin remains drain-only and separate.
    ///   - platformAccountIndex: Platform-payment account containing
    ///     `recipients`. Used for the membership pre-flight on the Rust
    ///     side and the post-success balance write.
    ///   - recipients: Destination addresses, ALL of which must belong
    ///     to `platformAccountIndex`. Exactly one must carry
    ///     `credits = nil` (remainder recipient). The Rust side
    ///     enforces both invariants and returns a typed error if
    ///     either is violated. To pay an address this wallet does not
    ///     own, use [`fundFromAssetLockExternal`] instead — this entry
    ///     point deliberately keeps rejecting unknown addresses so a
    ///     typo cannot become an irreversible payment to a stranger.
    ///   - signer: `KeychainSigner` used for any input-witness
    ///     signatures on the address-funding transition. The same
    ///     wallet's `MnemonicResolver` (constructed internally) signs
    ///     the asset-lock proof's outer signature.
    ///   - onAssetLockBuilt: Called at most once, with the new asset
    ///     lock's outpoint (`AssetLockBuiltOutPoint`), before
    ///     the lock's row is persisted or the lock is broadcast. See
    ///     `AssetLockBuiltHandler`.
    ///   - maxFeeDuffs: Highest Core miner fee the asset lock may pay, the
    ///     fee the user approved; `nil` for none. A lock that would pay more
    ///     is refused before anything is sent, with
    ///     `PlatformWalletError.assetLockFeeAboveCeiling` carrying its fee.
    ///
    /// Returns the list of `UpdatedBalance`s for each recipient, with
    /// the new proof-attested credit balance.
    ///
    /// Deliberately not admitted as a native operation of the manager, like
    /// `PlatformWalletManager.shieldedFundFromAssetLock`: the new lock can
    /// wait for a ChainLock with no deadline and `shutdown()` cannot cancel a
    /// native call, so this keeps shutdown from waiting on the funding
    /// itself (#6003). A shutdown that starts meanwhile can therefore finish
    /// before this call does. Its resume, `resumeFundFromAssetLock(...)`, is
    /// not admitted either.
    @discardableResult
    public func fundFromAssetLock(
        amountDuffs: UInt64,
        fundingAccountIndex: UInt32,
        platformAccountIndex: UInt32,
        recipients: [FundFromAssetLockRecipient],
        signer: KeychainSigner,
        onAssetLockBuilt: AssetLockBuiltHandler? = nil,
        maxFeeDuffs: UInt64? = nil
    ) async throws -> [UpdatedBalance] {
        try await fundFromAssetLock(
            amountDuffs: amountDuffs, fundingAccountIndex: fundingAccountIndex,
            platformAccountIndex: platformAccountIndex, recipients: recipients, signer: signer,
            onAssetLockBuilt: onAssetLockBuilt, maxFeeDuffs: maxFeeDuffs, waitEvidence: .discard
        ).value
    }

    /// ``fundFromAssetLock(amountDuffs:fundingAccountIndex:platformAccountIndex:recipients:signer:onAssetLockBuilt:maxFeeDuffs:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// updated balances. Refuses, fails and succeeds exactly as the plain
    /// call does, and like it is not admitted as a native operation of the
    /// manager (#6003).
    ///
    /// Its one step, ``WalletWriteStep/addressFundingFromAssetLock``, always
    /// holds what the wait established: a funding succeeds only once its
    /// wait returned, so this write gives no absent reason. When the
    /// transition was submitted again with a ChainLock proof, it holds the
    /// wait of that submission.
    public func fundFromAssetLockWithWaitResult(
        amountDuffs: UInt64,
        fundingAccountIndex: UInt32,
        platformAccountIndex: UInt32,
        recipients: [FundFromAssetLockRecipient],
        signer: KeychainSigner,
        onAssetLockBuilt: AssetLockBuiltHandler? = nil,
        maxFeeDuffs: UInt64? = nil
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await fundFromAssetLock(
            amountDuffs: amountDuffs, fundingAccountIndex: fundingAccountIndex,
            platformAccountIndex: platformAccountIndex, recipients: recipients, signer: signer,
            onAssetLockBuilt: onAssetLockBuilt, maxFeeDuffs: maxFeeDuffs,
            waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func fundFromAssetLock<Evidence>(
        amountDuffs: UInt64,
        fundingAccountIndex: UInt32,
        platformAccountIndex: UInt32,
        recipients: [FundFromAssetLockRecipient],
        signer: KeychainSigner,
        onAssetLockBuilt: AssetLockBuiltHandler?,
        maxFeeDuffs: UInt64?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        try Self.fundFromAssetLockPreflight(recipients: recipients)
        let handle = self.handle
        let signerHandle = signer.handle
        let recipientRows = recipients
        // Constructed on the calling actor so it lives for the entire
        // detached Task. Released after `withExtendedLifetime` returns.
        // See `ManagedPlatformWallet.registerIdentityWithFunding` for the
        // rationale on why `_ = signer` is NOT a substitute here — the
        // -O optimizer can elide the discard and drop the resolver mid-
        // FFI-call, leading to a use-after-free in the vtable callback.
        let coreSigner = MnemonicResolver()

        return try await Task.detached(priority: .userInitiated) {
            () -> (value: [UpdatedBalance], evidence: Evidence) in
            let ffiAddresses = Self.marshalRecipients(recipientRows)
            var changeset = PlatformAddressChangeSetFFI(updated: nil, updated_count: 0)
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer, coreSigner)) {
                    withAssetLockBuiltCallback(onAssetLockBuilt) { builtFn, builtContext in
                        ffiAddresses.withUnsafeBufferPointer { addrBp in
                            platform_address_wallet_fund_from_asset_lock_signer_with_wait_result(
                                handle,
                                amountDuffs,
                                // UInt64.max sets no fee ceiling.
                                maxFeeDuffs ?? .max,
                                fundingAccountIndex,
                                platformAccountIndex,
                                addrBp.baseAddress,
                                UInt(addrBp.count),
                                // Fee strategy is derived Rust-side from the
                                // recipient map; these parameters are ignored.
                                nil,
                                0,
                                signerHandle,
                                coreSigner.handle,
                                &changeset,
                                builtFn,
                                builtContext,
                                waitResultOut
                            )
                        }
                    }
                }
            }, value: {
                defer { platform_address_wallet_free_changeset(&changeset) }
                return Self.decodeChangeset(&changeset)
            })
        }.value
    }

    /// Resume a stuck platform-address funding flow from an already-
    /// tracked asset lock by outpoint.
    ///
    /// Sibling to [`fundFromAssetLock`]: the wallet-balance variant
    /// builds a fresh asset-lock transaction; this variant picks up a
    /// lock that's already tracked (Broadcast / InstantSendLocked /
    /// ChainLocked) and drives whatever stages remain. Use case mirrors
    /// the identity-side `resumeIdentityWithAssetLock` — a prior
    /// attempt left the lock in storage but the address-funding ST
    /// never landed, and the user picks the lock from a "Resumable
    /// Funding" surface.
    ///
    /// Not admitted as a native operation of the manager, like
    /// [`fundFromAssetLock`]: a lock that still needs its ChainLock waits for
    /// it with no deadline and `shutdown()` cannot cancel a native call, so
    /// this keeps shutdown from waiting on the resume itself (#6003). A
    /// shutdown that starts meanwhile can therefore finish before this call
    /// does.
    ///
    /// - Parameters:
    ///   - outPointTxid: 32-byte raw txid (little-endian wire order,
    ///     same as `OutPointFFI.txid`). The caller decodes
    ///     `PersistentAssetLock.outPointHex` back from display-order
    ///     hex before passing in.
    ///   - outPointVout: Funding output index (always 0 for asset
    ///     locks built by this wallet, but kept for generality).
    @discardableResult
    public func resumeFundFromAssetLock(
        outPointTxid: Data,
        outPointVout: UInt32,
        platformAccountIndex: UInt32,
        recipients: [FundFromAssetLockRecipient],
        signer: KeychainSigner
    ) async throws -> [UpdatedBalance] {
        try await resumeFundFromAssetLock(
            outPointTxid: outPointTxid, outPointVout: outPointVout,
            platformAccountIndex: platformAccountIndex, recipients: recipients, signer: signer,
            waitEvidence: .discard
        ).value
    }

    /// ``resumeFundFromAssetLock(outPointTxid:outPointVout:platformAccountIndex:recipients:signer:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// updated balances. Refuses, fails and succeeds exactly as the plain
    /// call does, and like it is not admitted as a native operation of the
    /// manager (#6003).
    ///
    /// Its one step, ``WalletWriteStep/addressFundingFromAssetLock``, always
    /// holds what the wait established: a funding succeeds only once its
    /// wait returned, so this write gives no absent reason. When the
    /// transition was submitted again with a ChainLock proof, it holds the
    /// wait of that submission.
    public func resumeFundFromAssetLockWithWaitResult(
        outPointTxid: Data,
        outPointVout: UInt32,
        platformAccountIndex: UInt32,
        recipients: [FundFromAssetLockRecipient],
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await resumeFundFromAssetLock(
            outPointTxid: outPointTxid, outPointVout: outPointVout,
            platformAccountIndex: platformAccountIndex, recipients: recipients, signer: signer,
            waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func resumeFundFromAssetLock<Evidence>(
        outPointTxid: Data,
        outPointVout: UInt32,
        platformAccountIndex: UInt32,
        recipients: [FundFromAssetLockRecipient],
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        guard outPointTxid.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "outPointTxid must be exactly 32 bytes (was \(outPointTxid.count))"
            )
        }
        try Self.fundFromAssetLockPreflight(recipients: recipients)
        let handle = self.handle
        let signerHandle = signer.handle
        let recipientRows = recipients
        let coreSigner = MnemonicResolver()

        return try await Task.detached(priority: .userInitiated) {
            () -> (value: [UpdatedBalance], evidence: Evidence) in
            var outPoint = OutPointFFI(
                txid: Self.txidTuple(from: outPointTxid),
                vout: outPointVout
            )
            let ffiAddresses = Self.marshalRecipients(recipientRows)
            var changeset = PlatformAddressChangeSetFFI(updated: nil, updated_count: 0)
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer, coreSigner)) {
                    ffiAddresses.withUnsafeBufferPointer { addrBp in
                        platform_address_wallet_resume_fund_from_asset_lock_signer_with_wait_result(
                            handle,
                            &outPoint,
                            platformAccountIndex,
                            addrBp.baseAddress,
                            UInt(addrBp.count),
                            // Fee strategy is derived Rust-side from the
                            // recipient map; these parameters are ignored.
                            nil,
                            0,
                            signerHandle,
                            coreSigner.handle,
                            &changeset,
                            waitResultOut
                        )
                    }
                }
            }, value: {
                defer { platform_address_wallet_free_changeset(&changeset) }
                return Self.decodeChangeset(&changeset)
            })
        }.value
    }

    // MARK: - Fund an external recipient from a Core asset lock

    /// Pay a THIRD PARTY's platform address from a Core L1 asset lock,
    /// keeping the remainder (change) on one of this wallet's own
    /// addresses.
    ///
    /// Sibling to [`fundFromAssetLock`]: same orchestration, same
    /// parameters, same return value. The only delta is on the Rust
    /// side's recipient pre-flight — explicit-amount recipients may be
    /// ANY valid P2PKH platform address, not just members of
    /// `platformAccountIndex`.
    ///
    /// Externality is a property of WHICH function you call, not a flag
    /// on `FundFromAssetLockRecipient` — the same shape the shielded
    /// funding surface uses. Keep using [`fundFromAssetLock`] for
    /// self-funding: there a mistyped address is rejected before
    /// anything is broadcast, while here it is a valid and irreversible
    /// payment to a stranger.
    ///
    /// - Parameters:
    ///   - amountDuffs: Amount to lock in Core duffs.
    ///   - fundingAccountIndex: standard-family source index — see
    ///     [`fundFromAssetLock`].
    ///   - platformAccountIndex: Platform-payment account that owns the
    ///     REMAINDER recipient. Explicit-amount recipients are not
    ///     required to belong to it.
    ///   - recipients: Exactly one entry must carry `credits = nil` (the
    ///     remainder, which must be an address of this wallet); at least
    ///     one entry must carry an explicit amount, otherwise there is
    ///     no external payment to make and [`fundFromAssetLock`] is the
    ///     right call.
    ///   - signer: `KeychainSigner` — see [`fundFromAssetLock`].
    ///   - onAssetLockBuilt: Called at most once, with the new asset
    ///     lock's outpoint (`AssetLockBuiltOutPoint`), before
    ///     the lock's row is persisted or the lock is broadcast. See
    ///     `AssetLockBuiltHandler`. Recovery does not depend on it.
    ///   - maxFeeDuffs: as for [`fundFromAssetLock`].
    ///
    /// ## Recovery
    ///
    /// The recipients are stored with the lock, in one durable write before it
    /// is broadcast, so the app does not have to save them itself. A store that
    /// does not declare
    /// `PlatformWalletPersistenceCapabilities.assetLockPlatformAddressRecipients`
    /// with the capabilities named there is refused before anything is built.
    /// A lock an interrupted call left behind has
    /// `TrackedAssetLock.hasPlatformAddressRecipients`: show its payees
    /// (`ManagedPlatformWallet.assetLockPlatformAddressRecipients(txid:vout:)`)
    /// and finish it with
    /// [`resumeFundFromAssetLockToRecordedRecipients`]. Resuming it to anyone
    /// else, this wallet included, is refused with
    /// `assetLockRecipientMismatch` before anything is submitted. After an
    /// error, read its `payment` class before offering another payment: only
    /// `.notSent` allows a new one.
    ///
    /// Returns `[UpdatedBalance]` for the recipients that resolved to
    /// this wallet — in practice just the remainder/change address. The
    /// third party's output is proven and credited on Platform but has
    /// no local row, so it does not appear here; query its balance to
    /// observe it.
    ///
    /// Not admitted as a native operation of the manager, for the same
    /// reason as [`fundFromAssetLock`] (#6003); nor is its resume,
    /// [`resumeFundFromAssetLockExternal`].
    @discardableResult
    public func fundFromAssetLockExternal(
        amountDuffs: UInt64,
        fundingAccountIndex: UInt32,
        platformAccountIndex: UInt32,
        recipients: [FundFromAssetLockRecipient],
        signer: KeychainSigner,
        onAssetLockBuilt: AssetLockBuiltHandler? = nil,
        maxFeeDuffs: UInt64? = nil
    ) async throws -> [UpdatedBalance] {
        try await fundFromAssetLockExternal(
            amountDuffs: amountDuffs, fundingAccountIndex: fundingAccountIndex,
            platformAccountIndex: platformAccountIndex, recipients: recipients, signer: signer,
            onAssetLockBuilt: onAssetLockBuilt, maxFeeDuffs: maxFeeDuffs, waitEvidence: .discard
        ).value
    }

    /// ``fundFromAssetLockExternal(amountDuffs:fundingAccountIndex:platformAccountIndex:recipients:signer:onAssetLockBuilt:maxFeeDuffs:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// updated balances. Refuses, fails and succeeds exactly as the plain
    /// call does, and like it is not admitted as a native operation of the
    /// manager (#6003).
    ///
    /// Its one step, ``WalletWriteStep/addressFundingFromAssetLock``, always
    /// holds what the wait established: a funding succeeds only once its
    /// wait returned, so this write gives no absent reason. When the
    /// transition was submitted again with a ChainLock proof, it holds the
    /// wait of that submission.
    public func fundFromAssetLockExternalWithWaitResult(
        amountDuffs: UInt64,
        fundingAccountIndex: UInt32,
        platformAccountIndex: UInt32,
        recipients: [FundFromAssetLockRecipient],
        signer: KeychainSigner,
        onAssetLockBuilt: AssetLockBuiltHandler? = nil,
        maxFeeDuffs: UInt64? = nil
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await fundFromAssetLockExternal(
            amountDuffs: amountDuffs, fundingAccountIndex: fundingAccountIndex,
            platformAccountIndex: platformAccountIndex, recipients: recipients, signer: signer,
            onAssetLockBuilt: onAssetLockBuilt, maxFeeDuffs: maxFeeDuffs,
            waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func fundFromAssetLockExternal<Evidence>(
        amountDuffs: UInt64,
        fundingAccountIndex: UInt32,
        platformAccountIndex: UInt32,
        recipients: [FundFromAssetLockRecipient],
        signer: KeychainSigner,
        onAssetLockBuilt: AssetLockBuiltHandler?,
        maxFeeDuffs: UInt64?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        try Self.fundFromAssetLockExternalPreflight(recipients: recipients)
        let handle = self.handle
        let signerHandle = signer.handle
        let recipientRows = recipients
        // Constructed on the calling actor so it lives for the entire
        // detached Task — see `fundFromAssetLock` for why `_ = signer`
        // is not a substitute.
        let coreSigner = MnemonicResolver()

        return try await Task.detached(priority: .userInitiated) {
            () -> (value: [UpdatedBalance], evidence: Evidence) in
            let ffiAddresses = Self.marshalRecipients(recipientRows)
            var changeset = PlatformAddressChangeSetFFI(updated: nil, updated_count: 0)
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer, coreSigner)) {
                    withAssetLockBuiltCallback(onAssetLockBuilt) { builtFn, builtContext in
                        ffiAddresses.withUnsafeBufferPointer { addrBp in
                            platform_address_wallet_fund_from_asset_lock_external_signer_with_wait_result(
                                handle,
                                amountDuffs,
                                // UInt64.max sets no fee ceiling.
                                maxFeeDuffs ?? .max,
                                fundingAccountIndex,
                                platformAccountIndex,
                                addrBp.baseAddress,
                                UInt(addrBp.count),
                                // Fee strategy is derived Rust-side from the
                                // recipient map; these parameters are ignored.
                                nil,
                                0,
                                signerHandle,
                                coreSigner.handle,
                                &changeset,
                                builtFn,
                                builtContext,
                                waitResultOut
                            )
                        }
                    }
                }
            }, value: {
                defer { platform_address_wallet_free_changeset(&changeset) }
                return Self.decodeChangeset(&changeset)
            })
        }.value
    }

    /// Resume a stuck external-recipient funding flow from an
    /// already-tracked asset lock by outpoint.
    ///
    /// Sibling to [`resumeFundFromAssetLock`] (same resume-by-outpoint
    /// shape) and to [`fundFromAssetLockExternal`] (same relaxed
    /// recipient rules).
    ///
    /// A lock that recorded its recipients pays exactly those: prefer
    /// [`resumeFundFromAssetLockToRecordedRecipients`], which does not take
    /// them. A different set is refused with `assetLockRecipientMismatch`
    /// before anything is submitted. A lock that records none pays whatever
    /// set you pass: it is an owned funding, or an external payment tracked
    /// before recipients were recorded, which the wallet cannot tell apart, so
    /// resume the latter to the payees you saved with the payment.
    ///
    /// Not admitted as a native operation of the manager, for the same
    /// reason as [`resumeFundFromAssetLock`] (#6003).
    ///
    /// - Parameters:
    ///   - outPointTxid: 32-byte raw txid (little-endian wire order) —
    ///     see [`resumeFundFromAssetLock`].
    ///   - outPointVout: Funding output index.
    @discardableResult
    public func resumeFundFromAssetLockExternal(
        outPointTxid: Data,
        outPointVout: UInt32,
        platformAccountIndex: UInt32,
        recipients: [FundFromAssetLockRecipient],
        signer: KeychainSigner
    ) async throws -> [UpdatedBalance] {
        try await resumeFundFromAssetLockExternal(
            outPointTxid: outPointTxid, outPointVout: outPointVout,
            platformAccountIndex: platformAccountIndex, recipients: recipients, signer: signer,
            waitEvidence: .discard
        ).value
    }

    /// ``resumeFundFromAssetLockExternal(outPointTxid:outPointVout:platformAccountIndex:recipients:signer:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// updated balances. Refuses, fails and succeeds exactly as the plain
    /// call does, and like it is not admitted as a native operation of the
    /// manager (#6003).
    ///
    /// Its one step, ``WalletWriteStep/addressFundingFromAssetLock``, always
    /// holds what the wait established: a funding succeeds only once its
    /// wait returned, so this write gives no absent reason. When the
    /// transition was submitted again with a ChainLock proof, it holds the
    /// wait of that submission.
    public func resumeFundFromAssetLockExternalWithWaitResult(
        outPointTxid: Data,
        outPointVout: UInt32,
        platformAccountIndex: UInt32,
        recipients: [FundFromAssetLockRecipient],
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await resumeFundFromAssetLockExternal(
            outPointTxid: outPointTxid, outPointVout: outPointVout,
            platformAccountIndex: platformAccountIndex, recipients: recipients, signer: signer,
            waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func resumeFundFromAssetLockExternal<Evidence>(
        outPointTxid: Data,
        outPointVout: UInt32,
        platformAccountIndex: UInt32,
        recipients: [FundFromAssetLockRecipient],
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        guard outPointTxid.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "outPointTxid must be exactly 32 bytes (was \(outPointTxid.count))"
            )
        }
        try Self.fundFromAssetLockExternalPreflight(recipients: recipients)
        let handle = self.handle
        let signerHandle = signer.handle
        let recipientRows = recipients
        let coreSigner = MnemonicResolver()

        return try await Task.detached(priority: .userInitiated) {
            () -> (value: [UpdatedBalance], evidence: Evidence) in
            var outPoint = OutPointFFI(
                txid: Self.txidTuple(from: outPointTxid),
                vout: outPointVout
            )
            let ffiAddresses = Self.marshalRecipients(recipientRows)
            var changeset = PlatformAddressChangeSetFFI(updated: nil, updated_count: 0)
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer, coreSigner)) {
                    ffiAddresses.withUnsafeBufferPointer { addrBp in
                        platform_address_wallet_resume_fund_from_asset_lock_external_signer_with_wait_result(
                            handle,
                            &outPoint,
                            platformAccountIndex,
                            addrBp.baseAddress,
                            UInt(addrBp.count),
                            // Fee strategy is derived Rust-side from the
                            // recipient map; these parameters are ignored.
                            nil,
                            0,
                            signerHandle,
                            coreSigner.handle,
                            &changeset,
                            waitResultOut
                        )
                    }
                }
            }, value: {
                defer { platform_address_wallet_free_changeset(&changeset) }
                return Self.decodeChangeset(&changeset)
            })
        }.value
    }

    // MARK: - Fund destinations of any address type from a Core asset lock

    /// Fund this wallet's platform addresses, of any address type, from a
    /// Core L1 asset lock.
    ///
    /// The typed sibling of
    /// `fundFromAssetLock(amountDuffs:fundingAccountIndex:platformAccountIndex:recipients:signer:onAssetLockBuilt:maxFeeDuffs:)`:
    /// each recipient is a `PlatformAddressDestinationFunding`, whose
    /// destination (storage bytes, 21 or 33) can name a P2PQKH or P2PQSH
    /// address. A `FundFromAssetLockRecipient` holds a 20-byte hash and so a
    /// P2PKH address only, which protocol version 16 no longer credits.
    /// Bridges `platform_address_wallet_fund_from_asset_lock_signer_typed`.
    ///
    /// Pure marshalling, with no Swift pre-flight: Rust decodes every
    /// destination and refuses a malformed or repeated one, and
    /// `platform-wallet` applies the recipient rules (exactly one `nil`
    /// remainder, membership of `platformAccountIndex`, the address types it
    /// and the protocol accept) before any lock is built. It accepts P2PKH
    /// and P2PQKH recipients and no script address (P2SH, P2PQSH): up to
    /// protocol version 15 fund a P2PKH address, from 16 a P2PQKH one, such
    /// as `p2pqkhReceiveAddress(accountIndex:keyType:)` offers.
    ///
    /// `maxFeeDuffs` is as for the fixed-size overload. Like it, this is not
    /// admitted as a native operation of the manager (#6003).
    @discardableResult
    public func fundFromAssetLock(
        amountDuffs: UInt64,
        fundingAccountIndex: UInt32,
        platformAccountIndex: UInt32,
        destinations: [PlatformAddressDestinationFunding],
        signer: KeychainSigner,
        onAssetLockBuilt: AssetLockBuiltHandler? = nil,
        maxFeeDuffs: UInt64? = nil
    ) async throws -> [UpdatedBalance] {
        try await fundFromAssetLock(
            amountDuffs: amountDuffs, fundingAccountIndex: fundingAccountIndex,
            platformAccountIndex: platformAccountIndex, destinations: destinations, signer: signer,
            onAssetLockBuilt: onAssetLockBuilt, maxFeeDuffs: maxFeeDuffs, waitEvidence: .discard
        ).value
    }

    /// ``fundFromAssetLock(amountDuffs:fundingAccountIndex:platformAccountIndex:destinations:signer:onAssetLockBuilt:maxFeeDuffs:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// updated balances. Refuses, fails and succeeds exactly as the plain
    /// call does, and like it is not admitted as a native operation of the
    /// manager (#6003).
    ///
    /// Its one step, ``WalletWriteStep/addressFundingFromAssetLock``, always
    /// holds what the wait established: a funding succeeds only once its
    /// wait returned, so this write gives no absent reason. When the
    /// transition was submitted again with a ChainLock proof, it holds the
    /// wait of that submission.
    public func fundFromAssetLockWithWaitResult(
        amountDuffs: UInt64,
        fundingAccountIndex: UInt32,
        platformAccountIndex: UInt32,
        destinations: [PlatformAddressDestinationFunding],
        signer: KeychainSigner,
        onAssetLockBuilt: AssetLockBuiltHandler? = nil,
        maxFeeDuffs: UInt64? = nil
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await fundFromAssetLock(
            amountDuffs: amountDuffs, fundingAccountIndex: fundingAccountIndex,
            platformAccountIndex: platformAccountIndex, destinations: destinations, signer: signer,
            onAssetLockBuilt: onAssetLockBuilt, maxFeeDuffs: maxFeeDuffs,
            waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func fundFromAssetLock<Evidence>(
        amountDuffs: UInt64,
        fundingAccountIndex: UInt32,
        platformAccountIndex: UInt32,
        destinations: [PlatformAddressDestinationFunding],
        signer: KeychainSigner,
        onAssetLockBuilt: AssetLockBuiltHandler?,
        maxFeeDuffs: UInt64?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        let handle = self.handle
        let signerHandle = signer.handle
        let rows = destinations
        // Constructed on the calling actor so it lives for the entire
        // detached Task; see the fixed-size overload.
        let coreSigner = MnemonicResolver()

        return try await Task.detached(priority: .userInitiated) {
            () -> (value: [UpdatedBalance], evidence: Evidence) in
            var changeset = PlatformAddressChangeSetFFI(updated: nil, updated_count: 0)
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer, coreSigner)) {
                    withAssetLockBuiltCallback(onAssetLockBuilt) { builtFn, builtContext in
                        PlatformAddressDestinationMarshalling.withFundingRows(rows) { addrBp in
                            platform_address_wallet_fund_from_asset_lock_signer_typed_with_wait_result(
                                handle,
                                amountDuffs,
                                // UInt64.max sets no fee ceiling.
                                maxFeeDuffs ?? .max,
                                fundingAccountIndex,
                                platformAccountIndex,
                                addrBp.baseAddress,
                                UInt(addrBp.count),
                                signerHandle,
                                coreSigner.handle,
                                &changeset,
                                builtFn,
                                builtContext,
                                waitResultOut
                            )
                        }
                    }
                }
            }, value: {
                defer { platform_address_wallet_free_changeset(&changeset) }
                return Self.decodeChangeset(&changeset)
            })
        }.value
    }

    /// Resume a stuck platform-address funding flow from an already-tracked
    /// asset lock, to destinations of any address type. The typed sibling of
    /// `resumeFundFromAssetLock(outPointTxid:outPointVout:platformAccountIndex:recipients:signer:)`;
    /// bridges `platform_address_wallet_resume_fund_from_asset_lock_signer_typed`.
    /// Recipients are marshalled as in
    /// `fundFromAssetLock(amountDuffs:fundingAccountIndex:platformAccountIndex:destinations:signer:onAssetLockBuilt:maxFeeDuffs:)`.
    /// Like the fixed-size overload, this is not admitted as a native
    /// operation of the manager (#6003).
    ///
    /// - Parameters:
    ///   - outPointTxid: 32-byte raw txid (little-endian wire order).
    ///   - outPointVout: Funding output index.
    @discardableResult
    public func resumeFundFromAssetLock(
        outPointTxid: Data,
        outPointVout: UInt32,
        platformAccountIndex: UInt32,
        destinations: [PlatformAddressDestinationFunding],
        signer: KeychainSigner
    ) async throws -> [UpdatedBalance] {
        try await resumeFundFromAssetLock(
            outPointTxid: outPointTxid, outPointVout: outPointVout,
            platformAccountIndex: platformAccountIndex, destinations: destinations, signer: signer,
            waitEvidence: .discard
        ).value
    }

    /// ``resumeFundFromAssetLock(outPointTxid:outPointVout:platformAccountIndex:destinations:signer:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// updated balances. Refuses, fails and succeeds exactly as the plain
    /// call does, and like it is not admitted as a native operation of the
    /// manager (#6003).
    ///
    /// Its one step, ``WalletWriteStep/addressFundingFromAssetLock``, always
    /// holds what the wait established: a funding succeeds only once its
    /// wait returned, so this write gives no absent reason. When the
    /// transition was submitted again with a ChainLock proof, it holds the
    /// wait of that submission.
    public func resumeFundFromAssetLockWithWaitResult(
        outPointTxid: Data,
        outPointVout: UInt32,
        platformAccountIndex: UInt32,
        destinations: [PlatformAddressDestinationFunding],
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await resumeFundFromAssetLock(
            outPointTxid: outPointTxid, outPointVout: outPointVout,
            platformAccountIndex: platformAccountIndex, destinations: destinations, signer: signer,
            waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func resumeFundFromAssetLock<Evidence>(
        outPointTxid: Data,
        outPointVout: UInt32,
        platformAccountIndex: UInt32,
        destinations: [PlatformAddressDestinationFunding],
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        guard outPointTxid.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "outPointTxid must be exactly 32 bytes (was \(outPointTxid.count))"
            )
        }
        let handle = self.handle
        let signerHandle = signer.handle
        let rows = destinations
        let coreSigner = MnemonicResolver()

        return try await Task.detached(priority: .userInitiated) {
            () -> (value: [UpdatedBalance], evidence: Evidence) in
            var outPoint = OutPointFFI(
                txid: Self.txidTuple(from: outPointTxid),
                vout: outPointVout
            )
            var changeset = PlatformAddressChangeSetFFI(updated: nil, updated_count: 0)
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer, coreSigner)) {
                    PlatformAddressDestinationMarshalling.withFundingRows(rows) { addrBp in
                        platform_address_wallet_resume_fund_from_asset_lock_signer_typed_with_wait_result(
                            handle,
                            &outPoint,
                            platformAccountIndex,
                            addrBp.baseAddress,
                            UInt(addrBp.count),
                            signerHandle,
                            coreSigner.handle,
                            &changeset,
                            waitResultOut
                        )
                    }
                }
            }, value: {
                defer { platform_address_wallet_free_changeset(&changeset) }
                return Self.decodeChangeset(&changeset)
            })
        }.value
    }

    /// Pay a THIRD PARTY's platform address, of any address type, from a
    /// Core L1 asset lock, keeping the remainder on one of this wallet's own
    /// addresses. The typed sibling of
    /// `fundFromAssetLockExternal(amountDuffs:fundingAccountIndex:platformAccountIndex:recipients:signer:onAssetLockBuilt:maxFeeDuffs:)`;
    /// bridges `platform_address_wallet_fund_from_asset_lock_external_signer_typed`.
    ///
    /// Same contract as the fixed-size overload (the recipients are stored
    /// with the lock, and an interrupted payment is finished with
    /// `resumeFundFromAssetLockToRecordedRecipients(outPointTxid:outPointVout:signer:)`),
    /// except that the recipients are marshalled as in
    /// `fundFromAssetLock(amountDuffs:fundingAccountIndex:platformAccountIndex:destinations:signer:onAssetLockBuilt:maxFeeDuffs:)`
    /// with no Swift pre-flight: `platform-wallet` owns the recipient rules.
    /// `maxFeeDuffs` is as for the fixed-size overload. Like it, this is not
    /// admitted as a native operation of the manager (#6003).
    @discardableResult
    public func fundFromAssetLockExternal(
        amountDuffs: UInt64,
        fundingAccountIndex: UInt32,
        platformAccountIndex: UInt32,
        destinations: [PlatformAddressDestinationFunding],
        signer: KeychainSigner,
        onAssetLockBuilt: AssetLockBuiltHandler? = nil,
        maxFeeDuffs: UInt64? = nil
    ) async throws -> [UpdatedBalance] {
        try await fundFromAssetLockExternal(
            amountDuffs: amountDuffs, fundingAccountIndex: fundingAccountIndex,
            platformAccountIndex: platformAccountIndex, destinations: destinations, signer: signer,
            onAssetLockBuilt: onAssetLockBuilt, maxFeeDuffs: maxFeeDuffs, waitEvidence: .discard
        ).value
    }

    /// ``fundFromAssetLockExternal(amountDuffs:fundingAccountIndex:platformAccountIndex:destinations:signer:onAssetLockBuilt:maxFeeDuffs:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// updated balances. Refuses, fails and succeeds exactly as the plain
    /// call does, and like it is not admitted as a native operation of the
    /// manager (#6003).
    ///
    /// Its one step, ``WalletWriteStep/addressFundingFromAssetLock``, always
    /// holds what the wait established: a funding succeeds only once its
    /// wait returned, so this write gives no absent reason. When the
    /// transition was submitted again with a ChainLock proof, it holds the
    /// wait of that submission.
    public func fundFromAssetLockExternalWithWaitResult(
        amountDuffs: UInt64,
        fundingAccountIndex: UInt32,
        platformAccountIndex: UInt32,
        destinations: [PlatformAddressDestinationFunding],
        signer: KeychainSigner,
        onAssetLockBuilt: AssetLockBuiltHandler? = nil,
        maxFeeDuffs: UInt64? = nil
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await fundFromAssetLockExternal(
            amountDuffs: amountDuffs, fundingAccountIndex: fundingAccountIndex,
            platformAccountIndex: platformAccountIndex, destinations: destinations, signer: signer,
            onAssetLockBuilt: onAssetLockBuilt, maxFeeDuffs: maxFeeDuffs,
            waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func fundFromAssetLockExternal<Evidence>(
        amountDuffs: UInt64,
        fundingAccountIndex: UInt32,
        platformAccountIndex: UInt32,
        destinations: [PlatformAddressDestinationFunding],
        signer: KeychainSigner,
        onAssetLockBuilt: AssetLockBuiltHandler?,
        maxFeeDuffs: UInt64?,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        let handle = self.handle
        let signerHandle = signer.handle
        let rows = destinations
        let coreSigner = MnemonicResolver()

        return try await Task.detached(priority: .userInitiated) {
            () -> (value: [UpdatedBalance], evidence: Evidence) in
            var changeset = PlatformAddressChangeSetFFI(updated: nil, updated_count: 0)
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer, coreSigner)) {
                    withAssetLockBuiltCallback(onAssetLockBuilt) { builtFn, builtContext in
                        PlatformAddressDestinationMarshalling.withFundingRows(rows) { addrBp in
                            platform_address_wallet_fund_from_asset_lock_external_signer_typed_with_wait_result(
                                handle,
                                amountDuffs,
                                // UInt64.max sets no fee ceiling.
                                maxFeeDuffs ?? .max,
                                fundingAccountIndex,
                                platformAccountIndex,
                                addrBp.baseAddress,
                                UInt(addrBp.count),
                                signerHandle,
                                coreSigner.handle,
                                &changeset,
                                builtFn,
                                builtContext,
                                waitResultOut
                            )
                        }
                    }
                }
            }, value: {
                defer { platform_address_wallet_free_changeset(&changeset) }
                return Self.decodeChangeset(&changeset)
            })
        }.value
    }

    /// Resume a stuck external-recipient funding flow from an already-tracked
    /// asset lock, to destinations of any address type. The typed sibling of
    /// `resumeFundFromAssetLockExternal(outPointTxid:outPointVout:platformAccountIndex:recipients:signer:)`;
    /// bridges
    /// `platform_address_wallet_resume_fund_from_asset_lock_external_signer_typed`.
    /// Prefer
    /// `resumeFundFromAssetLockToRecordedRecipients(outPointTxid:outPointVout:signer:)`
    /// for a lock that recorded its recipients; this one refuses any other
    /// list for it. Like the fixed-size overload, this is not admitted as a native operation of the
    /// manager (#6003).
    ///
    /// - Parameters:
    ///   - outPointTxid: 32-byte raw txid (little-endian wire order).
    ///   - outPointVout: Funding output index.
    @discardableResult
    public func resumeFundFromAssetLockExternal(
        outPointTxid: Data,
        outPointVout: UInt32,
        platformAccountIndex: UInt32,
        destinations: [PlatformAddressDestinationFunding],
        signer: KeychainSigner
    ) async throws -> [UpdatedBalance] {
        try await resumeFundFromAssetLockExternal(
            outPointTxid: outPointTxid, outPointVout: outPointVout,
            platformAccountIndex: platformAccountIndex, destinations: destinations, signer: signer,
            waitEvidence: .discard
        ).value
    }

    /// ``resumeFundFromAssetLockExternal(outPointTxid:outPointVout:platformAccountIndex:destinations:signer:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// updated balances. Refuses, fails and succeeds exactly as the plain
    /// call does, and like it is not admitted as a native operation of the
    /// manager (#6003).
    ///
    /// Its one step, ``WalletWriteStep/addressFundingFromAssetLock``, always
    /// holds what the wait established: a funding succeeds only once its
    /// wait returned, so this write gives no absent reason. When the
    /// transition was submitted again with a ChainLock proof, it holds the
    /// wait of that submission.
    public func resumeFundFromAssetLockExternalWithWaitResult(
        outPointTxid: Data,
        outPointVout: UInt32,
        platformAccountIndex: UInt32,
        destinations: [PlatformAddressDestinationFunding],
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await resumeFundFromAssetLockExternal(
            outPointTxid: outPointTxid, outPointVout: outPointVout,
            platformAccountIndex: platformAccountIndex, destinations: destinations, signer: signer,
            waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func resumeFundFromAssetLockExternal<Evidence>(
        outPointTxid: Data,
        outPointVout: UInt32,
        platformAccountIndex: UInt32,
        destinations: [PlatformAddressDestinationFunding],
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        guard outPointTxid.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "outPointTxid must be exactly 32 bytes (was \(outPointTxid.count))"
            )
        }
        let handle = self.handle
        let signerHandle = signer.handle
        let rows = destinations
        let coreSigner = MnemonicResolver()

        return try await Task.detached(priority: .userInitiated) {
            () -> (value: [UpdatedBalance], evidence: Evidence) in
            var outPoint = OutPointFFI(
                txid: Self.txidTuple(from: outPointTxid),
                vout: outPointVout
            )
            var changeset = PlatformAddressChangeSetFFI(updated: nil, updated_count: 0)
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer, coreSigner)) {
                    PlatformAddressDestinationMarshalling.withFundingRows(rows) { addrBp in
                        platform_address_wallet_resume_fund_from_asset_lock_external_signer_typed_with_wait_result(
                            handle,
                            &outPoint,
                            platformAccountIndex,
                            addrBp.baseAddress,
                            UInt(addrBp.count),
                            signerHandle,
                            coreSigner.handle,
                            &changeset,
                            waitResultOut
                        )
                    }
                }
            }, value: {
                defer { platform_address_wallet_free_changeset(&changeset) }
                return Self.decodeChangeset(&changeset)
            })
        }.value
    }

    /// Resume an interrupted external Platform-address funding to the
    /// recipients its lock recorded. The caller names none, so a recovery
    /// cannot redirect the payment or consume it into this wallet. Bridges
    /// `platform_address_wallet_resume_fund_from_asset_lock_to_recorded_recipients_signer`;
    /// Rust finds the platform payment account holding the recorded remainder
    /// address.
    ///
    /// This pays what the lock records when the call runs. A host that must pay
    /// exactly the list it showed passes that whole list, the entry without
    /// credits included, and the platform account of that entry's address to
    /// `resumeFundFromAssetLockExternal(outPointTxid:outPointVout:platformAccountIndex:destinations:signer:)`,
    /// which is refused when the list differs from the record. A lock that
    /// records none is not refused there: it pays the list passed.
    ///
    /// Refused before anything is submitted: `assetLockNotTracked` (which alone
    /// does not establish that nothing was sent, so never fund another payment
    /// on it), `assetLockFundingMismatch` for another funding type,
    /// `assetLockAlreadyConsumed`, and `invalidParameter` for a lock that
    /// records no recipients. Such a lock is an owned funding or an external
    /// payment tracked before recipients were recorded: resume the latter to
    /// the payees you saved with the payment, and use
    /// [`resumeFundFromAssetLock`] only for a lock you know is this wallet's
    /// own. On any error read its `payment` class: after `.maybeSent` reconcile
    /// the payment instead of making another. A payment the network can no
    /// longer make is refused too, by the wallet or, for a lock already final
    /// on Core, possibly only by Platform: see [`externalFundingIsUnpayable`].
    ///
    /// Not admitted as a native operation of the manager, for the same
    /// reason as [`resumeFundFromAssetLock`] (#6003).
    ///
    /// - Parameters:
    ///   - outPointTxid: 32-byte raw txid (little-endian wire order).
    ///   - outPointVout: Funding output index.
    ///
    /// Returns the updated balances of this wallet's own P2PKH addresses, in
    /// practice the remainder; it is empty for a P2PQKH remainder and says
    /// nothing about the payees.
    @discardableResult
    public func resumeFundFromAssetLockToRecordedRecipients(
        outPointTxid: Data,
        outPointVout: UInt32,
        signer: KeychainSigner
    ) async throws -> [UpdatedBalance] {
        try await resumeFundFromAssetLockToRecordedRecipients(
            outPointTxid: outPointTxid, outPointVout: outPointVout, signer: signer,
            waitEvidence: .discard
        ).value
    }

    /// ``resumeFundFromAssetLockToRecordedRecipients(outPointTxid:outPointVout:signer:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// updated balances. Refuses, fails and succeeds exactly as the plain
    /// call does, and like it is not admitted as a native operation of the
    /// manager (#6003).
    ///
    /// Its one step, ``WalletWriteStep/addressFundingFromAssetLock``, always
    /// holds what the wait established: a funding succeeds only once its
    /// wait returned, so this write gives no absent reason. When the
    /// transition was submitted again with a ChainLock proof, it holds the
    /// wait of that submission.
    public func resumeFundFromAssetLockToRecordedRecipientsWithWaitResult(
        outPointTxid: Data,
        outPointVout: UInt32,
        signer: KeychainSigner
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await resumeFundFromAssetLockToRecordedRecipients(
            outPointTxid: outPointTxid, outPointVout: outPointVout, signer: signer,
            waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func resumeFundFromAssetLockToRecordedRecipients<Evidence>(
        outPointTxid: Data,
        outPointVout: UInt32,
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        guard outPointTxid.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "outPointTxid must be exactly 32 bytes (was \(outPointTxid.count))"
            )
        }
        let handle = self.handle
        let signerHandle = signer.handle
        // Constructed on the calling actor so it lives for the entire
        // detached Task; see `fundFromAssetLock`.
        let coreSigner = MnemonicResolver()

        return try await Task.detached(priority: .userInitiated) {
            () -> (value: [UpdatedBalance], evidence: Evidence) in
            var outPoint = OutPointFFI(
                txid: Self.txidTuple(from: outPointTxid),
                vout: outPointVout
            )
            var changeset = PlatformAddressChangeSetFFI(updated: nil, updated_count: 0)
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer, coreSigner)) {
                    platform_address_wallet_resume_fund_from_asset_lock_to_recorded_recipients_signer_with_wait_result(
                        handle,
                        &outPoint,
                        signerHandle,
                        coreSigner.handle,
                        &changeset,
                        waitResultOut
                    )
                }
            }, value: {
                defer { platform_address_wallet_free_changeset(&changeset) }
                return Self.decodeChangeset(&changeset)
            })
        }.value
    }

    /// Whether the interrupted external Platform-address funding at the
    /// outpoint can no longer be paid: at the protocol version the network is
    /// proved to run now, Platform no longer credits the type of a recorded
    /// address. Bridges `platform_address_wallet_external_funding_is_unpayable`.
    ///
    /// Only on `true`, show the user the recorded recipients
    /// (`ManagedPlatformWallet.assetLockPlatformAddressRecipients`), have them
    /// confirm that these will not be paid, and call
    /// [`refundUnpayableExternalFunding`]. On `false` the payment can still be
    /// made, now or once the network has the address type: finish it with
    /// [`resumeFundFromAssetLockToRecordedRecipients`].
    ///
    /// Asks the network for its protocol version and submits nothing. A lock
    /// that is not tracked, of another funding type, consumed or recording no
    /// recipients is refused with the errors of that resume. The answer is
    /// about the payment only: it does not promise that a refund goes through.
    ///
    /// - Parameters:
    ///   - outPointTxid: 32-byte raw txid (little-endian wire order).
    ///   - outPointVout: Funding output index.
    public func externalFundingIsUnpayable(
        outPointTxid: Data,
        outPointVout: UInt32
    ) async throws -> Bool {
        guard outPointTxid.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "outPointTxid must be exactly 32 bytes (was \(outPointTxid.count))"
            )
        }
        let handle = self.handle
        return try await runAdmittedDetached("externalFundingIsUnpayable") {
            var outPoint = OutPointFFI(
                txid: Self.txidTuple(from: outPointTxid),
                vout: outPointVout
            )
            var unpayable = false
            try withExtendedLifetime(self) {
                platform_address_wallet_external_funding_is_unpayable(handle, &outPoint, &unpayable)
            }.check()
            return unpayable
        }
    }

    /// Take back an interrupted external Platform-address funding that the
    /// network can no longer pay ([`externalFundingIsUnpayable`]): the whole
    /// value of its lock, less the fee, is credited to an unused post-quantum
    /// address of this wallet, which Rust picks. **The recorded recipients are
    /// not paid**, so ask the user to confirm that first. Bridges
    /// `platform_address_wallet_refund_unpayable_external_funding_signer`.
    ///
    /// Refused before anything is submitted:
    /// - `assetLockRecipientMismatch` while the payment can still be made, and
    ///   for other recipients than the lock recorded;
    /// - `unknown` when the wallet holds no unused post-quantum address in the
    ///   account of the recorded remainder: call `deriveP2pqkhAddresses`, then
    ///   this again;
    /// - `p2pqkhAddressStorageUnsupported` on a manager that does not store
    ///   those addresses;
    /// - the refusals of [`resumeFundFromAssetLockToRecordedRecipients`].
    ///
    /// `assetLockAlreadyConsumed` reports the lock as already used, as when the
    /// recipients were paid after all or an earlier refund went through. It can
    /// be the unproved answer of one node: the lock is then still tracked, and
    /// calling again is safe.
    ///
    /// The refunded lock keeps its recorded recipients and ends at
    /// `ManagedAssetLockManager.AssetLockStatus.refunded`, which a paid one
    /// never has. On an error whose `payment` class is `.maybeSent` the outcome
    /// is not known and calling again is safe, unlike for a payment: it gives
    /// the money back, stores the record of a refund that went through, or
    /// throws `assetLockAlreadyConsumed`.
    ///
    /// It returns no balance: read the credited one with `p2pqkhAddresses()`.
    /// Like the fundings, it is not admitted as a native operation of the
    /// manager (#6003), as the lock can wait for a ChainLock with no deadline.
    ///
    /// - Parameters:
    ///   - outPointTxid: 32-byte raw txid (little-endian wire order).
    ///   - outPointVout: Funding output index.
    ///   - confirmedRecipients: The recipients the user confirmed will not be
    ///     paid, as `ManagedPlatformWallet.assetLockPlatformAddressRecipients`
    ///     returned them, the remainder (`credits == nil`) included. Rust
    ///     checks them against the lock.
    ///   - signer: `KeychainSigner` for the address-funding transition.
    public func refundUnpayableExternalFunding(
        outPointTxid: Data,
        outPointVout: UInt32,
        confirmedRecipients: [PlatformAddressDestinationFunding],
        signer: KeychainSigner
    ) async throws {
        try await refundUnpayableExternalFunding(
            outPointTxid: outPointTxid, outPointVout: outPointVout,
            confirmedRecipients: confirmedRecipients, signer: signer, waitEvidence: .discard
        )
    }

    /// ``refundUnpayableExternalFunding(outPointTxid:outPointVout:confirmedRecipients:signer:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the refund succeeded. Refuses, fails and succeeds exactly as
    /// the plain call does, and like it is not admitted as a native
    /// operation of the manager (#6003).
    ///
    /// Its one step, ``WalletWriteStep/addressFundingFromAssetLock``, holds
    /// what the refund's wait established, the wait of a submission again
    /// with a ChainLock proof included. A call made again after an earlier
    /// one of this session sent the refund and proved it executed, but could
    /// not store its record, only stores that record: it sends nothing and
    /// waits for nothing, so its evidence has no steps. Empty evidence means
    /// this call holds no result of a wait, never that nothing was sent.
    public func refundUnpayableExternalFundingWithWaitResult(
        outPointTxid: Data,
        outPointVout: UInt32,
        confirmedRecipients: [PlatformAddressDestinationFunding],
        signer: KeychainSigner
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await refundUnpayableExternalFunding(
            outPointTxid: outPointTxid, outPointVout: outPointVout,
            confirmedRecipients: confirmedRecipients, signer: signer, waitEvidence: .keepWalletWrite
        )
    }

    private func refundUnpayableExternalFunding<Evidence>(
        outPointTxid: Data,
        outPointVout: UInt32,
        confirmedRecipients: [PlatformAddressDestinationFunding],
        signer: KeychainSigner,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        guard outPointTxid.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "outPointTxid must be exactly 32 bytes (was \(outPointTxid.count))"
            )
        }
        let handle = self.handle
        let signerHandle = signer.handle
        // Constructed on the calling actor so it lives for the entire
        // detached Task; see `fundFromAssetLock`.
        let coreSigner = MnemonicResolver()

        return try await Task.detached(priority: .userInitiated) { () -> Evidence in
            var outPoint = OutPointFFI(
                txid: Self.txidTuple(from: outPointTxid),
                vout: outPointVout
            )
            var changeset = PlatformAddressChangeSetFFI(updated: nil, updated_count: 0)
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer, coreSigner)) {
                    PlatformAddressDestinationMarshalling.withFundingRows(confirmedRecipients) { rows in
                        platform_address_wallet_refund_unpayable_external_funding_signer_with_wait_result(
                            handle,
                            &outPoint,
                            rows.baseAddress,
                            UInt(rows.count),
                            signerHandle,
                            coreSigner.handle,
                            &changeset,
                            waitResultOut
                        )
                    }
                }
            }, value: {
                platform_address_wallet_free_changeset(&changeset)
            }).evidence
        }.value
    }

    /// Marshal recipients into the FFI address array.
    ///
    /// Pure marshalling: one `FundingAddressEntryFFI` per recipient, in
    /// whatever order the caller supplied. The Rust side collects them
    /// into a `BTreeMap<PlatformAddress, Option<Credits>>`, so the
    /// caller's ordering carries no meaning — it is a set.
    ///
    /// In particular, Swift does NOT compute the fee strategy. The
    /// `ReduceOutput(index)` step that names the fee-paying output is
    /// positional against that map's lexicographic key order, which is
    /// a consensus rule
    /// (`deduct_fee_from_outputs_or_remaining_balance_of_inputs`); it is
    /// derived in `platform-wallet` (`remainder_fee_strategy`) so that
    /// every binding gets the same answer without reimplementing
    /// `PlatformAddress`'s `Ord`.
    static func marshalRecipients(
        _ recipients: [FundFromAssetLockRecipient]
    ) -> [FundingAddressEntryFFI] {
        recipients.map { r -> FundingAddressEntryFFI in
            FundingAddressEntryFFI(
                address: PlatformAddressFFI(
                    address_type: r.addressType,
                    hash: Self.hashTuple(from: r.hash)
                ),
                has_balance: r.credits != nil,
                balance: r.credits ?? 0
            )
        }
    }

    /// Copy a 32-byte txid `Data` into the C tuple `OutPointFFI` wants.
    private static func txidTuple(
        from data: Data
    ) -> (
        UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
        UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
        UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
        UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
    ) {
        var tuple: (
            UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
            UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
            UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8,
            UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8, UInt8
        ) = (
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
        )
        data.withUnsafeBytes { src in
            Swift.withUnsafeMutableBytes(of: &tuple) { dst in
                dst.copyMemory(from: src)
            }
        }
        return tuple
    }

    /// Pre-flight for the external-recipient entry points.
    ///
    /// Sibling to [`fundFromAssetLockPreflight`]: every rule there still
    /// applies verbatim — exactly one remainder, P2PKH only (address
    /// type `0`), 20-byte hashes. Third-party explicit-amount
    /// recipients were already permitted by those rules, because
    /// ownership is not something Swift can check: only the Rust side
    /// knows which addresses belong to `platformAccountIndex`, and it
    /// enforces the remaining rule (the remainder must be ours) in
    /// `fund_from_asset_lock_external`.
    ///
    /// The one rule this ADDS: at least one explicit-amount recipient.
    /// A call with nothing but a remainder makes no external payment at
    /// all, so it is a caller mistake — [`fundFromAssetLock`] is the
    /// entry point for pure self-funding, and it validates the
    /// destination properly.
    static func fundFromAssetLockExternalPreflight(
        recipients: [FundFromAssetLockRecipient]
    ) throws {
        try Self.fundFromAssetLockPreflight(recipients: recipients)
        guard recipients.contains(where: { $0.credits != nil }) else {
            throw PlatformWalletError.invalidParameter(
                "fundFromAssetLockExternal requires at least one explicit-amount recipient; "
                    + "a remainder-only request funds nothing externally — use fundFromAssetLock"
            )
        }
    }

    /// Validate the recipient list before the FFI sees it. The Rust
    /// side enforces the same invariants — we duplicate them here so
    /// the user gets a synchronous error before paying for the Task
    /// detach + handle marshaling.
    static func fundFromAssetLockPreflight(
        recipients: [FundFromAssetLockRecipient]
    ) throws {
        guard !recipients.isEmpty else {
            throw PlatformWalletError.invalidParameter("recipients is empty")
        }
        let noneCount = recipients.filter { $0.credits == nil }.count
        guard noneCount == 1 else {
            throw PlatformWalletError.invalidParameter(
                "Exactly one recipient must have credits = nil (the remainder recipient), found \(noneCount)"
            )
        }
        for r in recipients {
            // The Rust FFI accepts only addressType == 0 (P2PKH) — see
            // `impl TryFrom<PlatformAddressFFI> for PlatformAddress` in
            // packages/rs-platform-wallet-ffi/src/platform_address_types.rs,
            // which rejects P2SH with a type-specific message. Catch the
            // P2SH discriminant here too so the caller gets a synchronous
            // error instead of paying for the Task detach + signer pin
            // and then receiving the same rejection from Rust.
            guard r.addressType == 0 else {
                throw PlatformWalletError.invalidParameter(
                    "FundFromAssetLockRecipient.addressType must be 0 (P2PKH) for platform-address funding (got \(r.addressType))"
                )
            }
            guard r.hash.count == 20 else {
                throw PlatformWalletError.invalidParameter(
                    "FundFromAssetLockRecipient.hash must be exactly 20 bytes (got \(r.hash.count))"
                )
            }
        }
    }

    /// Convert an FFI changeset into the Swift-facing `[UpdatedBalance]`.
    /// Shared between the wallet-balance and resume entry points so
    /// both produce identically-shaped results.
    static func decodeChangeset(
        _ changeset: inout PlatformAddressChangeSetFFI
    ) -> [UpdatedBalance] {
        guard let updatedPtr = changeset.updated, changeset.updated_count > 0 else {
            return []
        }
        return (0..<Int(changeset.updated_count)).map { i in
            let entry = updatedPtr[i]
            let hashData = withUnsafeBytes(of: entry.address.hash) { Data($0) }
            return UpdatedBalance(
                addressType: entry.address.address_type,
                hash: hashData,
                balance: entry.balance,
                nonce: entry.nonce,
                accountIndex: entry.account_index,
                addressIndex: entry.address_index
            )
        }
    }
}
