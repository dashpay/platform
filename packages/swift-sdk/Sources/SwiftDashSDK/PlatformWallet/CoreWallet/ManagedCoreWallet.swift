import Foundation
import DashSDKFFI

/// Authoritative network outcome for a signed Core transaction.
///
/// `accepted` means Dash Core accepted the transaction into its mempool or
/// already knows it; it does not mean the transaction is mined or
/// InstantSend-locked. `unknown` must not be retried automatically because the
/// Core response may have been lost after acceptance. The `payment` of
/// `rejected` and `unknown` is Rust's class of the result (`nil` when Rust
/// gave none), for a screen to hold or release a form by, and for an error
/// made from the outcome to carry; it is never derived here.
public enum CoreTransactionBroadcastOutcome: Equatable, Sendable {
    case accepted(txid: String)
    case rejected(txid: String, reason: String, payment: PlatformPaymentClass? = nil)
    case unknown(txid: String, reason: String, payment: PlatformPaymentClass? = nil)

    public var txid: String {
        switch self {
        case .accepted(let txid), .rejected(let txid, _, _), .unknown(let txid, _, _):
            return txid
        }
    }

    init(
        resultCode: PlatformWalletResultCode,
        txid: String,
        reason: String,
        payment: PlatformPaymentClass? = nil
    ) throws {
        switch resultCode {
        case .success:
            self = .accepted(txid: txid)
        case .errorTransactionBroadcastRejected:
            self = .rejected(txid: txid, reason: reason, payment: payment)
        case .errorTransactionBroadcastUnconfirmed:
            self = .unknown(txid: txid, reason: reason, payment: payment)
        default:
            throw PlatformWalletError.unknown(
                "Cannot create Core broadcast outcome from \(resultCode)"
            )
        }
    }
}

/// Core wallet for UTXO management, address derivation, and transaction broadcasting.
///
/// Obtained via `ManagedPlatformWallet.coreWallet()`.
public class ManagedCoreWallet {
    let handle: Handle

    init(handle: Handle) {
        self.handle = handle
    }

    deinit {
        core_wallet_destroy(handle).discard()
    }

    // MARK: - Balance

    /// Core wallet balance breakdown (lock-free atomic reads).
    public struct CoreBalance {
        /// Confirmed balance: coins in a block or InstantSend-locked, and the
        /// wallet's own change in the mempool before it is either. A payment
        /// does not spend that change yet, so this is not what a send can use:
        /// see ``pooledSpendableBalance(accountType:accountIndex:)``.
        public let confirmed: UInt64
        /// Unconfirmed balance (mempool-only). A payment does not spend it.
        public let unconfirmed: UInt64
        /// Immature balance (coinbase UTXOs not yet mature).
        public let immature: UInt64
        /// Locked balance (reserved for specific purposes).
        public let locked: UInt64

        public var total: UInt64 {
            confirmed + unconfirmed + immature + locked
        }
    }

    /// Read the current balance (lock-free atomic reads).
    public func balance() throws -> CoreBalance {
        var confirmed: UInt64 = 0
        var unconfirmed: UInt64 = 0
        var immature: UInt64 = 0
        var locked: UInt64 = 0
        try core_wallet_get_balance(
            handle, &confirmed, &unconfirmed, &immature, &locked
        ).check()

        return CoreBalance(
            confirmed: confirmed,
            unconfirmed: unconfirmed,
            immature: immature,
            locked: locked
        )
    }

    /// The balance a build funded by `accountType` could actually select from —
    /// the same accounts `finalizeAtomic` funds from, counting only UTXOs coin
    /// selection accepts.
    ///
    /// Gate amount entry on this, not on ``balance()``: that sums every funding
    /// account the wallet has, CoinJoin included, so a wallet holding mixed
    /// coins is offered money the build then refuses.
    ///
    /// Only final coins count: confirmed in a block or InstantSend-locked. A
    /// coin still waiting for either, the wallet's own change included, is left
    /// out until it is final, because a build does not spend it.
    ///
    /// Reservations are not subtracted — an in-flight build's inputs still
    /// count here. That is transient; the account-set difference is not.
    ///
    /// This is the GROSS sum, which is what an "available" line should show. A
    /// build needs `amount + fee`, so do not put this behind a max/"send all"
    /// control — use ``pooledMaxSendable(accountType:accountIndex:feeRateSatPerKb:)``.
    public func pooledSpendableBalance(
        accountType: CoreTransactionBuilder.AccountType = .allSpendable,
        accountIndex: UInt32 = 0
    ) throws -> UInt64 {
        var balance: UInt64 = 0
        try core_wallet_pooled_spendable_balance(
            handle, accountType.ffi, accountIndex, &balance
        ).check()
        return balance
    }

