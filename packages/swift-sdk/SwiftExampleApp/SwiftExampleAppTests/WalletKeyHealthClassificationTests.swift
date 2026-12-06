import DashSDKFFI
import SwiftData
import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

/// The key health sheet's verdict for a key whose slot derivation answers
/// `notFound` (the recovery phrase derives another key of its type there).
/// Every verdict is about that one key: a stored copy Rust matches makes it
/// external, a stored copy Rust refuses is offered for deletion only in a
/// slot this wallet claimed, a copy Rust cannot check offers nothing, and no
/// key ever makes its identity a deletion candidate.
@MainActor
final class WalletKeyHealthClassificationTests: XCTestCase {

    private let walletId = Data(repeating: 0x5C, count: 32)
    private let otherWalletId = Data(repeating: 0x6D, count: 32)

    private func status(
        _ storedCopy: KeychainSigner.StoredPrivateKeyMatch,
        claimed: Bool
    ) -> WalletKeyHealth.Status {
        WalletKeyHealthChecker.statusForKeyNotDerivedAtItsSlot(
            storedCopy: storedCopy,
            walletClaimedSlot: claimed,
            description: "key"
        )
    }

    func testAStoredCopyRustMatchesMakesTheKeyExternalWhateverTheBreadcrumb() {
        for claimed in [true, false] {
            guard case .external = status(.matches, claimed: claimed) else {
                return XCTFail("claimed \(claimed): expected external, got \(status(.matches, claimed: claimed))")
            }
        }
    }

    func testAStoredCopyRustRefusesIsDeletableOnlyInAClaimedSlot() {
        guard case .storedKeyRefused(_, let claimedDeletes) = status(.doesNotMatch, claimed: true),
              case .storedKeyRefused(_, let unclaimedDeletes) = status(.doesNotMatch, claimed: false)
        else {
            return XCTFail("expected storedKeyRefused for a refused copy")
        }
        XCTAssertTrue(claimedDeletes)
        XCTAssertFalse(unclaimedDeletes, "without the claim a refused copy is a diagnosis only")
    }

    func testACopyRustCannotCheckOffersNothing() {
        for claimed in [true, false] {
            guard case .unverified = status(.cannotCheck, claimed: claimed) else {
                return XCTFail("claimed \(claimed): expected unverified, got \(status(.cannotCheck, claimed: claimed))")
            }
        }
    }

    func testNoStoredCopyIsAMismatchInAClaimedSlotAndExternalOtherwise() {
        guard case .slotMismatch = status(.absent, claimed: true) else {
            return XCTFail("expected slotMismatch, got \(status(.absent, claimed: true))")
        }
        guard case .external = status(.absent, claimed: false) else {
            return XCTFail("expected external, got \(status(.absent, claimed: false))")
        }
    }

    /// The wallet claimed a slot only when the row carries this wallet's id
    /// and a derivation path.
    func testWalletClaimedSlotNeedsThisWalletsIdAndAPath() throws {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        func row(walletId: Data?, path: String?) -> PersistentPublicKey {
            let row = PersistentPublicKey(
                keyId: 0, purpose: .authentication, securityLevel: .high,
                keyType: .mlDsa65, publicKeyData: Data(repeating: 1, count: 1952), identityId: "id")
            row.walletId = walletId
            row.identityDerivationPath = path
            context.insert(row)
            return row
        }
        let path = "m/9'/1'/5'/0'/5'/0'/0'"

        XCTAssertTrue(WalletKeyHealthChecker.walletClaimedSlot(
            of: row(walletId: walletId, path: path), walletId: walletId))
        XCTAssertFalse(WalletKeyHealthChecker.walletClaimedSlot(
            of: row(walletId: otherWalletId, path: path), walletId: walletId))
        XCTAssertFalse(WalletKeyHealthChecker.walletClaimedSlot(
            of: row(walletId: nil, path: path), walletId: walletId))
        XCTAssertFalse(WalletKeyHealthChecker.walletClaimedSlot(
            of: row(walletId: walletId, path: nil), walletId: walletId))
        XCTAssertFalse(WalletKeyHealthChecker.walletClaimedSlot(
            of: row(walletId: walletId, path: ""), walletId: walletId))
    }

