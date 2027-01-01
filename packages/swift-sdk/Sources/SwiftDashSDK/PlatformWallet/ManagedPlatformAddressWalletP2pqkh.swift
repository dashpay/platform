import DashSDKFFI
import Foundation

/// The wallet's own post-quantum (P2PQKH, `dash1q…`) Platform addresses.
///
/// They stand beside the P2PKH ones: `addressesWithBalances()` leaves them
/// out, `totalCredits()` counts them. A wallet holds such addresses only on a
/// manager configured to store them
/// (`PlatformWalletManager.configure(sdk:modelContainer:storesP2pqkhAddresses:)`).
/// On any other the list is empty, the balance is zero, and the calls that
/// count or derive addresses throw
/// `PlatformWalletError.p2pqkhAddressStorageUnsupported`.
///
/// Every level of their derivation path is hardened, so the wallet cannot
/// extend them without its mnemonic, and a balance sync alone does not find
/// the credits of an address the wallet has not derived. A host therefore
/// makes one call when a wallet is restored and each time it is unlocked,
/// while the Keychain can be read:
///
/// ```swift
/// let found = try await manager.discoverP2pqkhAddresses(walletId: walletId)
/// // Unless found.showsEveryCredit, credits may be missing: say so, and call again later.
/// ```
///
/// It derives what is missing and syncs until nothing is, so do not loop over
/// `deriveP2pqkhAddresses(keyType:storage:)` and a sync for that. Deriving
/// alone is for a wallet that needs an address now, such as one to receive at.
///
/// Their credits are spent by the calls named `…WithP2pqkh`; every other spend
/// of this class draws from P2PKH addresses alone.
///
/// How many addresses, which keys and which address comes next are all
/// `platform-wallet`'s to decide; this file copies values.
extension ManagedPlatformAddressWallet {
    /// One P2PQKH address in each form it is used in. Only Rust makes one, so
    /// the forms always name the same address.
    public struct P2pqkhAddress: Sendable, Hashable {
        /// The 32-byte hash, as `PersistentPlatformP2pqkhAddress.addressHash`
        /// holds it.
        public let hash: Data
        /// The address as the calls that pay to a Platform address take it.
        public let destination: PlatformAddressDestination
        /// The text to show or share: bech32m on the wallet's network
        /// (`dash1q…`, `tdash1q…`), written by Rust.
        public let bech32m: String
    }

    /// One of the wallet's P2PQKH addresses: where its key is derived and
    /// what Platform is proven to hold for it.
    public struct P2pqkhAddressRecord: Sendable, Equatable {
        /// What the last proof the wallet has for an address showed.
        public struct Funds: Sendable, Equatable {
            public let balance: UInt64
            /// `asOfHeight` speaks for the balance, not for this nonce.
            public let nonce: UInt32
            /// Platform block height the balance is current as of.
            public let asOfHeight: UInt64
        }

        public let address: P2pqkhAddress
        /// Platform payment account, the `account'` level of the path.
        public let accountIndex: UInt32
        /// The `key_class'` level of the path.
        public let keyClass: UInt32
        /// The key type of the address (`KeyType` raw value), the
        /// `key_type'` level of the path.
        public let keyType: UInt8
        /// The `index'` level of the path.
        public let addressIndex: UInt32
        /// `nil` until a proof has spoken for the address: not known, which
        /// is not zero.
        public let funds: Funds?
        /// Whether the address is known to have held credits at some time.
        public let isUsed: Bool
    }

    /// The credits of the wallet's P2PQKH addresses as far as proofs have
    /// spoken for them: what the wallet last saw, not a current total.
    public struct P2pqkhBalance: Sendable, Equatable {
        /// The sum of the balances last proven.
        public let proven: UInt64
        /// How many addresses no proof has spoken for yet. They may hold
        /// credits `proven` leaves out.
        public let unprovenAddresses: UInt64
    }

    /// The key type Rust derives P2PQKH addresses with unless asked for
    /// another (`KeyType` raw value).
    public static let defaultP2pqkhKeyType = UInt8(PLATFORM_WALLET_DEFAULT_P2PQKH_KEY_TYPE)

    /// The Platform payment account Rust receives in unless asked for another.
    public static let defaultP2pqkhAccountIndex = UInt32(PLATFORM_WALLET_DEFAULT_P2PQKH_ACCOUNT)

    /// Runs the calls that wait (on the network, the Keychain or the store)
    /// off Swift's cooperative pool: each parks a GCD thread instead.
    private static let p2pqkhQueue = DispatchQueue(
        label: "org.dash.swift-dash-sdk.platform-address-p2pqkh",
        qos: .userInitiated,
        attributes: .concurrent)

    /// Run `call` on `p2pqkhQueue`, holding the manager's native-operation
    /// admission under `name` for the whole call (see
    /// `ManagedPlatformAddressWallet`). Every async call of this extension
    /// goes through it.
    private func runP2pqkhCall<T: Sendable>(
        _ name: String,
        _ call: @escaping @Sendable (ManagedPlatformAddressWallet) throws -> T
    ) async throws -> T {
        try await withManagerAdmission(name) {
            try await withCheckedThrowingContinuation { continuation in
                Self.p2pqkhQueue.async { [self] in
                    // `deinit` destroys the handle, so the wallet must outlive
                    // the call.
                    continuation.resume(with: Result { try withExtendedLifetime(self) { try call(self) } })
                }
            }
        }
    }

    // MARK: - Reading the wallet's memory

    /// Every P2PQKH address the wallet holds, with what Platform is proven to
    /// hold for each. No network call and no mnemonic.
    public func p2pqkhAddresses() throws -> [P2pqkhAddressRecord] {
        try p2pqkhRecords { platform_address_wallet_p2pqkh_addresses(handle, $0, $1) }
    }

