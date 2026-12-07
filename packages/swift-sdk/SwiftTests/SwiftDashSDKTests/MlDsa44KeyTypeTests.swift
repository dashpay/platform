import SwiftData
import XCTest

@testable import SwiftDashSDK

/// Identity key type 12, ML-DSA-44 (FIPS 204), the smaller parameter set
/// beside ML-DSA-65: a 1,312-byte public key whose private key is a 32-byte
/// seed, and 2,420-byte signatures. The SDK stores and shows such keys, and
/// signs with a stored seed through Rust, which decides that this type signs
/// from a stored private key.
@MainActor
final class MlDsa44KeyTypeTests: XCTestCase {

    private let walletId = Data(repeating: 0xC1, count: 32)
    private let identityId = Data(repeating: 0xC2, count: 32)
    private let mlDsa44PublicKey = Data(repeating: 0x4A, count: 1312)
    /// The seed the signer tests store as the private key, and a seed whose
    /// key is another one.
    private let storedSeed = Data(repeating: 0x42, count: 32)
    private let otherSeed = Data(repeating: 0x43, count: 32)
    private let payload = Data(repeating: 0x07, count: 32)
    private let ecdsa = KeyType.ecdsaSecp256k1.rawValue

    private func snapshot(
        keyId: UInt32,
        keyType: UInt8,
        publicKeyData: Data
    ) -> PlatformWalletPersistenceHandler.IdentityKeyEntrySnapshot {
        .init(
            identityId: identityId,
            keyId: keyId,
            purpose: KeyPurpose.authentication.rawValue,
            securityLevel: SecurityLevel.high.rawValue,
            keyType: keyType,
            readOnly: false,
            disabledAt: nil,
            totalBudget: nil,
            expiresAt: nil,
            publicKeyData: publicKeyData,
            publicKeyHash: Data(repeating: 0x03, count: 20),
            walletId: nil,
            derivationIndices: nil,
            contractBounds: nil
        )
    }

    private func persist(
        _ handler: PlatformWalletPersistenceHandler,
        _ entries: [PlatformWalletPersistenceHandler.IdentityKeyEntrySnapshot]
    ) {
        handler.beginChangeset(walletId: walletId)
        XCTAssertNoThrow(try handler.persistIdentityKeys(walletId: walletId, upserts: entries, removed: []))
        _ = handler.endChangeset(walletId: walletId, success: true)
    }

    // MARK: - Enum

    func testRawValueTwelveIsMlDsa44() {
        XCTAssertEqual(KeyType(rawValue: 12), .mlDsa44)
        XCTAssertEqual(KeyType.mlDsa44.rawValue, 12)
        XCTAssertEqual(KeyType.mlDsa44.ffiValue, 12)
        XCTAssertEqual(KeyType(rawValue: KeyType.mlDsa44.rawValue), .mlDsa44)
    }

    func testMlDsa44Name() {
        XCTAssertEqual(KeyType.mlDsa44.name, "ML-DSA-44")
    }

    func testMlDsa44CodableRoundTripsByRawValue() throws {
        let encoded = try JSONEncoder().encode([KeyType.mlDsa44])
        XCTAssertEqual(String(data: encoded, encoding: .utf8), "[12]")
        XCTAssertEqual(try JSONDecoder().decode([KeyType].self, from: encoded), [.mlDsa44])
    }

    // MARK: - Persistence

