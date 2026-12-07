import SwiftData
import XCTest

@testable import SwiftDashSDK

/// Identity key type 5, ML-DSA-65 (FIPS 204): a 1,952-byte public key whose
/// private key is a 32-byte seed, and key type 9, ML-DSA-65 Hash256, which
/// stores only the 32-byte SHA-256 of that public key and has the same seed.
/// The wallet does not derive such keys; it stores and shows them, and signs
/// with a stored seed through Rust in the ML-DSA-65 scheme. A key type byte
/// this SDK does not know must never be stored under a substitute type.
@MainActor
final class MlDsa65KeyTypeTests: XCTestCase {

    private let walletId = Data(repeating: 0xD1, count: 32)
    private let identityId = Data(repeating: 0xD2, count: 32)
    private let mlDsaPublicKey = Data(repeating: 0x5A, count: 1952)
    private let ecdsaPublicKey = Data(repeating: 0x02, count: 33)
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

    func testRawValueFiveIsMlDsa65() {
        XCTAssertEqual(KeyType(rawValue: 5), .mlDsa65)
        XCTAssertEqual(KeyType.mlDsa65.rawValue, 5)
        XCTAssertEqual(KeyType.mlDsa65.ffiValue, 5)
    }

    func testMlDsa65Name() {
        XCTAssertEqual(KeyType.mlDsa65.name, "ML-DSA-65")
    }

    // MARK: - Persistence

