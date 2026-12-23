import DashSDKFFI
import Security
import SwiftData
import XCTest

@testable import SwiftDashSDK

/// `KeychainSigner.importIdentityPrivateKey`, which stores a private key typed
/// in by a person for one identity key once Rust read the text and found it is
/// the key's, and links it to the key's row; and
/// `KeychainSigner.forgetIdentityPrivateKey`, which removes that key's own
/// stored copies under both account schemes and clears the row's reference,
/// keeping every copy another key or row still owns.
@MainActor
final class KeychainSignerImportedKeysTests: XCTestCase {

    private typealias StorageError = KeychainSigner.IdentityPrivateKeyStorageError

    private let privateKey = Data(repeating: 0x21, count: 32)
    private let otherPrivateKey = Data(repeating: 0x22, count: 32)
    private let identityId = Data(repeating: 0x31, count: 32)
    private let otherIdentityId = Data(repeating: 0x32, count: 32)
    private let walletId = Data(repeating: 0x7A, count: 32)
    private let otherWalletId = Data(repeating: 0x7B, count: 32)
    /// The secret 1.
    private let keyOne = Data(repeating: 0, count: 31) + Data([1])

    private struct KeyDataError: Error {
        let message: String
    }

    private func makeService() -> String {
        "org.dashfoundation.tests.\(UUID().uuidString)"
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

    private func insertIdentity(
        _ identity: Data? = nil,
        network: Network = .testnet,
        in container: ModelContainer
    ) throws {
        let context = ModelContext(container)
        context.insert(PersistentIdentity(identityId: identity ?? identityId, isLocal: true, network: network))
        try context.save()
    }

    /// A row of identity `identity`'s key `keyId`, of `keyType`, holding
    /// `data`, whose private key reference is `identifier`.
    private func insertRow(
        _ keyType: KeyType,
        data: Data,
        keyId: UInt32,
        identity: Data? = nil,
        identifier: String? = nil,
        in container: ModelContainer
    ) throws {
        let context = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: Int32(bitPattern: keyId), purpose: .authentication, securityLevel: .high,
            keyType: keyType, publicKeyData: data, identityId: (identity ?? identityId).toBase58String())
        row.privateKeyKeychainIdentifier = identifier
        context.insert(row)
        try context.save()
    }