    /// The largest amount a build funded by `accountType` could actually pay
    /// out, net of the fee spending it costs — the figure a max/"send all"
    /// control must use.
    ///
    /// Entering ``pooledSpendableBalance(accountType:accountIndex:)`` verbatim
    /// as an amount fails: coin selection clears its available-versus-amount
    /// check and then cannot cover `amount + fee`. This prices the fee off the
    /// inputs that spending everything would take, so it needs no host-side
    /// headroom guess on top. Only final coins are priced in, as in
    /// ``pooledSpendableBalance(accountType:accountIndex:)``.
    ///
    /// `feeRateSatPerKb` defaults to 0, meaning the same rate a builder starts
    /// from; pass the host's rate if it sets one on its builders, or the answer
    /// will not match what the build charges.
    public func pooledMaxSendable(
        accountType: CoreTransactionBuilder.AccountType = .allSpendable,
        accountIndex: UInt32 = 0,
        feeRateSatPerKb: UInt64 = 0
    ) throws -> UInt64 {
        var maxSendable: UInt64 = 0
        try core_wallet_pooled_max_sendable(
            handle, accountType.ffi, accountIndex, feeRateSatPerKb, &maxSendable
        ).check()
        return maxSendable
    }

    /// Get the network this wallet operates on.
    public func network() throws -> Network {
        var ffiNetwork = FFINetwork(0)
        try core_wallet_get_network(handle, &ffiNetwork).check()
        return Network(ffiNetwork: ffiNetwork)
    }

    // MARK: - Addresses

    /// Get the next unused receive address for a specific BIP-44 account.
    public func nextReceiveAddress(accountIndex: UInt32 = 0) throws -> String {
        var addressPtr: UnsafeMutablePointer<CChar>? = nil
        try core_wallet_next_receive_address(handle, accountIndex, &addressPtr).check()
        guard let ptr = addressPtr else {
            throw PlatformWalletError.nullPointer(
                "core_wallet_next_receive_address returned a NULL address pointer"
            )
        }
        defer { core_wallet_free_address(ptr) }
        return String(cString: ptr)
    }

    /// Get the next unused change address for a specific BIP-44 account.
    public func nextChangeAddress(accountIndex: UInt32 = 0) throws -> String {
        var addressPtr: UnsafeMutablePointer<CChar>? = nil
        try core_wallet_next_change_address(handle, accountIndex, &addressPtr).check()
        guard let ptr = addressPtr else {
            throw PlatformWalletError.nullPointer(
                "core_wallet_next_change_address returned a NULL address pointer"
            )
        }
        defer { core_wallet_free_address(ptr) }
        return String(cString: ptr)
    }

    /// Widen the gap limit for an account, generating the addresses the wider
    /// limit now requires.
    public func setGapLimit(
        accountType: CoreTransactionBuilder.AccountType,
        accountIndex: UInt32,
        gapLimit: UInt32
    ) throws {
        try core_wallet_set_gap_limit(handle, accountType.ffi, accountIndex, gapLimit).check()
    }

    // MARK: - Message Signing

