import DashSDKFFI
import Foundation
import XCTest
@testable import SwiftDashSDK

private let noopTeardownCalls: PlatformWalletNativeTeardownCalls = {
    let ok: PlatformWalletNativeTeardownCalls.Call = { _ in
        PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
    }
    return PlatformWalletNativeTeardownCalls(
        spvStop: ok, platformAddressSyncStop: ok, shieldedSyncStop: ok,
        dashPaySyncStop: ok, dpnsSyncStop: ok, destroy: ok)
}()

/// One token pool or asset-lock shielded write in both its forms, with the
/// operation both must be admitted under (`nil`: neither is admitted).
private struct TokenOrAssetLockWritePair {
    let name: String
    let operation: String?
    let plain: @MainActor (PlatformWalletManager) async throws -> Void
    let withEvidence: @MainActor (PlatformWalletManager) async throws -> Void
}

/// Every token pool and asset-lock shielded write that throws, with
/// arguments Swift's own checks let through. The wallet drain does not throw
/// and has its own test.
@MainActor
private func everyTokenOrAssetLockWritePair() throws -> [TokenOrAssetLockWritePair] {
    let resolver = MnemonicResolver()
    let signer = KeychainSigner(modelContainer: try DashModelContainer.createInMemory(), network: .testnet)
    let wid = Data(repeating: 0x5A, count: 32)
    let id32 = Data(repeating: 2, count: 32)
    let cid = Data(repeating: 6, count: 32)
    // A raw Orchard address Rust decodes: any 11-byte diversifier, and as
    // `pk_d` the Pallas point with x = 1 (1 + 5 is a square mod p), so the
    // writes that read the recipient before the handle get to the handle.
    let raw43 = Data(repeating: 3, count: 11) + Data([1]) + Data(repeating: 0, count: 31)
    let txid = Data(repeating: 4, count: 32)
    let recipients = [ShieldedFundFromAssetLockRecipient(recipientRaw43: raw43)]
    return [
        TokenOrAssetLockWritePair(
            name: "shieldedTokenPurchaseFromPool", operation: "shieldedTokenPurchaseFromPool",
            plain: {
                try await $0.shieldedTokenPurchaseFromPool(
                    walletId: wid, resolver: resolver, contractId: cid, tokenPosition: 0, tokenCount: 1,
                    totalAgreedPrice: 1)
            },
            withEvidence: {
                _ = try await $0.shieldedTokenPurchaseFromPoolWithWaitResult(
                    walletId: wid, resolver: resolver, contractId: cid, tokenPosition: 0, tokenCount: 1,
                    totalAgreedPrice: 1)
            }),
        TokenOrAssetLockWritePair(
            name: "shieldedTokenTransfer", operation: "shieldedTokenTransfer",
            plain: {
                try await $0.shieldedTokenTransfer(
                    walletId: wid, resolver: resolver, dataContractId: cid, tokenContractPosition: 0,
                    recipientRaw43: raw43, amount: 1)
            },
            withEvidence: {
                _ = try await $0.shieldedTokenTransferWithWaitResult(
                    walletId: wid, resolver: resolver, dataContractId: cid, tokenContractPosition: 0,
                    recipientRaw43: raw43, amount: 1)
            }),
        TokenOrAssetLockWritePair(
            name: "shieldedTokenUnshield", operation: "shieldedTokenUnshield",
            plain: {
                try await $0.shieldedTokenUnshield(
                    walletId: wid, resolver: resolver, dataContractId: cid, tokenContractPosition: 0,
                    recipientIdentityId: id32, amount: 1)
            },
            withEvidence: {
                _ = try await $0.shieldedTokenUnshieldWithWaitResult(
                    walletId: wid, resolver: resolver, dataContractId: cid, tokenContractPosition: 0,
                    recipientIdentityId: id32, amount: 1)
            }),
        TokenOrAssetLockWritePair(
            name: "shieldedTokenShieldFromIdentity", operation: "shieldedTokenShieldFromIdentity",
            plain: {
                _ = try await $0.shieldedTokenShieldFromIdentity(
                    walletId: wid, identityId: id32, dataContractId: cid, tokenContractPosition: 0,
                    amount: 1, identitySigner: signer)
            },
            withEvidence: {
                _ = try await $0.shieldedTokenShieldFromIdentityWithWaitResult(
                    walletId: wid, identityId: id32, dataContractId: cid, tokenContractPosition: 0,
                    amount: 1, identitySigner: signer)
            }),
        TokenOrAssetLockWritePair(
            name: "shieldedTokenPurchaseToPoolFromIdentity",
            operation: "shieldedTokenPurchaseToPoolFromIdentity",
            plain: {
                try await $0.shieldedTokenPurchaseToPoolFromIdentity(
                    walletId: wid, identityId: id32, dataContractId: cid, tokenContractPosition: 0,
                    tokenCount: 1, totalAgreedPrice: 1, identitySigner: signer)
            },
            withEvidence: {
                _ = try await $0.shieldedTokenPurchaseToPoolFromIdentityWithWaitResult(
                    walletId: wid, identityId: id32, dataContractId: cid, tokenContractPosition: 0,
                    tokenCount: 1, totalAgreedPrice: 1, identitySigner: signer)
            }),
        TokenOrAssetLockWritePair(
            name: "shieldedTokenMintToPoolFromIdentity", operation: "shieldedTokenMintToPoolFromIdentity",
            plain: {
                try await $0.shieldedTokenMintToPoolFromIdentity(
                    walletId: wid, identityId: id32, dataContractId: cid, tokenContractPosition: 0,
                    amount: 1, publicNote: "hi", identitySigner: signer)
            },
            withEvidence: {
                _ = try await $0.shieldedTokenMintToPoolFromIdentityWithWaitResult(
                    walletId: wid, identityId: id32, dataContractId: cid, tokenContractPosition: 0,
                    amount: 1, publicNote: "hi", identitySigner: signer)
            }),
        TokenOrAssetLockWritePair(
            name: "shieldedTokenTransferFromIdentity", operation: "shieldedTokenTransferFromIdentity",
            plain: {
                try await $0.shieldedTokenTransferFromIdentity(
                    walletId: wid, resolver: resolver, identityId: id32, dataContractId: cid,
                    tokenContractPosition: 0, recipientRaw43: raw43, amount: 1, identitySigner: signer)
            },
            withEvidence: {
                _ = try await $0.shieldedTokenTransferFromIdentityWithWaitResult(
                    walletId: wid, resolver: resolver, identityId: id32, dataContractId: cid,
                    tokenContractPosition: 0, recipientRaw43: raw43, amount: 1, identitySigner: signer)
            }),
        TokenOrAssetLockWritePair(
            name: "shieldedTokenUnshieldFromIdentity", operation: "shieldedTokenUnshieldFromIdentity",
            plain: {
                try await $0.shieldedTokenUnshieldFromIdentity(
                    walletId: wid, resolver: resolver, identityId: id32, dataContractId: cid,
                    tokenContractPosition: 0, recipientIdentityId: id32, amount: 1, identitySigner: signer)
            },
            withEvidence: {
                _ = try await $0.shieldedTokenUnshieldFromIdentityWithWaitResult(
                    walletId: wid, resolver: resolver, identityId: id32, dataContractId: cid,
                    tokenContractPosition: 0, recipientIdentityId: id32, amount: 1, identitySigner: signer)
            }),
        TokenOrAssetLockWritePair(
            name: "shieldedTokenBurnFromPoolFromIdentity", operation: "shieldedTokenBurnFromPoolFromIdentity",
            plain: {
                try await $0.shieldedTokenBurnFromPoolFromIdentity(
                    walletId: wid, resolver: resolver, identityId: id32, dataContractId: cid,
                    tokenContractPosition: 0, amount: 1, identitySigner: signer)
            },
            withEvidence: {
                _ = try await $0.shieldedTokenBurnFromPoolFromIdentityWithWaitResult(
                    walletId: wid, resolver: resolver, identityId: id32, dataContractId: cid,
                    tokenContractPosition: 0, amount: 1, identitySigner: signer)
            }),
        // The fresh funding, the CoinJoin drain and the seed pool are
        // deliberately not admitted (#6003); the resume is.
        TokenOrAssetLockWritePair(
            name: "shieldedFundFromAssetLock", operation: nil,
            plain: {
                try await $0.shieldedFundFromAssetLock(
                    walletId: wid, fundingAccountIndex: 0, amountDuffs: 100_000, recipients: recipients)
            },
            withEvidence: {
                _ = try await $0.shieldedFundFromAssetLockWithWaitResult(
                    walletId: wid, fundingAccountIndex: 0, amountDuffs: 100_000, recipients: recipients)
            }),
        TokenOrAssetLockWritePair(
            name: "shieldedFundFromCoinJoinDrain", operation: nil,
            plain: { try await $0.shieldedFundFromCoinJoinDrain(walletId: wid, recipients: recipients) },
            withEvidence: {
                _ = try await $0.shieldedFundFromCoinJoinDrainWithWaitResult(
                    walletId: wid, recipients: recipients)
            }),
        TokenOrAssetLockWritePair(
            name: "shieldedResumeFundFromAssetLock", operation: "shieldedResumeFundFromAssetLock",
            plain: {
                try await $0.shieldedResumeFundFromAssetLock(
                    walletId: wid, outPointTxid: txid, outPointVout: 0, recipients: recipients)
            },
            withEvidence: {
                _ = try await $0.shieldedResumeFundFromAssetLockWithWaitResult(
                    walletId: wid, outPointTxid: txid, outPointVout: 0, recipients: recipients)
            }),
        TokenOrAssetLockWritePair(
            name: "seedShieldedPoolNotes", operation: nil,
            plain: { try await $0.seedShieldedPoolNotes(walletId: wid) },
            withEvidence: { _ = try await $0.seedShieldedPoolNotesWithWaitResult(walletId: wid) }),
    ]
}

