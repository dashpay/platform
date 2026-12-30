import DashSDKFFI
import Foundation
import XCTest
@testable import SwiftDashSDK

/// The document, token, contract and app transition writes of the wallet and
/// their `...WithWaitResult` forms: both forms of a write share one body, which
/// calls the write's `platform_wallet_*_with_wait_result` export, the plain form
/// with no slot. Here one write of each family runs both forms through the real
/// export with a null wallet handle, which Rust refuses before anything is
/// signed or sent: the two forms fail with the same error. How that body hands
/// the slot to C and reads what it wrote is `WalletWriteEvidenceTests`.
final class WalletWriteEvidenceFamiliesTests: XCTestCase {
    private static func id(_ byte: UInt8) -> Data { Data(repeating: byte, count: 32) }

    private func wallet() -> ManagedPlatformWallet {
        ManagedPlatformWallet(handle: NULL_HANDLE, walletId: Data())
    }

    private func signer() throws -> KeychainSigner {
        KeychainSigner(modelContainer: try DashModelContainer.createInMemory(), network: .testnet)
    }

    /// What `write` threw, as text, or `"succeeded"`.
    private func refusal(_ write: () async throws -> Void) async -> String {
        do {
            try await write()
            return "succeeded"
        } catch {
            return String(describing: error)
        }
    }

    /// Both forms of one write fail, with the same error.
    private func assertSameRefusal(
        _ name: String,
        plain: () async throws -> Void,
        withEvidence: () async throws -> Void,
        file: StaticString = #filePath,
        line: UInt = #line
    ) async {
        let plainRefusal = await refusal(plain)
        let evidenceRefusal = await refusal(withEvidence)
        XCTAssertNotEqual(plainRefusal, "succeeded", name, file: file, line: line)
        XCTAssertEqual(plainRefusal, evidenceRefusal, name, file: file, line: line)
    }

    func testShouldFailAlikeInBothFormsOfADocumentWrite() async throws {
        let wallet = wallet()
        let signer = try signer()
        await assertSameRefusal(
            "document create",
            plain: {
                _ = try await wallet.createDocument(
                    ownerIdentityId: Self.id(1), contractId: Self.id(2), documentType: "note",
                    propertiesJSON: "{}", signer: signer)
            },
            withEvidence: {
                _ = try await wallet.createDocumentWithWaitResult(
                    ownerIdentityId: Self.id(1), contractId: Self.id(2), documentType: "note",
                    propertiesJSON: "{}", signer: signer)
            })
        await assertSameRefusal(
            "document erase",
            plain: {
                _ = try await wallet.eraseDocumentAndObserve(
                    submittingIdentityId: Self.id(1), contractId: Self.id(2), documentType: "note",
                    documentId: Self.id(3), signer: signer)
            },
            withEvidence: {
                _ = try await wallet.eraseDocumentAndObserveWithWaitResult(
                    submittingIdentityId: Self.id(1), contractId: Self.id(2), documentType: "note",
                    documentId: Self.id(3), signer: signer)
            })
    }

    func testShouldFailAlikeInBothFormsOfATokenWrite() async throws {
        let wallet = wallet()
        let signer = try signer()
        // A write that returns balances, one that returns nothing, and the
        // configuration update, whose two public forms share one body.
        await assertSameRefusal(
            "token mint",
            plain: {
                _ = try await wallet.tokenMint(
                    identityId: Self.id(1), contractId: Self.id(2), tokenPosition: 0, recipient: nil,
                    amount: 1, publicNote: nil, signer: signer)
            },
            withEvidence: {
                _ = try await wallet.tokenMintWithWaitResult(
                    identityId: Self.id(1), contractId: Self.id(2), tokenPosition: 0, recipient: nil,
                    amount: 1, publicNote: nil, signer: signer)
            })
        await assertSameRefusal(
            "token freeze",
            plain: {
                try await wallet.tokenFreeze(
                    identityId: Self.id(1), contractId: Self.id(2), tokenPosition: 0,
                    frozenIdentityId: Self.id(3), publicNote: nil, signer: signer)
            },
            withEvidence: {
                _ = try await wallet.tokenFreezeWithWaitResult(
                    identityId: Self.id(1), contractId: Self.id(2), tokenPosition: 0,
                    frozenIdentityId: Self.id(3), publicNote: nil, signer: signer)
            })
        await assertSameRefusal(
            "token configuration update",
            plain: {
                _ = try await wallet.tokenUpdateConfig(
                    identityId: Self.id(1), contractId: Self.id(2), tokenPosition: 0,
                    change: .maxSupply(newValue: 10), publicNote: nil, signer: signer)
            },
            withEvidence: {
                _ = try await wallet.tokenUpdateConfigWithWaitResult(
                    identityId: Self.id(1), contractId: Self.id(2), tokenPosition: 0,
                    change: .maxSupply(newValue: 10), publicNote: nil, signer: signer)
            })
    }

