import DashSDKFFI
import SwiftData
import XCTest

@testable import SwiftDashSDK

/// The keys a new identity registers, as Swift marshals them:
/// `ManagedPlatformWallet.prePersistIdentityKeysForRegistration(identityIndex:)`
/// returns the rows of `platform_wallet_derive_and_persist_new_identity_keys`
/// with the roles and contract bounds Rust gave each one,
/// `provisionNewIdentity(withClassicalDashPayKeys:)` returns those of
/// `platform_wallet_provision_new_identity` with the slot the wallet picked,
/// and the
/// `IdentityKeyPersister` callback stores each private key, at the length Rust
/// gives for its type, so `KeychainSigner` signs it by its key type, during
/// registration and afterwards. The network decides the set, so no test here
/// asks Rust for it; they feed the marshalling the rows Rust returns for each
/// set, and the persister the arguments Rust passes for an ML-DSA-65, an
/// ML-DSA-65 ECDSA P-384 and an ECDSA P-384 key.
@MainActor
final class NewIdentityKeysTests: XCTestCase {

    private typealias Pubkey = ManagedPlatformWallet.IdentityPubkey
    private typealias Bounds = ManagedPlatformWallet.ContractBounds

    private let walletId = Data(repeating: 0x6E, count: 32)
    private let identityId = Data(repeating: 0x6F, count: 32)
    private let payload = Data(repeating: 0x07, count: 32)
    /// Stands for the key exchange contract's id; not uniform, so a byte
    /// read out of order shows.
    private let keyExchangeContractId = Data((0..<32).map { UInt8(0x40 + $0) })

    // MARK: - Rows to IdentityPubkey

    /// One key as `NewIdentityKeyFFI` carries it, the public key data owned by
    /// the test, with its contract bounds as Rust encodes them: none unless
    /// given, a kind, a 32-byte id and, for kind 2, a document type name.
    private struct RowSpec {
        let keyId: UInt32
        let keyType: UInt8
        let purpose: UInt8
        let securityLevel: UInt8
        let publicKey: Data
        var boundsKind: UInt8 = 0
        var boundsId = Data(count: 32)
        var boundsDocumentType: String?
    }

    /// Calls `body` with a `NewIdentityKeysFFI` holding `specs` in order, laid
    /// out as Rust returns it: no private keys on this export's rows, and each
    /// row's bounds, its document type name a C string the test owns until
    /// `body` returns, with `takesClassicalDashPayKeys` as Rust's answer on
    /// the classical DashPay pair.
    private func withRows<T>(
        _ specs: [RowSpec],
        takesClassicalDashPayKeys: Bool = false,
        _ body: (NewIdentityKeysFFI) throws -> T
    ) rethrows -> T {
        let buffers = specs.map { spec -> UnsafeMutableBufferPointer<UInt8> in
            let buffer = UnsafeMutableBufferPointer<UInt8>.allocate(capacity: spec.publicKey.count)
            _ = buffer.initialize(from: spec.publicKey)
            return buffer
        }
        defer { buffers.forEach { $0.deallocate() } }
        let documentTypes = specs.map { spec in spec.boundsDocumentType.flatMap { strdup($0) } }
        defer { documentTypes.forEach { free($0) } }
        var rows = specs.indices.map { index -> NewIdentityKeyFFI in
            let spec = specs[index]
            var row = NewIdentityKeyFFI()
            row.key_id = spec.keyId
            row.key_type = spec.keyType
            row.purpose = spec.purpose
            row.security_level = spec.securityLevel
            row.public_key = buffers[index].baseAddress
            row.public_key_len = UInt(buffers[index].count)
            row.private_key = nil
            row.private_key_len = 0
            row.contract_bounds_kind = spec.boundsKind
            withUnsafeMutableBytes(of: &row.contract_bounds_id) { $0.copyBytes(from: spec.boundsId) }
            row.contract_bounds_document_type = documentTypes[index]
            return row
        }
        return try rows.withUnsafeMutableBufferPointer { items in
            try body(NewIdentityKeysFFI(
                items: items.baseAddress,
                count: UInt(items.count),
                funding_minimum_credits: 366_789_000,
                takes_classical_dashpay_keys: takesClassicalDashPayKeys
            ))
        }
    }

    /// The struct Rust hands back is read at Rust's offsets: 32 bytes, the
    /// funding minimum at 16 after the rows and their count, and Rust's
    /// answer on the classical DashPay pair at 24; each row 120 bytes, with
    /// its private key's length at 64 and its contract bounds after it: the
    /// kind at 72, the 32-byte id at 73 and the document type name at 112. A
    /// header out of step with the library fails here, not in a read past
    /// the struct.
    func testTheKeysStructHasRustsLayout() {
        XCTAssertEqual(MemoryLayout<NewIdentityKeysFFI>.size, 32)
        XCTAssertEqual(MemoryLayout<NewIdentityKeysFFI>.stride, 32)
        XCTAssertEqual(MemoryLayout<NewIdentityKeysFFI>.alignment, 8)
        XCTAssertEqual(MemoryLayout<NewIdentityKeysFFI>.offset(of: \.items), 0)
        XCTAssertEqual(MemoryLayout<NewIdentityKeysFFI>.offset(of: \.count), 8)
        XCTAssertEqual(MemoryLayout<NewIdentityKeysFFI>.offset(of: \.funding_minimum_credits), 16)
        XCTAssertEqual(MemoryLayout<NewIdentityKeysFFI>.offset(of: \.takes_classical_dashpay_keys), 24)
        XCTAssertEqual(MemoryLayout<NewIdentityKeyFFI>.size, 120)
        XCTAssertEqual(MemoryLayout<NewIdentityKeyFFI>.stride, 120)
        XCTAssertEqual(MemoryLayout<NewIdentityKeyFFI>.alignment, 8)
        XCTAssertEqual(MemoryLayout<NewIdentityKeyFFI>.offset(of: \.private_key_len), 64)
        XCTAssertEqual(MemoryLayout<NewIdentityKeyFFI>.offset(of: \.contract_bounds_kind), 72)
        XCTAssertEqual(MemoryLayout<NewIdentityKeyFFI>.offset(of: \.contract_bounds_id), 73)
        XCTAssertEqual(MemoryLayout<NewIdentityKeyFFI>.offset(of: \.contract_bounds_document_type), 112)
    }

    private func mlDsa65Key(_ fill: UInt8) -> Data { Data(repeating: fill, count: 1952) }
    private func mlDsa44Key(_ fill: UInt8) -> Data { Data(repeating: fill, count: 1312) }
    private func mlDsa65EcdsaP384Key(_ fill: UInt8) -> Data { Data(repeating: fill, count: 2001) }
    private func mlKem768EcdhP384Key(_ fill: UInt8) -> Data { Data(repeating: fill, count: 1233) }
    private func ecdsaP384Key(_ fill: UInt8) -> Data { Data([0x02] + [UInt8](repeating: fill, count: 48)) }
    private func secp256k1Key(_ fill: UInt8) -> Data { Data([0x02] + [UInt8](repeating: fill, count: 32)) }

