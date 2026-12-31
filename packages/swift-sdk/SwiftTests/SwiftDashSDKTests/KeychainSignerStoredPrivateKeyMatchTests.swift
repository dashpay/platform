import DashSDKFFI
import Security
import SwiftData
import XCTest

@testable import SwiftDashSDK

/// `KeychainSigner.storedPrivateKeyMatch`, Rust's check of the private key
/// stored on this device for one identity key (named by its identity and key
/// id), made without signing, for every key type a private key belongs to
/// (EdDSA, BLS, ML-KEM and ML-KEM-768 ECDH P-384 included, which the signer
/// does not sign with, and ECDSA P-384 and ML-DSA-65 ECDSA P-384, which it
/// does; their private keys are 32, 64, 112, 48 and 80 bytes); and
/// `deleteStoredPrivateKeyThatDoesNotMatch`, which deletes only that key's own
/// stored copy, only while Rust refuses it, and only that one Keychain item.
@MainActor
final class KeychainSignerStoredPrivateKeyMatchTests: XCTestCase {

    private let privateKey = Data(repeating: 0x21, count: 32)
    private let otherPrivateKey = Data(repeating: 0x22, count: 32)
    private let walletId = Data(repeating: 0x7A, count: 32)
    private let otherWalletId = Data(repeating: 0x7B, count: 32)
    private let identityId = Data(repeating: 0x31, count: 32)
    private let otherIdentityId = Data(repeating: 0x32, count: 32)

    private struct KeyDataError: Error {
        let message: String
    }

    private func makeKeychain() -> KeychainManager {
        KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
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

    /// The derivation path a test stores key `keyId` under; any distinct
    /// string serves, the check does not derive.
    private func path(_ keyId: UInt32, _ tag: String = "") -> String {
        "m/9'/1'/5'/0'/0'/0'/\(keyId)'\(tag)"
    }

    /// A row of identity `identity`'s key `keyId`, of `keyType`, holding
    /// `data`, whose private key is the Keychain item `identifier`, claimed
    /// by `wallet` when one is given.
    @discardableResult
    private func insertRow(
        _ keyType: KeyType,
        data: Data,
        keyId: UInt32,
        identity: Data? = nil,
        identifier: String?,
        wallet: Data? = nil,
        in container: ModelContainer
    ) throws -> PersistentPublicKey {
        let context = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: Int32(bitPattern: keyId), purpose: .authentication, securityLevel: .high,
            keyType: keyType, publicKeyData: data, identityId: (identity ?? identityId).toBase58String())
        row.privateKeyKeychainIdentifier = identifier
        row.walletId = wallet
        row.identityDerivationPath = wallet.map { _ in path(keyId) }
        context.insert(row)
        try context.save()
        return row
    }

    /// Stores `stored` as an identity private key item whose metadata names
    /// identity `identityName` (Base58, or `pending`), key `keyId`, key data
    /// `data` and wallet `wallet`, as registration and Add Key write it.
    /// Returns its account.
    @discardableResult
    private func storeItem(
        _ stored: Data,
        keyType: KeyType,
        data: Data,
        keyId: UInt32,
        identityName: String? = nil,
        wallet: Data? = nil,
        pathTag: String = "",
        in keychain: KeychainManager
    ) throws -> String {
        let metadata = KeychainManager.IdentityPrivateKeyMetadata(
            identityId: identityName ?? identityId.toBase58String(), keyId: keyId,
            walletId: (wallet ?? walletId).toHexString(), identityIndex: 0, keyIndex: keyId,
            derivationPath: path(keyId, pathTag), publicKey: data.toHexString(), publicKeyHash: "",
            keyType: keyType.rawValue, purpose: 0, securityLevel: 2)
        return try XCTUnwrap(keychain.storeIdentityPrivateKey(
            stored, derivationPath: path(keyId, pathTag), metadata: metadata))
    }

    /// The account `storeItem` writes key `keyId` of `wallet` under.
    private func account(_ keyId: UInt32, wallet: Data? = nil, pathTag: String = "") -> String {
        "identity_privkey.\((wallet ?? walletId).toHexString()).\(path(keyId, pathTag))"
    }

