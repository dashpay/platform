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
        _ body: (Wallet, _ mnemonic: String) async throws -> Void
    ) async throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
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

            let receive = try await wallet.p2pqkhReceiveAddress(accountIndex: 0)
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
}
