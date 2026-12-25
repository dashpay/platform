import CryptoKit
import DashSDKFFI
import SwiftData
import XCTest

@testable import SwiftDashSDK

/// `KeychainManager.storeLoadedIdentity` persists what Rust decided for a
/// masternode load: the identity's row and its voting key slot. The rules
/// themselves (which identity, store or refuse, what to record) are rs-sdk's
/// and tested there; these show each decision reaches the row and the
/// Keychain as Rust returns it, and that a refusal or a refused argument
/// writes nothing.
@MainActor
final class KeychainManagerStoreLoadedIdentityTests: XCTestCase {
    /// A pro_tx_hash in wire order whose two byte orders differ.
    private let proTxHash = Data((1...32).map { UInt8($0) })
    private let ownerIdentityId = Data(repeating: 0x41, count: 32)
    private let keyA = Data(repeating: 0x11, count: 32)
    private let keyB = Data(repeating: 0x12, count: 32)
    private let identityJSON = #"{"id":"x","balance":7,"publicKeys":[]}"#

    /// A loaded identity whose key 0 has other bytes than ``storedKey(_:)``.
    private var identityWithReplacedKeyJSON: String {
        let data = Data(repeating: 0x03, count: 33).base64EncodedString()
        return #"{"balance":7,"publicKeys":[{"id":0,"purpose":0,"securityLevel":0,"type":0,"readOnly":false,"data":"\#(data)","contractBounds":null}]}"#
    }

    /// Key 0 as a row stored for the identity.
    private func storedKey(_ identityId: Data) -> PersistentPublicKey {
        PersistentPublicKey(
            keyId: 0,
            purpose: .authentication,
            securityLevel: .master,
            keyType: .ecdsaSecp256k1,
            publicKeyData: Data(repeating: 0x02, count: 33),
            identityId: identityId.toBase58String()
        )
    }

    private func makeKeychain(clearing identityIds: [Data]) -> KeychainManager {
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        addTeardownBlock { @MainActor in
            for identityId in identityIds {
                _ = keychain.deleteSpecialKey(identityId: identityId, keyType: .voting)
            }
        }
        return keychain
    }

    private func address(of key: Data) throws -> MasternodeVotingKeyAddress {
        try SDK.masternodeVotingAddress(privateKey: key)
    }

    /// A load as `SDK.loadMasternodeForVoting` returns it: a check carries the
    /// address it was made of.
    private func loaded(
        _ identityId: Data? = nil,
        role: MasternodeVotingLoadedIdentity.Role = .owner,
        check: MasternodeVotingKeyCheck?,
        checkedKey: Data?,
        json: String? = nil
    ) throws -> MasternodeVotingLoadedIdentity {
        MasternodeVotingLoadedIdentity(
            role: role,
            identityId: identityId ?? ownerIdentityId,
            identityJSON: json ?? identityJSON,
            votingKeyCheck: check,
            checkedVotingAddress: try checkedKey.map(address(of:))
        )
    }

    private func rows(_ container: ModelContainer) throws -> [PersistentIdentity] {
        try ModelContext(container).fetch(FetchDescriptor<PersistentIdentity>())
    }

    func testShouldStoreANewRowAndItsKeyIntoAnEmptySlot() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain(clearing: [ownerIdentityId])

        let store = try keychain.storeLoadedIdentity(
            try loaded(check: .valid, checkedKey: keyA),
            proTxHash: proTxHash,
            identityType: .evonode,
            network: .testnet,
            votingPrivateKey: keyA,
            alias: "Node",
            in: container.mainContext
        )

