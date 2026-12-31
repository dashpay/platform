import Foundation
import DashSDKFFI

// Platform → Shielded from the wallet's own P2PQKH (`dash1q`) addresses as
// well as its P2PKH ones. Rust chooses the inputs, decides whether the
// mnemonic is needed and signs for the P2PQKH addresses; these calls marshal.
extension PlatformWalletManager {
    /// The cached amount a Platform Payment account can shield with
    /// [`shieldedShieldWithP2pqkh`] or [`shieldedShieldToRecipientWithP2pqkh`]:
    /// [`shieldedShieldPreflight`] with the account's P2PQKH addresses counted
    /// as well as its P2PKH ones.
    ///
    /// A P2PQKH address counts with the balance Platform last proved for it,
    /// and for nothing while the wallet holds no proven balance for it: read
    /// the balances first (`refreshP2pqkhAddresses(_:)`, or a Platform address
    /// sync). No mnemonic is read and nothing is signed.
    ///
    /// Rust chooses the inputs as for [`shieldedShieldPreflight`], over both
    /// kinds of address: in address order, where P2PKH addresses come before
    /// P2PQKH ones, each while it pays for its own bytes and the paying
    /// address (the first) keeps the reserve. `feeReserveCredits` is what that
    /// set leaves on the paying address: the shared fee reserve and, from
    /// protocol version 16, the archive fee of the whole transition, budgeted
    /// with the largest post-quantum signature (about 8 kB) for every P2PQKH
    /// input. One shield holds fewer P2PQKH inputs than its sixteen-input
    /// cap, because of their bytes.
    ///
    /// P2PQKH addresses exist from protocol version 16. Below it the result is
    /// the one [`shieldedShieldPreflight`] gives.
    public func shieldedShieldPreflightWithP2pqkh(
        walletId: Data,
        paymentAccount: UInt32 = 0
    ) async throws -> ShieldedShieldPreflight {
        try await shieldPreflight(
            "shieldedShieldPreflightWithP2pqkh", walletId: walletId,
            paymentAccount: paymentAccount,
            export: platform_wallet_manager_shielded_shield_preflight_with_p2pqkh)
    }

