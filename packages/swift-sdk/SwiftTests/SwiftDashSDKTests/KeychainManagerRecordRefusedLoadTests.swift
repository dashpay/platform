import SwiftData
import XCTest

@testable import SwiftDashSDK

/// `KeychainManager.recordRefusedLoad` writes Rust's record of a refused load
/// on the voter identity's row only when the row is stored on the load's
/// network and this Keychain's slot for it holds the refused key. It never
/// inserts or replaces a row and never stores a key. The rule itself
/// (`MasternodeVotingKeyCheck.outcome`) is rs-sdk's and tested there.
@MainActor
final class KeychainManagerRecordRefusedLoadTests: XCTestCase {
    private let voterIdentityId = Data(repeating: 0x61, count: 32)
    private let keyA = Data(repeating: 0x11, count: 32)
    private let keyB = Data(repeating: 0x12, count: 32)

    private func makeKeychain() -> KeychainManager {
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let identityId = voterIdentityId
        addTeardownBlock { @MainActor in
            _ = keychain.deleteSpecialKey(identityId: identityId, keyType: .voting)
        }
        return keychain
    }

    private func address(of key: Data) throws -> MasternodeVotingKeyAddress {
        try SDK.masternodeVotingAddress(privateKey: key)
    }

    /// A voter row on `network` recorded valid for `keyA`, saved.
    private func storeVoterRow(network: Network, in container: ModelContainer) throws -> MasternodeRecordedVotingKey {
        let valid = MasternodeRecordedVotingKey(check: .valid, votingAddress: try address(of: keyA))
        let row = PersistentIdentity(identityId: voterIdentityId, identityType: .masternode, network: network)
        row.masternodeRole = .voter
        row.votingPrivateKeyIdentifier = "specialkey_voter"
        row.recordedVotingKey = valid
        container.mainContext.insert(row)
        try container.mainContext.save()
        return valid
    }

    private func storeSlot(_ key: Data, in keychain: KeychainManager) {
        guard case .stored = keychain.storeSpecialKeyIfAbsent(key, identityId: voterIdentityId, keyType: .voting) else {
            return XCTFail("an empty slot stores the key")
        }
    }

    /// The rows as saved, read through a context of their own.
    private func savedRows(_ container: ModelContainer) throws -> [PersistentIdentity] {
        try ModelContext(container).fetch(FetchDescriptor<PersistentIdentity>())
    }

    func testShouldRecordARefusedLoadOnTheRowHoldingTheSameKey() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        _ = try storeVoterRow(network: .testnet, in: container)
        storeSlot(keyA, in: keychain)

        let record = try keychain.recordRefusedLoad(
            "rotated away",
            votingKeyRefusedFor: voterIdentityId,
            votingPrivateKey: keyA,
            network: .testnet,
            in: container.mainContext
        )

