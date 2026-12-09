import SwiftData
import XCTest

@testable import SwiftDashSDK

/// Identity key types 6 and 7, ML-KEM-768 and ML-KEM-1024 (FIPS 203):
/// encryption keys whose stored data is the full encapsulation key (1,184 and
/// 1,568 bytes) and whose private key is a 64-byte seed. The wallet can store
/// and show such a key but does not derive it, and no path signs with it.
/// Unlike ML-DSA-65 the types are not unique: several identities may hold
/// the same key.
///
/// Identity key type 13, ML-KEM-768 ECDH P-384 (the composite
/// `id-MLKEM768-ECDH-P384-SHA3-256`), follows the same rules as ML-KEM-768:
/// its 1,233-byte data is the ML-KEM-768 encapsulation key then the
/// compressed P-384 point, its private key is 112 bytes (the 64-byte ML-KEM
/// seed, then the 48-byte P-384 scalar), it is not unique, and no path signs
/// with it.
@MainActor
final class MlKemKeyTypeTests: XCTestCase {

    private let walletId = Data(repeating: 0xE1, count: 32)
    private let identityId = Data(repeating: 0xE2, count: 32)
    private let otherIdentityId = Data(repeating: 0xE3, count: 32)
    private let mlKem768PublicKey = Data(repeating: 0x6A, count: 1184)
    private let mlKem1024PublicKey = Data(repeating: 0x7A, count: 1568)
    private let mlKem768EcdhP384PublicKey = Data(repeating: 0xDA, count: 1233)

    /// Every ML-KEM type with its stored data and the size of its private key.
    private var mlKemKeys: [(keyType: KeyType, publicKey: Data, privateKeySize: Int)] {
        [
            (.mlKem768, mlKem768PublicKey, 64),
            (.mlKem1024, mlKem1024PublicKey, 64),
            (.mlKem768EcdhP384, mlKem768EcdhP384PublicKey, 112),
        ]
    }

    private func snapshot(
        identityId: Data? = nil,
        keyId: UInt32,
        purpose: KeyPurpose = .encryption,
        keyType: UInt8,
        publicKeyData: Data
    ) -> PlatformWalletPersistenceHandler.IdentityKeyEntrySnapshot {
        .init(
            identityId: identityId ?? self.identityId,
            keyId: keyId,
            purpose: purpose.rawValue,
            securityLevel: SecurityLevel.medium.rawValue,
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

    func testRawValueSixIsMlKem768() {
        XCTAssertEqual(KeyType(rawValue: 6), .mlKem768)
        XCTAssertEqual(KeyType.mlKem768.rawValue, 6)
        XCTAssertEqual(KeyType.mlKem768.ffiValue, 6)
    }

    func testRawValueSevenIsMlKem1024() {
        XCTAssertEqual(KeyType(rawValue: 7), .mlKem1024)
        XCTAssertEqual(KeyType.mlKem1024.rawValue, 7)
        XCTAssertEqual(KeyType.mlKem1024.ffiValue, 7)
    }

    func testRawValueThirteenIsMlKem768EcdhP384() {
        XCTAssertEqual(KeyType(rawValue: 13), .mlKem768EcdhP384)
        XCTAssertEqual(KeyType.mlKem768EcdhP384.rawValue, 13)
        XCTAssertEqual(KeyType.mlKem768EcdhP384.ffiValue, 13)
        XCTAssertEqual(KeyType(rawValue: KeyType.mlKem768EcdhP384.rawValue), .mlKem768EcdhP384)
    }

    func testMlKemNames() {
        XCTAssertEqual(KeyType.mlKem768.name, "ML-KEM-768")
        XCTAssertEqual(KeyType.mlKem1024.name, "ML-KEM-1024")
        XCTAssertEqual(KeyType.mlKem768EcdhP384.name, "ML-KEM-768 ECDH P-384")
    }

    func testMlKemCodableRoundTripsByRawValue() throws {
        let encoded = try JSONEncoder().encode([KeyType.mlKem768, KeyType.mlKem1024, KeyType.mlKem768EcdhP384])
        XCTAssertEqual(String(data: encoded, encoding: .utf8), "[6,7,13]")
        XCTAssertEqual(
            try JSONDecoder().decode([KeyType].self, from: encoded),
            [.mlKem768, .mlKem1024, .mlKem768EcdhP384]
        )
    }

    // MARK: - Persistence

    /// An identity holding ML-KEM keys stores each as its own type, with the
    /// full encapsulation key (for ML-KEM-768 ECDH P-384 all 1,233 bytes of
    /// it and the P-384 point), and they read back through the
    /// `IdentityPublicKey` projection as the same types.
    func testPersistStoresMlKemKeysAsMlKem() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [
            snapshot(keyId: 2, purpose: .encryption, keyType: 6, publicKeyData: mlKem768PublicKey),
            snapshot(keyId: 3, purpose: .decryption, keyType: 7, publicKeyData: mlKem1024PublicKey),
            snapshot(keyId: 4, purpose: .encryption, keyType: 13, publicKeyData: mlKem768EcdhP384PublicKey),
        ])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
            .sorted { $0.keyId < $1.keyId }
        XCTAssertEqual(rows.count, 3)
        XCTAssertEqual(rows[0].keyTypeEnum, .mlKem768)
        XCTAssertEqual(rows[0].purposeEnum, .encryption)
        XCTAssertEqual(rows[0].publicKeyData, mlKem768PublicKey)
        XCTAssertEqual(rows[0].toIdentityPublicKey()?.keyType, .mlKem768)
        XCTAssertEqual(rows[1].keyTypeEnum, .mlKem1024)
        XCTAssertEqual(rows[1].purposeEnum, .decryption)
        XCTAssertEqual(rows[1].publicKeyData, mlKem1024PublicKey)
        XCTAssertEqual(rows[1].toIdentityPublicKey()?.keyType, .mlKem1024)
        XCTAssertEqual(rows[2].keyTypeEnum, .mlKem768EcdhP384)
        XCTAssertEqual(rows[2].purposeEnum, .encryption)
        XCTAssertEqual(rows[2].publicKeyData, mlKem768EcdhP384PublicKey)
        XCTAssertEqual(rows[2].publicKeyData.count, 1233)
        XCTAssertEqual(rows[2].toIdentityPublicKey()?.keyType, .mlKem768EcdhP384)
    }