/// The token pool writes and the asset-lock shielded writes beside their
/// `...WithWaitResult` forms through the real export, with a manager handle
/// next to `Handle.max`, which Rust's own tests use as "no such handle": the
/// registry hands out small numbers, so the calls miss every live manager
/// another test holds. Rust refuses the handle before anything is reserved,
/// built, proved, signed or sent; both forms fail with the same error, and
/// both are admitted, or not, alike.
@MainActor
final class WalletWriteEvidenceShieldedTokenAndAssetLockParityTests: XCTestCase {
    private func refusal(_ write: () async throws -> Void) async -> String {
        do {
            try await write()
            return "succeeded"
        } catch {
            return String(describing: error)
        }
    }

    func testShouldFailAlikeAndBeAdmittedAlikeInBothFormsOfEveryWrite() async throws {
        let handle = Handle.max - 5
        let manager = PlatformWalletManager.makeForTesting(handle: handle, calls: noopTeardownCalls)
        var admitted: [String] = []
        manager.nativeOpAdmissionObserver = { admitted.append($0) }
        // Rust's registry, not a Swift guard: no Swift check names the handle.
        let registryRefusal = "invalidHandle(\"invalid manager handle: \(handle)\", payment: nil)"
        let pairs = try everyTokenOrAssetLockWritePair()
        XCTAssertEqual(pairs.count, 13)
        for pair in pairs {
            admitted = []
            let plain = await refusal { try await pair.plain(manager) }
            let plainAdmitted = admitted
            admitted = []
            let withEvidence = await refusal { try await pair.withEvidence(manager) }
            XCTAssertEqual(plain, registryRefusal, "\(pair.name) did not reach the handle registry")
            XCTAssertEqual(plain, withEvidence, pair.name)
            XCTAssertEqual(plainAdmitted, pair.operation.map { [$0] } ?? [], "\(pair.name) admission")
            XCTAssertEqual(admitted, plainAdmitted, "\(pair.name): the twin is admitted as the plain form is")
        }
        XCTAssertFalse(manager.hasAdmittedNativeOp)
        await manager.shutdown()
    }

