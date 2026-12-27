import SwiftData
import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

/// Which identities the Identities list marks "No Keys" (TEST_PLAN ID-03).
@MainActor
final class IdentityStoredKeyTests: XCTestCase {
    private let identityId = Data(repeating: 0x11, count: 32)
    private let secret = Data(repeating: 0x01, count: 32)
    private let keychain = SwiftDashSDK.KeychainManager(
        serviceName: "org.dash.identity-stored-key-tests.\(UUID().uuidString)")
    private let walletId = Data(repeating: 0x22, count: 32)
    private let storage = WalletStorage(
        keychainService: "org.dash.identity-stored-key-tests.phrases.\(UUID().uuidString)")

    override func tearDown() async throws {
        try keychain.deleteAllIdentityPrivateKeys(forWalletId: walletId)
        try storage.deleteMnemonic(for: walletId)
        try storage.deletePassphrase(for: walletId)
        try keychain.deleteAllKeychainItems(forIdentityId: identityId)
    }

    private func withIdentity(
        _ type: IdentityType, withPublicKey: Bool = false, _ body: (PersistentIdentity) throws -> Void
    ) throws {
        let context = ModelContext(try DashModelContainer.createInMemory())
        let identity = PersistentIdentity(identityId: identityId, identityType: type, network: .testnet)
        context.insert(identity)
        if withPublicKey {
            let key = PersistentPublicKey(
                keyId: 3, purpose: .authentication, securityLevel: .high, keyType: .ecdsaSecp256k1,
                publicKeyData: Data(repeating: 0x02, count: 33), identityId: identityId.toHexString())
            context.insert(key)
            identity.publicKeys.append(key)
        }
        try context.save()
        try body(identity)
    }

    func testShouldCountAStoredMasternodeKey() throws {
        for keyType in [SpecialKeyType.voting, .owner, .payout] {
            try withIdentity(.evonode) { identity in
                let identifier = try XCTUnwrap(
                    keychain.storeSpecialKey(secret, identityId: identityId, keyType: keyType))
                switch keyType {
                case .voting: identity.votingPrivateKeyIdentifier = identifier
                case .owner: identity.ownerPrivateKeyIdentifier = identifier
                case .payout: identity.payoutPrivateKeyIdentifier = identifier
                }
                XCTAssertTrue(identity.hasStoredMasternodeKey(keyType, in: keychain), keyType.rawValue)
                XCTAssertTrue(identity.hasAnyAvailableKey(in: keychain, storage: storage), keyType.rawValue)
                XCTAssertTrue(keychain.deleteSpecialKey(identityId: identityId, keyType: keyType))
            }
        }
    }

    /// The identifier alone proves nothing: the item can be gone.
    func testShouldNotCountAnIdentifierWhoseItemIsMissing() throws {
        try withIdentity(.evonode) { identity in
            identity.votingPrivateKeyIdentifier = try XCTUnwrap(
                keychain.storeSpecialKey(secret, identityId: identityId, keyType: .voting))
            XCTAssertTrue(keychain.deleteSpecialKey(identityId: identityId, keyType: .voting))
            XCTAssertFalse(identity.hasStoredMasternodeKey(.voting, in: keychain))
            XCTAssertFalse(identity.hasAnyAvailableKey(in: keychain, storage: storage))
        }
    }

    func testShouldCountAnOrdinaryIdentitysKeyOnlyWhenItIsStored() throws {
        try withIdentity(.user, withPublicKey: true) { identity in
            XCTAssertEqual(identity.identityPublicKeys.map(\.id), [3])
            XCTAssertFalse(identity.hasAnyAvailableKey(in: keychain, storage: storage))
            XCTAssertNotNil(keychain.storePrivateKey(secret, identityId: identityId, keyIndex: 3))
            XCTAssertTrue(identity.hasAnyAvailableKey(in: keychain, storage: storage))
        }
    }

