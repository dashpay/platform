import SwiftData
import XCTest

@testable import SwiftDashSDK

@MainActor
final class KeychainSignerAdditionalSigningKeysTests: XCTestCase {
    private enum ScopeError: Swift.Error {
        case expected
    }

    func testAdditionalHash160KeyIsSignableWithinScopeAndUnavailableAfterwards() async throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        let privateKey = Data(repeating: 0x11, count: 32)
        let publicKey = try Secp256k1Primitives.compressedPublicKey(privateKey: privateKey)
        let publicKeyHash = try XCTUnwrap(
            Data(hexString: KeychainManager.computePublicKeyHashHex(publicKey))
        )

        await signer.withAdditionalSigningKeys([
            (publicKey: publicKeyHash, privateKey: privateKey),
        ]) {
            XCTAssertTrue(
                signer.canSign(publicKey: publicKeyHash, keyType: KeyType.ecdsaHash160.rawValue)
            )

            let result = signer.signOnDemand(
                publicKey: publicKeyHash,
                keyType: KeyType.ecdsaHash160.rawValue,
                data: Data("proof-of-possession".utf8)
            )

            guard case .success(let signature) = result else {
                return XCTFail("expected signature, got \(result)")
            }
            XCTAssertEqual(signature.count, 65)
        }