    /// The ML-DSA-65 set: 0 AUTHENTICATION MASTER, 1 AUTHENTICATION HIGH,
    /// 2 AUTHENTICATION CRITICAL, 3 TRANSFER CRITICAL, each a 1,952-byte key.
    /// Every row comes back with its own type, purpose and security level and
    /// its full key data, in order.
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

    /// The six keys a new identity registers on a protocol version 16
    /// network: 0 AUTHENTICATION MASTER ML-DSA-65 ECDSA P-384, 1
    /// AUTHENTICATION HIGH ML-DSA-44, 2 AUTHENTICATION CRITICAL and 3
    /// TRANSFER CRITICAL ML-DSA-65, then the two it holds for key exchanges,
    /// 4 DECRYPTION MEDIUM ML-KEM-768 ECDH P-384 and 5 AUTHENTICATION MEDIUM
    /// ECDSA P-384, each bound to the key exchange contract's
    /// `keyExchange` type. Every row comes back in order with its role, its
    /// full key data and its bounds, so keys 4 and 5 are registered bound.
    func testRowsOfTheProtocolVersion16SetKeepTheirRolesAndBounds() throws {
        let specs = [
            RowSpec(keyId: 0, keyType: 11, purpose: 0, securityLevel: 0, publicKey: mlDsa65EcdsaP384Key(0xE0)),
            RowSpec(keyId: 1, keyType: 12, purpose: 0, securityLevel: 2, publicKey: mlDsa44Key(0xE1)),
            RowSpec(keyId: 2, keyType: 5, purpose: 0, securityLevel: 1, publicKey: mlDsa65Key(0xE2)),
            RowSpec(keyId: 3, keyType: 5, purpose: 3, securityLevel: 1, publicKey: mlDsa65Key(0xE3)),
            RowSpec(
                keyId: 4, keyType: 13, purpose: 2, securityLevel: 3, publicKey: mlKem768EcdhP384Key(0xE4),
                boundsKind: 2, boundsId: keyExchangeContractId, boundsDocumentType: "keyExchange"
            ),
            RowSpec(
                keyId: 5, keyType: 10, purpose: 0, securityLevel: 3, publicKey: ecdsaP384Key(0xE5),
                boundsKind: 2, boundsId: keyExchangeContractId, boundsDocumentType: "keyExchange"
            ),
        ]

        let pubkeys = try withRows(specs) { try ManagedPlatformWallet.identityPubkeys(fromNewIdentityKeys: $0) }

        let keyExchange = Bounds.singleContractDocumentType(id: keyExchangeContractId, documentTypeName: "keyExchange")
        XCTAssertEqual(pubkeys, [
            Pubkey(keyId: 0, keyType: .mlDsa65EcdsaP384, purpose: .authentication, securityLevel: .master,
                   pubkeyBytes: mlDsa65EcdsaP384Key(0xE0)),
            Pubkey(keyId: 1, keyType: .mlDsa44, purpose: .authentication, securityLevel: .high,
                   pubkeyBytes: mlDsa44Key(0xE1)),
            Pubkey(keyId: 2, keyType: .mlDsa65, purpose: .authentication, securityLevel: .critical,
                   pubkeyBytes: mlDsa65Key(0xE2)),
            Pubkey(keyId: 3, keyType: .mlDsa65, purpose: .transfer, securityLevel: .critical,
                   pubkeyBytes: mlDsa65Key(0xE3)),
            Pubkey(keyId: 4, keyType: .mlKem768EcdhP384, purpose: .decryption, securityLevel: .medium,
                   pubkeyBytes: mlKem768EcdhP384Key(0xE4), contractBounds: keyExchange),
            Pubkey(keyId: 5, keyType: .ecdsaP384, purpose: .authentication, securityLevel: .medium,
                   pubkeyBytes: ecdsaP384Key(0xE5), contractBounds: keyExchange),
        ])
        XCTAssertEqual(pubkeys.map(\.pubkeyBytes.count), [2001, 1312, 1952, 1952, 1233, 49])
    }

    /// Bounds of a whole contract (kind 1) and of a contract group (kind 3)
    /// carry no document type, and decode to their own cases with their id.
    func testRowBoundsOfAWholeContractOrAContractGroupDecodeToTheirOwnCases() throws {
        let groupId = Data((0..<32).map { UInt8(0xA0 + $0) })
        let specs = [
            RowSpec(keyId: 0, keyType: 5, purpose: 0, securityLevel: 0, publicKey: mlDsa65Key(0xF0)),
            RowSpec(
                keyId: 1, keyType: 5, purpose: 0, securityLevel: 2, publicKey: mlDsa65Key(0xF1),
                boundsKind: 1, boundsId: keyExchangeContractId
            ),
            RowSpec(
                keyId: 2, keyType: 5, purpose: 0, securityLevel: 2, publicKey: mlDsa65Key(0xF2),
                boundsKind: 3, boundsId: groupId
            ),
        ]

        let pubkeys = try withRows(specs) { try ManagedPlatformWallet.identityPubkeys(fromNewIdentityKeys: $0) }

        XCTAssertEqual(pubkeys.map(\.contractBounds), [
            nil,
            Bounds.singleContract(id: keyExchangeContractId),
            Bounds.contractGroup(id: groupId),
        ])
    }

