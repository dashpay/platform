import DashSDKFFI
import SwiftData
import XCTest
@testable import SwiftDashSDK

/// The `ManagedPlatformAddressWallet` wrappers over the wallet's own
/// post-quantum (P2PQKH) addresses, on native wallets with a mock SDK: no
/// network. Which addresses exist and which one is offered is tested in Rust
/// (`platform_addresses/p2pqkh.rs`); here it is that Swift hands the values
/// and the errors over as they are.
@MainActor
final class P2pqkhAddressWalletTests: XCTestCase {
    private typealias Wallet = ManagedPlatformAddressWallet

    /// A key type P2PQKH addresses may use that a new wallet derives none of.
    private let otherKeyType = KeyType.mlDsa65EcdsaP384.rawValue

    /// Answers with one mnemonic, or none, and counts how often it is asked.
    private final class CountingWalletStorage: WalletStorage, @unchecked Sendable {
        private let mnemonic: String?
        private let lock = NSLock()
        private var count = 0

        var requests: Int { lock.withLock { count } }

        init(mnemonic: String?) {
            self.mnemonic = mnemonic
            super.init()
        }

        override func retrieveMnemonicUTF8Bytes(for walletId: Data) throws -> Data {
            lock.withLock { count += 1 }
            guard let mnemonic else { throw WalletStorageError.mnemonicNotFound }
            return Data(mnemonic.utf8)
        }

        // The base read would go to the Keychain.
        override func retrievePassphraseUTF8Bytes(for walletId: Data) throws -> Data? { nil }
    }

