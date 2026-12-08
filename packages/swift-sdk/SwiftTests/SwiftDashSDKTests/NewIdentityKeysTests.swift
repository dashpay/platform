import DashSDKFFI
import SwiftData
import XCTest

@testable import SwiftDashSDK

/// The keys a new identity registers, as Swift marshals them:
/// `ManagedPlatformWallet.prePersistIdentityKeysForRegistration(identityIndex:)`
/// returns the rows of `platform_wallet_derive_and_persist_new_identity_keys`
/// with the roles Rust gave each one, and the `IdentityKeyPersister` callback
/// stores each private key so `KeychainSigner` signs it by its key type, during
/// registration and afterwards. The network decides the set, so no test here
/// asks Rust for it; they feed the marshalling the rows Rust returns for each
/// set, and the persister the arguments Rust passes for an ML-DSA-65 key.
@MainActor
final class NewIdentityKeysTests: XCTestCase {

    private typealias Pubkey = ManagedPlatformWallet.IdentityPubkey

    private let walletId = Data(repeating: 0x6E, count: 32)
    private let identityId = Data(repeating: 0x6F, count: 32)
    private let payload = Data(repeating: 0x07, count: 32)

    // MARK: - Rows to IdentityPubkey

    /// One key as `NewIdentityKeyFFI` carries it, the public key data owned by
    /// the test.
    private struct RowSpec {
        let keyId: UInt32
        let keyType: UInt8
        let purpose: UInt8
        let securityLevel: UInt8
        let publicKey: Data
    }

    /// Calls `body` with a `NewIdentityKeysFFI` holding `specs` in order, laid
    /// out as Rust returns it (no private keys on this export's rows).
    private func withRows<T>(
        _ specs: [RowSpec],
        _ body: (NewIdentityKeysFFI) throws -> T
    ) rethrows -> T {
        let buffers = specs.map { spec -> UnsafeMutableBufferPointer<UInt8> in
            let buffer = UnsafeMutableBufferPointer<UInt8>.allocate(capacity: spec.publicKey.count)
            _ = buffer.initialize(from: spec.publicKey)
            return buffer
        }
        defer { buffers.forEach { $0.deallocate() } }
        var rows = zip(specs, buffers).map { spec, buffer -> NewIdentityKeyFFI in
            var row = NewIdentityKeyFFI()
            row.key_id = spec.keyId
            row.key_type = spec.keyType
            row.purpose = spec.purpose
            row.security_level = spec.securityLevel
            row.public_key = buffer.baseAddress
            row.public_key_len = UInt(buffer.count)
            return row
        }
        return try rows.withUnsafeMutableBufferPointer { items in
            try body(NewIdentityKeysFFI(
                items: items.baseAddress,
                count: UInt(items.count),
                funding_minimum_credits: 366_789_000
            ))
        }
    }

    /// The struct Rust hands back is read at Rust's offsets: 24 bytes, the
    /// funding minimum at 16 after the rows and their count, each row 72
    /// bytes. A header out of step with the library fails here, not in a read
    /// past the struct.
    func testTheKeysStructHasRustsLayout() {
        XCTAssertEqual(MemoryLayout<NewIdentityKeysFFI>.size, 24)
        XCTAssertEqual(MemoryLayout<NewIdentityKeysFFI>.alignment, 8)
        XCTAssertEqual(MemoryLayout<NewIdentityKeysFFI>.offset(of: \.items), 0)
        XCTAssertEqual(MemoryLayout<NewIdentityKeysFFI>.offset(of: \.count), 8)
        XCTAssertEqual(MemoryLayout<NewIdentityKeysFFI>.offset(of: \.funding_minimum_credits), 16)
        XCTAssertEqual(MemoryLayout<NewIdentityKeyFFI>.size, 72)
        XCTAssertEqual(MemoryLayout<NewIdentityKeyFFI>.stride, 72)
        XCTAssertEqual(MemoryLayout<NewIdentityKeyFFI>.offset(of: \.private_key_len), 64)
    }

