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

    /// The phrase alone would create another wallet.
    func testShouldThrowWhenTheWalletsPassphraseIsMissing() throws {
        try StoredWalletSeed(mnemonic: phrase, passphrase: "secret").store(for: walletId, in: storage)
        try storage.deletePassphrase(for: walletId)

        XCTAssertThrowsError(try StoredWalletSeed.read(for: walletId, from: storage))
    }
}