    /// ML-KEM keys are not unique: two identities holding the same
    /// encapsulation key each keep their own row.
    func testPersistKeepsTheSameMlKemKeyOnTwoIdentities() throws {
        let keys = [(KeyType.mlKem768, mlKem768PublicKey), (.mlKem768EcdhP384, mlKem768EcdhP384PublicKey)]
        for (keyType, publicKey) in keys {
            let container = try DashModelContainer.createInMemory()
            let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

            persist(handler, [
                snapshot(identityId: identityId, keyId: 2, keyType: keyType.rawValue, publicKeyData: publicKey),
                snapshot(identityId: otherIdentityId, keyId: 2, keyType: keyType.rawValue, publicKeyData: publicKey),
            ])

            let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
            XCTAssertEqual(rows.count, 2, keyType.name)
            XCTAssertEqual(
                Set(rows.map(\.identityId)),
                [identityId.toBase58String(), otherIdentityId.toBase58String()],
                keyType.name
            )
            XCTAssertTrue(rows.allSatisfy { $0.keyTypeEnum == keyType && $0.publicKeyData == publicKey }, keyType.name)
        }
    }

    /// An ML-KEM key an older build stored as ECDSA secp256k1 is relabelled
    /// on the next sync, in place, and the signer then refuses it even
    /// though the row carries a private key reference.
    func testPersistRelabelsALegacyEcdsaRowAndTheSignerRefusesIt() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.legacy_mlkem"
        XCTAssertNotNil(keychain.storeKeyData(Data(repeating: 0x42, count: 32), identifier: identifier))
        addTeardownBlock { keychain.deleteKeyData(identifier: identifier) }
        let context = ModelContext(container)
        let legacy = PersistentPublicKey(
            keyId: 2,
            purpose: .authentication,
            securityLevel: .high,
            keyType: .ecdsaSecp256k1,
            publicKeyData: mlKem768PublicKey,
            identityId: identityId.toBase58String()
        )
        legacy.privateKeyKeychainIdentifier = identifier
        context.insert(legacy)
        try context.save()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [snapshot(keyId: 2, keyType: KeyType.mlKem768.rawValue, publicKeyData: mlKem768PublicKey)])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1, "the existing row is repaired, not duplicated")
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.keyTypeEnum, .mlKem768)
        XCTAssertEqual(row.purposeEnum, .encryption)

        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let ecdsa = KeyType.ecdsaSecp256k1.rawValue
        XCTAssertFalse(signer.canSign(publicKey: mlKem768PublicKey, keyType: ecdsa))
        let result = signer.signOnDemand(
            publicKey: mlKem768PublicKey,
            keyType: ecdsa,
            data: Data(repeating: 0x07, count: 32)
        )
        guard case .failure(.unsupportedKeyType(let keyType)) = result else {
            return XCTFail("expected unsupportedKeyType, got \(result)")
        }
        XCTAssertEqual(keyType, KeyType.mlKem768.rawValue)
    }

    // MARK: - Signer

    /// A signer over a stored ML-KEM row whose private key (the 64-byte seed,
    /// or 112 bytes for ML-KEM-768 ECDH P-384) is in the Keychain (this models
    /// a key another client put there).
    private func signerWithStoredMlKemSeed(
        keyType: KeyType,
        publicKey: Data,
        privateKeySize: Int = 64
    ) throws -> KeychainSigner {
        let container = try DashModelContainer.createInMemory()
        let seed = ModelContext(container)
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.mlkem.\(keyType.rawValue)"
        XCTAssertNotNil(keychain.storeKeyData(Data(repeating: 0x42, count: privateKeySize), identifier: identifier))
        addTeardownBlock { keychain.deleteKeyData(identifier: identifier) }
        let row = PersistentPublicKey(
            keyId: 2,
            purpose: .encryption,
            securityLevel: .medium,
            keyType: keyType,
            publicKeyData: publicKey,
            identityId: identityId.toBase58String()
        )
        row.privateKeyKeychainIdentifier = identifier
        seed.insert(row)
        try seed.save()

        return KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
    }

    /// ML-KEM keys never sign: no ML-KEM type, ML-KEM-768 ECDH P-384
    /// included, is reported signable nor signed, even when a private key is
    /// stored for it.
    func testSignerRefusesMlKemKeysEvenWithAStoredSeed() throws {
        for (keyType, publicKey, privateKeySize) in mlKemKeys {
            let signer = try signerWithStoredMlKemSeed(
                keyType: keyType, publicKey: publicKey, privateKeySize: privateKeySize)

            XCTAssertFalse(
                signer.canSign(publicKey: publicKey, keyType: keyType.rawValue),
                "\(keyType.name) must not preflight as signable"
            )

            let result = signer.signOnDemand(
                publicKey: publicKey,
                keyType: keyType.rawValue,
                data: Data(repeating: 0x07, count: 32)
            )
            guard case .failure(.unsupportedKeyType(let refused)) = result else {
                return XCTFail("expected unsupportedKeyType for \(keyType.name), got \(result)")
            }
            XCTAssertEqual(refused, keyType.rawValue)
        }
    }

    /// The refusal follows the stored row's type, not the byte the caller
    /// passes: the legacy `canSign(identityPublicKey:)` always passes ECDSA.
    func testSignerRefusesAStoredMlKemKeyAskedForAsEcdsa() throws {
        for (keyType, publicKey, privateKeySize) in mlKemKeys {
            let signer = try signerWithStoredMlKemSeed(
                keyType: keyType, publicKey: publicKey, privateKeySize: privateKeySize)
            let ecdsa = KeyType.ecdsaSecp256k1.rawValue

            XCTAssertFalse(signer.canSign(identityPublicKey: publicKey))
            XCTAssertFalse(signer.canSign(publicKey: publicKey, keyType: ecdsa))

            let result = signer.signOnDemand(
                publicKey: publicKey,
                keyType: ecdsa,
                data: Data(repeating: 0x07, count: 32)
            )
            guard case .failure(.unsupportedKeyType(let refused)) = result else {
                return XCTFail("expected unsupportedKeyType for \(keyType.name), got \(result)")
            }
            XCTAssertEqual(refused, keyType.rawValue, "the error names the key's real type")
        }
    }

    /// Rust's resolver predicate decides; it never derive-signs ML-KEM.
    func testResolverCannotDeriveSignMlKem() {
        XCTAssertFalse(KeychainSigner.resolverCanDeriveSign(keyType: KeyType.mlKem768.rawValue))
        XCTAssertFalse(KeychainSigner.resolverCanDeriveSign(keyType: KeyType.mlKem1024.rawValue))
        XCTAssertFalse(KeychainSigner.resolverCanDeriveSign(keyType: KeyType.mlKem768EcdhP384.rawValue))
    }

    /// Rust decides which types a stored private key signs, and it signs no
    /// ML-KEM type.
    func testRustSignsNoMlKemKeyWithAStoredPrivateKey() {
        for (keyType, _, _) in mlKemKeys {
            XCTAssertFalse(IdentityPrivateKeySigner.signsKeyType(keyType.rawValue), keyType.name)
        }
    }

    func testUnsupportedKeyTypeErrorNamesTheMlKemType() {
        let error = KeychainSigner.Error.unsupportedKeyType(keyType: KeyType.mlKem1024.rawValue)
        XCTAssertEqual(error.errorDescription, "This wallet cannot sign with a ML-KEM-1024 key.")
        let compositeError = KeychainSigner.Error.unsupportedKeyType(keyType: KeyType.mlKem768EcdhP384.rawValue)
        XCTAssertEqual(compositeError.errorDescription, "This wallet cannot sign with a ML-KEM-768 ECDH P-384 key.")
    }
}
