import SwiftData
import XCTest

@testable import SwiftDashSDK

/// Identity key type 8, SLH-DSA-SHA2-128s (FIPS 205, hash-based): a 32-byte
/// public key whose private key is a 32-byte seed. The wallet derives such a
/// key in the hardened tree and signs for it through the mnemonic resolver at
/// its breadcrumb; it also stores and shows it, and signs with a stored seed
/// through Rust in the SLH-DSA-SHA2-128s scheme. A key type byte this SDK does
/// not know must never be stored under a substitute type.
@MainActor
final class SlhDsaSha2128sKeyTypeTests: XCTestCase {

    private let walletId = Data(repeating: 0xE1, count: 32)
    private let identityId = Data(repeating: 0xE2, count: 32)
    private let slhDsaPublicKey = Data(repeating: 0x8A, count: 32)
    private let ecdsaPublicKey = Data(repeating: 0x02, count: 33)
    /// A key type byte no pull request assigns: 6, 7, 9, 10, 11, 12 and 13
    /// are taken by other key types, so the test must not borrow them.
    private let unknownKeyType: UInt8 = 200
    /// The seed the signer tests store as the private key.
    private let storedSeed = Data(repeating: 0x42, count: 32)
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

    func testRawValueEightIsSlhDsaSha2128s() {
        XCTAssertEqual(KeyType(rawValue: 8), .slhDsaSha2128s)
        XCTAssertEqual(KeyType.slhDsaSha2128s.rawValue, 8)
        XCTAssertEqual(KeyType.slhDsaSha2128s.ffiValue, 8)
    }

    func testSlhDsaSha2128sName() {
        XCTAssertEqual(KeyType.slhDsaSha2128s.name, "SLH-DSA-SHA2-128s")
    }

    func testSlhDsaSha2128sCodableRoundTripsByRawValue() throws {
        let encoded = try JSONEncoder().encode([KeyType.slhDsaSha2128s])
        XCTAssertEqual(String(data: encoded, encoding: .utf8), "[8]")
        XCTAssertEqual(try JSONDecoder().decode([KeyType].self, from: encoded), [.slhDsaSha2128s])
    }

    // MARK: - Persistence