    /// Bounds of a kind this SDK does not know, or of a document type (kind
    /// 2) without a document type name, are a broken contract: refused,
    /// never registered unbound or under other bounds.
    func testARowWithBrokenBoundsIsRefused() {
        for kind: UInt8 in [4, 0xFF, 2] {
            let specs = [
                RowSpec(keyId: 0, keyType: 5, purpose: 0, securityLevel: 0, publicKey: mlDsa65Key(0xC0)),
                RowSpec(
                    keyId: 1, keyType: 11, purpose: 0, securityLevel: 2, publicKey: mlDsa65EcdsaP384Key(0xC1),
                    boundsKind: kind, boundsId: keyExchangeContractId, boundsDocumentType: nil
                ),
            ]
            XCTAssertThrowsError(
                try withRows(specs) { try ManagedPlatformWallet.identityPubkeys(fromNewIdentityKeys: $0) },
                "kind \(kind)"
            ) { error in
                guard case PlatformWalletError.walletOperation(let message, _) = error else {
                    return XCTFail("expected walletOperation, got \(error)")
                }
                XCTAssertTrue(message.contains("keyId=1"), message)
            }
        }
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

    /// The key set carries Rust's answer on the classical DashPay pair as it
    /// is, beside the rows: `true` with the classical set's four keys, and
    /// `false` with protocol version 16's six, whose keys 4 and 5 are bound
    /// to `keyExchange`. The rows are read as without the answer.
    func testTheKeySetCarriesRustsAnswerOnTheClassicalDashPayPair() throws {
        let classical = [
            RowSpec(keyId: 0, keyType: 0, purpose: 0, securityLevel: 0, publicKey: secp256k1Key(0xB0)),
            RowSpec(keyId: 1, keyType: 0, purpose: 0, securityLevel: 1, publicKey: secp256k1Key(0xB1)),
            RowSpec(keyId: 2, keyType: 0, purpose: 0, securityLevel: 2, publicKey: secp256k1Key(0xB2)),
            RowSpec(keyId: 3, keyType: 0, purpose: 3, securityLevel: 1, publicKey: secp256k1Key(0xB3)),
        ]
        let classicalSet = try withRows(classical, takesClassicalDashPayKeys: true) {
            try ManagedPlatformWallet.newIdentityKeySet(fromNewIdentityKeys: $0)
        }
        XCTAssertTrue(classicalSet.takesClassicalDashPayKeys)
        XCTAssertEqual(
            classicalSet.keys,
            try withRows(classical) { try ManagedPlatformWallet.identityPubkeys(fromNewIdentityKeys: $0) }
        )

        let withKeyExchangeKeys = [
            RowSpec(keyId: 0, keyType: 11, purpose: 0, securityLevel: 0, publicKey: mlDsa65EcdsaP384Key(0xE0)),
            RowSpec(keyId: 1, keyType: 12, purpose: 0, securityLevel: 2, publicKey: mlDsa44Key(0xE1)),
            RowSpec(keyId: 2, keyType: 5, purpose: 0, securityLevel: 1, publicKey: mlDsa65Key(0xE2)),
            RowSpec(keyId: 3, keyType: 5, purpose: 3, securityLevel: 1, publicKey: mlDsa65Key(0xE3)),
            RowSpec(
                keyId: 4, keyType: 13, purpose: 2, securityLevel: 3, publicKey: mlKem768EcdhP384Key(0xE4),
                boundsKind: 2, boundsId: keyExchangeContractId, boundsDocumentType: "keyExchange"
            ),
            RowSpec(
                keyId: 5, keyType: 10, purpose: 0, securityLevel: 3, publicKey: ecdsaP384Key(0xE5),
                boundsKind: 2, boundsId: keyExchangeContractId, boundsDocumentType: "keyExchange"
            ),
        ]
        let keyExchangeSet = try withRows(withKeyExchangeKeys, takesClassicalDashPayKeys: false) {
            try ManagedPlatformWallet.newIdentityKeySet(fromNewIdentityKeys: $0)
        }
        XCTAssertFalse(keyExchangeSet.takesClassicalDashPayKeys)
        XCTAssertEqual(
            keyExchangeSet.keys,
            try withRows(withKeyExchangeKeys) { try ManagedPlatformWallet.identityPubkeys(fromNewIdentityKeys: $0) }
        )
        XCTAssertEqual(keyExchangeSet.keys.map(\.keyId), [0, 1, 2, 3, 4, 5])
        XCTAssertEqual(keyExchangeSet.keys.filter { $0.contractBounds != nil }.map(\.keyId), [4, 5])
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

    // MARK: - Provisioned identity

    /// The struct `platform_wallet_provision_new_identity` hands back is read
    /// at Rust's offsets: 40 bytes, the slot at 0, whether the DashPay pair
    /// is among the keys at 4, and the keys struct at 8.
    func testTheProvisionedIdentityStructHasRustsLayout() {
        XCTAssertEqual(MemoryLayout<ProvisionedIdentityFFI>.size, 40)
        XCTAssertEqual(MemoryLayout<ProvisionedIdentityFFI>.stride, 40)
        XCTAssertEqual(MemoryLayout<ProvisionedIdentityFFI>.alignment, 8)
        XCTAssertEqual(MemoryLayout<ProvisionedIdentityFFI>.offset(of: \.identity_index), 0)
        XCTAssertEqual(MemoryLayout<ProvisionedIdentityFFI>.offset(of: \.includes_classical_dashpay_keys), 4)
        XCTAssertEqual(MemoryLayout<ProvisionedIdentityFFI>.offset(of: \.keys), 8)
    }

    /// A provisioned identity carries the slot the wallet picked, the rows
    /// as the other key exports' rows are read, the funding minimum for all
    /// of them and Rust's two answers on the classical DashPay pair, each as
    /// Rust gave it. Before protocol version 16, asked for the pair: the
    /// classical four, then the pair at 4 and 5 bound to DashPay's
    /// `contactRequest` type.
    func testAProvisionedIdentityWithTheDashPayPairKeepsWhatRustGave() throws {
        let dashpayContractId = Data((0..<32).map { UInt8(0xA2 &+ $0) })
        let specs = [
            RowSpec(keyId: 0, keyType: 0, purpose: 0, securityLevel: 0, publicKey: secp256k1Key(0xB0)),
            RowSpec(keyId: 1, keyType: 0, purpose: 0, securityLevel: 1, publicKey: secp256k1Key(0xB1)),
            RowSpec(keyId: 2, keyType: 0, purpose: 0, securityLevel: 2, publicKey: secp256k1Key(0xB2)),
            RowSpec(keyId: 3, keyType: 0, purpose: 3, securityLevel: 1, publicKey: secp256k1Key(0xB3)),
            RowSpec(
                keyId: 4, keyType: 0, purpose: 1, securityLevel: 3, publicKey: secp256k1Key(0xB4),
                boundsKind: 2, boundsId: dashpayContractId, boundsDocumentType: "contactRequest"
            ),
            RowSpec(
                keyId: 5, keyType: 0, purpose: 2, securityLevel: 3, publicKey: secp256k1Key(0xB5),
                boundsKind: 2, boundsId: dashpayContractId, boundsDocumentType: "contactRequest"
            ),
        ]

        let provisioned = try withRows(specs, takesClassicalDashPayKeys: true) { keys in
            try ManagedPlatformWallet.provisionedIdentity(fromProvisioned: ProvisionedIdentityFFI(
                identity_index: 7,
                includes_classical_dashpay_keys: true,
                keys: keys
            ))
        }

        XCTAssertEqual(provisioned.identityIndex, 7)
        XCTAssertEqual(provisioned.fundingMinimumCredits, 366_789_000)
        XCTAssertTrue(provisioned.takesClassicalDashPayKeys)
        XCTAssertTrue(provisioned.includesClassicalDashPayKeys)
        XCTAssertEqual(
            provisioned.keys,
            try withRows(specs) { try ManagedPlatformWallet.identityPubkeys(fromNewIdentityKeys: $0) }
        )
        let contactRequest = Bounds.singleContractDocumentType(
            id: dashpayContractId, documentTypeName: "contactRequest"
        )
        XCTAssertEqual(Array(provisioned.keys.suffix(2)), [
            Pubkey(keyId: 4, keyType: .ecdsaSecp256k1, purpose: .encryption, securityLevel: .medium,
                   pubkeyBytes: secp256k1Key(0xB4), contractBounds: contactRequest),
            Pubkey(keyId: 5, keyType: .ecdsaSecp256k1, purpose: .decryption, securityLevel: .medium,
                   pubkeyBytes: secp256k1Key(0xB5), contractBounds: contactRequest),
        ])
    }

    /// On protocol version 16 the network takes no pair, so none is among
    /// the keys whatever was asked: the six keys, 4 and 5 bound to
    /// `keyExchange`, with both answers `false`.
    func testAProvisionedIdentityOnProtocolVersion16HasNoDashPayPair() throws {
        let specs = [
            RowSpec(keyId: 0, keyType: 11, purpose: 0, securityLevel: 0, publicKey: mlDsa65EcdsaP384Key(0xE0)),
            RowSpec(keyId: 1, keyType: 12, purpose: 0, securityLevel: 2, publicKey: mlDsa44Key(0xE1)),
            RowSpec(keyId: 2, keyType: 5, purpose: 0, securityLevel: 1, publicKey: mlDsa65Key(0xE2)),
            RowSpec(keyId: 3, keyType: 5, purpose: 3, securityLevel: 1, publicKey: mlDsa65Key(0xE3)),
            RowSpec(
                keyId: 4, keyType: 13, purpose: 2, securityLevel: 3, publicKey: mlKem768EcdhP384Key(0xE4),
                boundsKind: 2, boundsId: keyExchangeContractId, boundsDocumentType: "keyExchange"
            ),
            RowSpec(
                keyId: 5, keyType: 10, purpose: 0, securityLevel: 3, publicKey: ecdsaP384Key(0xE5),
                boundsKind: 2, boundsId: keyExchangeContractId, boundsDocumentType: "keyExchange"
            ),
        ]

        let provisioned = try withRows(specs, takesClassicalDashPayKeys: false) { keys in
            try ManagedPlatformWallet.provisionedIdentity(fromProvisioned: ProvisionedIdentityFFI(
                identity_index: 0,
                includes_classical_dashpay_keys: false,
                keys: keys
            ))
        }

        XCTAssertEqual(provisioned.identityIndex, 0)
        XCTAssertFalse(provisioned.takesClassicalDashPayKeys)
        XCTAssertFalse(provisioned.includesClassicalDashPayKeys)
        XCTAssertEqual(provisioned.keys.map(\.keyId), [0, 1, 2, 3, 4, 5])
        XCTAssertEqual(provisioned.keys.filter { $0.contractBounds != nil }.map(\.keyId), [4, 5])
    }

    /// A provisioned identity without rows is a broken contract, refused
    /// with the export's name, as the other key exports' rows are.
    func testAProvisionedIdentityWithoutRowsIsRefused() {
        XCTAssertThrowsError(
            try ManagedPlatformWallet.provisionedIdentity(fromProvisioned: ProvisionedIdentityFFI())
        ) { error in
            guard case PlatformWalletError.walletOperation(let message, _) = error else {
                return XCTFail("expected walletOperation, got \(error)")
            }
            XCTAssertTrue(message.contains("provision_new_identity"), message)
        }
    }

    /// Every returned key must have reached the Keychain: the key ids the
    /// persister stored, in the order Rust called it, are the rows' key ids.
    /// A key missing, an extra one or another order is refused, naming the
    /// export.
    func testEveryReturnedKeyMustHaveBeenPersistedInOrder() throws {
        let keys = (0..<6).map { keyId in
            Pubkey(keyId: UInt32(keyId), keyType: .ecdsaSecp256k1, purpose: .authentication,
                   securityLevel: .high, pubkeyBytes: secp256k1Key(UInt8(keyId)))
        }
        XCTAssertNoThrow(try ManagedPlatformWallet.requireEveryKeyPersisted(
            [0, 1, 2, 3, 4, 5], keys: keys, export: "provision_new_identity"
        ))
        for persisted: [UInt32] in [[0, 1, 2, 3], [0, 1, 2, 3, 4, 5, 6], [0, 1, 2, 3, 5, 4], []] {
            XCTAssertThrowsError(
                try ManagedPlatformWallet.requireEveryKeyPersisted(
                    persisted, keys: keys, export: "provision_new_identity"
                ),
                "\(persisted)"
            ) { error in
                guard case PlatformWalletError.walletOperation(let message, _) = error else {
                    return XCTFail("expected walletOperation, got \(error)")
                }
                XCTAssertTrue(message.hasPrefix("provision_new_identity returned keys"), message)
            }
        }
    }

    /// A wallet handle Rust does not know is refused as `.notFound`, with no
    /// class, before any slot is held, the resolver is called or a key is
    /// stored.
    func testProvisioningForAnUnknownWalletHandleStoresNothing() async {
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let requests = MnemonicRequests()
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId)
        for withClassicalDashPayKeys in [false, true] {
            do {
                try await wallet.provisionNewIdentity(
                    withClassicalDashPayKeys: withClassicalDashPayKeys,
                    keychain: keychain,
                    storage: RecordingWalletStorage(requests: requests)
                )
                XCTFail("an unknown wallet handle provisions no identity")
            } catch PlatformWalletError.notFound(_, let payment) {
                XCTAssertNil(payment, "refused at the FFI boundary, before any wallet error classified it")
            } catch {
                XCTFail("expected notFound, got \(error)")
            }
        }
        XCTAssertFalse(requests.wereMade, "the resolver is not called")
        XCTAssertTrue(keychain.allIdentityPrivateKeyMetadata().isEmpty, "the persister is not called")
    }

    /// Giving back a provisioned slot goes to
    /// `platform_wallet_release_provisioned_identity_slot` with the wallet's
    /// handle and the slot; a handle Rust does not know comes back as
    /// `.notFound`, refused at the FFI boundary with no class.
    func testReleasingAProvisionedSlotOfAnUnknownWalletHandleIsNotFound() async {
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId)
        for identityIndex: UInt32 in [0, 7] {
            do {
                try await wallet.releaseProvisionedIdentitySlot(identityIndex)
                XCTFail("an unknown wallet handle holds no slot")
            } catch PlatformWalletError.notFound(_, let payment) {
                XCTAssertNil(payment)
            } catch {
                XCTFail("expected notFound, got \(error)")
            }
        }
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

    /// The invitation minimum goes to `platform_wallet_invitation_minimum_duffs`
    /// with the wallet's handle; a handle Rust does not know comes back as
    /// `.notFound`, refused at the FFI boundary with no class.
    func testTheInvitationMinimumOfAnUnknownWalletHandleIsNotFound() async {
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId)
        do {
            _ = try await wallet.invitationMinimumDuffs()
            XCTFail("an unknown wallet handle has no invitation minimum")
        } catch PlatformWalletError.notFound(_, let payment) {
            XCTAssertNil(payment)
        } catch {
            XCTFail("expected notFound, got \(error)")
        }
    }