        guard case .saved(.stored(let identifier)?, true, false) = store else {
            return XCTFail("an empty slot stores the key and records the check, got \(store)")
        }
        let row = try XCTUnwrap(rows(container).first)
        XCTAssertEqual(row.identityId, ownerIdentityId)
        XCTAssertEqual(row.network, .testnet)
        XCTAssertEqual(row.identityTypeEnum, .evonode)
        XCTAssertTrue(row.isLocal)
        XCTAssertEqual(row.alias, "Node")
        XCTAssertEqual(row.balance, 7)
        XCTAssertEqual(row.masternodeProTxHash, proTxHash)
        XCTAssertEqual(row.masternodeRole, .owner)
        XCTAssertEqual(row.votingPrivateKeyIdentifier, identifier)
        XCTAssertEqual(row.recordedVotingKey, MasternodeRecordedVotingKey(check: .valid, votingAddress: try address(of: keyA)))
        XCTAssertEqual(try keychain.readSpecialKey(identityId: ownerIdentityId, keyType: .voting).get(), keyA)
    }

    func testShouldReportTheSameKeyStoredAgainAsAlreadyStored() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain(clearing: [ownerIdentityId])
        let load = try loaded(check: .valid, checkedKey: keyA)
        guard case .saved(.stored(let identifier)?, _, _) = try keychain.storeLoadedIdentity(
            load, proTxHash: proTxHash, identityType: .masternode, network: .testnet,
            votingPrivateKey: keyA, in: container.mainContext
        ) else {
            return XCTFail("the first load stores the key")
        }

        let again = try keychain.storeLoadedIdentity(
            load, proTxHash: proTxHash, identityType: .masternode, network: .testnet,
            votingPrivateKey: keyA, in: container.mainContext
        )

        XCTAssertEqual(again, .saved(key: .alreadyStored(identifier: identifier), checkRecorded: true, earlierCheckKept: false))
        XCTAssertEqual(try rows(container).count, 1)
        XCTAssertEqual(try rows(container).first?.votingPrivateKeyIdentifier, identifier)
    }

    func testShouldKeepADifferentStoredKeyAndReportItAsConflicting() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain(clearing: [ownerIdentityId])
        guard case .stored = keychain.storeSpecialKeyIfAbsent(keyB, identityId: ownerIdentityId, keyType: .voting) else {
            return XCTFail("an empty slot stores the key")
        }

        let store = try keychain.storeLoadedIdentity(
            try loaded(check: .valid, checkedKey: keyA),
            proTxHash: proTxHash, identityType: .masternode, network: .testnet,
            votingPrivateKey: keyA, in: container.mainContext
        )

        // The load checked the entered key, and that check is not recorded:
        // the row does not name the key.
        XCTAssertEqual(
            store,
            .saved(
                key: .conflicting(storedKeyDigest: Data(SHA256.hash(data: keyB))),
                checkRecorded: false,
                earlierCheckKept: false
            )
        )
        XCTAssertEqual(try keychain.readSpecialKey(identityId: ownerIdentityId, keyType: .voting).get(), keyB)
        // The identity loaded, so its row is stored; it names no key and
        // records nothing for the entered one.
        let row = try XCTUnwrap(rows(container).first)
        XCTAssertNil(row.votingPrivateKeyIdentifier)
        XCTAssertNil(row.recordedVotingKey)
    }

    /// A load that checked no key has no check to record, whether the key
    /// it was given is stored or kept out by a different stored key.
    func testShouldReportNoCheckToRecordForAKeyGivenWithoutACheck() throws {
        let container = try DashModelContainer.createInMemory()
        let otherIdentityId = Data(repeating: 0x42, count: 32)
        let keychain = makeKeychain(clearing: [ownerIdentityId, otherIdentityId])
        let load = try loaded(check: nil, checkedKey: nil)

        let stored = try keychain.storeLoadedIdentity(
            load, proTxHash: proTxHash, identityType: .masternode, network: .testnet,
            votingPrivateKey: keyA, in: container.mainContext
        )
        guard case .saved(.stored(let identifier)?, true, false) = stored else {
            return XCTFail("a key given without a check is stored with nothing to record, got \(stored)")
        }
        let row = try XCTUnwrap(rows(container).first)
        XCTAssertEqual(row.votingPrivateKeyIdentifier, identifier)
        XCTAssertNil(row.recordedVotingKey)

        guard case .stored = keychain.storeSpecialKeyIfAbsent(keyB, identityId: otherIdentityId, keyType: .voting) else {
            return XCTFail("an empty slot stores the key")
        }
        let conflicting = try keychain.storeLoadedIdentity(
            try loaded(otherIdentityId, check: nil, checkedKey: nil),
            proTxHash: proTxHash, identityType: .masternode, network: .testnet,
            votingPrivateKey: keyA, in: container.mainContext
        )
        XCTAssertEqual(
            conflicting,
            .saved(
                key: .conflicting(storedKeyDigest: Data(SHA256.hash(data: keyB))),
                checkRecorded: true,
                earlierCheckKept: false
            )
        )
    }

    func testShouldStoreNothingForAnInvalidCheckOfAKeyNotStored() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain(clearing: [ownerIdentityId])

        let store = try keychain.storeLoadedIdentity(
            try loaded(check: .invalid(message: "rotated away"), checkedKey: keyA),
            proTxHash: proTxHash, identityType: .masternode, network: .testnet,
            votingPrivateKey: keyA, in: container.mainContext
        )

        XCTAssertEqual(store, .keyRefused(message: "rotated away", storedKeyUnreadable: false))
        XCTAssertTrue(try rows(container).isEmpty, "a refused key stores no row")
        XCTAssertNil(try keychain.readSpecialKey(identityId: ownerIdentityId, keyType: .voting).get())
    }

    /// A refusal of the key already stored is recorded on its row, and
    /// nothing else of the row changes.
    func testShouldRecordAnInvalidCheckOnTheRowHoldingTheSameKey() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain(clearing: [ownerIdentityId])
        _ = try keychain.storeLoadedIdentity(
            try loaded(check: .valid, checkedKey: keyA),
            proTxHash: proTxHash, identityType: .masternode, network: .testnet,
            votingPrivateKey: keyA, alias: "Kept", in: container.mainContext
        )

        let store = try keychain.storeLoadedIdentity(
            try loaded(check: .invalid(message: "rotated away"), checkedKey: keyA, json: #"{"balance":99,"publicKeys":[]}"#),
            proTxHash: proTxHash, identityType: .evonode, network: .testnet,
            votingPrivateKey: keyA, alias: "Changed", in: container.mainContext
        )

        XCTAssertEqual(store, .keyRefused(message: "rotated away", storedKeyUnreadable: false))
        let row = try XCTUnwrap(rows(container).first)
        XCTAssertEqual(
            row.recordedVotingKey,
            MasternodeRecordedVotingKey(check: .invalid(message: "rotated away"), votingAddress: try address(of: keyA))
        )
        XCTAssertEqual(row.alias, "Kept")
        XCTAssertEqual(row.balance, 7)
        XCTAssertEqual(row.identityTypeEnum, .masternode)
        XCTAssertEqual(try keychain.readSpecialKey(identityId: ownerIdentityId, keyType: .voting).get(), keyA)
    }

    /// A verdict made of another key, or a key given without the one the load
    /// checked, is refused before anything is written.
    func testShouldThrowAndWriteNothingWhenTheKeyIsNotTheCheckedOne() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain(clearing: [ownerIdentityId])
        let checkedB = try loaded(check: .valid, checkedKey: keyB)

        for key in [keyA, nil] as [Data?] {
            XCTAssertThrowsError(try keychain.storeLoadedIdentity(
                checkedB, proTxHash: proTxHash, identityType: .masternode, network: .testnet,
                votingPrivateKey: key, in: container.mainContext
            )) { error in
                guard case SDKError.invalidParameter = error else {
                    return XCTFail("expected invalidParameter, got \(error)")
                }
            }
        }
        XCTAssertTrue(try rows(container).isEmpty)
        XCTAssertNil(try keychain.readSpecialKey(identityId: ownerIdentityId, keyType: .voting).get())
    }

    func testShouldRefuseAnIdentityStoredForAnotherNetwork() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain(clearing: [ownerIdentityId])
        container.mainContext.insert(
            PersistentIdentity(identityId: ownerIdentityId, identityType: .masternode, network: .mainnet)
        )
        try container.mainContext.save()

        XCTAssertThrowsError(try keychain.storeLoadedIdentity(
            try loaded(check: .valid, checkedKey: keyA),
            proTxHash: proTxHash, identityType: .masternode, network: .testnet,
            votingPrivateKey: keyA, in: container.mainContext
        )) { error in
            guard case SDKError.invalidState = error else {
                return XCTFail("expected invalidState, got \(error)")
            }
        }
        let row = try XCTUnwrap(rows(container).first)
        XCTAssertEqual(row.network, .mainnet, "the row is not moved")
        XCTAssertNil(row.masternodeProTxHash)
        XCTAssertNil(try keychain.readSpecialKey(identityId: ownerIdentityId, keyType: .voting).get())
    }

    func testShouldKeepTheStoredAliasWhenNoneIsGiven() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain(clearing: [ownerIdentityId])
        let load = try loaded(check: .valid, checkedKey: keyA)
        _ = try keychain.storeLoadedIdentity(
            load, proTxHash: proTxHash, identityType: .masternode, network: .testnet,
            votingPrivateKey: keyA, alias: "Kept", in: container.mainContext
        )

        _ = try keychain.storeLoadedIdentity(
            load, proTxHash: proTxHash, identityType: .masternode, network: .testnet,
            votingPrivateKey: keyA, alias: nil, in: container.mainContext
        )
        XCTAssertEqual(try rows(container).first?.alias, "Kept")

        _ = try keychain.storeLoadedIdentity(
            load, proTxHash: proTxHash, identityType: .masternode, network: .testnet,
            votingPrivateKey: keyA, alias: "Renamed", in: container.mainContext
        )
        XCTAssertEqual(try rows(container).first?.alias, "Renamed")
    }

    /// A wallet that holds the identity is the only writer of its balance and
    /// key rows; the load still records the masternode fields.
    func testShouldKeepTheBalanceAndKeysOfARowAWalletHolds() throws {
        let container = try DashModelContainer.createInMemory()
        let context = container.mainContext
        let keychain = makeKeychain(clearing: [ownerIdentityId])
        let wallet = PersistentWallet(walletId: Data(repeating: 0x77, count: 32), network: .testnet)
        context.insert(wallet)
        let held = PersistentIdentity(identityId: ownerIdentityId, balance: 99, identityType: .masternode, network: .testnet)
        context.insert(held)
        held.wallet = wallet
        held.addPublicKey(storedKey(ownerIdentityId))
        try context.save()

        _ = try keychain.storeLoadedIdentity(
            try loaded(check: .valid, checkedKey: keyA, json: identityWithReplacedKeyJSON),
            proTxHash: proTxHash, identityType: .masternode, network: .testnet,
            votingPrivateKey: keyA, in: context
        )

        let row = try XCTUnwrap(rows(container).first)
        XCTAssertEqual(row.balance, 99)
        XCTAssertEqual(row.publicKeys.map(\.publicKeyData), [Data(repeating: 0x02, count: 33)])
        XCTAssertEqual(row.masternodeProTxHash, proTxHash)
        XCTAssertNotNil(row.votingPrivateKeyIdentifier)
    }

    /// A row no wallet holds takes the loaded balance and key list.
    func testShouldUpdateTheBalanceAndKeysOfARowNoWalletHolds() throws {
        let container = try DashModelContainer.createInMemory()
        let context = container.mainContext
        let keychain = makeKeychain(clearing: [ownerIdentityId])
        let stored = PersistentIdentity(identityId: ownerIdentityId, balance: 99, identityType: .masternode, network: .testnet)
        context.insert(stored)
        stored.addPublicKey(storedKey(ownerIdentityId))
        try context.save()

        _ = try keychain.storeLoadedIdentity(
            try loaded(check: .valid, checkedKey: keyA, json: identityWithReplacedKeyJSON),
            proTxHash: proTxHash, identityType: .masternode, network: .testnet,
            votingPrivateKey: keyA, in: context
        )

        let row = try XCTUnwrap(rows(container).first)
        XCTAssertEqual(row.balance, 7)
        XCTAssertEqual(row.publicKeys.map(\.publicKeyData), [Data(repeating: 0x03, count: 33)])
    }

    /// Once one key is proved valid, a valid record of another key stored for
    /// the same masternode on the network is checked again, as Rust says.
    /// Rows on another network, rows naming no key and rows of another
    /// masternode are left as they are.
    func testShouldRecordRustsSiblingRecordOnTheMasternodesOtherRows() throws {
        let container = try DashModelContainer.createInMemory()
        let context = container.mainContext
        let keychain = makeKeychain(clearing: [ownerIdentityId])
        let addressB = try address(of: keyB)
        let validB = MasternodeRecordedVotingKey(check: .valid, votingAddress: addressB)
        func row(_ byte: UInt8, network: Network, proTx: Data, identifier: String?) -> PersistentIdentity {
            let row = PersistentIdentity(
                identityId: Data(repeating: byte, count: 32),
                identityType: .masternode,
                network: network
            )
            row.masternodeProTxHash = proTx
            row.masternodeRole = .voter
            row.votingPrivateKeyIdentifier = identifier
            row.recordedVotingKey = validB
            context.insert(row)
            return row
        }
        let sibling = row(0x51, network: .testnet, proTx: proTxHash, identifier: "specialkey_sibling")
        let otherNetwork = row(0x52, network: .mainnet, proTx: proTxHash, identifier: "specialkey_other_network")
        let noKey = row(0x53, network: .testnet, proTx: proTxHash, identifier: nil)
        let otherMasternode = row(0x54, network: .testnet, proTx: Data(repeating: 0x09, count: 32), identifier: "specialkey_other")
        try context.save()

        let store = try keychain.storeLoadedIdentity(
            try loaded(check: .valid, checkedKey: keyA),
            proTxHash: proTxHash, identityType: .masternode, network: .testnet,
            votingPrivateKey: keyA, in: context
        )

        guard case .saved(.stored?, true, _) = store else {
            return XCTFail("expected the key stored and the check recorded, got \(store)")
        }
        XCTAssertEqual(
            sibling.recordedVotingKey,
            MasternodeRecordedVotingKey(
                check: .undetermined(message: MasternodeVotingKeyCheck.checkAgainAfterAnotherKeyMessage),
                votingAddress: addressB
            )
        )
        XCTAssertEqual(otherNetwork.recordedVotingKey, validB)
        XCTAssertEqual(noKey.recordedVotingKey, validB)
        XCTAssertEqual(otherMasternode.recordedVotingKey, validB)
    }

    /// An undetermined check of the key already stored keeps what Platform
    /// proved about it before, as Rust's outcome says, and says so.
    func testShouldKeepAnEarlierCheckWhenTheSameKeyCannotBeCheckedAgain() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain(clearing: [ownerIdentityId])
        _ = try keychain.storeLoadedIdentity(
            try loaded(check: .valid, checkedKey: keyA),
            proTxHash: proTxHash, identityType: .masternode, network: .testnet,
            votingPrivateKey: keyA, in: container.mainContext
        )

        let store = try keychain.storeLoadedIdentity(
            try loaded(check: .undetermined(message: "timeout"), checkedKey: keyA),
            proTxHash: proTxHash, identityType: .masternode, network: .testnet,
            votingPrivateKey: keyA, in: container.mainContext
        )

        guard case .saved(.alreadyStored?, true, true) = store else {
            return XCTFail("expected the earlier check kept, got \(store)")
        }
        XCTAssertEqual(
            try rows(container).first?.recordedVotingKey,
            MasternodeRecordedVotingKey(check: .valid, votingAddress: try address(of: keyA))
        )
    }

    func testShouldStoreTheRowWithoutAKeyWhenNoneIsGiven() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain(clearing: [ownerIdentityId])

        let store = try keychain.storeLoadedIdentity(
            try loaded(check: nil, checkedKey: nil),
            proTxHash: proTxHash, identityType: .masternode, network: .testnet,
            votingPrivateKey: nil, in: container.mainContext
        )

        XCTAssertEqual(store, .saved(key: nil, checkRecorded: true, earlierCheckKept: false))
        let row = try XCTUnwrap(rows(container).first)
        XCTAssertNil(row.votingPrivateKeyIdentifier)
        XCTAssertEqual(row.masternodeProTxHash, proTxHash)
        XCTAssertNil(try keychain.readSpecialKey(identityId: ownerIdentityId, keyType: .voting).get())
    }

    func testShouldWriteNothingWhenTheKeyListCannotBeRead() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain(clearing: [ownerIdentityId])

        XCTAssertThrowsError(try keychain.storeLoadedIdentity(
            try loaded(check: .valid, checkedKey: keyA, json: #"{"balance":7}"#),
            proTxHash: proTxHash, identityType: .masternode, network: .testnet,
            votingPrivateKey: keyA, in: container.mainContext
        )) { error in
            guard case SDKError.serializationError = error else {
                return XCTFail("expected serializationError, got \(error)")
            }
        }
        XCTAssertTrue(try rows(container).isEmpty)
        XCTAssertNil(try keychain.readSpecialKey(identityId: ownerIdentityId, keyType: .voting).get())
    }

    /// Balances that are not an exact integer from 0 to `Int64.max`.
    private let unreadableBalances = [
        #"{"publicKeys":[]}"#,
        #"{"balance":null,"publicKeys":[]}"#,
        #"{"balance":-1,"publicKeys":[]}"#,
        #"{"balance":7.5,"publicKeys":[]}"#,
        #"{"balance":true,"publicKeys":[]}"#,
        #"{"balance":9223372036854775808,"publicKeys":[]}"#,
        #"{"balance":1e19,"publicKeys":[]}"#,
        #"{"balance":"seven","publicKeys":[]}"#,
        #"{"balance":"-7","publicKeys":[]}"#,
        #"{"balance":"7.5","publicKeys":[]}"#,
        #"{"balance":"9223372036854775808","publicKeys":[]}"#,
    ]

    private func assertSerializationError(
        _ body: @autoclosure () throws -> MasternodeLoadedIdentityStore,
        _ json: String,
        line: UInt = #line
    ) {
        XCTAssertThrowsError(try body(), "balance in \(json)", line: line) { error in
            guard case SDKError.serializationError = error else {
                return XCTFail("expected serializationError for \(json), got \(error)", line: line)
            }
        }
    }

    func testShouldThrowAndWriteNothingForAnUnreadableBalance() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain(clearing: [ownerIdentityId])

        for json in unreadableBalances {
            assertSerializationError(
                try keychain.storeLoadedIdentity(
                    try loaded(check: .valid, checkedKey: keyA, json: json),
                    proTxHash: proTxHash, identityType: .masternode, network: .testnet,
                    votingPrivateKey: keyA, in: container.mainContext
                ),
                json
            )
        }
        XCTAssertTrue(try rows(container).isEmpty)
        XCTAssertFalse(container.mainContext.hasChanges)
        XCTAssertNil(try keychain.readSpecialKey(identityId: ownerIdentityId, keyType: .voting).get())
    }

    /// An unreadable balance stops the store before a refusal's record too:
    /// the stored row keeps its balance and its earlier check.
    func testShouldLeaveAStoredRowUnchangedForAnUnreadableBalance() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain(clearing: [ownerIdentityId])
        _ = try keychain.storeLoadedIdentity(
            try loaded(check: .valid, checkedKey: keyA),
            proTxHash: proTxHash, identityType: .masternode, network: .testnet,
            votingPrivateKey: keyA, alias: "Kept", in: container.mainContext
        )
        let valid = MasternodeRecordedVotingKey(check: .valid, votingAddress: try address(of: keyA))

        for check in [MasternodeVotingKeyCheck.valid, .invalid(message: "rotated away")] {
            for json in unreadableBalances {
                assertSerializationError(
                    try keychain.storeLoadedIdentity(
                        try loaded(check: check, checkedKey: keyA, json: json),
                        proTxHash: proTxHash, identityType: .evonode, network: .testnet,
                        votingPrivateKey: keyA, alias: "Changed", in: container.mainContext
                    ),
                    json
                )
            }
        }

        XCTAssertFalse(container.mainContext.hasChanges)
        let row = try XCTUnwrap(rows(container).first)
        XCTAssertEqual(try rows(container).count, 1)
        XCTAssertEqual(row.balance, 7)
        XCTAssertEqual(row.alias, "Kept")
        XCTAssertEqual(row.identityTypeEnum, .masternode)
        XCTAssertEqual(row.recordedVotingKey, valid)
        XCTAssertEqual(try keychain.readSpecialKey(identityId: ownerIdentityId, keyType: .voting).get(), keyA)
    }

    func testShouldStoreABalanceUpToInt64MaxGivenAsANumberOrADecimalString() throws {
        let cases: [(json: String, balance: Int64)] = [
            (#"{"balance":0,"publicKeys":[]}"#, 0),
            (#"{"balance":9223372036854775807,"publicKeys":[]}"#, Int64.max),
            (#"{"balance":"9223372036854775807","publicKeys":[]}"#, Int64.max),
            (#"{"balance":"42","publicKeys":[]}"#, 42),
            (#"{"balance":42.0,"publicKeys":[]}"#, 42),
        ]
        for (json, balance) in cases {
            let container = try DashModelContainer.createInMemory()
            let keychain = makeKeychain(clearing: [ownerIdentityId])

            _ = try keychain.storeLoadedIdentity(
                try loaded(check: nil, checkedKey: nil, json: json),
                proTxHash: proTxHash, identityType: .masternode, network: .testnet,
                votingPrivateKey: nil, in: container.mainContext
            )

            XCTAssertEqual(try rows(container).first?.balance, balance, "balance in \(json)")
        }
    }

    func testShouldRefuseAnIdentityTypeThatIsNotAMasternodes() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain(clearing: [ownerIdentityId])

        XCTAssertThrowsError(try keychain.storeLoadedIdentity(
            try loaded(check: nil, checkedKey: nil),
            proTxHash: proTxHash, identityType: .user, network: .testnet,
            votingPrivateKey: nil, in: container.mainContext
        ))
        XCTAssertTrue(try rows(container).isEmpty)
    }

    /// The load records the address it was asked about only beside a check.
    func testShouldRecordTheCheckedAddressOnlyOnALoadThatCarriesACheck() throws {
        // Rust-owned strings, so `consume` can free them as it frees the
        // load's: `dash_sdk_utils_hex_to_base58` allocates its answer in Rust.
        func rustString() throws -> UnsafeMutablePointer<CChar> {
            let result = String(repeating: "5a", count: 32).withCString { dash_sdk_utils_hex_to_base58($0) }
            XCTAssertNil(result.error)
            return try XCTUnwrap(result.data).assumingMemoryBound(to: CChar.self)
        }
        let asked = try address(of: keyA)

        var checked = DashSDKMasternodeVotingLoad()
        checked.kind = DashSDKMasternodeVotingLoadKind_OwnerIdentity
        checked.identity_json = try rustString()
        checked.has_voting_key_verdict = true
        checked.voting_key_verdict = DashSDKVotingKeyVerdict_Valid
        guard case .loaded(let withCheck) = try MasternodeVotingLoadFFI.consume(&checked, votingAddress: asked) else {
            return XCTFail("expected a load")
        }
        XCTAssertEqual(withCheck.checkedVotingAddress, asked)

        var unchecked = DashSDKMasternodeVotingLoad()
        unchecked.kind = DashSDKMasternodeVotingLoadKind_OwnerIdentity
        unchecked.identity_json = try rustString()
        guard case .loaded(let withoutCheck) = try MasternodeVotingLoadFFI.consume(&unchecked, votingAddress: asked) else {
            return XCTFail("expected a load")
        }
        XCTAssertNil(withoutCheck.votingKeyCheck)
        XCTAssertNil(withoutCheck.checkedVotingAddress)
    }
}