    /// An identity holding an ML-DSA-65 key stores it as one, with its full
    /// public key, and it reads back through the `IdentityPublicKey`
    /// projection as the same type.
    func testPersistStoresAnMlDsa65KeyAsMlDsa65() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [snapshot(keyId: 2, keyType: 5, publicKeyData: mlDsaPublicKey)])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1)
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.keyTypeEnum, .mlDsa65)
        XCTAssertEqual(row.publicKeyData, mlDsaPublicKey)
        XCTAssertEqual(row.toIdentityPublicKey()?.keyType, .mlDsa65)
    }

    /// A key type byte this SDK does not know is left out, not stored as
    /// ECDSA secp256k1, and does not fail the round: a sibling key in the
    /// same round still lands.
    func testPersistSkipsAnUnknownKeyTypeInsteadOfStoringItAsEcdsa() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        let unknownKeyType: UInt8 = 200
        XCTAssertNil(KeyType(rawValue: unknownKeyType), "the test needs a byte the enum does not know")

        persist(handler, [
            snapshot(keyId: 1, keyType: unknownKeyType, publicKeyData: mlDsaPublicKey),
            snapshot(keyId: 2, keyType: KeyType.ecdsaSecp256k1.rawValue, publicKeyData: ecdsaPublicKey),
        ])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1, "only the known key is stored")
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.keyId, 2)
        XCTAssertEqual(row.keyTypeEnum, .ecdsaSecp256k1)
        XCTAssertEqual(row.publicKeyData, ecdsaPublicKey)
    }

    /// Seeds the row a build from before ML-DSA-65 support wrote for key 2:
    /// the key type substituted with ECDSA secp256k1 over the 1,952-byte
    /// public key, unlinked and found by its `(keyId, identityId)` pair, as
    /// the upsert's existing-row lookup finds it. The purpose and security
    /// level differ from what the snapshot carries, so the test also sees
    /// those columns follow Rust.
    private func seedLegacyMislabelledRow(
        in container: ModelContainer,
        publicKeyData: Data? = nil,
        privateKeyKeychainIdentifier: String? = nil
    ) throws {
        let context = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: 2,
            purpose: .transfer,
            securityLevel: .critical,
            keyType: .ecdsaSecp256k1,
            publicKeyData: publicKeyData ?? mlDsaPublicKey,
            identityId: identityId.toBase58String()
        )
        row.privateKeyKeychainIdentifier = privateKeyKeychainIdentifier
        context.insert(row)
        try context.save()
    }

    /// An ML-DSA-65 key an older build stored as ECDSA secp256k1 is relabelled
    /// on the next sync, in place: one row, now reading as ML-DSA-65 with the
    /// purpose and security level Rust sends.
    func testPersistRelabelsAnMlDsa65KeyAnOlderBuildStoredAsEcdsa() throws {
        let container = try DashModelContainer.createInMemory()
        try seedLegacyMislabelledRow(in: container)
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [snapshot(keyId: 2, keyType: KeyType.mlDsa65.rawValue, publicKeyData: mlDsaPublicKey)])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1, "the existing row is repaired, not duplicated")
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.keyTypeEnum, .mlDsa65)
        XCTAssertEqual(row.purposeEnum, .authentication)
        XCTAssertEqual(row.securityLevelEnum, .high)
        XCTAssertEqual(row.toIdentityPublicKey()?.keyType, .mlDsa65)
    }

    /// Once relabelled, the signer signs the key in its own scheme with the
    /// seed the older build stored, and never signs that seed as an ECDSA
    /// key: Rust refuses it as not the private key of an ECDSA key with this
    /// data, so the request completes as key unavailable.
    func testSignerSignsAnMlDsa65KeyRelabelledFromALegacyEcdsaRowOnlyAsMlDsa65() throws {
        let publicKey = try identityKeyData(privateKey: storedSeed, keyType: .mlDsa65)
        XCTAssertEqual(publicKey.count, 1952)
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.legacy_mldsa"
        XCTAssertNotNil(keychain.storeKeyData(storedSeed, identifier: identifier))
        addTeardownBlock { keychain.deleteKeyData(identifier: identifier) }
        try seedLegacyMislabelledRow(
            in: container,
            publicKeyData: publicKey,
            privateKeyKeychainIdentifier: identifier
        )
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [snapshot(keyId: 2, keyType: KeyType.mlDsa65.rawValue, publicKeyData: publicKey)])

        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let signature = try signer.signOnDemand(
            publicKey: publicKey,
            keyType: KeyType.mlDsa65.rawValue,
            data: payload
        ).get()
        XCTAssertEqual(signature.count, 3309)

        assertStoredPrivateKeyUnusable(
            signer.signOnDemand(publicKey: publicKey, keyType: ecdsa, data: payload),
            keyType: ecdsa
        )
    }

    /// A key type byte this SDK does not know, for a key an older build
    /// stored as ECDSA secp256k1: the row keeps the byte Rust sent rather
    /// than the wrong label, so it reads back as unknown and is left out of
    /// the `IdentityPublicKey` projection, as a new row would be skipped.
    func testPersistWritesAnUnknownKeyTypeOverALegacyEcdsaLabel() throws {
        let container = try DashModelContainer.createInMemory()
        try seedLegacyMislabelledRow(in: container)
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        let unknownKeyType: UInt8 = 200
        XCTAssertNil(KeyType(rawValue: unknownKeyType), "the test needs a byte the enum does not know")

        persist(handler, [snapshot(keyId: 2, keyType: unknownKeyType, publicKeyData: mlDsaPublicKey)])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1)
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.keyType, String(unknownKeyType))
        XCTAssertNil(row.keyTypeEnum)
        XCTAssertNil(row.toIdentityPublicKey())
    }

    // MARK: - Signer

    /// A signer over a stored row of `keyType` (ML-DSA-65 unless a test asks
    /// for ML-DSA-65 Hash256) holding `publicKeyData`, whose private key in
    /// the Keychain is `seed`.
    private func signerWithStoredMlDsa65Seed(
        keyType: KeyType = .mlDsa65,
        publicKeyData: Data,
        seed: Data
    ) throws -> KeychainSigner {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.mldsa"
        XCTAssertNotNil(keychain.storeKeyData(seed, identifier: identifier))
        addTeardownBlock { keychain.deleteKeyData(identifier: identifier) }
        let row = PersistentPublicKey(
            keyId: 2,
            purpose: .authentication,
            securityLevel: .high,
            keyType: keyType,
            publicKeyData: publicKeyData,
            identityId: identityId.toBase58String()
        )
        row.privateKeyKeychainIdentifier = identifier
        context.insert(row)
        try context.save()

        return KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
    }

    /// An ML-DSA-65 key whose seed is stored is reported signable and signed
    /// through Rust in its own scheme: a 3,309-byte ML-DSA-65 signature.
    func testSignerSignsAnMlDsa65KeyWithItsStoredSeed() throws {
        let publicKey = try identityKeyData(privateKey: storedSeed, keyType: .mlDsa65)
        let signer = try signerWithStoredMlDsa65Seed(publicKeyData: publicKey, seed: storedSeed)

        XCTAssertTrue(signer.canSign(publicKey: publicKey, keyType: KeyType.mlDsa65.rawValue))

        let signature = try signer.signOnDemand(
            publicKey: publicKey,
            keyType: KeyType.mlDsa65.rawValue,
            data: payload
        ).get()
        XCTAssertEqual(signature.count, 3309)
    }

    /// A seed stored under an ML-DSA-65 key that is not that key's seed
    /// gives no signature: Rust refuses it and the request completes as key
    /// unavailable, so key selection treats the key as unusable. The
    /// preflight reads no secret, so it still reports the key signable.
    func testSignerCompletesAsKeyUnavailableForAStoredSeedThatIsNotTheMlDsa65Keys() throws {
        let publicKey = try identityKeyData(privateKey: otherSeed, keyType: .mlDsa65)
        let signer = try signerWithStoredMlDsa65Seed(publicKeyData: publicKey, seed: storedSeed)

        XCTAssertTrue(signer.canSign(publicKey: publicKey, keyType: KeyType.mlDsa65.rawValue))
        assertStoredPrivateKeyUnusable(
            signer.signOnDemand(publicKey: publicKey, keyType: KeyType.mlDsa65.rawValue, data: payload),
            keyType: KeyType.mlDsa65.rawValue
        )
    }

    /// The legacy `canSign(identityPublicKey:)` asks with ECDSA secp256k1; a
    /// stored ML-DSA-65 row is a key Rust signs with a stored private key,
    /// so it preflights as signable, but asked to sign as ECDSA Rust refuses
    /// the seed and no ECDSA signature is made from it.
    func testSignerNeverSignsAStoredMlDsa65SeedAsAnEcdsaKey() throws {
        let publicKey = try identityKeyData(privateKey: storedSeed, keyType: .mlDsa65)
        let signer = try signerWithStoredMlDsa65Seed(publicKeyData: publicKey, seed: storedSeed)

        XCTAssertTrue(signer.canSign(identityPublicKey: publicKey))
        assertStoredPrivateKeyUnusable(
            signer.signOnDemand(publicKey: publicKey, keyType: ecdsa, data: payload),
            keyType: ecdsa
        )
    }

    // MARK: - ML-DSA-65 Hash256 (key type 9)

    /// The identity stores the 32-byte SHA-256 of the ML-DSA-65 public key.
    private let mlDsaHash256PublicKey = Data(repeating: 0x9A, count: 32)

    func testRawValueNineIsMlDsa65Hash256() {
        XCTAssertEqual(KeyType(rawValue: 9), .mlDsa65Hash256)
        XCTAssertEqual(KeyType.mlDsa65Hash256.rawValue, 9)
        XCTAssertEqual(KeyType.mlDsa65Hash256.ffiValue, 9)
        XCTAssertEqual(KeyType(rawValue: KeyType.mlDsa65Hash256.rawValue), .mlDsa65Hash256)
    }

    func testMlDsa65Hash256Name() {
        XCTAssertEqual(KeyType.mlDsa65Hash256.name, "ML-DSA-65 Hash256")
    }

    /// An identity holding an ML-DSA-65 Hash256 key stores it as one, with
    /// its 32-byte hash, and it reads back through the `IdentityPublicKey`
    /// projection as the same type.
    func testPersistStoresAnMlDsa65Hash256KeyAsMlDsa65Hash256() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [snapshot(keyId: 2, keyType: 9, publicKeyData: mlDsaHash256PublicKey)])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1)
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.keyTypeEnum, .mlDsa65Hash256)
        XCTAssertEqual(row.publicKeyData, mlDsaHash256PublicKey)
        XCTAssertEqual(row.toIdentityPublicKey()?.keyType, .mlDsa65Hash256)
    }

    /// An ML-DSA-65 Hash256 key an older build stored as ECDSA secp256k1 is
    /// relabelled on the next sync, and the signer then signs it with the
    /// seed the older build stored, in its own scheme only.
    func testSignerSignsAnMlDsa65Hash256KeyRelabelledFromALegacyEcdsaRowOnlyAsMlDsa65Hash256() throws {
        let publicKey = try identityKeyData(privateKey: storedSeed, keyType: .mlDsa65Hash256)
        XCTAssertEqual(publicKey.count, 32)
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.legacy_mldsa_hash256"
        XCTAssertNotNil(keychain.storeKeyData(storedSeed, identifier: identifier))
        addTeardownBlock { keychain.deleteKeyData(identifier: identifier) }
        try seedLegacyMislabelledRow(
            in: container,
            publicKeyData: publicKey,
            privateKeyKeychainIdentifier: identifier
        )
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [
            snapshot(keyId: 2, keyType: KeyType.mlDsa65Hash256.rawValue, publicKeyData: publicKey),
        ])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1, "the existing row is repaired, not duplicated")
        XCTAssertEqual(try XCTUnwrap(rows.first).keyTypeEnum, .mlDsa65Hash256)

        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let signature = try signer.signOnDemand(
            publicKey: publicKey,
            keyType: KeyType.mlDsa65Hash256.rawValue,
            data: payload
        ).get()
        XCTAssertEqual(signature.count, 5261, "the 1,952-byte public key, then the signature")

        assertStoredPrivateKeyUnusable(
            signer.signOnDemand(publicKey: publicKey, keyType: ecdsa, data: payload),
            keyType: ecdsa
        )
    }

    /// An ML-DSA-65 Hash256 key whose seed is stored is reported signable and
    /// signed through Rust: the public key in front of the signature, 5,261
    /// bytes.
    func testSignerSignsAnMlDsa65Hash256KeyWithItsStoredSeed() throws {
        let publicKey = try identityKeyData(privateKey: storedSeed, keyType: .mlDsa65Hash256)
        let signer = try signerWithStoredMlDsa65Seed(
            keyType: .mlDsa65Hash256,
            publicKeyData: publicKey,
            seed: storedSeed
        )

        XCTAssertTrue(signer.canSign(publicKey: publicKey, keyType: KeyType.mlDsa65Hash256.rawValue))

        let signature = try signer.signOnDemand(
            publicKey: publicKey,
            keyType: KeyType.mlDsa65Hash256.rawValue,
            data: payload
        ).get()
        XCTAssertEqual(signature.count, 5261)
    }

    /// A seed stored under an ML-DSA-65 Hash256 key that is not that key's
    /// seed gives no signature, whichever type the request names.
    func testSignerCompletesAsKeyUnavailableForAStoredSeedThatIsNotTheMlDsa65Hash256Keys() throws {
        let publicKey = try identityKeyData(privateKey: otherSeed, keyType: .mlDsa65Hash256)
        let signer = try signerWithStoredMlDsa65Seed(
            keyType: .mlDsa65Hash256,
            publicKeyData: publicKey,
            seed: storedSeed
        )

        assertStoredPrivateKeyUnusable(
            signer.signOnDemand(publicKey: publicKey, keyType: KeyType.mlDsa65Hash256.rawValue, data: payload),
            keyType: KeyType.mlDsa65Hash256.rawValue
        )
        assertStoredPrivateKeyUnusable(
            signer.signOnDemand(publicKey: publicKey, keyType: ecdsa, data: payload),
            keyType: ecdsa
        )
    }
}
