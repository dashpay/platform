import SwiftData
import XCTest

@testable import SwiftDashSDK

/// Identity key type 5, ML-DSA-65 (FIPS 204): a 1,952-byte public key whose
/// private key is a 32-byte seed, and key type 9, ML-DSA-65 Hash256, which
/// stores only the 32-byte SHA-256 of that public key and has the same seed.
/// The wallet can store and show such keys but cannot derive or sign with
/// them, and a key type byte this SDK does not know must never be stored
/// under a substitute type.
@MainActor
final class MlDsa65KeyTypeTests: XCTestCase {

    private let walletId = Data(repeating: 0xD1, count: 32)
    private let identityId = Data(repeating: 0xD2, count: 32)
    private let mlDsaPublicKey = Data(repeating: 0x5A, count: 1952)
    private let ecdsaPublicKey = Data(repeating: 0x02, count: 33)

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

    func testMlDsa65PrivateKeyIsTheThirtyTwoByteSeed() {
        XCTAssertEqual(KeySizeValidator.expectedPrivateKeySize(for: .mlDsa65), 32)
        XCTAssertTrue(KeySizeValidator.isValidSize(Data(repeating: 0x01, count: 32), for: .mlDsa65))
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

    /// Once relabelled, the signer refuses the key even though the older
    /// build left a private key reference on the row, which while the row
    /// read as ECDSA would have preflighted as signable and been signed.
    func testSignerRefusesAnMlDsa65KeyRelabelledFromALegacyEcdsaRow() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.legacy_mldsa"
        XCTAssertNotNil(keychain.storeKeyData(Data(repeating: 0x42, count: 32), identifier: identifier))
        addTeardownBlock { keychain.deleteKeyData(identifier: identifier) }
        try seedLegacyMislabelledRow(in: container, privateKeyKeychainIdentifier: identifier)
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [snapshot(keyId: 2, keyType: KeyType.mlDsa65.rawValue, publicKeyData: mlDsaPublicKey)])

        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let ecdsa = KeyType.ecdsaSecp256k1.rawValue
        XCTAssertFalse(signer.canSign(publicKey: mlDsaPublicKey, keyType: ecdsa))
        let result = signer.signOnDemand(
            publicKey: mlDsaPublicKey,
            keyType: ecdsa,
            data: Data(repeating: 0x07, count: 32)
        )
        guard case .failure(.unsupportedKeyType(let keyType)) = result else {
            return XCTFail("expected unsupportedKeyType, got \(result)")
        }
        XCTAssertEqual(keyType, KeyType.mlDsa65.rawValue)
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

    /// A signer over a stored ML-DSA-65 row (or, with the arguments, an
    /// ML-DSA-65 Hash256 row) whose seed is in the Keychain.
    private func signerWithStoredMlDsa65Seed(
        keyType: KeyType = .mlDsa65,
        publicKeyData: Data? = nil
    ) throws -> KeychainSigner {
        let container = try DashModelContainer.createInMemory()
        let seed = ModelContext(container)
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.mldsa"
        XCTAssertNotNil(keychain.storeKeyData(Data(repeating: 0x42, count: 32), identifier: identifier))
        addTeardownBlock { keychain.deleteKeyData(identifier: identifier) }
        let row = PersistentPublicKey(
            keyId: 2,
            purpose: .authentication,
            securityLevel: .high,
            keyType: keyType,
            publicKeyData: publicKeyData ?? mlDsaPublicKey,
            identityId: identityId.toBase58String()
        )
        row.privateKeyKeychainIdentifier = identifier
        seed.insert(row)
        try seed.save()

        return KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
    }

    /// Every signing path in `KeychainSigner` signs ECDSA secp256k1, so an
    /// ML-DSA-65 key is neither reported signable nor signed, even when a
    /// private key (its seed) is stored for it.
    func testSignerRefusesAnMlDsa65KeyEvenWithAStoredSeed() throws {
        let signer = try signerWithStoredMlDsa65Seed()

        XCTAssertFalse(
            signer.canSign(publicKey: mlDsaPublicKey, keyType: KeyType.mlDsa65.rawValue),
            "an ML-DSA-65 key must not preflight as signable"
        )

        let result = signer.signOnDemand(
            publicKey: mlDsaPublicKey,
            keyType: KeyType.mlDsa65.rawValue,
            data: Data(repeating: 0x07, count: 32)
        )
        guard case .failure(.unsupportedKeyType(let keyType)) = result else {
            return XCTFail("expected unsupportedKeyType, got \(result)")
        }
        XCTAssertEqual(keyType, KeyType.mlDsa65.rawValue)
    }

