import SwiftData
import XCTest

@testable import SwiftDashSDK

/// Coverage for the derive-sign-destroy migration pieces that the funded UAT
/// could not exercise: the Keychain-driven breadcrumb backfill's three
/// outcomes (the `failed` count is the signal the scalar-deletion gate reads),
/// and the signer's `(walletId, derivationPath)` resolution incl. its
/// `wid.count == 32` guard.
@MainActor
final class IdentityKeyBreadcrumbTests: XCTestCase {

    private let walletId = Data(repeating: 0xAB, count: 32)

    private func makeRow(
        keyId: Int32,
        publicKeyData: Data,
        identityId: String,
        walletId: Data? = nil,
        derivationPath: String? = nil,
        keychainId: String? = nil,
        keyType: KeyType = .ecdsaSecp256k1
    ) -> PersistentPublicKey {
        let row = PersistentPublicKey(
            keyId: keyId,
            purpose: .authentication,
            securityLevel: .high,
            keyType: keyType,
            publicKeyData: publicKeyData,
            identityId: identityId
        )
        row.walletId = walletId
        row.identityDerivationPath = derivationPath
        row.privateKeyKeychainIdentifier = keychainId
        return row
    }

    private func meta(
        keyId: UInt32,
        publicKey: Data,
        identityIndex: UInt32,
        derivationPath: String,
        keyType: KeyType = .ecdsaSecp256k1
    ) -> KeychainManager.IdentityPrivateKeyMetadata {
        KeychainManager.IdentityPrivateKeyMetadata(
            identityId: "id1",
            keyId: keyId,
            walletId: walletId.toHexString(),
            identityIndex: identityIndex,
            keyIndex: keyId,
            derivationPath: derivationPath,
            publicKey: publicKey.toHexString(),
            publicKeyHash: "",
            keyType: keyType.rawValue,
            purpose: 0,
            securityLevel: 2
        )
    }

    // MARK: - Backfill outcomes (the deletion-gate signal)

    /// A metadata item whose stored path equals the canonical DIP-9 path for
    /// its indices populates the breadcrumb columns and counts as `written`.
    func testBackfillWritesBreadcrumbWhenPathIsCanonical() throws {
        let container = try DashModelContainer.createInMemory()
        let seed = ModelContext(container)
        let pubKey = Data(repeating: 0x11, count: 33)
        seed.insert(makeRow(keyId: 0, publicKeyData: pubKey, identityId: "id1",
                            keychainId: "identity_privkey.x"))
        try seed.save()

        // No PersistentWallet row → handler resolves network to .testnet, so
        // build the canonical path on .testnet to match.
        let canonical = try KeyDerivation.getIdentityAuthenticationPath(
            network: .testnet, identityIndex: 3, keyIndex: 0)

        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        let result = handler.backfillIdentityKeyBreadcrumbs(
            walletId: walletId,
            items: [meta(keyId: 0, publicKey: pubKey, identityIndex: 3, derivationPath: canonical)]
        )

        XCTAssertEqual(result.written, 1)
        XCTAssertEqual(result.failed, 0)
        XCTAssertEqual(result.skipped, 0)

        let fresh = ModelContext(container)
        let row = try XCTUnwrap(fresh.fetch(FetchDescriptor<PersistentPublicKey>()).first)
        XCTAssertEqual(row.identityDerivationPath, canonical)
        XCTAssertEqual(row.walletId, walletId)
    }