    /// The addresses with these 32-byte hashes, in that order, written out by
    /// Rust on the wallet's network: for the rows of
    /// `PersistentPlatformP2pqkhAddress`, which hold the hash alone. They
    /// include the addresses the wallet stores only to notice when they are
    /// paid, which `p2pqkhAddresses()` leaves out until then. So use them to
    /// watch for payments, and offer the address of
    /// `p2pqkhReceiveAddress(accountIndex:keyType:)` to be paid at. Does not
    /// say whether the wallet holds an address. No network call and no
    /// mnemonic.
    public func p2pqkhAddressForms(hashes: [Data]) throws -> [P2pqkhAddress] {
        try hashes.map { hash in
            // Rust reads 32 bytes whatever the length is.
            guard hash.count == 32 else {
                throw PlatformWalletError.invalidParameter(
                    "A P2PQKH address hash is 32 bytes, got \(hash.count)")
            }
            return try p2pqkhAddress(hash: hash)
        }
    }

    /// The credits of the wallet's P2PQKH addresses as far as proofs have
    /// spoken for them. No network call and no mnemonic.
    public func p2pqkhBalance() throws -> P2pqkhBalance {
        var balance = P2pqkhBalanceFFI()
        try platform_address_wallet_p2pqkh_balance(handle, &balance).check()
        return P2pqkhBalance(
            proven: balance.proven, unprovenAddresses: balance.unproven_addresses)
    }

    /// The addresses whose proven state or used marker the wallet holds and
    /// the store does not, because a write of it failed.
    /// `refreshP2pqkhAddresses(_:)` writes their rows again. Empty after a
    /// restart. No network call and no mnemonic.
    public func p2pqkhAddressesAwaitingStorage() throws -> [P2pqkhAddress] {
        var hashes: UnsafeMutablePointer<FFIByteTuple32>?
        var count: UInt = 0
        try platform_address_wallet_p2pqkh_addresses_awaiting_storage(handle, &hashes, &count).check()
        defer { platform_address_wallet_free_p2pqkh_hashes(hashes, count) }
        return try UnsafeBufferPointer(start: hashes, count: Int(count)).map {
            try p2pqkhAddress(hash: hashData($0))
        }
    }

    // MARK: - Receiving

    /// The address to receive at next in Platform payment account
    /// `accountIndex`: the lowest derived one not known to have held credits.
    /// Show its `bech32m`, or fund its `destination`.
    ///
    /// Nothing is derived, so no mnemonic is read. Throws when the wallet
    /// holds no unused address of the key type in the account
    /// (`deriveP2pqkhAddresses(keyType:storage:)`, then ask again), and when
    /// the wallet was removed from its manager.
    ///
    /// P2PQKH addresses exist from protocol version 16. On a network shown to
    /// run an earlier one no address is offered, as credits could not arrive
    /// at it: Rust refuses and says so in the error's message. Deriving more
    /// does not lift that. Rust may have to ask the network for its version,
    /// so this can also throw a network error.
    public func p2pqkhReceiveAddress(
        accountIndex: UInt32 = ManagedPlatformAddressWallet.defaultP2pqkhAccountIndex,
        keyType: UInt8 = ManagedPlatformAddressWallet.defaultP2pqkhKeyType
    ) async throws -> P2pqkhAddress {
        try await runP2pqkhCall("p2pqkhReceiveAddress") { wallet in
            var hash = [UInt8](repeating: 0, count: 32)
            try platform_address_wallet_p2pqkh_receive_address(
                wallet.handle, accountIndex, keyType, &hash
            ).check()
            return try wallet.p2pqkhAddress(hash: Data(hash))
        }
    }

    // MARK: - Deriving

    /// How many P2PQKH addresses the wallet should hold and does not: those of
    /// `keyType`, and those missing from its addresses of other key types.
    /// Zero does not say that every used address was found: only
    /// `PlatformWalletManager.discoverP2pqkhAddresses(walletId:keyType:storage:stop:)`
    /// can. Above zero, `deriveP2pqkhAddresses(keyType:storage:)` adds them.
    ///
    /// No mnemonic is read and no network call is made, so a locked device
    /// can answer it. Throws `.p2pqkhAddressStorageUnsupported` on a manager
    /// that does not store these addresses.
    public func p2pqkhAddressesToDerive(
        keyType: UInt8 = ManagedPlatformAddressWallet.defaultP2pqkhKeyType
    ) async throws -> UInt64 {
        try await runP2pqkhCall("p2pqkhAddressesToDerive") { wallet in
            var count: UInt64 = 0
            try platform_address_wallet_p2pqkh_addresses_to_derive(
                wallet.handle, keyType, &count
            ).check()
            return count
        }
    }