    private func match(
        _ signer: KeychainSigner,
        _ keyType: KeyType,
        _ data: Data,
        keyId: UInt32,
        identity: Data? = nil,
        wallet: Data? = nil
    ) -> KeychainSigner.StoredPrivateKeyMatch {
        signer.storedPrivateKeyMatch(
            identityId: identity ?? identityId, keyId: keyId, publicKey: data,
            keyType: keyType.rawValue, walletId: wallet)
    }

    private func delete(
        _ signer: KeychainSigner,
        _ keyType: KeyType,
        _ data: Data,
        keyId: UInt32,
        identity: Data? = nil,
        wallet: Data? = nil
    ) -> Bool {
        signer.deleteStoredPrivateKeyThatDoesNotMatch(
            identityId: identity ?? identityId, keyId: keyId, publicKey: data,
            keyType: keyType.rawValue, walletId: wallet ?? walletId)
    }

    /// For every key type a private key belongs to, the key's own stored
    /// private key matches and another key's does not, EdDSA and BLS included
    /// (checked, not refused for the signer's sake); a key with nothing
    /// stored is absent.
    func testStoredPrivateKeyMatchAnswersForEveryKeyType() throws {
        for keyType in [
            KeyType.ecdsaSecp256k1, .ecdsaHash160, .eddsa25519Hash160, .bls12_381,
            .mlDsa65, .slhDsaSha2128s, .mlDsa65Hash256, .mlDsa44,
        ] {
            let container = try DashModelContainer.createInMemory()
            let keychain = makeKeychain()
            let data = try keyData(keyType, privateKey: privateKey)
            try insertRow(keyType, data: data, keyId: 0, identifier: account(0), in: container)
            let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
            defer { keychain.deleteKeyData(identifier: account(0)) }

            XCTAssertEqual(match(signer, keyType, data, keyId: 0), .absent, keyType.name)
            try storeItem(privateKey, keyType: keyType, data: data, keyId: 0, in: keychain)
            XCTAssertEqual(match(signer, keyType, data, keyId: 0), .matches, keyType.name)
            try storeItem(otherPrivateKey, keyType: keyType, data: data, keyId: 0, in: keychain)
            XCTAssertEqual(match(signer, keyType, data, keyId: 0), .doesNotMatch, keyType.name)
        }
    }

    /// An ML-KEM key's private key is its 64 byte seed, an ECDSA P-384 key's
    /// its 48 byte scalar, and an ML-DSA-65 ECDSA P-384 key's the 32 byte
    /// ML-DSA-65 seed then the 48 byte P-384 scalar (80 bytes), and an
    /// ML-KEM-768 ECDH P-384 key's the 64 byte ML-KEM seed then the 48 byte
    /// P-384 scalar (112 bytes): each is
    /// stored, read back whole and matches, and a 32 byte private key does
    /// not. A script hash key cannot be checked against a stored private key,
    /// which is never a mismatch.
    func testStoredPrivateKeyMatchChecksAnMlKemSeedAndCannotCheckAScriptHash() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        let seed = Data(repeating: 0x21, count: 64)
        let mlKemData = try keyData(.mlKem768, privateKey: seed)
        let scriptHash = Data(repeating: 0x5C, count: 20)
        try insertRow(.mlKem768, data: mlKemData, keyId: 0, identifier: account(0), wallet: walletId, in: container)
        try insertRow(.bip13ScriptHash, data: scriptHash, keyId: 1, identifier: account(1), wallet: walletId, in: container)
        defer {
            keychain.deleteKeyData(identifier: account(0))
            keychain.deleteKeyData(identifier: account(1))
        }
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        try storeItem(seed, keyType: .mlKem768, data: mlKemData, keyId: 0, in: keychain)
        XCTAssertEqual(match(signer, .mlKem768, mlKemData, keyId: 0), .matches)
        try storeItem(privateKey, keyType: .mlKem768, data: mlKemData, keyId: 0, in: keychain)
        XCTAssertEqual(match(signer, .mlKem768, mlKemData, keyId: 0), .doesNotMatch)