    /// Platform → Shielded, spending from the P2PQKH addresses of
    /// `paymentAccount` as well as its P2PKH ones, into the bound shielded
    /// sub-wallet's pool.
    ///
    /// [`shieldedShield`] with both kinds of input. Rust chooses the inputs as
    /// [`shieldedShieldPreflightWithP2pqkh`] describes: every amount up to its
    /// `maxShieldableCredits` is one this call can make from the same cached
    /// balances.
    ///
    /// `addressSigner` signs for the P2PKH addresses, and may read the
    /// wallet's mnemonic through its own resolver to do so, as in
    /// [`shieldedShield`]. The P2PQKH ones are signed for in Rust, with keys
    /// derived from the mnemonic Rust reads from `storage` for this call and
    /// wipes. Call this while the Keychain can be read.
    ///
    /// P2PQKH addresses exist from protocol version 16. Below it, and when no
    /// P2PQKH address of the account holds proven credits, this behaves like
    /// [`shieldedShield`]: Rust does not ask `storage` for the mnemonic.
    ///
    /// Throws what [`shieldedShield`] throws, `.shieldedSpendUnconfirmed`
    /// included (do NOT retry). With nothing sent it also throws
    /// `.walletOperation` when the mnemonic cannot be read or is not this
    /// wallet's, and `.shieldedInsufficientBalance` for an amount above the
    /// preflight's maximum (a shortfall of the payment account, not of notes).
    ///
    /// The balances of the addresses spent from are not written back by the
    /// shield: run a Platform address sync, or `refreshP2pqkhAddresses(_:)`
    /// for the P2PQKH ones, before the next preflight.
    ///
    /// Admitted until its result is delivered, as [`shieldedShield`] is.
    ///
    /// `maxFeeCredits`, when given, is the most the shield may keep for its
    /// fee: the `feeReserveCredits` [`shieldedShieldPreflightWithP2pqkh`]
    /// showed. Rust plans the inputs again when the shield runs. One that
    /// would keep more, as when a P2PQKH address received credits since the
    /// fee was shown, throws
    /// `.addressFeeAboveLimit(feeCredits:maxFeeCredits:payment:)` before
    /// anything is signed, proved or sent (`payment` is not sent); Rust may
    /// have read the mnemonic by then. Show `feeCredits` and shield again
    /// with it as the limit once the user accepts it. `nil` sets no limit.
    public func shieldedShieldWithP2pqkh(
        walletId: Data,
        shieldedAccount: UInt32 = 0,
        paymentAccount: UInt32 = 0,
        amount: UInt64,
        maxFeeCredits: UInt64? = nil,
        addressSigner: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws {
        try await shieldedShieldWithP2pqkh(
            walletId: walletId, shieldedAccount: shieldedAccount, paymentAccount: paymentAccount,
            amount: amount, maxFeeCredits: maxFeeCredits, addressSigner: addressSigner,
            storage: storage, waitEvidence: .discard)
    }

    /// ``shieldedShieldWithP2pqkh(walletId:shieldedAccount:paymentAccount:amount:maxFeeCredits:addressSigner:storage:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the shield succeeded. Refuses, fails and succeeds exactly as
    /// the plain call does, `.shieldedSpendUnconfirmed` included, after
    /// which it must not be sent again.
    ///
    /// Its one step, ``WalletWriteStep/shield``, holds what the wait
    /// established. A shield from Platform addresses is a pending operation,
    /// and it succeeds once it is proved executed, by its wait or by proved
    /// reads. Where the wait returned no verified result and proved reads
    /// then showed the shield executed, the step carries no wait and one of
    /// two reasons, by what those reads showed:
    /// ``WalletWriteAbsentWait/provedByLaterRead`` where a proved block
    /// holds this call's own transition with result code 0, and
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead`` where the nonces it
    /// signed are used and the pool records the nullifiers of its bundle as
    /// spent. The second does not tell this call's shield from another that
    /// leaves the same nullifiers.
    public func shieldedShieldWithP2pqkhWithWaitResult(
        walletId: Data,
        shieldedAccount: UInt32 = 0,
        paymentAccount: UInt32 = 0,
        amount: UInt64,
        maxFeeCredits: UInt64? = nil,
        addressSigner: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await shieldedShieldWithP2pqkh(
            walletId: walletId, shieldedAccount: shieldedAccount, paymentAccount: paymentAccount,
            amount: amount, maxFeeCredits: maxFeeCredits, addressSigner: addressSigner,
            storage: storage, waitEvidence: .keepWalletWrite)
    }

    private func shieldedShieldWithP2pqkh<Evidence>(
        walletId: Data,
        shieldedAccount: UInt32,
        paymentAccount: UInt32,
        amount: UInt64,
        maxFeeCredits: UInt64?,
        addressSigner: KeychainSigner,
        storage: WalletStorage,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        try checkShieldWithP2pqkhArguments(walletId: walletId)
        let resolver = MnemonicResolver(storage: storage)
        let calls = nativeShieldedSpendCalls
        return try await withAdmittedNativeOperation("shieldedShieldWithP2pqkh") {
            handle -> Evidence in
            // Rust calls back into both, which their handles do not retain.
            // The handles are read in here because the raw pointers are not
            // `Sendable` (their owners are).
            try withExtendedLifetime((addressSigner, resolver)) { () -> Evidence in
                let signerHandle = addressSigner.handle
                let resolverHandle = try Self.handle(of: resolver)
                return try walletId.withUnsafeBytes { widRaw -> Evidence in
                    guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                    }
                    return try waitEvidence.walletCall({ waitResultOut in
                        if let maxFeeCredits {
                            return calls.shieldWithP2pqkhWithinFeeLimit(
                                handle, widPtr, shieldedAccount, paymentAccount, amount,
                                maxFeeCredits, signerHandle, resolverHandle, waitResultOut)
                        }
                        return calls.shieldWithP2pqkh(
                            handle, widPtr, shieldedAccount, paymentAccount, amount,
                            signerHandle, resolverHandle, waitResultOut)
                    }, value: {}).evidence
                }
            }
        }
    }

