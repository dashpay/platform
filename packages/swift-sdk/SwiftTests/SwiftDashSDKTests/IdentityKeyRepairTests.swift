import DashSDKFFI
import Security
import SwiftData
import XCTest

@testable import SwiftDashSDK

/// `PlatformWalletManager.repairIdentityKey` and
/// `probeIdentityKeyRecoverability`: the rows a repair reads and writes, its
/// store and check of the derived private key (with the derivation injected,
/// so no recovery phrase is read), the probe of the private key the signer
/// would read, and the refusals before anything is read.
@MainActor
final class IdentityKeyRepairTests: XCTestCase {

    private let privateKey = Data(repeating: 0x21, count: 32)
    private let otherPrivateKey = Data(repeating: 0x22, count: 32)
    private let walletId = Data(repeating: 0x7A, count: 32)
    private let otherWalletId = Data(repeating: 0x7B, count: 32)
    private let identityId = Data(repeating: 0x31, count: 32)
    private let derivationPath = "m/9'/1'/5'/0'/0'/3'/2'"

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

    /// Identity private key metadata for key 2 of the test identity, as the
    /// wallet writes it.
    private func metadata(_ keyType: KeyType, data: Data, wallet: Data? = nil) -> IdentityPrivateKeyMetadata {
        IdentityPrivateKeyMetadata(
            identityId: identityId.toBase58String(), keyId: 2, walletId: (wallet ?? walletId).toHexString(),
            identityIndex: 3, keyIndex: 2, derivationPath: derivationPath, publicKey: data.toHexString(),
            publicKeyHash: "", keyType: keyType.rawValue, purpose: 0, securityLevel: 2)
    }

    /// The test wallet, its identity (index 3) on testnet, and the identity's
    /// key 2 of `keyType` holding `data`, linked to the identity, inserted
    /// and saved in `context`.
    @discardableResult
    private func insertIdentityKey(
        _ keyType: KeyType,
        data: Data,
        identifier: String? = nil,
        linkedTo wallet: Data? = nil,
        in context: ModelContext
    ) throws -> PersistentPublicKey {
        let walletRow = PersistentWallet(walletId: wallet ?? walletId, network: .testnet)
        context.insert(walletRow)
        let identity = PersistentIdentity(identityId: identityId, network: .testnet, identityIndex: 3)
        context.insert(identity)
        identity.wallet = walletRow
        let row = PersistentPublicKey(
            keyId: 2, purpose: .authentication, securityLevel: .high, keyType: keyType,
            publicKeyData: data, identityId: identityId.toBase58String())
        row.privateKeyKeychainIdentifier = identifier
        context.insert(row)
        row.identity = identity
        identity.addPublicKey(row)
        try context.save()
        return row
    }

    private func target(_ keyType: KeyType, data: Data) -> IdentityKeyRepairTarget {
        IdentityKeyRepairTarget(
            walletId: walletId, identityId: identityId, identityIndex: 3, keyId: 2, keyType: keyType,
            publicKeyData: data, purpose: KeyPurpose.authentication.rawValue,
            securityLevel: SecurityLevel.high.rawValue)
    }

    private func probe(
        _ data: Data,
        _ keyType: KeyType?,
        container: ModelContainer,
        keychain: KeychainManager
    ) throws -> Bool {
        try PlatformWalletManager.probeStoredIdentityPrivateKey(
            publicKeyData: data, keyType: keyType, modelContainer: container, keychain: keychain,
            network: .testnet)
    }

    private func assertThrows<T>(
        _ expected: PlatformWalletError,
        _ body: () throws -> T,
        file: StaticString = #filePath,
        line: UInt = #line
    ) {
        XCTAssertThrowsError(try body(), file: file, line: line) { error in
            guard let error = error as? PlatformWalletError else {
                return XCTFail("expected \(expected), got \(error)", file: file, line: line)
            }
            XCTAssertEqual(error.resultCode, expected.resultCode, "\(error)", file: file, line: line)
        }
    }

    // MARK: - The probe

    /// The private key the signer reads for the key's data (the item the
    /// first row holding it names) is usable only when Rust finds it is the
    /// key's: the key's own private key is, another key's is not, and nothing
    /// stored is not.
    func testProbeIsTrueOnlyForTheKeysOwnStoredPrivateKey() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        let account = "identity_privkey.\(walletId.toHexString()).\(derivationPath)"
        try insertIdentityKey(.ecdsaSecp256k1, data: data, identifier: account, in: ModelContext(container))
        defer { keychain.deleteKeyData(identifier: account) }

