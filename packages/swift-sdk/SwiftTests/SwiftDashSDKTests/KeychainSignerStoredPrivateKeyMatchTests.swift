import DashSDKFFI
import SwiftData
import XCTest

@testable import SwiftDashSDK

/// `KeychainSigner.storedPrivateKeyMatch`, Rust's check of the private key
/// stored on this device for an identity key, made without signing, for every
/// key type a private key belongs to (EdDSA, BLS and ML-KEM included, which
/// the signer does not sign with); and
/// `deleteStoredPrivateKeyThatDoesNotMatch`, which deletes only a stored copy
/// Rust refuses, and only that one Keychain item.
@MainActor
final class KeychainSignerStoredPrivateKeyMatchTests: XCTestCase {

    private let privateKey = Data(repeating: 0x21, count: 32)
    private let otherPrivateKey = Data(repeating: 0x22, count: 32)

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

    /// A row of `keyType` holding `data`, whose private key is the Keychain
    /// item `identifier`.
    private func insertRow(
        _ keyType: KeyType,
        data: Data,
        keyId: Int32,
        identifier: String?,
        in container: ModelContainer
    ) throws {
        let context = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: keyId, purpose: .authentication, securityLevel: .high,
            keyType: keyType, publicKeyData: data, identityId: "id1")
        row.privateKeyKeychainIdentifier = identifier
        context.insert(row)
        try context.save()
    }

    /// For every key type a private key belongs to, the key's own stored
    /// private key matches and another key's does not, EdDSA and BLS included
    /// (checked, not refused for the signer's sake); a key with nothing
    /// stored is absent.
    func testStoredPrivateKeyMatchAnswersForEveryKeyType() throws {
        for keyType in [
            KeyType.ecdsaSecp256k1, .ecdsaHash160, .eddsa25519Hash160, .bls12_381,
            .mlDsa65, .slhDsaSha2128s, .mlDsa65Hash256,
        ] {
            let container = try DashModelContainer.createInMemory()
            let keychain = makeKeychain()
            let identifier = "identity_privkey.\(keyType.rawValue)"
            let data = try keyData(keyType, privateKey: privateKey)
            try insertRow(keyType, data: data, keyId: 0, identifier: identifier, in: container)
            let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
            defer { keychain.deleteKeyData(identifier: identifier) }

            XCTAssertEqual(signer.storedPrivateKeyMatch(publicKey: data, keyType: keyType.rawValue), .absent, keyType.name)
            XCTAssertNotNil(keychain.storeKeyData(privateKey, identifier: identifier))
            XCTAssertEqual(signer.storedPrivateKeyMatch(publicKey: data, keyType: keyType.rawValue), .matches, keyType.name)
            XCTAssertNotNil(keychain.storeKeyData(otherPrivateKey, identifier: identifier))
            XCTAssertEqual(
                signer.storedPrivateKeyMatch(publicKey: data, keyType: keyType.rawValue), .doesNotMatch, keyType.name)
        }
    }

    /// An ML-KEM key's private key is its 64 byte seed and an ECDSA P-384
    /// key's its 48 byte scalar: each matches, and a 32 byte private key does
    /// not. A script hash key cannot be checked against a stored private key,
    /// which is never a mismatch.
    func testStoredPrivateKeyMatchChecksAnMlKemSeedAndCannotCheckAScriptHash() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        let seed = Data(repeating: 0x21, count: 64)
        let mlKemData = try keyData(.mlKem768, privateKey: seed)
        let scriptHash = Data(repeating: 0x5C, count: 20)
        try insertRow(.mlKem768, data: mlKemData, keyId: 0, identifier: "identity_privkey.kem", in: container)
        try insertRow(.bip13ScriptHash, data: scriptHash, keyId: 1, identifier: "identity_privkey.p2sh", in: container)
        defer {
            keychain.deleteKeyData(identifier: "identity_privkey.kem")
            keychain.deleteKeyData(identifier: "identity_privkey.p2sh")
        }
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        XCTAssertNotNil(keychain.storeKeyData(seed, identifier: "identity_privkey.kem"))
        XCTAssertEqual(signer.storedPrivateKeyMatch(publicKey: mlKemData, keyType: KeyType.mlKem768.rawValue), .matches)
        XCTAssertNotNil(keychain.storeKeyData(privateKey, identifier: "identity_privkey.kem"))
        XCTAssertEqual(
            signer.storedPrivateKeyMatch(publicKey: mlKemData, keyType: KeyType.mlKem768.rawValue), .doesNotMatch)

        let p384Scalar = Data(repeating: 0x21, count: 48)
        let p384Data = try keyData(.ecdsaP384, privateKey: p384Scalar)
        try insertRow(.ecdsaP384, data: p384Data, keyId: 2, identifier: "identity_privkey.p384", in: container)
        defer { keychain.deleteKeyData(identifier: "identity_privkey.p384") }
        XCTAssertNotNil(keychain.storeKeyData(p384Scalar, identifier: "identity_privkey.p384"))
        XCTAssertEqual(signer.storedPrivateKeyMatch(publicKey: p384Data, keyType: KeyType.ecdsaP384.rawValue), .matches)
        XCTAssertNotNil(keychain.storeKeyData(privateKey, identifier: "identity_privkey.p384"))
        XCTAssertEqual(
            signer.storedPrivateKeyMatch(publicKey: p384Data, keyType: KeyType.ecdsaP384.rawValue), .doesNotMatch)

        XCTAssertNotNil(keychain.storeKeyData(privateKey, identifier: "identity_privkey.p2sh"))
        XCTAssertEqual(
            signer.storedPrivateKeyMatch(publicKey: scriptHash, keyType: KeyType.bip13ScriptHash.rawValue),
            .cannotCheck
        )
        XCTAssertFalse(
            signer.deleteStoredPrivateKeyThatDoesNotMatch(
                publicKey: scriptHash, keyType: KeyType.bip13ScriptHash.rawValue),
            "a copy Rust cannot check is kept"
        )
        XCTAssertTrue(keychain.hasKeyData(identifier: "identity_privkey.p2sh"))
    }

    /// The delete removes the one stored copy Rust refuses and nothing else:
    /// a sibling key's matching copy (an imported EdDSA key) stays, a call for
    /// that matching key deletes nothing, and a key with nothing stored
    /// deletes nothing.
    func testDeleteRemovesOnlyTheStoredCopyRustRefuses() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        let eddsaData = try keyData(.eddsa25519Hash160, privateKey: privateKey)
        let mlDsaData = try keyData(.mlDsa65, privateKey: privateKey)
        try insertRow(.eddsa25519Hash160, data: eddsaData, keyId: 0, identifier: "identity_privkey.ed", in: container)
        try insertRow(.mlDsa65, data: mlDsaData, keyId: 1, identifier: "identity_privkey.ml", in: container)
        XCTAssertNotNil(keychain.storeKeyData(privateKey, identifier: "identity_privkey.ed"))
        XCTAssertNotNil(keychain.storeKeyData(otherPrivateKey, identifier: "identity_privkey.ml"))
        defer {
            keychain.deleteKeyData(identifier: "identity_privkey.ed")
            keychain.deleteKeyData(identifier: "identity_privkey.ml")
        }
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        XCTAssertFalse(signer.deleteStoredPrivateKeyThatDoesNotMatch(
            publicKey: eddsaData, keyType: KeyType.eddsa25519Hash160.rawValue))
        XCTAssertTrue(keychain.hasKeyData(identifier: "identity_privkey.ed"))
        XCTAssertTrue(keychain.hasKeyData(identifier: "identity_privkey.ml"))

        XCTAssertTrue(signer.deleteStoredPrivateKeyThatDoesNotMatch(
            publicKey: mlDsaData, keyType: KeyType.mlDsa65.rawValue))
        XCTAssertFalse(keychain.hasKeyData(identifier: "identity_privkey.ml"))
        XCTAssertTrue(keychain.hasKeyData(identifier: "identity_privkey.ed"), "the sibling's copy stays")
        XCTAssertEqual(signer.storedPrivateKeyMatch(publicKey: mlDsaData, keyType: KeyType.mlDsa65.rawValue), .absent)
        XCTAssertEqual(
            signer.storedPrivateKeyMatch(publicKey: eddsaData, keyType: KeyType.eddsa25519Hash160.rawValue), .matches)

        XCTAssertFalse(signer.deleteStoredPrivateKeyThatDoesNotMatch(
            publicKey: mlDsaData, keyType: KeyType.mlDsa65.rawValue), "nothing is stored any more")
    }

    /// With no row yet (mid registration), the stored copy is the Keychain
    /// item whose metadata names the key's bytes, found as signing finds it;
    /// a refused one is deleted by its own account.
    func testStoredPrivateKeyMatchFindsAMetadataItemWithoutARow() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        let path = "m/9'/1'/5'/0'/0'/0'/4'"
        let metadata = KeychainManager.IdentityPrivateKeyMetadata(
            identityId: "pending", keyId: 4, walletId: Data(repeating: 0x7A, count: 32).toHexString(),
            identityIndex: 0, keyIndex: 4, derivationPath: path,
            publicKey: data.toHexString(), publicKeyHash: "",
            keyType: KeyType.ecdsaSecp256k1.rawValue, purpose: 0, securityLevel: 2)
        let account = try XCTUnwrap(keychain.storeIdentityPrivateKey(
            otherPrivateKey, derivationPath: path, metadata: metadata))
        defer { keychain.deleteKeyData(identifier: account) }
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        XCTAssertEqual(
            signer.storedPrivateKeyMatch(publicKey: data, keyType: KeyType.ecdsaSecp256k1.rawValue), .doesNotMatch)
        XCTAssertTrue(signer.deleteStoredPrivateKeyThatDoesNotMatch(
            publicKey: data, keyType: KeyType.ecdsaSecp256k1.rawValue))
        XCTAssertFalse(keychain.hasKeyData(identifier: account))
        XCTAssertNil(keychain.retrieveIdentityPrivateKey(publicKeyHex: data.toHexString()))
    }
}