    /// Run `body` with the address wallet of a new native wallet on a manager
    /// that stores P2PQKH addresses or does not.
    private func withWallet(
        stores: Bool = true,
        verifyLatestVersion: Bool = false,
        _ body: (Wallet, _ mnemonic: String) async throws -> Void
    ) async throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        if verifyLatestVersion {
            XCTAssertTrue(dash_sdk_mock_verify_latest_protocol_version(sdk.handle))
        }
        let mnemonic = try Mnemonic.generate(wordCount: 12)
        let manager = PlatformWalletManager()
        try manager.configure(
            sdk: sdk, modelContainer: try DashModelContainer.createInMemory(),
            storesP2pqkhAddresses: stores)
        let wallet = try await manager.createWallet(mnemonic: mnemonic, network: sdk.network)
        do {
            try await body(try wallet.platformAddressWallet(), mnemonic)
        } catch {
            _ = await manager.shutdown()
            throw error
        }
        _ = await manager.shutdown()
    }

    private func assertThrows<T: Sendable>(
        _ call: () async throws -> T,
        _ expected: (PlatformWalletError) -> Bool,
        line: UInt = #line
    ) async {
        do {
            _ = try await call()
            XCTFail("expected an error", line: line)
        } catch let error as PlatformWalletError {
            XCTAssertTrue(expected(error), "\(error)", line: line)
        } catch {
            XCTFail("expected a PlatformWalletError, got \(error)", line: line)
        }
    }

    private func address(_ byte: UInt8) -> Wallet.P2pqkhAddress {
        Wallet.P2pqkhAddress(
            hash: Data(repeating: byte, count: 32),
            destination: PlatformAddressDestination(storageBytes: Data()), bech32m: "")
    }

    func testShouldListTheAddressesInTheFormsAPayerAndTheTypedCallsTake() async throws {
        try await withWallet { wallet, _ in
            let records = try wallet.p2pqkhAddresses()
            XCTAssertFalse(records.isEmpty)
            for (index, record) in records.enumerated() {
                XCTAssertEqual(record.accountIndex, 0)
                XCTAssertEqual(record.keyType, Wallet.defaultP2pqkhKeyType)
                XCTAssertEqual(record.addressIndex, UInt32(index))
                XCTAssertNil(record.funds)
                XCTAssertFalse(record.isUsed)

                let address = record.address
                XCTAssertEqual(address.hash.count, 32)
                XCTAssertEqual(address.destination.storageBytes.count, 33)
                XCTAssertEqual(Data(address.destination.storageBytes.dropFirst()), address.hash)
                XCTAssertTrue(
                    address.bech32m.hasPrefix("dash1q") || address.bech32m.hasPrefix("tdash1q"),
                    address.bech32m)
                // Both forms name one address, as Rust reads them.
                XCTAssertEqual(
                    try PlatformAddressText.storageBytes(fromBech32m: address.bech32m),
                    address.destination.storageBytes)
            }
            XCTAssertEqual(
                try wallet.p2pqkhBalance(),
                .init(proven: 0, unprovenAddresses: UInt64(records.count)))
            XCTAssertTrue(try wallet.p2pqkhAddressesAwaitingStorage().isEmpty)

            // A stored hash alone gives the same address, in the order asked.
            let addresses = records.map(\.address)
            XCTAssertEqual(
                try wallet.p2pqkhAddressForms(hashes: addresses.reversed().map(\.hash)),
                addresses.reversed())
            await self.assertThrows({ try wallet.p2pqkhAddressForms(hashes: [Data(count: 31)]) }) {
                if case .invalidParameter = $0 { return true }
                return false
            }

            let receive = try await wallet.p2pqkhReceiveAddress()
            XCTAssertEqual(receive, records.first?.address)
            // The P2PKH list stays what it was.
            XCTAssertTrue(try wallet.addressesWithBalances().allSatisfy { $0.hash.count == 20 })
        }
    }

    func testShouldDeriveTheMissingAddressesFromTheMnemonicAndReadItOnlyThen() async throws {
        try await withWallet { wallet, mnemonic in
            let storage = CountingWalletStorage(mnemonic: mnemonic)
            let held = try wallet.p2pqkhAddresses()

            // None of the default key type is missing: the mnemonic is left alone.
            let missing = try await wallet.p2pqkhAddressesToDerive()
            XCTAssertEqual(missing, 0)
            let none = try await wallet.deriveP2pqkhAddresses(storage: storage)
            XCTAssertTrue(none.isEmpty)
            XCTAssertEqual(storage.requests, 0)

            let keyType = self.otherKeyType
            let otherMissing = try await wallet.p2pqkhAddressesToDerive(keyType: keyType)
            XCTAssertGreaterThan(otherMissing, 0)
            let derived = try await wallet.deriveP2pqkhAddresses(keyType: keyType, storage: storage)
            XCTAssertEqual(UInt64(derived.count), otherMissing)
            XCTAssertTrue(derived.allSatisfy { $0.keyType == keyType })
            XCTAssertEqual(storage.requests, 1)

            let left = try await wallet.p2pqkhAddressesToDerive(keyType: keyType)
            XCTAssertEqual(left, 0)
            XCTAssertEqual(try wallet.p2pqkhAddresses().count, held.count + derived.count)
            let receive = try await wallet.p2pqkhReceiveAddress(accountIndex: 0, keyType: keyType)
            XCTAssertEqual(receive, derived.first?.address)
        }
    }

    func testShouldDeriveNothingWithoutTheWalletsOwnMnemonic() async throws {
        try await withWallet { wallet, _ in
            let keyType = self.otherKeyType
            let held = try wallet.p2pqkhAddresses()
            let another = try Mnemonic.generate(wordCount: 12)
            for mnemonic in [nil, another] {
                let storage = CountingWalletStorage(mnemonic: mnemonic)
                await self.assertThrows(
                    { try await wallet.deriveP2pqkhAddresses(keyType: keyType, storage: storage) },
                    { _ in true })
                XCTAssertEqual(storage.requests, 1)
            }
            XCTAssertEqual(try wallet.p2pqkhAddresses(), held)
        }
    }

    func testShouldHoldNoneAndSaySoOnAManagerThatDoesNotStoreThem() async throws {
        try await withWallet(stores: false) { wallet, mnemonic in
            XCTAssertTrue(try wallet.p2pqkhAddresses().isEmpty)
            XCTAssertEqual(try wallet.p2pqkhBalance(), .init(proven: 0, unprovenAddresses: 0))
            XCTAssertTrue(try wallet.p2pqkhAddressesAwaitingStorage().isEmpty)

            let unsupported: (PlatformWalletError) -> Bool = {
                if case .p2pqkhAddressStorageUnsupported = $0 { return true }
                return false
            }
            let storage = CountingWalletStorage(mnemonic: mnemonic)
            await self.assertThrows({ try await wallet.p2pqkhAddressesToDerive() }, unsupported)
            await self.assertThrows(
                { try await wallet.deriveP2pqkhAddresses(storage: storage) }, unsupported)
            XCTAssertEqual(storage.requests, 0)
        }
    }

    /// The refusals with no code of their own reach the caller with Rust's
    /// reason, which is what tells one from another.
    func testShouldHandOverRustsReasonForARefusal() async throws {
        try await withWallet { wallet, _ in
            let keyType = self.otherKeyType
            await self.assertThrows(
                { try await wallet.p2pqkhReceiveAddress(accountIndex: 0, keyType: keyType) },
                { $0.errorDescription?.contains("no unused") == true })
            await self.assertThrows(
                { try await wallet.refreshP2pqkhAddresses([self.address(7)]) },
                { $0.errorDescription?.contains("no address was looked up") == true })
            let nothingNamed = try await wallet.refreshP2pqkhAddresses([])
            XCTAssertTrue(nothingNamed.isEmpty)

            let noKeyType = UInt8.max
            let invalid: (PlatformWalletError) -> Bool = {
                if case .invalidParameter = $0 { return true }
                return false
            }
            await self.assertThrows(
                { try await wallet.p2pqkhReceiveAddress(accountIndex: 0, keyType: noKeyType) }, invalid)
            await self.assertThrows(
                { try await wallet.p2pqkhAddressesToDerive(keyType: noKeyType) }, invalid)
        }
    }

    func testShouldFailEveryCallOnAHandleRustDoesNotKnow() async {
        let wallet = Wallet(handle: NULL_HANDLE)
        let storage = CountingWalletStorage(mnemonic: nil)
        let notFound: (PlatformWalletError) -> Bool = {
            if case .notFound = $0 { return true }
            return false
        }
        await assertThrows({ try wallet.p2pqkhAddresses() }, notFound)
        await assertThrows({ try wallet.p2pqkhAddressForms(hashes: [Data(count: 32)]) }, notFound)
        await assertThrows({ try wallet.p2pqkhBalance() }, notFound)
        await assertThrows({ try wallet.p2pqkhAddressesAwaitingStorage() }, notFound)
        await assertThrows({ try await wallet.p2pqkhReceiveAddress(accountIndex: 0) }, notFound)
        await assertThrows({ try await wallet.p2pqkhAddressesToDerive() }, notFound)
        await assertThrows({ try await wallet.deriveP2pqkhAddresses(storage: storage) }, notFound)
        await assertThrows({ try await wallet.refreshP2pqkhAddresses([self.address(7)]) }, notFound)
        XCTAssertEqual(storage.requests, 0)
    }

    func testShouldKeepAnAddressNoProofHasSpokenForApartFromAnEmptyOne() {
        var entry = P2pqkhAddressEntryFFI()
        entry.account_index = 1
        entry.key_class = 2
        entry.address_index = 3
        entry.key_type = 5
        let address = address(0x11)

        let unproven = Wallet.p2pqkhRecord(entry, address: address)
        XCTAssertNil(unproven.funds)
        XCTAssertFalse(unproven.isUsed)

        entry.has_funds = true
        XCTAssertEqual(
            Wallet.p2pqkhRecord(entry, address: address).funds,
            .init(balance: 0, nonce: 0, asOfHeight: 0))

        entry.used = true
        entry.balance = 700
        entry.nonce = 4
        entry.as_of_height = 10
        let funded = Wallet.p2pqkhRecord(entry, address: address)
        XCTAssertEqual(funded.funds, .init(balance: 700, nonce: 4, asOfHeight: 10))
        XCTAssertTrue(funded.isUsed)
        XCTAssertEqual(funded.address, address)
        XCTAssertEqual(
            [funded.accountIndex, funded.keyClass, funded.addressIndex, UInt32(funded.keyType)],
            [1, 2, 3, 5])
    }

    func testShouldHandTheHashesOverEndToEndInCallerOrder() {
        Wallet.withP2pqkhHashes([address(0x11), address(0x22)]) { hashes in
            XCTAssertEqual(
                hashes.map { hashData($0) },
                [Data(repeating: 0x11, count: 32), Data(repeating: 0x22, count: 32)])
        }
        Wallet.withP2pqkhHashes([]) { XCTAssertEqual($0.count, 0) }
    }

    // MARK: - Spending

    private typealias Credit = PlatformAddressDestinationCredit

    /// A Core address of the mock SDK's network, mainnet.
    private let coreAddress = "XoJA8qE3N2Y3jMLEtZ3vcN42qseZ8LvFf5"

    private let p2pkh = PlatformAddressDestination(
        storageBytes: Data([0x00] + [UInt8](repeating: 0x11, count: 20)))
    private let p2pqkh = PlatformAddressDestination(
        storageBytes: Data([0x02] + [UInt8](repeating: 0x22, count: 32)))

    private func signer() throws -> KeychainSigner {
        KeychainSigner(modelContainer: try DashModelContainer.createInMemory(), network: .mainnet)
    }

    /// Every call that spends. The first two name `input`; in the others Rust
    /// chooses.
    private func spends(
        _ wallet: Wallet, from input: PlatformAddressDestination, signer: KeychainSigner,
        storage: CountingWalletStorage
    ) -> [() async throws -> [Wallet.UpdatedBalance]] {
        let inputs = [Credit(destination: input, credits: 600_000)]
        let outputs = [Credit(destination: p2pqkh, credits: 600_000)]
        let core = coreAddress
        return [
            {
                try await wallet.transferWithP2pqkh(
                    accountIndex: 0, inputs: inputs, destinations: outputs, signer: signer,
                    storage: storage)
            },
            {
                try await wallet.withdrawWithP2pqkh(
                    accountIndex: 0, coreAddress: core, inputs: inputs, coreFeePerByte: 1,
                    signer: signer, storage: storage)
            },
            {
                try await wallet.transferWithP2pqkh(
                    accountIndex: 0, destinations: outputs, signer: signer, storage: storage)
            },
            {
                try await wallet.withdrawWithP2pqkh(
                    accountIndex: 0, coreAddress: core, coreFeePerByte: 1, signer: signer,
                    storage: storage)
            },
            {
                try await wallet.withdrawWithP2pqkh(
                    accountIndex: 0, coreAddress: core, amountCredits: 600_000, coreFeePerByte: 1,
                    signer: signer, storage: storage)
            },
        ]
    }

    /// The bytes of an address as the mock network's refusal prints the
    /// request naming it.
    private func printed(_ address: PlatformAddressDestination) -> String {
        "\([UInt8](address.storageBytes))"
    }

    /// The mock answers only the version preflight. The first unanswered
    /// request names the addresses Rust was handed or chose, and by then
    /// the mnemonic was read or left alone.
    func testShouldReadTheMnemonicOnlyToSpendFromAnAddressTheWalletHolds() async throws {
        try await withWallet(verifyLatestVersion: true) { wallet, mnemonic in
            let signer = try self.signer()
            let held = try XCTUnwrap(wallet.p2pqkhAddresses().last).address.destination
            let asksFor: (PlatformAddressDestination) -> (PlatformWalletError) -> Bool = { address in
                { $0.errorDescription?.contains(self.printed(address)) == true }
            }

            // Named by the caller, or among those Rust chooses from.
            for source in [held, self.p2pkh] {
                let storage = CountingWalletStorage(mnemonic: mnemonic)
                let calls = self.spends(wallet, from: source, signer: signer, storage: storage)
                for (index, spend) in calls.enumerated() {
                    let before = storage.requests
                    let named = index < 2
                    await self.assertThrows(spend, asksFor(named ? source : held))
                    XCTAssertEqual(
                        storage.requests - before, named && source == self.p2pkh ? 0 : 1, "\(index)")
                }
            }

            // An address of another wallet: refused, and nothing is read.
            let storage = CountingWalletStorage(mnemonic: mnemonic)
            for spend in self.spends(wallet, from: self.p2pqkh, signer: signer, storage: storage).prefix(2) {
                await self.assertThrows(spend, { !asksFor(self.p2pqkh)($0) })
            }
            XCTAssertEqual(storage.requests, 0)

            // The preflights count the held addresses, and have no mnemonic to read.
            await self.assertThrows(
                {
                    try await wallet.preflightWithdrawalWithP2pqkh(
                        accountIndex: 0, coreFeePerByte: 1, signer: signer)
                }, asksFor(held))
            await self.assertThrows(
                {
                    try await wallet.preflightWithdrawalWithP2pqkh(
                        accountIndex: 0, amountCredits: 600_000, coreFeePerByte: 1, signer: signer)
                }, asksFor(held))
        }
    }

    func testShouldSpendNothingWithoutTheWalletsOwnMnemonic() async throws {
        try await withWallet { wallet, _ in
            let signer = try self.signer()
            let held = try XCTUnwrap(wallet.p2pqkhAddresses().first).address.destination
            let another = try Mnemonic.generate(wordCount: 12)
            for mnemonic in [nil, another] {
                let storage = CountingWalletStorage(mnemonic: mnemonic)
                for spend in self.spends(wallet, from: held, signer: signer, storage: storage) {
                    await self.assertThrows(
                        spend, { $0.errorDescription?.contains("GetAddressesInfosRequest") == false })
                }
                XCTAssertEqual(storage.requests, 5)
            }
        }
    }

    func testShouldRefuseACoreAddressBeforeReadingTheMnemonic() async throws {
        try await withWallet { wallet, mnemonic in
            let signer = try self.signer()
            let storage = CountingWalletStorage(mnemonic: mnemonic)
            let held = try XCTUnwrap(wallet.p2pqkhAddresses().first).address.destination
            let invalid: (PlatformWalletError) -> Bool = {
                if case .invalidParameter = $0 { return true }
                return false
            }
            let wrongNetwork: (PlatformWalletError) -> Bool = {
                if case .invalidNetwork = $0 { return true }
                return false
            }
            for (core, expected) in [
                (" ", invalid), (self.coreAddress + "\0x", invalid),
                ("yRd4FhXfVGHXpsuZXPNkMrfD9GVj46pnjt", wrongNetwork),
            ] {
                await self.assertThrows(
                    {
                        try await wallet.withdrawWithP2pqkh(
                            accountIndex: 0, coreAddress: core, coreFeePerByte: 1, signer: signer,
                            storage: storage)
                    }, expected)
                await self.assertThrows(
                    {
                        try await wallet.withdrawWithP2pqkh(
                            accountIndex: 0, coreAddress: core,
                            inputs: [Credit(destination: held, credits: 600_000)], coreFeePerByte: 1,
                            signer: signer, storage: storage)
                    }, expected)
                await self.assertThrows(
                    {
                        try await wallet.withdrawWithP2pqkh(
                            accountIndex: 0, coreAddress: core, amountCredits: 600_000,
                            coreFeePerByte: 1, signer: signer, storage: storage)
                    }, expected)
            }
            XCTAssertEqual(storage.requests, 0)
        }
    }

    func testShouldFailEverySpendingCallOnAHandleRustDoesNotKnow() async throws {
        let wallet = Wallet(handle: NULL_HANDLE)
        let storage = CountingWalletStorage(mnemonic: nil)
        let signer = try signer()
        let notFound: (PlatformWalletError) -> Bool = {
            if case .notFound = $0 { return true }
            return false
        }
        for spend in spends(wallet, from: p2pqkh, signer: signer, storage: storage) {
            await assertThrows(spend, notFound)
        }
        await assertThrows(
            {
                try await wallet.preflightWithdrawalWithP2pqkh(
                    accountIndex: 0, coreFeePerByte: 1, signer: signer)
            }, notFound)
        await assertThrows(
            {
                try await wallet.preflightWithdrawalWithP2pqkh(
                    accountIndex: 0, amountCredits: 1, coreFeePerByte: 1, signer: signer)
            }, notFound)
        let destinations = [Credit(destination: p2pqkh, credits: 600_000)]
        await assertThrows(
            {
                try await wallet.preflightTransferWithP2pqkh(
                    accountIndex: 0, destinations: destinations, signer: signer)
            }, notFound)
        await assertThrows(
            {
                try await wallet.transferWithP2pqkh(
                    accountIndex: 0, destinations: destinations, maxFeeCredits: 1,
                    signer: signer, storage: storage)
            }, notFound)
        let core = "yMqShkrgjTRuReBGFpQr7FozEF1QcNBBYA"
        await assertThrows(
            {
                try await wallet.withdrawWithP2pqkh(
                    accountIndex: 0, coreAddress: core, coreFeePerByte: 1, maxFeeCredits: 1,
                    signer: signer, storage: storage)
            }, notFound)
        await assertThrows(
            {
                try await wallet.withdrawWithP2pqkh(
                    accountIndex: 0, coreAddress: core, amountCredits: 600_000,
                    coreFeePerByte: 1, maxFeeCredits: 1, signer: signer, storage: storage)
            }, notFound)
        XCTAssertEqual(storage.requests, 0)
    }

    /// The fee comes from the first input unless it is asked out of the first
    /// destination.
    func testShouldNameTheOneFeeStepATransferTakes() {
        Wallet.withFeeStrategy(fromDestination: false) { steps in
            XCTAssertEqual(steps.map(\.step_type), [0])
            XCTAssertEqual(steps.map(\.index), [0])
        }
        Wallet.withFeeStrategy(fromDestination: true) { steps in
            XCTAssertEqual(steps.map(\.step_type), [1])
            XCTAssertEqual(steps.map(\.index), [0])
        }
    }

    func testShouldCopyATransferPreflightAndKeepAnUnknownMaximumApartFromZero() {
        var row = TransferPreflightFFI(
            can_transfer: true, fee_reserve: 7, input_count: 2, p2pqkh_input_count: 1,
            max_sendable: 9)
        let funded = Wallet.TransferPreflight(row, message: "not a reason")
        XCTAssertTrue(funded.canTransfer)
        XCTAssertEqual(funded.feeReserve, 7)
        XCTAssertEqual([funded.inputCount, funded.p2pqkhInputCount], [2, 1])
        XCTAssertEqual(funded.maxSendable, 9)
        XCTAssertNil(funded.reason)

        row = TransferPreflightFFI(
            can_transfer: false, fee_reserve: 0, input_count: 0, p2pqkh_input_count: 0,
            max_sendable: 9)
        let tooMuch = Wallet.TransferPreflight(row, message: "too much")
        XCTAssertFalse(tooMuch.canTransfer)
        XCTAssertEqual(tooMuch.maxSendable, 9)
        XCTAssertEqual(tooMuch.reason, "too much")

        row.max_sendable = 0
        XCTAssertNil(Wallet.TransferPreflight(row, message: "unread").maxSendable)
    }

    /// An empty list must not become "take from any address".
    func testShouldLeaveTheInputsToRustOnlyWhenNoneAreGiven() {
        Wallet.withInputRows(nil) { type, rows in
            XCTAssertEqual(type, INPUT_SELECTION_TYPE_AUTO)
            XCTAssertEqual(rows.count, 0)
        }
        Wallet.withInputRows([]) { type, rows in
            XCTAssertEqual(type, INPUT_SELECTION_TYPE_EXPLICIT)
            XCTAssertEqual(rows.count, 0)
        }
        let inputs = [Credit(destination: p2pqkh, credits: 7), Credit(destination: p2pkh, credits: 8)]
        Wallet.withInputRows(inputs) { type, rows in
            XCTAssertEqual(type, INPUT_SELECTION_TYPE_EXPLICIT)
            XCTAssertEqual(
                rows.map { Data(bytes: $0.destination.bytes, count: Int($0.destination.len)) },
                inputs.map(\.destination.storageBytes))
            XCTAssertEqual(rows.map(\.credits), [7, 8])
        }
    }

    func testShouldCopyAPreflightAndKeepAnUnknownLimitApartFromZero() {
        let full = Wallet.WithdrawalPreflight(
            WithdrawalPreflightFFI(can_withdraw: true, net_withdrawable: 9, estimated_fee: 2),
            message: "not a reason")
        XCTAssertTrue(full.canWithdraw)
        XCTAssertEqual([full.netWithdrawable, full.estimatedFee], [9, 2])
        XCTAssertNil(full.reason)
        XCTAssertNil(full.inputCount)

        var row = WithdrawalAmountPreflightFFI(
            can_withdraw: true, amount: 5, estimated_fee: 2, input_count: 3, min_withdrawable: 4,
            max_withdrawable: 6)
        let amount = Wallet.WithdrawalPreflight(row, message: nil)
        XCTAssertEqual([amount.netWithdrawable, amount.estimatedFee], [5, 2])
        XCTAssertEqual(amount.inputCount, 3)
        XCTAssertEqual([amount.minWithdrawable, amount.maxWithdrawable], [4, 6])

        row.can_withdraw = false
        row.min_withdrawable = 0
        row.max_withdrawable = 0
        let refused = Wallet.WithdrawalPreflight(row, message: "too little")
        XCTAssertFalse(refused.canWithdraw)
        XCTAssertEqual(refused.reason, "too little")
        XCTAssertNil(refused.minWithdrawable)
        XCTAssertNil(refused.maxWithdrawable)
    }
}
