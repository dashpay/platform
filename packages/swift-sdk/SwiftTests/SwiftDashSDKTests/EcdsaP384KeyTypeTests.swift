import DashSDKFFI
import SwiftData
import XCTest

@testable import SwiftDashSDK

/// Identity key type 10, ECDSA P-384 (ECDSA on NIST P-384 with SHA-384): a
/// 49-byte compressed public key whose private key is the 48-byte scalar.
/// The wallet derives such a key (in the P-384 tree), and stores and shows
/// it. `KeychainSigner` signs with it through Rust, a 96-byte signature: the
/// resolver derive-signs it at its breadcrumb
/// (`dash_sdk_resolver_signs_identity_key_type`), and its stored 48-byte
/// scalar signs it too (`dash_sdk_identity_private_key_signs_key_type`, from
/// dpp's `KeyType::signs_with_private_key`). The key that signs an
/// identity's key exchanges is of this type.
@MainActor
final class EcdsaP384KeyTypeTests: XCTestCase {

    private let walletId = Data(repeating: 0xF1, count: 32)
    private let identityId = Data(repeating: 0xF2, count: 32)
    private let payload = Data(repeating: 0x07, count: 32)
    /// Data of a compressed P-384 point's shape that is no stored key's: a
    /// 0x02 or 0x03 prefix and the 48-byte x.
    private let p384PublicKey = Data([0x03] + [UInt8](repeating: 0x84, count: 48))
    /// A stored private key: a 48-byte P-384 scalar.
    private let p384PrivateKey = Data(repeating: 0x42, count: 48)

