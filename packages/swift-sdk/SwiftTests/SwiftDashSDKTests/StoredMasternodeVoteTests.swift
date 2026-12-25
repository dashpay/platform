import SwiftData
import XCTest

@testable import SwiftDashSDK

@MainActor
final class StoredMasternodeVoteTests: XCTestCase {
    private let id = Data(repeating: 1, count: 32)
    private let wireHash = Data(0..<32)
    private let key = Data(repeating: 7, count: 32)
    private let keychain = KeychainManager(serviceName: "org.dashfoundation.tests.\(UUID().uuidString)")
    private var checks = 0
    private var votes = 0

    private func exercise(
        recorded: MasternodeVotingKeyCheck? = nil,
        stale: Bool = false,
        answer: MasternodeVotingKeyCheck? = nil,
        replace: Bool = false,
        mismatchedHash: Bool = false,
        sibling: Bool = false,
        duringCheck: MasternodeVotingKeyCheck? = nil,
        expectedChecks: Int,
        expectedVotes: Int,
        saved: MasternodeVotingKeyCheck?
    ) async throws {
        let container = try DashModelContainer.createInMemory()
        let signer = KeychainSigner(modelContainer: container, network: .testnet, keychain: keychain)
        let address = try SDK.masternodeVotingAddress(privateKey: key)
        let identifier = try XCTUnwrap(keychain.storeSpecialKey(key, identityId: id, keyType: .voting))
        defer { _ = keychain.deleteSpecialKey(identityId: id, keyType: .voting) }
        let row = PersistentIdentity(
            identityId: id, identityType: .masternode, votingPrivateKeyIdentifier: identifier, network: .testnet
        )
        row.masternodeProTxHash = wireHash
        let oldAddress = stale ? try SDK.masternodeVotingAddress(privateKey: Data(repeating: 8, count: 32)) : address
        row.recordedVotingKey = recorded.map { .init(check: $0, votingAddress: oldAddress) }
        let siblingId = Data(repeating: 2, count: 32)
        let otherAddress = try SDK.masternodeVotingAddress(privateKey: Data(repeating: 8, count: 32))
        if sibling {
            let previous = PersistentIdentity(
                identityId: siblingId, identityType: .masternode, votingPrivateKeyIdentifier: "previous", network: .testnet
            )
            previous.masternodeProTxHash = wireHash
            previous.recordedVotingKey = .init(check: .valid, votingAddress: otherAddress)
            container.mainContext.insert(previous)
        }
        container.mainContext.insert(row)
        try container.mainContext.save()
        do {
            try await signer.withStoredMasternodeVotingKey(
                identityId: id, proTxHash: mismatchedHash ? Data(wireHash.reversed()) : wireHash,
                check: { [self] proTxHash, votingAddress in
                    checks += 1
                    XCTAssertEqual(proTxHash, wireHash)
                    XCTAssertEqual(votingAddress, address.data)
                    XCTAssertFalse(signer.canSign(identityPublicKey: votingAddress))
                    if replace {
                        XCTAssertNotNil(keychain.storeSpecialKey(Data(repeating: 9, count: 32), identityId: id, keyType: .voting))
                    }
                    if let duringCheck {
                        row.recordedVotingKey = .init(check: duringCheck, votingAddress: address)
                        try container.mainContext.save()
                    }
                    guard let answer else { throw SDKError.internalError("check failed") }
                    return answer
                }
            ) { votingAddress in
                votes += 1
                XCTAssertEqual(votingAddress, address.data)
                XCTAssertTrue(signer.canSign(identityPublicKey: votingAddress))
                let persisted = PersistentIdentity.fetch(in: ModelContext(container), identityId: id)
                XCTAssertEqual(persisted?.recordedVotingKey?.check, saved)
                if sibling {
                    let previous = PersistentIdentity.fetch(in: ModelContext(container), identityId: siblingId)
                    XCTAssertEqual(previous?.recordedVotingKey?.votingAddress, otherAddress)
                    guard case .undetermined = previous?.recordedVotingKey?.check else {
                        return XCTFail("The previous voting address must be checked again")
                    }
                }
            }
            XCTAssertEqual(expectedVotes, 1)
        } catch KeychainSigner.Error.invalidVotingKey(let message) {
            XCTAssertFalse(message.isEmpty)
            if duringCheck != nil {
                XCTAssertTrue(message.contains("cannot vote"), message)
            }
            XCTAssertEqual(expectedVotes, 0)
        } catch SDKError.internalError(let message) {
            XCTAssertEqual(message, "check failed")
            XCTAssertNil(answer)
        }
        XCTAssertEqual(checks, expectedChecks)
        XCTAssertEqual(votes, expectedVotes)
        XCTAssertFalse(signer.canSign(identityPublicKey: address.data))
        let persisted = PersistentIdentity.fetch(in: ModelContext(container), identityId: id)
        XCTAssertEqual(persisted?.recordedVotingKey, saved.map { .init(check: $0, votingAddress: address) })
    }