    private func mlDsa65Key(_ fill: UInt8) -> Data { Data(repeating: fill, count: 1952) }
    private func secp256k1Key(_ fill: UInt8) -> Data { Data([0x02] + [UInt8](repeating: fill, count: 32)) }

    /// The ML-DSA-65 set a new identity registers from protocol version 16:
    /// 0 AUTHENTICATION MASTER, 1 AUTHENTICATION HIGH, 2 AUTHENTICATION
    /// CRITICAL, 3 TRANSFER CRITICAL, each a 1,952-byte key. Every row comes
    /// back with its own type, purpose and security level and its full key
    /// data, in order.
    func testRowsOfThePostQuantumSetKeepTheRolesRustGaveThem() throws {
        let specs = [
            RowSpec(keyId: 0, keyType: 5, purpose: 0, securityLevel: 0, publicKey: mlDsa65Key(0xA0)),
            RowSpec(keyId: 1, keyType: 5, purpose: 0, securityLevel: 2, publicKey: mlDsa65Key(0xA1)),
            RowSpec(keyId: 2, keyType: 5, purpose: 0, securityLevel: 1, publicKey: mlDsa65Key(0xA2)),
            RowSpec(keyId: 3, keyType: 5, purpose: 3, securityLevel: 1, publicKey: mlDsa65Key(0xA3)),
        ]

        let pubkeys = try withRows(specs) { try ManagedPlatformWallet.identityPubkeys(fromNewIdentityKeys: $0) }

        XCTAssertEqual(pubkeys, [
            Pubkey(keyId: 0, keyType: .mlDsa65, purpose: .authentication, securityLevel: .master,
                   pubkeyBytes: mlDsa65Key(0xA0)),
            Pubkey(keyId: 1, keyType: .mlDsa65, purpose: .authentication, securityLevel: .high,
                   pubkeyBytes: mlDsa65Key(0xA1)),
            Pubkey(keyId: 2, keyType: .mlDsa65, purpose: .authentication, securityLevel: .critical,
                   pubkeyBytes: mlDsa65Key(0xA2)),
            Pubkey(keyId: 3, keyType: .mlDsa65, purpose: .transfer, securityLevel: .critical,
                   pubkeyBytes: mlDsa65Key(0xA3)),
        ])
        XCTAssertTrue(pubkeys.allSatisfy { $0.pubkeyBytes.count == 1952 && !$0.readOnly && $0.contractBounds == nil })
    }

    /// The classical set a new identity registers before protocol version
    /// 16 orders its levels differently (1 CRITICAL, 2 HIGH); the rows keep
    /// that order too, so nothing on the Swift side assigns a level by key id.
    func testRowsOfTheClassicalSetKeepTheRolesRustGaveThem() throws {
        let specs = [
            RowSpec(keyId: 0, keyType: 0, purpose: 0, securityLevel: 0, publicKey: secp256k1Key(0xB0)),
            RowSpec(keyId: 1, keyType: 0, purpose: 0, securityLevel: 1, publicKey: secp256k1Key(0xB1)),
            RowSpec(keyId: 2, keyType: 0, purpose: 0, securityLevel: 2, publicKey: secp256k1Key(0xB2)),
            RowSpec(keyId: 3, keyType: 0, purpose: 3, securityLevel: 1, publicKey: secp256k1Key(0xB3)),
        ]

        let pubkeys = try withRows(specs) { try ManagedPlatformWallet.identityPubkeys(fromNewIdentityKeys: $0) }

        XCTAssertEqual(pubkeys.map(\.keyId), [0, 1, 2, 3])
        XCTAssertEqual(pubkeys.map(\.keyType), [.ecdsaSecp256k1, .ecdsaSecp256k1, .ecdsaSecp256k1, .ecdsaSecp256k1])
        XCTAssertEqual(pubkeys.map(\.purpose), [.authentication, .authentication, .authentication, .transfer])
        XCTAssertEqual(pubkeys.map(\.securityLevel), [.master, .critical, .high, .critical])
        XCTAssertEqual(pubkeys.map(\.pubkeyBytes), specs.map(\.publicKey))
    }