    func testShouldFailAlikeInBothFormsOfAContractWrite() async throws {
        let wallet = wallet()
        let signer = try signer()
        await assertSameRefusal(
            "data contract create",
            plain: {
                _ = try await wallet.createDataContract(
                    ownerIdentityId: Self.id(1), documentSchemasJSON: "{}", signer: signer)
            },
            withEvidence: {
                _ = try await wallet.createDataContractWithWaitResult(
                    ownerIdentityId: Self.id(1), documentSchemasJSON: "{}", signer: signer)
            })
        await assertSameRefusal(
            "contract fee claim",
            plain: {
                _ = try await wallet.claimContractFees(
                    claimantIdentityId: Self.id(1), contractId: Self.id(2), pot: .owner, signer: signer)
            },
            withEvidence: {
                _ = try await wallet.claimContractFeesWithWaitResult(
                    claimantIdentityId: Self.id(1), contractId: Self.id(2), pot: .owner, signer: signer)
            })
    }

    func testShouldFailAlikeInBothFormsOfAnIdentityWrite() async throws {
        let wallet = wallet()
        let signer = try signer()
        await assertSameRefusal(
            "identity update",
            plain: {
                try await wallet.updateIdentity(
                    identityId: Self.id(1), disablePublicKeyIds: [2], signer: signer)
            },
            withEvidence: {
                _ = try await wallet.updateIdentityWithWaitResult(
                    identityId: Self.id(1), disablePublicKeyIds: [2], signer: signer)
            })
        await assertSameRefusal(
            "key limits update",
            plain: {
                try await wallet.updateIdentityKeyLimits(
                    identityId: Self.id(1), keyId: 2, addBudget: 1_000, signer: signer)
            },
            withEvidence: {
                _ = try await wallet.updateIdentityKeyLimitsWithWaitResult(
                    identityId: Self.id(1), keyId: 2, addBudget: 1_000, signer: signer)
            })
    }

    func testShouldFailAlikeInBothFormsOfADpnsWrite() async throws {
        let wallet = wallet()
        let signer = try signer()
        await assertSameRefusal(
            "DPNS registration",
            plain: {
                _ = try await wallet.registerDpnsName(identityId: Self.id(1), name: "alice", signer: signer)
            },
            withEvidence: {
                _ = try await wallet.registerDpnsNameWithWaitResult(
                    identityId: Self.id(1), name: "alice", signer: signer)
            })
        await assertSameRefusal(
            "DPNS name price",
            plain: {
                _ = try await wallet.setDpnsNamePrice(
                    ownerIdentityId: Self.id(1), name: "alice", priceCredits: 1_000, signer: signer)
            },
            withEvidence: {
                _ = try await wallet.setDpnsNamePriceWithWaitResult(
                    ownerIdentityId: Self.id(1), name: "alice", priceCredits: 1_000, signer: signer)
            })
        await assertSameRefusal(
            "DPNS give-up",
            plain: {
                _ = try await wallet.giveUpDpnsName(
                    ownerIdentityId: Self.id(1), name: "alice", expectedDocumentId: Self.id(3),
                    method: .delete, signer: signer)
            },
            withEvidence: {
                _ = try await wallet.giveUpDpnsNameWithWaitResult(
                    ownerIdentityId: Self.id(1), name: "alice", expectedDocumentId: Self.id(3),
                    method: .delete, signer: signer)
            })
    }

    func testShouldFailAlikeInBothFormsOfAProposalWrite() async throws {
        let wallet = wallet()
        let signer = try signer()
        await assertSameRefusal(
            "decision proposal edit",
            plain: {
                _ = try await wallet.editDecisionProposal(
                    ownerIdentityId: Self.id(1), proposalId: Self.id(2),
                    edit: DecisionProposalEdit(title: "A new title"), signer: signer)
            },
            withEvidence: {
                _ = try await wallet.editDecisionProposalWithWaitResult(
                    ownerIdentityId: Self.id(1), proposalId: Self.id(2),
                    edit: DecisionProposalEdit(title: "A new title"), signer: signer)
            })
    }

