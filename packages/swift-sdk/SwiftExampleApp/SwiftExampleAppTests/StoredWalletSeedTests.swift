import SwiftData
import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// The phrase and passphrase the app creates a wallet from again.
final class StoredWalletSeedTests: XCTestCase {
    private let phrase =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about"
    private let storage = WalletStorage()
    private var walletId = Data()

    override func setUp() {
        super.setUp()
        walletId = Data((0..<32).map { _ in UInt8.random(in: 0...255) })
    }

    override func tearDown() {
        try? storage.deletePassphrase(for: walletId)
        try? storage.deleteMnemonic(for: walletId)
        super.tearDown()
    }

    func testShouldReadBackThePassphraseWithThePhrase() throws {
        let seed = StoredWalletSeed(mnemonic: phrase, passphrase: " Trezor ü ")
        try seed.store(for: walletId, in: storage)

        XCTAssertEqual(try StoredWalletSeed.read(for: walletId, from: storage), seed)
    }

    func testShouldTreatAnEmptyPassphraseAsNone() throws {
        let seed = StoredWalletSeed(mnemonic: phrase, passphrase: "")
        XCTAssertNil(seed.passphrase)
        try seed.store(for: walletId, in: storage)

        XCTAssertNil(try StoredWalletSeed.read(for: walletId, from: storage).passphrase)
    }

    /// Removing a wallet wipes its stored data, so one that was on the device
    /// before must never count as new.
    @MainActor
    func testShouldNotCallAWalletNewWhenItsSeedIsStored() throws {
        let container = try DashModelContainer.createInMemory()
        let seed = StoredWalletSeed(mnemonic: phrase, passphrase: "new wallet \(UUID().uuidString)")
        let id = try Mnemonic.walletId(for: phrase, passphrase: seed.passphrase, network: .testnet)
        defer {
            try? storage.deletePassphrase(for: id)
            try? storage.deleteMnemonic(for: id)
        }
        XCTAssertTrue(seed.isNewWallet(on: .testnet, in: container.mainContext, storage: storage))

        try seed.store(for: id, in: storage)
        XCTAssertFalse(seed.isNewWallet(on: .testnet, in: container.mainContext, storage: storage))
    }

    @MainActor
    func testShouldNotCallAWalletNewWhenItsRowIsStored() throws {
        let container = try DashModelContainer.createInMemory()
        let seed = StoredWalletSeed(mnemonic: phrase, passphrase: "stored row \(UUID().uuidString)")
        let id = try Mnemonic.walletId(for: phrase, passphrase: seed.passphrase, network: .testnet)
        container.mainContext.insert(PersistentWallet(walletId: id, network: .testnet))
        XCTAssertFalse(seed.isNewWallet(on: .testnet, in: container.mainContext, storage: storage))
    }

    /// A good stored seed is never written again: a store deletes it first.
    func testShouldFindAStoredSeedOnlyWhenItMakesThatWallet() throws {
        let seed = StoredWalletSeed(mnemonic: phrase, passphrase: "stored \(UUID().uuidString)")
        let id = try Mnemonic.walletId(for: phrase, passphrase: seed.passphrase, network: .testnet)
        defer {
            try? storage.deletePassphrase(for: id)
            try? storage.deleteMnemonic(for: id)
        }
        XCTAssertFalse(StoredWalletSeed.isStored(for: id, on: .testnet, in: storage))
        try seed.store(for: id, in: storage)
        XCTAssertTrue(StoredWalletSeed.isStored(for: id, on: .testnet, in: storage))

        // The seed of another wallet under this id, and half a pair.
        try StoredWalletSeed(mnemonic: phrase, passphrase: nil).store(for: id, in: storage)
        XCTAssertFalse(StoredWalletSeed.isStored(for: id, on: .testnet, in: storage))
        try seed.store(for: id, in: storage)
        try storage.deletePassphrase(for: id)
        XCTAssertFalse(StoredWalletSeed.isStored(for: id, on: .testnet, in: storage))
    }

    /// The phrase alone would create another wallet.
    func testShouldThrowWhenTheWalletsPassphraseIsMissing() throws {
        try StoredWalletSeed(mnemonic: phrase, passphrase: "secret").store(for: walletId, in: storage)
        try storage.deletePassphrase(for: walletId)

        XCTAssertThrowsError(try StoredWalletSeed.read(for: walletId, from: storage))
    }
}