    func testShouldUseValidWithoutChecking() async throws {
        try await exercise(recorded: .valid, expectedChecks: 0, expectedVotes: 1, saved: .valid)
    }

    func testShouldRejectInvalidWithoutChecking() async throws {
        let refusal = MasternodeVotingKeyCheck.invalid(message: "rotated")
        try await exercise(recorded: refusal, expectedChecks: 0, expectedVotes: 0, saved: refusal)
    }

    func testShouldCheckAndSaveBeforeVoting() async throws {
        try await exercise(answer: .valid, expectedChecks: 1, expectedVotes: 1, saved: .valid)
    }

    func testShouldRecheckUndeterminedAndSaveRefusal() async throws {
        let refusal = MasternodeVotingKeyCheck.invalid(message: "rotated")
        try await exercise(recorded: .undetermined(message: "offline"), answer: refusal,
                           expectedChecks: 1, expectedVotes: 0, saved: refusal)
    }

    func testShouldCheckStaleRecordOnceAndAllowUndetermined() async throws {
        let unknown = MasternodeVotingKeyCheck.undetermined(message: "offline")
        try await exercise(recorded: .invalid(message: "other"), stale: true, answer: unknown,
                           expectedChecks: 1, expectedVotes: 1, saved: unknown)
    }

    func testShouldStopWhenCheckThrows() async throws {
        try await exercise(expectedChecks: 1, expectedVotes: 0, saved: nil)
    }

    func testShouldDropAnswerWhenKeyChanges() async throws {
        try await exercise(answer: .valid, replace: true, expectedChecks: 1, expectedVotes: 0, saved: nil)
    }

    func testShouldSignAfterConcurrentValidation() async throws {
        try await exercise(answer: .valid, duringCheck: .valid,
                           expectedChecks: 1, expectedVotes: 1, saved: .valid)
    }

    func testShouldSignAfterConcurrentUndeterminedCheck() async throws {
        let answer = MasternodeVotingKeyCheck.undetermined(message: "second timeout")
        try await exercise(recorded: .undetermined(message: "offline"), answer: answer,
                           duringCheck: .undetermined(message: "first timeout"),
                           expectedChecks: 1, expectedVotes: 1, saved: answer)
    }

    func testShouldRecordOwnRefusalOverConcurrentValidation() async throws {
        let refusal = MasternodeVotingKeyCheck.invalid(message: "rotated")
        try await exercise(answer: refusal, duringCheck: .valid, expectedChecks: 1, expectedVotes: 0, saved: refusal)
    }

    func testShouldKeepConcurrentValidationWhenCheckIsUndetermined() async throws {
        try await exercise(answer: .undetermined(message: "offline"), duringCheck: .valid,
                           expectedChecks: 1, expectedVotes: 1, saved: .valid)
    }

    func testShouldDemotePreviousVotingAddressBeforeSigning() async throws {
        try await exercise(answer: .valid, sibling: true, expectedChecks: 1, expectedVotes: 1, saved: .valid)
    }

    func testShouldPropagateIdentityReadFailure() throws {
        struct FailingFetcher: ModelFetching {
            struct ReadFailure: Error {}
            func fetch<T: PersistentModel>(_ descriptor: FetchDescriptor<T>, in context: ModelContext) throws -> [T] {
                throw ReadFailure()
            }
        }
        let container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        XCTAssertNil(try PersistentIdentity.fetchThrowing(in: context, identityId: id))
        XCTAssertThrowsError(try PersistentIdentity.fetchThrowing(in: context, identityId: id, using: FailingFetcher())) {
            XCTAssertTrue($0 is FailingFetcher.ReadFailure)
        }
    }

    func testShouldKeepConcurrentRefusal() async throws {
        try await exercise(answer: .valid, duringCheck: .invalid(message: "newer"),
                           expectedChecks: 1, expectedVotes: 0, saved: .invalid(message: "newer"))
    }

    func testShouldRejectAnotherMasternode() async throws {
        try await exercise(recorded: .valid, mismatchedHash: true, expectedChecks: 0, expectedVotes: 0, saved: .valid)
    }
}