    /// An identity holding an ML-DSA-44 key stores it as one, with its full
    /// 1,312-byte public key, and it reads back through the
    /// `IdentityPublicKey` projection as the same type.
    func testPersistStoresAnMlDsa44KeyAsMlDsa44() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [snapshot(keyId: 2, keyType: 12, publicKeyData: mlDsa44PublicKey)])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1)
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.keyTypeEnum, .mlDsa44)
        XCTAssertEqual(row.publicKeyData, mlDsa44PublicKey)
        XCTAssertEqual(row.publicKeyData.count, 1312)
        XCTAssertEqual(row.toIdentityPublicKey()?.keyType, .mlDsa44)
    }

    // MARK: - Signer

    /// A signer over a stored ML-DSA-44 row holding `publicKeyData`, whose
    /// private key in the Keychain is `seed`.
    private func signerWithStoredMlDsa44Seed(publicKeyData: Data, seed: Data) throws -> KeychainSigner {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.mldsa44"
        XCTAssertNotNil(keychain.storeKeyData(seed, identifier: identifier))
        addTeardownBlock { keychain.deleteKeyData(identifier: identifier) }
        let row = PersistentPublicKey(
            keyId: 2,
            purpose: .authentication,
            securityLevel: .high,
            keyType: .mlDsa44,
            publicKeyData: publicKeyData,
            identityId: identityId.toBase58String()
        )
        row.privateKeyKeychainIdentifier = identifier
        context.insert(row)
        try context.save()

        return KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
    }

    /// Rust's predicate decides that a stored private key signs an ML-DSA-44
    /// key, as it does for ML-DSA-65; the signer keeps no list of its own.
    func testRustSignsAnMlDsa44KeyWithAStoredPrivateKey() {
        XCTAssertTrue(
            IdentityPrivateKeySigner.signsKeyType(KeyType.mlDsa44.rawValue),
            "Rust's predicate decides, and it signs ML-DSA-44 from its stored seed"
        )
    }

    /// An ML-DSA-44 key whose seed is stored is reported signable and signed
    /// through Rust in its own scheme: a 2,420-byte ML-DSA-44 signature over
    /// the 1,312-byte public key Rust expands from the 32-byte seed.
    func testSignerSignsAnMlDsa44KeyWithItsStoredSeed() throws {
        XCTAssertEqual(storedSeed.count, 32)
        let publicKey = try identityKeyData(privateKey: storedSeed, keyType: .mlDsa44)
        XCTAssertEqual(publicKey.count, 1312)
        let signer = try signerWithStoredMlDsa44Seed(publicKeyData: publicKey, seed: storedSeed)

        XCTAssertTrue(signer.canSign(publicKey: publicKey, keyType: KeyType.mlDsa44.rawValue))

        let signature = try signer.signOnDemand(
            publicKey: publicKey,
            keyType: KeyType.mlDsa44.rawValue,
            data: payload
        ).get()
        XCTAssertEqual(signature.count, 2420)
    }

    /// A seed stored under an ML-DSA-44 key that is not that key's seed
    /// gives no signature: Rust refuses it and the request completes as key
    /// unavailable. The preflight reads no secret, so it still reports the
    /// key signable.
    func testSignerCompletesAsKeyUnavailableForAStoredSeedThatIsNotTheMlDsa44Keys() throws {
        let publicKey = try identityKeyData(privateKey: otherSeed, keyType: .mlDsa44)
        let signer = try signerWithStoredMlDsa44Seed(publicKeyData: publicKey, seed: storedSeed)

        XCTAssertTrue(signer.canSign(publicKey: publicKey, keyType: KeyType.mlDsa44.rawValue))
        assertStoredPrivateKeyUnusable(
            signer.signOnDemand(publicKey: publicKey, keyType: KeyType.mlDsa44.rawValue, data: payload),
            keyType: KeyType.mlDsa44.rawValue
        )
    }

    /// Asked to sign a stored ML-DSA-44 seed as an ECDSA key, Rust refuses
    /// the seed and no ECDSA signature is made from it.
    func testSignerNeverSignsAStoredMlDsa44SeedAsAnEcdsaKey() throws {
        let publicKey = try identityKeyData(privateKey: storedSeed, keyType: .mlDsa44)
        let signer = try signerWithStoredMlDsa44Seed(publicKeyData: publicKey, seed: storedSeed)

        assertStoredPrivateKeyUnusable(
            signer.signOnDemand(publicKey: publicKey, keyType: ecdsa, data: payload),
            keyType: ecdsa
        )
    }
}
