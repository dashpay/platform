import DashSDKFFI
import Foundation

/// Identity top-up from the Platform addresses of an account, with Rust
/// choosing the inputs among the wallet's post-quantum (P2PQKH, `dash1q…`)
/// addresses as well as its P2PKH ones.
extension ManagedPlatformWallet {

    /// Top up an identity's credit balance by exactly `amountCredits` from
    /// the Platform addresses of account `accountIndex`, whoever owns the
    /// identity.
    ///
    /// Bridges
    /// `platform_wallet_top_up_identity_from_account_addresses_with_mnemonic_resolver`.
    /// Rust chooses the inputs, among the account's P2PKH addresses and the
    /// P2PQKH addresses the wallet holds, and refuses a top-up the account
    /// cannot fund before anything is signed.
    ///
    /// The first input in canonical address order, where P2PKH addresses come
    /// before P2PQKH ones, pays the fee and keeps `feeReserveCredits` to pay
    /// it from (never less than the protocol's minimum, with the archive fee
    /// of the top-up's bytes on top). The caller names the reserve because
    /// Rust has no estimate of the fee Platform meters for a top-up; what is
    /// kept and not charged stays on the address.
    ///
    /// `signer` signs for the P2PKH addresses. The P2PQKH ones are signed for
    /// in Rust, with keys derived from the wallet's mnemonic, which Rust reads
    /// from `storage` for this call and wipes. It is read only when a P2PQKH
    /// address may be spent from, so call this while the Keychain can be read.
    ///
    /// P2PQKH addresses exist from protocol version 16. Below it Rust reads no
    /// mnemonic and chooses among the P2PKH addresses alone.
    ///
    /// A thrown error carries Rust's payment class: `.notSent` when nothing
    /// left the device, and a top-up that may have been sent must not be
    /// submitted again. Read `p2pqkhAddresses()` on the wallet's
    /// `ManagedPlatformAddressWallet` after the call for the new balances of
    /// the P2PQKH addresses.
    ///
    /// - Returns: the identity's new credit balance.
    public func topUpIdentityFromAccountAddresses(
        identityId: Data,
        accountIndex: UInt32,
        amountCredits: UInt64,
        feeReserveCredits: UInt64,
        signer: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws -> UInt64 {
        try await topUpFromAccountAddresses(
            identityId: identityId,
            accountIndex: accountIndex,
            amountCredits: amountCredits,
            feeReserveCredits: feeReserveCredits,
            signer: signer,
            storage: storage,
            waitEvidence: .discard,
            call: Self.accountAddressTopUpExport
        ).value
    }

    /// ``topUpIdentityFromAccountAddresses(identityId:accountIndex:amountCredits:feeReserveCredits:signer:storage:)``
    /// with the evidence of its waits (``WalletWriteEvidence``) beside the new
    /// balance. Refuses, fails and succeeds exactly as the plain call does.
    public func topUpIdentityFromAccountAddressesWithWaitResult(
        identityId: Data,
        accountIndex: UInt32,
        amountCredits: UInt64,
        feeReserveCredits: UInt64,
        signer: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws -> WalletWriteResult<UInt64> {
        let (value, evidence) = try await topUpFromAccountAddresses(
            identityId: identityId,
            accountIndex: accountIndex,
            amountCredits: amountCredits,
            feeReserveCredits: feeReserveCredits,
            signer: signer,
            storage: storage,
            waitEvidence: .keepWalletWrite,
            call: Self.accountAddressTopUpExport
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    /// Signature of the export `topUpIdentityFromAccountAddresses` bridges,
    /// the last argument being `wait_result_json_out`.
    typealias AccountAddressTopUpCall = @Sendable (
        Handle,
        UnsafePointer<IdentityIdBytes>?,
        UInt32,
        UInt64,
        UInt64,
        OpaquePointer?,
        UnsafeMutablePointer<MnemonicResolverHandle>?,
        UnsafeMutablePointer<UInt64>?,
        UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?
    ) -> PlatformWalletFFIResult

    /// The export both forms bridge: its `_with_wait_result` form, which a
    /// null `wait_result_json_out` turns into the plain form.
    static let accountAddressTopUpExport: AccountAddressTopUpCall =
        platform_wallet_top_up_identity_from_account_addresses_with_mnemonic_resolver_with_wait_result

    /// Marshalling of `topUpIdentityFromAccountAddresses` and its
    /// `...WithWaitResult` form; `call` is the export to hand the marshalled
    /// arguments to. `internal` so tests can observe the marshalling.
    func topUpFromAccountAddresses<Evidence>(
        identityId: Data,
        accountIndex: UInt32,
        amountCredits: UInt64,
        feeReserveCredits: UInt64,
        signer: KeychainSigner,
        storage: WalletStorage,
        waitEvidence: WaitEvidenceRequest<Evidence>,
        call: @escaping AccountAddressTopUpCall
    ) async throws -> (value: UInt64, evidence: Evidence) {
        guard identityId.count == 32 else {
            throw PlatformWalletError.invalidParameter(
                "identityId must be 32 bytes, got \(identityId.count)"
            )
        }
        let resolver = MnemonicResolver(storage: storage)
        let handle = self.handle

        return try await Task.detached(priority: .userInitiated) {
            () -> (value: UInt64, evidence: Evidence) in
            var idTuple: IdentityIdBytes = (
                0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0
            )
            withUnsafeMutableBytes(of: &idTuple) { raw in
                raw.copyBytes(from: identityId)
            }
            var newBalance: UInt64 = 0

            // Rust calls back into the signer and the resolver, which their
            // handles do not retain, and the wallet's `deinit` destroys
            // `handle`: all three are pinned across the synchronous call.
            return try waitEvidence.walletCall({ waitResultOut in
                withExtendedLifetime((self, signer, resolver)) {
                    withUnsafePointer(to: &idTuple) { idPtr in
                        call(
                            handle, idPtr, accountIndex, amountCredits, feeReserveCredits,
                            signer.handle, resolver.handle, &newBalance, waitResultOut
                        )
                    }
                }
            }, value: { newBalance })
        }.value
    }
}