    /// An identity holding an SLH-DSA-SHA2-128s key stores it as one, with
    /// its full public key, and it reads back through the
    /// `IdentityPublicKey` projection as the same type.
    func testPersistStoresAnSlhDsaSha2128sKeyAsSlhDsaSha2128s() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [snapshot(keyId: 2, keyType: 8, publicKeyData: slhDsaPublicKey)])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1)
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.keyTypeEnum, .slhDsaSha2128s)
        XCTAssertEqual(row.publicKeyData, slhDsaPublicKey)
        XCTAssertEqual(row.toIdentityPublicKey()?.keyType, .slhDsaSha2128s)
    }

    /// A key type byte this SDK does not know is left out, not stored as
    /// ECDSA secp256k1, and does not fail the round: a sibling key in the
    /// same round still lands.
    func testPersistSkipsAnUnknownKeyTypeInsteadOfStoringItAsEcdsa() throws {
        let container = try DashModelContainer.createInMemory()
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        XCTAssertNil(KeyType(rawValue: unknownKeyType), "the test needs a byte the enum does not know")

        persist(handler, [
            snapshot(keyId: 1, keyType: unknownKeyType, publicKeyData: slhDsaPublicKey),
            snapshot(keyId: 2, keyType: KeyType.ecdsaSecp256k1.rawValue, publicKeyData: ecdsaPublicKey),
        ])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1, "only the known key is stored")
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.keyId, 2)
        XCTAssertEqual(row.keyTypeEnum, .ecdsaSecp256k1)
        XCTAssertEqual(row.publicKeyData, ecdsaPublicKey)
    }

    /// Seeds the row a build from before SLH-DSA-SHA2-128s support could
    /// have written for key 2: the key type substituted with ECDSA
    /// secp256k1 over the 32-byte public key, unlinked and found by its
    /// `(keyId, identityId)` pair, as the upsert's existing-row lookup finds
    /// it. The purpose and security level differ from what the snapshot
    /// carries, so the test also sees those columns follow Rust.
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
            publicKeyData: publicKeyData ?? slhDsaPublicKey,
            identityId: identityId.toBase58String()
        )
        row.privateKeyKeychainIdentifier = privateKeyKeychainIdentifier
        context.insert(row)
        try context.save()
    }

    /// An SLH-DSA-SHA2-128s key an older build stored as ECDSA secp256k1 is
    /// relabelled on the next sync, in place: one row, now reading as
    /// SLH-DSA-SHA2-128s with the purpose and security level Rust sends.
    func testPersistRelabelsAnSlhDsaSha2128sKeyAnOlderBuildStoredAsEcdsa() throws {
        let container = try DashModelContainer.createInMemory()
        try seedLegacyMislabelledRow(in: container)
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [
            snapshot(keyId: 2, keyType: KeyType.slhDsaSha2128s.rawValue, publicKeyData: slhDsaPublicKey),
        ])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1, "the existing row is repaired, not duplicated")
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.keyTypeEnum, .slhDsaSha2128s)
        XCTAssertEqual(row.purposeEnum, .authentication)
        XCTAssertEqual(row.securityLevelEnum, .high)
        XCTAssertEqual(row.toIdentityPublicKey()?.keyType, .slhDsaSha2128s)
    }

    /// Once relabelled, the signer signs the key in its own scheme with the
    /// seed the older build stored, and never signs that seed as an ECDSA
    /// key: Rust refuses it, so the request completes as key unavailable.
    func testSignerSignsAnSlhDsaSha2128sKeyRelabelledFromALegacyEcdsaRowOnlyAsSlhDsaSha2128s() throws {
        let publicKey = try identityKeyData(privateKey: storedSeed, keyType: .slhDsaSha2128s)
        XCTAssertEqual(publicKey.count, 32)
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.legacy_slhdsa"
        XCTAssertNotNil(keychain.storeKeyData(storedSeed, identifier: identifier))
        addTeardownBlock { keychain.deleteKeyData(identifier: identifier) }
        try seedLegacyMislabelledRow(
            in: container,
            publicKeyData: publicKey,
            privateKeyKeychainIdentifier: identifier
        )
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        persist(handler, [
            snapshot(keyId: 2, keyType: KeyType.slhDsaSha2128s.rawValue, publicKeyData: publicKey),
        ])

        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let signature = try signer.signOnDemand(
            publicKey: publicKey,
            keyType: KeyType.slhDsaSha2128s.rawValue,
            data: payload
        ).get()
        XCTAssertEqual(signature.count, 7856)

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
        XCTAssertNil(KeyType(rawValue: unknownKeyType), "the test needs a byte the enum does not know")

        persist(handler, [snapshot(keyId: 2, keyType: unknownKeyType, publicKeyData: slhDsaPublicKey)])

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        XCTAssertEqual(rows.count, 1)
        let row = try XCTUnwrap(rows.first)
        XCTAssertEqual(row.keyType, String(unknownKeyType))
        XCTAssertNil(row.keyTypeEnum)
        XCTAssertNil(row.toIdentityPublicKey())
    }

    // MARK: - Signer

    /// A signer over a stored row of `keyType` (SLH-DSA-SHA2-128s unless a
    /// test asks for another) holding `publicKeyData`, whose private key in
    /// the Keychain is ``storedSeed``. `breadcrumb` also gives the row a
    /// wallet id and derivation path, the inputs the derive-sign resolver
    /// would use.
    private func signerWithStoredSlhDsaSha2128sSeed(
        keyType: KeyType = .slhDsaSha2128s,
        publicKeyData: Data? = nil,
        breadcrumb: Bool = false
    ) throws -> KeychainSigner {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.slhdsa"
        XCTAssertNotNil(keychain.storeKeyData(storedSeed, identifier: identifier))
        addTeardownBlock { keychain.deleteKeyData(identifier: identifier) }
        let row = PersistentPublicKey(
            keyId: 2,
            purpose: .authentication,
            securityLevel: .high,
            keyType: keyType,
            publicKeyData: publicKeyData ?? slhDsaPublicKey,
            identityId: identityId.toBase58String()
        )
        row.privateKeyKeychainIdentifier = identifier
        if breadcrumb {
            row.walletId = walletId
            row.identityDerivationPath = "m/9'/1'/5'/0'/0'/0'/2'"
        }
        context.insert(row)
        try context.save()

        return KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
    }

    /// An SLH-DSA-SHA2-128s key whose seed is stored is reported signable and
    /// signed through Rust in its own scheme: a 7,856-byte signature.
    func testSignerSignsAnSlhDsaSha2128sKeyWithItsStoredSeed() throws {
        let publicKey = try identityKeyData(privateKey: storedSeed, keyType: .slhDsaSha2128s)
        let signer = try signerWithStoredSlhDsaSha2128sSeed(publicKeyData: publicKey)

        XCTAssertTrue(signer.canSign(publicKey: publicKey, keyType: KeyType.slhDsaSha2128s.rawValue))

        let signature = try signer.signOnDemand(
            publicKey: publicKey,
            keyType: KeyType.slhDsaSha2128s.rawValue,
            data: payload
        ).get()
        XCTAssertEqual(signature.count, 7856)
    }

    /// The legacy `canSign(identityPublicKey:)` asks with ECDSA secp256k1; a
    /// stored SLH-DSA-SHA2-128s row is a key Rust signs with a stored private
    /// key, so it preflights as signable, but asked to sign as ECDSA Rust
    /// refuses the seed and no ECDSA signature is made from it.
    func testSignerNeverSignsAStoredSlhDsaSha2128sSeedAsAnEcdsaKey() throws {
        let publicKey = try identityKeyData(privateKey: storedSeed, keyType: .slhDsaSha2128s)
        let signer = try signerWithStoredSlhDsaSha2128sSeed(publicKeyData: publicKey)

        XCTAssertTrue(signer.canSign(identityPublicKey: publicKey))
        assertStoredPrivateKeyUnusable(
            signer.signOnDemand(publicKey: publicKey, keyType: ecdsa, data: payload),
            keyType: ecdsa
        )
    }

    /// A stored SLH-DSA-SHA2-128s row with a breadcrumb gets its derive-sign
    /// context (the resolver signs for SLH-DSA-SHA2-128s keys), but its path
    /// here is the ECDSA path at the slot, which is no SLH-DSA key's path:
    /// Rust answers `NotFound` before reading any mnemonic, and the signer
    /// falls back to the stored seed, signing in the key's own scheme.
    func testSlhDsaSha2128sRowWithAnotherTypesPathSignsWithItsStoredSeed() throws {
        let publicKey = try identityKeyData(privateKey: storedSeed, keyType: .slhDsaSha2128s)
        let signer = try signerWithStoredSlhDsaSha2128sSeed(publicKeyData: publicKey, breadcrumb: true)

        XCTAssertEqual(
            signer.resolveIdentityKeyContext(publicKey: publicKey, keyType: KeyType.slhDsaSha2128s.rawValue),
            .breadcrumb(walletId: walletId, derivationPath: "m/9'/1'/5'/0'/0'/0'/2'")
        )
        let resolverResult = signer.signIdentityKeyOnDemand(
            publicKey: publicKey,
            keyType: KeyType.slhDsaSha2128s.rawValue,
            data: payload
        )
        guard case .failure(.derivedKeyNotTheKey(let keyType, _))? = resolverResult else {
            return XCTFail("expected derivedKeyNotTheKey, got \(String(describing: resolverResult))")
        }
        XCTAssertEqual(keyType, KeyType.slhDsaSha2128s.rawValue)
        let signature = try signer.signOnDemand(
            publicKey: publicKey,
            keyType: KeyType.slhDsaSha2128s.rawValue,
            data: payload
        ).get()
        XCTAssertEqual(signature.count, 7856)

        // The same row stored as ECDSA secp256k1 serves an ECDSA request
        // with the same breadcrumb, and refuses an SLH-DSA-SHA2-128s one.
        let ecdsaSigner = try signerWithStoredSlhDsaSha2128sSeed(keyType: .ecdsaSecp256k1, breadcrumb: true)
        XCTAssertEqual(
            ecdsaSigner.resolveIdentityKeyContext(publicKey: slhDsaPublicKey, keyType: ecdsa),
            .breadcrumb(walletId: walletId, derivationPath: "m/9'/1'/5'/0'/0'/0'/2'")
        )
        XCTAssertEqual(
            ecdsaSigner.resolveIdentityKeyContext(
                publicKey: slhDsaPublicKey,
                keyType: KeyType.slhDsaSha2128s.rawValue
            ),
            .keyTypeDiffers(storedKeyType: ecdsa)
        )
    }

    /// Rust decides which identity key types a stored private key signs. A
    /// stored row of any other type (BLS, BIP13 script hash, EdDSA, ML-KEM,
    /// ML-KEM-768 ECDH P-384) is neither reported signable nor
    /// signed, whichever type the request names; a stored row of a type Rust
    /// signs (ECDSA P-384, ML-DSA-65 ECDSA P-384 and its hashed form among
    /// them) preflights as signable. A byte that names no key type is refused, and the platform-address tag
    /// is not taken for an identity key type: it reaches the platform-address
    /// branch.
    func testSignerRefusesStoredKeysOfExactlyTheTypesRustDoesNotSign() throws {
        let refused: [KeyType] = [
            .bls12_381, .bip13ScriptHash, .eddsa25519Hash160, .mlKem768, .mlKem1024,
            .mlKem768EcdhP384,
        ]
        let signed: [KeyType] = [
            .ecdsaSecp256k1, .ecdsaHash160, .mlDsa65, .slhDsaSha2128s, .mlDsa65Hash256, .mlDsa44,
            .ecdsaP384, .mlDsa65EcdsaP384, .mlDsa65EcdsaP384Hash256,
        ]
        XCTAssertEqual(Set(refused + signed), Set(KeyType.allCases), "every key type is placed")

        for keyType in refused {
            let signer = try signerWithStoredSlhDsaSha2128sSeed(keyType: keyType)
            XCTAssertFalse(signer.canSign(publicKey: slhDsaPublicKey, keyType: keyType.rawValue), keyType.name)
            XCTAssertFalse(signer.canSign(identityPublicKey: slhDsaPublicKey), keyType.name)
            for requested in [keyType.rawValue, ecdsa] {
                let result = signer.signOnDemand(publicKey: slhDsaPublicKey, keyType: requested, data: payload)
                guard case .failure(.unsupportedKeyType(let refusedKeyType)) = result else {
                    XCTFail("expected unsupportedKeyType for \(keyType.name), got \(result)")
                    continue
                }
                XCTAssertEqual(refusedKeyType, keyType.rawValue, "the error names the stored row's type")
            }
        }
        for keyType in signed {
            let signer = try signerWithStoredSlhDsaSha2128sSeed(keyType: keyType)
            XCTAssertTrue(signer.canSign(publicKey: slhDsaPublicKey, keyType: keyType.rawValue), keyType.name)
        }

        let signer = try signerWithStoredSlhDsaSha2128sSeed()
        XCTAssertFalse(signer.canSign(publicKey: slhDsaPublicKey, keyType: unknownKeyType))
        let unknown = signer.signOnDemand(publicKey: slhDsaPublicKey, keyType: unknownKeyType, data: payload)
        guard case .failure(.unsupportedKeyType(let refusedKeyType)) = unknown else {
            return XCTFail("expected unsupportedKeyType for a byte that names no key type, got \(unknown)")
        }
        XCTAssertEqual(refusedKeyType, unknownKeyType)

        let platformAddressTag: UInt8 = 0xFF
        let addressHash = Data(repeating: 0x8A, count: 20)
        let address = signer.signOnDemand(publicKey: addressHash, keyType: platformAddressTag, data: payload)
        guard case .failure(.platformAddressNotFound) = address else {
            return XCTFail("expected the platform-address branch, got \(address)")
        }
    }

    /// Rust's resolver predicate decides; it derive-signs SLH-DSA-SHA2-128s
    /// keys, which the wallet derives in the hardened tree.
    func testResolverDeriveSignsSlhDsaSha2128s() {
        XCTAssertTrue(KeychainSigner.resolverCanDeriveSign(keyType: KeyType.slhDsaSha2128s.rawValue))
    }

    func testStoredPrivateKeyUnusableErrorNamesTheSlhDsaSha2128sType() {
        let error = KeychainSigner.Error.storedPrivateKeyUnusable(
            keyType: KeyType.slhDsaSha2128s.rawValue,
            message: "not the key's private key"
        )
        XCTAssertEqual(
            error.errorDescription,
            "The private key stored for this SLH-DSA-SHA2-128s key cannot sign for it: not the key's private key"
        )
    }
}