    /// The invitation amount check goes to
    /// `platform_wallet_invitation_amount_check` with the wallet's handle; a
    /// handle Rust does not know comes back as `.notFound`.
    func testTheInvitationAmountCheckOfAnUnknownWalletHandleIsNotFound() async {
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId)
        do {
            _ = try await wallet.invitationAmountCheck(amountDuffs: 300_000)
            XCTFail("an unknown wallet handle checks no amount")
        } catch PlatformWalletError.notFound(_, let payment) {
            XCTAssertNil(payment)
        } catch {
            XCTFail("expected notFound, got \(error)")
        }
    }

    /// Whether a new identity takes the classical DashPay pair goes to
    /// `platform_wallet_new_identity_takes_classical_dashpay_keys` with the
    /// wallet's handle; a handle Rust does not know comes back as
    /// `.notFound`, refused at the FFI boundary with no class.
    func testWhetherANewIdentityOfAnUnknownWalletHandleTakesTheClassicalDashPayPairIsNotFound() async {
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId)
        do {
            _ = try await wallet.newIdentityTakesClassicalDashPayKeys()
            XCTFail("an unknown wallet handle has no answer")
        } catch PlatformWalletError.notFound(_, let payment) {
            XCTAssertNil(payment)
        } catch {
            XCTFail("expected notFound, got \(error)")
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

    // MARK: - Keys for key exchanges

    /// Whether a resolver asked a ``RecordingWalletStorage`` for a mnemonic.
    /// The resolver may ask from a Rust thread. Kept apart from the storage,
    /// which the call it is passed to takes, so the test can read it after.
    private final class MnemonicRequests: @unchecked Sendable {
        private let lock = NSLock()
        private var asked = false

        var wereMade: Bool {
            lock.lock()
            defer { lock.unlock() }
            return asked
        }

        func record() {
            lock.lock()
            asked = true
            lock.unlock()
        }
    }

    /// A `WalletStorage` that holds no mnemonic and records each request for
    /// one in `requests`.
    private final class RecordingWalletStorage: WalletStorage {
        private let requests: MnemonicRequests

        init(requests: MnemonicRequests) {
            self.requests = requests
            super.init()
        }

        override func retrieveMnemonicUTF8Bytes(for walletId: Data) throws -> Data {
            requests.record()
            throw WalletStorageError.mnemonicNotFound
        }
    }

    /// Whether an identity needs keys for key exchanges goes to
    /// `platform_wallet_identity_needs_key_exchange_keys` with the wallet's
    /// handle; a handle Rust does not know comes back as `.notFound`, refused
    /// at the FFI boundary with no class.
    func testWhetherAnIdentityOfAnUnknownWalletHandleNeedsKeyExchangeKeysIsNotFound() async {
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId)
        do {
            _ = try await wallet.identityNeedsKeyExchangeKeys(identityId: identityId)
            XCTFail("an unknown wallet handle has no answer")
        } catch PlatformWalletError.notFound(_, let payment) {
            XCTAssertNil(payment)
        } catch {
            XCTFail("expected notFound, got \(error)")
        }
    }

    /// The keys for key exchanges of a wallet handle Rust does not know are
    /// refused as `.notFound` before the resolver or the persister is called:
    /// no mnemonic is read and nothing is stored.
    func testTheKeyExchangeKeysOfAnUnknownWalletHandleStoreNothing() async {
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let requests = MnemonicRequests()
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId)
        do {
            _ = try await wallet.prePersistKeyExchangeKeys(
                identityId: identityId,
                keychain: keychain,
                storage: RecordingWalletStorage(requests: requests)
            )
            XCTFail("an unknown wallet handle derives no keys")
        } catch PlatformWalletError.notFound(_, let payment) {
            XCTAssertNil(payment, "refused at the FFI boundary, before any wallet error classified it")
        } catch {
            XCTFail("expected notFound, got \(error)")
        }
        XCTAssertFalse(requests.wereMade, "the resolver is not called")
        XCTAssertTrue(keychain.allIdentityPrivateKeyMetadata().isEmpty, "the persister is not called")
    }

    /// An identity id that is not 32 bytes is refused as `.invalidParameter`
    /// by both key exchange calls before anything else: no trap, Rust is not
    /// called, no mnemonic is read and nothing is stored.
    func testAnIdentityIdOfTheWrongLengthIsRefusedBeforeAnyKeyExchangeCall() async {
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId)
        for length in [31, 33] {
            let badId = Data(repeating: 0x6F, count: length)
            do {
                _ = try await wallet.identityNeedsKeyExchangeKeys(identityId: badId)
                XCTFail("a \(length)-byte identity id has no answer")
            } catch PlatformWalletError.invalidParameter {
            } catch {
                XCTFail("\(length) bytes: expected invalidParameter, got \(error)")
            }

            let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
            let requests = MnemonicRequests()
            do {
                _ = try await wallet.prePersistKeyExchangeKeys(
                    identityId: badId,
                    keychain: keychain,
                    storage: RecordingWalletStorage(requests: requests)
                )
                XCTFail("a \(length)-byte identity id derives no keys")
            } catch PlatformWalletError.invalidParameter {
            } catch {
                XCTFail("\(length) bytes: expected invalidParameter, got \(error)")
            }
            XCTAssertFalse(requests.wereMade, "\(length) bytes: the resolver is not called")
            XCTAssertTrue(
                keychain.allIdentityPrivateKeyMetadata().isEmpty,
                "\(length) bytes: the persister is not called"
            )
        }
    }

    /// No rows from `platform_wallet_key_exchange_keys` mean the identity
    /// needs no key for key exchanges: no keys, not a broken contract.
    func testNoKeyExchangeRowsAreNoKeys() throws {
        XCTAssertEqual(try ManagedPlatformWallet.addedPubkeys(fromKeys: NewIdentityKeysFFI(), export: "key_exchange_keys"), [])
    }

    /// The rows of the two keys an identity adds for key exchanges come back
    /// in order with the key ids Rust picked (here 7 and 8, after the
    /// identity's highest), their roles, their full key data and their bounds
    /// to the key exchange contract's `keyExchange` type: the ML-KEM-768 ECDH
    /// P-384 DECRYPTION MEDIUM key an exchange is written to, then the
    /// ECDSA P-384 AUTHENTICATION MEDIUM key that signs exchanges.
    func testKeyExchangeRowsKeepTheKeyIdsRolesAndBoundsRustGave() throws {
        let specs = [
            RowSpec(
                keyId: 7, keyType: 13, purpose: 2, securityLevel: 3, publicKey: mlKem768EcdhP384Key(0x97),
                boundsKind: 2, boundsId: keyExchangeContractId, boundsDocumentType: "keyExchange"
            ),
            RowSpec(
                keyId: 8, keyType: 10, purpose: 0, securityLevel: 3, publicKey: ecdsaP384Key(0x98),
                boundsKind: 2, boundsId: keyExchangeContractId, boundsDocumentType: "keyExchange"
            ),
        ]

        let pubkeys = try withRows(specs) {
            try ManagedPlatformWallet.addedPubkeys(fromKeys: $0, export: "key_exchange_keys")
        }

        let keyExchange = Bounds.singleContractDocumentType(id: keyExchangeContractId, documentTypeName: "keyExchange")
        XCTAssertEqual(pubkeys, [
            Pubkey(keyId: 7, keyType: .mlKem768EcdhP384, purpose: .decryption, securityLevel: .medium,
                   pubkeyBytes: mlKem768EcdhP384Key(0x97), contractBounds: keyExchange),
            Pubkey(keyId: 8, keyType: .ecdsaP384, purpose: .authentication, securityLevel: .medium,
                   pubkeyBytes: ecdsaP384Key(0x98), contractBounds: keyExchange),
        ])
    }

    // MARK: - Classical DashPay keys

    /// Whether an identity needs the classical DashPay keys goes to
    /// `platform_wallet_identity_needs_classical_dashpay_keys` with the
    /// wallet's handle; a handle Rust does not know comes back as `.notFound`,
    /// refused at the FFI boundary with no class.
    func testWhetherAnIdentityOfAnUnknownWalletHandleNeedsClassicalDashPayKeysIsNotFound() async {
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId)
        do {
            _ = try await wallet.identityNeedsClassicalDashPayKeys(identityId: identityId)
            XCTFail("an unknown wallet handle has no answer")
        } catch PlatformWalletError.notFound(_, let payment) {
            XCTAssertNil(payment)
        } catch {
            XCTFail("expected notFound, got \(error)")
        }
    }

    /// The classical DashPay keys of a wallet handle Rust does not know are
    /// refused as `.notFound` before the resolver or the persister is called:
    /// no mnemonic is read and nothing is stored.
    func testTheClassicalDashPayKeysOfAnUnknownWalletHandleStoreNothing() async {
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let requests = MnemonicRequests()
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId)
        do {
            _ = try await wallet.prePersistClassicalDashPayKeys(
                identityId: identityId,
                keychain: keychain,
                storage: RecordingWalletStorage(requests: requests)
            )
            XCTFail("an unknown wallet handle derives no keys")
        } catch PlatformWalletError.notFound(_, let payment) {
            XCTAssertNil(payment, "refused at the FFI boundary, before any wallet error classified it")
        } catch {
            XCTFail("expected notFound, got \(error)")
        }
        XCTAssertFalse(requests.wereMade, "the resolver is not called")
        XCTAssertTrue(keychain.allIdentityPrivateKeyMetadata().isEmpty, "the persister is not called")
    }

    /// An identity id that is not 32 bytes is refused as `.invalidParameter`
    /// by both classical DashPay key calls before anything else: no trap, Rust
    /// is not called, no mnemonic is read and nothing is stored.
    func testAnIdentityIdOfTheWrongLengthIsRefusedBeforeAnyClassicalDashPayKeyCall() async {
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: walletId)
        for length in [31, 33] {
            let badId = Data(repeating: 0x6F, count: length)
            do {
                _ = try await wallet.identityNeedsClassicalDashPayKeys(identityId: badId)
                XCTFail("a \(length)-byte identity id has no answer")
            } catch PlatformWalletError.invalidParameter {
            } catch {
                XCTFail("\(length) bytes: expected invalidParameter, got \(error)")
            }

            let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
            let requests = MnemonicRequests()
            do {
                _ = try await wallet.prePersistClassicalDashPayKeys(
                    identityId: badId,
                    keychain: keychain,
                    storage: RecordingWalletStorage(requests: requests)
                )
                XCTFail("a \(length)-byte identity id derives no keys")
            } catch PlatformWalletError.invalidParameter {
            } catch {
                XCTFail("\(length) bytes: expected invalidParameter, got \(error)")
            }
            XCTAssertFalse(requests.wereMade, "\(length) bytes: the resolver is not called")
            XCTAssertTrue(
                keychain.allIdentityPrivateKeyMetadata().isEmpty,
                "\(length) bytes: the persister is not called"
            )
        }
    }

    /// No rows from `platform_wallet_classical_dashpay_keys` mean the identity
    /// needs neither key: no keys, not a broken contract.
    func testNoClassicalDashPayRowsAreNoKeys() throws {
        XCTAssertEqual(
            try ManagedPlatformWallet.addedPubkeys(fromKeys: NewIdentityKeysFFI(), export: "classical_dashpay_keys"),
            []
        )
    }

    /// The rows of the two classical DashPay keys come back in order with the
    /// key ids Rust picked (here 6 and 7, after the six keys of an identity
    /// created at protocol version 16), their roles, their key data and their
    /// bounds to DashPay's `contactRequest` type: the ECDSA secp256k1
    /// ENCRYPTION MEDIUM key, then the DECRYPTION MEDIUM one.
    func testClassicalDashPayRowsKeepTheKeyIdsRolesAndBoundsRustGave() throws {
        let dashPayContractId = Data((0..<32).map { UInt8(0x80 + $0) })
        let specs = [
            RowSpec(
                keyId: 6, keyType: 0, purpose: 1, securityLevel: 3, publicKey: secp256k1Key(0xC6),
                boundsKind: 2, boundsId: dashPayContractId, boundsDocumentType: "contactRequest"
            ),
            RowSpec(
                keyId: 7, keyType: 0, purpose: 2, securityLevel: 3, publicKey: secp256k1Key(0xC7),
                boundsKind: 2, boundsId: dashPayContractId, boundsDocumentType: "contactRequest"
            ),
        ]

        let pubkeys = try withRows(specs) {
            try ManagedPlatformWallet.addedPubkeys(fromKeys: $0, export: "classical_dashpay_keys")
        }

        let contactRequest = Bounds.singleContractDocumentType(id: dashPayContractId, documentTypeName: "contactRequest")
        XCTAssertEqual(pubkeys, [
            Pubkey(keyId: 6, keyType: .ecdsaSecp256k1, purpose: .encryption, securityLevel: .medium,
                   pubkeyBytes: secp256k1Key(0xC6), contractBounds: contactRequest),
            Pubkey(keyId: 7, keyType: .ecdsaSecp256k1, purpose: .decryption, securityLevel: .medium,
                   pubkeyBytes: secp256k1Key(0xC7), contractBounds: contactRequest),
        ])
    }

    /// A row Swift cannot read is refused naming the export it came from.
    func testABrokenClassicalDashPayRowNamesItsExport() {
        let spec = RowSpec(keyId: 6, keyType: 0, purpose: 1, securityLevel: 3, publicKey: Data())
        XCTAssertThrowsError(
            try withRows([spec]) {
                try ManagedPlatformWallet.addedPubkeys(fromKeys: $0, export: "classical_dashpay_keys")
            }
        ) { error in
            guard case PlatformWalletError.walletOperation(let message, _) = error else {
                return XCTFail("expected walletOperation, got \(error)")
            }
            XCTAssertTrue(message.hasPrefix("classical_dashpay_keys returned"), message)
        }
    }

    // MARK: - Persister and signer

    /// The arguments Rust passes the persister callback are read at Rust's
    /// offsets: 80 bytes, alignment 8, the private key's pointer at 56, the
    /// key's type and security level at 64 and 66, and the private key's
    /// length at 72. A header out of step with the library fails here, not
    /// in a read of the wrong number of private key bytes.
    func testThePersisterArgumentsHaveRustsLayout() {
        XCTAssertEqual(MemoryLayout<PersistKeyArgs>.size, 80)
        XCTAssertEqual(MemoryLayout<PersistKeyArgs>.alignment, 8)
        XCTAssertEqual(MemoryLayout<PersistKeyArgs>.offset(of: \.private_key_bytes), 56)
        XCTAssertEqual(MemoryLayout<PersistKeyArgs>.offset(of: \.key_type), 64)
        XCTAssertEqual(MemoryLayout<PersistKeyArgs>.offset(of: \.security_level), 66)
        XCTAssertEqual(MemoryLayout<PersistKeyArgs>.offset(of: \.private_key_len), 72)
    }

    /// What Rust hands the persister for key `keyId` of a new identity at
    /// identity index 0: a key of `keyType` at `path` (AUTHENTICATION MASTER
    /// unless given another role), whose private key is `privateKey`,
    /// `privateKeyLength` bytes of it (all of it unless given). Calls the
    /// persister's own callback through its handle, as Rust does, and returns
    /// what the callback returned.
    private func persistKey(
        _ persister: IdentityKeyPersister,
        keyId: UInt32,
        keyType: KeyType,
        privateKey: Data,
        publicKey: Data,
        path: String,
        purpose: KeyPurpose = .authentication,
        securityLevel: SecurityLevel = .master,
        privateKeyLength: UInt? = nil
    ) throws -> UInt8 {
        let handle = try XCTUnwrap(persister.handle)
        let callback = try XCTUnwrap(handle.pointee.vtable.pointee.persist_key)
        let context = UnsafeRawPointer(handle.pointee.ctx)
        let hash = [UInt8](repeating: 0x48, count: 20)
        return walletId.withUnsafeBytes { wallet in
            publicKey.withUnsafeBytes { key in
                privateKey.withUnsafeBytes { secret in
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
                                key_type: keyType.rawValue,
                                purpose: purpose.rawValue,
                                security_level: securityLevel.rawValue,
                                private_key_len: privateKeyLength ?? UInt(privateKey.count)
                            )
                            return callback(context, &args)
                        }
                    }
                }
            }
        }
    }

    /// The Keychain account the persister writes a key derived at `path` to.
    private func identityKeyAccount(_ path: String) -> String {
        "identity_privkey.\(walletId.toHexString()).\(path)"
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
        let path = "m/9'/1'/5'/0'/5'/0'/0'"
        let account = identityKeyAccount(path)
        addTeardownBlock { keychain.deleteKeyData(identifier: account) }

        XCTAssertEqual(
            try persistKey(persister, keyId: 0, keyType: .mlDsa65, privateKey: seed, publicKey: publicKey, path: path),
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

    /// The persister reads `private_key_len` bytes of private key, the size
    /// Rust gives for the key's type: the 80-byte ML-DSA-65 seed and P-384
    /// scalar of an ML-DSA-65 ECDSA P-384 key, the 32-byte seed of an
    /// ML-DSA-65 key, the 112-byte ML-KEM seed and P-384 scalar of the
    /// ML-KEM-768 ECDH P-384 key a new identity holds for key exchanges, and
    /// the 48-byte scalar of the ECDSA P-384 key that signs them. Each
    /// is stored whole under its key's type, and the signer signs the
    /// ML-DSA-65 ECDSA P-384 key with its stored private key during
    /// registration (no SwiftData row yet), a 3,405-byte signature, and the
    /// ECDSA P-384 key with its stored scalar, a 96-byte signature. The
    /// ML-KEM-768 ECDH P-384 key signs nothing, so it is only stored.
    func testThePersisterStoresEachPrivateKeyWholeAtTheLengthRustGives() throws {
        let compositePrivateKey = Data([UInt8](repeating: 0x5E, count: 32) + [UInt8](repeating: 0x5F, count: 48))
        let compositePublicKey = try identityKeyData(privateKey: compositePrivateKey, keyType: .mlDsa65EcdsaP384)
        XCTAssertEqual(compositePublicKey.count, 2001)
        let seed = Data(repeating: 0x5D, count: 32)
        let mlDsa65PublicKey = try identityKeyData(privateKey: seed, keyType: .mlDsa65)
        // The 64-byte ML-KEM seed, then the 48-byte P-384 scalar.
        let kemCompositePrivateKey = Data([UInt8](repeating: 0x61, count: 64) + [UInt8](repeating: 0x62, count: 48))
        let kemCompositePublicKey = try identityKeyData(privateKey: kemCompositePrivateKey, keyType: .mlKem768EcdhP384)
        XCTAssertEqual(kemCompositePublicKey.count, 1233)
        let p384PrivateKey = Data(repeating: 0x63, count: 48)
        let p384PublicKey = try identityKeyData(privateKey: p384PrivateKey, keyType: .ecdsaP384)
        XCTAssertEqual(p384PublicKey.count, 49)
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let persister = IdentityKeyPersister(keychain: keychain)
        let compositePath = "m/9'/1'/5'/0'/11'/0'/0'"
        let mlDsa65Path = "m/9'/1'/5'/0'/5'/0'/2'"
        let kemCompositePath = "m/9'/1'/5'/0'/13'/0'/4'"
        let p384Path = "m/9'/1'/5'/0'/10'/0'/5'"
        let accounts = [compositePath, mlDsa65Path, kemCompositePath, p384Path].map { identityKeyAccount($0) }
        addTeardownBlock { accounts.forEach { keychain.deleteKeyData(identifier: $0) } }

        XCTAssertEqual(
            try persistKey(
                persister, keyId: 0, keyType: .mlDsa65EcdsaP384, privateKey: compositePrivateKey,
                publicKey: compositePublicKey, path: compositePath
            ),
            UInt8(PERSIST_KEY_SUCCESS)
        )
        XCTAssertEqual(
            try persistKey(
                persister, keyId: 2, keyType: .mlDsa65, privateKey: seed,
                publicKey: mlDsa65PublicKey, path: mlDsa65Path
            ),
            UInt8(PERSIST_KEY_SUCCESS)
        )
        XCTAssertEqual(
            try persistKey(
                persister, keyId: 4, keyType: .mlKem768EcdhP384, privateKey: kemCompositePrivateKey,
                publicKey: kemCompositePublicKey, path: kemCompositePath,
                purpose: .decryption, securityLevel: .medium
            ),
            UInt8(PERSIST_KEY_SUCCESS)
        )
        XCTAssertEqual(
            try persistKey(
                persister, keyId: 5, keyType: .ecdsaP384, privateKey: p384PrivateKey,
                publicKey: p384PublicKey, path: p384Path,
                purpose: .authentication, securityLevel: .medium
            ),
            UInt8(PERSIST_KEY_SUCCESS)
        )

        XCTAssertEqual(
            persister.persistedKeys.map(\.keyType),
            [
                KeyType.mlDsa65EcdsaP384.rawValue, KeyType.mlDsa65.rawValue, KeyType.mlKem768EcdhP384.rawValue,
                KeyType.ecdsaP384.rawValue,
            ]
        )
        let stored = keychain.allIdentityPrivateKeyMetadata()
        XCTAssertEqual(stored.count, 4)
        let storedP384Metadata = stored.first { $0.derivationPath == p384Path }
        XCTAssertEqual(storedP384Metadata?.keyType, KeyType.ecdsaP384.rawValue)
        XCTAssertEqual(storedP384Metadata?.securityLevel, SecurityLevel.medium.rawValue)
        let storedP384 = keychain.retrieveIdentityPrivateKey(publicKeyHex: p384PublicKey.toHexString())
        XCTAssertEqual(storedP384?.count, 48)
        XCTAssertEqual(storedP384, p384PrivateKey)
        let storedKemMetadata = stored.first { $0.derivationPath == kemCompositePath }
        XCTAssertEqual(storedKemMetadata?.keyType, KeyType.mlKem768EcdhP384.rawValue)
        XCTAssertEqual(storedKemMetadata?.purpose, KeyPurpose.decryption.rawValue)
        XCTAssertEqual(storedKemMetadata?.securityLevel, SecurityLevel.medium.rawValue)
        let storedKemComposite = keychain.retrieveIdentityPrivateKey(publicKeyHex: kemCompositePublicKey.toHexString())
        XCTAssertEqual(storedKemComposite?.count, 112)
        XCTAssertEqual(storedKemComposite, kemCompositePrivateKey)
        XCTAssertEqual(
            stored.first { $0.derivationPath == compositePath }?.keyType,
            KeyType.mlDsa65EcdsaP384.rawValue
        )
        XCTAssertEqual(stored.first { $0.derivationPath == mlDsa65Path }?.keyType, KeyType.mlDsa65.rawValue)
        let storedComposite = keychain.retrieveIdentityPrivateKey(publicKeyHex: compositePublicKey.toHexString())
        XCTAssertEqual(storedComposite?.count, 80)
        XCTAssertEqual(storedComposite, compositePrivateKey)
        let storedSeed = keychain.retrieveIdentityPrivateKey(publicKeyHex: mlDsa65PublicKey.toHexString())
        XCTAssertEqual(storedSeed?.count, 32)
        XCTAssertEqual(storedSeed, seed)

        // During registration: no SwiftData row yet.
        let signer = KeychainSigner(
            modelContainer: try DashModelContainer.createInMemory(), network: .testnet, keychain: keychain
        )
        XCTAssertTrue(signer.canSign(publicKey: compositePublicKey, keyType: KeyType.mlDsa65EcdsaP384.rawValue))
        XCTAssertEqual(
            try signer.signOnDemand(
                publicKey: compositePublicKey, keyType: KeyType.mlDsa65EcdsaP384.rawValue, data: payload
            ).get().count,
            3405
        )
        XCTAssertTrue(signer.canSign(publicKey: p384PublicKey, keyType: KeyType.ecdsaP384.rawValue))
        XCTAssertEqual(
            try signer.signOnDemand(
                publicKey: p384PublicKey, keyType: KeyType.ecdsaP384.rawValue, data: payload
            ).get().count,
            96
        )
    }

    /// A private key of length zero is refused: the callback fails, which
    /// ends Rust's loop, and nothing is stored or captured.
    func testThePersisterRefusesAnEmptyPrivateKey() throws {
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let persister = IdentityKeyPersister(keychain: keychain)
        let path = "m/9'/1'/5'/0'/5'/0'/0'"
        let account = identityKeyAccount(path)
        addTeardownBlock { keychain.deleteKeyData(identifier: account) }

        XCTAssertEqual(
            try persistKey(
                persister, keyId: 0, keyType: .mlDsa65, privateKey: Data(repeating: 0x5D, count: 32),
                publicKey: mlDsa65Key(0x5D), path: path, privateKeyLength: 0
            ),
            UInt8(PERSIST_KEY_FAILURE)
        )
        XCTAssertTrue(persister.persistedKeys.isEmpty)
        XCTAssertTrue(keychain.allIdentityPrivateKeyMetadata().isEmpty)
    }

    /// A persister made for an existing identity (the key exchange keys or
    /// the classical DashPay keys) names it, Base58, as the owner of each item it stores, so removing the
    /// identity from the device removes the item even when no public key of
    /// it was recorded, as for an update that never landed. The default
    /// persister, for a new identity, still writes `pending`, and that item
    /// is left to be linked by its public key.
    func testAPersisterForAnExistingIdentityStoresKeysTheIdentitysRemovalDeletes() throws {
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let ownedSeed = Data(repeating: 0x71, count: 32)
        let ownedPublicKey = try identityKeyData(privateKey: ownedSeed, keyType: .mlDsa65)
        let pendingSeed = Data(repeating: 0x72, count: 32)
        let pendingPublicKey = try identityKeyData(privateKey: pendingSeed, keyType: .mlDsa65)
        let ownedPath = "m/9'/1'/5'/0'/5'/0'/7'"
        let pendingPath = "m/9'/1'/5'/0'/5'/1'/0'"
        let accounts = [ownedPath, pendingPath].map { identityKeyAccount($0) }
        addTeardownBlock { accounts.forEach { keychain.deleteKeyData(identifier: $0) } }

        let ownedPersister = IdentityKeyPersister(keychain: keychain, identityId: identityId)
        // Bound as a function value, so the compiler pins the new identity's initializer.
        let makePersister: (KeychainManager) -> IdentityKeyPersister = IdentityKeyPersister.init(keychain:)
        let pendingPersister = makePersister(keychain)
        XCTAssertEqual(
            try persistKey(
                ownedPersister,
                keyId: 7, keyType: .mlDsa65, privateKey: ownedSeed, publicKey: ownedPublicKey, path: ownedPath
            ),
            UInt8(PERSIST_KEY_SUCCESS)
        )
        XCTAssertEqual(
            try persistKey(
                pendingPersister,
                keyId: 0, keyType: .mlDsa65, privateKey: pendingSeed, publicKey: pendingPublicKey, path: pendingPath
            ),
            UInt8(PERSIST_KEY_SUCCESS)
        )
        XCTAssertEqual(ownedPersister.persistedKeys.map(\.keyId), [7])
        XCTAssertEqual(pendingPersister.persistedKeys.map(\.keyId), [0])
        let stored = keychain.allIdentityPrivateKeyMetadata()
        XCTAssertEqual(stored.first { $0.derivationPath == ownedPath }?.identityId, identityId.toBase58String())
        XCTAssertEqual(stored.first { $0.derivationPath == pendingPath }?.identityId, "pending")

        try keychain.deleteAllPrivateKeys(ofIdentityId: identityId, publicKeys: [])

        let remaining = keychain.allIdentityPrivateKeyMetadata()
        XCTAssertNil(remaining.first { $0.derivationPath == ownedPath }, "the identity's own item is removed")
        XCTAssertNil(keychain.retrieveIdentityPrivateKey(publicKeyHex: ownedPublicKey.toHexString()))
        XCTAssertEqual(remaining.map(\.identityId), ["pending"], "an unattributed item is not matched by owner")
    }
}
