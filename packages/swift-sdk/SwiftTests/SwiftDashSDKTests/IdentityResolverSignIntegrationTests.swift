import DashSDKFFI
import SwiftData
import XCTest

@testable import SwiftDashSDK

/// End-to-end coverage of the load-bearing path the funded sim UAT was meant to
/// exercise: `KeychainSigner.signIdentityKeyOnDemand` resolves a breadcrumb row,
/// the mnemonic resolver fetches the seed from `WalletStorage`, Rust derives the
/// key of the row's type on demand at the row's path, confirms it is the row's
/// key, and signs in the type's scheme — entirely in-process, no network, no
/// stored private key. This is the derive-sign-destroy path that replaces the
/// carried private key, for ECDSA and post-quantum keys alike.
@MainActor
final class IdentityResolverSignIntegrationTests: XCTestCase {

    // Canonical BIP-39 test vector (all-zero entropy).
    private let mnemonic =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about"

    /// In-memory `WalletStorage` so the resolver path under test never
    /// touches the real macOS Keychain — CI runners often have a locked
    /// or permission-denied keychain session (`keychainError(-60008)` /
    /// `(-61)`), which is an environment failure, not what these tests
    /// cover. The lock mirrors the real storage's thread-safety: the
    /// resolver trampoline reads from a Rust worker thread.
    private final class InMemoryWalletStorage: WalletStorage {
        private var mnemonics: [Data: Data] = [:]
        private let lock = NSLock()

        override func storeMnemonic(_ mnemonic: String, for walletId: Data) throws {
            lock.lock()
            defer { lock.unlock() }
            mnemonics[walletId] = Data(mnemonic.utf8)
        }

        override func retrieveMnemonicUTF8Bytes(for walletId: Data) throws -> Data {
            lock.lock()
            defer { lock.unlock() }
            guard let data = mnemonics[walletId], !data.isEmpty else {
                throw WalletStorageError.mnemonicNotFound
            }
            return data
        }

        override func deleteMnemonic(for walletId: Data) throws {
            lock.lock()
            defer { lock.unlock() }
            mnemonics[walletId] = nil
        }

        // The resolver reads the passphrase after the mnemonic. These
        // wallets have none, and the base read would go to the Keychain.
        override func retrievePassphraseUTF8Bytes(for walletId: Data) throws -> Data? {
            nil
        }

        // `hasMnemonic` (the `canSign` preflight) delegates here.
        override func mnemonicAvailability(for walletId: Data) -> MnemonicAvailability {
            lock.lock()
            defer { lock.unlock() }
            return mnemonics[walletId] != nil ? .present : .absent
        }
    }

    /// A consistent breadcrumb (the path derives to the row's pubkey) signs via
    /// the resolver: the seed is read from the Keychain, the key is derived on
    /// demand, the binding accepts it, and a 65-byte ECDSA signature comes back —
    /// proving the resolver path carries a real signature with no stored scalar.
    func testResolverSignsForConsistentBreadcrumb() throws {
        let container = try DashModelContainer.createInMemory()
        let walletId = Data(repeating: 0x7A, count: 32)

        // Derive the identity-auth pubkey at (identity 3, key 2) from the seed so
        // the seeded row matches what the resolver derives at sign time.
        let path = try KeyDerivation.getIdentityAuthenticationPath(
            network: .testnet, identityIndex: 3, keyIndex: 2)
        let pubkey = try derivePublicKey(path: path)
        XCTAssertEqual(pubkey.count, 33, "compressed secp256k1 pubkey")

        // Seed the resolver's source: the mnemonic in WalletStorage, keyed by walletId.
        let storage = InMemoryWalletStorage()
        try storage.storeMnemonic(mnemonic, for: walletId)
        defer { try? storage.deleteMnemonic(for: walletId) }

        // Seed the breadcrumb row (no stored scalar — only the path + walletId).
        let ctx = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: 2, purpose: .authentication, securityLevel: .high,
            keyType: .ecdsaSecp256k1, publicKeyData: pubkey, identityId: "id1")
        row.walletId = walletId
        row.identityDerivationPath = path
        ctx.insert(row)
        try ctx.save()

        let signer = KeychainSigner(modelContainer: container, network: .testnet, storage: storage)

        // The preflight consults the same injected storage as the sign
        // path, so a resolver-signable key must report signable.
        XCTAssertTrue(signer.canSign(publicKey: pubkey, keyType: 0))

        let message = Data("identity state transition".utf8)
        let result = signer.signIdentityKeyOnDemand(publicKey: pubkey, keyType: 0, data: message)

