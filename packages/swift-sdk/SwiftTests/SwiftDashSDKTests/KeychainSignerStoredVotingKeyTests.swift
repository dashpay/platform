import SwiftData
import XCTest

@testable import SwiftDashSDK

@MainActor
final class KeychainSignerStoredVotingKeyTests: XCTestCase {
    private func storeValidKey(
        _ privateKey: Data, identityId: Data, keychain: KeychainManager, container: ModelContainer
    ) throws {
        let identifier = try XCTUnwrap(keychain.storeSpecialKey(privateKey, identityId: identityId, keyType: .voting))
        let row = PersistentIdentity(
            identityId: identityId, identityType: .masternode, votingPrivateKeyIdentifier: identifier, network: .testnet
        )
        row.masternodeProTxHash = Data(repeating: 0x55, count: 32)
        row.recordedVotingKey = .init(check: .valid, votingAddress: try SDK.masternodeVotingAddress(privateKey: privateKey))
        container.mainContext.insert(row)
        try container.mainContext.save()
        addTeardownBlock { @MainActor in
            _ = keychain.deleteSpecialKey(identityId: identityId, keyType: .voting)
        }
    }

    func testShouldRequireSDKForAnUncheckedKey() async throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let id = Data(repeating: 0x25, count: 32)
        try storeValidKey(Data(repeating: 0x14, count: 32), identityId: id, keychain: keychain, container: container)
        let row = try XCTUnwrap(PersistentIdentity.fetch(in: container.mainContext, identityId: id))
        row.recordedVotingKey = nil
        try container.mainContext.save()
        do {
            try await signer.withStoredMasternodeVotingKey(identityId: id) { _ in XCTFail("unchecked key") }
            XCTFail("expected a check to be required")
        } catch KeychainSigner.Error.invalidVotingKey(let message) {
            XCTAssertTrue(message.contains("SDK"))
        }
    }

    func testStoredVotingKeyIsSignableUnderItsAddressWithinScopeOnly() async throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        let identityId = Data(repeating: 0x21, count: 32)
        let privateKey = Data(repeating: 0x14, count: 32)
        try storeValidKey(privateKey, identityId: identityId, keychain: keychain, container: container)

        let publicKey = try Secp256k1Primitives.compressedPublicKey(privateKey: privateKey)
        let expectedAddress = try XCTUnwrap(
            Data(hexString: KeychainManager.computePublicKeyHashHex(publicKey))
        )
        XCTAssertEqual(expectedAddress.count, 20)

        let address = try await signer.withStoredMasternodeVotingKey(identityId: identityId) { votingAddress in
            XCTAssertEqual(votingAddress, expectedAddress)
            XCTAssertTrue(
                signer.canSign(publicKey: votingAddress, keyType: KeyType.ecdsaHash160.rawValue)
            )
            // The signer signs with the stored key, not only claims it can.
            let payload = Data("stored voting key payload".utf8)
            let signature = try signer.signOnDemand(
                publicKey: votingAddress,
                keyType: KeyType.ecdsaHash160.rawValue,
                data: payload
            ).get()
            XCTAssertEqual(
                signature,
                try RawKeySigner.sign(data: payload, privateKey: privateKey, network: .testnet)
            )
            return votingAddress
        }

        XCTAssertEqual(address, expectedAddress)
        XCTAssertFalse(
            signer.canSign(publicKey: expectedAddress, keyType: KeyType.ecdsaHash160.rawValue)
        )
    }

    /// The address read for a check is the one the signing scope signs
    /// under, and reading it leaves the key unsignable.
    func testStoredVotingAddressIsTheSigningAddressAndLeavesTheKeyUnsignable() async throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)

        let identityId = Data(repeating: 0x23, count: 32)
        let privateKey = Data(repeating: 0x15, count: 32)
        try storeValidKey(privateKey, identityId: identityId, keychain: keychain, container: container)

        let address = try await signer.storedMasternodeVotingAddress(identityId: identityId)
        let signingAddress = try await signer.withStoredMasternodeVotingKey(identityId: identityId) { $0 }
        XCTAssertEqual(address, signingAddress)
        XCTAssertEqual(
            try signer.storedMasternodeVotingAddressWithoutSuspending(identityId: identityId),
            address
        )
        XCTAssertEqual(address.count, 20)
        XCTAssertFalse(
            signer.canSign(publicKey: address, keyType: KeyType.ecdsaHash160.rawValue)
        )
    }

    func testStoredVotingAddressThrowsVotingKeyNotStoredWithoutAKey() async throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let identityId = Data(repeating: 0x24, count: 32)

        do {
            _ = try await signer.storedMasternodeVotingAddress(identityId: identityId)
            XCTFail("expected votingKeyNotStored")
        } catch KeychainSigner.Error.votingKeyNotStored(let identityIdHex) {
            XCTAssertEqual(identityIdHex, identityId.toHexString())
        }
        do {
            _ = try signer.storedMasternodeVotingAddressWithoutSuspending(identityId: identityId)
            XCTFail("expected votingKeyNotStored")
        } catch KeychainSigner.Error.votingKeyNotStored(let identityIdHex) {
            XCTAssertEqual(identityIdHex, identityId.toHexString())
        }
    }

    func testMissingVotingKeyThrowsVotingKeyNotStored() async throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let identityId = Data(repeating: 0x22, count: 32)

        do {
            _ = try await signer.withStoredMasternodeVotingKey(identityId: identityId) { _ in
                XCTFail("the body must not run without a stored key")
            }
            XCTFail("expected votingKeyNotStored")
        } catch KeychainSigner.Error.votingKeyNotStored(let identityIdHex) {
            XCTAssertEqual(identityIdHex, identityId.toHexString())
        }
    }
}
