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

    /// A Keychain that could not be read, and a stored copy that can't be
    /// confirmed as the key's own, are "not checked": never an absence (no
    /// mismatch diagnosis) and never a deletion.
    func testAnUnreadableKeychainOrAnUnconfirmedOwnerIsNotChecked() {
        for storedCopy in [KeychainSigner.StoredPrivateKeyMatch.unreadable, .ownerUnconfirmed] {
            for claimed in [true, false] {
                guard case .unverified = status(storedCopy, claimed: claimed) else {
                    return XCTFail("\(storedCopy), claimed \(claimed): got \(status(storedCopy, claimed: claimed))")
                }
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

    // MARK: - A key the wallet derives, with no copy at its own account

    private func derivedStatus(
        _ storedCopy: KeychainSigner.StoredPrivateKeyMatch,
        claimed: Bool
    ) -> WalletKeyHealth.Status {
        WalletKeyHealthChecker.statusForDerivedKeyWithoutOwnCopy(
            storedCopy: storedCopy, walletClaimedSlot: claimed)
    }

    /// An identity restored from the recovery phrase has no stored copies and
    /// needs none. The signer derives with the row's breadcrumb, so without
    /// it a copy is still needed.
    func testAKeyWithNoStoredCopyIsUsableInAClaimedSlotOnly() {
        XCTAssertEqual(derivedStatus(.absent, claimed: true), .derived)
        guard case .needsRederive = derivedStatus(.absent, claimed: false) else {
            return XCTFail("expected needsRederive, got \(derivedStatus(.absent, claimed: false))")
        }
    }

    /// A copy stored anywhere but at the wallet's own account, such as an
    /// old-format entry, is still reported for migration.
    func testACopyStoredElsewhereStillNeedsARederive() {
        for storedCopy in [
            KeychainSigner.StoredPrivateKeyMatch.matches, .doesNotMatch, .cannotCheck, .ownerUnconfirmed,
        ] {
            guard case .needsRederive = derivedStatus(storedCopy, claimed: true) else {
                return XCTFail("\(storedCopy): got \(derivedStatus(storedCopy, claimed: true))")
            }
        }
    }

    func testAnUnreadableKeychainNeverMakesADerivedKeyUsableOrBroken() {
        guard case .unverified = derivedStatus(.unreadable, claimed: true) else {
            return XCTFail("expected unverified, got \(derivedStatus(.unreadable, claimed: true))")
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
                        row: row,
                        checked: WalletKeyHealthChecker.KeySnapshot(
                            identityId: identity.identityId,
                            keyId: UInt32(index),
                            keyType: .ecdsaSecp256k1,
                            keyTypeRaw: row.keyType,
                            keyTypeLabel: "ECDSA",
                            publicKeyData: row.publicKeyData,
                            walletClaimedSlot: true
                        )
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
            .notSupported(reason: "BLS"),
            .derived,
        ]
        XCTAssertEqual(report(perKey).severity, .healthy)
        XCTAssertEqual(report(perKey + [.needsRederive(reason: "missing")]).severity, .needsRederive)

        let keys = report(perKey).keys
        XCTAssertEqual(keys.filter(\.isMismatch).count, 3)
        XCTAssertEqual(keys.filter(\.isExternal).count, 1)
        XCTAssertEqual(keys.filter(\.isUnverified).count, 1)
        XCTAssertEqual(keys.filter(\.offersStoredCopyDeletion).map(\.keyId), [2])
        XCTAssertEqual(keys.filter(\.isDerived).map(\.keyId), [7])
        XCTAssertTrue(keys.filter(\.needsRederive).isEmpty)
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
        let keys: [(keyId: Int32, keyType: KeyType, data: Data, stored: Data)] = [
            (0, .eddsa25519Hash160, eddsaData, privateKey),
            (1, .ecdsaSecp256k1, ecdsaData, otherPrivateKey),
            (2, .bip13ScriptHash, scriptHash, privateKey),
        ]
        var accounts: [Int32: String] = [:]
        for key in keys {
            let path = "m/9'/1'/5'/0'/0'/0'/\(key.keyId)'"
            // Each key's own stored copy: an identity private key item whose
            // metadata names the identity, the key and this wallet.
            let metadata = KeychainManager.IdentityPrivateKeyMetadata(
                identityId: identity.identityIdBase58, keyId: UInt32(key.keyId),
                walletId: walletId.toHexString(), identityIndex: 0, keyIndex: UInt32(key.keyId),
                derivationPath: path, publicKey: key.data.toHexString(), publicKeyHash: "",
                keyType: key.keyType.rawValue, purpose: 0, securityLevel: 2)
            let account = try XCTUnwrap(
                keychain.storeIdentityPrivateKey(key.stored, derivationPath: path, metadata: metadata))
            accounts[key.keyId] = account
            let row = PersistentPublicKey(
                keyId: key.keyId, purpose: .authentication, securityLevel: .high,
                keyType: key.keyType, publicKeyData: key.data, identityId: identity.identityIdBase58)
            row.walletId = walletId
            row.identityDerivationPath = path
            row.privateKeyKeychainIdentifier = account
            row.identity = identity
            context.insert(row)
        }
        try context.save()
        defer {
            for account in accounts.values {
                keychain.deleteKeyData(identifier: account)
            }
        }

        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let thisWallet = walletId
        let probes = WalletKeyHealthChecker.Probes(
            deriveAtSlot: { _, _, _, _ in
                throw PlatformWalletError.notFound("the wallet derives another key at the slot")
            },
            storedPrivateKeyMatch: { key, keyType in
                signer.storedPrivateKeyMatch(
                    identityId: key.identityId, keyId: key.keyId, publicKey: key.publicKeyData,
                    keyType: keyType.rawValue, walletId: thisWallet)
            },
            storedPrivateKeyMatchInAnyWallet: { _, _ in .absent },
            keychainBytes: { _ in .success(nil) }
        )
        let snapshots = WalletKeyHealthChecker.snapshots(of: [identity], walletId: walletId)
        let outcomes = WalletKeyHealthChecker.classify(
            snapshots, walletIdHex: walletId.toHexString(), probes: probes)
        let report = try XCTUnwrap(
            WalletKeyHealthChecker.reports(identities: [identity], outcomes: outcomes, walletId: walletId).first)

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
        XCTAssertEqual(
            request,
            WalletKeyHealthChecker.StoredCopyDeletion(
                identityId: identity.identityId, keyId: 1, publicKey: ecdsaData,
                keyType: KeyType.ecdsaSecp256k1.rawValue)
        )
        XCTAssertTrue(signer.deleteStoredPrivateKeyThatDoesNotMatch(
            identityId: request.identityId, keyId: request.keyId, publicKey: request.publicKey,
            keyType: request.keyType, walletId: walletId))

        XCTAssertFalse(keychain.hasKeyData(identifier: try XCTUnwrap(accounts[1])), "the refused copy is gone")
        XCTAssertTrue(keychain.hasKeyData(identifier: try XCTUnwrap(accounts[0])), "the imported key stays")
        XCTAssertTrue(keychain.hasKeyData(identifier: try XCTUnwrap(accounts[2])), "the unchecked copy stays")
        let fresh = ModelContext(container)
        XCTAssertEqual(try fresh.fetchCount(FetchDescriptor<PersistentPublicKey>()), 3, "no row is deleted")
        XCTAssertEqual(try fresh.fetchCount(FetchDescriptor<PersistentIdentity>()), 1, "the identity stays")
    }

    // MARK: - Every key type the wallet derives, derived by its type

    /// Hands the resolver one recovery phrase for any wallet, in memory, so
    /// the check derives through Rust without the real Keychain.
    private final class FixedMnemonicStorage: WalletStorage {
        private let mnemonic: String

        init(mnemonic: String) {
            self.mnemonic = mnemonic
            super.init()
        }

        override func retrieveMnemonicUTF8Bytes(for walletId: Data) throws -> Data {
            Data(mnemonic.utf8)
        }

        // The resolver reads the passphrase after the mnemonic. The phrase
        // has none, and the base read would go to the Keychain.
        override func retrievePassphraseUTF8Bytes(for walletId: Data) throws -> Data? {
            nil
        }
    }

    /// The check derives each key by its own type through Rust, so the keys
    /// of the hardened tree and the P-384 tree (ML-KEM-768 and 1024, ECDSA
    /// P-384, ML-DSA-65 ECDSA P-384, ML-DSA-44 and ML-KEM-768 ECDH P-384,
    /// whose private keys are 64, 64, 48, 80, 32 and 112 bytes) are diagnosed
    /// like an ECDSA key: healthy when the Keychain holds the derived private
    /// key, usable from the recovery phrase when no copy is stored, to
    /// re-derive when the copy is wrong or stored elsewhere, and another
    /// slot's key of the type is not this slot's.
    func testTheCheckDiagnosesEveryKeyTypeTheWalletDerivesByItsType() throws {
        let phrase =
            "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about"
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId)
        let keyTypes: [KeyType] = [
            .mlKem768, .mlKem1024, .ecdsaP384, .mlDsa65EcdsaP384, .mlDsa44, .mlKem768EcdhP384,
        ]
        let derived = try keyTypes.enumerated().map { index, keyType in
            try wallet.deriveIdentityAuthKeyAtSlot(
                identityIndex: 0, keyId: UInt32(index), keyType: keyType, network: .testnet,
                storage: FixedMnemonicStorage(mnemonic: phrase))
        }
        XCTAssertEqual(derived.map(\.privateKeyData.count), [64, 64, 48, 80, 32, 112])
        XCTAssertEqual(
            derived.map(\.derivationPath),
            [
                "m/9'/1'/5'/0'/6'/0'/0'", "m/9'/1'/5'/0'/7'/0'/1'", "m/9'/1'/5'/0'/10'/0'/2'",
                "m/9'/1'/5'/0'/11'/0'/3'", "m/9'/1'/5'/0'/12'/0'/4'", "m/9'/1'/5'/0'/13'/0'/5'",
            ]
        )
        // Key 6: the ML-KEM-768 key the wallet derives at slot (0, 0), held
        // under key id 6, whose slot derives another key.
        let identityId = Data(repeating: 0x7E, count: 32)
        let snapshot = { (keyId: UInt32, keyType: KeyType, data: Data) in
            WalletKeyHealthChecker.KeySnapshot(
                identityId: identityId, keyId: keyId, keyType: keyType,
                keyTypeRaw: String(keyType.rawValue), keyTypeLabel: keyType.name,
                publicKeyData: data, walletClaimedSlot: true)
        }
        let keys = derived.enumerated().map { index, key in
            snapshot(UInt32(index), key.keyType, key.publicKeyData)
        } + [snapshot(6, .mlKem768, derived[0].publicKeyData)]

        // The Keychain holds the derived private key of keys 0 and 2 at their
        // accounts, another key's at key 4's, a copy of key 1 elsewhere, and
        // nothing for keys 3 and 5.
        let walletIdHex = walletId.toHexString()
        var keychainBytes: [String: Data] = [:]
        for index in [0, 2, 4] {
            keychainBytes["identity_privkey.\(walletIdHex).\(derived[index].derivationPath)"] =
                derived[index == 4 ? 0 : index].privateKeyData
        }
        let stored = keychainBytes
        let probes = WalletKeyHealthChecker.Probes(
            deriveAtSlot: { identityIndex, keyId, keyType, expected in
                try wallet.deriveIdentityAuthKeyAtSlot(
                    identityIndex: identityIndex, keyId: keyId, keyType: keyType,
                    expectedPublicKeyData: expected, network: .testnet,
                    storage: FixedMnemonicStorage(mnemonic: phrase))
            },
            storedPrivateKeyMatch: { _, _ in .absent },
            storedPrivateKeyMatchInAnyWallet: { key, _ in key.keyId == 1 ? .matches : .absent },
            keychainBytes: { account in .success(stored[account]) }
        )
        let outcomes = WalletKeyHealthChecker.classify(
            [WalletKeyHealthChecker.IdentitySnapshot(identityIndex: 0, keys: keys)],
            walletIdHex: walletIdHex,
            probes: probes
        )
        let byKeyId = Dictionary(uniqueKeysWithValues: outcomes.map { ($0.key.keyId, $0) })
        for keyId: UInt32 in [0, 2] {
            let outcome = try XCTUnwrap(byKeyId[keyId])
            guard case .healthy = outcome.status else {
                XCTFail("\(keyTypes[Int(keyId)].name): expected healthy, got \(outcome.status)")
                continue
            }
            XCTAssertEqual(outcome.derivedPublicKeyHex, derived[Int(keyId)].publicKeyHex)
        }
        for keyId: UInt32 in [3, 5] {
            XCTAssertEqual(byKeyId[keyId]?.status, .derived, keyTypes[Int(keyId)].name)
        }
        for keyId: UInt32 in [1, 4] {
            let outcome = try XCTUnwrap(byKeyId[keyId])
            guard case .needsRederive = outcome.status else {
                XCTFail("\(keyTypes[Int(keyId)].name): expected needsRederive, got \(outcome.status)")
                continue
            }
        }
        let otherSlot = try XCTUnwrap(byKeyId[6])
        guard case .slotMismatch = otherSlot.status else {
            return XCTFail("another slot's ML-KEM-768 key: expected slotMismatch, got \(otherSlot.status)")
        }
    }

    /// The Keychain lookups the sheet uses: key 0 has only an old-format item
    /// (`identity_privkey.<path>`), key 1 only an item filed under another
    /// wallet id, key 2 none. The first two still need a re-derive; the last
    /// is usable from the recovery phrase.
    func testOnlyAKeyWithNoStoredItemAtAllReadsAsAvailableFromTheRecoveryPhrase() throws {
        let phrase =
            "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about"
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId)
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        let service = "org.dash.key-health-tests.\(UUID().uuidString)"
        let keychain = KeychainManager(serviceName: service)
        let identity = PersistentIdentity(identityId: Data(repeating: 0x7B, count: 32), network: .testnet)
        context.insert(identity)

        var accounts: [String] = []
        defer { accounts.forEach { keychain.deleteKeyData(identifier: $0) } }
        for keyId: UInt32 in 0...2 {
            let key = try wallet.deriveIdentityAuthKeyAtSlot(
                identityIndex: 0, keyId: keyId, keyType: .ecdsaSecp256k1, network: .testnet,
                storage: FixedMnemonicStorage(mnemonic: phrase))
            let metadata = KeychainManager.IdentityPrivateKeyMetadata(
                identityId: identity.identityIdBase58, keyId: keyId,
                walletId: (keyId == 1 ? otherWalletId : walletId).toHexString(), identityIndex: 0,
                keyIndex: keyId, derivationPath: key.derivationPath,
                publicKey: key.publicKeyData.toHexString(), publicKeyHash: "",
                keyType: KeyType.ecdsaSecp256k1.rawValue, purpose: 0, securityLevel: 2)
            if keyId == 0 {
                let account = "identity_privkey.\(key.derivationPath)"
                let item: [String: Any] = [
                    kSecClass as String: kSecClassGenericPassword,
                    kSecAttrService as String: service,
                    kSecAttrAccount as String: account,
                    kSecValueData as String: key.privateKeyData,
                    kSecAttrGeneric as String: try JSONEncoder().encode(metadata),
                ]
                XCTAssertEqual(SecItemAdd(item as CFDictionary, nil), errSecSuccess)
                accounts.append(account)
            } else if keyId == 1 {
                accounts.append(try XCTUnwrap(keychain.storeIdentityPrivateKey(
                    key.privateKeyData, derivationPath: key.derivationPath, metadata: metadata)))
            }
            let row = PersistentPublicKey(
                keyId: Int32(keyId), purpose: .authentication, securityLevel: .high,
                keyType: .ecdsaSecp256k1, publicKeyData: key.publicKeyData,
                identityId: identity.identityIdBase58)
            row.walletId = walletId
            row.identityDerivationPath = key.derivationPath
            row.identity = identity
            context.insert(row)
        }
        try context.save()

        let production = WalletKeyHealthChecker.Probes.production(
            wallet: wallet, walletId: walletId, network: .testnet,
            signer: KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain),
            keychain: keychain)
        let probes = WalletKeyHealthChecker.Probes(
            deriveAtSlot: { identityIndex, keyId, keyType, expected in
                try wallet.deriveIdentityAuthKeyAtSlot(
                    identityIndex: identityIndex, keyId: keyId, keyType: keyType,
                    expectedPublicKeyData: expected, network: .testnet,
                    storage: FixedMnemonicStorage(mnemonic: phrase))
            },
            storedPrivateKeyMatch: production.storedPrivateKeyMatch,
            storedPrivateKeyMatchInAnyWallet: production.storedPrivateKeyMatchInAnyWallet,
            keychainBytes: production.keychainBytes
        )
        let statuses = WalletKeyHealthChecker.classify(
            WalletKeyHealthChecker.snapshots(of: [identity], walletId: walletId),
            walletIdHex: walletId.toHexString(), probes: probes
        ).map(\.status)
        XCTAssertEqual(statuses.count, 3)
        for (keyId, status) in statuses.prefix(2).enumerated() {
            guard case .needsRederive = status else {
                XCTFail("key \(keyId): expected needsRederive, got \(status)")
                continue
            }
        }
        XCTAssertEqual(statuses.last, .derived)
    }

    // MARK: - Joining outcomes back to the rows

    /// The check's outcomes join to the rows by identity and key id, not by
    /// position, and only while a row still holds what was checked. Key #0
    /// leaving while the check ran does not hand #0's verdict (a deletable
    /// refused copy) to #1; a key whose data, type or slot claim changed is
    /// "not checked", with nothing offered; an unchanged key keeps its
    /// verdict.
    func testOutcomesJoinTheRowsByKeyAndOnlyWhileTheRowIsUnchanged() throws {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        let identity = PersistentIdentity(identityId: Data(repeating: 0x7D, count: 32), network: .testnet)
        context.insert(identity)
        for keyId in Int32(0)...3 {
            let row = PersistentPublicKey(
                keyId: keyId, purpose: .authentication, securityLevel: .high,
                keyType: .ecdsaSecp256k1, publicKeyData: Data(repeating: UInt8(0x40 + keyId), count: 33),
                identityId: identity.identityIdBase58)
            row.walletId = walletId
            row.identityDerivationPath = "m/9'/1'/5'/0'/0'/0'/\(keyId)'"
            row.identity = identity
            context.insert(row)
        }
        try context.save()

        let checked = try XCTUnwrap(
            WalletKeyHealthChecker.snapshots(of: [identity], walletId: walletId).first).keys
        XCTAssertEqual(checked.map(\.keyId), [0, 1, 2, 3])
        let verdicts: [UInt32: WalletKeyHealth.Status] = [
            0: .storedKeyRefused(reason: "refused", canDeleteStoredCopy: true),
            1: .external(reason: "imported"),
            2: .healthy,
            3: .healthy,
        ]
        let outcomes = try checked.map { key in
            WalletKeyHealthChecker.KeyOutcome(
                key: key, status: try XCTUnwrap(verdicts[key.keyId]), derivedPublicKeyHex: "")
        }

        // While the check ran: #0 left, #2 holds other data, #3 lost its
        // slot claim.
        let rows = identity.publicKeys
        let row0 = try XCTUnwrap(rows.first { $0.keyId == 0 })
        identity.removePublicKey(withId: 0)
        context.delete(row0)
        try XCTUnwrap(rows.first { $0.keyId == 2 }).publicKeyData = Data(repeating: 0x5F, count: 33)
        try XCTUnwrap(rows.first { $0.keyId == 3 }).walletId = nil
        try context.save()

        let report = try XCTUnwrap(
            WalletKeyHealthChecker.reports(identities: [identity], outcomes: outcomes, walletId: walletId).first)
        XCTAssertEqual(report.keys.map(\.keyId), [1, 2, 3])
        let byKeyId = Dictionary(uniqueKeysWithValues: report.keys.map { ($0.keyId, $0) })
        let key1 = try XCTUnwrap(byKeyId[1])
        guard case .external = key1.status else {
            return XCTFail("key #1 keeps its own verdict, got \(key1.status)")
        }
        XCTAssertFalse(key1.offersStoredCopyDeletion, "#0's deletable verdict is not #1's")
        for keyId: UInt32 in [2, 3] {
            let key = try XCTUnwrap(byKeyId[keyId])
            guard case .unverified = key.status else {
                return XCTFail("key #\(keyId) changed during the check: expected unverified, got \(key.status)")
            }
            XCTAssertNil(WalletKeyHealthChecker.storedCopyDeletion(for: key))
        }
    }
}