        let p384Scalar = Data(repeating: 0x21, count: 48)
        let p384Data = try keyData(.ecdsaP384, privateKey: p384Scalar)
        try insertRow(.ecdsaP384, data: p384Data, keyId: 2, identifier: account(2), in: container)
        defer { keychain.deleteKeyData(identifier: account(2)) }
        try storeItem(p384Scalar, keyType: .ecdsaP384, data: p384Data, keyId: 2, in: keychain)
        XCTAssertEqual(match(signer, .ecdsaP384, p384Data, keyId: 2), .matches)
        try storeItem(privateKey, keyType: .ecdsaP384, data: p384Data, keyId: 2, in: keychain)
        XCTAssertEqual(match(signer, .ecdsaP384, p384Data, keyId: 2), .doesNotMatch)

        let compositeKey = Data(repeating: 0x21, count: 80)
        let compositeData = try keyData(.mlDsa65EcdsaP384, privateKey: compositeKey)
        try insertRow(.mlDsa65EcdsaP384, data: compositeData, keyId: 3, identifier: account(3), in: container)
        defer { keychain.deleteKeyData(identifier: account(3)) }
        try storeItem(compositeKey, keyType: .mlDsa65EcdsaP384, data: compositeData, keyId: 3, in: keychain)
        XCTAssertEqual(keychain.retrieveKeyData(identifier: account(3)), compositeKey, "read back whole")
        XCTAssertEqual(match(signer, .mlDsa65EcdsaP384, compositeData, keyId: 3), .matches)
        try storeItem(privateKey, keyType: .mlDsa65EcdsaP384, data: compositeData, keyId: 3, in: keychain)
        XCTAssertEqual(match(signer, .mlDsa65EcdsaP384, compositeData, keyId: 3), .doesNotMatch)

        // The hash of that composite key takes the same 80 bytes.
        let hashedData = try keyData(.mlDsa65EcdsaP384Hash256, privateKey: compositeKey)
        XCTAssertEqual(hashedData.count, 32)
        try insertRow(.mlDsa65EcdsaP384Hash256, data: hashedData, keyId: 5, identifier: account(5), in: container)
        defer { keychain.deleteKeyData(identifier: account(5)) }
        try storeItem(compositeKey, keyType: .mlDsa65EcdsaP384Hash256, data: hashedData, keyId: 5, in: keychain)
        XCTAssertEqual(match(signer, .mlDsa65EcdsaP384Hash256, hashedData, keyId: 5), .matches)
        try storeItem(privateKey, keyType: .mlDsa65EcdsaP384Hash256, data: hashedData, keyId: 5, in: keychain)
        XCTAssertEqual(match(signer, .mlDsa65EcdsaP384Hash256, hashedData, keyId: 5), .doesNotMatch)

        let kemCompositeKey = Data(repeating: 0x21, count: 112)
        let kemCompositeData = try keyData(.mlKem768EcdhP384, privateKey: kemCompositeKey)
        XCTAssertEqual(kemCompositeData.count, 1233)
        try insertRow(.mlKem768EcdhP384, data: kemCompositeData, keyId: 4, identifier: account(4), in: container)
        defer { keychain.deleteKeyData(identifier: account(4)) }
        try storeItem(kemCompositeKey, keyType: .mlKem768EcdhP384, data: kemCompositeData, keyId: 4, in: keychain)
        XCTAssertEqual(keychain.retrieveKeyData(identifier: account(4)), kemCompositeKey, "read back whole")
        XCTAssertEqual(match(signer, .mlKem768EcdhP384, kemCompositeData, keyId: 4), .matches)
        try storeItem(privateKey, keyType: .mlKem768EcdhP384, data: kemCompositeData, keyId: 4, in: keychain)
        XCTAssertEqual(match(signer, .mlKem768EcdhP384, kemCompositeData, keyId: 4), .doesNotMatch)