    /// Only a key that needs re-deriving changes the identity's severity, and
    /// the only identity action is the re-derive: a mismatched key, a refused
    /// stored copy, or an external, unchecked or unsupported key leaves the
    /// identity healthy, with the diagnosis in the key's row.
    func testNoKeyStatusMakesTheIdentityADeletionCandidate() throws {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        let identity = PersistentIdentity(identityId: Data(repeating: 0x7E, count: 32), network: .testnet)
        context.insert(identity)
        let row = PersistentPublicKey(
            keyId: 0, purpose: .authentication, securityLevel: .high,
            keyType: .ecdsaSecp256k1, publicKeyData: Data(repeating: 2, count: 33), identityId: "id")
        context.insert(row)

        func report(_ statuses: [WalletKeyHealth.Status]) -> WalletIdentityKeyHealthReport {
            WalletIdentityKeyHealthReport(
                id: identity.identityId,
                identityIdBase58: "id",
                identityIndex: 0,
                keys: statuses.enumerated().map { index, status in
                    WalletKeyHealth(
                        id: Int32(index),
                        keyId: UInt32(index),
                        purposeRaw: 0,
                        securityLevelRaw: 0,
                        storedPublicKeyHex: "",
                        derivedPublicKeyHex: "",
                        status: status,
                        row: row
                    )
                },
                identityRow: identity
            )
        }

        let perKey: [WalletKeyHealth.Status] = [
            .healthy,
            .slotMismatch(reason: "claimed slot, nothing stored"),
            .storedKeyRefused(reason: "refused", canDeleteStoredCopy: true),
            .storedKeyRefused(reason: "refused, unclaimed", canDeleteStoredCopy: false),
            .external(reason: "imported"),
            .unverified(reason: "no recovery phrase"),
            .notSupported(reason: "ML-KEM"),
        ]
        XCTAssertEqual(report(perKey).severity, .healthy)
        XCTAssertEqual(report(perKey + [.needsRederive(reason: "missing")]).severity, .needsRederive)

        let keys = report(perKey).keys
        XCTAssertEqual(keys.filter(\.isMismatch).count, 3)
        XCTAssertEqual(keys.filter(\.isExternal).count, 1)
        XCTAssertEqual(keys.filter(\.isUnverified).count, 1)
        XCTAssertEqual(keys.filter(\.offersStoredCopyDeletion).map(\.keyId), [2])
    }

    // MARK: - The whole check, with Rust's match check

    private struct KeyDataError: Error {
        let message: String
    }

    /// The key data of `privateKey` for `keyType`, as dpp computes it.
    private func keyData(_ keyType: KeyType, privateKey: Data) throws -> Data {
        let result = privateKey.toHexString().withCString { hex in
            dash_sdk_public_key_data_from_private_key_data(hex, keyType.rawValue, Network.testnet.ffiValue)
        }
        if let error = result.error {
            let message = error.pointee.message.map { String(cString: $0) } ?? "unknown"
            dash_sdk_error_free(error)
            throw KeyDataError(message: "\(keyType.name): dpp computed no key data: \(message)")
        }
        let cString = try XCTUnwrap(result.data).assumingMemoryBound(to: CChar.self)
        defer { dash_sdk_string_free(cString) }
        return try XCTUnwrap(Data(hexString: String(cString: cString)))
    }