    /// The 49-byte public key of ``p384PrivateKey``, as Rust derives it, so
    /// the signer's check that the stored private key is the key's passes.
    private func realP384PublicKey() throws -> Data {
        let publicKey = try identityKeyData(privateKey: p384PrivateKey, keyType: .ecdsaP384)
        XCTAssertEqual(publicKey.count, 49)
        return publicKey
    }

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
    /// the 49-byte `publicKeyData`, unlinked and found by its
    /// `(keyId, identityId)` pair, as the upsert's existing-row lookup finds
    /// it.
    private func seedLegacyMislabelledRow(
        in container: ModelContainer,
        publicKeyData: Data,
        privateKeyKeychainIdentifier: String? = nil
    ) throws {
        let context = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: 2,
            purpose: .transfer,
            securityLevel: .critical,
            keyType: .ecdsaSecp256k1,
            publicKeyData: publicKeyData,
            identityId: identityId.toBase58String()
        )
        row.privateKeyKeychainIdentifier = privateKeyKeychainIdentifier
        context.insert(row)
        try context.save()
    }

    /// An ECDSA P-384 key an older build stored as ECDSA secp256k1 is
    /// relabelled on the next sync. The private key reference the older build
    /// left on the row then signs for the key in its own scheme, a 96-byte
    /// signature, and never as ECDSA secp256k1: asked as one, Rust refuses
    /// the 48-byte private key, which is no secp256k1 key's.
    func testAnEcdsaP384KeyRelabelledFromALegacyEcdsaRowSignsOnlyAsItsOwnType() throws {
        let publicKey = try realP384PublicKey()
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.legacy_ecdsa_p384"
        XCTAssertNotNil(keychain.storeKeyData(p384PrivateKey, identifier: identifier))
        addTeardownBlock { keychain.deleteKeyData(identifier: identifier) }
        try seedLegacyMislabelledRow(
            in: container, publicKeyData: publicKey, privateKeyKeychainIdentifier: identifier)
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [
            snapshot(keyId: 2, keyType: KeyType.ecdsaP384.rawValue, publicKeyData: publicKey),
        ])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1, "the existing row is repaired, not duplicated")
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.keyTypeEnum, .ecdsaP384)
        XCTAssertEqual(row.purposeEnum, .authentication)
        XCTAssertEqual(row.securityLevelEnum, .medium)

        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let p384 = KeyType.ecdsaP384.rawValue
        XCTAssertTrue(signer.canSign(publicKey: publicKey, keyType: p384))
        XCTAssertEqual(
            try signer.signOnDemand(publicKey: publicKey, keyType: p384, data: payload).get().count,
            96
        )
        let ecdsa = KeyType.ecdsaSecp256k1.rawValue
        assertStoredPrivateKeyUnusable(
            signer.signOnDemand(publicKey: publicKey, keyType: ecdsa, data: payload),
            keyType: ecdsa
        )
    }

    // MARK: - Signer

    /// A signer over a stored row of `keyType` (ECDSA P-384 unless a test
    /// asks for another) holding `publicKeyData`, whose private key in the
    /// Keychain is the 48-byte ``p384PrivateKey``. The row has no derivation
    /// breadcrumb, so only the stored private key can sign.
    private func signerWithStoredEcdsaP384Key(
        keyType: KeyType = .ecdsaP384,
        publicKeyData: Data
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
            publicKeyData: publicKeyData,
            identityId: identityId.toBase58String()
        )
        row.privateKeyKeychainIdentifier = identifier
        seed.insert(row)
        try seed.save()

        return KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
    }

    /// Rust signs an ECDSA P-384 key from its stored 48-byte scalar, so the
    /// key is reported signable and signed in its own scheme: a 96-byte
    /// signature.
    func testSignerSignsAnEcdsaP384KeyWithItsStoredPrivateKey() throws {
        XCTAssertTrue(
            IdentityPrivateKeySigner.signsKeyType(KeyType.ecdsaP384.rawValue),
            "Rust's predicate decides, and it signs ECDSA P-384"
        )
        let publicKey = try realP384PublicKey()
        let signer = try signerWithStoredEcdsaP384Key(publicKeyData: publicKey)

        XCTAssertTrue(signer.canSign(publicKey: publicKey, keyType: KeyType.ecdsaP384.rawValue))

        let signature = try signer.signOnDemand(
            publicKey: publicKey,
            keyType: KeyType.ecdsaP384.rawValue,
            data: payload
        ).get()
        XCTAssertEqual(signature.count, 96)
    }

    /// A stored private key that is not the key's does not sign: Rust checks
    /// the 48-byte scalar against the key's data first, and the request
    /// completes as key unavailable.
    func testSignerRefusesAStoredScalarThatIsNotTheEcdsaP384Keys() throws {
        let signer = try signerWithStoredEcdsaP384Key(publicKeyData: p384PublicKey)
        let p384 = KeyType.ecdsaP384.rawValue

        assertStoredPrivateKeyUnusable(
            signer.signOnDemand(publicKey: p384PublicKey, keyType: p384, data: payload),
            keyType: p384
        )
    }

    /// The legacy `canSign(identityPublicKey:)` asks with ECDSA secp256k1; a
    /// stored ECDSA P-384 row is a key Rust signs with a stored private key,
    /// so it preflights as signable, but asked to sign as ECDSA secp256k1
    /// Rust refuses the 48-byte private key and no secp256k1 signature is
    /// made from it.
    func testSignerNeverSignsAStoredEcdsaP384KeyAsAnEcdsaSecp256k1Key() throws {
        let publicKey = try realP384PublicKey()
        let signer = try signerWithStoredEcdsaP384Key(publicKeyData: publicKey)
        let ecdsa = KeyType.ecdsaSecp256k1.rawValue

        XCTAssertTrue(signer.canSign(identityPublicKey: publicKey))
        assertStoredPrivateKeyUnusable(
            signer.signOnDemand(publicKey: publicKey, keyType: ecdsa, data: payload),
            keyType: ecdsa
        )
    }

    /// Hands the resolver one recovery phrase for any wallet, in memory, so
    /// it derives through Rust without the real Keychain.
    private final class FixedMnemonicStorage: WalletStorage {
        override func retrieveMnemonicUTF8Bytes(for walletId: Data) throws -> Data {
            Data("abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about".utf8)
        }

        // The resolver reads the passphrase after the mnemonic. This wallet
        // has none, and the base read would go to the Keychain.
        override func retrievePassphraseUTF8Bytes(for walletId: Data) throws -> Data? {
            nil
        }
    }

    /// A stored ECDSA P-384 row whose breadcrumb is the key's own slot (the
    /// path Rust formats for type 10, with the key the wallet derives there)
    /// yields that breadcrumb for a request of its own type only: a request
    /// of another type finds the row stored as type 10. Rust's resolver
    /// derive-signs the type, so it signs there with no private key stored:
    /// a 96-byte signature.
    func testEcdsaP384RowYieldsABreadcrumbForItsOwnTypeOnlyAndTheResolverSignsThere() throws {
        let p384 = KeyType.ecdsaP384.rawValue
        let storage = FixedMnemonicStorage()
        let key = try ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId).deriveIdentityAuthKeyAtSlot(
            identityIndex: 0, keyId: 5, keyType: .ecdsaP384, network: .testnet, storage: storage)
        XCTAssertEqual(key.publicKeyData.count, 49)
        XCTAssertEqual(key.privateKeyData.count, 48)
        XCTAssertEqual(
            key.derivationPath,
            try KeyDerivation.identityKeyDerivationPath(
                network: .testnet, keyType: p384, identityIndex: 0, keyIndex: 5)
        )

        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: 5,
            purpose: .authentication,
            securityLevel: .medium,
            keyType: .ecdsaP384,
            publicKeyData: key.publicKeyData,
            identityId: identityId.toBase58String()
        )
        row.walletId = walletId
        row.identityDerivationPath = key.derivationPath
        context.insert(row)
        try context.save()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain, storage: storage)

        XCTAssertEqual(
            signer.resolveIdentityKeyContext(publicKey: key.publicKeyData, keyType: p384),
            .breadcrumb(walletId: walletId, derivationPath: key.derivationPath)
        )
        XCTAssertEqual(
            signer.resolveIdentityKeyContext(
                publicKey: key.publicKeyData, keyType: KeyType.ecdsaSecp256k1.rawValue),
            .keyTypeDiffers(storedKeyType: p384)
        )
        let result = signer.signIdentityKeyOnDemand(publicKey: key.publicKeyData, keyType: p384, data: payload)
        guard case .success(let signature)? = result else {
            return XCTFail("expected the resolver to sign at the breadcrumb, got \(String(describing: result))")
        }
        XCTAssertEqual(signature.count, 96)
    }

    /// Rust's resolver predicate decides; it derive-signs ECDSA P-384 keys,
    /// which the wallet derives in the P-384 tree.
    func testResolverDeriveSignsEcdsaP384() {
        XCTAssertTrue(KeychainSigner.resolverCanDeriveSign(keyType: KeyType.ecdsaP384.rawValue))
    }
}