        XCTAssertEqual(record, MasternodeRefusedLoadRecord(recorded: true, storedKeyUnreadable: false))
        let rows = try savedRows(container)
        XCTAssertEqual(rows.count, 1, "no row is inserted")
        XCTAssertEqual(
            rows.first?.recordedVotingKey,
            MasternodeRecordedVotingKey(check: .invalid(message: "rotated away"), votingAddress: try address(of: keyA))
        )
        XCTAssertEqual(rows.first?.votingPrivateKeyIdentifier, "specialkey_voter")
        XCTAssertFalse(container.mainContext.hasChanges)
        XCTAssertEqual(try keychain.readSpecialKey(identityId: voterIdentityId, keyType: .voting).get(), keyA)
    }

    func testShouldNotRecordARefusedLoadOfAKeyOtherThanTheStoredOne() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        let valid = try storeVoterRow(network: .testnet, in: container)
        storeSlot(keyB, in: keychain)

        let record = try keychain.recordRefusedLoad(
            "rotated away",
            votingKeyRefusedFor: voterIdentityId,
            votingPrivateKey: keyA,
            network: .testnet,
            in: container.mainContext
        )

        XCTAssertEqual(record, MasternodeRefusedLoadRecord(recorded: false, storedKeyUnreadable: false))
        XCTAssertEqual(try savedRows(container).first?.recordedVotingKey, valid)
        XCTAssertEqual(try keychain.readSpecialKey(identityId: voterIdentityId, keyType: .voting).get(), keyB)
    }

    func testShouldNotRecordARefusedLoadWhenNoKeyIsStored() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        let valid = try storeVoterRow(network: .testnet, in: container)

        let record = try keychain.recordRefusedLoad(
            "rotated away",
            votingKeyRefusedFor: voterIdentityId,
            votingPrivateKey: keyA,
            network: .testnet,
            in: container.mainContext
        )

        XCTAssertEqual(record, MasternodeRefusedLoadRecord(recorded: false, storedKeyUnreadable: false))
        XCTAssertEqual(try savedRows(container).first?.recordedVotingKey, valid)
        XCTAssertNil(try keychain.readSpecialKey(identityId: voterIdentityId, keyType: .voting).get(), "no key is stored")
    }

    func testShouldNotRecordARefusedLoadOnARowOfAnotherNetwork() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        let valid = try storeVoterRow(network: .mainnet, in: container)
        storeSlot(keyA, in: keychain)

        let record = try keychain.recordRefusedLoad(
            "rotated away",
            votingKeyRefusedFor: voterIdentityId,
            votingPrivateKey: keyA,
            network: .testnet,
            in: container.mainContext
        )

        XCTAssertEqual(record, MasternodeRefusedLoadRecord(recorded: false, storedKeyUnreadable: false))
        let row = try XCTUnwrap(savedRows(container).first)
        XCTAssertEqual(row.network, .mainnet)
        XCTAssertEqual(row.recordedVotingKey, valid)
    }

    func testShouldNotRecordARefusedLoadWithoutAStoredRow() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        storeSlot(keyA, in: keychain)

        let record = try keychain.recordRefusedLoad(
            "rotated away",
            votingKeyRefusedFor: voterIdentityId,
            votingPrivateKey: keyA,
            network: .testnet,
            in: container.mainContext
        )

        XCTAssertEqual(record, MasternodeRefusedLoadRecord(recorded: false, storedKeyUnreadable: false))
        XCTAssertTrue(try savedRows(container).isEmpty, "no row is inserted")
        XCTAssertFalse(container.mainContext.hasChanges)
    }

    func testShouldNotRecordARefusedLoadThatNamesNoVoterIdentity() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        let valid = try storeVoterRow(network: .testnet, in: container)
        storeSlot(keyA, in: keychain)

        let record = try keychain.recordRefusedLoad(
            "no voter identity",
            votingKeyRefusedFor: nil,
            votingPrivateKey: keyA,
            network: .testnet,
            in: container.mainContext
        )

        XCTAssertEqual(record, MasternodeRefusedLoadRecord(recorded: false, storedKeyUnreadable: false))
        XCTAssertEqual(try savedRows(container).first?.recordedVotingKey, valid)
    }

    func testShouldRefuseAVotingKeyThatIsNotASecretKeyAndWriteNothing() throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = makeKeychain()
        let valid = try storeVoterRow(network: .testnet, in: container)
        storeSlot(keyA, in: keychain)

        XCTAssertThrowsError(try keychain.recordRefusedLoad(
            "rotated away",
            votingKeyRefusedFor: voterIdentityId,
            votingPrivateKey: Data(repeating: 0x11, count: 31),
            network: .testnet,
            in: container.mainContext
        )) { error in
            guard case SDKError.invalidParameter = error else {
                return XCTFail("expected invalidParameter, got \(error)")
            }
        }
        XCTAssertEqual(try savedRows(container).first?.recordedVotingKey, valid)
    }
}
