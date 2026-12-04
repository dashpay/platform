import SwiftData
import XCTest

@testable import SwiftDashSDK

/// Identity key types 6 and 7, ML-KEM-768 and ML-KEM-1024 (FIPS 203):
/// encryption keys whose stored data is the full encapsulation key (1,184 and
/// 1,568 bytes) and whose private key is a 64-byte seed. The wallet can store
/// and show such a key but does not derive it, and no path signs with it.
/// Unlike ML-DSA-65 the types are not unique: several identities may hold
/// the same key.
@MainActor
final class MlKemKeyTypeTests: XCTestCase {

    private let walletId = Data(repeating: 0xE1, count: 32)
    private let identityId = Data(repeating: 0xE2, count: 32)
    private let otherIdentityId = Data(repeating: 0xE3, count: 32)
    private let mlKem768PublicKey = Data(repeating: 0x6A, count: 1184)
    private let mlKem1024PublicKey = Data(repeating: 0x7A, count: 1568)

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

    func testMlKemNames() {
        XCTAssertEqual(KeyType.mlKem768.name, "ML-KEM-768")
        XCTAssertEqual(KeyType.mlKem1024.name, "ML-KEM-1024")
    }

    func testMlKemCodableRoundTripsByRawValue() throws {
        let encoded = try JSONEncoder().encode([KeyType.mlKem768, KeyType.mlKem1024])
        XCTAssertEqual(String(data: encoded, encoding: .utf8), "[6,7]")
        XCTAssertEqual(try JSONDecoder().decode([KeyType].self, from: encoded), [.mlKem768, .mlKem1024])
    }

    func testMlKemPrivateKeyIsTheSixtyFourByteSeed() {
        for keyType in [KeyType.mlKem768, .mlKem1024] {
            XCTAssertEqual(KeySizeValidator.expectedPrivateKeySize(for: keyType), 64)
            XCTAssertTrue(KeySizeValidator.isValidSize(Data(repeating: 0x01, count: 64), for: keyType))
            XCTAssertFalse(KeySizeValidator.isValidSize(Data(repeating: 0x01, count: 32), for: keyType))
        }
    }

    // MARK: - Persistence

    /// An identity holding ML-KEM keys stores each as its own type, with the
    /// full encapsulation key, and they read back through the
    /// `IdentityPublicKey` projection as the same types.
    func testPersistStoresMlKemKeysAsMlKem() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [
            snapshot(keyId: 2, purpose: .encryption, keyType: 6, publicKeyData: mlKem768PublicKey),
            snapshot(keyId: 3, purpose: .decryption, keyType: 7, publicKeyData: mlKem1024PublicKey),
        ])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
            .sorted { $0.keyId < $1.keyId }
        XCTAssertEqual(rows.count, 2)
        XCTAssertEqual(rows[0].keyTypeEnum, .mlKem768)
        XCTAssertEqual(rows[0].purposeEnum, .encryption)
        XCTAssertEqual(rows[0].publicKeyData, mlKem768PublicKey)
        XCTAssertEqual(rows[0].toIdentityPublicKey()?.keyType, .mlKem768)
        XCTAssertEqual(rows[1].keyTypeEnum, .mlKem1024)
        XCTAssertEqual(rows[1].purposeEnum, .decryption)
        XCTAssertEqual(rows[1].publicKeyData, mlKem1024PublicKey)
        XCTAssertEqual(rows[1].toIdentityPublicKey()?.keyType, .mlKem1024)
    }

    /// ML-KEM keys are not unique: two identities holding the same
    /// encapsulation key each keep their own row.
    func testPersistKeepsTheSameMlKemKeyOnTwoIdentities() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [
            snapshot(identityId: identityId, keyId: 2, keyType: 6, publicKeyData: mlKem768PublicKey),
            snapshot(identityId: otherIdentityId, keyId: 2, keyType: 6, publicKeyData: mlKem768PublicKey),
        ])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 2)
        XCTAssertEqual(
            Set(rows.map(\.identityId)),
            [identityId.toBase58String(), otherIdentityId.toBase58String()]
        )
        XCTAssertTrue(rows.allSatisfy { $0.keyTypeEnum == .mlKem768 && $0.publicKeyData == mlKem768PublicKey })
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

    /// A signer over a stored ML-KEM row whose 64-byte seed is in the
    /// Keychain (the wallet never stores one itself; this models a key
    /// another client put there).
    private func signerWithStoredMlKemSeed(
        keyType: KeyType,
        publicKey: Data
    ) throws -> KeychainSigner {
        let container = try DashModelContainer.createInMemory()
        let seed = ModelContext(container)
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.mlkem.\(keyType.rawValue)"
        XCTAssertNotNil(keychain.storeKeyData(Data(repeating: 0x42, count: 64), identifier: identifier))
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

    /// ML-KEM keys never sign: neither type is reported signable nor
    /// signed, even when a private key is stored for it.
    func testSignerRefusesMlKemKeysEvenWithAStoredSeed() throws {
        for (keyType, publicKey) in [(KeyType.mlKem768, mlKem768PublicKey), (.mlKem1024, mlKem1024PublicKey)] {
            let signer = try signerWithStoredMlKemSeed(keyType: keyType, publicKey: publicKey)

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
        for (keyType, publicKey) in [(KeyType.mlKem768, mlKem768PublicKey), (.mlKem1024, mlKem1024PublicKey)] {
            let signer = try signerWithStoredMlKemSeed(keyType: keyType, publicKey: publicKey)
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

    func testSignerRefusesExactlyTheTypesItCannotSign() {
        XCTAssertTrue(KeychainSigner.refusesKeyType(KeyType.mlDsa65.rawValue))
        XCTAssertTrue(KeychainSigner.refusesKeyType(KeyType.mlKem768.rawValue))
        XCTAssertTrue(KeychainSigner.refusesKeyType(KeyType.mlKem1024.rawValue))
        for keyType in [KeyType.ecdsaSecp256k1, .bls12_381, .ecdsaHash160, .bip13ScriptHash, .eddsa25519Hash160] {
            XCTAssertFalse(KeychainSigner.refusesKeyType(keyType.rawValue), keyType.name)
        }
        XCTAssertFalse(KeychainSigner.refusesKeyType(0xFF), "the platform-address tag is not an identity key type")
    }

    /// Rust's resolver predicate decides; it never derive-signs ML-KEM.
    func testResolverCannotDeriveSignMlKem() {
        XCTAssertFalse(KeychainSigner.resolverCanDeriveSign(keyType: KeyType.mlKem768.rawValue))
        XCTAssertFalse(KeychainSigner.resolverCanDeriveSign(keyType: KeyType.mlKem1024.rawValue))
    }

    func testUnsupportedKeyTypeErrorNamesTheMlKemType() {
        let error = KeychainSigner.Error.unsupportedKeyType(keyType: KeyType.mlKem1024.rawValue)
        XCTAssertEqual(error.errorDescription, "This wallet cannot sign with a ML-KEM-1024 key.")
    }
}