    /// A type, purpose or security level byte this SDK does not know is a
    /// broken contract, refused rather than registered under a substitute.
    func testARowWithAnUnknownDiscriminantIsRefused() {
        for (keyType, purpose, level) in [(UInt8(200), UInt8(0), UInt8(0)), (5, 200, 0), (5, 0, 200)] {
            let specs = [
                RowSpec(keyId: 0, keyType: 5, purpose: 0, securityLevel: 0, publicKey: mlDsa65Key(0xC0)),
                RowSpec(keyId: 1, keyType: keyType, purpose: purpose, securityLevel: level, publicKey: mlDsa65Key(0xC1)),
            ]
            XCTAssertThrowsError(
                try withRows(specs) { try ManagedPlatformWallet.identityPubkeys(fromNewIdentityKeys: $0) }
            ) { error in
                guard case PlatformWalletError.walletOperation(let message, _) = error else {
                    return XCTFail("expected walletOperation, got \(error)")
                }
                XCTAssertTrue(message.contains("keyId=1"), message)
            }
        }
    }

    /// No rows, or a row without key data, is a broken contract: a new
    /// identity never registers no keys or an empty key.
    func testNoRowsOrAnEmptyKeyIsRefused() {
        XCTAssertThrowsError(
            try ManagedPlatformWallet.identityPubkeys(fromNewIdentityKeys: NewIdentityKeysFFI())
        )
        let specs = [RowSpec(keyId: 0, keyType: 5, purpose: 0, securityLevel: 0, publicKey: Data())]
        XCTAssertThrowsError(
            try withRows(specs) { try ManagedPlatformWallet.identityPubkeys(fromNewIdentityKeys: $0) }
        )
    }

