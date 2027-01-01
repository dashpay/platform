import Foundation
import SwiftDashSDK

/// What the Keychain holds to make a wallet again: its recovery phrase and,
/// for a wallet created with one, its BIP-39 passphrase.
///
/// Every flow that creates a wallet from a stored phrase reads both here. The
/// phrase alone makes another wallet, with other addresses, so a passphrase
/// that cannot be read throws and nothing is created.
struct StoredWalletSeed: Equatable {
    let mnemonic: String
    /// `nil` for a wallet without a passphrase.
    let passphrase: String?

    init(mnemonic: String, passphrase: String?) {
        self.mnemonic = mnemonic
        self.passphrase = passphrase.flatMap { $0.isEmpty ? nil : $0 }
    }

    /// The passphrase item holds bytes that are not text.
    struct UnreadablePassphrase: LocalizedError {
        var errorDescription: String? { "The wallet's stored passphrase cannot be read." }
    }

    static func read(for walletId: Data, from storage: WalletStorage = WalletStorage()) throws -> StoredWalletSeed {
        let mnemonic = try storage.retrieveMnemonic(for: walletId)
        guard let bytes = try storage.retrievePassphraseUTF8Bytes(for: walletId) else {
            return StoredWalletSeed(mnemonic: mnemonic, passphrase: nil)
        }
        guard let passphrase = String(data: bytes, encoding: .utf8) else { throw UnreadablePassphrase() }
        return StoredWalletSeed(mnemonic: mnemonic, passphrase: passphrase)
    }

    func store(for walletId: Data, in storage: WalletStorage = WalletStorage()) throws {
        try storage.storeMnemonic(mnemonic, passphrase: passphrase ?? "", for: walletId)
    }
}
