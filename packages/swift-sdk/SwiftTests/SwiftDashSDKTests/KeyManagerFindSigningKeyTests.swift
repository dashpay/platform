import SwiftData
import XCTest

@testable import SwiftDashSDK

@MainActor
final class KeyManagerFindSigningKeyTests: XCTestCase {
    private let identityId = Data(repeating: 0x43, count: 32)
    private let walletId = Data(repeating: 0x57, count: 32)

    /// Holds a recovery phrase for one wallet, in memory.
    private final class OneMnemonicStorage: WalletStorage {
        let walletId: Data

        init(walletId: Data) {
            self.walletId = walletId
            super.init()
        }

        override func hasMnemonic(for walletId: Data) -> Bool {
            walletId == self.walletId
        }
    }

    private func key(
        _ id: UInt32, _ level: SecurityLevel, _ type: KeyType, data: Data
    ) -> IdentityPublicKey {
        IdentityPublicKey(
            id: id, purpose: .authentication, securityLevel: level, keyType: type,
            readOnly: false, data: data)
    }

    private func identity(_ keys: [IdentityPublicKey]) -> DPPIdentity {
        DPPIdentity(
            id: identityId,
            publicKeys: Dictionary(uniqueKeysWithValues: keys.map { ($0.id, $0) }),
            balance: 0,
            revision: 0
        )
    }

    /// The stored row of `key`: with the path its private key is derived at
    /// when `derivable`, as a restored identity's row, and with no stored
    /// private key.
    private func insertRow(for key: IdentityPublicKey, derivable: Bool, in context: ModelContext) {
        let row = PersistentPublicKey(
            keyId: Int32(key.id),
            purpose: key.purpose,
            securityLevel: key.securityLevel,
            keyType: key.keyType,
            publicKeyData: key.data,
            identityId: identityId.toBase58String()
        )
        if derivable {
            row.walletId = walletId
            row.identityDerivationPath = "m/9'/1'/5'/0'/0'/0'/\(key.id)'"
        }
        context.insert(row)
    }

    private func signer(_ rows: [(IdentityPublicKey, derivable: Bool)]) throws -> KeychainSigner {
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        for (key, derivable) in rows {
            insertRow(for: key, derivable: derivable, in: context)
        }
        try context.save()
        return KeychainSigner(
            modelContainer: container,
            network: .testnet,
            keychain: KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)"),
            storage: OneMnemonicStorage(walletId: walletId)
        )
    }

    /// The keys of an identity restored from its recovery phrase have no
    /// stored private key: the signer derives them when it signs.
    func testShouldFindAKeyTheSignerDerivesFromTheRecoveryPhrase() throws {
        let restored = key(1, .high, .ecdsaSecp256k1, data: Data([0x02] + Array(repeating: 0x11, count: 32)))
        let signer = try signer([(restored, derivable: true)])

        XCTAssertEqual(
            KeyManager.withSharedKeychain().findSigningKey(
                for: identity([restored]), purpose: .authentication,
                minimumSecurityLevel: .high, signer: signer.handle),
            restored
        )
    }

    /// Keys that rank first are passed over when the signer does not sign
    /// with them: a BLS key, whose type it refuses, and a key it neither
    /// stores nor derives.
    func testShouldPassOverAKeyTheSignerCannotSignWith() throws {
        let bls = key(0, .critical, .bls12_381, data: Data(repeating: 0x81, count: 48))
        let elsewhere = key(1, .critical, .ecdsaSecp256k1, data: Data([0x02] + Array(repeating: 0x22, count: 32)))
        let held = key(2, .high, .ecdsaSecp256k1, data: Data([0x02] + Array(repeating: 0x33, count: 32)))
        let signer = try signer([
            (bls, derivable: true), (elsewhere, derivable: false), (held, derivable: true),
        ])
        let keyManager = KeyManager.withSharedKeychain()

        XCTAssertEqual(
            keyManager.findSigningKey(
                for: identity([bls, elsewhere, held]), purpose: .authentication, signer: signer.handle),
            held
        )
        XCTAssertNil(
            keyManager.findSigningKey(
                for: identity([bls, elsewhere]), purpose: .authentication, signer: signer.handle))
    }

    /// A document operation signs at the level its document type asks for,
    /// also when the signer holds a key below it.
    func testShouldNotSignADocumentBelowTheRequiredSecurityLevel() throws {
        let medium = key(0, .medium, .ecdsaSecp256k1, data: Data([0x02] + Array(repeating: 0x44, count: 32)))
        let high = key(1, .high, .ecdsaSecp256k1, data: Data([0x02] + Array(repeating: 0x55, count: 32)))
        let signer = try signer([(medium, derivable: true), (high, derivable: true)])
        func selected(_ keys: [IdentityPublicKey], _ level: SecurityLevel?) -> IdentityPublicKey? {
            selectSigningKey(
                from: identity(keys), operation: "TEST", signer: signer.handle, minimumSecurityLevel: level)
        }

        XCTAssertEqual(selected([medium, high], .high), high)
        XCTAssertNil(selected([medium], .high))
        XCTAssertEqual(selected([medium], nil), medium)
    }

    /// Platform takes no MASTER key for a document of a type that requires
    /// another level, although MASTER is stronger.
    func testShouldNotSignADocumentWithAMasterKey() throws {
        let master = key(0, .master, .ecdsaSecp256k1, data: Data([0x02] + Array(repeating: 0x66, count: 32)))
        let high = key(1, .high, .ecdsaSecp256k1, data: Data([0x02] + Array(repeating: 0x77, count: 32)))
        let signer = try signer([(master, derivable: true), (high, derivable: true)])
        func selected(_ keys: [IdentityPublicKey], _ level: SecurityLevel?) -> IdentityPublicKey? {
            selectSigningKey(
                from: identity(keys), operation: "TEST", signer: signer.handle, minimumSecurityLevel: level)
        }

        XCTAssertEqual(selected([master, high], .high), high)
        XCTAssertNil(selected([master], .high))
        XCTAssertNil(selected([master], nil))
        XCTAssertEqual(selected([master, high], .master), master)
    }
}