    /// The refusal follows the stored row's type, not the key type byte the
    /// caller passes: the legacy `canSign(identityPublicKey:)` always passes
    /// ECDSA secp256k1, and a caller could pass that byte for this key too.
    func testSignerRefusesAStoredMlDsa65KeyAskedForAsEcdsa() throws {
        let signer = try signerWithStoredMlDsa65Seed()
        let ecdsa = KeyType.ecdsaSecp256k1.rawValue

        XCTAssertFalse(
            signer.canSign(identityPublicKey: mlDsaPublicKey),
            "the legacy preflight must agree with the sign path"
        )
        XCTAssertFalse(
            signer.canSign(publicKey: mlDsaPublicKey, keyType: ecdsa),
            "the stored row's type decides, not the byte passed"
        )

        let result = signer.signOnDemand(
            publicKey: mlDsaPublicKey,
            keyType: ecdsa,
            data: Data(repeating: 0x07, count: 32)
        )
        guard case .failure(.unsupportedKeyType(let keyType)) = result else {
            return XCTFail("expected unsupportedKeyType, got \(result)")
        }
        XCTAssertEqual(keyType, KeyType.mlDsa65.rawValue, "the error names the key's real type")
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

    func testMlDsa65Hash256PrivateKeyIsTheThirtyTwoByteSeed() {
        XCTAssertEqual(KeySizeValidator.expectedPrivateKeySize(for: .mlDsa65Hash256), 32)
        XCTAssertTrue(KeySizeValidator.isValidSize(Data(repeating: 0x01, count: 32), for: .mlDsa65Hash256))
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
    /// relabelled on the next sync, and the signer then refuses it even
    /// though the older build left a private key reference on the row.
    func testSignerRefusesAnMlDsa65Hash256KeyRelabelledFromALegacyEcdsaRow() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.legacy_mldsa_hash256"
        XCTAssertNotNil(keychain.storeKeyData(Data(repeating: 0x42, count: 32), identifier: identifier))
        addTeardownBlock { keychain.deleteKeyData(identifier: identifier) }
        try seedLegacyMislabelledRow(
            in: container,
            publicKeyData: mlDsaHash256PublicKey,
            privateKeyKeychainIdentifier: identifier
        )
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [
            snapshot(keyId: 2, keyType: KeyType.mlDsa65Hash256.rawValue, publicKeyData: mlDsaHash256PublicKey),
        ])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1, "the existing row is repaired, not duplicated")
        XCTAssertEqual(try XCTUnwrap(rows.first).keyTypeEnum, .mlDsa65Hash256)

        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let ecdsa = KeyType.ecdsaSecp256k1.rawValue
        XCTAssertFalse(signer.canSign(publicKey: mlDsaHash256PublicKey, keyType: ecdsa))
        let result = signer.signOnDemand(
            publicKey: mlDsaHash256PublicKey,
            keyType: ecdsa,
            data: Data(repeating: 0x07, count: 32)
        )
        guard case .failure(.unsupportedKeyType(let keyType)) = result else {
            return XCTFail("expected unsupportedKeyType, got \(result)")
        }
        XCTAssertEqual(keyType, KeyType.mlDsa65Hash256.rawValue)
    }

    /// Every signing path in `KeychainSigner` signs ECDSA secp256k1, so an
    /// ML-DSA-65 Hash256 key is neither reported signable nor signed, even
    /// when its seed is stored.
    func testSignerRefusesAnMlDsa65Hash256KeyEvenWithAStoredSeed() throws {
        let signer = try signerWithStoredMlDsa65Seed(
            keyType: .mlDsa65Hash256,
            publicKeyData: mlDsaHash256PublicKey
        )

        XCTAssertFalse(
            signer.canSign(publicKey: mlDsaHash256PublicKey, keyType: KeyType.mlDsa65Hash256.rawValue),
            "an ML-DSA-65 Hash256 key must not preflight as signable"
        )

        let result = signer.signOnDemand(
            publicKey: mlDsaHash256PublicKey,
            keyType: KeyType.mlDsa65Hash256.rawValue,
            data: Data(repeating: 0x07, count: 32)
        )
        guard case .failure(.unsupportedKeyType(let keyType)) = result else {
            return XCTFail("expected unsupportedKeyType, got \(result)")
        }
        XCTAssertEqual(keyType, KeyType.mlDsa65Hash256.rawValue)
    }

    /// The refusal follows the stored row's type, not the key type byte the
    /// caller passes, and the error names the row's real type.
    func testSignerRefusesAStoredMlDsa65Hash256KeyAskedForAsEcdsa() throws {
        let signer = try signerWithStoredMlDsa65Seed(
            keyType: .mlDsa65Hash256,
            publicKeyData: mlDsaHash256PublicKey
        )
        let ecdsa = KeyType.ecdsaSecp256k1.rawValue

        XCTAssertFalse(
            signer.canSign(identityPublicKey: mlDsaHash256PublicKey),
            "the legacy preflight must agree with the sign path"
        )
        XCTAssertFalse(
            signer.canSign(publicKey: mlDsaHash256PublicKey, keyType: ecdsa),
            "the stored row's type decides, not the byte passed"
        )

        let result = signer.signOnDemand(
            publicKey: mlDsaHash256PublicKey,
            keyType: ecdsa,
            data: Data(repeating: 0x07, count: 32)
        )
        guard case .failure(.unsupportedKeyType(let keyType)) = result else {
            return XCTFail("expected unsupportedKeyType, got \(result)")
        }
        XCTAssertEqual(keyType, KeyType.mlDsa65Hash256.rawValue, "the error names the key's real type")
    }
}