        XCTAssertFalse(
            signer.canSign(publicKey: publicKeyHash, keyType: KeyType.ecdsaHash160.rawValue)
        )
    }

    func testAdditionalSigningKeysAreZeroedAfterThrowingScope() async throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        let privateKey = Data(repeating: 0x12, count: 32)
        let publicKey = try Secp256k1Primitives.compressedPublicKey(privateKey: privateKey)
        let entries = signer.makeAdditionalSigningKeyEntries([(publicKey: publicKey, privateKey: privateKey)])

        XCTAssertFalse(entries[0].isZeroedForTesting)

        do {
            _ = try await signer.withAdditionalSigningKeys(entries) {
                throw ScopeError.expected
            }
            XCTFail("expected throwing scope")
        } catch ScopeError.expected {
            XCTAssertTrue(entries[0].isZeroedForTesting)
            XCTAssertFalse(
                signer.canSign(publicKey: publicKey, keyType: KeyType.ecdsaSecp256k1.rawValue)
            )
        }
    }

    func testWalletOwnedKeyStillSignsThroughPersistence() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        let persisted = try seedPersistedIdentityKey(
            container: container,
            keychain: keychain,
            privateKey: Data(repeating: 0x13, count: 32)
        )
        defer {
            _ = keychain.deleteIdentityPrivateKey(
                walletId: persisted.walletId,
                derivationPath: persisted.derivationPath
            )
        }

        XCTAssertTrue(
            signer.canSign(publicKey: persisted.publicKey, keyType: KeyType.ecdsaSecp256k1.rawValue)
        )

        let result = signer.signOnDemand(
            publicKey: persisted.publicKey,
            keyType: KeyType.ecdsaSecp256k1.rawValue,
            data: Data("wallet-owned".utf8)
        )

        guard case .success(let signature) = result else {
            return XCTFail("expected persisted key signature, got \(result)")
        }
        XCTAssertEqual(signature.count, 65)
    }

    func testAdditionalRegistryDoesNotChangeWalletOwnedBehaviorWhenBytesMatch() async throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        let persisted = try seedPersistedIdentityKey(
            container: container,
            keychain: keychain,
            privateKey: Data(repeating: 0x14, count: 32)
        )
        defer {
            _ = keychain.deleteIdentityPrivateKey(
                walletId: persisted.walletId,
                derivationPath: persisted.derivationPath
            )
        }

        let message = Data("same-bytes".utf8)
        let baseline = signer.signOnDemand(
            publicKey: persisted.publicKey,
            keyType: KeyType.ecdsaSecp256k1.rawValue,
            data: message
        )

        guard case .success(let baselineSignature) = baseline else {
            return XCTFail("expected baseline signature, got \(baseline)")
        }

        await signer.withAdditionalSigningKeys([
            (publicKey: persisted.publicKey, privateKey: persisted.privateKey),
        ]) {
            let scoped = signer.signOnDemand(
                publicKey: persisted.publicKey,
                keyType: KeyType.ecdsaSecp256k1.rawValue,
                data: message
            )

            guard case .success(let scopedSignature) = scoped else {
                return XCTFail("expected scoped signature, got \(scoped)")
            }
            XCTAssertEqual(scopedSignature, baselineSignature)
        }
    }

    /// A stored private key that is not the requested key's gives no
    /// signature: Rust refuses it, and the trampoline completes the request
    /// as `SigningKeyUnavailable`, so key selection treats the key as one
    /// this signer cannot use.
    func testPersistedPrivateKeyThatIsNotTheKeysCompletesAsSigningKeyUnavailable() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        let keyOfTheRow = try Secp256k1Primitives.compressedPublicKey(privateKey: Data(repeating: 0x15, count: 32))
        let persisted = try seedPersistedIdentityKey(
            container: container,
            keychain: keychain,
            privateKey: Data(repeating: 0x16, count: 32),
            publicKey: keyOfTheRow
        )
        defer {
            _ = keychain.deleteIdentityPrivateKey(
                walletId: persisted.walletId,
                derivationPath: persisted.derivationPath
            )
        }

        assertStoredPrivateKeyUnusable(
            signer.signOnDemand(
                publicKey: keyOfTheRow,
                keyType: KeyType.ecdsaSecp256k1.rawValue,
                data: Data("not-this-key".utf8)
            ),
            keyType: KeyType.ecdsaSecp256k1.rawValue
        )
    }

    /// A scoped key registered under another key's bytes is refused the same
    /// way, inside the scope.
    func testScopedKeyThatIsNotTheRequestedKeysCompletesAsSigningKeyUnavailable() async throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        let requested = try Secp256k1Primitives.compressedPublicKey(privateKey: Data(repeating: 0x17, count: 32))
        await signer.withAdditionalSigningKeys([
            (publicKey: requested, privateKey: Data(repeating: 0x18, count: 32)),
        ]) {
            assertStoredPrivateKeyUnusable(
                signer.signOnDemand(
                    publicKey: requested,
                    keyType: KeyType.ecdsaSecp256k1.rawValue,
                    data: Data("scoped".utf8)
                ),
                keyType: KeyType.ecdsaSecp256k1.rawValue
            )
        }
    }

    /// A scoped key asked for with the platform-address tag (0xFF, not an
    /// identity key type) signs as it always has: the 65-byte ECDSA
    /// signature of the stored scalar, which Rust's identity-key signer
    /// would refuse to make for that tag.
    func testScopedKeyAskedForWithThePlatformAddressTagSignsAsBefore() async throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        let privateKey = Data(repeating: 0x19, count: 32)
        let publicKey = try Secp256k1Primitives.compressedPublicKey(privateKey: privateKey)
        let addressHash = try XCTUnwrap(Data(hexString: KeychainManager.computePublicKeyHashHex(publicKey)))
        let message = Data("platform-address".utf8)
        let expected = try RawKeySigner.sign(data: message, privateKey: privateKey, network: .testnet)

        await signer.withAdditionalSigningKeys([
            (publicKey: addressHash, privateKey: privateKey),
        ]) {
            XCTAssertTrue(signer.canSign(publicKey: addressHash, keyType: 0xFF))
            let result = signer.signOnDemand(publicKey: addressHash, keyType: 0xFF, data: message)
            guard case .success(let signature) = result else {
                return XCTFail("expected signature, got \(result)")
            }
            XCTAssertEqual(signature, expected)
        }
    }

    private func seedPersistedIdentityKey(
        container: ModelContainer,
        keychain: KeychainManager,
        privateKey: Data,
        publicKey rowPublicKey: Data? = nil
    ) throws -> (publicKey: Data, privateKey: Data, walletId: Data, derivationPath: String) {
        let publicKey = try rowPublicKey ?? Secp256k1Primitives.compressedPublicKey(privateKey: privateKey)
        let walletId = Data(repeating: 0xAB, count: 32)
        let derivationPath = "m/9'/1'/5'/0'/0'/0'/0'"
        let metadata = IdentityPrivateKeyMetadata(
            identityId: "id1",
            keyId: 0,
            walletId: walletId.toHexString(),
            identityIndex: 0,
            keyIndex: 0,
            derivationPath: derivationPath,
            publicKey: publicKey.toHexString(),
            publicKeyHash: KeychainManager.computePublicKeyHashHex(publicKey),
            keyType: KeyType.ecdsaSecp256k1.rawValue,
            purpose: KeyPurpose.authentication.rawValue,
            securityLevel: SecurityLevel.high.rawValue
        )
        let identifier = try XCTUnwrap(
            keychain.storeIdentityPrivateKey(
                privateKey,
                derivationPath: derivationPath,
                metadata: metadata
            )
        )

        let context = ModelContext(container)
        let row = PersistentPublicKey(
            keyId: 0,
            purpose: .authentication,
            securityLevel: .high,
            keyType: .ecdsaSecp256k1,
            publicKeyData: publicKey,
            identityId: "id1"
        )
        row.privateKeyKeychainIdentifier = identifier
        context.insert(row)
        try context.save()

        return (publicKey, privateKey, walletId, derivationPath)
    }
}