    /// A wallet handle Rust does not know is refused before the resolver or
    /// the persister is called: nothing is read or stored.
    func testAnUnknownWalletHandleStoresNothing() async {
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId)
        do {
            try await wallet.prePersistIdentityKeysForRegistration(identityIndex: 0, keychain: keychain)
            XCTFail("an unknown wallet handle derives no keys")
        } catch PlatformWalletError.notFound(_, let payment) {
            XCTAssertNil(payment, "refused at the FFI boundary, before any wallet error classified it")
        } catch {
            XCTFail("expected notFound, got \(error)")
        }
        XCTAssertTrue(keychain.allIdentityPrivateKeyMetadata().isEmpty)
    }

    // MARK: - Funding minimum and wallet-selected registration

    /// The funding minimum goes to `platform_wallet_new_identity_funding_minimum`
    /// with the wallet's handle; a handle Rust does not know comes back as
    /// `.notFound`, refused at the FFI boundary with no class.
    func testTheFundingMinimumOfAnUnknownWalletHandleIsNotFound() async {
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId)
        for includeDashPayKeys in [false, true] {
            do {
                _ = try await wallet.newIdentityFundingMinimumCredits(includeDashPayKeys: includeDashPayKeys)
                XCTFail("an unknown wallet handle has no funding minimum")
            } catch PlatformWalletError.notFound(_, let payment) {
                XCTAssertNil(payment)
            } catch {
                XCTFail("expected notFound, got \(error)")
            }
        }
    }

    /// A registration from the account's addresses goes to
    /// `platform_wallet_register_identity_with_signer_auto`, which takes no
    /// inputs: an unknown wallet handle comes back as `.notFound` from its
    /// wallet lookup, where the explicit-input export would have refused the
    /// missing inputs as a null pointer before it.
    func testARegistrationFromTheAccountsAddressesTakesNoInputs() async throws {
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId)
        let signer = KeychainSigner(modelContainer: try DashModelContainer.createInMemory(), network: .testnet)
        let key = Pubkey(
            keyId: 0, keyType: .ecdsaSecp256k1, purpose: .authentication, securityLevel: .master,
            pubkeyBytes: secp256k1Key(0xD0)
        )
        do {
            _ = try await wallet.registerIdentityFromAddresses(
                accountIndex: 0,
                amountCredits: 50_000_000,
                identityIndex: 0,
                identityPubkeys: [key],
                signer: signer
            )
            XCTFail("an unknown wallet handle registers nothing")
        } catch PlatformWalletError.notFound {
        } catch {
            XCTFail("expected notFound, got \(error)")
        }
    }

    // MARK: - Persister and signer

    /// What Rust hands the persister for key `keyId` of a new identity at
    /// identity index 0: an ML-DSA-65 key whose private key is the 32-byte
    /// seed `seed`, at the ML-DSA-65 path. Calls the persister's own callback
    /// through its handle, as Rust does, and returns what the callback
    /// returned.
    private func persistMlDsa65Key(
        _ persister: IdentityKeyPersister,
        keyId: UInt32,
        seed: Data,
        publicKey: Data
    ) throws -> UInt8 {
        let handle = try XCTUnwrap(persister.handle)
        let persistKey = try XCTUnwrap(handle.pointee.vtable.pointee.persist_key)
        let context = UnsafeRawPointer(handle.pointee.ctx)
        let path = "m/9'/1'/5'/0'/5'/0'/\(keyId)'"
        let hash = [UInt8](repeating: 0x48, count: 20)
        return walletId.withUnsafeBytes { wallet in
            publicKey.withUnsafeBytes { key in
                seed.withUnsafeBytes { secret in
                    hash.withUnsafeBufferPointer { hashBytes in
                        path.withCString { pathBytes in
                            var args = PersistKeyArgs(
                                wallet_id_bytes: wallet.bindMemory(to: UInt8.self).baseAddress,
                                identity_index: 0,
                                key_id: keyId,
                                key_index: keyId,
                                derivation_path_cstr: pathBytes,
                                public_key_bytes: key.bindMemory(to: UInt8.self).baseAddress,
                                public_key_len: UInt(publicKey.count),
                                public_key_hash_bytes: hashBytes.baseAddress,
                                private_key_bytes: secret.bindMemory(to: UInt8.self).baseAddress,
                                key_type: KeyType.mlDsa65.rawValue,
                                purpose: KeyPurpose.authentication.rawValue,
                                security_level: SecurityLevel.master.rawValue
                            )
                            return persistKey(context, &args)
                        }
                    }
                }
            }
        }
    }

    /// Writes the key rows the persister callback writes once Platform
    /// accepted the identity, for an ML-DSA-65 key Rust gave no derivation
    /// breadcrumb (a registration that did not check it against the seed).
    private func persistRegisteredKeyWithoutBreadcrumb(
        _ container: ModelContainer,
        keyId: UInt32,
        publicKey: Data
    ) {
        let handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
        let entry = PlatformWalletPersistenceHandler.IdentityKeyEntrySnapshot(
            identityId: identityId,
            keyId: keyId,
            purpose: KeyPurpose.authentication.rawValue,
            securityLevel: SecurityLevel.master.rawValue,
            keyType: KeyType.mlDsa65.rawValue,
            readOnly: false,
            disabledAt: nil,
            totalBudget: nil,
            expiresAt: nil,
            publicKeyData: publicKey,
            publicKeyHash: Data(repeating: 0x48, count: 20),
            walletId: nil,
            derivationIndices: nil,
            contractBounds: nil
        )
        handler.beginChangeset(walletId: walletId)
        XCTAssertNoThrow(try handler.persistIdentityKeys(walletId: walletId, upserts: [entry], removed: []))
        _ = handler.endChangeset(walletId: walletId, success: true)
    }

    /// The persister stores an ML-DSA-65 key's 32-byte seed under the
    /// `pending` identity with the key's type, and the signer signs with it
    /// in the ML-DSA-65 scheme: during registration (no SwiftData row yet),
    /// after Platform accepted the identity without giving the key a
    /// breadcrumb (a row with no Keychain reference and no breadcrumb), and
    /// after a restart (a new signer over the same stores). It never signs the
    /// seed as a secp256k1 key.
    func testAnMlDsa65SeedThePersisterStoresSignsDuringAndAfterRegistration() throws {
        let seed = Data(repeating: 0x5D, count: 32)
        let publicKey = try identityKeyData(privateKey: seed, keyType: .mlDsa65)
        XCTAssertEqual(publicKey.count, 1952)
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let persister = IdentityKeyPersister(keychain: keychain)
        let account = "identity_privkey.\(walletId.toHexString()).m/9'/1'/5'/0'/5'/0'/0'"
        addTeardownBlock { keychain.deleteKeyData(identifier: account) }

        XCTAssertEqual(
            try persistMlDsa65Key(persister, keyId: 0, seed: seed, publicKey: publicKey),
            UInt8(PERSIST_KEY_SUCCESS)
        )

        let captured = try XCTUnwrap(persister.persistedKeys.first)
        XCTAssertEqual(persister.persistedKeys.count, 1)
        XCTAssertEqual(captured.keyType, KeyType.mlDsa65.rawValue)
        XCTAssertEqual(captured.publicKey, publicKey)
        let stored = try XCTUnwrap(keychain.allIdentityPrivateKeyMetadata().first)
        XCTAssertEqual(stored.identityId, "pending")
        XCTAssertEqual(stored.keyType, KeyType.mlDsa65.rawValue)
        XCTAssertEqual(stored.derivationPath, "m/9'/1'/5'/0'/5'/0'/0'")
        XCTAssertEqual(keychain.retrieveIdentityPrivateKey(publicKeyHex: publicKey.toHexString()), seed)

        // During registration: no SwiftData row yet.
        let container = try DashModelContainer.createInMemory()
        let duringRegistration = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        XCTAssertTrue(duringRegistration.canSign(publicKey: publicKey, keyType: KeyType.mlDsa65.rawValue))
        XCTAssertEqual(
            try duringRegistration.signOnDemand(
                publicKey: publicKey, keyType: KeyType.mlDsa65.rawValue, data: payload
            ).get().count,
            3309
        )
        assertStoredPrivateKeyUnusable(
            duringRegistration.signOnDemand(
                publicKey: publicKey, keyType: KeyType.ecdsaSecp256k1.rawValue, data: payload
            ),
            keyType: KeyType.ecdsaSecp256k1.rawValue
        )

        // Platform accepted the identity; its key row has no breadcrumb.
        persistRegisteredKeyWithoutBreadcrumb(container, keyId: 0, publicKey: publicKey)
        let row = try XCTUnwrap(try ModelContext(container).fetch(FetchDescriptor<PersistentPublicKey>()).first)
        XCTAssertEqual(row.keyTypeEnum, .mlDsa65)
        XCTAssertNil(row.privateKeyKeychainIdentifier)
        XCTAssertNil(row.identityDerivationPath)

        // A new signer over the same stores, as after a restart.
        let afterRestart = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        XCTAssertTrue(afterRestart.canSign(publicKey: publicKey, keyType: KeyType.mlDsa65.rawValue))
        XCTAssertEqual(
            try afterRestart.signOnDemand(
                publicKey: publicKey, keyType: KeyType.mlDsa65.rawValue, data: payload
            ).get().count,
            3309
        )
        XCTAssertEqual(
            afterRestart.storedPrivateKeyMatch(
                identityId: identityId, keyId: 0, publicKey: publicKey,
                keyType: KeyType.mlDsa65.rawValue, walletId: nil
            ),
            .matches
        )
    }
}