    /// Derive the P2PQKH addresses the wallet should hold and does not, store
    /// them, and return the new ones: those of `keyType`, and those missing
    /// from its addresses of other key types. Each record names its `keyType`.
    ///
    /// For a wallet that needs an address now. To find what a restored or
    /// unlocked wallet holds, use
    /// `PlatformWalletManager.discoverP2pqkhAddresses(walletId:keyType:storage:stop:)`.
    ///
    /// Needs the mnemonic: Rust reads it from `storage` for this call through
    /// a `MnemonicResolver` and wipes it, so call it while the Keychain can
    /// be read. When nothing is missing, or the manager does not store these
    /// addresses, the mnemonic is not read; the first returns an empty list
    /// and the second throws `.p2pqkhAddressStorageUnsupported`.
    ///
    /// A failure to store the addresses fails the call, and the same call
    /// derives them again. The next Platform address sync looks for what the
    /// new addresses hold.
    @discardableResult
    public func deriveP2pqkhAddresses(
        keyType: UInt8 = ManagedPlatformAddressWallet.defaultP2pqkhKeyType,
        storage: WalletStorage = WalletStorage()
    ) async throws -> [P2pqkhAddressRecord] {
        let resolver = MnemonicResolver(storage: storage)
        return try await runP2pqkhCall("deriveP2pqkhAddresses") { wallet in
            // Rust calls back into `resolver`, which its handle does not
            // retain.
            try withExtendedLifetime(resolver) {
                try wallet.p2pqkhRecords {
                    platform_address_wallet_derive_p2pqkh_addresses(
                        wallet.handle, keyType, resolver.handle, $0, $1)
                }
            }
        }
    }

    // MARK: - Asking Platform

    /// Ask Platform, with a proof, what `addresses` hold now, store the
    /// answer, and return the rows that were recorded.
    ///
    /// For a host that does not want to wait for the next Platform address
    /// sync, which covers these addresses too. The node asked learns that the
    /// named addresses belong together.
    ///
    /// The rows are in no given order and need not be one per address: find
    /// one by its `address`. After an error the wallet may still hold what an
    /// earlier lookup of the call recorded, so read `p2pqkhAddresses()` and
    /// `p2pqkhAddressesAwaitingStorage()` again.
    ///
    /// Throws, naming no address to the network, when the wallet does not
    /// hold one of `addresses`, and on a network shown to run a protocol
    /// version before 16, which has no such addresses.
    @discardableResult
    public func refreshP2pqkhAddresses(
        _ addresses: [P2pqkhAddress]
    ) async throws -> [P2pqkhAddressRecord] {
        try await runP2pqkhCall("refreshP2pqkhAddresses") { wallet in
            try Self.withP2pqkhHashes(addresses) { hashes in
                try wallet.p2pqkhRecords {
                    platform_address_wallet_refresh_p2pqkh_addresses(
                        wallet.handle, hashes.baseAddress, UInt(hashes.count), $0, $1)
                }
            }
        }
    }

    // MARK: - Spending