    /// A path that is NOT the canonical DIP-9 path for its indices fails the
    /// self-check: the column is left nil and the row is counted `failed` —
    /// this is exactly the count the deletion gate must read as zero.
    func testBackfillCountsFailedAndLeavesColumnNilOnPathDrift() throws {
        let container = try DashModelContainer.createInMemory()
        let seed = ModelContext(container)
        let pubKey = Data(repeating: 0x22, count: 33)
        seed.insert(makeRow(keyId: 0, publicKeyData: pubKey, identityId: "id1",
                            keychainId: "identity_privkey.x"))
        try seed.save()

        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        let result = handler.backfillIdentityKeyBreadcrumbs(
            walletId: walletId,
            items: [meta(keyId: 0, publicKey: pubKey, identityIndex: 3,
                        derivationPath: "m/9'/1'/5'/0'/0'/999'/0'")]  // not canonical for index 3
        )

        XCTAssertEqual(result.failed, 1)
        XCTAssertEqual(result.written, 0)

        let fresh = ModelContext(container)
        let row = try XCTUnwrap(fresh.fetch(FetchDescriptor<PersistentPublicKey>()).first)
        XCTAssertNil(row.identityDerivationPath, "a drifted path must not be written")
    }

    /// The self-check formats the expected path for the ROW's key type: a
    /// post-quantum row is backfilled with its hardened-tree path, and the
    /// ECDSA path at the same slot fails the check for it.
    func testBackfillChecksAPostQuantumRowAgainstItsKeyTypesPath() throws {
        let container = try DashModelContainer.createInMemory()
        let seed = ModelContext(container)
        let mlDsaKey = Data(repeating: 0x12, count: 1952)
        let slhDsaKey = Data(repeating: 0x13, count: 32)
        seed.insert(makeRow(keyId: 0, publicKeyData: mlDsaKey, identityId: "id1",
                            keychainId: "identity_privkey.a", keyType: .mlDsa65))
        seed.insert(makeRow(keyId: 1, publicKeyData: slhDsaKey, identityId: "id1",
                            keychainId: "identity_privkey.b", keyType: .slhDsaSha2128s))
        try seed.save()

        let mlDsaPath = try KeyDerivation.identityKeyDerivationPath(
            network: .testnet, keyType: KeyType.mlDsa65.rawValue, identityIndex: 3, keyIndex: 0)
        XCTAssertEqual(mlDsaPath, "m/9'/1'/5'/0'/5'/3'/0'")
        let ecdsaPath = try KeyDerivation.getIdentityAuthenticationPath(
            network: .testnet, identityIndex: 3, keyIndex: 1)

        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        let result = handler.backfillIdentityKeyBreadcrumbs(
            walletId: walletId,
            items: [
                meta(keyId: 0, publicKey: mlDsaKey, identityIndex: 3, derivationPath: mlDsaPath,
                     keyType: .mlDsa65),
                meta(keyId: 1, publicKey: slhDsaKey, identityIndex: 3, derivationPath: ecdsaPath,
                     keyType: .slhDsaSha2128s),
            ]
        )

        XCTAssertEqual(result.written, 1)
        XCTAssertEqual(result.failed, 1, "an ECDSA path is not an SLH-DSA key's path")

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        let mlDsaRow = try XCTUnwrap(rows.first { $0.publicKeyData == mlDsaKey })
        XCTAssertEqual(mlDsaRow.identityDerivationPath, mlDsaPath)
        XCTAssertEqual(mlDsaRow.walletId, walletId)
        let slhDsaRow = try XCTUnwrap(rows.first { $0.publicKeyData == slhDsaKey })
        XCTAssertNil(slhDsaRow.identityDerivationPath)
    }