        XCTAssertFalse(try probe(data, .ecdsaSecp256k1, container: container, keychain: keychain))
        keychain.storeIdentityPrivateKey(
            privateKey, derivationPath: derivationPath, metadata: metadata(.ecdsaSecp256k1, data: data))
        XCTAssertTrue(try probe(data, .ecdsaSecp256k1, container: container, keychain: keychain))
        keychain.storeIdentityPrivateKey(
            otherPrivateKey, derivationPath: derivationPath, metadata: metadata(.ecdsaSecp256k1, data: data))
        XCTAssertFalse(try probe(data, .ecdsaSecp256k1, container: container, keychain: keychain))
    }

    /// Without a key type, the type the stored item's metadata records is
    /// checked; an item that records none (a bare key under the row's
    /// reference) is not usable without a type, and is with one.
    func testProbeWithoutAKeyTypeTakesTheTypeTheItemRecords() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        let bare = "privkey_test_bare"
        try insertIdentityKey(.ecdsaSecp256k1, data: data, identifier: bare, in: ModelContext(container))
        defer { keychain.deleteKeyData(identifier: bare) }

        XCTAssertNotNil(keychain.storeKeyData(privateKey, identifier: bare))
        XCTAssertFalse(try probe(data, nil, container: container, keychain: keychain), "no type is known")
        XCTAssertTrue(try probe(data, .ecdsaSecp256k1, container: container, keychain: keychain))

        let account = "identity_privkey.\(walletId.toHexString()).\(derivationPath)"
        defer { keychain.deleteKeyData(identifier: account) }
        keychain.deleteKeyData(identifier: bare)
        keychain.storeIdentityPrivateKey(
            privateKey, derivationPath: derivationPath, metadata: metadata(.ecdsaSecp256k1, data: data))
        // The row's reference names nothing now: the item labelled with the
        // data is read, and its metadata records the type.
        XCTAssertTrue(try probe(data, nil, container: container, keychain: keychain))
    }

    /// With no row holding the data, the item labelled with the data's hex is
    /// the one checked, as the signer's fallback reads it; asked as another
    /// key type, Rust does not find it is that key's private key.
    func testProbeFindsTheLabelledItemWithoutARow() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        let account = try XCTUnwrap(keychain.storeIdentityPrivateKey(
            privateKey, derivationPath: derivationPath, metadata: metadata(.ecdsaSecp256k1, data: data)))
        defer { keychain.deleteKeyData(identifier: account) }

        XCTAssertTrue(try probe(data, .ecdsaSecp256k1, container: container, keychain: keychain))
        XCTAssertFalse(try probe(data, .ecdsaHash160, container: container, keychain: keychain))
    }

    /// A key type the signer does not sign with (ML-KEM-768, whose private
    /// key is a 64 byte seed) is answered, not refused.
    func testProbeAnswersForAKeyTypeTheSignerDoesNotSignWith() throws {
        XCTAssertFalse(IdentityPrivateKeySigner.signsKeyType(KeyType.mlKem768.rawValue))
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        let seed = Data(repeating: 0x21, count: 64)
        let data = try keyData(.mlKem768, privateKey: seed)
        let account = "identity_privkey.\(walletId.toHexString()).\(derivationPath)"
        try insertIdentityKey(.mlKem768, data: data, identifier: account, in: ModelContext(container))
        defer { keychain.deleteKeyData(identifier: account) }

        keychain.storeIdentityPrivateKey(
            seed, derivationPath: derivationPath, metadata: metadata(.mlKem768, data: data))
        XCTAssertTrue(try probe(data, .mlKem768, container: container, keychain: keychain))
        XCTAssertTrue(try probe(data, nil, container: container, keychain: keychain))
    }

    /// A Keychain that refuses the read (a locked device) throws: whether a
    /// private key is stored is unknown, so it is never answered `false`.
    func testProbeThrowsWhenTheKeychainCannotBeRead() throws {
        let container = try DashModelContainer.createInMemory()
        let locked = KeychainManager(
            serviceName: "org.dashfoundation.tests.\(UUID().uuidString)",
            copyMatching: { _, _ in errSecInteractionNotAllowed })
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        try insertIdentityKey(.ecdsaSecp256k1, data: data, identifier: "identity_privkey.any", in: ModelContext(container))

        XCTAssertThrowsError(try probe(data, .ecdsaSecp256k1, container: container, keychain: locked)) { error in
            guard case KeychainError.retrieveFailed(let status)? = error as? KeychainError else {
                return XCTFail("expected retrieveFailed, got \(error)")
            }
            XCTAssertEqual(status, errSecInteractionNotAllowed)
        }
        // Without a row the labelled lookup is refused the same way.
        let empty = try DashModelContainer.createInMemory()
        XCTAssertThrowsError(try probe(data, .ecdsaSecp256k1, container: empty, keychain: locked))
    }

    // MARK: - Storing and checking the derived key

    /// The derived private key is stored under the wallet's account for its
    /// path, with metadata naming the identity, key, wallet, slot and type,
    /// and the stored copy is the key's.
    func testStoreRepairedKeyStoresTheDerivedKeyWithItsMetadata() throws {
        let keychain = makeKeychain()
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        let target = target(.ecdsaSecp256k1, data: data)
        var asked: (UInt32, UInt32, KeyType, Data)?

        let repaired = try PlatformWalletManager.storeRepairedIdentityKey(
            target, keychain: keychain, network: .testnet
        ) { identityIndex, keyId, keyType, expected in
            asked = (identityIndex, keyId, keyType, expected)
            return ManagedPlatformWallet.DerivedIdentityKey(
                keyType: keyType, identityIndex: identityIndex, keyIndex: keyId,
                derivationPath: self.derivationPath, publicKeyData: expected,
                publicKeyHash: Data(repeating: 0x88, count: 20), privateKeyData: self.privateKey)
        }
        defer { keychain.deleteKeyData(identifier: repaired.account) }

        XCTAssertEqual(asked?.0, 3)
        XCTAssertEqual(asked?.1, 2)
        XCTAssertEqual(asked?.2, .ecdsaSecp256k1)
        XCTAssertEqual(asked?.3, data, "the row's data is the expected data")
        XCTAssertEqual(repaired.account, "identity_privkey.\(walletId.toHexString()).\(derivationPath)")
        XCTAssertEqual(repaired.derivationPath, derivationPath)

        let stored = try XCTUnwrap(keychain.readStoredSecret(account: repaired.account).get())
        XCTAssertEqual(stored.data, privateKey)
        let recorded = try JSONDecoder().decode(
            IdentityPrivateKeyMetadata.self, from: try XCTUnwrap(stored.metadata))
        XCTAssertEqual(recorded.identityId, identityId.toBase58String())
        XCTAssertEqual(recorded.keyId, 2)
        XCTAssertEqual(recorded.walletId, walletId.toHexString())
        XCTAssertEqual(recorded.identityIndex, 3)
        XCTAssertEqual(recorded.keyIndex, 2)
        XCTAssertEqual(recorded.publicKey, data.toHexString())
        XCTAssertEqual(recorded.publicKeyHash, String(repeating: "88", count: 20))
        XCTAssertEqual(recorded.keyType, KeyType.ecdsaSecp256k1.rawValue)
        XCTAssertEqual(recorded.purpose, KeyPurpose.authentication.rawValue)
        XCTAssertEqual(recorded.securityLevel, SecurityLevel.high.rawValue)
    }

    /// A derivation Rust refused (the key derived at the slot is another key)
    /// is thrown as it is, and nothing is stored.
    func testStoreRepairedKeyStoresNothingWhenTheDerivationIsRefused() throws {
        let keychain = makeKeychain()
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)

        assertThrows(.notFound("")) {
            try PlatformWalletManager.storeRepairedIdentityKey(
                target(.ecdsaSecp256k1, data: data), keychain: keychain, network: .testnet
            ) { _, _, _, _ in
                throw PlatformWalletError.notFound("the derived key is not the expected key")
            }
        }
        let items = try keychain.storedIdentityKeyItems(identityId: identityId, keyIndex: 2).get()
        XCTAssertTrue(items.isEmpty)
    }

    /// A stored copy Rust does not find is the key's fails the repair with
    /// `signingKeyUnavailable`.
    func testStoreRepairedKeyFailsWhenTheStoredCopyIsNotTheKeys() throws {
        let keychain = makeKeychain()
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        defer { keychain.deleteKeyData(identifier: "identity_privkey.\(walletId.toHexString()).\(derivationPath)") }

        assertThrows(.signingKeyUnavailable("")) {
            try PlatformWalletManager.storeRepairedIdentityKey(
                target(.ecdsaSecp256k1, data: data), keychain: keychain, network: .testnet
            ) { identityIndex, keyId, keyType, expected in
                ManagedPlatformWallet.DerivedIdentityKey(
                    keyType: keyType, identityIndex: identityIndex, keyIndex: keyId,
                    derivationPath: self.derivationPath, publicKeyData: expected,
                    publicKeyHash: Data(repeating: 0x88, count: 20), privateKeyData: self.otherPrivateKey)
            }
        }
    }

    /// A stored copy that cannot be read back (a locked device) throws the
    /// Keychain's error.
    func testStoreRepairedKeyThrowsWhenTheStoredCopyCannotBeReadBack() throws {
        let service = "org.dashfoundation.tests.\(UUID().uuidString)"
        let locked = KeychainManager(serviceName: service, copyMatching: { _, _ in errSecInteractionNotAllowed })
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        defer {
            KeychainManager(serviceName: service)
                .deleteKeyData(identifier: "identity_privkey.\(walletId.toHexString()).\(derivationPath)")
        }

        XCTAssertThrowsError(
            try PlatformWalletManager.storeRepairedIdentityKey(
                target(.ecdsaSecp256k1, data: data), keychain: locked, network: .testnet
            ) { identityIndex, keyId, keyType, expected in
                ManagedPlatformWallet.DerivedIdentityKey(
                    keyType: keyType, identityIndex: identityIndex, keyIndex: keyId,
                    derivationPath: self.derivationPath, publicKeyData: expected,
                    publicKeyHash: Data(repeating: 0x88, count: 20), privateKeyData: self.privateKey)
            }
        ) { error in
            XCTAssertTrue(error is KeychainError, "\(error)")
        }
    }

    // MARK: - The rows

    /// The repair reads the identity index from the identity's row and the
    /// key's type, data, purpose and security level from the key's row.
    func testIdentityKeyRowReadsWhatTheRepairDerivesFrom() throws {
        let container = try DashModelContainer.createInMemory()
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        try insertIdentityKey(.ecdsaSecp256k1, data: data, in: ModelContext(container))

        let found = try PlatformWalletManager.identityKeyRow(
            walletId: walletId, identityId: identityId, keyId: 2, network: .testnet,
            in: ModelContext(container))
        XCTAssertEqual(found.target, target(.ecdsaSecp256k1, data: data))
    }

    /// An identity stored for another network, or not stored, is not found;
    /// one linked to another wallet is refused; a key id the identity has no
    /// row for is not found.
    func testIdentityKeyRowRefusesAKeyItCannotRepair() throws {
        let container = try DashModelContainer.createInMemory()
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        try insertIdentityKey(.ecdsaSecp256k1, data: data, in: ModelContext(container))
        let context = ModelContext(container)

        assertThrows(.identityNotFound("")) {
            try PlatformWalletManager.identityKeyRow(
                walletId: walletId, identityId: identityId, keyId: 2, network: .mainnet, in: context)
        }
        assertThrows(.identityNotFound("")) {
            try PlatformWalletManager.identityKeyRow(
                walletId: walletId, identityId: Data(repeating: 0x32, count: 32), keyId: 2,
                network: .testnet, in: context)
        }
        assertThrows(.invalidParameter("")) {
            try PlatformWalletManager.identityKeyRow(
                walletId: otherWalletId, identityId: identityId, keyId: 2, network: .testnet, in: context)
        }
        assertThrows(.notFound("")) {
            try PlatformWalletManager.identityKeyRow(
                walletId: walletId, identityId: identityId, keyId: 5, network: .testnet, in: context)
        }
    }

    /// Two rows that are both the key, or a stored type this SDK does not
    /// name, are refused rather than guessed at.
    func testIdentityKeyRowRefusesAnAmbiguousOrUnreadableKey() throws {
        let container = try DashModelContainer.createInMemory()
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        let setup = ModelContext(container)
        let row = try insertIdentityKey(.ecdsaSecp256k1, data: data, in: setup)

        row.keyType = "250"
        try setup.save()
        assertThrows(.invalidParameter("")) {
            try PlatformWalletManager.identityKeyRow(
                walletId: walletId, identityId: identityId, keyId: 2, network: .testnet,
                in: ModelContext(container))
        }

        row.keyType = String(KeyType.ecdsaSecp256k1.rawValue)
        let duplicate = PersistentPublicKey(
            keyId: 2, purpose: .authentication, securityLevel: .high, keyType: .ecdsaSecp256k1,
            publicKeyData: data, identityId: identityId.toBase58String())
        setup.insert(duplicate)
        try setup.save()
        assertThrows(.invalidParameter("")) {
            try PlatformWalletManager.identityKeyRow(
                walletId: walletId, identityId: identityId, keyId: 2, network: .testnet,
                in: ModelContext(container))
        }
    }

    /// The account is recorded on the key's row only while it still holds the
    /// key that was repaired; a key changed meanwhile is left as it is.
    func testRecordRepairedKeyWritesOnlyAnUnchangedRow() throws {
        let container = try DashModelContainer.createInMemory()
        let data = try keyData(.ecdsaSecp256k1, privateKey: privateKey)
        let setup = ModelContext(container)
        let row = try insertIdentityKey(.ecdsaSecp256k1, data: data, in: setup)
        let repaired = target(.ecdsaSecp256k1, data: data)

        row.publicKeyData = try keyData(.ecdsaSecp256k1, privateKey: otherPrivateKey)
        try setup.save()
        assertThrows(.notFound("")) {
            try PlatformWalletManager.recordRepairedIdentityKey(
                repaired, account: "identity_privkey.new", network: .testnet, in: ModelContext(container))
        }
        XCTAssertNil(try PlatformWalletManager.identityKeyRow(
            walletId: walletId, identityId: identityId, keyId: 2, network: .testnet,
            in: ModelContext(container)).row.privateKeyKeychainIdentifier)

        row.publicKeyData = data
        try setup.save()
        try PlatformWalletManager.recordRepairedIdentityKey(
            repaired, account: "identity_privkey.new", network: .testnet, in: ModelContext(container))
        XCTAssertEqual(try PlatformWalletManager.identityKeyRow(
            walletId: walletId, identityId: identityId, keyId: 2, network: .testnet,
            in: ModelContext(container)).row.privateKeyKeychainIdentifier, "identity_privkey.new")
    }

    // MARK: - The public calls

    private nonisolated static func okTeardownCalls() -> PlatformWalletNativeTeardownCalls {
        let ok: PlatformWalletNativeTeardownCalls.Call = { _ in
            PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }
        return PlatformWalletNativeTeardownCalls(
            spvStop: ok, platformAddressSyncStop: ok, shieldedSyncStop: ok,
            dashPaySyncStop: ok, dpnsSyncStop: ok, destroy: ok
        )
    }

    private func assertThrowsAsync(
        _ expected: PlatformWalletError,
        _ body: () async throws -> String,
        file: StaticString = #filePath,
        line: UInt = #line
    ) async {
        do {
            _ = try await body()
            XCTFail("expected \(expected), call succeeded", file: file, line: line)
        } catch let error as PlatformWalletError {
            XCTAssertEqual(error.resultCode, expected.resultCode, "\(error)", file: file, line: line)
        } catch {
            XCTFail("expected \(expected), got \(error)", file: file, line: line)
        }
    }

    /// Ids that are not 32 bytes are refused before anything else, and an
    /// unconfigured manager refuses the rest.
    func testRepairRefusesBadIdsAndAnUnconfiguredManager() async throws {
        let manager = PlatformWalletManager()
        await assertThrowsAsync(.invalidIdentifier("")) {
            try await manager.repairIdentityKey(walletId: Data(count: 31), identityId: identityId, keyId: 2)
        }
        await assertThrowsAsync(.invalidIdentifier("")) {
            try await manager.repairIdentityKey(walletId: walletId, identityId: Data(count: 33), keyId: 2)
        }
        await assertThrowsAsync(.invalidHandle("")) {
            try await manager.repairIdentityKey(walletId: walletId, identityId: identityId, keyId: 2)
        }
        XCTAssertThrowsError(try manager.probeIdentityKeyRecoverability(publicKeyData: Data([1])))
        assertThrows(.invalidParameter("")) {
            try manager.probeIdentityKeyRecoverability(publicKeyData: Data())
        }
    }

    /// A manager without a SwiftData container holds no identity keys; one
    /// that has not loaded the wallet refuses the repair and releases its
    /// admission, so a shutdown is not kept waiting.
    func testRepairRefusesWithoutStoreOrLoadedWallet() async throws {
        let manager = PlatformWalletManager.makeForTesting(handle: 42, calls: Self.okTeardownCalls())
        await assertThrowsAsync(.invalidHandle("")) {
            try await manager.repairIdentityKey(walletId: walletId, identityId: identityId, keyId: 2)
        }
        assertThrows(.invalidHandle("")) {
            try manager.probeIdentityKeyRecoverability(publicKeyData: Data([1]))
        }

        let container = try DashModelContainer.createInMemory()
        try insertIdentityKey(.ecdsaSecp256k1, data: try keyData(.ecdsaSecp256k1, privateKey: privateKey), in: ModelContext(container))
        manager.modelContainer = container
        manager.signerNetwork = .testnet
        await assertThrowsAsync(.notFound("")) {
            try await manager.repairIdentityKey(walletId: walletId, identityId: identityId, keyId: 2)
        }
        XCTAssertFalse(manager.hasAdmittedNativeOp)

        _ = await manager.shutdown()
        PlatformWalletManager.destroyQueue.sync {}
    }
}