    /// An identity in this wallet's slots, where the recovery phrase derives
    /// other keys than the identity holds: an imported EdDSA key whose stored
    /// copy Rust matches, a sibling ECDSA key whose stored copy Rust refuses,
    /// and a script hash key whose stored copy Rust cannot check. The EdDSA
    /// key is external and offers no deletion; only the sibling's own stored
    /// copy is offered and deleted (the EdDSA and script hash copies stay);
    /// the script hash key offers nothing; the identity stays a healthy
    /// identity with no identity-wide action.
    func testAMatchingImportedEdDSAKeyIsExternalAndOnlyARefusedSiblingCopyIsDeleted() throws {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        let keychain = KeychainManager(serviceName: "org.dash.key-health-tests.\(UUID().uuidString)")
        let privateKey = Data(repeating: 0x21, count: 32)
        let otherPrivateKey = Data(repeating: 0x22, count: 32)
        let eddsaData = try keyData(.eddsa25519Hash160, privateKey: privateKey)
        let ecdsaData = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        let scriptHash = Data(repeating: 0x5C, count: 20)

        let identity = PersistentIdentity(identityId: Data(repeating: 0x7F, count: 32), network: .testnet)
        context.insert(identity)
        let keys: [(keyId: Int32, keyType: KeyType, data: Data, stored: Data, account: String)] = [
            (0, .eddsa25519Hash160, eddsaData, privateKey, "identity_privkey.eddsa"),
            (1, .ecdsaSecp256k1, ecdsaData, otherPrivateKey, "identity_privkey.ecdsa"),
            (2, .bip13ScriptHash, scriptHash, privateKey, "identity_privkey.p2sh"),
        ]
        for key in keys {
            let row = PersistentPublicKey(
                keyId: key.keyId, purpose: .authentication, securityLevel: .high,
                keyType: key.keyType, publicKeyData: key.data, identityId: identity.identityIdBase58)
            row.walletId = walletId
            row.identityDerivationPath = "m/9'/1'/5'/0'/0'/0'/\(key.keyId)'"
            row.privateKeyKeychainIdentifier = key.account
            row.identity = identity
            context.insert(row)
            XCTAssertNotNil(keychain.storeKeyData(key.stored, identifier: key.account))
        }
        try context.save()
        defer {
            for key in keys {
                keychain.deleteKeyData(identifier: key.account)
            }
        }

        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let probes = WalletKeyHealthChecker.Probes(
            deriveAtSlot: { _, _, _, _ in
                throw PlatformWalletError.notFound("the wallet derives another key at the slot")
            },
            storedPrivateKeyMatch: { publicKey, keyType in
                signer.storedPrivateKeyMatch(publicKey: publicKey, keyType: keyType.rawValue)
            },
            keychainBytes: { _ in nil }
        )
        let snapshots = WalletKeyHealthChecker.snapshots(of: [identity], walletId: walletId)
        let outcomes = WalletKeyHealthChecker.classify(
            snapshots, walletIdHex: walletId.toHexString(), probes: probes)
        let report = try XCTUnwrap(
            WalletKeyHealthChecker.reports(identities: [identity], outcomes: outcomes).first)

        let byKeyId = Dictionary(uniqueKeysWithValues: report.keys.map { ($0.keyId, $0) })
        let eddsa = try XCTUnwrap(byKeyId[0])
        let ecdsa = try XCTUnwrap(byKeyId[1])
        let p2sh = try XCTUnwrap(byKeyId[2])
        guard case .external = eddsa.status else {
            return XCTFail("the imported EdDSA key: expected external, got \(eddsa.status)")
        }
        guard case .storedKeyRefused(_, true) = ecdsa.status else {
            return XCTFail("the sibling: expected a deletable refused copy, got \(ecdsa.status)")
        }
        guard case .unverified = p2sh.status else {
            return XCTFail("the script hash key: expected unverified, got \(p2sh.status)")
        }
        XCTAssertEqual(report.severity, .healthy, "no key makes the identity a deletion candidate")
        XCTAssertNil(WalletKeyHealthChecker.storedCopyDeletion(for: eddsa))
        XCTAssertNil(WalletKeyHealthChecker.storedCopyDeletion(for: p2sh))

        let request = try XCTUnwrap(WalletKeyHealthChecker.storedCopyDeletion(for: ecdsa))
        XCTAssertEqual(request.publicKey, ecdsaData)
        XCTAssertEqual(request.keyType, KeyType.ecdsaSecp256k1.rawValue)
        XCTAssertTrue(signer.deleteStoredPrivateKeyThatDoesNotMatch(
            publicKey: request.publicKey, keyType: request.keyType))

        XCTAssertFalse(keychain.hasKeyData(identifier: "identity_privkey.ecdsa"), "the refused copy is gone")
        XCTAssertTrue(keychain.hasKeyData(identifier: "identity_privkey.eddsa"), "the imported key stays")
        XCTAssertTrue(keychain.hasKeyData(identifier: "identity_privkey.p2sh"), "the unchecked copy stays")
        let fresh = ModelContext(container)
        XCTAssertEqual(try fresh.fetchCount(FetchDescriptor<PersistentPublicKey>()), 3, "no row is deleted")
        XCTAssertEqual(try fresh.fetchCount(FetchDescriptor<PersistentIdentity>()), 1, "the identity stays")
    }
}
