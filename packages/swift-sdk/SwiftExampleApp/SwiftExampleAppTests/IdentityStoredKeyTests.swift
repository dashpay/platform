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

    override func tearDown() async throws {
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
                XCTAssertTrue(identity.hasAnyStoredPrivateKey(in: keychain), keyType.rawValue)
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
            XCTAssertFalse(identity.hasAnyStoredPrivateKey(in: keychain))
        }
    }

    func testShouldCountAnOrdinaryIdentitysKeyOnlyWhenItIsStored() throws {
        try withIdentity(.user, withPublicKey: true) { identity in
            XCTAssertEqual(identity.identityPublicKeys.map(\.id), [3])
            XCTAssertFalse(identity.hasAnyStoredPrivateKey(in: keychain))
            XCTAssertNotNil(keychain.storePrivateKey(secret, identityId: identityId, keyIndex: 3))
            XCTAssertTrue(identity.hasAnyStoredPrivateKey(in: keychain))
        }
    }
}