    /// Sign `message` with the private key behind `address` and return the
    /// signature as base64 — a **classic Dash signed message**, byte-for-byte
    /// compatible with dashj's `ECKey.signMessage` and Dash Core's `signmessage`
    /// RPC, and verifiable by `verifymessage`, `ECKey.verifyMessage`, and
    /// CrowdNode's server-side check.
    ///
    /// The signed digest is
    /// `SHA256d(prefix ‖ varint(message.utf8.count) ‖ message.utf8)`: the length
    /// prefix counts **UTF-8 bytes**, not `String.count`, which counts grapheme
    /// clusters and diverges for any non-ASCII text.
    /// The prefix is the historical `"\u{19}DarkCoin Signed Message:\n"` —
    /// *not* `"Dash"`. Dash inherited that string from before the rename and
    /// every existing verifier depends on it, so it can never change. The
    /// returned signature is the 65-byte BIP-137-style recoverable form
    /// (`header ‖ r ‖ s`, with `header = 27 + recoveryId + 4`, the `+ 4` marking
    /// a compressed public key), base64-encoded. A verifier recovers the public
    /// key from the digest and compares its hash to `address` — which is why
    /// only P2PKH addresses can sign: no other payload has a defined recovery
    /// comparison.
    ///
    /// This is a **proof of address ownership, not a spend** — the shape
    /// CrowdNode needs, where short strings (a withdrawal amount, the account
    /// email) are signed with the key behind the address that funded the
    /// account. No UTXO is selected, reserved, spent, or broadcast, no balance
    /// changes, and nothing is persisted, so calling it repeatedly is free and
    /// side-effect-free.
    ///
    /// `address` must be a P2PKH address of *this* wallet, on this wallet's
    /// network, already derived into one of its address pools, and belonging to
    /// a **signable funds account** (BIP44 / BIP32 / CoinJoin /
    /// DashPay-*receiving*). A watch-only DashPay **external** account holds a
    /// contact's receiving addresses whose private keys we never had, so those
    /// are refused exactly like any other address the wallet does not own.
    ///
    /// Signing is RFC6979 deterministic and low-s normalized, so the same
    /// (`address`, `message`) pair on the same seed always returns the same
    /// string.
    ///
    /// The key is derived through the Keychain mnemonic resolver Rust-side, like
    /// every other seed-backed path here, so no private key crosses the boundary
    /// and no resident seed is needed.
    ///
    /// - Parameters:
    ///   - address: the P2PKH address whose key signs; must be one this wallet
    ///     owns and has derived.
    ///   - message: the string to sign, **verbatim**. It is length-prefixed into
    ///     the digest, so trailing whitespace and newlines are significant and
    ///     the verifier must receive the identical bytes. An empty string is
    ///     valid and signable.
    /// - Returns: the base64 signature (88 characters for the 65-byte payload).
    /// - Throws: `PlatformWalletError.signingKeyUnavailable` when `address`
    ///   belongs to no signable funds account of this wallet;
    ///   `PlatformWalletError.invalidParameter` when it is unparseable, encoded
    ///   for another network, or not P2PKH.
    public func signMessage(address: String, message: String) throws -> String {
        guard !address.isEmpty else {
            throw PlatformWalletError.invalidParameter("address must not be empty")
        }

        // Resolver-backed core signer, as on every other seed-backed path.
        let coreSigner = MnemonicResolver()
        // Both arguments cross as raw UTF-8 bytes with an explicit length (no NUL
        // terminator), so an embedded NUL cannot truncate what actually gets
        // signed. `address` is non-empty per the guard above, so its
        // `baseAddress` is non-nil; an empty `message` yields a nil
        // `baseAddress`, which the FFI reads as the empty message at length 0 —
        // the one case where it accepts a null pointer.
        let addressBytes = Array(address.utf8)
        let messageBytes = Array(message.utf8)

        var signaturePtr: UnsafeMutablePointer<CChar>? = nil
        // `withExtendedLifetime` keeps the resolver alive across the synchronous
        // FFI call — the optimizer can otherwise drop it mid-call and a vtable
        // callback would use-after-free.
        let result: PlatformWalletFFIResult = withExtendedLifetime(coreSigner) {
            addressBytes.withUnsafeBufferPointer {
                addressBuf -> PlatformWalletFFIResult in
                messageBytes.withUnsafeBufferPointer {
                    messageBuf -> PlatformWalletFFIResult in
                    core_wallet_sign_message(
                        handle,
                        addressBuf.baseAddress,
                        UInt(addressBuf.count),
                        messageBuf.baseAddress,
                        UInt(messageBuf.count),
                        coreSigner.handle,
                        &signaturePtr
                    )
                }
            }
        }
        try result.check()

        guard let ptr = signaturePtr else {
            throw PlatformWalletError.nullPointer(
                "core_wallet_sign_message returned a NULL signature pointer"
            )
        }
        defer { core_wallet_free_address(ptr) }
        return String(cString: ptr)
    }

    // MARK: - Transactions

