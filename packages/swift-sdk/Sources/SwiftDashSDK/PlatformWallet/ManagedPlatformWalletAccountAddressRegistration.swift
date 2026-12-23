import DashSDKFFI
import Foundation

/// Identity registration funded from the Platform addresses of an account,
/// with Rust choosing the inputs among the wallet's post-quantum (P2PQKH,
/// `dash1q…`) addresses as well as its P2PKH ones.
extension ManagedPlatformWallet {

    /// Register a new identity funded by Platform-address balances the
    /// wallet selects among the addresses of account `accountIndex`, so that
    /// the identity is created holding `amountCredits`.
    ///
    /// Bridges
    /// `platform_wallet_register_identity_from_account_addresses_with_mnemonic_resolver`.
    /// Rust chooses the inputs, among the account's P2PKH addresses and the
    /// P2PQKH addresses the wallet holds, reading their balances from
    /// Platform, and refuses a registration the account cannot fund before
    /// anything is signed. No change output.
    ///
    /// The first input in canonical address order, where P2PKH addresses come
    /// before P2PQKH ones, pays the fee on top of `amountCredits`: it keeps at
    /// least the fee Rust estimates for the identity's keys at the network's
    /// protocol version.
    ///
    /// Keys and `identitySigner` as for
    /// `registerIdentityFromAddresses(accountIndex:amountCredits:identityIndex:identityPubkeys:identitySigner:addressSigner:)`.
    /// `addressSigner` signs for the P2PKH addresses. The P2PQKH ones are
    /// signed for in Rust, with keys derived from the wallet's mnemonic, which
    /// Rust reads from `storage` for this call and wipes. It is read only
    /// when a P2PQKH address may be spent from, so call this while the
    /// Keychain can be read.
    ///
    /// P2PQKH addresses exist from protocol version 16. Below it Rust reads no
    /// mnemonic and chooses among the P2PKH addresses alone, as the overload
    /// named above does.
    ///
    /// A thrown error carries Rust's payment class: `.notSent` when nothing
    /// left the device, and a registration that may have been sent must not
    /// be submitted again before its outcome is known. Read
    /// `p2pqkhAddresses()` on the wallet's `ManagedPlatformAddressWallet`
    /// after the call for the new balances of the P2PQKH addresses.
    public func registerIdentityFromAccountAddresses(
        accountIndex: UInt32,
        amountCredits: UInt64,
        identityIndex: UInt32,
        identityPubkeys: [IdentityPubkey],
        identitySigner: KeychainSigner,
        addressSigner: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws -> CreatedIdentity {
        try await registerFromAccountAddresses(
            accountIndex: accountIndex,
            amountCredits: amountCredits,
            identityIndex: identityIndex,
            identityPubkeys: identityPubkeys,
            identitySigner: identitySigner,
            addressSigner: addressSigner,
            storage: storage,
            call: platform_wallet_register_identity_from_account_addresses_with_mnemonic_resolver
        )
    }

    /// Convenience overload: one `KeychainSigner` for both signing roles, as
    /// the other registration convenience overloads do.
    public func registerIdentityFromAccountAddresses(
        accountIndex: UInt32,
        amountCredits: UInt64,
        identityIndex: UInt32,
        identityPubkeys: [IdentityPubkey],
        signer: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws -> CreatedIdentity {
        try await registerIdentityFromAccountAddresses(
            accountIndex: accountIndex,
            amountCredits: amountCredits,
            identityIndex: identityIndex,
            identityPubkeys: identityPubkeys,
            identitySigner: signer,
            addressSigner: signer,
            storage: storage
        )
    }

    /// Signature of the export `registerIdentityFromAccountAddresses`
    /// bridges.
    typealias AccountAddressRegistrationCall = @Sendable (
        Handle,
        UInt32,
        UnsafePointer<IdentityPubkeyFFI>?,
        UInt,
        OpaquePointer?,
        OpaquePointer?,
        UnsafeMutablePointer<MnemonicResolverHandle>?,
        UInt32,
        UInt64,
        UnsafeMutablePointer<IdentityIdBytes>?,
        UnsafeMutablePointer<Handle>?
    ) -> PlatformWalletFFIResult

    /// Marshalling of `registerIdentityFromAccountAddresses`; `call` is the
    /// export to hand the marshalled arguments to. `internal` so tests can
    /// observe the marshalling.
    func registerFromAccountAddresses(
        accountIndex: UInt32,
        amountCredits: UInt64,
        identityIndex: UInt32,
        identityPubkeys: [IdentityPubkey],
        identitySigner: KeychainSigner,
        addressSigner: KeychainSigner,
        storage: WalletStorage,
        call: @escaping AccountAddressRegistrationCall
    ) async throws -> CreatedIdentity {
        guard !identityPubkeys.isEmpty else {
            throw PlatformWalletError.invalidParameter("identityPubkeys is empty")
        }
        let resolver = MnemonicResolver(storage: storage)
        let handle = self.handle

        let (idData, identityHandle): (Data, Handle) = try await Task.detached(
            priority: .userInitiated
        ) { () -> (Data, Handle) in
            var outIdentityId: IdentityIdBytes = (
                0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0
            )
            var outIdentityHandle: Handle = NULL_HANDLE
            let pubkeyBuffers: [Data] = identityPubkeys.map { $0.pubkeyBytes }

            // Rust calls back into the signers and the resolver, which their
            // handles do not retain, and the wallet's `deinit` destroys
            // `handle`: all four are pinned across the synchronous call.
            let result = try withExtendedLifetime(
                (self, identitySigner, addressSigner, resolver)
            ) {
                try Self.withPubkeyFFIArray(
                    identityPubkeys,
                    buffers: pubkeyBuffers
                ) { rowsPtr, rowsCount in
                    call(
                        handle, identityIndex, rowsPtr, UInt(rowsCount),
                        identitySigner.handle, addressSigner.handle, resolver.handle,
                        accountIndex, amountCredits,
                        &outIdentityId, &outIdentityHandle
                    )
                }
            }

            try result.check()
            guard outIdentityHandle != NULL_HANDLE else {
                throw PlatformWalletError.walletOperation(
                    "identity handle not returned", payment: .handbackFailure)
            }
            return (withUnsafeBytes(of: outIdentityId) { Data($0) }, outIdentityHandle)
        }.value

        return CreatedIdentity(
            identityId: idData,
            identity: ManagedIdentity(handle: identityHandle)
        )
    }
}
