import XCTest

@testable import SwiftDashSDK

@MainActor
final class KeyManagerFindSigningKeyTests: XCTestCase {
    /// A key of a type Rust does not sign with a stored private key is never
    /// picked, even when it ranks first and its private key is stored: the
    /// signer would refuse it. Here a critical BLS key and a critical ML-KEM
    /// key outrank a high ECDSA key, all three with stored private keys, and
    /// the ECDSA key is the one picked. The ECDSA key's data is derived from
    /// its stored private key, so the picked key is one the signer can use.
    /// Without it, no key is picked.
    func testShouldSkipAKeyTypeRustDoesNotSignAndPickTheNextKeyWithAStoredPrivateKey() throws {
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identityId = Data(repeating: 0x43, count: 32)
        let ecdsaPrivateKey = Data(repeating: 0x03, count: 32)
        let bls = IdentityPublicKey(
            id: 0,
            purpose: .authentication,
            securityLevel: .critical,
            keyType: .bls12_381,
            readOnly: false,
            data: Data(repeating: 0x81, count: 48)
        )
        let mlKem = IdentityPublicKey(
            id: 1,
            purpose: .authentication,
            securityLevel: .critical,
            keyType: .mlKem768,
            readOnly: false,
            data: Data(repeating: 0x82, count: 1184)
        )
        let ecdsa = IdentityPublicKey(
            id: 2,
            purpose: .authentication,
            securityLevel: .high,
            keyType: .ecdsaSecp256k1,
            readOnly: false,
            data: try identityKeyData(privateKey: ecdsaPrivateKey, keyType: .ecdsaSecp256k1)
        )
        XCTAssertFalse(IdentityPrivateKeySigner.signsKeyType(bls.keyType.rawValue))
        XCTAssertFalse(IdentityPrivateKeySigner.signsKeyType(mlKem.keyType.rawValue))
        XCTAssertTrue(IdentityPrivateKeySigner.signsKeyType(ecdsa.keyType.rawValue))

        let privateKeys: [(IdentityPublicKey, Data)] = [
            (bls, Data(repeating: 0x01, count: 32)),
            (mlKem, Data(repeating: 0x02, count: 64)),
            (ecdsa, ecdsaPrivateKey),
        ]
        for (key, privateKey) in privateKeys {
            let keyIndex = Int32(key.id)
            addTeardownBlock { @MainActor in
                _ = keychain.deletePrivateKey(identityId: identityId, keyIndex: keyIndex)
            }
            XCTAssertNotNil(keychain.storePrivateKey(privateKey, identityId: identityId, keyIndex: keyIndex))
        }
        let identity = DPPIdentity(
            id: identityId,
            publicKeys: [bls.id: bls, mlKem.id: mlKem, ecdsa.id: ecdsa],
            balance: 0,
            revision: 0
        )
        let keyManager = KeyManager(keychainManager: keychain)

        XCTAssertEqual(keyManager.findSigningKey(for: identity, purpose: .authentication), ecdsa)

        XCTAssertTrue(keychain.deletePrivateKey(identityId: identityId, keyIndex: Int32(ecdsa.id)))
        XCTAssertNil(keyManager.findSigningKey(for: identity, purpose: .authentication))
    }
}