    /// Two identities can hold the same non-unique key data. The backfill
    /// writes the breadcrumb to the row the metadata names (its identity and
    /// key id), not to the first row holding the bytes, even when that other
    /// row is of the same type and so would pass the path check. An item that
    /// names no identity (`pending`) and fits more than one row writes
    /// nothing.
    ///
    /// The selector is asked with the rows in an explicit order, the other
    /// identity's row first; the end-to-end backfill is checked on the saved
    /// rows, whatever order the store returns them in.
    func testBackfillWritesTheRowTheMetadataNamesWhenIdentitiesShareKeyData() throws {
        let container = try DashModelContainer.createInMemory()
        let seed = ModelContext(container)
        let sharedHash = Data(repeating: 0x1A, count: 32)
        seed.insert(makeRow(keyId: 1, publicKeyData: sharedHash, identityId: "idOther",
                            keychainId: "identity_privkey.other", keyType: .mlDsa65Hash256))
        seed.insert(makeRow(keyId: 1, publicKeyData: sharedHash, identityId: "id1",
                            keychainId: "identity_privkey.mine", keyType: .mlDsa65Hash256))
        try seed.save()

        let path = try KeyDerivation.identityKeyDerivationPath(
            network: .testnet, keyType: KeyType.mlDsa65Hash256.rawValue, identityIndex: 3, keyIndex: 1)
        let item = meta(keyId: 1, publicKey: sharedHash, identityIndex: 3, derivationPath: path,
                        keyType: .mlDsa65Hash256)
        XCTAssertEqual(item.identityId, "id1")

        // The selector, the other identity's row first, then last: the row
        // the metadata names is picked in either order.
        let seeded = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        let seededMine = try XCTUnwrap(seeded.first { $0.identityId == "id1" })
        let seededOther = try XCTUnwrap(seeded.first { $0.identityId == "idOther" })
        XCTAssertTrue(
            PlatformWalletPersistenceHandler.backfillRow(for: item, among: [seededOther, seededMine]) === seededMine)
        XCTAssertTrue(
            PlatformWalletPersistenceHandler.backfillRow(for: item, among: [seededMine, seededOther]) === seededMine)

        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        let result = handler.backfillIdentityKeyBreadcrumbs(walletId: walletId, items: [item])
        XCTAssertEqual(result.written, 1)
        XCTAssertEqual(result.failed, 0)

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        let mine = try XCTUnwrap(rows.first { $0.identityId == "id1" })
        let other = try XCTUnwrap(rows.first { $0.identityId == "idOther" })
        XCTAssertEqual(mine.identityDerivationPath, path)
        XCTAssertEqual(mine.walletId, walletId)
        XCTAssertNil(other.identityDerivationPath, "the other identity's row is left as it was")
        XCTAssertNil(other.walletId)

        // A `pending` item fits both rows' key id: ambiguous, nothing written.
        let pending = KeychainManager.IdentityPrivateKeyMetadata(
            identityId: "pending", keyId: 1, walletId: walletId.toHexString(),
            identityIndex: 3, keyIndex: 1, derivationPath: path,
            publicKey: sharedHash.toHexString(), publicKeyHash: "",
            keyType: KeyType.mlDsa65Hash256.rawValue, purpose: 0, securityLevel: 2)
        XCTAssertNil(PlatformWalletPersistenceHandler.backfillRow(for: pending, among: [other, mine]))
    }