    /// Consume and broadcast an atomically finalized transaction, returning
    /// the authoritative accepted/rejected/unknown network outcome.
    ///
    /// - Important: `.errorStaleReservationToken` (native code 34) is a
    ///   **terminal** outcome, not a retryable one. It means the handle was held
    ///   until the wallet's `last_processed_height` advanced past the funding
    ///   reservation's age bound, so the transaction was refused *before* the
    ///   network was touched — nothing was sent.
    ///
    ///   Neither a retry nor an abandon is possible: `takeForBroadcast()` above
    ///   has already consumed this handle, so calling
    ///   `broadcastTransactionWithOutcome(_:)` again throws locally, and
    ///   `abandonTransaction(_:)` has nothing left to release. The refusal path
    ///   in Rust reconciles the reservation itself, releasing the inputs
    ///   owner-guarded.
    ///
    ///   **Recover by rebuilding the transaction.** The released inputs are
    ///   immediately reselectable by a fresh builder → `finalize` sequence, with
    ///   no cleanup call in between.
    public func broadcastTransactionWithOutcome(
        _ tx: FinalizedCoreTransaction
    ) throws -> CoreTransactionBroadcastOutcome {
        let (result, txid) = try broadcastSignedTransaction(tx)
        switch result.code {
        case .success, .errorTransactionBroadcastRejected,
             .errorTransactionBroadcastUnconfirmed:
            guard let txid else {
                throw PlatformWalletError.nullPointer(
                    "core_wallet_broadcast_signed_transaction returned a NULL txid pointer for \(result.code)",
                    payment: result.paymentClass ?? .handbackFailure
                )
            }
            return try CoreTransactionBroadcastOutcome(
                resultCode: result.code,
                txid: txid,
                reason: result.message ?? "<no detail from Rust>",
                payment: result.paymentClass
            )

        default:
            try result.throwIfError()
            throw PlatformWalletError.unknown(
                "core_wallet_broadcast_signed_transaction returned an unexpected success state"
            )
        }
    }

    /// Compatibility wrapper preserving the former throwing API. A rejected
    /// or unconfirmed broadcast throws the error the native result builds,
    /// with Rust's payment class on it.
    @available(*, deprecated, message: "Use broadcastTransactionWithOutcome(_:) and handle accepted/rejected/unknown")
    public func broadcastTransaction(_ tx: FinalizedCoreTransaction) throws -> String {
        let (result, txid) = try broadcastSignedTransaction(tx)
        return try Self.broadcastTxid(result: result, txid: txid)
    }

    /// The txid of a successful broadcast, or the error its native result
    /// builds (`throwIfError()`, which keeps the result's code, message and
    /// payment class).
    static func broadcastTxid(result: PlatformWalletResult, txid: String?) throws -> String {
        try result.throwIfError()
        guard let txid else {
            throw PlatformWalletError.nullPointer(
                "core_wallet_broadcast_signed_transaction returned a NULL txid pointer for \(result.code)",
                payment: .handbackFailure
            )
        }
        return txid
    }

    /// Consume `tx` and broadcast it: the owning native result and a copy of
    /// the txid it wrote (freed here), for both public broadcast APIs.
    private func broadcastSignedTransaction(
        _ tx: FinalizedCoreTransaction
    ) throws -> (result: PlatformWalletResult, txid: String?) {
        let transactionHandle = try tx.takeForBroadcast()
        var txidPtr: UnsafeMutablePointer<CChar>? = nil
        let result = PlatformWalletResult(core_wallet_broadcast_signed_transaction(
            handle,
            transactionHandle,
            &txidPtr
        ))
        defer {
            if let txidPtr {
                core_wallet_free_address(txidPtr)
            }
        }
        return (result, txidPtr.map { String(cString: $0) })
    }

    /// Broadcast the deferred (BIP70/BIP270) payment behind `token` and return
    /// its txid. The token is consumed atomically before the send, so a repeated
    /// or concurrent broadcast gets an error rather than a second send.
    ///
    /// An unusable token surfaces as one of three sibling errors instead:
    /// `.staleReservationToken` (34) — the reservation may already have aged out
    /// of key-wallet's TTL, rebuild the payment; `.reservationTokenConsumed`
    /// (35) — unknown, already broadcast, or already released;
    /// `.reservationWalletMismatch` (36) — minted against a different wallet
    /// generation. `.notFound` (98) means the token's wallet was removed from
    /// the manager entirely. None of them touched the network and none is
    /// retryable in place.
    ///
    /// Kotlin parity: `ManagedCoreWallet.broadcastSignedPayment`
    /// (`ManagedCoreWallet.kt`).
    func broadcastSignedPayment(token: UInt64) throws -> String {
        var txidPtr: UnsafeMutablePointer<CChar>? = nil
        try core_wallet_signed_payment_broadcast(handle, token, &txidPtr).check()
        guard let ptr = txidPtr else {
            throw PlatformWalletError.nullPointer(
                "core_wallet_signed_payment_broadcast returned a NULL txid pointer",
                payment: .handbackFailure
            )
        }
        defer { core_wallet_free_address(ptr) }
        return String(cString: ptr)
    }

    /// Consume without sending and release its reservation immediately.
    public func abandonTransaction(_ tx: FinalizedCoreTransaction) throws {
        try core_wallet_abandon_signed_transaction(
            handle,
            tx.takeForAbandon()
        ).check()
    }
}