    /// The row of identity `identity`'s key `keyId`, read in a fresh context.
    private func row(_ keyId: UInt32, identity: Data? = nil, in container: ModelContainer) throws -> PersistentPublicKey {
        let identityIdBase58 = (identity ?? identityId).toBase58String()
        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>())
        return try XCTUnwrap(rows.first {
            UInt32(bitPattern: $0.keyId) == keyId && $0.identityId == identityIdBase58
        })
    }

    private func setReference(
        _ identifier: String?,
        keyId: UInt32,
        identity: Data? = nil,
        in container: ModelContainer
    ) throws {
        let context = ModelContext(container)
        let identityIdBase58 = (identity ?? identityId).toBase58String()
        let rows = try context.fetch(FetchDescriptor<PersistentPublicKey>())
        let row = try XCTUnwrap(rows.first {
            UInt32(bitPattern: $0.keyId) == keyId && $0.identityId == identityIdBase58
        })
        row.privateKeyKeychainIdentifier = identifier
        try context.save()
    }

    /// Stores `stored` as an identity private key item whose metadata names
    /// identity `identity` (Base58), key `keyId`, key data `data` and wallet
    /// `wallet`, as registration and Add Key write it. Returns its account.
    private func storeIdentityItem(
        _ stored: Data,
        keyType: KeyType,
        data: Data,
        keyId: UInt32,
        identity: Data? = nil,
        wallet: Data? = nil,
        in keychain: KeychainManager
    ) throws -> String {
        let path = "m/9'/1'/5'/0'/0'/0'/\(keyId)'"
        let metadata = KeychainManager.IdentityPrivateKeyMetadata(
            identityId: (identity ?? identityId).toBase58String(), keyId: keyId,
            walletId: (wallet ?? walletId).toHexString(), identityIndex: 0, keyIndex: keyId,
            derivationPath: path, publicKey: data.toHexString(), publicKeyHash: "",
            keyType: keyType.rawValue, purpose: 0, securityLevel: 2)
        return try XCTUnwrap(keychain.storeIdentityPrivateKey(stored, derivationPath: path, metadata: metadata))
    }

    private func importAccount(_ keyId: UInt32, identity: Data? = nil) -> String {
        "privkey_\((identity ?? identityId).toHexString())_\(keyId)"
    }

    private func match(
        _ signer: KeychainSigner,
        _ keyType: KeyType,
        _ data: Data,
        keyId: UInt32
    ) -> KeychainSigner.StoredPrivateKeyMatch {
        signer.storedPrivateKeyMatch(identityId: identityId, keyId: keyId, publicKey: data, keyType: keyType.rawValue)
    }

    // MARK: - Import

    /// Text Rust does not read as a private key is refused first, before the
    /// key's row is looked up and before anything is written.
    func testTextRustRefusesIsRefusedBeforeAnyKeychainWrite() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: makeService())
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)

        // No identity stored at all: the text is still judged first.
        for text in ["not a private key", String(repeating: "zz", count: 32), "21\u{0}21"] {
            XCTAssertThrowsError(try signer.importIdentityPrivateKey(text, identityId: identityId, keyId: 2)) { error in
                guard case SDKError.invalidParameter = error else {
                    return XCTFail("expected Rust's refusal of the text, got \(error)")
                }
            }
        }

        try insertIdentity(in: container)
        try insertRow(.ecdsaSecp256k1, data: data, keyId: 2, in: container)
        XCTAssertThrowsError(try signer.importIdentityPrivateKey("not a private key", identityId: identityId, keyId: 2)) {
            guard case SDKError.invalidParameter = $0 else { return XCTFail("got \($0)") }
        }
        XCTAssertFalse(keychain.hasKeyData(identifier: importAccount(2)))
        XCTAssertNil(try row(2, in: container).privateKeyKeychainIdentifier)
        XCTAssertEqual(match(signer, .ecdsaSecp256k1, data, keyId: 2), .absent)
    }

    /// Another key's private key is refused with an error that names the key
    /// and not the text, and nothing is written: a valid copy already stored
    /// under the import account stays.
    func testAPrivateKeyOfAnotherKeyIsRefusedAndNothingIsWritten() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: makeService())
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        try insertIdentity(in: container)
        try insertRow(.ecdsaSecp256k1, data: data, keyId: 2, in: container)
        defer { keychain.deleteKeyData(identifier: importAccount(2)) }

        let wrongText = otherPrivateKey.toHexString()
        XCTAssertThrowsError(try signer.importIdentityPrivateKey(wrongText, identityId: identityId, keyId: 2)) { error in
            XCTAssertEqual(error as? StorageError, .privateKeyNotTheKeys(keyId: 2))
            XCTAssertFalse(error.localizedDescription.contains(wrongText), "the text is never echoed")
        }
        XCTAssertFalse(keychain.hasKeyData(identifier: importAccount(2)))
        XCTAssertNil(try row(2, in: container).privateKeyKeychainIdentifier)

        XCTAssertNotNil(keychain.storePrivateKeyNonisolated(privateKey, identityId: identityId, keyIndex: 2))
        XCTAssertThrowsError(try signer.importIdentityPrivateKey(wrongText, identityId: identityId, keyId: 2))
        XCTAssertEqual(keychain.retrieveKeyData(identifier: importAccount(2)), privateKey, "the valid copy stays")
    }

    /// An imported private key, typed as hex or as WIF, is stored under the
    /// key's import account and recorded on the key's row: the stored-key
    /// check finds it as the key's own copy, the preflight reports the key
    /// signable, and the signer signs with it.
    func testAnImportedKeyIsTheKeysOwnCopyAndSigns() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: makeService())
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        let hash160Data = try keyData(.ecdsaHash160, privateKey: keyOne)
        try insertIdentity(in: container)
        try insertRow(.ecdsaSecp256k1, data: data, keyId: 2, in: container)
        try insertRow(.ecdsaHash160, data: hash160Data, keyId: 3, in: container)
        defer {
            keychain.deleteKeyData(identifier: importAccount(2))
            keychain.deleteKeyData(identifier: importAccount(3))
        }
        XCTAssertFalse(signer.canSign(identityPublicKey: data))

        let account = try signer.importIdentityPrivateKey(
            "  \(privateKey.toHexString())\n", identityId: identityId, keyId: 2)
        XCTAssertEqual(account, importAccount(2))
        XCTAssertEqual(try row(2, in: container).privateKeyKeychainIdentifier, account)
        XCTAssertEqual(keychain.retrieveKeyData(identifier: account), privateKey)
        XCTAssertEqual(match(signer, .ecdsaSecp256k1, data, keyId: 2), .matches)
        XCTAssertTrue(signer.canSign(identityPublicKey: data))
        guard case .success(let signature) = signer.signOnDemand(
            publicKey: data, keyType: KeyType.ecdsaSecp256k1.rawValue, data: Data("message".utf8))
        else {
            return XCTFail("the imported key signs")
        }
        XCTAssertEqual(signature.count, 65)

        // The secret 1 as a compressed testnet WIF, as a person would type it.
        let keyOneTestnetWif = try XCTUnwrap(WIFParser.encodeToWIF(keyOne, network: .testnet))
        XCTAssertEqual(
            try signer.importIdentityPrivateKey(keyOneTestnetWif, identityId: identityId, keyId: 3),
            importAccount(3))
        XCTAssertEqual(match(signer, .ecdsaHash160, hash160Data, keyId: 3), .matches)
        XCTAssertEqual(keychain.retrieveKeyData(identifier: importAccount(3)), keyOne)
    }

    /// A stale copy under the key's import account (another key's private
    /// key) is replaced by the imported one, leaving one item.
    func testAnImportReplacesAStaleCopyUnderTheImportAccount() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: makeService())
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        let stale = try XCTUnwrap(keychain.storePrivateKeyNonisolated(otherPrivateKey, identityId: identityId, keyIndex: 2))
        defer { keychain.deleteKeyData(identifier: stale) }
        try insertIdentity(in: container)
        try insertRow(.ecdsaSecp256k1, data: data, keyId: 2, identifier: stale, in: container)
        XCTAssertEqual(match(signer, .ecdsaSecp256k1, data, keyId: 2), .doesNotMatch)

        XCTAssertEqual(try signer.importIdentityPrivateKey(privateKey.toHexString(), identityId: identityId, keyId: 2), stale)
        XCTAssertEqual(match(signer, .ecdsaSecp256k1, data, keyId: 2), .matches)
        XCTAssertEqual(keychain.retrieveKeyData(identifier: stale), privateKey)
        XCTAssertEqual(try keychain.storedKeyItems(account: stale).get().count, 1)
    }

    /// The key must be stored for the signer's network, and be one row:
    /// otherwise nothing is checked or written.
    func testAKeyNotStoredOnceForTheSignersNetworkIsRefused() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: makeService())
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        try insertIdentity(network: .mainnet, in: container)
        try insertRow(.ecdsaSecp256k1, data: data, keyId: 2, in: container)
        let text = privateKey.toHexString()

        let testnetSigner = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        XCTAssertThrowsError(try testnetSigner.importIdentityPrivateKey(text, identityId: identityId, keyId: 2)) {
            XCTAssertEqual($0 as? StorageError, .keyNotFound(identityIdHex: self.identityId.toHexString(), keyId: 2))
        }
        XCTAssertThrowsError(try testnetSigner.forgetIdentityPrivateKey(identityId: identityId, keyId: 2)) {
            XCTAssertEqual($0 as? StorageError, .keyNotFound(identityIdHex: self.identityId.toHexString(), keyId: 2))
        }
        let mainnetSigner = KeychainSigner(modelContainer: container, network: .mainnet, keychain: keychain)
        XCTAssertThrowsError(try mainnetSigner.importIdentityPrivateKey(text, identityId: identityId, keyId: 9)) {
            XCTAssertEqual($0 as? StorageError, .keyNotFound(identityIdHex: self.identityId.toHexString(), keyId: 9))
        }
        try insertRow(.ecdsaSecp256k1, data: data, keyId: 2, in: container)
        XCTAssertThrowsError(try mainnetSigner.importIdentityPrivateKey(text, identityId: identityId, keyId: 2)) {
            XCTAssertEqual($0 as? StorageError, .keyNotUnique(identityIdHex: self.identityId.toHexString(), keyId: 2))
        }
        XCTAssertFalse(keychain.hasKeyData(identifier: importAccount(2)))
    }

    // MARK: - Forget

    /// Forget deletes the key's import account and its identity private key
    /// item, clears the row's reference, and then finds nothing more.
    func testForgetRemovesTheKeysCopiesUnderBothSchemesAndClearsItsReference() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: makeService())
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        let itemAccount = try storeIdentityItem(privateKey, keyType: .ecdsaSecp256k1, data: data, keyId: 2, in: keychain)
        let imported = try XCTUnwrap(keychain.storePrivateKeyNonisolated(privateKey, identityId: identityId, keyIndex: 2))
        defer {
            keychain.deleteKeyData(identifier: itemAccount)
            keychain.deleteKeyData(identifier: imported)
        }
        try insertIdentity(in: container)
        try insertRow(.ecdsaSecp256k1, data: data, keyId: 2, identifier: itemAccount, in: container)

        XCTAssertTrue(try signer.forgetIdentityPrivateKey(identityId: identityId, keyId: 2))
        XCTAssertFalse(keychain.hasKeyData(identifier: itemAccount))
        XCTAssertFalse(keychain.hasKeyData(identifier: imported))
        XCTAssertNil(try row(2, in: container).privateKeyKeychainIdentifier)
        XCTAssertEqual(match(signer, .ecdsaSecp256k1, data, keyId: 2), .absent)
        XCTAssertFalse(signer.canSign(identityPublicKey: data))
        XCTAssertFalse(try signer.forgetIdentityPrivateKey(identityId: identityId, keyId: 2), "nothing is left")

        // Import then forget.
        try signer.importIdentityPrivateKey(privateKey.toHexString(), identityId: identityId, keyId: 2)
        XCTAssertTrue(try signer.forgetIdentityPrivateKey(identityId: identityId, keyId: 2))
        XCTAssertFalse(keychain.hasKeyData(identifier: imported))
        XCTAssertNil(try row(2, in: container).privateKeyKeychainIdentifier)
    }

    /// Forget keeps what is not the key's own: another identity's item for the
    /// same key data and key id, another key's import account, and a copy of
    /// the key that another row's reference names (that row still reads it).
    func testForgetKeepsCopiesOfOtherKeysAndCopiesAnotherRowReferences() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: makeService())
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        let ownItem = try storeIdentityItem(privateKey, keyType: .ecdsaSecp256k1, data: data, keyId: 2, in: keychain)
        let otherIdentityItem = try storeIdentityItem(
            privateKey, keyType: .ecdsaSecp256k1, data: data, keyId: 2, identity: otherIdentityId,
            wallet: otherWalletId, in: keychain)
        let ownImport = try XCTUnwrap(keychain.storePrivateKeyNonisolated(privateKey, identityId: identityId, keyIndex: 2))
        let otherKeyImport = try XCTUnwrap(
            keychain.storePrivateKeyNonisolated(otherPrivateKey, identityId: identityId, keyIndex: 3))
        defer {
            for account in [ownItem, otherIdentityItem, ownImport, otherKeyImport] {
                keychain.deleteKeyData(identifier: account)
            }
        }
        try insertIdentity(in: container)
        try insertIdentity(otherIdentityId, in: container)
        try insertRow(.ecdsaSecp256k1, data: data, keyId: 2, identifier: ownItem, in: container)
        try insertRow(
            .ecdsaSecp256k1, data: data, keyId: 2, identity: otherIdentityId, identifier: otherIdentityItem,
            in: container)

        XCTAssertTrue(try signer.forgetIdentityPrivateKey(identityId: identityId, keyId: 2))
        XCTAssertFalse(keychain.hasKeyData(identifier: ownItem))
        XCTAssertFalse(keychain.hasKeyData(identifier: ownImport))
        XCTAssertTrue(keychain.hasKeyData(identifier: otherIdentityItem), "the other identity's copy stays")
        XCTAssertTrue(keychain.hasKeyData(identifier: otherKeyImport), "another key's import stays")
        XCTAssertEqual(try row(2, identity: otherIdentityId, in: container).privateKeyKeychainIdentifier, otherIdentityItem)

        // The key's own copy, which the other identity's row adopted by its
        // bytes: kept, as that row reads it; this row's reference is cleared.
        let adopted = try storeIdentityItem(privateKey, keyType: .ecdsaSecp256k1, data: data, keyId: 2, in: keychain)
        try setReference(adopted, keyId: 2, in: container)
        try setReference(adopted, keyId: 2, identity: otherIdentityId, in: container)
        XCTAssertFalse(try signer.forgetIdentityPrivateKey(identityId: identityId, keyId: 2))
        XCTAssertTrue(keychain.hasKeyData(identifier: adopted))
        XCTAssertNil(try row(2, in: container).privateKeyKeychainIdentifier)
        XCTAssertEqual(try row(2, identity: otherIdentityId, in: container).privateKeyKeychainIdentifier, adopted)
    }

    /// A Keychain that cannot be read (a locked device) is never reported as
    /// nothing stored: forget throws and keeps the item and the reference,
    /// whether every read fails or only the read of the secret does.
    func testForgetOnAKeychainThatCannotBeReadThrowsAndKeepsEverything() throws {
        let container = try DashModelContainer.createInMemory()
        let service = makeService()
        let writer = KeychainManager(serviceName: service)
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        let imported = try XCTUnwrap(writer.storePrivateKeyNonisolated(privateKey, identityId: identityId, keyIndex: 2))
        defer { writer.deleteKeyData(identifier: imported) }
        try insertIdentity(in: container)
        try insertRow(.ecdsaSecp256k1, data: data, keyId: 2, identifier: imported, in: container)

        let locked = KeychainManager(serviceName: service, copyMatching: { _, _ in errSecInteractionNotAllowed })
        let secretLocked = KeychainManager(serviceName: service, copyMatching: { query, result in
            if (query as NSDictionary)[kSecReturnData as String] != nil {
                return errSecInteractionNotAllowed
            }
            return SecItemCopyMatching(query, result)
        })
        for keychain in [locked, secretLocked] {
            let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
            XCTAssertThrowsError(try signer.forgetIdentityPrivateKey(identityId: identityId, keyId: 2)) {
                XCTAssertEqual($0 as? StorageError, .keychainUnreadable(status: errSecInteractionNotAllowed))
            }
            XCTAssertTrue(writer.hasKeyData(identifier: imported))
            XCTAssertEqual(try row(2, in: container).privateKeyKeychainIdentifier, imported)
        }
    }

    /// A reference naming an item that is gone is cleared, and nothing is
    /// reported removed.
    func testForgetWithNothingStoredClearsAStaleReference() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: makeService())
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        try insertIdentity(in: container)
        try insertRow(.ecdsaSecp256k1, data: data, keyId: 2, identifier: importAccount(2), in: container)

        XCTAssertFalse(try signer.forgetIdentityPrivateKey(identityId: identityId, keyId: 2))
        XCTAssertNil(try row(2, in: container).privateKeyKeychainIdentifier)
    }
}