    /// Transfer credits to `destinations`, spending from the wallet's P2PQKH
    /// addresses as well as its P2PKH ones.
    ///
    /// `inputs` nil lets Rust choose among the addresses of both kinds in
    /// Platform payment account `accountIndex`. Otherwise the credits of each
    /// row are taken from the address it names, and must add up to the credits
    /// of `destinations`; the first input in canonical address order, where
    /// P2PKH addresses come before P2PQKH ones, must hold the fee on top.
    ///
    /// `signer` signs for the P2PKH addresses. The P2PQKH ones are signed for
    /// in Rust, with keys derived from the wallet's mnemonic, which Rust reads
    /// from `storage` for this call and wipes. It is read only when a P2PQKH
    /// address may be spent from, so call this while the Keychain can be read.
    ///
    /// P2PQKH addresses exist from protocol version 16. Below it Rust chooses
    /// among the P2PKH addresses alone, and an input naming a P2PQKH address
    /// throws `.protocolVersionNotActive` or `.sdkPinnedBelowProtocolVersion`.
    ///
    /// Returns the P2PKH addresses that changed, and never a P2PQKH one, as
    /// `UpdatedBalance` cannot hold it. Read `p2pqkhAddresses()` after the
    /// call for the new balances of those. While the pending operation of a
    /// transfer that succeeded is still open, they are not stored yet.
    ///
    /// The transfer is one of the wallet's pending operations, as
    /// `transfer(accountIndex:outputs:signer:)` is: while an earlier transfer
    /// from the account, or an earlier spend from an address it would take
    /// from, has no known outcome, it throws
    /// `PlatformWalletError.pendingOperationInProgress`. With `inputs` nil an
    /// earlier spend from any address of the account counts.
    @discardableResult
    public func transferWithP2pqkh(
        accountIndex: UInt32,
        inputs: [PlatformAddressDestinationCredit]? = nil,
        destinations: [PlatformAddressDestinationCredit],
        signer: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws -> [UpdatedBalance] {
        try await transferWithP2pqkh(
            accountIndex: accountIndex, inputs: inputs, destinations: destinations, signer: signer,
            storage: storage, waitEvidence: .discard
        ).value
    }

    /// ``transferWithP2pqkh(accountIndex:inputs:destinations:signer:storage:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// updated balances. Refuses, fails and succeeds exactly as the plain
    /// call does.
    ///
    /// Its one step, ``WalletWriteStep/addressFundsTransfer``, holds what
    /// the wait established, or ``WalletWriteAbsentWait/provedByLaterRead``
    /// when the wait returned no verified result (it failed, or the node
    /// refused the transition on arrival) and a proved block then held this
    /// call's own transition with result code 0. Only that block shows that
    /// the transfer executed, so the step never carries
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead``.
    public func transferWithP2pqkhWithWaitResult(
        accountIndex: UInt32,
        inputs: [PlatformAddressDestinationCredit]? = nil,
        destinations: [PlatformAddressDestinationCredit],
        signer: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await transferWithP2pqkh(
            accountIndex: accountIndex, inputs: inputs, destinations: destinations, signer: signer,
            storage: storage, waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func transferWithP2pqkh<Evidence>(
        accountIndex: UInt32,
        inputs: [PlatformAddressDestinationCredit]?,
        destinations: [PlatformAddressDestinationCredit],
        signer: KeychainSigner,
        storage: WalletStorage,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        try await spendWithP2pqkh(
            "transferWithP2pqkh", signer: signer, storage: storage, waitEvidence: waitEvidence
        ) {
            wallet, signer, resolver, changeset, waitResultOut in
            Self.withInputRows(inputs) { inputType, inputRows in
                PlatformAddressDestinationMarshalling.withCreditRows(destinations) { outputRows in
                    platform_address_wallet_transfer_typed_with_mnemonic_resolver_with_wait_result(
                        wallet.handle, accountIndex, inputType,
                        inputRows.baseAddress, UInt(inputRows.count),
                        outputRows.baseAddress, UInt(outputRows.count),
                        // No fee strategy: Rust's default.
                        nil, 0,
                        signer.handle, resolver.handle, changeset, waitResultOut)
                }
            }
        }
    }

    /// `transferWithP2pqkh(accountIndex:inputs:destinations:signer:storage:)`,
    /// refused when it would keep more for its fee than `maxFeeCredits`: the
    /// `feeReserve` that
    /// `preflightTransferWithP2pqkh(accountIndex:destinations:feeFromDestination:signer:)`
    /// showed and the user approved.
    ///
    /// Rust chooses the inputs when the transfer runs, so they can differ
    /// from the ones the fee was shown for: credits arrived on a P2PQKH
    /// address, or the network began charging the archive fee. Such a
    /// transfer throws `.addressFeeAboveLimit(feeCredits:maxFeeCredits:payment:)`
    /// before anything is signed, and nothing is sent. Show `feeCredits` and,
    /// once the user accepts it, call again with it as the limit.
    ///
    /// `feeFromDestination` false, the default, takes the fee from the first
    /// input on top of what is sent; true takes it out of what the first
    /// destination in address order receives. It must be the value the
    /// preflight was given.
    @discardableResult
    public func transferWithP2pqkh(
        accountIndex: UInt32,
        inputs: [PlatformAddressDestinationCredit]? = nil,
        destinations: [PlatformAddressDestinationCredit],
        feeFromDestination: Bool = false,
        maxFeeCredits: UInt64,
        signer: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws -> [UpdatedBalance] {
        try await transferWithP2pqkh(
            accountIndex: accountIndex, inputs: inputs, destinations: destinations,
            feeFromDestination: feeFromDestination, maxFeeCredits: maxFeeCredits, signer: signer,
            storage: storage, waitEvidence: .discard
        ).value
    }

    /// ``transferWithP2pqkh(accountIndex:inputs:destinations:feeFromDestination:maxFeeCredits:signer:storage:)``
    /// with the evidence of its wait (``WalletWriteEvidence``) beside the
    /// updated balances. Refuses, fails and succeeds exactly as the plain
    /// call does.
    ///
    /// Its one step, ``WalletWriteStep/addressFundsTransfer``, holds what
    /// the wait established, or ``WalletWriteAbsentWait/provedByLaterRead``
    /// when the wait returned no verified result (it failed, or the node
    /// refused the transition on arrival) and a proved block then held this
    /// call's own transition with result code 0. Only that block shows that
    /// the transfer executed, so the step never carries
    /// ``WalletWriteAbsentWait/effectProvedByLaterRead``.
    public func transferWithP2pqkhWithWaitResult(
        accountIndex: UInt32,
        inputs: [PlatformAddressDestinationCredit]? = nil,
        destinations: [PlatformAddressDestinationCredit],
        feeFromDestination: Bool = false,
        maxFeeCredits: UInt64,
        signer: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await transferWithP2pqkh(
            accountIndex: accountIndex, inputs: inputs, destinations: destinations,
            feeFromDestination: feeFromDestination, maxFeeCredits: maxFeeCredits, signer: signer,
            storage: storage, waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func transferWithP2pqkh<Evidence>(
        accountIndex: UInt32,
        inputs: [PlatformAddressDestinationCredit]?,
        destinations: [PlatformAddressDestinationCredit],
        feeFromDestination: Bool,
        maxFeeCredits: UInt64,
        signer: KeychainSigner,
        storage: WalletStorage,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        try await spendWithP2pqkh(
            "transferWithP2pqkh", signer: signer, storage: storage, waitEvidence: waitEvidence
        ) {
            wallet, signer, resolver, changeset, waitResultOut in
            Self.withInputRows(inputs) { inputType, inputRows in
                PlatformAddressDestinationMarshalling.withCreditRows(destinations) { outputRows in
                    Self.withFeeStrategy(fromDestination: feeFromDestination) { steps in
                        platform_address_wallet_transfer_typed_within_fee_limit_with_mnemonic_resolver_with_wait_result(
                            wallet.handle, accountIndex, inputType,
                            inputRows.baseAddress, UInt(inputRows.count),
                            outputRows.baseAddress, UInt(outputRows.count),
                            steps.baseAddress, UInt(steps.count),
                            maxFeeCredits,
                            signer.handle, resolver.handle, changeset, waitResultOut)
                    }
                }
            }
        }
    }

    /// Preflight a transfer to `destinations` whose inputs Rust chooses: the
    /// fee it would keep, how many addresses it would draw from, and the most
    /// it could send, with the addresses of both kinds counted.
    ///
    /// No mnemonic is read and nothing is signed. `signer` is the one the
    /// transfer will be given: Rust asks it which P2PKH addresses it can sign
    /// for. This makes one proof query. An account that cannot fund the
    /// destinations, or a balance that could not be read now, comes back as
    /// `canTransfer == false` with the `reason`; `maxSendable` is still
    /// reported where Rust could work it out.
    ///
    /// `feeFromDestination` is as in
    /// `transferWithP2pqkh(accountIndex:inputs:destinations:feeFromDestination:maxFeeCredits:signer:storage:)`.
    /// For "Max" with one destination, send `maxSendable` with the same
    /// `feeFromDestination`.
    public func preflightTransferWithP2pqkh(
        accountIndex: UInt32,
        destinations: [PlatformAddressDestinationCredit],
        feeFromDestination: Bool = false,
        signer: KeychainSigner
    ) async throws -> TransferPreflight {
        try await runP2pqkhCall("preflightTransferWithP2pqkh") { wallet in
            var row = TransferPreflightFFI()
            let result = withExtendedLifetime(signer) {
                PlatformAddressDestinationMarshalling.withCreditRows(destinations) { outputRows in
                    Self.withFeeStrategy(fromDestination: feeFromDestination) { steps in
                        PlatformWalletResult(
                            platform_address_wallet_preflight_transfer_with_p2pqkh(
                                wallet.handle, accountIndex,
                                outputRows.baseAddress, UInt(outputRows.count),
                                steps.baseAddress, UInt(steps.count),
                                signer.handle, &row))
                    }
                }
            }
            try result.throwIfError()
            return TransferPreflight(row, message: result.message)
        }
    }

    /// Withdraw everything Platform payment account `accountIndex` can
    /// withdraw, from its P2PQKH addresses as well as its P2PKH ones, to a
    /// Core address.
    ///
    /// Preflight with
    /// `preflightWithdrawalWithP2pqkh(accountIndex:coreFeePerByte:signer:)`,
    /// using the same `coreFeePerByte` and `signer`.
    ///
    /// `coreAddress` and `coreFeePerByte` are as in
    /// `withdraw(accountIndex:coreAddress:coreFeePerByte:signer:)`. `signer`,
    /// `storage`, what happens below protocol version 16 and the returned
    /// balances are as in
    /// `transferWithP2pqkh(accountIndex:inputs:destinations:signer:storage:)`.
    ///
    /// The withdrawal is one of the wallet's pending operations, as
    /// `withdraw(accountIndex:coreAddress:coreFeePerByte:signer:)` is: while
    /// an earlier withdrawal from the account, or an earlier spend from any
    /// address of it, has no known outcome, it throws
    /// `PlatformWalletError.pendingOperationInProgress`. With named inputs an
    /// earlier spend from one of those counts.
    @discardableResult
    public func withdrawWithP2pqkh(
        accountIndex: UInt32,
        coreAddress: String,
        coreFeePerByte: UInt32,
        signer: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws -> [UpdatedBalance] {
        try await withdrawWithP2pqkh(
            accountIndex: accountIndex, coreAddress: coreAddress, optionalInputs: nil,
            coreFeePerByte: coreFeePerByte, signer: signer, storage: storage,
            waitEvidence: .discard
        ).value
    }

    /// ``withdrawWithP2pqkh(accountIndex:coreAddress:coreFeePerByte:signer:storage:)``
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
    public func withdrawWithP2pqkhWithWaitResult(
        accountIndex: UInt32,
        coreAddress: String,
        coreFeePerByte: UInt32,
        signer: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await withdrawWithP2pqkh(
            accountIndex: accountIndex, coreAddress: coreAddress, optionalInputs: nil,
            coreFeePerByte: coreFeePerByte, signer: signer, storage: storage,
            waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    /// Withdraw the credits `inputs` name, each from the address its row
    /// names, P2PQKH or P2PKH, to a Core address.
    ///
    /// The first input in canonical address order, where P2PKH addresses come
    /// before P2PQKH ones, must hold the Platform fee on top of the credits
    /// taken from it. The rest is as in
    /// `withdrawWithP2pqkh(accountIndex:coreAddress:coreFeePerByte:signer:storage:)`.
    @discardableResult
    public func withdrawWithP2pqkh(
        accountIndex: UInt32,
        coreAddress: String,
        inputs: [PlatformAddressDestinationCredit],
        coreFeePerByte: UInt32,
        signer: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws -> [UpdatedBalance] {
        try await withdrawWithP2pqkh(
            accountIndex: accountIndex, coreAddress: coreAddress, optionalInputs: inputs,
            coreFeePerByte: coreFeePerByte, signer: signer, storage: storage,
            waitEvidence: .discard
        ).value
    }

    /// ``withdrawWithP2pqkh(accountIndex:coreAddress:inputs:coreFeePerByte:signer:storage:)``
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
    public func withdrawWithP2pqkhWithWaitResult(
        accountIndex: UInt32,
        coreAddress: String,
        inputs: [PlatformAddressDestinationCredit],
        coreFeePerByte: UInt32,
        signer: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await withdrawWithP2pqkh(
            accountIndex: accountIndex, coreAddress: coreAddress, optionalInputs: inputs,
            coreFeePerByte: coreFeePerByte, signer: signer, storage: storage,
            waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func withdrawWithP2pqkh<Evidence>(
        accountIndex: UInt32,
        coreAddress: String,
        optionalInputs: [PlatformAddressDestinationCredit]?,
        coreFeePerByte: UInt32,
        signer: KeychainSigner,
        storage: WalletStorage,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        let coreAddress = try Self.coreAddressArgument(coreAddress)
        return try await spendWithP2pqkh(
            "withdrawWithP2pqkh", signer: signer, storage: storage, waitEvidence: waitEvidence
        ) {
            wallet, signer, resolver, changeset, waitResultOut in
            Self.withInputRows(optionalInputs) { inputType, inputRows in
                coreAddress.withCString { coreAddress in
                    platform_address_wallet_withdraw_to_address_with_mnemonic_resolver_with_wait_result(
                        wallet.handle, accountIndex, inputType,
                        inputRows.baseAddress, UInt(inputRows.count),
                        coreAddress, coreFeePerByte,
                        // No fee strategy: Rust's default.
                        nil, 0,
                        signer.handle, resolver.handle, changeset, waitResultOut)
                }
            }
        }
    }

    /// Withdraw exactly `amountCredits` to a Core address, with Rust choosing
    /// among the account's P2PQKH addresses as well as its P2PKH ones.
    ///
    /// An amount the account cannot meet throws `.withdrawalAmountOutOfRange`
    /// before anything is signed. Preflight with
    /// `preflightWithdrawalWithP2pqkh(accountIndex:amountCredits:coreFeePerByte:signer:)`
    /// for the fee and the range. The rest is as in
    /// `withdrawWithP2pqkh(accountIndex:coreAddress:coreFeePerByte:signer:storage:)`.
    @discardableResult
    public func withdrawWithP2pqkh(
        accountIndex: UInt32,
        coreAddress: String,
        amountCredits: UInt64,
        coreFeePerByte: UInt32,
        signer: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws -> [UpdatedBalance] {
        try await withdrawWithP2pqkh(
            accountIndex: accountIndex, coreAddress: coreAddress, amountCredits: amountCredits,
            coreFeePerByte: coreFeePerByte, signer: signer, storage: storage, waitEvidence: .discard
        ).value
    }

    /// ``withdrawWithP2pqkh(accountIndex:coreAddress:amountCredits:coreFeePerByte:signer:storage:)``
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
    public func withdrawWithP2pqkhWithWaitResult(
        accountIndex: UInt32,
        coreAddress: String,
        amountCredits: UInt64,
        coreFeePerByte: UInt32,
        signer: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await withdrawWithP2pqkh(
            accountIndex: accountIndex, coreAddress: coreAddress, amountCredits: amountCredits,
            coreFeePerByte: coreFeePerByte, signer: signer, storage: storage,
            waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func withdrawWithP2pqkh<Evidence>(
        accountIndex: UInt32,
        coreAddress: String,
        amountCredits: UInt64,
        coreFeePerByte: UInt32,
        signer: KeychainSigner,
        storage: WalletStorage,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        let coreAddress = try Self.coreAddressArgument(coreAddress)
        return try await spendWithP2pqkh(
            "withdrawWithP2pqkh", signer: signer, storage: storage, waitEvidence: waitEvidence
        ) {
            wallet, signer, resolver, changeset, waitResultOut in
            coreAddress.withCString { coreAddress in
                platform_address_wallet_withdraw_amount_to_address_with_mnemonic_resolver_with_wait_result(
                    wallet.handle, accountIndex, amountCredits, coreAddress, coreFeePerByte,
                    signer.handle, resolver.handle, changeset, waitResultOut)
            }
        }
    }

    /// `withdrawWithP2pqkh(accountIndex:coreAddress:coreFeePerByte:signer:storage:)`,
    /// refused when its plan would keep more for the Platform fee than
    /// `maxFeeCredits`: the `estimatedFee` that
    /// `preflightWithdrawalWithP2pqkh(accountIndex:coreFeePerByte:signer:)`
    /// showed and the user approved.
    ///
    /// Rust plans the withdrawal again from the balances Platform holds when
    /// it runs. A plan that changed since the fee was shown throws
    /// `.addressFeeAboveLimit(feeCredits:maxFeeCredits:payment:)` before
    /// anything is signed, and nothing is sent.
    @discardableResult
    public func withdrawWithP2pqkh(
        accountIndex: UInt32,
        coreAddress: String,
        coreFeePerByte: UInt32,
        maxFeeCredits: UInt64,
        signer: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws -> [UpdatedBalance] {
        try await withdrawWithP2pqkh(
            accountIndex: accountIndex, coreAddress: coreAddress, coreFeePerByte: coreFeePerByte,
            maxFeeCredits: maxFeeCredits, signer: signer, storage: storage, waitEvidence: .discard
        ).value
    }

    /// ``withdrawWithP2pqkh(accountIndex:coreAddress:coreFeePerByte:maxFeeCredits:signer:storage:)``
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
    public func withdrawWithP2pqkhWithWaitResult(
        accountIndex: UInt32,
        coreAddress: String,
        coreFeePerByte: UInt32,
        maxFeeCredits: UInt64,
        signer: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await withdrawWithP2pqkh(
            accountIndex: accountIndex, coreAddress: coreAddress, coreFeePerByte: coreFeePerByte,
            maxFeeCredits: maxFeeCredits, signer: signer, storage: storage,
            waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func withdrawWithP2pqkh<Evidence>(
        accountIndex: UInt32,
        coreAddress: String,
        coreFeePerByte: UInt32,
        maxFeeCredits: UInt64,
        signer: KeychainSigner,
        storage: WalletStorage,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        let coreAddress = try Self.coreAddressArgument(coreAddress)
        return try await spendWithP2pqkh(
            "withdrawWithP2pqkh", signer: signer, storage: storage, waitEvidence: waitEvidence
        ) {
            wallet, signer, resolver, changeset, waitResultOut in
            coreAddress.withCString { coreAddress in
                platform_address_wallet_withdraw_to_address_within_fee_limit_with_mnemonic_resolver_with_wait_result(
                    wallet.handle, accountIndex, coreAddress, coreFeePerByte, maxFeeCredits,
                    signer.handle, resolver.handle, changeset, waitResultOut)
            }
        }
    }

    /// `withdrawWithP2pqkh(accountIndex:coreAddress:amountCredits:coreFeePerByte:signer:storage:)`,
    /// refused when its plan would keep more for the Platform fee than
    /// `maxFeeCredits`: the `estimatedFee` that
    /// `preflightWithdrawalWithP2pqkh(accountIndex:amountCredits:coreFeePerByte:signer:)`
    /// showed and the user approved. Refused as in
    /// `withdrawWithP2pqkh(accountIndex:coreAddress:coreFeePerByte:maxFeeCredits:signer:storage:)`.
    @discardableResult
    public func withdrawWithP2pqkh(
        accountIndex: UInt32,
        coreAddress: String,
        amountCredits: UInt64,
        coreFeePerByte: UInt32,
        maxFeeCredits: UInt64,
        signer: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws -> [UpdatedBalance] {
        try await withdrawWithP2pqkh(
            accountIndex: accountIndex, coreAddress: coreAddress, amountCredits: amountCredits,
            coreFeePerByte: coreFeePerByte, maxFeeCredits: maxFeeCredits, signer: signer, storage:
            storage, waitEvidence: .discard
        ).value
    }

    /// ``withdrawWithP2pqkh(accountIndex:coreAddress:amountCredits:coreFeePerByte:maxFeeCredits:signer:storage:)``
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
    public func withdrawWithP2pqkhWithWaitResult(
        accountIndex: UInt32,
        coreAddress: String,
        amountCredits: UInt64,
        coreFeePerByte: UInt32,
        maxFeeCredits: UInt64,
        signer: KeychainSigner,
        storage: WalletStorage = WalletStorage()
    ) async throws -> WalletWriteResult<[UpdatedBalance]> {
        let (value, evidence) = try await withdrawWithP2pqkh(
            accountIndex: accountIndex, coreAddress: coreAddress, amountCredits: amountCredits,
            coreFeePerByte: coreFeePerByte, maxFeeCredits: maxFeeCredits, signer: signer, storage:
            storage, waitEvidence: .keepWalletWrite
        )
        return WalletWriteResult(value: value, evidence: evidence)
    }

    private func withdrawWithP2pqkh<Evidence>(
        accountIndex: UInt32,
        coreAddress: String,
        amountCredits: UInt64,
        coreFeePerByte: UInt32,
        maxFeeCredits: UInt64,
        signer: KeychainSigner,
        storage: WalletStorage,
        waitEvidence: WaitEvidenceRequest<Evidence>
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        let coreAddress = try Self.coreAddressArgument(coreAddress)
        return try await spendWithP2pqkh(
            "withdrawWithP2pqkh", signer: signer, storage: storage, waitEvidence: waitEvidence
        ) {
            wallet, signer, resolver, changeset, waitResultOut in
            coreAddress.withCString { coreAddress in
                platform_address_wallet_withdraw_amount_to_address_within_fee_limit_with_mnemonic_resolver_with_wait_result(
                    wallet.handle, accountIndex, amountCredits, coreAddress, coreFeePerByte,
                    maxFeeCredits, signer.handle, resolver.handle, changeset, waitResultOut)
            }
        }
    }

    /// Preflight
    /// `withdrawWithP2pqkh(accountIndex:coreAddress:coreFeePerByte:signer:storage:)`:
    /// what it would withdraw and the fee, with the addresses of both kinds
    /// counted.
    ///
    /// No mnemonic is read and nothing is signed. `signer` is the one the
    /// withdrawal will be given: Rust asks it which P2PKH addresses it can
    /// sign for. Like
    /// `preflightWithdrawal(accountIndex:coreFeePerByte:)`, this makes one
    /// proof query, and reports an account that cannot fund the withdrawal,
    /// or a balance that could not be read now, as `canWithdraw == false`
    /// with the `reason`. That includes more P2PQKH inputs than one
    /// withdrawal has room for; withdraw an amount then.
    public func preflightWithdrawalWithP2pqkh(
        accountIndex: UInt32,
        coreFeePerByte: UInt32,
        signer: KeychainSigner
    ) async throws -> WithdrawalPreflight {
        try await runP2pqkhCall("preflightWithdrawalWithP2pqkh") { wallet in
            var row = WithdrawalPreflightFFI()
            let result = withExtendedLifetime(signer) {
                PlatformWalletResult(
                    platform_address_wallet_preflight_withdrawal_with_p2pqkh(
                        wallet.handle, accountIndex, coreFeePerByte, signer.handle, &row))
            }
            try result.throwIfError()
            return WithdrawalPreflight(row, message: result.message)
        }
    }

    /// Preflight
    /// `withdrawWithP2pqkh(accountIndex:coreAddress:amountCredits:coreFeePerByte:signer:storage:)`.
    ///
    /// As `preflightWithdrawalWithP2pqkh(accountIndex:coreFeePerByte:signer:)`,
    /// with `inputCount` and the range of amounts that would work, as
    /// `preflightWithdrawal(accountIndex:amountCredits:coreFeePerByte:)`
    /// reports them.
    public func preflightWithdrawalWithP2pqkh(
        accountIndex: UInt32,
        amountCredits: UInt64,
        coreFeePerByte: UInt32,
        signer: KeychainSigner
    ) async throws -> WithdrawalPreflight {
        try await runP2pqkhCall("preflightWithdrawalWithP2pqkh") { wallet in
            var row = WithdrawalAmountPreflightFFI()
            let result = withExtendedLifetime(signer) {
                PlatformWalletResult(
                    platform_address_wallet_preflight_withdrawal_amount_with_p2pqkh(
                        wallet.handle, accountIndex, amountCredits, coreFeePerByte, signer.handle,
                        &row))
            }
            try result.throwIfError()
            return WithdrawalPreflight(row, message: result.message)
        }
    }

    /// Run an export that spends with both signers and hands out a changeset,
    /// copy its rows, and free it, admitted under `name`. The export gets the
    /// `wait_result_json_out` `waitEvidence` passes: null for a plain spend.
    private func spendWithP2pqkh<Evidence>(
        _ name: String,
        signer: KeychainSigner,
        storage: WalletStorage,
        waitEvidence: WaitEvidenceRequest<Evidence>,
        _ call: @escaping @Sendable (
            ManagedPlatformAddressWallet, KeychainSigner, MnemonicResolver,
            UnsafeMutablePointer<PlatformAddressChangeSetFFI>,
            UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?
        ) -> PlatformWalletFFIResult
    ) async throws -> (value: [UpdatedBalance], evidence: Evidence) {
        let resolver = MnemonicResolver(storage: storage)
        // `runP2pqkhCall` holds the wallet for the call.
        return try await runP2pqkhCall(name) { wallet in
            var changeset = PlatformAddressChangeSetFFI(updated: nil, updated_count: 0)
            return try waitEvidence.walletCall({ waitResultOut in
                // Rust calls back into both, which their handles do not retain.
                withExtendedLifetime((signer, resolver)) {
                    call(wallet, signer, resolver, &changeset, waitResultOut)
                }
            }, value: {
                defer { platform_address_wallet_free_changeset(&changeset) }
                return Self.decodeChangeset(&changeset)
            })
        }
    }

    // MARK: - Marshalling

    /// Run `body` with the one fee step a transfer takes, valid for the
    /// duration of `body` only: the fee from the first input, or out of the
    /// first destination.
    static func withFeeStrategy<R>(
        fromDestination: Bool,
        _ body: (UnsafeBufferPointer<FeeStrategyStepFFI>) throws -> R
    ) rethrows -> R {
        // 0 = DeductFromInput, 1 = ReduceOutput, as `FeeStrategyStepFFI` says.
        let steps = [FeeStrategyStepFFI(step_type: fromDestination ? 1 : 0, index: 0)]
        return try steps.withUnsafeBufferPointer(body)
    }

    /// Run `body` with how Rust is to choose the inputs, and `inputs` as FFI
    /// rows valid for the duration of `body` only. `nil` leaves the choice to
    /// Rust; an empty list does not, and Rust refuses it.
    static func withInputRows<R>(
        _ inputs: [PlatformAddressDestinationCredit]?,
        _ body: (
            InputSelectionType, UnsafeBufferPointer<PlatformAddressDestinationCreditFFI>
        ) throws -> R
    ) rethrows -> R {
        guard let inputs else {
            return try body(INPUT_SELECTION_TYPE_AUTO, UnsafeBufferPointer(start: nil, count: 0))
        }
        return try PlatformAddressDestinationMarshalling.withCreditRows(inputs) {
            try body(INPUT_SELECTION_TYPE_EXPLICIT, $0)
        }
    }

    /// Run an export that hands out an address array, copy the rows, and free
    /// the array on every path.
    private func p2pqkhRecords(
        _ call: (
            UnsafeMutablePointer<UnsafeMutablePointer<P2pqkhAddressEntryFFI>?>,
            UnsafeMutablePointer<UInt>
        ) -> PlatformWalletFFIResult
    ) throws -> [P2pqkhAddressRecord] {
        var entries: UnsafeMutablePointer<P2pqkhAddressEntryFFI>?
        var count: UInt = 0
        try call(&entries, &count).check()
        defer { platform_address_wallet_free_p2pqkh_addresses(entries, count) }
        return try UnsafeBufferPointer(start: entries, count: Int(count)).map { entry in
            Self.p2pqkhRecord(entry, address: try p2pqkhAddress(hash: hashData(entry.hash)))
        }
    }

    static func p2pqkhRecord(
        _ entry: P2pqkhAddressEntryFFI, address: P2pqkhAddress
    ) -> P2pqkhAddressRecord {
        P2pqkhAddressRecord(
            address: address,
            accountIndex: entry.account_index,
            keyClass: entry.key_class,
            keyType: entry.key_type,
            addressIndex: entry.address_index,
            funds: entry.has_funds
                ? .init(balance: entry.balance, nonce: entry.nonce, asOfHeight: entry.as_of_height)
                : nil,
            isUsed: entry.used)
    }

    /// The address with this 32-byte hash, written out by Rust.
    private func p2pqkhAddress(hash: Data) throws -> P2pqkhAddress {
        var storageBytes = [UInt8](
            repeating: 0, count: Int(PLATFORM_WALLET_P2PQKH_STORAGE_BYTES_LEN))
        var text: UnsafeMutablePointer<CChar>?
        try [UInt8](hash).withUnsafeBufferPointer {
            platform_address_wallet_p2pqkh_address_forms(
                handle, $0.baseAddress, &storageBytes, &text)
        }.check()
        defer { platform_wallet_string_free(text) }
        guard let text else {
            throw PlatformWalletError.deserialization("A P2PQKH address without its text form")
        }
        return P2pqkhAddress(
            hash: hash,
            destination: PlatformAddressDestination(storageBytes: Data(storageBytes)),
            bech32m: String(cString: text))
    }

    /// Run `body` with the hashes of `addresses` end to end, valid for the
    /// duration of `body` only.
    static func withP2pqkhHashes<R>(
        _ addresses: [P2pqkhAddress],
        _ body: (UnsafeBufferPointer<FFIByteTuple32>) throws -> R
    ) rethrows -> R {
        try addresses.flatMap { [UInt8]($0.hash) }.withUnsafeBytes {
            try body($0.bindMemory(to: FFIByteTuple32.self))
        }
    }
}
