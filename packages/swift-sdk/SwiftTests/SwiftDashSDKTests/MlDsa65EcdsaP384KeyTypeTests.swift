import DashSDKFFI
import SwiftData
import XCTest

@testable import SwiftDashSDK

/// Identity key type 11, ML-DSA-65 ECDSA P-384 (the RFC 10073 composite of
/// ML-DSA-65 and ECDSA P-384): a 2,001-byte public key (the 1,952-byte
/// ML-DSA-65 key, then the 49-byte compressed P-384 point) whose private key
/// is 80 bytes (the 32-byte ML-DSA-65 seed, then the 48-byte P-384 scalar).
/// The wallet derives such a key (in the hardened tree, under type 11), and
/// stores and shows it. `KeychainSigner` signs with it through Rust like the
/// other post-quantum signature types, a 3,405-byte signature: the resolver
/// derive-signs it at its breadcrumb (`dash_sdk_resolver_signs_identity_key_type`),
/// and its stored 80-byte private key signs it too
/// (`dash_sdk_identity_private_key_signs_key_type`, from dpp's
/// `KeyType::signs_with_private_key`).
@MainActor
final class MlDsa65EcdsaP384KeyTypeTests: XCTestCase {

    private let walletId = Data(repeating: 0xB1, count: 32)
    private let identityId = Data(repeating: 0xB2, count: 32)
    private let payload = Data(repeating: 0x07, count: 32)
    /// Data of the composite's shape that is no key's: the 1,952-byte
    /// ML-DSA-65 public key, then a compressed P-384 point (a 0x02 or 0x03
    /// prefix and the 48-byte x).
    private let compositePublicKey = Data(
        [UInt8](repeating: 0x5A, count: 1952) + [0x03] + [UInt8](repeating: 0x84, count: 48)
    )
    /// A stored private key of the composite's size: the 32-byte seed, then
    /// the 48-byte scalar.
    private let compositePrivateKey = Data(
        [UInt8](repeating: 0x41, count: 32) + [UInt8](repeating: 0x42, count: 48)
    )

