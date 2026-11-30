import SwiftData
import XCTest

@testable import SwiftDashSDK

/// Identity key type 5, ML-DSA-65 (FIPS 204): a 1,952-byte public key whose
/// private key is a 32-byte seed. The wallet can store and show such a key
/// but cannot derive or sign with it, and a key type byte this SDK does not
/// know must never be stored under a substitute type.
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
        let unknownKeyType: UInt8 = 6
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

    // MARK: - Signer

    /// Every signing path in `KeychainSigner` signs ECDSA secp256k1, so an
    /// ML-DSA-65 key is neither reported signable nor signed, even when a
    /// private key (its seed) is stored for it.
    func testSignerRefusesAnMlDsa65KeyEvenWithAStoredSeed() throws {
        let container = try DashModelContainer.createInMemory()
        let seed = ModelContext(container)
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.mldsa"
        XCTAssertNotNil(keychain.storeKeyData(Data(repeating: 0x42, count: 32), identifier: identifier))
        defer { keychain.deleteKeyData(identifier: identifier) }
        let row = PersistentPublicKey(
            keyId: 2,
            purpose: .authentication,
            securityLevel: .high,
            keyType: .mlDsa65,
            publicKeyData: mlDsaPublicKey,
            identityId: identityId.toBase58String()
        )
        row.privateKeyKeychainIdentifier = identifier
        seed.insert(row)
        try seed.save()

        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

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
}