    /// A key restored from the recovery phrase: it has its wallet slot, and no
    /// private key is stored for it. The wallet derives it when it signs, so
    /// it counts while the phrase is on the device (#7858).
    func testShouldCountAKeyTheWalletDerivesWhileItsPhraseIsStored() throws {
        try withIdentity(.user, withPublicKey: true) { identity in
            let key = try giveWalletSlot(to: identity)
            XCTAssertNil(availability(of: key, in: identity))
            XCTAssertFalse(identity.hasAnyAvailableKey(in: keychain, storage: storage))

            try storage.storeMnemonic("not a real phrase", for: walletId)
            XCTAssertEqual(availability(of: key, in: identity), .derived)
            XCTAssertTrue(identity.hasAnyAvailableKey(in: keychain, storage: storage))

            // A stored copy can also be shown.
            XCTAssertNotNil(keychain.storePrivateKey(secret, identityId: identityId, keyIndex: 3))
            XCTAssertEqual(availability(of: key, in: identity), .stored)
        }
    }

    /// The phrase does not make up for a key it cannot give, or one Platform
    /// no longer takes a signature of.
    func testShouldNotCountAKeyThePhraseCannotSignWith() throws {
        try storage.storeMnemonic("not a real phrase", for: walletId)
        let changes: [(String, (PersistentPublicKey) -> Void)] = [
            ("a watched identity's key, or another client's", { $0.walletId = nil; $0.identityDerivationPath = nil }),
            ("a key of another wallet, whose phrase is not here", { $0.walletId = Data(repeating: 0x33, count: 32) }),
            ("a disabled key", { $0.disabledAt = 1 }),
            ("a key that signs nothing", { $0.keyType = String(KeyType.mlKem768.rawValue) }),
        ]
        for (name, change) in changes {
            try withIdentity(.user, withPublicKey: true) { identity in
                let key = try giveWalletSlot(to: identity)
                XCTAssertEqual(availability(of: key, in: identity), .derived)
                change(key)
                XCTAssertNil(availability(of: key, in: identity), name)
                XCTAssertFalse(identity.hasAnyAvailableKey(in: keychain, storage: storage), name)
            }
        }
    }

    /// Without its passphrase a wallet's phrase gives the keys of another
    /// wallet, so the signer derives nothing.
    func testShouldNotCountADerivedKeyWhoseWalletLostItsPassphrase() throws {
        try withIdentity(.user, withPublicKey: true) { identity in
            let key = try giveWalletSlot(to: identity)
            try storage.storeMnemonic("not a real phrase", passphrase: "not a real one", for: walletId)
            XCTAssertEqual(availability(of: key, in: identity), .derived)

            try storage.deletePassphrase(for: walletId)
            XCTAssertNil(availability(of: key, in: identity))
            XCTAssertFalse(identity.hasAnyAvailableKey(in: keychain, storage: storage))
        }
    }

    /// The newer scheme names the public key, not the identity and key id.
    func testShouldCountAPrivateKeyStoredUnderItsDerivationPath() throws {
        try withIdentity(.user, withPublicKey: true) { identity in
            let key = try giveWalletSlot(to: identity)
            let path = try XCTUnwrap(key.identityDerivationPath)
            XCTAssertNotNil(keychain.storeIdentityPrivateKey(
                secret, derivationPath: path, metadata: .init(
                    identityId: identityId.toBase58String(), keyId: 3, walletId: walletId.toHexString(),
                    identityIndex: 0, keyIndex: 3, derivationPath: path,
                    publicKey: key.publicKeyData.toHexString(), publicKeyHash: "",
                    keyType: 0, purpose: 0, securityLevel: 2)))
            XCTAssertEqual(availability(of: key, in: identity), .stored)
            XCTAssertTrue(identity.hasAnyAvailableKey(in: keychain, storage: storage))
        }
    }

    private func giveWalletSlot(to identity: PersistentIdentity) throws -> PersistentPublicKey {
        let key = try XCTUnwrap(identity.publicKeys.first)
        key.walletId = walletId
        key.identityDerivationPath = "m/9'/1'/5'/0'/0'/0'/3'"
        return key
    }

    private func availability(
        of key: PersistentPublicKey, in identity: PersistentIdentity
    ) -> IdentityKeyAvailability? {
        identity.keyAvailability(in: keychain, storage: storage)[UInt32(bitPattern: key.keyId)]
    }
}