    func testShouldFailAlikeInBothFormsOfAModerationAndAFeeShareWrite() async throws {
        let wallet = wallet()
        let signer = try signer()
        // The six moderation writes share one body.
        await assertSameRefusal(
            "team action approval",
            plain: {
                _ = try await wallet.approveContractTeamAction(
                    moderatorIdentityId: Self.id(1), contractId: Self.id(2), actionId: Self.id(3),
                    signer: signer)
            },
            withEvidence: {
                _ = try await wallet.approveContractTeamActionWithWaitResult(
                    moderatorIdentityId: Self.id(1), contractId: Self.id(2), actionId: Self.id(3),
                    signer: signer)
            })
        await assertSameRefusal(
            "fee share transfer",
            plain: {
                _ = try await wallet.transferFeeShares(
                    senderIdentityId: Self.id(1), contractId: Self.id(2), recipientIdentityId: Self.id(3),
                    shares: 1, signer: signer)
            },
            withEvidence: {
                _ = try await wallet.transferFeeSharesWithWaitResult(
                    senderIdentityId: Self.id(1), contractId: Self.id(2), recipientIdentityId: Self.id(3),
                    shares: 1, signer: signer)
            })
    }

    func testShouldFailAlikeInBothFormsOfAnAppTransition() async throws {
        let wallet = wallet()
        await assertSameRefusal(
            "app transition submit",
            plain: {
                _ = try await wallet.submitAppTransition(Data([1, 2, 3]), mayHaveBeenSent: false)
            },
            withEvidence: {
                _ = try await wallet.submitAppTransitionWithWaitResult(
                    Data([1, 2, 3]), mayHaveBeenSent: false)
            })
    }
}

/// The masternode writes of `PlatformWalletManager` and their
/// `...WithWaitResult` forms, through the real exports with a manager handle
/// that names no manager: Rust's handle registry refuses it before anything
/// is signed or sent, and both forms fail with the same error.
@MainActor
final class WalletWriteEvidenceManagerFamiliesTests: XCTestCase {
    private static let noopCalls: PlatformWalletNativeTeardownCalls = {
        let ok: PlatformWalletNativeTeardownCalls.Call = { _ in
            PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }
        return PlatformWalletNativeTeardownCalls(
            spvStop: ok, platformAddressSyncStop: ok, shieldedSyncStop: ok,
            dashPaySyncStop: ok, dpnsSyncStop: ok, destroy: ok)
    }()

    private static func id(_ byte: UInt8) -> Data { Data(repeating: byte, count: 32) }

    private func refusal(_ write: () async throws -> Void) async -> String {
        do {
            try await write()
            return "succeeded"
        } catch {
            return String(describing: error)
        }
    }

    private func assertSameRefusal(
        _ name: String,
        plain: () async throws -> Void,
        withEvidence: () async throws -> Void,
        file: StaticString = #filePath,
        line: UInt = #line
    ) async {
        let plainRefusal = await refusal(plain)
        let evidenceRefusal = await refusal(withEvidence)
        XCTAssertNotEqual(plainRefusal, "succeeded", name, file: file, line: line)
        XCTAssertEqual(plainRefusal, evidenceRefusal, name, file: file, line: line)
    }

    func testShouldFailAlikeInBothFormsOfAMasternodeWrite() async {
        let manager = PlatformWalletManager.makeForTesting(handle: 901, calls: Self.noopCalls)
        await assertSameRefusal(
            "masternode vote",
            plain: {
                _ = try await manager.castMasternodeContestedResourceVote(
                    walletId: Self.id(1), proTxHash: Self.id(2),
                    dataContractId: "GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec",
                    documentTypeName: "domain", indexName: "parentNameAndLabel",
                    indexValues: ["dash", "alice"], choice: .abstain)
            },
            withEvidence: {
                _ = try await manager.castMasternodeContestedResourceVoteWithWaitResult(
                    walletId: Self.id(1), proTxHash: Self.id(2),
                    dataContractId: "GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec",
                    documentTypeName: "domain", indexName: "parentNameAndLabel",
                    indexValues: ["dash", "alice"], choice: .abstain)
            })
        await assertSameRefusal(
            "masternode withdrawal",
            plain: {
                _ = try await manager.masternodeWithdraw(
                    walletId: Self.id(1), proTxHash: Self.id(2), amountCredits: 1_000, signingKey: .owner)
            },
            withEvidence: {
                _ = try await manager.masternodeWithdrawWithWaitResult(
                    walletId: Self.id(1), proTxHash: Self.id(2), amountCredits: 1_000, signingKey: .owner)
            })
        await assertSameRefusal(
            "tracked masternode withdrawal",
            plain: {
                _ = try await manager.trackedMasternodeWithdraw(
                    proTxHash: Self.id(2), amountCredits: 1_000, role: .owner, key: "not a key")
            },
            withEvidence: {
                _ = try await manager.trackedMasternodeWithdrawWithWaitResult(
                    proTxHash: Self.id(2), amountCredits: 1_000, role: .owner, key: "not a key")
            })
    }
}