    /// A row whose type the wallet does not derive gets no breadcrumb from
    /// the backfill, even with the ECDSA path at its slot: Rust gives no path
    /// for a BLS key.
    func testBackfillFailsARowOfATypeTheWalletDoesNotDerive() throws {
        let container = try DashModelContainer.createInMemory()
        let seed = ModelContext(container)
        let blsKey = Data(repeating: 0x14, count: 48)
        seed.insert(makeRow(keyId: 0, publicKeyData: blsKey, identityId: "id1",
                            keychainId: "identity_privkey.c", keyType: .bls12_381))
        try seed.save()
        let ecdsaPath = try KeyDerivation.getIdentityAuthenticationPath(
            network: .testnet, identityIndex: 3, keyIndex: 0)

        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        let result = handler.backfillIdentityKeyBreadcrumbs(
            walletId: walletId,
            items: [meta(keyId: 0, publicKey: blsKey, identityIndex: 3, derivationPath: ecdsaPath)]
        )

        XCTAssertEqual(result.failed, 1)
        XCTAssertEqual(result.written, 0)
        let row = try XCTUnwrap(ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>()).first)
        XCTAssertNil(row.identityDerivationPath)
    }

    // MARK: - Persisted breadcrumbs

    /// A key Rust sends with a slot gets the path Rust formats for its type:
    /// the ECDSA path for an ECDSA key, the hardened-tree path for a
    /// post-quantum, ML-KEM or composite one, the P-384 tree's path for an
    /// ECDSA P-384 one. A type Rust refuses to format gets no path.
    func testPersistGivesEachKeyThePathOfItsType() throws {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        context.insert(PersistentWallet(walletId: walletId, network: .testnet))
        try context.save()
        let identityId = Data(repeating: 0xC1, count: 32)
        let keys: [(keyId: UInt32, keyType: KeyType, data: Data)] = [
            (0, .ecdsaSecp256k1, Data(repeating: 0x02, count: 33)),
            (1, .mlDsa65, Data(repeating: 0x15, count: 1952)),
            (2, .slhDsaSha2128s, Data(repeating: 0x16, count: 32)),
            (3, .mlDsa65Hash256, Data(repeating: 0x17, count: 32)),
            (4, .bls12_381, Data(repeating: 0x18, count: 48)),
            (5, .mlKem768, Data(repeating: 0x19, count: 1184)),
            (6, .mlKem1024, Data(repeating: 0x1A, count: 1568)),
            (7, .ecdsaP384, Data([0x02] + [UInt8](repeating: 0x1B, count: 48))),
            (8, .mlDsa65EcdsaP384, Data(repeating: 0x1C, count: 2001)),
            (9, .mlDsa44, Data(repeating: 0x1D, count: 1312)),
            (10, .mlKem768EcdhP384, Data(repeating: 0x1E, count: 1233)),
            (11, .mlDsa65EcdsaP384Hash256, Data(repeating: 0x1F, count: 32)),
        ]
        let entries = keys.map { key in
            PlatformWalletPersistenceHandler.IdentityKeyEntrySnapshot(
                identityId: identityId,
                keyId: key.keyId,
                purpose: KeyPurpose.authentication.rawValue,
                securityLevel: SecurityLevel.high.rawValue,
                keyType: key.keyType.rawValue,
                readOnly: false,
                disabledAt: nil,
                totalBudget: nil,
                expiresAt: nil,
                publicKeyData: key.data,
                publicKeyHash: Data(repeating: 0x03, count: 20),
                walletId: walletId,
                derivationIndices: (identityIndex: 2, keyIndex: key.keyId),
                contractBounds: nil
            )
        }

        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        handler.beginChangeset(walletId: walletId)
        XCTAssertNoThrow(try handler.persistIdentityKeys(walletId: walletId, upserts: entries, removed: []))
        _ = handler.endChangeset(walletId: walletId, success: true)

        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        func path(_ keyId: Int32) -> String? {
            rows.first { $0.keyId == keyId }?.identityDerivationPath
        }
        XCTAssertEqual(path(0), "m/9'/1'/5'/0'/0'/2'/0'")
        XCTAssertEqual(path(1), "m/9'/1'/5'/0'/5'/2'/1'")
        XCTAssertEqual(path(2), "m/9'/1'/5'/0'/8'/2'/2'")
        XCTAssertEqual(path(3), "m/9'/1'/5'/0'/9'/2'/3'")
        XCTAssertEqual(path(5), "m/9'/1'/5'/0'/6'/2'/5'")
        XCTAssertEqual(path(6), "m/9'/1'/5'/0'/7'/2'/6'")
        XCTAssertEqual(path(7), "m/9'/1'/5'/0'/10'/2'/7'")
        XCTAssertEqual(path(8), "m/9'/1'/5'/0'/11'/2'/8'")
        XCTAssertEqual(path(9), "m/9'/1'/5'/0'/12'/2'/9'")
        XCTAssertEqual(path(10), "m/9'/1'/5'/0'/13'/2'/10'")
        // The BLS row is stored, and stored without a path: unwrap it first so
        // a dropped row cannot pass as a row without a breadcrumb.
        let blsRow = try XCTUnwrap(rows.first { $0.keyId == 4 }, "the BLS row is stored")
        XCTAssertNil(blsRow.identityDerivationPath, "Rust formats no path for a BLS key")
        let hashedCompositeRow = try XCTUnwrap(rows.first { $0.keyId == 11 }, "the row is stored")
        XCTAssertNil(
            hashedCompositeRow.identityDerivationPath,
            "Rust formats no path for an ML-DSA-65 ECDSA P-384 Hash256 key"
        )
    }

    /// Regression: a breadcrumb backfill that lands while a Rust persister
    /// round is open (between `beginChangeset` and `endChangeset`) must NOT
    /// commit the round's half-applied writes early — the backfill's own
    /// `save()` would otherwise flush the staged (uncommitted) round rows,
    /// so a later `endChangeset(success: false)` could no longer roll the
    /// round back cleanly. The deferred write must still complete once the
    /// round closes, so the breadcrumb is not silently dropped.
    func testBackfillDefersDuringOpenChangesetRoundAndCompletesAfter() throws {
        let container = try DashModelContainer.createInMemory()
        let seed = ModelContext(container)
        // Owner identity so the mid-round `persistDashpayPayments` write has a
        // row to attach to; the backfill target key is matched by pubkey.
        let ownerId = Data(repeating: 0x01, count: 32)
        let counterpartyId = Data(repeating: 0x02, count: 32)
        seed.insert(PersistentIdentity(identityId: ownerId, isLocal: false, network: .testnet))
        let pubKey = Data(repeating: 0x77, count: 33)
        seed.insert(makeRow(keyId: 0, publicKeyData: pubKey, identityId: "id1",
                            keychainId: "identity_privkey.x"))
        try seed.save()

        let canonical = try KeyDerivation.getIdentityAuthenticationPath(
            network: .testnet, identityIndex: 3, keyIndex: 0)

        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)

        // Open a round and stage an (uncommitted) payment write.
        handler.beginChangeset(walletId: walletId)
        handler.persistDashpayPayments(
            ownerIdentityId: ownerId,
            payments: [
                DashPayPayment(
                    counterpartyId: counterpartyId,
                    amountDuffs: 1_000,
                    direction: .sent,
                    status: .pending,
                    txid: "0011223344556677"
                )
            ]
        )

        // Backfill lands mid-round. It must defer: no breadcrumb written yet,
        // and — critically — nothing flushed to disk.
        let midRound = handler.backfillIdentityKeyBreadcrumbs(
            walletId: walletId,
            items: [meta(keyId: 0, publicKey: pubKey, identityIndex: 3, derivationPath: canonical)]
        )
        XCTAssertEqual(midRound.written, 0, "a mid-round backfill must defer, not write")

        // Neither the round's staged payment nor the backfill's breadcrumb may
        // be visible from another context while the round is open.
        let midContext = ModelContext(container)
        XCTAssertEqual(
            try midContext.fetch(FetchDescriptor<PersistentDashpayPayment>()).count, 0,
            "a mid-round backfill must not flush the open changeset early"
        )
        let midRow = try XCTUnwrap(
            midContext.fetch(FetchDescriptor<PersistentPublicKey>()).first
        )
        XCTAssertNil(
            midRow.identityDerivationPath,
            "the backfill breadcrumb must not be written during the open round"
        )

        // Fail the round — the staged payment must roll back, yet the deferred
        // backfill (which never rode the round's transaction) must still
        // complete once the round closes.
        handler.endChangeset(walletId: walletId, success: false)

        let afterContext = ModelContext(container)
        XCTAssertEqual(
            try afterContext.fetch(FetchDescriptor<PersistentDashpayPayment>()).count, 0,
            "the failed round's staged payment must roll back"
        )
        let afterRow = try XCTUnwrap(
            afterContext.fetch(FetchDescriptor<PersistentPublicKey>()).first
        )
        XCTAssertEqual(
            afterRow.identityDerivationPath, canonical,
            "the deferred backfill must still complete after the round closes"
        )
        XCTAssertEqual(afterRow.walletId, walletId)
    }

    /// A row that already carries a path is skipped (idempotent), not rewritten
    /// or counted as failed.
    func testBackfillIsIdempotentForAlreadyMigratedRow() throws {
        let container = try DashModelContainer.createInMemory()
        let seed = ModelContext(container)
        let pubKey = Data(repeating: 0x33, count: 33)
        let existing = "m/9'/1'/5'/0'/0'/3'/0'"
        seed.insert(makeRow(keyId: 0, publicKeyData: pubKey, identityId: "id1",
                            walletId: walletId, derivationPath: existing,
                            keychainId: "identity_privkey.x"))
        try seed.save()

        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        let result = handler.backfillIdentityKeyBreadcrumbs(
            walletId: walletId,
            items: [meta(keyId: 0, publicKey: pubKey, identityIndex: 3, derivationPath: existing)]
        )

        XCTAssertEqual(result.skipped, 1)
        XCTAssertEqual(result.written, 0)
        XCTAssertEqual(result.failed, 0)
    }

    // MARK: - Signer context resolution

    /// A row with a 32-byte walletId + a non-empty path resolves to that
    /// breadcrumb for a request of its own key type; one without a
    /// breadcrumb, and one with a non-32-byte walletId, both resolve to nil
    /// (so the signer falls back to the scalar).
    func testResolveIdentityKeyContextHonorsBreadcrumbAndWidGuard() throws {
        let container = try DashModelContainer.createInMemory()
        let seed = ModelContext(container)
        let path = "m/9'/1'/5'/0'/0'/0'/0'"

        let good = Data(repeating: 0x44, count: 33)
        seed.insert(makeRow(keyId: 0, publicKeyData: good, identityId: "id1",
                            walletId: walletId, derivationPath: path))
        let noCrumb = Data(repeating: 0x55, count: 33)
        seed.insert(makeRow(keyId: 1, publicKeyData: noCrumb, identityId: "id1"))
        let badWid = Data(repeating: 0x66, count: 33)
        seed.insert(makeRow(keyId: 2, publicKeyData: badWid, identityId: "id1",
                            walletId: Data(repeating: 0x01, count: 16), derivationPath: path))
        try seed.save()

        let signer = KeychainSigner(modelContainer: container, network: .testnet)

        let ecdsa = KeyType.ecdsaSecp256k1.rawValue
        XCTAssertEqual(
            signer.resolveIdentityKeyContext(publicKey: good, keyType: ecdsa),
            .breadcrumb(walletId: walletId, derivationPath: path)
        )

        XCTAssertNil(signer.resolveIdentityKeyContext(publicKey: noCrumb, keyType: ecdsa),
                     "no breadcrumb → nil → caller falls back to the stored scalar")
        XCTAssertNil(signer.resolveIdentityKeyContext(publicKey: badWid, keyType: ecdsa),
                     "non-32-byte walletId must not resolve (FFI reads 32 bytes)")
    }

    // MARK: - canSign preflight ⇄ sign-time consistency

    /// A breadcrumb-only row (no stored key) whose key type the resolver
    /// does NOT sign for (EdDSA: derived, but Platform checks no signature by
    /// it) is neither reported signable nor given a resolver breadcrumb, and
    /// signing it is refused before any lookup. A BLS ask is refused too.
    /// Deterministic: no mnemonic read.
    func testCanSignRejectsABreadcrumbOnlyRowOfATypeTheResolverDoesNotDerive() throws {
        let container = try DashModelContainer.createInMemory()
        let seed = ModelContext(container)
        let path = "m/9'/1'/5'/0'/0'/0'/1'"
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        // Breadcrumb present, no `privateKeyKeychainIdentifier` (derive-only).
        let eddsaKey = Data(repeating: 0x88, count: 20)
        seed.insert(makeRow(keyId: 1, publicKeyData: eddsaKey, identityId: "id1",
                            walletId: walletId, derivationPath: path,
                            keyType: .eddsa25519Hash160))
        try seed.save()

        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        for requested in [KeyType.eddsa25519Hash160, .ecdsaSecp256k1] {
            XCTAssertNil(
                signer.resolveIdentityKeyContext(publicKey: eddsaKey, keyType: requested.rawValue),
                requested.name
            )
        }
        XCTAssertFalse(
            signer.canSign(publicKey: eddsaKey, keyType: KeyType.eddsa25519Hash160.rawValue),
            "a breadcrumb-only EdDSA key must not preflight as signable"
        )
        XCTAssertFalse(
            signer.canSign(publicKey: eddsaKey, keyType: KeyType.ecdsaSecp256k1.rawValue),
            "the stored row's EdDSA type decides, not the ECDSA byte asked with"
        )
        XCTAssertFalse(
            signer.canSign(publicKey: eddsaKey, keyType: KeyType.bls12_381.rawValue),
            "a BLS key must not preflight as signable"
        )
        let result = signer.signOnDemand(
            publicKey: eddsaKey,
            keyType: KeyType.eddsa25519Hash160.rawValue,
            data: Data("payload".utf8)
        )
        guard case .failure(.unsupportedKeyType(let refused)) = result else {
            return XCTFail("expected unsupportedKeyType, got \(result)")
        }
        XCTAssertEqual(refused, KeyType.eddsa25519Hash160.rawValue)
    }

    /// A breadcrumb-only post-quantum row resolves to its breadcrumb for a
    /// request of its own key type. Asked for another key type with the same
    /// bytes, it serves nothing: the resolver context names the row's type
    /// only to refuse.
    func testResolveIdentityKeyContextServesOnlyARequestOfThePostQuantumRowsKeyType() throws {
        let container = try DashModelContainer.createInMemory()
        let seed = ModelContext(container)
        let path = "m/9'/1'/5'/0'/5'/0'/0'"
        let mlDsaKey = Data(repeating: 0x87, count: 1952)
        seed.insert(makeRow(keyId: 0, publicKeyData: mlDsaKey, identityId: "id1",
                            walletId: walletId, derivationPath: path,
                            keyType: .mlDsa65))
        try seed.save()

        let signer = KeychainSigner(modelContainer: container, network: .testnet)
        XCTAssertEqual(
            signer.resolveIdentityKeyContext(publicKey: mlDsaKey, keyType: KeyType.mlDsa65.rawValue),
            .breadcrumb(walletId: walletId, derivationPath: path)
        )
        for requested in [KeyType.ecdsaSecp256k1, .ecdsaHash160, .slhDsaSha2128s, .mlDsa65Hash256, .mlDsa44] {
            XCTAssertEqual(
                signer.resolveIdentityKeyContext(publicKey: mlDsaKey, keyType: requested.rawValue),
                .keyTypeDiffers(storedKeyType: KeyType.mlDsa65.rawValue),
                requested.name
            )
        }
    }

    /// The stored-key branch signs only key types Rust signs with a stored
    /// private key, decided by both the requested type and the row's own:
    /// a stored EdDSA row is not signable whichever type is asked, while a
    /// stored ML-DSA-65 row is, for its own type and for the legacy ECDSA
    /// ask. Existence only, deterministic: no secret or mnemonic read.
    func testCanSignAcceptsAStoredKeyOnlyForARowTypeRustSignsWithIt() throws {
        let container = try DashModelContainer.createInMemory()
        let seed = ModelContext(container)
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.x"
        XCTAssertNotNil(keychain.storeKeyData(Data(repeating: 0x42, count: 32), identifier: identifier))
        defer { keychain.deleteKeyData(identifier: identifier) }
        let eddsaKey = Data(repeating: 0x99, count: 33)
        seed.insert(makeRow(keyId: 0, publicKeyData: eddsaKey, identityId: "id1",
                            keychainId: identifier,
                            keyType: .eddsa25519Hash160))
        let mlDsaKey = Data(repeating: 0x9B, count: 1952)
        seed.insert(makeRow(keyId: 1, publicKeyData: mlDsaKey, identityId: "id1",
                            keychainId: identifier,
                            keyType: .mlDsa65))
        try seed.save()

        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        XCTAssertFalse(
            signer.canSign(publicKey: eddsaKey, keyType: KeyType.ecdsaSecp256k1.rawValue),
            "the stored row's EdDSA type decides, not the ECDSA byte asked with"
        )
        XCTAssertFalse(
            signer.canSign(publicKey: eddsaKey, keyType: KeyType.eddsa25519Hash160.rawValue),
            "Rust does not sign an EdDSA key with a stored private key"
        )
        XCTAssertTrue(
            signer.canSign(publicKey: mlDsaKey, keyType: KeyType.mlDsa65.rawValue),
            "a stored ML-DSA-65 key is signable for its own type"
        )
        XCTAssertTrue(
            signer.canSign(identityPublicKey: mlDsaKey),
            "and for the legacy bytes-only ask, which reads the row in its own type"
        )
        XCTAssertFalse(
            signer.canSign(identityPublicKey: eddsaKey),
            "the bytes-only ask reads the EdDSA row in its own type, which Rust refuses"
        )
    }

    /// A row whose keychain identifier names an item that is gone (a reset
    /// Keychain, a restore onto another device) is not signable through it:
    /// reported signable, Rust would pick the key and the sign would fail
    /// while a later key could sign. With no breadcrumb and no item under the
    /// public key either, the preflight answers false.
    func testCanSignRejectsAStoredScalarReferenceWhoseItemIsGone() throws {
        let container = try DashModelContainer.createInMemory()
        let seed = ModelContext(container)
        let pubKey = Data(repeating: 0x9A, count: 33)
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        seed.insert(makeRow(keyId: 0, publicKeyData: pubKey, identityId: "id1",
                            keychainId: "identity_privkey.gone"))
        try seed.save()

        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        XCTAssertFalse(
            signer.canSign(publicKey: pubKey, keyType: KeyType.ecdsaSecp256k1.rawValue),
            "a reference to a missing Keychain item must not preflight as signable"
        )
    }

    /// The Swift preflight wrapper forwards to Rust's predicate
    /// `dash_sdk_resolver_signs_identity_key_type`: the two secp256k1 ECDSA
    /// forms, ECDSA P-384 and the post-quantum signature types (ML-DSA-65
    /// ECDSA P-384 among them), nothing else. Not the types the wallet
    /// derives but does not sign with (EdDSA, ML-KEM, ML-KEM-768 ECDH P-384),
    /// and not ML-DSA-65 ECDSA P-384 Hash256, which it does not derive.
    func testResolverCanDeriveSignMatchesRustSupportedSet() {
        let signed: [KeyType] = [
            .ecdsaSecp256k1, .ecdsaHash160, .mlDsa65, .slhDsaSha2128s, .mlDsa65Hash256, .mlDsa44,
            .ecdsaP384, .mlDsa65EcdsaP384,
        ]
        for keyType in KeyType.allCases {
            XCTAssertEqual(
                KeychainSigner.resolverCanDeriveSign(keyType: keyType.rawValue),
                signed.contains(keyType),
                keyType.name
            )
        }
        XCTAssertFalse(KeychainSigner.resolverCanDeriveSign(keyType: 0xFF))
    }
}
