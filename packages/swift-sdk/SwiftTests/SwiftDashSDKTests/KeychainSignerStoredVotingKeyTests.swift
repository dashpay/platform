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

    func testShouldAllowOnlyAClearedLegacyKeyWithoutABinding() async throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let id = Data(repeating: 0x26, count: 32)
        try storeValidKey(Data(repeating: 0x15, count: 32), identityId: id, keychain: keychain, container: container)
        let row = try XCTUnwrap(PersistentIdentity.fetch(in: container.mainContext, identityId: id))
        row.masternodeProTxHash = nil
        try container.mainContext.save()
        let address = try XCTUnwrap(row.recordedVotingKey?.votingAddress)
        try await signer.withStoredMasternodeVotingKey(identityId: id) { votingAddress in
            XCTAssertEqual(votingAddress, address.data)
            XCTAssertTrue(signer.canSign(identityPublicKey: votingAddress))
        }
        for record in [row.recordedVotingKey, nil, .init(check: .undetermined(message: "offline"), votingAddress: address)] {
            row.recordedVotingKey = record
            try container.mainContext.save()
            do {
                try await signer.withStoredMasternodeVotingKey(
                    identityId: id, proTxHash: Data(repeating: 3, count: 32),
                    check: { _, _ in XCTFail("missing binding"); return .valid }
                ) { _ in XCTFail("an explicit hash requires a matching binding") }
                XCTFail("expected refusal")
            } catch KeychainSigner.Error.invalidVotingKey { }
            if record?.check == .valid { continue }
            do {
                try await signer.withStoredMasternodeVotingKey(identityId: id) { _ in XCTFail("unchecked key") }
                XCTFail("expected refusal")
            } catch KeychainSigner.Error.invalidVotingKey { }
        }
    }

    func testShouldBindStoredVotesToTheSignerNetworkHashAndAddress() async throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let signer = KeychainSigner(modelContainer: container, network: sdk.network, keychain: keychain)
        let otherSigner = KeychainSigner(modelContainer: container, network: sdk.network, keychain: keychain)
        let id = Data(repeating: 0x27, count: 32)
        let hash = Data(repeating: 0x55, count: 32)
        let otherHash = Data(repeating: 0x56, count: 32)
        let otherAddress = Data(repeating: 0x11, count: 20)
        try storeValidKey(Data(repeating: 0x16, count: 32), identityId: id, keychain: keychain, container: container)
        let row = try XCTUnwrap(PersistentIdentity.fetch(in: container.mainContext, identityId: id))
        row.network = sdk.network
        try container.mainContext.save()
        try await signer.withStoredMasternodeVotingKey(identityId: id, proTxHash: hash, sdk: sdk) { address in
            try signer.verifyCheckedVotingScope(network: sdk.network, proTxHash: hash, votingAddress: address)
            try otherSigner.verifyCheckedVotingScope(network: sdk.network, proTxHash: otherHash, votingAddress: otherAddress)
            let otherNetwork: Network = sdk.network == .mainnet ? .testnet : .mainnet
            XCTAssertThrowsError(try signer.verifyCheckedVotingScope(network: otherNetwork, proTxHash: hash, votingAddress: address))
            // The embedded NUL prevents the mock reaching the vote FFI even if the scope guard is missing.
            @MainActor func expectRefusal(_ cast: () async throws -> Void) async {
                do {
                    try await cast()
                    XCTFail("mismatched vote")
                } catch KeychainSigner.Error.invalidVotingKey { }
                catch { XCTFail("Expected refusal before vote marshalling, got \(error)") }
            }
            await expectRefusal {
                try await Task.detached {
                    try signer.verifyCheckedVotingScope(network: sdk.network, proTxHash: otherHash, votingAddress: address)
                }.value
            }
            await expectRefusal {
                try await sdk.castDecisionProposalVote(proposalId: "\0", choice: .yes, proTxHash: otherHash,
                                                       votingAddress: address, signer: signer)
            }
            await expectRefusal {
                try await sdk.castMultipleChoiceProposalVote(proposalId: "\0", choice: .abstain, proTxHash: hash,
                                                             votingAddress: otherAddress, signer: signer)
            }
            await expectRefusal {
                try await sdk.castEmergencySwitchVote(emergencySwitch: "\0", flipped: true, proTxHash: otherHash,
                                                      votingAddress: address, signer: signer)
            }
            await expectRefusal {
                try await sdk.castContestedResourceVote(dataContractId: "\0", documentTypeName: "domain", indexName: "name",
                                                        indexValues: [], choice: .abstain, proTxHash: hash,
                                                        votingAddress: otherAddress, signer: signer)
            }
        }
        try await signer.withAdditionalSigningKeys([(publicKey: otherAddress, privateKey: id)]) {
            try signer.verifyCheckedVotingScope(network: sdk.network, proTxHash: otherHash, votingAddress: otherAddress)
        }
    }

    func testShouldIsolateOverlappingVotesOnOneSigner() async throws {
        let container = try DashModelContainer.createInMemory()
        let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let first = Data(repeating: 1, count: 32)
        let second = Data(repeating: 2, count: 32)
        let hash = Data(repeating: 0x55, count: 32)
        try storeValidKey(first, identityId: first, keychain: keychain, container: container)
        try storeValidKey(second, identityId: second, keychain: keychain, container: container)
        let row = try XCTUnwrap(PersistentIdentity.fetch(in: container.mainContext, identityId: second))
        row.masternodeProTxHash = second
        try container.mainContext.save()
        let ready = AsyncStream<Data>.makeStream()
        let done = AsyncStream<Void>.makeStream()
        try await signer.withStoredMasternodeVotingKey(identityId: first) { address in
            let task = Task {
                defer { ready.continuation.finish() }
                try await signer.withStoredMasternodeVotingKey(identityId: second) { other in
                    ready.continuation.yield(other)
                    for await _ in done.stream {}
                    try signer.verifyCheckedVotingScope(network: .testnet, proTxHash: second, votingAddress: other)
                    XCTAssertThrowsError(try signer.verifyCheckedVotingScope(network: .testnet, proTxHash: hash, votingAddress: address))
                }
            }
            for await other in ready.stream {
                XCTAssertNoThrow(try signer.verifyCheckedVotingScope(network: .testnet, proTxHash: hash, votingAddress: address))
                XCTAssertThrowsError(try signer.verifyCheckedVotingScope(network: .testnet, proTxHash: second, votingAddress: other))
                done.continuation.finish()
            }
            try await task.value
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
