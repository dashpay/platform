import SwiftData
import XCTest

@testable import SwiftDashSDK

/// Identity key type 10, ECDSA P-384 (ECDSA on NIST P-384 with SHA-384): a
/// 49-byte compressed public key whose private key is the 48-byte scalar.
/// The wallet derives such a key (in the P-384 tree), and stores and shows
/// it, but does not sign with it: Rust does not sign it from a stored or a
/// derived private key (`dash_sdk_identity_private_key_signs_key_type` and
/// `dash_sdk_resolver_signs_identity_key_type`, from dpp's
/// `KeyType::signs_with_private_key`), so `KeychainSigner` refuses it.
@MainActor
final class EcdsaP384KeyTypeTests: XCTestCase {

    private let walletId = Data(repeating: 0xF1, count: 32)
    private let identityId = Data(repeating: 0xF2, count: 32)
    /// A compressed P-384 point: a 0x02 or 0x03 prefix and the 48-byte x.
    private let p384PublicKey = Data([0x03] + [UInt8](repeating: 0x84, count: 48))
    /// A stored private key of the P-384 scalar's size.
    private let p384PrivateKey = Data(repeating: 0x42, count: 48)

    private func snapshot(
        keyId: UInt32,
        keyType: UInt8,
        publicKeyData: Data
    ) -> PlatformWalletPersistenceHandler.IdentityKeyEntrySnapshot {
        .init(
            identityId: identityId,
            keyId: keyId,
            purpose: KeyPurpose.authentication.rawValue,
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

    func testRawValueTenIsEcdsaP384() {
        XCTAssertEqual(KeyType(rawValue: 10), .ecdsaP384)
        XCTAssertEqual(KeyType.ecdsaP384.rawValue, 10)
        XCTAssertEqual(KeyType.ecdsaP384.ffiValue, 10)
        XCTAssertEqual(KeyType(rawValue: KeyType.ecdsaP384.rawValue), .ecdsaP384)
    }

    func testEcdsaP384Name() {
        XCTAssertEqual(KeyType.ecdsaP384.name, "ECDSA P-384")
    }

    func testEcdsaP384CodableRoundTripsByRawValue() throws {
        let encoded = try JSONEncoder().encode([KeyType.ecdsaP384])
        XCTAssertEqual(String(data: encoded, encoding: .utf8), "[10]")
        XCTAssertEqual(try JSONDecoder().decode([KeyType].self, from: encoded), [.ecdsaP384])
    }

    // MARK: - Persistence

    /// An identity holding an ECDSA P-384 key stores it as one, with its
    /// 49-byte public key, and it reads back through the `IdentityPublicKey`
    /// projection as the same type.
    func testPersistStoresAnEcdsaP384KeyAsEcdsaP384() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [snapshot(keyId: 2, keyType: 10, publicKeyData: p384PublicKey)])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1)
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.keyTypeEnum, .ecdsaP384)
        XCTAssertEqual(row.publicKeyData, p384PublicKey)
        XCTAssertEqual(row.toIdentityPublicKey()?.keyType, .ecdsaP384)
    }

    /// Seeds the row a build from before ECDSA P-384 support could have
    /// written for key 2: the key type substituted with ECDSA secp256k1 over
    /// the 49-byte public key, unlinked and found by its
    /// `(keyId, identityId)` pair, as the upsert's existing-row lookup finds
    /// it.
    private func seedLegacyMislabelledRow(
        in container: ModelContainer,
        privateKeyKeychainIdentifier: String? = nil
    ) throws {
        let context = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: 2,
            purpose: .transfer,
            securityLevel: .critical,
            keyType: .ecdsaSecp256k1,
            publicKeyData: p384PublicKey,
            identityId: identityId.toBase58String()
        )
        row.privateKeyKeychainIdentifier = privateKeyKeychainIdentifier
        context.insert(row)
        try context.save()
    }

    /// An ECDSA P-384 key an older build stored as ECDSA secp256k1 is
    /// relabelled on the next sync, and the signer then refuses it even
    /// though the older build left a private key reference on the row.
    func testSignerRefusesAnEcdsaP384KeyRelabelledFromALegacyEcdsaRow() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.legacy_ecdsa_p384"
        XCTAssertNotNil(keychain.storeKeyData(p384PrivateKey, identifier: identifier))
        addTeardownBlock { keychain.deleteKeyData(identifier: identifier) }
        try seedLegacyMislabelledRow(in: container, privateKeyKeychainIdentifier: identifier)
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [
            snapshot(keyId: 2, keyType: KeyType.ecdsaP384.rawValue, publicKeyData: p384PublicKey),
        ])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1, "the existing row is repaired, not duplicated")
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.keyTypeEnum, .ecdsaP384)
        XCTAssertEqual(row.purposeEnum, .authentication)
        XCTAssertEqual(row.securityLevelEnum, .medium)

        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let ecdsa = KeyType.ecdsaSecp256k1.rawValue
        XCTAssertFalse(signer.canSign(publicKey: p384PublicKey, keyType: ecdsa))
        let result = signer.signOnDemand(
            publicKey: p384PublicKey,
            keyType: ecdsa,
            data: Data(repeating: 0x07, count: 32)
        )
        guard case .failure(.unsupportedKeyType(let keyType)) = result else {
            return XCTFail("expected unsupportedKeyType, got \(result)")
        }
        XCTAssertEqual(keyType, KeyType.ecdsaP384.rawValue)
    }

    // MARK: - Signer

    /// A signer over a stored row of `keyType` (ECDSA P-384 unless a test
    /// asks for another) whose 48-byte private key is in the Keychain.
    /// `breadcrumb` also gives the row a wallet id and derivation path, the
    /// inputs the derive-sign resolver would use.
    private func signerWithStoredEcdsaP384Key(
        keyType: KeyType = .ecdsaP384,
        breadcrumb: Bool = false
    ) throws -> KeychainSigner {
        let container = try DashModelContainer.createInMemory()
        let seed = ModelContext(container)
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.ecdsa_p384"
        XCTAssertNotNil(keychain.storeKeyData(p384PrivateKey, identifier: identifier))
        addTeardownBlock { keychain.deleteKeyData(identifier: identifier) }
        let row = PersistentPublicKey(
            keyId: 2,
            purpose: .authentication,
            securityLevel: .medium,
            keyType: keyType,
            publicKeyData: p384PublicKey,
            identityId: identityId.toBase58String()
        )
        row.privateKeyKeychainIdentifier = identifier
        if breadcrumb {
            row.walletId = walletId
            row.identityDerivationPath = "m/9'/1'/5'/0'/0'/0'/2'"
        }
        seed.insert(row)
        try seed.save()

        return KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
    }

    /// Rust does not sign an ECDSA P-384 key from a stored private key, so
    /// the key is neither reported signable nor signed, even when its private
    /// key is stored.
    func testSignerRefusesAnEcdsaP384KeyEvenWithAStoredPrivateKey() throws {
        XCTAssertFalse(
            IdentityPrivateKeySigner.signsKeyType(KeyType.ecdsaP384.rawValue),
            "Rust's predicate decides, and it does not sign ECDSA P-384"
        )
        let signer = try signerWithStoredEcdsaP384Key()

        XCTAssertFalse(
            signer.canSign(publicKey: p384PublicKey, keyType: KeyType.ecdsaP384.rawValue),
            "an ECDSA P-384 key must not preflight as signable"
        )

        let result = signer.signOnDemand(
            publicKey: p384PublicKey,
            keyType: KeyType.ecdsaP384.rawValue,
            data: Data(repeating: 0x07, count: 32)
        )
        guard case .failure(.unsupportedKeyType(let keyType)) = result else {
            return XCTFail("expected unsupportedKeyType, got \(result)")
        }
        XCTAssertEqual(keyType, KeyType.ecdsaP384.rawValue)
    }

    /// The refusal follows the stored row's type, not the key type byte the
    /// caller passes, and the error names the row's real type.
    func testSignerRefusesAStoredEcdsaP384KeyAskedForAsEcdsa() throws {
        let signer = try signerWithStoredEcdsaP384Key()
        let ecdsa = KeyType.ecdsaSecp256k1.rawValue

        XCTAssertFalse(
            signer.canSign(identityPublicKey: p384PublicKey),
            "the legacy preflight must agree with the sign path"
        )
        XCTAssertFalse(
            signer.canSign(publicKey: p384PublicKey, keyType: ecdsa),
            "the stored row's type decides, not the byte passed"
        )

        let result = signer.signOnDemand(
            publicKey: p384PublicKey,
            keyType: ecdsa,
            data: Data(repeating: 0x07, count: 32)
        )
        guard case .failure(.unsupportedKeyType(let keyType)) = result else {
            return XCTFail("expected unsupportedKeyType, got \(result)")
        }
        XCTAssertEqual(keyType, KeyType.ecdsaP384.rawValue, "the error names the key's real type")
    }

    /// A stored ECDSA P-384 row gets no derive-sign breadcrumb even when it
    /// carries a wallet id and derivation path: Rust's resolver predicate
    /// does not derive-sign ECDSA P-384, so the key falls through to the
    /// stored-key lookup, which refuses it on Rust's predicate.
    func testEcdsaP384RowYieldsNoDeriveSignBreadcrumb() throws {
        let signer = try signerWithStoredEcdsaP384Key(breadcrumb: true)

        // No breadcrumb for a request of the row's own type, nor of another.
        for requested in [KeyType.ecdsaP384, .ecdsaSecp256k1] {
            XCTAssertNil(
                signer.resolveIdentityKeyContext(publicKey: p384PublicKey, keyType: requested.rawValue),
                requested.name
            )
        }

        // Control: the same row stored as ECDSA secp256k1 does get its
        // breadcrumb, so the nil above comes from the key type alone.
        let ecdsaSigner = try signerWithStoredEcdsaP384Key(keyType: .ecdsaSecp256k1, breadcrumb: true)
        XCTAssertEqual(
            ecdsaSigner.resolveIdentityKeyContext(
                publicKey: p384PublicKey, keyType: KeyType.ecdsaSecp256k1.rawValue),
            .breadcrumb(walletId: walletId, derivationPath: "m/9'/1'/5'/0'/0'/0'/2'")
        )
    }

    /// Rust's resolver predicate decides; it never derive-signs ECDSA P-384.
    func testResolverCannotDeriveSignEcdsaP384() {
        XCTAssertFalse(KeychainSigner.resolverCanDeriveSign(keyType: KeyType.ecdsaP384.rawValue))
    }
}