    /// The drain reports a failure in its outcome instead of throwing, and
    /// hands out no evidence beside one: both forms return the same outcome,
    /// and the twin's evidence is `nil`.
    func testShouldReturnTheSameOutcomeAndNoEvidenceFromAFailedWalletDrain() async throws {
        let handle = Handle.max - 5
        let manager = PlatformWalletManager.makeForTesting(handle: handle, calls: noopTeardownCalls)
        var admitted: [String] = []
        manager.nativeOpAdmissionObserver = { admitted.append($0) }
        let operationId = UUID()
        let plain = await manager.shieldedFundFromWalletDrain(
            walletId: Data(repeating: 0x5A, count: 32), operationId: operationId,
            recipientRaw43: Data(repeating: 3, count: 43))
        let twin = await manager.shieldedFundFromWalletDrainWithWaitResult(
            walletId: Data(repeating: 0x5A, count: 32), operationId: operationId,
            recipientRaw43: Data(repeating: 3, count: 43))
        XCTAssertNotNil(plain.error, "a manager handle Rust does not know must fail the drain")
        XCTAssertEqual(String(describing: twin.outcome), String(describing: plain))
        XCTAssertNil(twin.evidence, "a failed drain hands out no evidence")
        XCTAssertEqual(
            admitted, ["shieldedFundFromWalletDrain", "shieldedFundFromWalletDrain"],
            "both forms are admitted as the drain is")
        await manager.shutdown()
    }
}

/// The token purchase paid from the pool reaches C through the manager's
/// spend seam (`nativeShieldedSpendCalls.tokenPurchaseFromPool`), the one
/// write of this family that does: the plain form hands it no evidence slot,
/// the twin one, and both are admitted under the plain form's name. The fake
/// writes no evidence, so the twin returns `.notWritten`, never an error. The
/// other writes here call their exports directly; the compiler checks which
/// request each form passes.
@MainActor
final class WalletWriteEvidenceShieldedTokenPurchaseSlotTests: XCTestCase {
    private final class SlotLog: @unchecked Sendable {
        private let lock = NSLock()
        private var entries: [String] = []