    /// Platform → EXTERNAL Shielded, spending from the P2PQKH addresses of
    /// `paymentAccount` as well as its P2PKH ones.
    ///
    /// [`shieldedShieldToRecipient`] with both kinds of input: the recipient
    /// and `memo` are as there, and the inputs, `addressSigner`, `storage`,
    /// what happens below protocol version 16, `maxFeeCredits`, the errors
    /// and the balances afterwards are as in [`shieldedShieldWithP2pqkh`].
    public func shieldedShieldToRecipientWithP2pqkh(
        walletId: Data,
        shieldedAccount: UInt32 = 0,
        paymentAccount: UInt32 = 0,
        recipientRaw43: Data,
        amount: UInt64,
        memo: String? = nil,
        maxFeeCredits: UInt64? = nil,
        addressSigner: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws {
        try await shieldedShieldToRecipientWithP2pqkh(
            walletId: walletId, shieldedAccount: shieldedAccount, paymentAccount: paymentAccount,
            recipientRaw43: recipientRaw43, amount: amount, memo: memo,
            maxFeeCredits: maxFeeCredits, addressSigner: addressSigner, storage: storage,
            waitEvidence: .discard)
    }

    /// ``shieldedShieldToRecipientWithP2pqkh(walletId:shieldedAccount:paymentAccount:recipientRaw43:amount:memo:maxFeeCredits:addressSigner:storage:)``
    /// with the evidence of its wait (``WalletWriteEvidence``), or why the
    /// call handed out none (``WalletWriteEvidenceError``): returning at all
    /// means the shield succeeded. Refuses, fails and succeeds exactly as
    /// the plain call does, `.shieldedSpendUnconfirmed` included, after
    /// which it must not be sent again.
    ///
    /// Its one step, ``WalletWriteStep/shield``, holds what the wait
    /// established. A shield from Platform addresses is a pending operation,
    /// and it succeeds once it is proved executed, by its wait or by proved
    /// reads. Where the wait returned no verified result and proved reads
    /// then showed the shield executed, the step carries no wait and one of
    /// two reasons, by what those reads showed:
    /// ``WalletWriteAbsentWait/provedByLaterRead`` where a proved block
    /// holds this call's own transition with result code 0, and
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead`` where the nonces it
    /// signed are used and the pool records the nullifiers of its bundle as
    /// spent. The second does not tell this call's shield from another that
    /// leaves the same nullifiers.
    public func shieldedShieldToRecipientWithP2pqkhWithWaitResult(
        walletId: Data,
        shieldedAccount: UInt32 = 0,
        paymentAccount: UInt32 = 0,
        recipientRaw43: Data,
        amount: UInt64,
        memo: String? = nil,
        maxFeeCredits: UInt64? = nil,
        addressSigner: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws -> Result<WalletWriteEvidence, WalletWriteEvidenceError> {
        try await shieldedShieldToRecipientWithP2pqkh(
            walletId: walletId, shieldedAccount: shieldedAccount, paymentAccount: paymentAccount,
            recipientRaw43: recipientRaw43, amount: amount, memo: memo,
            maxFeeCredits: maxFeeCredits, addressSigner: addressSigner, storage: storage,
            waitEvidence: .keepWalletWrite)
    }

    private func shieldedShieldToRecipientWithP2pqkh<Evidence>(
        walletId: Data,
        shieldedAccount: UInt32,
        paymentAccount: UInt32,
        recipientRaw43: Data,
        amount: UInt64,
        memo: String?,
        maxFeeCredits: UInt64?,
        addressSigner: KeychainSigner,
        storage: WalletStorage,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> Evidence {
        try checkShieldWithP2pqkhArguments(walletId: walletId)
        guard recipientRaw43.count == 43 else {
            throw PlatformWalletError.invalidParameter(
                "recipient must be exactly 43 raw Orchard bytes"
            )
        }
        // The memo crosses the FFI as a C string, which ends at the first
        // NUL: a memo holding one would be sent cut short.
        guard memo?.utf8.contains(0) != true else {
            throw PlatformWalletError.invalidParameter(
                "memo must not contain NUL characters"
            )
        }
        let resolver = MnemonicResolver(storage: storage)
        let calls = nativeShieldedSpendCalls
        return try await withAdmittedNativeOperation("shieldedShieldToRecipientWithP2pqkh") {
            handle -> Evidence in
            // Keepalive and handles as in `shieldedShieldWithP2pqkh`.
            try withExtendedLifetime((addressSigner, resolver)) { () -> Evidence in
                let signerHandle = addressSigner.handle
                let resolverHandle = try Self.handle(of: resolver)
                return try walletId.withUnsafeBytes { widRaw -> Evidence in
                    guard let widPtr = widRaw.baseAddress?.assumingMemoryBound(to: UInt8.self)
                    else {
                        throw PlatformWalletError.invalidParameter("walletId baseAddress is nil")
                    }
                    return try recipientRaw43.withUnsafeBytes { recipientRaw -> Evidence in
                        guard let recipientPtr = recipientRaw.baseAddress?
                            .assumingMemoryBound(to: UInt8.self)
                        else {
                            throw PlatformWalletError.invalidParameter(
                                "recipient baseAddress is nil"
                            )
                        }
                        // `nil` / empty → null pointer (no memo); otherwise the
                        // text as a C string. Rust checks the 32-byte limit.
                        let send: (UnsafePointer<CChar>?) throws -> Evidence = { memoCStr in
                            try waitEvidence.walletCall({ waitResultOut in
                                if let maxFeeCredits {
                                    return calls.shieldToRecipientWithP2pqkhWithinFeeLimit(
                                        handle, widPtr, shieldedAccount, paymentAccount,
                                        recipientPtr, amount, memoCStr, maxFeeCredits,
                                        signerHandle, resolverHandle, waitResultOut)
                                }
                                return calls.shieldToRecipientWithP2pqkh(
                                    handle, widPtr, shieldedAccount, paymentAccount,
                                    recipientPtr, amount, memoCStr, signerHandle, resolverHandle,
                                    waitResultOut)
                            }, value: {}).evidence
                        }
                        if let memo, !memo.isEmpty {
                            return try memo.withCString { try send($0) }
                        }
                        return try send(nil)
                    }
                }
            }
        }
    }

    private func checkShieldWithP2pqkhArguments(walletId: Data) throws {
        guard isConfigured, handle != NULL_HANDLE else {
            throw PlatformWalletError.invalidHandle(
                "PlatformWalletManager not configured"
            )
        }
        guard walletId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "walletId must be exactly 32 bytes"
            )
        }
    }

    private nonisolated static func handle(
        of resolver: MnemonicResolver
    ) throws -> UnsafeMutablePointer<MnemonicResolverHandle> {
        guard let handle = resolver.handle else {
            throw PlatformWalletError.invalidParameter("MnemonicResolver has no handle")
        }
        return handle
    }
}