        try storeItem(privateKey, keyType: .bip13ScriptHash, data: scriptHash, keyId: 1, in: keychain)
        XCTAssertEqual(match(signer, .bip13ScriptHash, scriptHash, keyId: 1), .cannotCheck)
        XCTAssertFalse(
            delete(signer, .bip13ScriptHash, scriptHash, keyId: 1),
            "a copy Rust cannot check is kept"
        )
        XCTAssertTrue(keychain.hasKeyData(identifier: account(1)))
    }

    /// The delete removes the key's own stored copy Rust refuses and nothing
    /// else: a sibling key's matching copy (an imported EdDSA key) stays, a
    /// call for that matching key deletes nothing, and a key with nothing
    /// stored deletes nothing.
    func testDeleteRemovesOnlyTheStoredCopyRustRefuses() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        let eddsaData = try keyData(.eddsa25519Hash160, privateKey: privateKey)
        let mlDsaData = try keyData(.mlDsa65, privateKey: privateKey)
        try insertRow(.eddsa25519Hash160, data: eddsaData, keyId: 0, identifier: account(0), wallet: walletId, in: container)
        try insertRow(.mlDsa65, data: mlDsaData, keyId: 1, identifier: account(1), wallet: walletId, in: container)
        try storeItem(privateKey, keyType: .eddsa25519Hash160, data: eddsaData, keyId: 0, in: keychain)
        try storeItem(otherPrivateKey, keyType: .mlDsa65, data: mlDsaData, keyId: 1, in: keychain)
        defer {
            keychain.deleteKeyData(identifier: account(0))
            keychain.deleteKeyData(identifier: account(1))
        }
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        XCTAssertFalse(delete(signer, .eddsa25519Hash160, eddsaData, keyId: 0))
        XCTAssertTrue(keychain.hasKeyData(identifier: account(0)))
        XCTAssertTrue(keychain.hasKeyData(identifier: account(1)))

        XCTAssertFalse(
            delete(signer, .mlDsa65, mlDsaData, keyId: 1, wallet: otherWalletId),
            "the key's row is not that wallet's"
        )
        XCTAssertTrue(keychain.hasKeyData(identifier: account(1)))

        XCTAssertTrue(delete(signer, .mlDsa65, mlDsaData, keyId: 1))
        XCTAssertFalse(keychain.hasKeyData(identifier: account(1)))
        XCTAssertTrue(keychain.hasKeyData(identifier: account(0)), "the sibling's copy stays")
        XCTAssertEqual(match(signer, .mlDsa65, mlDsaData, keyId: 1), .absent)
        XCTAssertEqual(match(signer, .eddsa25519Hash160, eddsaData, keyId: 0), .matches)

        XCTAssertFalse(delete(signer, .mlDsa65, mlDsaData, keyId: 1), "nothing is stored any more")
    }

    /// With no Keychain reference on the row (mid registration), the stored
    /// copy is the identity private key item that names the key: a `pending`
    /// item is the key's when the key is the only row holding its data with
    /// its key id. A refused one is deleted, and only it.
    func testARowWithoutAReferenceChecksThePendingItemThatNamesItsKey() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        try insertRow(.ecdsaSecp256k1, data: data, keyId: 4, identifier: nil, wallet: walletId, in: container)
        let account = try storeItem(
            otherPrivateKey, keyType: .ecdsaSecp256k1, data: data, keyId: 4, identityName: "pending",
            in: keychain)
        defer { keychain.deleteKeyData(identifier: account) }
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        XCTAssertEqual(match(signer, .ecdsaSecp256k1, data, keyId: 4), .doesNotMatch)
        XCTAssertTrue(delete(signer, .ecdsaSecp256k1, data, keyId: 4))
        XCTAssertFalse(keychain.hasKeyData(identifier: account))
        XCTAssertNil(keychain.retrieveIdentityPrivateKey(publicKeyHex: data.toHexString()))
    }

    /// A private key Load Identity stored (`storePrivateKey`, account
    /// `privkey_<identity hex>_<key id>`, metadata naming the identity and
    /// key index) is the key's own copy.
    func testAnItemLoadIdentityStoredIsTheKeysOwnCopy() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        let account = try XCTUnwrap(keychain.storePrivateKeyNonisolated(
            otherPrivateKey, identityId: identityId, keyIndex: 2))
        defer { keychain.deleteKeyData(identifier: account) }
        try insertRow(.ecdsaSecp256k1, data: data, keyId: 2, identifier: account, wallet: walletId, in: container)
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        XCTAssertEqual(match(signer, .ecdsaSecp256k1, data, keyId: 2), .doesNotMatch)
        XCTAssertNotNil(keychain.storePrivateKeyNonisolated(privateKey, identityId: identityId, keyIndex: 2))
        XCTAssertEqual(match(signer, .ecdsaSecp256k1, data, keyId: 2), .matches)

        // The same item is not identity `otherIdentityId`'s key 2.
        try insertRow(
            .ecdsaSecp256k1, data: data, keyId: 2, identity: otherIdentityId, identifier: account,
            wallet: walletId, in: container)
        XCTAssertEqual(
            match(signer, .ecdsaSecp256k1, data, keyId: 2, identity: otherIdentityId), .ownerUnconfirmed)
    }

    /// Key Detail imports a private key with `storePrivateKey` (account
    /// `privkey_<identity hex>_<key id>`) and sets no Keychain reference on
    /// the key's row. The check finds that import by its owner, not absent: a
    /// matching import matches and is kept, another identity's key with the
    /// same data and key id does not reach it, and a refused import is deleted
    /// only under the delete's guards (the row's own wallet).
    func testAnImportWhoseRowHasNoReferenceIsTheKeysOwnCopy() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        try insertRow(.ecdsaSecp256k1, data: data, keyId: 2, identifier: nil, wallet: walletId, in: container)
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        XCTAssertEqual(match(signer, .ecdsaSecp256k1, data, keyId: 2), .absent)

        let account = try XCTUnwrap(keychain.storePrivateKeyNonisolated(
            privateKey, identityId: identityId, keyIndex: 2))
        defer { keychain.deleteKeyData(identifier: account) }
        XCTAssertEqual(account, "privkey_\(identityId.toHexString())_2")
        XCTAssertEqual(match(signer, .ecdsaSecp256k1, data, keyId: 2), .matches)
        XCTAssertEqual(match(signer, .ecdsaSecp256k1, data, keyId: 2, wallet: walletId), .matches)
        XCTAssertFalse(delete(signer, .ecdsaSecp256k1, data, keyId: 2), "a matching import is kept")
        XCTAssertTrue(keychain.hasKeyData(identifier: account))

        // Another identity's key 2 with the same data: the import names this
        // identity, so it is not that key's copy.
        try insertRow(
            .ecdsaSecp256k1, data: data, keyId: 2, identity: otherIdentityId, identifier: nil,
            wallet: walletId, in: container)
        XCTAssertEqual(match(signer, .ecdsaSecp256k1, data, keyId: 2, identity: otherIdentityId), .absent)
        XCTAssertFalse(delete(signer, .ecdsaSecp256k1, data, keyId: 2, identity: otherIdentityId))

        // A refused import: kept for another wallet, deleted for the row's.
        XCTAssertNotNil(keychain.storePrivateKeyNonisolated(otherPrivateKey, identityId: identityId, keyIndex: 2))
        XCTAssertEqual(match(signer, .ecdsaSecp256k1, data, keyId: 2), .doesNotMatch)
        XCTAssertFalse(
            delete(signer, .ecdsaSecp256k1, data, keyId: 2, wallet: otherWalletId),
            "the key's row is not that wallet's"
        )
        XCTAssertTrue(keychain.hasKeyData(identifier: account))
        XCTAssertTrue(delete(signer, .ecdsaSecp256k1, data, keyId: 2))
        XCTAssertFalse(keychain.hasKeyData(identifier: account))
        XCTAssertEqual(match(signer, .ecdsaSecp256k1, data, keyId: 2), .absent)
    }

    /// With no reference on the row, an import and an identity private key
    /// item that both name the key are two candidates across the two account
    /// schemes: neither is chosen, so neither is checked or deleted. A
    /// Keychain that refuses the read is unreadable for such a key, never
    /// absent.
    func testAnImportAndAnIdentityItemNamingTheSameKeyAreAmbiguous() throws {
        let container = try DashModelContainer.createInMemory()
        let service = "org.dashfoundation.tests.\(UUID().uuidString)"
        let keychain = KeychainManager(serviceName: service)
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        try insertRow(.ecdsaSecp256k1, data: data, keyId: 2, identifier: nil, wallet: walletId, in: container)
        let importAccount = try XCTUnwrap(keychain.storePrivateKeyNonisolated(
            otherPrivateKey, identityId: identityId, keyIndex: 2))
        let itemAccount = try storeItem(otherPrivateKey, keyType: .ecdsaSecp256k1, data: data, keyId: 2, in: keychain)
        defer {
            keychain.deleteKeyData(identifier: importAccount)
            keychain.deleteKeyData(identifier: itemAccount)
        }
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        XCTAssertEqual(match(signer, .ecdsaSecp256k1, data, keyId: 2), .ownerUnconfirmed)
        XCTAssertFalse(delete(signer, .ecdsaSecp256k1, data, keyId: 2))
        XCTAssertTrue(keychain.hasKeyData(identifier: importAccount))
        XCTAssertTrue(keychain.hasKeyData(identifier: itemAccount))

        // The import alone, read through a Keychain that refuses every read.
        keychain.deleteKeyData(identifier: itemAccount)
        XCTAssertEqual(match(signer, .ecdsaSecp256k1, data, keyId: 2), .doesNotMatch)
        let locked = KeychainManager(serviceName: service, copyMatching: { _, _ in errSecInteractionNotAllowed })
        let lockedSigner = KeychainSigner(modelContainer: container, network: .testnet, keychain: locked)
        XCTAssertEqual(match(lockedSigner, .ecdsaSecp256k1, data, keyId: 2), .unreadable)
        XCTAssertFalse(delete(lockedSigner, .ecdsaSecp256k1, data, keyId: 2))
        XCTAssertTrue(keychain.hasKeyData(identifier: importAccount))
    }

    /// Two identities hold the same 20 bytes: identity A as an EdDSA key whose
    /// slot this wallet claimed, identity B as an ECDSA_HASH160 key whose
    /// stored scalar is valid. B's row comes first and B's item carries the
    /// same label, so the signing lookup by bytes would read B's item. The
    /// check and the delete for A's key read A's own item only: A's refused
    /// copy is deleted and B's valid one stays. When A's row points to B's
    /// item, that item is not A's: it is neither checked nor deleted.
    func testTheDeleteIsBoundToTheClaimedKeyWhenAnotherIdentityHoldsItsBytes() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        let shared = try keyData(.ecdsaHash160, privateKey: privateKey)
        XCTAssertEqual(shared.count, 20)

        // B first: its row and its valid item.
        let bAccount = try storeItem(
            privateKey, keyType: .ecdsaHash160, data: shared, keyId: 5,
            identityName: otherIdentityId.toBase58String(), wallet: otherWalletId, in: keychain)
        try insertRow(
            .ecdsaHash160, data: shared, keyId: 5, identity: otherIdentityId, identifier: bAccount,
            in: container)
        // A: the claimed EdDSA row and its own refused copy.
        let aAccount = try storeItem(
            otherPrivateKey, keyType: .eddsa25519Hash160, data: shared, keyId: 3, in: keychain)
        let aRow = try insertRow(
            .eddsa25519Hash160, data: shared, keyId: 3, identifier: aAccount, wallet: walletId,
            in: container)
        defer {
            keychain.deleteKeyData(identifier: aAccount)
            keychain.deleteKeyData(identifier: bAccount)
        }
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        XCTAssertEqual(match(signer, .ecdsaHash160, shared, keyId: 5, identity: otherIdentityId), .matches)
        XCTAssertEqual(match(signer, .eddsa25519Hash160, shared, keyId: 3, wallet: walletId), .doesNotMatch)
        XCTAssertFalse(
            delete(signer, .eddsa25519Hash160, shared, keyId: 3, identity: otherIdentityId),
            "B has no key 3"
        )
        XCTAssertTrue(delete(signer, .eddsa25519Hash160, shared, keyId: 3))
        XCTAssertFalse(keychain.hasKeyData(identifier: aAccount), "A's refused copy is gone")
        XCTAssertTrue(keychain.hasKeyData(identifier: bAccount), "B's valid copy stays")
        XCTAssertEqual(match(signer, .ecdsaHash160, shared, keyId: 5, identity: otherIdentityId), .matches)

        // A's row pointing to B's item (adopted by its bytes): not A's copy.
        let context = ModelContext(container)
        let rows = try context.fetch(FetchDescriptor<PersistentPublicKey>())
        let adopted = try XCTUnwrap(rows.first { $0.keyId == aRow.keyId && $0.identityId == aRow.identityId })
        adopted.privateKeyKeychainIdentifier = bAccount
        try context.save()
        XCTAssertEqual(match(signer, .eddsa25519Hash160, shared, keyId: 3, wallet: walletId), .ownerUnconfirmed)
        XCTAssertFalse(delete(signer, .eddsa25519Hash160, shared, keyId: 3))
        XCTAssertTrue(keychain.hasKeyData(identifier: bAccount))
    }

    /// The upgrade state `storeIdentityPrivateKey` documents: two wallets once
    /// shared the legacy path-only account, and the newer wallet's write took
    /// it over. The older wallet's row still points to it; the item names the
    /// other wallet and identity, so it is not this key's copy and is kept,
    /// though Rust refuses its bytes for this key.
    func testALegacyAccountAnotherWalletTookOverIsKept() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        let legacyAccount = "identity_privkey.\(path(0))"
        let metadata = KeychainManager.IdentityPrivateKeyMetadata(
            identityId: otherIdentityId.toBase58String(), keyId: 0,
            walletId: otherWalletId.toHexString(), identityIndex: 0, keyIndex: 0,
            derivationPath: path(0), publicKey: data.toHexString(), publicKeyHash: "",
            keyType: KeyType.ecdsaSecp256k1.rawValue, purpose: 0, securityLevel: 0)
        let add: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychain.serviceName,
            kSecAttrAccount as String: legacyAccount,
            kSecValueData as String: otherPrivateKey,
            kSecAttrGeneric as String: try JSONEncoder().encode(metadata),
            kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
        ]
        XCTAssertEqual(SecItemAdd(add as CFDictionary, nil), errSecSuccess)
        defer { keychain.deleteKeyData(identifier: legacyAccount) }
        try insertRow(.ecdsaSecp256k1, data: data, keyId: 0, identifier: legacyAccount, wallet: walletId, in: container)
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        XCTAssertEqual(match(signer, .ecdsaSecp256k1, data, keyId: 0, wallet: walletId), .ownerUnconfirmed)
        XCTAssertFalse(delete(signer, .ecdsaSecp256k1, data, keyId: 0))
        XCTAssertTrue(keychain.hasKeyData(identifier: legacyAccount), "the other wallet's item stays")
    }

    /// A valid key imported for the key while the delete runs, after the
    /// copy was read and Rust refused it, is kept: the delete removes the
    /// item only while it still holds the bytes Rust refused.
    func testAReplacementWrittenAfterTheCheckIsNotDeleted() throws {
        let container = try DashModelContainer.createInMemory()
        let service = "org.dashfoundation.tests.\(UUID().uuidString)"
        let writer = KeychainManager(serviceName: service)
        let data = try keyData(.mlDsa65, privateKey: privateKey)
        let account = try storeItem(otherPrivateKey, keyType: .mlDsa65, data: data, keyId: 1, in: writer)
        defer { writer.deleteKeyData(identifier: account) }
        try insertRow(.mlDsa65, data: data, keyId: 1, identifier: account, wallet: walletId, in: container)

        // The first read of the secret (the check's) returns the refused
        // copy, and a valid key is imported right after it.
        final class Once: @unchecked Sendable {
            private let lock = NSLock()
            private var done = false
            func first() -> Bool { lock.withLock { defer { done = true }; return !done } }
        }
        let once = Once()
        let validKey = privateKey
        let keyPath = path(1)
        let metadata = KeychainManager.IdentityPrivateKeyMetadata(
            identityId: identityId.toBase58String(), keyId: 1, walletId: walletId.toHexString(),
            identityIndex: 0, keyIndex: 1, derivationPath: keyPath,
            publicKey: data.toHexString(), publicKeyHash: "",
            keyType: KeyType.mlDsa65.rawValue, purpose: 0, securityLevel: 2)
        let importValid: @Sendable () -> Void = {
            _ = KeychainManager(serviceName: service).storeIdentityPrivateKey(
                validKey, derivationPath: keyPath, metadata: metadata)
        }
        let racing = KeychainManager(serviceName: service, copyMatching: { query, result in
            let status = SecItemCopyMatching(query, result)
            let readsSecret = (query as NSDictionary)[kSecReturnData as String] != nil
            if readsSecret, status == errSecSuccess, once.first() {
                importValid()
            }
            return status
        })
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: racing)

        XCTAssertFalse(delete(signer, .mlDsa65, data, keyId: 1), "the replacement is not the refused copy")
        XCTAssertEqual(writer.retrieveKeyData(identifier: account), privateKey, "the imported key stays")
        XCTAssertEqual(match(signer, .mlDsa65, data, keyId: 1), .matches)
    }

    /// A Keychain that refuses the read (a locked device's
    /// `errSecInteractionNotAllowed`) is never taken for a missing copy:
    /// the check answers `unreadable` and the delete keeps the item, whether
    /// every read fails or only the read of the secret does.
    func testAKeychainThatCannotBeReadIsUnreadableNotAbsent() throws {
        let container = try DashModelContainer.createInMemory()
        let service = "org.dashfoundation.tests.\(UUID().uuidString)"
        let writer = KeychainManager(serviceName: service)
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        let account = try storeItem(otherPrivateKey, keyType: .ecdsaSecp256k1, data: data, keyId: 0, in: writer)
        defer { writer.deleteKeyData(identifier: account) }
        try insertRow(.ecdsaSecp256k1, data: data, keyId: 0, identifier: account, wallet: walletId, in: container)
        try insertRow(.ecdsaSecp256k1, data: data, keyId: 1, identifier: nil, wallet: walletId, in: container)

        let locked = KeychainManager(serviceName: service, copyMatching: { _, _ in
            errSecInteractionNotAllowed
        })
        let secretLocked = KeychainManager(serviceName: service, copyMatching: { query, result in
            if (query as NSDictionary)[kSecReturnData as String] != nil {
                return errSecInteractionNotAllowed
            }
            return SecItemCopyMatching(query, result)
        })
        for keychain in [locked, secretLocked] {
            let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
            XCTAssertEqual(match(signer, .ecdsaSecp256k1, data, keyId: 0), .unreadable)
            XCTAssertFalse(delete(signer, .ecdsaSecp256k1, data, keyId: 0))
            XCTAssertTrue(writer.hasKeyData(identifier: account))
        }
        // A key with no reference, found by the scan, is unreadable too when
        // the scan is refused.
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: locked)
        XCTAssertEqual(match(signer, .ecdsaSecp256k1, data, keyId: 1), .unreadable)
        XCTAssertEqual(
            KeychainSigner(modelContainer: container, network: .testnet, keychain: writer)
                .storedPrivateKeyMatch(
                    identityId: identityId, keyId: 0, publicKey: data,
                    keyType: KeyType.ecdsaSecp256k1.rawValue),
            .doesNotMatch,
            "readable, the same item is checked"
        )
    }

    /// The check is bound to the row the caller saw: a key whose row holds
    /// another type now, or no row for the identity and key id, is not
    /// checked, and nothing is deleted for it.
    func testAKeyWhoseRowChangedOrIsGoneIsNotChecked() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        let account = try storeItem(otherPrivateKey, keyType: .ecdsaSecp256k1, data: data, keyId: 0, in: keychain)
        defer { keychain.deleteKeyData(identifier: account) }
        try insertRow(.ecdsaSecp256k1, data: data, keyId: 0, identifier: account, wallet: walletId, in: container)
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        XCTAssertEqual(match(signer, .ecdsaHash160, data, keyId: 0), .ownerUnconfirmed)
        XCTAssertEqual(match(signer, .ecdsaSecp256k1, data, keyId: 9), .ownerUnconfirmed)
        XCTAssertFalse(delete(signer, .ecdsaHash160, data, keyId: 0))
        XCTAssertFalse(delete(signer, .ecdsaSecp256k1, data, keyId: 9))
        XCTAssertTrue(keychain.hasKeyData(identifier: account))
    }
}