        func enter(_ slot: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?) -> PlatformWalletFFIResult {
            lock.withLock { entries.append(slot == nil ? "no slot" : "slot") }
            return PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }

        func take() -> [String] {
            lock.withLock {
                defer { entries = [] }
                return entries
            }
        }
    }

    func testShouldHandASlotOnlyFromTheTwinOfTheTokenPurchase() async throws {
        let log = SlotLog()
        let manager = PlatformWalletManager.makeForTesting(handle: Handle.max - 6, calls: noopTeardownCalls)
        let unexpected: @Sendable (String) -> PlatformWalletFFIResult = { name in
            XCTFail("\(name) is not the write of this test")
            return PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_UNKNOWN, message: nil)
        }
        manager.nativeShieldedSpendCalls = PlatformWalletNativeShieldedSpendCalls(
            planSpend: { _, _, _, _, _, _, _, _ in unexpected("planSpend") },
            planWithdrawal: { _, _, _, _, _, _, _, _ in unexpected("planWithdrawal") },
            transfer: { _, _, _, _, _, _, _, _ in unexpected("transfer") },
            transferWithPlan: { _, _, _, _, _, _, _, _, _ in unexpected("transferWithPlan") },
            shield: { _, _, _, _, _, _, _ in unexpected("shield") },
            shieldFromIdentity: { _, _, _, _, _, _, _, _ in unexpected("shieldFromIdentity") },
            shieldToRecipient: { _, _, _, _, _, _, _, _, _ in unexpected("shieldToRecipient") },
            shieldWithP2pqkh: { _, _, _, _, _, _, _, _ in unexpected("shieldWithP2pqkh") },
            shieldToRecipientWithP2pqkh: { _, _, _, _, _, _, _, _, _, _ in
                unexpected("shieldToRecipientWithP2pqkh")
            },
            shieldWithinFeeLimit: { _, _, _, _, _, _, _, _ in unexpected("shieldWithinFeeLimit") },
            shieldToRecipientWithinFeeLimit: { _, _, _, _, _, _, _, _, _, _ in
                unexpected("shieldToRecipientWithinFeeLimit")
            },
            shieldWithP2pqkhWithinFeeLimit: { _, _, _, _, _, _, _, _, _ in
                unexpected("shieldWithP2pqkhWithinFeeLimit")
            },
            shieldToRecipientWithP2pqkhWithinFeeLimit: { _, _, _, _, _, _, _, _, _, _, _ in
                unexpected("shieldToRecipientWithP2pqkhWithinFeeLimit")
            },
            unshield: { _, _, _, _, _, _, _ in unexpected("unshield") },
            unshieldWithPlan: { _, _, _, _, _, _, _, _ in unexpected("unshieldWithPlan") },
            identityTopUpFromPool: { _, _, _, _, _, _, _ in unexpected("identityTopUpFromPool") },
            identityTopUpFromPoolWithPlan: { _, _, _, _, _, _, _, _ in
                unexpected("identityTopUpFromPoolWithPlan")
            },
            tokenPurchaseFromPool: { _, _, _, _, _, _, _, _, slot in log.enter(slot) },
            withdraw: { _, _, _, _, _, _, _, _ in unexpected("withdraw") },
            withdrawWithPlan: { _, _, _, _, _, _, _, _, _ in unexpected("withdrawWithPlan") },
            identityCreateFromPool: { _, _, _, _, _, _, _, _, _, _, _, _, _ in
                unexpected("identityCreateFromPool")
            },
            abandonIdentityDebit: { _, _, _, _, _ in unexpected("abandonIdentityDebit") }
        )
        var admitted: [String] = []
        manager.nativeOpAdmissionObserver = { admitted.append($0) }
        let resolver = MnemonicResolver()
        let wid = Data(repeating: 0x5A, count: 32)
        let cid = Data(repeating: 6, count: 32)

        try await manager.shieldedTokenPurchaseFromPool(
            walletId: wid, resolver: resolver, contractId: cid, tokenPosition: 0, tokenCount: 1,
            totalAgreedPrice: 1)
        XCTAssertEqual(log.take(), ["no slot"])
        let evidence = try await manager.shieldedTokenPurchaseFromPoolWithWaitResult(
            walletId: wid, resolver: resolver, contractId: cid, tokenPosition: 0, tokenCount: 1,
            totalAgreedPrice: 1)
        XCTAssertEqual(log.take(), ["slot"])
        XCTAssertEqual(evidence, .failure(.notWritten))
        XCTAssertEqual(admitted, ["shieldedTokenPurchaseFromPool", "shieldedTokenPurchaseFromPool"])
        XCTAssertFalse(manager.hasAdmittedNativeOp)
        await manager.shutdown()
    }
}