    /// The 2,001-byte public key of ``compositePrivateKey``, as Rust derives
    /// it, so the signer's check that the stored private key is the key's
    /// passes.
    private func realCompositePublicKey() throws -> Data {
        let publicKey = try identityKeyData(privateKey: compositePrivateKey, keyType: .mlDsa65EcdsaP384)
        XCTAssertEqual(publicKey.count, 2001)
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
            securityLevel: SecurityLevel.master.rawValue,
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

    func testRawValueElevenIsMlDsa65EcdsaP384() {
        XCTAssertEqual(KeyType(rawValue: 11), .mlDsa65EcdsaP384)
        XCTAssertEqual(KeyType.mlDsa65EcdsaP384.rawValue, 11)
        XCTAssertEqual(KeyType.mlDsa65EcdsaP384.ffiValue, 11)
        XCTAssertEqual(KeyType(rawValue: KeyType.mlDsa65EcdsaP384.rawValue), .mlDsa65EcdsaP384)
    }

    func testMlDsa65EcdsaP384Name() {
        XCTAssertEqual(KeyType.mlDsa65EcdsaP384.name, "ML-DSA-65 ECDSA P-384")
    }

    func testMlDsa65EcdsaP384CodableRoundTripsByRawValue() throws {
        let encoded = try JSONEncoder().encode([KeyType.mlDsa65EcdsaP384])
        XCTAssertEqual(String(data: encoded, encoding: .utf8), "[11]")
        XCTAssertEqual(try JSONDecoder().decode([KeyType].self, from: encoded), [.mlDsa65EcdsaP384])
    }

    // MARK: - Persistence

    /// An identity holding an ML-DSA-65 ECDSA P-384 key stores it as one,
    /// with its 2,001-byte public key, and it reads back through the
    /// `IdentityPublicKey` projection as the same type.
    func testPersistStoresAnMlDsa65EcdsaP384KeyAsMlDsa65EcdsaP384() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [snapshot(keyId: 0, keyType: 11, publicKeyData: compositePublicKey)])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1)
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.keyTypeEnum, .mlDsa65EcdsaP384)
        XCTAssertEqual(row.securityLevelEnum, .master)
        XCTAssertEqual(row.publicKeyData, compositePublicKey)
        XCTAssertEqual(row.publicKeyData.count, 2001)
        XCTAssertEqual(row.toIdentityPublicKey()?.keyType, .mlDsa65EcdsaP384)
    }

    /// Seeds the row a build from before ML-DSA-65 ECDSA P-384 support could
    /// have written for key 0: the key type substituted with ECDSA secp256k1
    /// over the 2,001-byte `publicKeyData`, unlinked and found by its
    /// `(keyId, identityId)` pair, as the upsert's existing-row lookup finds
    /// it.
    private func seedLegacyMislabelledRow(
        in container: ModelContainer,
        publicKeyData: Data,
        privateKeyKeychainIdentifier: String? = nil
    ) throws {
        let context = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: 0,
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

    /// An ML-DSA-65 ECDSA P-384 key an older build stored as ECDSA secp256k1
    /// is relabelled on the next sync. The private key reference the older
    /// build left on the row then signs for the key in its own scheme, a
    /// 3,405-byte signature, and never as ECDSA: asked as an ECDSA key, Rust
    /// refuses the 80-byte private key, which is no secp256k1 key's.
    func testAnMlDsa65EcdsaP384KeyRelabelledFromALegacyEcdsaRowSignsOnlyAsItsOwnType() throws {
        let publicKey = try realCompositePublicKey()
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.legacy_ml_dsa_65_ecdsa_p384"
        XCTAssertNotNil(keychain.storeKeyData(compositePrivateKey, identifier: identifier))
        addTeardownBlock { keychain.deleteKeyData(identifier: identifier) }
        try seedLegacyMislabelledRow(
            in: container, publicKeyData: publicKey, privateKeyKeychainIdentifier: identifier)
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [
            snapshot(keyId: 0, keyType: KeyType.mlDsa65EcdsaP384.rawValue, publicKeyData: publicKey),
        ])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1, "the existing row is repaired, not duplicated")
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.keyTypeEnum, .mlDsa65EcdsaP384)
        XCTAssertEqual(row.purposeEnum, .authentication)
        XCTAssertEqual(row.securityLevelEnum, .master)

        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let composite = KeyType.mlDsa65EcdsaP384.rawValue
        XCTAssertTrue(signer.canSign(publicKey: publicKey, keyType: composite))
        XCTAssertEqual(
            try signer.signOnDemand(publicKey: publicKey, keyType: composite, data: payload).get().count,
            3405
        )
        let ecdsa = KeyType.ecdsaSecp256k1.rawValue
        assertStoredPrivateKeyUnusable(
            signer.signOnDemand(publicKey: publicKey, keyType: ecdsa, data: payload),
            keyType: ecdsa
        )
    }

    // MARK: - Signer

    /// A signer over a stored row of `keyType` (ML-DSA-65 ECDSA P-384 unless
    /// a test asks for another) holding `publicKeyData`, whose private key in
    /// the Keychain is the 80-byte ``compositePrivateKey``. The row has no
    /// derivation breadcrumb, so only the stored private key can sign.
    private func signerWithStoredCompositeKey(
        keyType: KeyType = .mlDsa65EcdsaP384,
        publicKeyData: Data
    ) throws -> KeychainSigner {
        let container = try DashModelContainer.createInMemory()
        let seed = ModelContext(container)
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.ml_dsa_65_ecdsa_p384"
        XCTAssertNotNil(keychain.storeKeyData(compositePrivateKey, identifier: identifier))
        addTeardownBlock { keychain.deleteKeyData(identifier: identifier) }
        let row = PersistentPublicKey(
            keyId: 0,
            purpose: .authentication,
            securityLevel: .master,
            keyType: keyType,
            publicKeyData: publicKeyData,
            identityId: identityId.toBase58String()
        )
        row.privateKeyKeychainIdentifier = identifier
        seed.insert(row)
        try seed.save()

        return KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
    }

    /// Rust signs an ML-DSA-65 ECDSA P-384 key from its stored 80-byte
    /// private key (the ML-DSA-65 seed, then the P-384 scalar), so the key is
    /// reported signable and signed in its own scheme: a 3,405-byte
    /// signature.
    func testSignerSignsAnMlDsa65EcdsaP384KeyWithItsStoredPrivateKey() throws {
        XCTAssertTrue(
            IdentityPrivateKeySigner.signsKeyType(KeyType.mlDsa65EcdsaP384.rawValue),
            "Rust's predicate decides, and it signs ML-DSA-65 ECDSA P-384"
        )
        let publicKey = try realCompositePublicKey()
        let signer = try signerWithStoredCompositeKey(publicKeyData: publicKey)

        XCTAssertTrue(signer.canSign(publicKey: publicKey, keyType: KeyType.mlDsa65EcdsaP384.rawValue))

        let signature = try signer.signOnDemand(
            publicKey: publicKey,
            keyType: KeyType.mlDsa65EcdsaP384.rawValue,
            data: payload
        ).get()
        XCTAssertEqual(signature.count, 3405)
    }

    // MARK: - The hashed form (key type 14)

    func testRawValueFourteenIsMlDsa65EcdsaP384Hash256() throws {
        let hashed = KeyType.mlDsa65EcdsaP384Hash256
        XCTAssertEqual(KeyType(rawValue: 14), hashed)
        XCTAssertEqual(hashed.rawValue, 14)
        XCTAssertEqual(hashed.ffiValue, 14)
        XCTAssertEqual(hashed.name, "ML-DSA-65 ECDSA P-384 Hash256")
        let encoded = try JSONEncoder().encode([hashed])
        XCTAssertEqual(String(data: encoded, encoding: .utf8), "[14]")
        XCTAssertEqual(try JSONDecoder().decode([KeyType].self, from: encoded), [hashed])
        // The next number names no key type yet.
        XCTAssertNil(KeyType(rawValue: 15))
    }

    /// An identity holding the hashed form stores its 32 bytes as that type.
    func testPersistStoresAnMlDsa65EcdsaP384Hash256KeyAsItsOwnType() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        let data = Data(repeating: 0x9C, count: 32)

        persist(handler, [snapshot(keyId: 0, keyType: 14, publicKeyData: data)])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1)
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.keyTypeEnum, .mlDsa65EcdsaP384Hash256)
        XCTAssertEqual(row.publicKeyData, data)
        XCTAssertEqual(row.toIdentityPublicKey()?.keyType, .mlDsa65EcdsaP384Hash256)
    }

    /// Rust signs the hashed form from the stored 80-byte private key of the
    /// composite: the 2,001-byte public key in front of the 3,405-byte
    /// signature. The wallet derives keys of the type too, in the type's own
    /// branch.
    func testSignerSignsAnMlDsa65EcdsaP384Hash256KeyWithItsStoredPrivateKey() throws {
        let hashed = KeyType.mlDsa65EcdsaP384Hash256
        XCTAssertTrue(IdentityPrivateKeySigner.signsKeyType(hashed.rawValue))
        XCTAssertTrue(KeychainSigner.resolverCanDeriveSign(keyType: hashed.rawValue))
        XCTAssertEqual(
            try KeyDerivation.identityKeyDerivationPath(
                network: .testnet, keyType: hashed.rawValue, identityIndex: 0, keyIndex: 0),
            "m/9'/1'/5'/0'/14'/0'/0'")
        let derived = try ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId)
            .deriveIdentityAuthKeyAtSlot(
                identityIndex: 0, keyId: 0, keyType: hashed, network: .testnet, storage: FixedMnemonicStorage())
        XCTAssertEqual(derived.publicKeyData.count, 32)

        let publicKey = try identityKeyData(privateKey: compositePrivateKey, keyType: hashed)
        XCTAssertEqual(publicKey.count, 32)
        let signer = try signerWithStoredCompositeKey(keyType: hashed, publicKeyData: publicKey)
        XCTAssertTrue(signer.canSign(publicKey: publicKey, keyType: hashed.rawValue))
        let signature = try signer.signOnDemand(
            publicKey: publicKey, keyType: hashed.rawValue, data: payload).get()
        XCTAssertEqual(signature.count, 5406)
        XCTAssertEqual(signature.prefix(2001), try realCompositePublicKey())
    }

    /// The legacy `canSign(identityPublicKey:)` asks with ECDSA secp256k1; a
    /// stored ML-DSA-65 ECDSA P-384 row is a key Rust signs with a stored
    /// private key, so it preflights as signable, but asked to sign as ECDSA
    /// Rust refuses the 80-byte private key and no ECDSA signature is made
    /// from it.
    func testSignerNeverSignsAStoredMlDsa65EcdsaP384KeyAsAnEcdsaKey() throws {
        let publicKey = try realCompositePublicKey()
        let signer = try signerWithStoredCompositeKey(publicKeyData: publicKey)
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

    /// A stored ML-DSA-65 ECDSA P-384 row whose breadcrumb is the key's own
    /// slot (the path Rust formats for type 11, with the key the wallet
    /// derives there) yields that breadcrumb for a request of its own type
    /// only: a request of another type finds the row stored as type 11. Rust's
    /// resolver derive-signs the type, so it signs there with no private key
    /// stored: a 3,405-byte signature.
    func testMlDsa65EcdsaP384RowYieldsABreadcrumbForItsOwnTypeOnlyAndTheResolverSignsThere() throws {
        let composite = KeyType.mlDsa65EcdsaP384.rawValue
        let storage = FixedMnemonicStorage()
        let key = try ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId).deriveIdentityAuthKeyAtSlot(
            identityIndex: 0, keyId: 0, keyType: .mlDsa65EcdsaP384, network: .testnet, storage: storage)
        XCTAssertEqual(key.publicKeyData.count, 2001)
        XCTAssertEqual(
            key.derivationPath,
            try KeyDerivation.identityKeyDerivationPath(
                network: .testnet, keyType: composite, identityIndex: 0, keyIndex: 0)
        )

        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: 0,
            purpose: .authentication,
            securityLevel: .master,
            keyType: .mlDsa65EcdsaP384,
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
            signer.resolveIdentityKeyContext(publicKey: key.publicKeyData, keyType: composite),
            .breadcrumb(walletId: walletId, derivationPath: key.derivationPath)
        )
        XCTAssertEqual(
            signer.resolveIdentityKeyContext(
                publicKey: key.publicKeyData, keyType: KeyType.ecdsaSecp256k1.rawValue),
            .keyTypeDiffers(storedKeyType: composite)
        )
        let result = signer.signIdentityKeyOnDemand(publicKey: key.publicKeyData, keyType: composite, data: payload)
        guard case .success(let signature)? = result else {
            return XCTFail("expected the resolver to sign at the breadcrumb, got \(String(describing: result))")
        }
        XCTAssertEqual(signature.count, 3405)
    }

    /// Rust's resolver predicate decides; it derive-signs ML-DSA-65 ECDSA
    /// P-384 keys, which the wallet derives in the hardened tree.
    func testResolverDeriveSignsMlDsa65EcdsaP384() {
        XCTAssertTrue(KeychainSigner.resolverCanDeriveSign(keyType: KeyType.mlDsa65EcdsaP384.rawValue))
    }
}