        guard case .success(let signature)? = result else {
            XCTFail("expected a resolver signature, got \(String(describing: result))")
            return
        }
        // dashcore compact-recoverable ECDSA signature is 65 bytes.
        XCTAssertEqual(signature.count, 65)
    }

    /// A breadcrumb whose path does NOT derive to the row's pubkey (a corrupt /
    /// stale path) is rejected by Rust BEFORE signing (`NotFound`, reported as
    /// `derivedKeyNotTheKey`) — a `.failure` the trampoline falls back from,
    /// never a valid-but-wrong-key signature.
    func testResolverRejectsWrongPathBeforeSigning() throws {
        let container = try DashModelContainer.createInMemory()
        let walletId = Data(repeating: 0x7B, count: 32)

        let truePath = try KeyDerivation.getIdentityAuthenticationPath(
            network: .testnet, identityIndex: 3, keyIndex: 2)
        let pubkey = try derivePublicKey(path: truePath)
        // The row stores a DIFFERENT path that derives a different key.
        let wrongPath = try KeyDerivation.getIdentityAuthenticationPath(
            network: .testnet, identityIndex: 9, keyIndex: 9)

        let storage = InMemoryWalletStorage()
        try storage.storeMnemonic(mnemonic, for: walletId)
        defer { try? storage.deleteMnemonic(for: walletId) }

        let ctx = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: 2, purpose: .authentication, securityLevel: .high,
            keyType: .ecdsaSecp256k1, publicKeyData: pubkey, identityId: "id1")
        row.walletId = walletId
        row.identityDerivationPath = wrongPath
        ctx.insert(row)
        try ctx.save()

        let signer = KeychainSigner(modelContainer: container, network: .testnet, storage: storage)
        let result = signer.signIdentityKeyOnDemand(
            publicKey: pubkey, keyType: 0, data: Data("x".utf8))

        guard case .failure(.derivedKeyNotTheKey(let keyType, _))? = result else {
            XCTFail("expected binding rejection, got \(String(describing: result))")
            return
        }
        XCTAssertEqual(keyType, KeyType.ecdsaSecp256k1.rawValue)
    }

    /// A key whose breadcrumb does not derive it and that has no private key
    /// stored fails with the breadcrumb's failure, not a bare
    /// `publicKeyNotFound`: the row exists, and the derivation is why the key
    /// cannot sign. The completion code stays `signingKeyUnavailable`, so key
    /// selection treats the key as one this signer cannot use, as before.
    func testSignOnDemandReportsTheBreadcrumbFailureWhenNothingIsStored() throws {
        let container = try DashModelContainer.createInMemory()
        let walletId = Data(repeating: 0x7F, count: 32)

        let truePath = try KeyDerivation.getIdentityAuthenticationPath(
            network: .testnet, identityIndex: 3, keyIndex: 2)
        let pubkey = try derivePublicKey(path: truePath)
        let wrongPath = try KeyDerivation.getIdentityAuthenticationPath(
            network: .testnet, identityIndex: 0, keyIndex: 1)

        let storage = InMemoryWalletStorage()
        try storage.storeMnemonic(mnemonic, for: walletId)

        let ctx = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: 1, purpose: .authentication, securityLevel: .high,
            keyType: .ecdsaSecp256k1, publicKeyData: pubkey, identityId: "id1")
        row.walletId = walletId
        row.identityDerivationPath = wrongPath
        ctx.insert(row)
        try ctx.save()

        let signer = KeychainSigner(
            modelContainer: container, network: .testnet, keychain: isolatedKeychain(),
            storage: storage)
        let result = signer.signOnDemand(
            publicKey: pubkey, keyType: KeyType.ecdsaSecp256k1.rawValue, data: Data("x".utf8))

        guard case .failure(let error) = result,
            case .noPrivateKeyAfterDerivationFailed(.derivedKeyNotTheKey(let keyType, _)) = error
        else {
            return XCTFail("expected noPrivateKeyAfterDerivationFailed(derivedKeyNotTheKey), got \(result)")
        }
        XCTAssertEqual(keyType, KeyType.ecdsaSecp256k1.rawValue)
        XCTAssertEqual(
            keychainSignerCompletionErrorCode(for: error),
            KeychainSignerCompletionErrorCode.signingKeyUnavailable
        )
        XCTAssertEqual(error.diagnosticName, "noPrivateKeyAfterDerivationFailed(derivedKeyNotTheKey)")
        // The completion message names the failure by case only: no path,
        // no Rust message.
        XCTAssertEqual(
            error.errorDescription,
            "No signature for this key: its derivation breadcrumb did not sign (derivedKeyNotTheKey), "
                + "and no private key was found for it."
        )
        XCTAssertFalse(try XCTUnwrap(error.errorDescription).contains(wrongPath))
    }

    /// The lines a failed breadcrumb and an empty lookup write: the stage
    /// that failed, its case name, and the row's key id, with the key as a
    /// keyed reference and no wallet id. A key with no breadcrumb that signs
    /// with its stored private key writes no line.
    func testSignFailureLinesNameTheStageAndCarryNoIdentifiers() throws {
        let sessionDirectory = FileManager.default.temporaryDirectory
            .appendingPathComponent("identity-sign-log-\(UUID().uuidString)", isDirectory: true)
        defer {
            SDKLogger.removeFileSink()
            try? FileManager.default.removeItem(at: sessionDirectory)
        }
        XCTAssertTrue(SDKLogger.installFileSink(at: sessionDirectory, includeDebug: true))

        let walletId = Data(repeating: 0x5A, count: 32)
        let storage = InMemoryWalletStorage()
        try storage.storeMnemonic(mnemonic, for: walletId)
        let truePath = try KeyDerivation.getIdentityAuthenticationPath(
            network: .testnet, identityIndex: 3, keyIndex: 2)
        let failing = try derivePublicKey(path: truePath)

        let privateKey = Data(repeating: 0x2B, count: 32)
        let signing = try identityKeyData(privateKey: privateKey, keyType: .ecdsaSecp256k1)
        let keychain = isolatedKeychain()
        let identifier = "identity_privkey.no-breadcrumb"
        XCTAssertNotNil(keychain.storeKeyData(privateKey, identifier: identifier))
        defer { keychain.deleteKeyData(identifier: identifier) }

        let container = try DashModelContainer.createInMemory()
        let ctx = ModelContext(container)
        let failingRow = PersistentPublicKey(
            keyId: 1, purpose: .authentication, securityLevel: .high,
            keyType: .ecdsaSecp256k1, publicKeyData: failing, identityId: "id1")
        failingRow.walletId = walletId
        failingRow.identityDerivationPath = try KeyDerivation.getIdentityAuthenticationPath(
            network: .testnet, identityIndex: 0, keyIndex: 1)
        ctx.insert(failingRow)
        let signingRow = PersistentPublicKey(
            keyId: 4, purpose: .authentication, securityLevel: .high,
            keyType: .ecdsaSecp256k1, publicKeyData: signing, identityId: "id1")
        signingRow.privateKeyKeychainIdentifier = identifier
        ctx.insert(signingRow)
        try ctx.save()

        let signer = KeychainSigner(
            modelContainer: container, network: .testnet, keychain: keychain, storage: storage)
        let ecdsa = KeyType.ecdsaSecp256k1.rawValue
        guard case .success = signer.signOnDemand(publicKey: signing, keyType: ecdsa, data: Data("x".utf8)) else {
            return XCTFail("expected the stored private key to sign")
        }
        guard case .failure = signer.signOnDemand(publicKey: failing, keyType: ecdsa, data: Data("x".utf8)) else {
            return XCTFail("expected the stale breadcrumb to fail")
        }
        SDKLogger.flush()

        let log = try String(
            contentsOf: sessionDirectory.appendingPathComponent("swift/run.log"), encoding: .utf8)
        let lines = log.split(separator: "\n").map(String.init).filter { $0.contains("event=identity_sign_") }
        guard lines.count == 2 else {
            return XCTFail("expected the breadcrumb and stored-key events, got \(lines.count): \(log)")
        }
        XCTAssertTrue(lines[0].contains("event=identity_sign_breadcrumb_failed"), lines[0])
        XCTAssertTrue(lines[0].contains("reason=\"derivedKeyNotTheKey\""), lines[0])
        XCTAssertTrue(lines[0].contains("derivation_path=\"m/9'/1'/5'/0'/0'/0'/1'\""), lines[0])
        XCTAssertTrue(lines[1].contains("event=identity_sign_stored_key_not_found"), lines[1])
        XCTAssertTrue(lines[1].contains("key_id=1"), lines[1])
        XCTAssertTrue(lines[1].contains("row_has_keychain_identifier=false"), lines[1])
        let keyedReference = SDKLogFormatter.reference(SDKLogFormatter.keyedReference(failing))
        for line in lines {
            XCTAssertTrue(line.contains("key_reference=\(keyedReference)"), line)
            XCTAssertFalse(line.contains(SDKLogFormatter.reference(failing)), line)
            XCTAssertFalse(line.lowercased().contains(walletId.toHexString()), line)
            XCTAssertFalse(line.contains("wallet_has_mnemonic"), line)
        }
    }

    /// A breadcrumb whose wallet has no mnemonic, with nothing stored, fails
    /// with `noPrivateKeyAfterDerivationFailed(mnemonicMissing)`, and its
    /// completion message does not carry the wallet id.
    func testSignOnDemandKeepsTheWalletIdOutOfAMissingMnemonicFailure() throws {
        let container = try DashModelContainer.createInMemory()
        let walletId = Data(repeating: 0x6D, count: 32)
        let path = try KeyDerivation.getIdentityAuthenticationPath(
            network: .testnet, identityIndex: 3, keyIndex: 2)
        let pubkey = try derivePublicKey(path: path)

        let ctx = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: 2, purpose: .authentication, securityLevel: .high,
            keyType: .ecdsaSecp256k1, publicKeyData: pubkey, identityId: "id1")
        row.walletId = walletId
        row.identityDerivationPath = path
        ctx.insert(row)
        try ctx.save()

        let signer = KeychainSigner(
            modelContainer: container, network: .testnet, keychain: isolatedKeychain(),
            storage: InMemoryWalletStorage())
        let result = signer.signOnDemand(
            publicKey: pubkey, keyType: KeyType.ecdsaSecp256k1.rawValue, data: Data("x".utf8))

        guard case .failure(let error) = result,
            case .noPrivateKeyAfterDerivationFailed(.mnemonicMissing) = error
        else {
            return XCTFail("expected noPrivateKeyAfterDerivationFailed(mnemonicMissing), got \(result)")
        }
        XCTAssertEqual(
            keychainSignerCompletionErrorCode(for: error),
            KeychainSignerCompletionErrorCode.signingKeyUnavailable
        )
        let description = try XCTUnwrap(error.errorDescription)
        XCTAssertFalse(description.lowercased().contains(walletId.toHexString()), description)
    }

    /// A breadcrumb that does not derive the key does not stop a stored
    /// private key that is the key's from signing.
    func testAStoredKeyStillSignsAfterTheBreadcrumbFails() throws {
        let privateKey = Data(repeating: 0x2A, count: 32)
        let pubkey = try identityKeyData(privateKey: privateKey, keyType: .ecdsaSecp256k1)
        let keychain = isolatedKeychain()
        let identifier = "identity_privkey.stale-breadcrumb"
        XCTAssertNotNil(keychain.storeKeyData(privateKey, identifier: identifier))
        defer { keychain.deleteKeyData(identifier: identifier) }

        let walletId = Data(repeating: 0x6E, count: 32)
        let storage = InMemoryWalletStorage()
        try storage.storeMnemonic(mnemonic, for: walletId)

        let container = try DashModelContainer.createInMemory()
        let ctx = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: 1, purpose: .authentication, securityLevel: .high,
            keyType: .ecdsaSecp256k1, publicKeyData: pubkey, identityId: "id1")
        row.walletId = walletId
        row.identityDerivationPath = try KeyDerivation.getIdentityAuthenticationPath(
            network: .testnet, identityIndex: 0, keyIndex: 1)
        row.privateKeyKeychainIdentifier = identifier
        ctx.insert(row)
        try ctx.save()

        let sessionDirectory = FileManager.default.temporaryDirectory
            .appendingPathComponent("identity-sign-log-\(UUID().uuidString)", isDirectory: true)
        defer {
            SDKLogger.removeFileSink()
            try? FileManager.default.removeItem(at: sessionDirectory)
        }
        XCTAssertTrue(SDKLogger.installFileSink(at: sessionDirectory, includeDebug: true))

        let signer = KeychainSigner(
            modelContainer: container, network: .testnet, keychain: keychain, storage: storage)
        guard case .success(let signature) = signer.signOnDemand(
            publicKey: pubkey, keyType: KeyType.ecdsaSecp256k1.rawValue, data: Data("x".utf8))
        else {
            return XCTFail("expected the stored private key to sign")
        }
        XCTAssertEqual(signature.count, 65)

        // Only the breadcrumb stage's lines: nothing says the signature failed.
        SDKLogger.flush()
        let log = try String(
            contentsOf: sessionDirectory.appendingPathComponent("swift/run.log"), encoding: .utf8)
        let events = log.split(separator: "\n").compactMap { line -> String? in
            guard let range = line.range(of: "event=identity_sign_") else { return nil }
            return String(line[range.upperBound...].prefix { $0 != " " })
        }
        XCTAssertEqual(events, ["breadcrumb_failed"], log)
    }

    /// When the breadcrumb fails and the stored-key lookup finds a private
    /// key that is not the key's, that refusal is returned as before: only a
    /// lookup that found nothing is reported as the breadcrumb's failure.
    func testAnUnusableStoredKeyAfterTheBreadcrumbFailsIsReportedAsItself() throws {
        let path = try KeyDerivation.getIdentityAuthenticationPath(
            network: .testnet, identityIndex: 3, keyIndex: 2)
        let pubkey = try derivePublicKey(path: path)
        let walletId = Data(repeating: 0x6F, count: 32)
        let storage = InMemoryWalletStorage()
        try storage.storeMnemonic(mnemonic, for: walletId)
        let keychain = isolatedKeychain()
        let identifier = "identity_privkey.not-the-key"
        XCTAssertNotNil(keychain.storeKeyData(Data(repeating: 0x2C, count: 32), identifier: identifier))
        defer { keychain.deleteKeyData(identifier: identifier) }

        let container = try DashModelContainer.createInMemory()
        let ctx = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: 1, purpose: .authentication, securityLevel: .high,
            keyType: .ecdsaSecp256k1, publicKeyData: pubkey, identityId: "id1")
        row.walletId = walletId
        row.identityDerivationPath = try KeyDerivation.getIdentityAuthenticationPath(
            network: .testnet, identityIndex: 0, keyIndex: 1)
        row.privateKeyKeychainIdentifier = identifier
        ctx.insert(row)
        try ctx.save()

        let signer = KeychainSigner(
            modelContainer: container, network: .testnet, keychain: keychain, storage: storage)
        assertStoredPrivateKeyUnusable(
            signer.signOnDemand(
                publicKey: pubkey, keyType: KeyType.ecdsaSecp256k1.rawValue, data: Data("x".utf8)),
            keyType: KeyType.ecdsaSecp256k1.rawValue
        )
    }

    /// Every way the breadcrumb stage fails, with nothing stored: the result
    /// is `noPrivateKeyAfterDerivationFailed` of that failure with the
    /// `signingKeyUnavailable` code, and exactly two lines are written, the
    /// stage's (its case name as `reason`) and the lookup's. No line carries
    /// the wallet id.
    func testEveryBreadcrumbFailureIsReportedAndLoggedOnce() throws {
        let walletId = Data(repeating: 0x5B, count: 32)
        let seeded = InMemoryWalletStorage()
        try seeded.storeMnemonic(mnemonic, for: walletId)
        let identityPath = try KeyDerivation.getIdentityAuthenticationPath(
            network: .testnet, identityIndex: 3, keyIndex: 2)
        let ecdsaKey = try derivePublicKey(path: identityPath)
        let hash160Key = try deriveKey(
            keyType: .ecdsaHash160, identityIndex: 0, keyIndex: 2, walletId: walletId, storage: seeded)
        let ecdsa = KeyType.ecdsaSecp256k1.rawValue

        struct Case {
            let name: String
            let publicKey: Data
            let rowKeyType: KeyType
            let path: String
            let storage: WalletStorage
            let reason: String
            let logsPath: Bool
        }
        let cases = [
            Case(name: "another identity slot", publicKey: ecdsaKey, rowKeyType: .ecdsaSecp256k1,
                 path: "m/9'/1'/5'/0'/0'/0'/1'", storage: seeded,
                 reason: "derivedKeyNotTheKey", logsPath: true),
            Case(name: "not an identity path", publicKey: ecdsaKey, rowKeyType: .ecdsaSecp256k1,
                 path: "m/44'/1'/0'/0/0", storage: seeded,
                 reason: "derivedKeyNotTheKey", logsPath: true),
            Case(name: "no mnemonic", publicKey: ecdsaKey, rowKeyType: .ecdsaSecp256k1,
                 path: identityPath, storage: InMemoryWalletStorage(),
                 reason: "mnemonicMissing", logsPath: true),
            Case(name: "unparsable path", publicKey: ecdsaKey, rowKeyType: .ecdsaSecp256k1,
                 path: "not a path", storage: seeded,
                 reason: "ffiSignFailed", logsPath: true),
            Case(name: "breadcrumb of another key type", publicKey: hash160Key.publicKeyData,
                 rowKeyType: .ecdsaHash160, path: hash160Key.path, storage: seeded,
                 reason: "breadcrumbKeyTypeDiffers(requested: 0, stored: 2)", logsPath: false),
        ]

        for testCase in cases {
            let container = try DashModelContainer.createInMemory()
            let ctx = ModelContext(container)
            let row = PersistentPublicKey(
                keyId: 1, purpose: .authentication, securityLevel: .high,
                keyType: testCase.rowKeyType, publicKeyData: testCase.publicKey, identityId: "id1")
            row.walletId = walletId
            row.identityDerivationPath = testCase.path
            ctx.insert(row)
            try ctx.save()
            let signer = KeychainSigner(
                modelContainer: container, network: .testnet, keychain: isolatedKeychain(),
                storage: testCase.storage)

            var result: Result<Data, KeychainSigner.Error>?
            let lines = try capturedSignLines {
                result = signer.signOnDemand(
                    publicKey: testCase.publicKey, keyType: ecdsa, data: Data("x".utf8))
            }

            guard case .failure(let error)? = result,
                case .noPrivateKeyAfterDerivationFailed(let failure) = error
            else {
                XCTFail("\(testCase.name): expected noPrivateKeyAfterDerivationFailed, got \(String(describing: result))")
                continue
            }
            XCTAssertEqual(failure.diagnosticName, testCase.reason, testCase.name)
            XCTAssertEqual(
                keychainSignerCompletionErrorCode(for: error),
                KeychainSignerCompletionErrorCode.signingKeyUnavailable,
                testCase.name
            )
            XCTAssertEqual(lines.count, 2, "\(testCase.name): \(lines)")
            guard lines.count == 2 else { continue }
            XCTAssertTrue(lines[0].contains("event=identity_sign_breadcrumb_failed"), lines[0])
            XCTAssertTrue(lines[0].contains("reason=\"\(testCase.reason)\""), lines[0])
            XCTAssertEqual(lines[0].contains("derivation_path="), testCase.logsPath, lines[0])
            XCTAssertEqual(lines[0].contains("wallet_reference="), testCase.logsPath, lines[0])
            XCTAssertTrue(lines[1].contains("event=identity_sign_stored_key_not_found"), lines[1])
            for line in lines {
                XCTAssertFalse(line.lowercased().contains(walletId.toHexString()), line)
            }
        }
    }

    /// The lookup's line for each way nothing is found: no row, a row with
    /// no Keychain identifier, and a row whose Keychain item is gone.
    func testTheLookupLineDescribesTheRowItChecked() throws {
        let path = try KeyDerivation.getIdentityAuthenticationPath(
            network: .testnet, identityIndex: 3, keyIndex: 2)
        let pubkey = try derivePublicKey(path: path)
        let ecdsa = KeyType.ecdsaSecp256k1.rawValue

        func lookupLine(identifier: String??) throws -> String {
            let container = try DashModelContainer.createInMemory()
            if let identifier {
                let ctx = ModelContext(container)
                let row = PersistentPublicKey(
                    keyId: 6, purpose: .authentication, securityLevel: .high,
                    keyType: .ecdsaSecp256k1, publicKeyData: pubkey, identityId: "id1")
                row.privateKeyKeychainIdentifier = identifier
                ctx.insert(row)
                try ctx.save()
            }
            let signer = KeychainSigner(
                modelContainer: container, network: .testnet, keychain: isolatedKeychain(),
                storage: InMemoryWalletStorage())
            let lines = try capturedSignLines {
                _ = signer.signOnDemand(publicKey: pubkey, keyType: ecdsa, data: Data("x".utf8))
            }
            XCTAssertEqual(lines.count, 1, "\(lines)")
            // `key_id` is "none" exactly when there is no row.
            XCTAssertFalse(lines.first?.contains("row_found") ?? false, "\(lines)")
            return lines.first ?? ""
        }

        let noRow = try lookupLine(identifier: .none)
        XCTAssertTrue(noRow.contains("event=identity_sign_stored_key_not_found"), noRow)
        XCTAssertTrue(noRow.contains("key_id=\"none\""), noRow)
        XCTAssertTrue(noRow.contains("row_has_keychain_identifier=false"), noRow)

        let noIdentifier = try lookupLine(identifier: .some(nil))
        XCTAssertTrue(noIdentifier.contains("key_id=6"), noIdentifier)
        XCTAssertTrue(noIdentifier.contains("row_has_keychain_identifier=false"), noIdentifier)

        let itemGone = try lookupLine(identifier: .some("identity_privkey.gone"))
        XCTAssertTrue(itemGone.contains("key_id=6"), itemGone)
        XCTAssertTrue(itemGone.contains("row_has_keychain_identifier=true"), itemGone)
    }

    /// Only a lookup that found nothing after a failed breadcrumb reports the
    /// breadcrumb's failure; every other lookup failure, a refusal of the
    /// key's type among them, is returned as itself.
    func testOnlyAnEmptyLookupReportsTheBreadcrumbFailure() {
        let breadcrumb = KeychainSigner.Error.derivedKeyNotTheKey(keyType: 0, message: "m")
        guard case .noPrivateKeyAfterDerivationFailed(.derivedKeyNotTheKey) =
            KeychainSigner.reportedLookupFailure(.publicKeyNotFound, breadcrumbFailure: breadcrumb)
        else {
            return XCTFail("an empty lookup after a failed breadcrumb reports the breadcrumb")
        }
        guard case .publicKeyNotFound =
            KeychainSigner.reportedLookupFailure(.publicKeyNotFound, breadcrumbFailure: nil)
        else {
            return XCTFail("an empty lookup without a breadcrumb stays publicKeyNotFound")
        }
        let refused = KeychainSigner.reportedLookupFailure(
            .unsupportedKeyType(keyType: 2), breadcrumbFailure: breadcrumb)
        guard case .unsupportedKeyType(2) = refused else {
            return XCTFail("a refused key stays unsupportedKeyType, got \(refused)")
        }
        XCTAssertEqual(
            keychainSignerCompletionErrorCode(for: refused), KeychainSignerCompletionErrorCode.generic)
    }

    /// The `identity_sign_*` lines `body` writes to a sink of its own.
    private func capturedSignLines(_ body: () throws -> Void) throws -> [String] {
        let sessionDirectory = FileManager.default.temporaryDirectory
            .appendingPathComponent("identity-sign-log-\(UUID().uuidString)", isDirectory: true)
        defer {
            SDKLogger.removeFileSink()
            try? FileManager.default.removeItem(at: sessionDirectory)
        }
        XCTAssertTrue(SDKLogger.installFileSink(at: sessionDirectory, includeDebug: true))
        try body()
        SDKLogger.flush()
        let log = try String(
            contentsOf: sessionDirectory.appendingPathComponent("swift/run.log"), encoding: .utf8)
        return log.split(separator: "\n").map(String.init).filter { $0.contains("event=identity_sign_") }
    }

    /// A sign-failure line writes the key as a per-process keyed reference,
    /// never as the plain digest of its public bytes, which anyone could
    /// recompute from Platform's public keys.
    func testASignFailureLineKeysTheKeyReference() throws {
        let publicKey = Data(repeating: 0x03, count: 33)
        let fields = KeychainSigner.identitySignFailureFields(
            publicKey: publicKey, keyType: 0, extra: ["key_id": .integer(1)])
        guard case .referenceString(let keyed)? = fields["key_reference"] else {
            return XCTFail("expected a keyed reference, got \(String(describing: fields["key_reference"]))")
        }
        XCTAssertEqual(keyed, SDKLogFormatter.keyedReference(publicKey))
        XCTAssertNotEqual(keyed, SDKLogFormatter.reference(publicKey))
        guard case .integer(1)? = fields["key_id"] else {
            return XCTFail("expected the extra field to be kept")
        }
        // An extra field cannot replace the key's own fields.
        let overridden = KeychainSigner.identitySignFailureFields(
            publicKey: publicKey, keyType: 0,
            extra: ["key_reference": .reference(publicKey), "key_type": .integer(9)])
        guard case .referenceString(SDKLogFormatter.keyedReference(publicKey))? = overridden["key_reference"],
            case .unsignedInteger(0)? = overridden["key_type"]
        else {
            return XCTFail("expected the key's own fields to win, got \(overridden)")
        }
    }

    /// `publicKeyNotFound` does not claim that no row holds the key: the
    /// lookup also returns it for a row with no readable Keychain entry.
    func testPublicKeyNotFoundDoesNotClaimTheRowIsMissing() throws {
        let description = try XCTUnwrap(KeychainSigner.Error.publicKeyNotFound.errorDescription)
        XCTAssertEqual(description, "No private key was found for the supplied public-key bytes.")
    }

    /// A Keychain of its own, so the stored-key lookup never reads the host's.
    private func isolatedKeychain() -> KeychainManager {
        KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
    }

    /// A key with no breadcrumb and nothing stored still fails with
    /// `publicKeyNotFound`: there is no derivation failure to report.
    func testSignOnDemandReportsPublicKeyNotFoundWithoutABreadcrumb() throws {
        let container = try DashModelContainer.createInMemory()
        let path = try KeyDerivation.getIdentityAuthenticationPath(
            network: .testnet, identityIndex: 3, keyIndex: 2)
        let pubkey = try derivePublicKey(path: path)

        let ctx = ModelContext(container)
        ctx.insert(PersistentPublicKey(
            keyId: 1, purpose: .authentication, securityLevel: .high,
            keyType: .ecdsaSecp256k1, publicKeyData: pubkey, identityId: "id1"))
        try ctx.save()

        let signer = KeychainSigner(
            modelContainer: container, network: .testnet, keychain: isolatedKeychain(),
            storage: InMemoryWalletStorage())
        let result = signer.signOnDemand(
            publicKey: pubkey, keyType: KeyType.ecdsaSecp256k1.rawValue, data: Data("x".utf8))

        guard case .failure(.publicKeyNotFound) = result else {
            return XCTFail("expected publicKeyNotFound, got \(result)")
        }
    }

    /// A breadcrumb signs only on a signer of its own network: the mainnet
    /// identity path signs on a mainnet signer, and a testnet signer refuses
    /// it (`derivedKeyNotTheKey`), for the same row and seed.
    func testABreadcrumbSignsOnlyOnTheSignerOfItsNetwork() throws {
        let container = try DashModelContainer.createInMemory()
        let walletId = Data(repeating: 0x7C, count: 32)

        let path = try KeyDerivation.getIdentityAuthenticationPath(
            network: .mainnet, identityIndex: 0, keyIndex: 1)
        let pubkey = try derivePublicKey(path: path)

        let storage = InMemoryWalletStorage()
        try storage.storeMnemonic(mnemonic, for: walletId)
        defer { try? storage.deleteMnemonic(for: walletId) }

        let ctx = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: 1, purpose: .authentication, securityLevel: .high,
            keyType: .ecdsaSecp256k1, publicKeyData: pubkey, identityId: "id1")
        row.walletId = walletId
        row.identityDerivationPath = path
        ctx.insert(row)
        try ctx.save()

        let message = Data("contact request".utf8)
        let mainnetSigner = KeychainSigner(modelContainer: container, network: .mainnet, storage: storage)
        guard case .success(let signature)? = mainnetSigner.signIdentityKeyOnDemand(
            publicKey: pubkey, keyType: 0, data: message)
        else {
            XCTFail("a mainnet breadcrumb must sign on a mainnet signer")
            return
        }
        XCTAssertEqual(signature.count, 65)

        let testnetSigner = KeychainSigner(modelContainer: container, network: .testnet, storage: storage)
        let refused = testnetSigner.signIdentityKeyOnDemand(publicKey: pubkey, keyType: 0, data: message)
        guard case .failure(.derivedKeyNotTheKey)? = refused else {
            XCTFail("expected a refusal on a testnet signer, got \(String(describing: refused))")
            return
        }
    }

    /// Every key type the resolver signs for: a breadcrumb row whose data and
    /// path are the ones Rust derives and formats for its type at a slot (no
    /// stored private key) signs through the resolver, with a signature of
    /// the size its type's scheme makes. Swift passes the row's type, path
    /// and data; nothing is routed by key type on this side.
    func testResolverSignsEveryKeyTypeItDerivesAtItsBreadcrumb() throws {
        for (keyType, signatureSize) in [
            (KeyType.ecdsaHash160, 65),
            (KeyType.ecdsaP384, 96),
            (KeyType.mlDsa65, 3_309),
            (KeyType.slhDsaSha2128s, 7_856),
            (KeyType.mlDsa65Hash256, 5_261),
            (KeyType.mlDsa44, 2_420),
            (KeyType.mlDsa65EcdsaP384, 3_405),
            (KeyType.mlDsa65EcdsaP384Hash256, 5_406),
        ] {
            let container = try DashModelContainer.createInMemory()
            let walletId = Data(repeating: 0x7C, count: 32)
            let storage = InMemoryWalletStorage()
            try storage.storeMnemonic(mnemonic, for: walletId)

            let key = try deriveKey(
                keyType: keyType, identityIndex: 1, keyIndex: 2, walletId: walletId, storage: storage)
            XCTAssertEqual(
                key.path,
                try KeyDerivation.identityKeyDerivationPath(
                    network: .testnet, keyType: keyType.rawValue, identityIndex: 1, keyIndex: 2),
                keyType.name
            )

            let ctx = ModelContext(container)
            let row = PersistentPublicKey(
                keyId: 2, purpose: .authentication, securityLevel: .high,
                keyType: keyType, publicKeyData: key.publicKeyData, identityId: "id1")
            row.walletId = walletId
            row.identityDerivationPath = key.path
            ctx.insert(row)
            try ctx.save()

            let signer = KeychainSigner(modelContainer: container, network: .testnet, storage: storage)
            XCTAssertTrue(signer.canSign(publicKey: key.publicKeyData, keyType: keyType.rawValue), keyType.name)

            let result = signer.signIdentityKeyOnDemand(
                publicKey: key.publicKeyData,
                keyType: keyType.rawValue,
                data: Data("identity state transition".utf8)
            )
            guard case .success(let signature)? = result else {
                XCTFail("\(keyType.name): expected a resolver signature, got \(String(describing: result))")
                continue
            }
            XCTAssertEqual(signature.count, signatureSize, keyType.name)
        }
    }

    /// The keys the wallet derives but does not sign with (ML-KEM-768 and
    /// 1024, ML-KEM-768 ECDH P-384): a breadcrumb row whose data
    /// and path are the ones Rust derives and formats for its type, with the
    /// wallet's mnemonic stored, is neither preflighted nor signed, through
    /// the resolver or the stored-key path. Rust's predicates decide; Swift
    /// routes nothing by key type.
    func testNoKeyTheWalletDerivesButDoesNotSignWithIsSigned() throws {
        for keyType in [KeyType.mlKem768, .mlKem1024, .mlKem768EcdhP384] {
            let container = try DashModelContainer.createInMemory()
            let walletId = Data(repeating: 0x7D, count: 32)
            let storage = InMemoryWalletStorage()
            try storage.storeMnemonic(mnemonic, for: walletId)

            let key = try deriveKey(
                keyType: keyType, identityIndex: 1, keyIndex: 2, walletId: walletId, storage: storage)
            XCTAssertEqual(
                key.path,
                try KeyDerivation.identityKeyDerivationPath(
                    network: .testnet, keyType: keyType.rawValue, identityIndex: 1, keyIndex: 2),
                keyType.name
            )

            let ctx = ModelContext(container)
            let row = PersistentPublicKey(
                keyId: 2, purpose: .authentication, securityLevel: .high,
                keyType: keyType, publicKeyData: key.publicKeyData, identityId: "id1")
            row.walletId = walletId
            row.identityDerivationPath = key.path
            ctx.insert(row)
            try ctx.save()

            let signer = KeychainSigner(modelContainer: container, network: .testnet, storage: storage)
            XCTAssertFalse(KeychainSigner.resolverCanDeriveSign(keyType: keyType.rawValue), keyType.name)
            XCTAssertFalse(IdentityPrivateKeySigner.signsKeyType(keyType.rawValue), keyType.name)
            XCTAssertNil(
                signer.resolveIdentityKeyContext(publicKey: key.publicKeyData, keyType: keyType.rawValue),
                keyType.name
            )
            XCTAssertFalse(signer.canSign(publicKey: key.publicKeyData, keyType: keyType.rawValue), keyType.name)
            XCTAssertFalse(signer.canSign(identityPublicKey: key.publicKeyData), keyType.name)
            XCTAssertNil(
                signer.signIdentityKeyOnDemand(
                    publicKey: key.publicKeyData, keyType: keyType.rawValue, data: Data("x".utf8)),
                keyType.name
            )
            let result = signer.signOnDemand(
                publicKey: key.publicKeyData, keyType: keyType.rawValue, data: Data("x".utf8))
            guard case .failure(.unsupportedKeyType(let refused)) = result else {
                XCTFail("\(keyType.name): expected unsupportedKeyType, got \(result)")
                continue
            }
            XCTAssertEqual(refused, keyType.rawValue, keyType.name)
        }
    }

    /// An ML-DSA-65 ECDSA P-384 key the wallet derives signs through the
    /// resolver at its breadcrumb (the data and path Rust derives and formats
    /// for it, with the wallet's mnemonic stored) with no private key stored:
    /// a 3,405-byte signature. A request of another key type for the same
    /// data is never signed: the row's breadcrumb serves only its own type,
    /// and no stored private key is there to fall back to.
    func testAnMlDsa65EcdsaP384KeyTheWalletDerivesSignsAtItsBreadcrumbOnlyAsItsOwnType() throws {
        let keyType = KeyType.mlDsa65EcdsaP384
        let container = try DashModelContainer.createInMemory()
        let walletId = Data(repeating: 0x7E, count: 32)
        let storage = InMemoryWalletStorage()
        try storage.storeMnemonic(mnemonic, for: walletId)
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")

        let key = try deriveKey(
            keyType: keyType, identityIndex: 1, keyIndex: 2, walletId: walletId, storage: storage)
        XCTAssertEqual(key.publicKeyData.count, 2001)
        XCTAssertEqual(
            key.path,
            try KeyDerivation.identityKeyDerivationPath(
                network: .testnet, keyType: keyType.rawValue, identityIndex: 1, keyIndex: 2)
        )

        let ctx = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: 2, purpose: .authentication, securityLevel: .high,
            keyType: keyType, publicKeyData: key.publicKeyData, identityId: "id1")
        row.walletId = walletId
        row.identityDerivationPath = key.path
        ctx.insert(row)
        try ctx.save()

        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain, storage: storage)
        let message = Data("identity state transition".utf8)

        // The row's own type: the resolver signs at the breadcrumb.
        XCTAssertTrue(KeychainSigner.resolverCanDeriveSign(keyType: keyType.rawValue))
        XCTAssertEqual(
            signer.resolveIdentityKeyContext(publicKey: key.publicKeyData, keyType: keyType.rawValue),
            .breadcrumb(walletId: walletId, derivationPath: key.path)
        )
        XCTAssertTrue(signer.canSign(publicKey: key.publicKeyData, keyType: keyType.rawValue))
        guard case .success(let signature)? =
            signer.signIdentityKeyOnDemand(publicKey: key.publicKeyData, keyType: keyType.rawValue, data: message)
        else {
            return XCTFail("expected the resolver to sign the ML-DSA-65 ECDSA P-384 request")
        }
        XCTAssertEqual(signature.count, 3_405)
        XCTAssertEqual(
            try signer.signOnDemand(publicKey: key.publicKeyData, keyType: keyType.rawValue, data: message)
                .get().count,
            3_405
        )

        // Another type's request for the same data: nothing signs.
        let ecdsa = KeyType.ecdsaSecp256k1.rawValue
        XCTAssertEqual(
            signer.resolveIdentityKeyContext(publicKey: key.publicKeyData, keyType: ecdsa),
            .keyTypeDiffers(storedKeyType: keyType.rawValue)
        )
        XCTAssertFalse(signer.canSign(publicKey: key.publicKeyData, keyType: ecdsa))
        let resolverResult = signer.signIdentityKeyOnDemand(publicKey: key.publicKeyData, keyType: ecdsa, data: message)
        guard case .failure(.breadcrumbKeyTypeDiffers(let requestedKeyType, let storedKeyType))? = resolverResult else {
            return XCTFail("expected breadcrumbKeyTypeDiffers, got \(String(describing: resolverResult))")
        }
        XCTAssertEqual(requestedKeyType, ecdsa)
        XCTAssertEqual(storedKeyType, keyType.rawValue)
        if case .success(let other) = signer.signOnDemand(publicKey: key.publicKeyData, keyType: ecdsa, data: message) {
            XCTFail("signed \(other.count) bytes for another key type's request")
        }
    }

    /// A post-quantum row whose breadcrumb is the path of another slot, or of
    /// another key type at the same slot, gets no signature: Rust reports
    /// `NotFound` and the signer falls back.
    func testResolverRefusesAPostQuantumKeyAtAPathThatIsNotItsOwn() throws {
        let container = try DashModelContainer.createInMemory()
        let walletId = Data(repeating: 0x7D, count: 32)
        let storage = InMemoryWalletStorage()
        try storage.storeMnemonic(mnemonic, for: walletId)
        let key = try deriveKey(
            keyType: .mlDsa65, identityIndex: 1, keyIndex: 2, walletId: walletId, storage: storage)
        let otherSlot = try KeyDerivation.identityKeyDerivationPath(
            network: .testnet, keyType: KeyType.mlDsa65.rawValue, identityIndex: 1, keyIndex: 3)
        let otherType = try KeyDerivation.identityKeyDerivationPath(
            network: .testnet, keyType: KeyType.slhDsaSha2128s.rawValue, identityIndex: 1, keyIndex: 2)

        for path in [otherSlot, otherType] {
            let ctx = ModelContext(container)
            for existing in try ctx.fetch(FetchDescriptor<PersistentPublicKey>()) {
                ctx.delete(existing)
            }
            let row = PersistentPublicKey(
                keyId: 2, purpose: .authentication, securityLevel: .high,
                keyType: .mlDsa65, publicKeyData: key.publicKeyData, identityId: "id1")
            row.walletId = walletId
            row.identityDerivationPath = path
            ctx.insert(row)
            try ctx.save()

            let signer = KeychainSigner(modelContainer: container, network: .testnet, storage: storage)
            let result = signer.signIdentityKeyOnDemand(
                publicKey: key.publicKeyData, keyType: KeyType.mlDsa65.rawValue, data: Data("x".utf8))
            guard case .failure(.derivedKeyNotTheKey(let keyType, _))? = result else {
                XCTFail("\(path): expected derivedKeyNotTheKey, got \(String(describing: result))")
                continue
            }
            XCTAssertEqual(keyType, KeyType.mlDsa65.rawValue)
        }
    }

    /// The resolver signs only for the key type it was asked to sign for. An
    /// SLH-DSA-SHA2-128s row whose path and data are the ones Rust derives
    /// (a valid breadcrumb, no stored private key) signs an SLH-DSA request
    /// in its scheme, but a request of another type the resolver signs for,
    /// with the same 32 bytes, gets no signature from the resolver path: the
    /// row's type differs, so Swift asks Rust for nothing, the preflight does
    /// not report the request signable, and the fallback (no stored key)
    /// fails too. Before, the resolver substituted the row's type and
    /// returned a 7,856-byte SLH-DSA signature for the other type's request.
    func testResolverNeverSignsInTheRowsSchemeForARequestOfAnotherKeyType() throws {
        let container = try DashModelContainer.createInMemory()
        let walletId = Data(repeating: 0x7F, count: 32)
        let storage = InMemoryWalletStorage()
        try storage.storeMnemonic(mnemonic, for: walletId)
        let key = try deriveKey(
            keyType: .slhDsaSha2128s, identityIndex: 0, keyIndex: 4, walletId: walletId, storage: storage)
        XCTAssertEqual(key.publicKeyData.count, 32)

        let ctx = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: 4, purpose: .authentication, securityLevel: .high,
            keyType: .slhDsaSha2128s, publicKeyData: key.publicKeyData, identityId: "id1")
        row.walletId = walletId
        row.identityDerivationPath = key.path
        ctx.insert(row)
        try ctx.save()

        let signer = KeychainSigner(modelContainer: container, network: .testnet, storage: storage)
        let message = Data("identity state transition".utf8)

        // The row's own type: the resolver signs, in the SLH-DSA scheme.
        let slhDsa = KeyType.slhDsaSha2128s.rawValue
        XCTAssertTrue(signer.canSign(publicKey: key.publicKeyData, keyType: slhDsa))
        guard case .success(let signature)? =
            signer.signIdentityKeyOnDemand(publicKey: key.publicKeyData, keyType: slhDsa, data: message)
        else {
            return XCTFail("expected the resolver to sign the SLH-DSA-SHA2-128s request")
        }
        XCTAssertEqual(signature.count, 7_856)

        for requested in [KeyType.mlDsa65Hash256, .ecdsaSecp256k1, .ecdsaHash160, .mlDsa44] {
            XCTAssertTrue(KeychainSigner.resolverCanDeriveSign(keyType: requested.rawValue), requested.name)
            XCTAssertFalse(
                signer.canSign(publicKey: key.publicKeyData, keyType: requested.rawValue),
                "\(requested.name): the SLH-DSA row must not preflight another type's request"
            )
            let resolverResult = signer.signIdentityKeyOnDemand(
                publicKey: key.publicKeyData, keyType: requested.rawValue, data: message)
            guard case .failure(.breadcrumbKeyTypeDiffers(let requestedKeyType, let storedKeyType))? =
                resolverResult
            else {
                XCTFail("\(requested.name): expected breadcrumbKeyTypeDiffers, got \(String(describing: resolverResult))")
                continue
            }
            XCTAssertEqual(requestedKeyType, requested.rawValue)
            XCTAssertEqual(storedKeyType, slhDsa)
            XCTAssertEqual(
                keychainSignerCompletionErrorCode(for: .breadcrumbKeyTypeDiffers(
                    requestedKeyType: requestedKeyType, storedKeyType: storedKeyType)),
                KeychainSignerCompletionErrorCode.signingKeyUnavailable
            )

            // The whole sign path: no stored key to fall back to, so no
            // signature at all, and never an SLH-DSA one.
            let result = signer.signOnDemand(
                publicKey: key.publicKeyData, keyType: requested.rawValue, data: message)
            if case .success(let other) = result {
                XCTFail("\(requested.name): signed \(other.count) bytes for another key type's request")
            }
        }
    }

    /// The legacy bytes-only preflight `canSign(identityPublicKey:)` names no
    /// key type, so it reads a restored row (a breadcrumb, a mnemonic, no
    /// stored private key) in the row's own type: an `ECDSA_HASH160` or
    /// post-quantum key reports signable. A typed preflight stays strict: it
    /// answers for the type it names, and a request of another type with the
    /// same bytes is neither preflighted nor signed in the row's scheme.
    func testBytesOnlyPreflightReadsARestoredRowInItsOwnKeyType() throws {
        let message = Data("identity state transition".utf8)
        for keyType in [KeyType.ecdsaHash160, .mlDsa65] {
            let container = try DashModelContainer.createInMemory()
            let walletId = Data(repeating: 0x71, count: 32)
            let storage = InMemoryWalletStorage()
            try storage.storeMnemonic(mnemonic, for: walletId)
            let key = try deriveKey(
                keyType: keyType, identityIndex: 2, keyIndex: 1, walletId: walletId, storage: storage)

            let ctx = ModelContext(container)
            let row = PersistentPublicKey(
                keyId: 1, purpose: .authentication, securityLevel: .high,
                keyType: keyType, publicKeyData: key.publicKeyData, identityId: "id1")
            row.walletId = walletId
            row.identityDerivationPath = key.path
            ctx.insert(row)
            try ctx.save()

            let signer = KeychainSigner(modelContainer: container, network: .testnet, storage: storage)
            XCTAssertTrue(signer.canSign(identityPublicKey: key.publicKeyData), keyType.name)
            XCTAssertTrue(signer.canSign(publicKey: key.publicKeyData, keyType: keyType.rawValue), keyType.name)

            let ecdsa = KeyType.ecdsaSecp256k1.rawValue
            XCTAssertFalse(
                signer.canSign(publicKey: key.publicKeyData, keyType: ecdsa),
                "\(keyType.name): a typed ECDSA request is matched strictly"
            )
            if case .success(let signature) = signer.signOnDemand(
                publicKey: key.publicKeyData, keyType: ecdsa, data: message)
            {
                XCTFail("\(keyType.name): signed \(signature.count) bytes for an ECDSA request")
            }
            guard case .success(let signature) = signer.signOnDemand(
                publicKey: key.publicKeyData, keyType: keyType.rawValue, data: message)
            else {
                XCTFail("\(keyType.name): expected the typed request of the row's type to sign")
                continue
            }
            XCTAssertEqual(signature.count, keyType == .ecdsaHash160 ? 65 : 3_309, keyType.name)
        }
    }

    /// A row of a type Rust refuses (EdDSA) that holds the same 20 bytes as a
    /// restored `ECDSA_HASH160` key does not veto the HASH160 row's
    /// breadcrumb, whichever row the store returns first: the preflight
    /// answers as the sign path signs. The row order is not asserted here;
    /// `testThePreflightReadsTheRowsInTheOrderGiven` names it.
    func testAnUnsupportedRowFirstDoesNotVetoAMatchingBreadcrumb() throws {
        let walletId = Data(repeating: 0x72, count: 32)
        let seeded = InMemoryWalletStorage()
        try seeded.storeMnemonic(mnemonic, for: walletId)
        let key = try deriveKey(
            keyType: .ecdsaHash160, identityIndex: 0, keyIndex: 2, walletId: walletId, storage: seeded)
        XCTAssertEqual(key.publicKeyData.count, 20)
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identifier = "identity_privkey.hash160"
        XCTAssertNotNil(keychain.storeKeyData(Data(repeating: 0x42, count: 32), identifier: identifier))
        defer { keychain.deleteKeyData(identifier: identifier) }

        let container = try DashModelContainer.createInMemory()
        let ctx = ModelContext(container)
        ctx.insert(PersistentPublicKey(
            keyId: 7, purpose: .authentication, securityLevel: .high,
            keyType: .eddsa25519Hash160, publicKeyData: key.publicKeyData, identityId: "other"))
        try ctx.save()
        let hash160Row = PersistentPublicKey(
            keyId: 2, purpose: .authentication, securityLevel: .high,
            keyType: .ecdsaHash160, publicKeyData: key.publicKeyData, identityId: "id1")
        hash160Row.walletId = walletId
        hash160Row.identityDerivationPath = key.path
        hash160Row.privateKeyKeychainIdentifier = identifier
        ctx.insert(hash160Row)
        try ctx.save()

        let hash160 = KeyType.ecdsaHash160.rawValue
        let signer = KeychainSigner(
            modelContainer: container, network: .testnet, keychain: keychain, storage: seeded)
        XCTAssertTrue(signer.canSign(publicKey: key.publicKeyData, keyType: hash160))
        XCTAssertTrue(signer.canSign(identityPublicKey: key.publicKeyData))
        guard case .success(let signature) = signer.signOnDemand(
            publicKey: key.publicKeyData, keyType: hash160, data: Data("x".utf8))
        else {
            return XCTFail("expected the HASH160 breadcrumb to sign")
        }
        XCTAssertEqual(signature.count, 65)
    }

    /// The preflight's decision over the rows holding a key's data, with the
    /// row order named: a usable breadcrumb answers in either order, and an
    /// unsupported row first does not veto it. With no usable breadcrumb (no
    /// mnemonic for its wallet), the first row decides the stored-key path:
    /// the EdDSA row first refuses it, even with a stored item behind the
    /// HASH160 row, and the HASH160 row first is signable from that item.
    func testThePreflightReadsTheRowsInTheOrderGiven() throws {
        let walletId = Data(repeating: 0x73, count: 32)
        let data = Data(repeating: 0x5D, count: 20)
        let identifier = "identity_privkey.hash160"
        let container = try DashModelContainer.createInMemory()
        let ctx = ModelContext(container)
        let eddsaRow = PersistentPublicKey(
            keyId: 7, purpose: .authentication, securityLevel: .high,
            keyType: .eddsa25519Hash160, publicKeyData: data, identityId: "other")
        let hash160Row = PersistentPublicKey(
            keyId: 2, purpose: .authentication, securityLevel: .high,
            keyType: .ecdsaHash160, publicKeyData: data, identityId: "id1")
        hash160Row.walletId = walletId
        hash160Row.identityDerivationPath = "m/9'/1'/5'/0'/0'/0'/2'"
        hash160Row.privateKeyKeychainIdentifier = identifier
        ctx.insert(eddsaRow)
        ctx.insert(hash160Row)

        func preflight(_ rows: [PersistentPublicKey], _ keyType: UInt8?, mnemonic: Bool) -> Bool? {
            KeychainSigner.identityKeyPreflight(
                rows: rows,
                requestedKeyType: keyType,
                hasMnemonic: { $0 == walletId && mnemonic },
                hasStoredPrivateKey: { $0 == identifier }
            )
        }
        let hash160 = KeyType.ecdsaHash160.rawValue
        for order in [[eddsaRow, hash160Row], [hash160Row, eddsaRow]] {
            let first = order[0].keyType
            XCTAssertEqual(preflight(order, hash160, mnemonic: true), true, "first: \(first)")
            XCTAssertEqual(preflight(order, nil, mnemonic: true), true, "bytes only, first: \(first)")
        }
        XCTAssertEqual(preflight([eddsaRow, hash160Row], hash160, mnemonic: false), false)
        XCTAssertEqual(preflight([eddsaRow, hash160Row], nil, mnemonic: false), false)
        XCTAssertEqual(preflight([hash160Row, eddsaRow], hash160, mnemonic: false), true)
        XCTAssertEqual(preflight([hash160Row, eddsaRow], nil, mnemonic: false), true)
    }

    /// A breadcrumb whose wallet has no mnemonic stored reports
    /// `mnemonicMissing` (Rust's `signingKeyUnavailable` for a resolver that
    /// holds none), which the trampoline falls back from.
    func testResolverReportsAMissingMnemonic() throws {
        let container = try DashModelContainer.createInMemory()
        let walletId = Data(repeating: 0x7E, count: 32)
        let seeded = InMemoryWalletStorage()
        try seeded.storeMnemonic(mnemonic, for: walletId)
        let key = try deriveKey(
            keyType: .mlDsa65, identityIndex: 0, keyIndex: 0, walletId: walletId, storage: seeded)

        let ctx = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: 0, purpose: .authentication, securityLevel: .high,
            keyType: .mlDsa65, publicKeyData: key.publicKeyData, identityId: "id1")
        row.walletId = walletId
        row.identityDerivationPath = key.path
        ctx.insert(row)
        try ctx.save()

        let signer = KeychainSigner(
            modelContainer: container, network: .testnet, storage: InMemoryWalletStorage())
        XCTAssertFalse(signer.canSign(publicKey: key.publicKeyData, keyType: KeyType.mlDsa65.rawValue))
        let result = signer.signIdentityKeyOnDemand(
            publicKey: key.publicKeyData, keyType: KeyType.mlDsa65.rawValue, data: Data("x".utf8))
        guard case .failure(.mnemonicMissing(let walletIdHex))? = result else {
            return XCTFail("expected mnemonicMissing, got \(String(describing: result))")
        }
        XCTAssertEqual(walletIdHex, walletId.toHexString())
    }

    /// The identity key of `keyType` at the slot, as Rust derives it from
    /// `storage`'s mnemonic for `walletId`: its data and its derivation path.
    private func deriveKey(
        keyType: KeyType,
        identityIndex: UInt32,
        keyIndex: UInt32,
        walletId: Data,
        storage: WalletStorage
    ) throws -> (publicKeyData: Data, path: String) {
        let resolver = MnemonicResolver(storage: storage)
        var key = DerivedIdentityKeyFFI()
        defer { dash_sdk_derived_identity_key_free(&key) }
        let result = withExtendedLifetime(resolver) {
            walletId.withUnsafeBytes { walletBytes -> PlatformWalletFFIResult in
                dash_sdk_derive_identity_key_of_type_at_slot_with_resolver(
                    Network.testnet.ffiValue,
                    walletBytes.bindMemory(to: UInt8.self).baseAddress,
                    resolver.handle,
                    keyType.rawValue,
                    identityIndex,
                    keyIndex,
                    nil,
                    0,
                    &key
                )
            }
        }
        try result.check()
        let data = try XCTUnwrap(key.public_key_data)
        let path = try XCTUnwrap(key.derivation_path)
        return (Data(bytes: data, count: Int(key.public_key_data_len)), String(cString: path))
    }

    /// Derives the compressed public key at `path` from `mnemonic` through the
    /// platform wallet's derivation, the same one the resolver signs with.
    private func derivePublicKey(path: String) throws -> Data {
        var secretKey = [UInt8](repeating: 0, count: 32)
        var chainCode = [UInt8](repeating: 0, count: 32)
        var publicKey = [UInt8](repeating: 0, count: 33)
        let result = mnemonic.withCString { mnemonicPtr -> PlatformWalletFFIResult in
            path.withCString { pathPtr -> PlatformWalletFFIResult in
                platform_wallet_derive_ext_priv_key_from_mnemonic(
                    mnemonicPtr, nil, Network.testnet.ffiValue, pathPtr,
                    &secretKey, &chainCode, &publicKey)
            }
        }
        try result.check()
        return Data(publicKey)
    }
}
