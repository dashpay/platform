import Foundation
import SwiftData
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

    /// Whether this device holds nothing of the wallet this seed makes on
    /// `network`. Asked before it is created: a wallet can be on the device
    /// and not in the manager, when its restore failed. `false` when that
    /// cannot be told.
    @MainActor
    func isNewWallet(
        on network: Network, in modelContext: ModelContext, storage: WalletStorage = WalletStorage()
    ) -> Bool {
        guard let walletId = try? Mnemonic.walletId(for: mnemonic, passphrase: passphrase, network: network),
              let rows = try? modelContext.fetchCount(
                FetchDescriptor<PersistentWallet>(predicate: PersistentWallet.predicate(walletId: walletId)))
        else { return false }
        guard rows == 0 else { return false }
        do {
            _ = try storage.retrieveMnemonic(for: walletId)
            return false
        } catch WalletStorageError.mnemonicNotFound {
            return true
        } catch {
            return false
        }
    }

    /// Whether the Keychain already holds a seed that makes the wallet
    /// `walletId` on `network`.
    static func isStored(
        for walletId: Data, on network: Network, in storage: WalletStorage = WalletStorage()
    ) -> Bool {
        guard let stored = try? read(for: walletId, from: storage) else { return false }
        return (try? Mnemonic.walletId(
            for: stored.mnemonic, passphrase: stored.passphrase, network: network)) == walletId
    }

    func store(for walletId: Data, in storage: WalletStorage = WalletStorage()) throws {
        try storage.storeMnemonic(mnemonic, passphrase: passphrase ?? "", for: walletId)
    }
}

extension PlatformWalletManager {
    /// Store the seed of a wallet this app just created. Without it the wallet
    /// could not sign, nor be made again after a relaunch, so a new wallet
    /// whose seed cannot be stored is removed again.
    ///
    /// - Parameter isNew: whether this device held nothing of the wallet
    ///   before (`StoredWalletSeed.isNewWallet`). Removing one wipes all its
    ///   stored data, so a wallet that was here before is kept.
    /// - Returns: `nil` once it is stored, else what to tell the person.
    func storeSeedOrRemoveWallet(
        _ seed: StoredWalletSeed, walletId: Data, network: Network, isNew: Bool,
        storage: WalletStorage = WalletStorage()
    ) async -> String? {
        // A store deletes the old item before it adds the new one, so a failed
        // one would lose a seed that is there and good.
        if StoredWalletSeed.isStored(for: walletId, on: network, in: storage) { return nil }
        let failure: Error
        do {
            try seed.store(for: walletId, in: storage)
            return nil
        } catch {
            failure = error
        }
        SDKLogger.error("Failed to persist a wallet's seed to the keychain: \(failure.localizedDescription)")
        let reason = "Its recovery phrase could not be stored on this device (\(failure.localizedDescription))"
        guard isNew else {
            return "\(reason). The wallet was on this device before, so it and its data were kept, "
                + "but it may not be able to sign."
        }
        do {
            // The manager refuses a deletion while such a search runs.
            try await p2pqkhDiscoveryCoordinator.withSearchesPaused {
                try deleteWallet(walletId: walletId)
            }
            return "\(reason), so the wallet was not kept."
        } catch {
            return "\(reason), and the wallet could not be removed again: \(error.localizedDescription) "
                + "It cannot sign. Delete it and create it again."
        }
    }
}
