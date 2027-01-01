import DashSDKFFI
import Foundation
import XCTest
@testable import SwiftDashSDK

/// The arguments every shielded write below is called with: valid for Swift's
/// own checks, so each call reaches its export.
@MainActor
private struct ShieldedWriteArguments {
    let resolver = MnemonicResolver()
    let signer: KeychainSigner
    let storage = NoMnemonicStorage()
    let walletId = Data(repeating: 0x5A, count: 32)
    let id32 = Data(repeating: 2, count: 32)
    let raw43 = Data(repeating: 3, count: 43)
    let pubkey = ManagedPlatformWallet.IdentityPubkey(
        keyId: 0, keyType: .ecdsaSecp256k1, purpose: .authentication,
        securityLevel: .master, pubkeyBytes: Data(repeating: 2, count: 33))
    let fallback = Data([0]) + Data(repeating: 4, count: 20)
    let recipient = ShieldedTipRecipient(
        identityId: Data(repeating: 6, count: 32), address: Data(repeating: 7, count: 43))

    init() throws {
        signer = KeychainSigner(modelContainer: try DashModelContainer.createInMemory(), network: .testnet)
    }

    func plan(_ kind: ShieldedSpendKind) -> ShieldedSpendPlan {
        ShieldedSpendPlan(
            kind: kind, coreFeePerByte: kind == .withdrawal ? 1 : 0, amount: 1,
            recipientAmount: 1, fee: 2, totalInput: 3, totalDebited: 3, noteCount: 1,
            digest: Data(repeating: 9, count: 32), nullifiers: [Data(repeating: 1, count: 32)])
    }
}

/// A storage whose mnemonic reads fail without reaching the Keychain. No call
/// here gets as far as reading one.
private final class NoMnemonicStorage: WalletStorage, @unchecked Sendable {
    override func retrieveMnemonicUTF8Bytes(for walletId: Data) throws -> Data {
        throw WalletStorageError.mnemonicNotFound
    }

    override func retrievePassphraseUTF8Bytes(for walletId: Data) throws -> Data? { nil }
}

/// One shielded write in both its forms: the export it reaches, the
/// operation it is admitted under, and the plain and `...WithWaitResult`
/// calls. `withEvidence` returns what the twin handed back as evidence.
private struct ShieldedWritePair {
    let name: String
    let native: String
    let operation: String
    let plain: @MainActor (PlatformWalletManager) async throws -> Void
    let withEvidence: @MainActor (PlatformWalletManager) async throws
        -> Result<WalletWriteEvidence, WalletWriteEvidenceError>
}

/// Every shielded write with a `...WithWaitResult` form, 21 exports over 19
/// Swift methods (some methods pick one of two exports): the ones that take a
/// plan, the fee-limited shields and every export of a shield, spend or tip.
@MainActor
private func everyShieldedWritePair(_ a: ShieldedWriteArguments) -> [ShieldedWritePair] {
    let wid = a.walletId
    return [
        ShieldedWritePair(
            name: "shieldedTransfer", native: "transfer", operation: "shieldedTransfer",
            plain: {
                try await $0.shieldedTransfer(
                    walletId: wid, resolver: a.resolver, recipientRaw43: a.raw43, amount: 1, memo: "hi")
            },
            withEvidence: {
                try await $0.shieldedTransferWithWaitResult(
                    walletId: wid, resolver: a.resolver, recipientRaw43: a.raw43, amount: 1, memo: "hi")
            }),
        ShieldedWritePair(
            name: "shieldedTransfer(plan:)", native: "transferWithPlan", operation: "shieldedTransfer",
            plain: {
                try await $0.shieldedTransfer(
                    walletId: wid, resolver: a.resolver, recipientRaw43: a.raw43, amount: 1,
                    plan: a.plan(.transfer))
            },
            withEvidence: {
                try await $0.shieldedTransferWithWaitResult(
                    walletId: wid, resolver: a.resolver, recipientRaw43: a.raw43, amount: 1,
                    plan: a.plan(.transfer))
            }),
        ShieldedWritePair(
            name: "shieldedUnshield", native: "unshield", operation: "shieldedUnshield",
            plain: {
                try await $0.shieldedUnshield(
                    walletId: wid, resolver: a.resolver, toPlatformAddress: "tdash1test", amount: 1)
            },
            withEvidence: {
                try await $0.shieldedUnshieldWithWaitResult(
                    walletId: wid, resolver: a.resolver, toPlatformAddress: "tdash1test", amount: 1)
            }),
        ShieldedWritePair(
            name: "shieldedUnshield(plan:)", native: "unshieldWithPlan", operation: "shieldedUnshield",
            plain: {
                try await $0.shieldedUnshield(
                    walletId: wid, resolver: a.resolver, toPlatformAddress: "tdash1test", amount: 1,
                    plan: a.plan(.unshield))
            },
            withEvidence: {
                try await $0.shieldedUnshieldWithWaitResult(
                    walletId: wid, resolver: a.resolver, toPlatformAddress: "tdash1test", amount: 1,
                    plan: a.plan(.unshield))
            }),
        ShieldedWritePair(
            name: "shieldedWithdraw", native: "withdraw", operation: "shieldedWithdraw",
            plain: {
                try await $0.shieldedWithdraw(
                    walletId: wid, resolver: a.resolver, toCoreAddress: "yTestAddress", amount: 1)
            },
            withEvidence: {
                try await $0.shieldedWithdrawWithWaitResult(
                    walletId: wid, resolver: a.resolver, toCoreAddress: "yTestAddress", amount: 1)
            }),
        ShieldedWritePair(
            name: "shieldedWithdraw(plan:)", native: "withdrawWithPlan", operation: "shieldedWithdraw",
            plain: {
                try await $0.shieldedWithdraw(
                    walletId: wid, resolver: a.resolver, toCoreAddress: "yTestAddress", amount: 1,
                    coreFeePerByte: 1, plan: a.plan(.withdrawal))
            },
            withEvidence: {
                try await $0.shieldedWithdrawWithWaitResult(
                    walletId: wid, resolver: a.resolver, toCoreAddress: "yTestAddress", amount: 1,
                    coreFeePerByte: 1, plan: a.plan(.withdrawal))
            }),
        ShieldedWritePair(
            name: "shieldedIdentityTopUpFromPool", native: "identityTopUpFromPool",
            operation: "shieldedIdentityTopUpFromPool",
            plain: {
                try await $0.shieldedIdentityTopUpFromPool(
                    walletId: wid, resolver: a.resolver, identityId: a.id32, amount: 1)
            },
            withEvidence: {
                try await $0.shieldedIdentityTopUpFromPoolWithWaitResult(
                    walletId: wid, resolver: a.resolver, identityId: a.id32, amount: 1)
            }),
        ShieldedWritePair(
            name: "shieldedIdentityTopUpFromPool(plan:)", native: "identityTopUpFromPoolWithPlan",
            operation: "shieldedIdentityTopUpFromPool",
            plain: {
                try await $0.shieldedIdentityTopUpFromPool(
                    walletId: wid, resolver: a.resolver, identityId: a.id32, amount: 1,
                    plan: a.plan(.identityTopUp))
            },
            withEvidence: {
                try await $0.shieldedIdentityTopUpFromPoolWithWaitResult(
                    walletId: wid, resolver: a.resolver, identityId: a.id32, amount: 1,
                    plan: a.plan(.identityTopUp))
            }),
        ShieldedWritePair(
            name: "shieldedIdentityCreateFromPool", native: "identityCreateFromPool",
            operation: "shieldedIdentityCreateFromPool",
            plain: {
                _ = try await $0.shieldedIdentityCreateFromPool(
                    walletId: wid, resolver: a.resolver, identityIndex: 0, identityPubkeys: [a.pubkey],
                    denomination: 1, sendToAddressOnCreationFailure: a.fallback,
                    identitySigner: a.signer)
            },
            withEvidence: {
                try await $0.shieldedIdentityCreateFromPoolWithWaitResult(
                    walletId: wid, resolver: a.resolver, identityIndex: 0, identityPubkeys: [a.pubkey],
                    denomination: 1, sendToAddressOnCreationFailure: a.fallback,
                    identitySigner: a.signer
                ).evidence
            }),
        ShieldedWritePair(
            name: "shieldedShield", native: "shield", operation: "shieldedShield",
            plain: { try await $0.shieldedShield(walletId: wid, amount: 1, addressSigner: a.signer) },
            withEvidence: {
                try await $0.shieldedShieldWithWaitResult(walletId: wid, amount: 1, addressSigner: a.signer)
            }),
        ShieldedWritePair(
            name: "shieldedShield(maxFeeCredits:)", native: "shieldWithinFeeLimit",
            operation: "shieldedShield",
            plain: {
                try await $0.shieldedShield(
                    walletId: wid, amount: 1, maxFeeCredits: 2, addressSigner: a.signer)
            },
            withEvidence: {
                try await $0.shieldedShieldWithWaitResult(
                    walletId: wid, amount: 1, maxFeeCredits: 2, addressSigner: a.signer)
            }),
        ShieldedWritePair(
            name: "shieldedShieldWithP2pqkh", native: "shieldWithP2pqkh",
            operation: "shieldedShieldWithP2pqkh",
            plain: {
                try await $0.shieldedShieldWithP2pqkh(
                    walletId: wid, amount: 1, addressSigner: a.signer, storage: a.storage)
            },
            withEvidence: {
                try await $0.shieldedShieldWithP2pqkhWithWaitResult(
                    walletId: wid, amount: 1, addressSigner: a.signer, storage: a.storage)
            }),
        ShieldedWritePair(
            name: "shieldedShieldWithP2pqkh(maxFeeCredits:)", native: "shieldWithP2pqkhWithinFeeLimit",
            operation: "shieldedShieldWithP2pqkh",
            plain: {
                try await $0.shieldedShieldWithP2pqkh(
                    walletId: wid, amount: 1, maxFeeCredits: 2, addressSigner: a.signer,
                    storage: a.storage)
            },
            withEvidence: {
                try await $0.shieldedShieldWithP2pqkhWithWaitResult(
                    walletId: wid, amount: 1, maxFeeCredits: 2, addressSigner: a.signer,
                    storage: a.storage)
            }),
        ShieldedWritePair(
            name: "shieldedShieldToRecipient", native: "shieldToRecipient",
            operation: "shieldedShieldToRecipient",
            plain: {
                try await $0.shieldedShieldToRecipient(
                    walletId: wid, recipientRaw43: a.raw43, amount: 1, memo: "hi", addressSigner: a.signer)
            },
            withEvidence: {
                try await $0.shieldedShieldToRecipientWithWaitResult(
                    walletId: wid, recipientRaw43: a.raw43, amount: 1, memo: "hi", addressSigner: a.signer)
            }),
        ShieldedWritePair(
            name: "shieldedShieldToRecipient(maxFeeCredits:)", native: "shieldToRecipientWithinFeeLimit",
            operation: "shieldedShieldToRecipient",
            plain: {
                try await $0.shieldedShieldToRecipient(
                    walletId: wid, recipientRaw43: a.raw43, amount: 1, maxFeeCredits: 2,
                    addressSigner: a.signer)
            },
            withEvidence: {
                try await $0.shieldedShieldToRecipientWithWaitResult(
                    walletId: wid, recipientRaw43: a.raw43, amount: 1, maxFeeCredits: 2,
                    addressSigner: a.signer)
            }),
        ShieldedWritePair(
            name: "shieldedShieldToRecipientWithP2pqkh", native: "shieldToRecipientWithP2pqkh",
            operation: "shieldedShieldToRecipientWithP2pqkh",
            plain: {
                try await $0.shieldedShieldToRecipientWithP2pqkh(
                    walletId: wid, recipientRaw43: a.raw43, amount: 1, addressSigner: a.signer,
                    storage: a.storage)
            },
            withEvidence: {
                try await $0.shieldedShieldToRecipientWithP2pqkhWithWaitResult(
                    walletId: wid, recipientRaw43: a.raw43, amount: 1, addressSigner: a.signer,
                    storage: a.storage)
            }),
        ShieldedWritePair(
            name: "shieldedShieldToRecipientWithP2pqkh(maxFeeCredits:)",
            native: "shieldToRecipientWithP2pqkhWithinFeeLimit",
            operation: "shieldedShieldToRecipientWithP2pqkh",
            plain: {
                try await $0.shieldedShieldToRecipientWithP2pqkh(
                    walletId: wid, recipientRaw43: a.raw43, amount: 1, maxFeeCredits: 2,
                    addressSigner: a.signer, storage: a.storage)
            },
            withEvidence: {
                try await $0.shieldedShieldToRecipientWithP2pqkhWithWaitResult(
                    walletId: wid, recipientRaw43: a.raw43, amount: 1, maxFeeCredits: 2,
                    addressSigner: a.signer, storage: a.storage)
            }),
        ShieldedWritePair(
            name: "shieldedShieldFromIdentity", native: "shieldFromIdentity",
            operation: "shieldedShieldFromIdentity",
            plain: {
                _ = try await $0.shieldedShieldFromIdentity(
                    walletId: wid, identityId: a.id32, amount: 1, identitySigner: a.signer)
            },
            withEvidence: {
                try await $0.shieldedShieldFromIdentityWithWaitResult(
                    walletId: wid, identityId: a.id32, amount: 1, identitySigner: a.signer
                ).evidence
            }),
        ShieldedWritePair(
            name: "shieldedShieldFromIdentityToRecipient", native: "shieldFromIdentityToRecipient",
            operation: "shieldedShieldFromIdentityToRecipient",
            plain: {
                _ = try await $0.shieldedShieldFromIdentityToRecipient(
                    walletId: wid, identityId: a.id32, recipientRaw43: a.raw43, amount: 1, memo: "hi",
                    identitySigner: a.signer)
            },
            withEvidence: {
                try await $0.shieldedShieldFromIdentityToRecipientWithWaitResult(
                    walletId: wid, identityId: a.id32, recipientRaw43: a.raw43, amount: 1, memo: "hi",
                    identitySigner: a.signer
                ).evidence
            }),
        ShieldedWritePair(
            name: "sendShieldedTip", native: "sendTip", operation: "sendShieldedTip",
            plain: {
                try await $0.sendShieldedTip(
                    walletId: wid, source: .account(0), username: "alice",
                    expectedRecipient: a.recipient, amount: 1, memo: "hi", resolver: a.resolver)
            },
            withEvidence: {
                try await $0.sendShieldedTipWithWaitResult(
                    walletId: wid, source: .account(0), username: "alice",
                    expectedRecipient: a.recipient, amount: 1, memo: "hi", resolver: a.resolver)
            }),
        ShieldedWritePair(
            name: "sendShieldedTip(plan:)", native: "sendTipWithPlan", operation: "sendShieldedTip",
            plain: {
                try await $0.sendShieldedTip(
                    walletId: wid, source: .account(0), username: "alice",
                    expectedRecipient: a.recipient, amount: 1, resolver: a.resolver,
                    plan: a.plan(.transfer))
            },
            withEvidence: {
                try await $0.sendShieldedTipWithWaitResult(
                    walletId: wid, source: .account(0), username: "alice",
                    expectedRecipient: a.recipient, amount: 1, resolver: a.resolver,
                    plan: a.plan(.transfer))
            }),
    ]
}

private let noopTeardownCalls: PlatformWalletNativeTeardownCalls = {
    let ok: PlatformWalletNativeTeardownCalls.Call = { _ in
        PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
    }
    return PlatformWalletNativeTeardownCalls(
        spvStop: ok, platformAddressSyncStop: ok, shieldedSyncStop: ok,
        dashPaySyncStop: ok, dpnsSyncStop: ok, destroy: ok)
}()

/// The shielded spends, shields and tips and their `...WithWaitResult` forms
/// share one body, which calls the write's `_with_wait_result` export through
/// the manager's seams (`nativeShieldedSpendCalls`, `nativeShieldedTipCalls`,
/// `nativeShieldFromIdentityToRecipientCall`). Here the seams record whether
/// they were handed an evidence slot: the plain form hands its export none,
/// the twin one, and both are admitted under the plain form's operation name.
/// The fakes write no evidence, so the twin returns its value with
/// `.notWritten`, never an error. How the body reads evidence that was written
/// is `WalletWriteEvidenceTests`.
@MainActor
final class WalletWriteEvidenceShieldedSlotTests: XCTestCase {
    /// Which export was entered, and whether it was handed a slot.
    private final class SlotLog: @unchecked Sendable {
        private let lock = NSLock()
        private var entries: [String] = []

        func enter(_ name: String, _ slot: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?)
            -> PlatformWalletFFIResult {
            lock.withLock { entries.append(slot == nil ? name : "\(name)+slot") }
            return PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }

        func unexpected(_ name: String) -> PlatformWalletFFIResult {
            XCTFail("\(name) is not a write of this test")
            return PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_UNKNOWN, message: nil)
        }

        func take() -> [String] {
            lock.withLock {
                defer { entries = [] }
                return entries
            }
        }
    }

    private nonisolated static func spendCalls(_ log: SlotLog) -> PlatformWalletNativeShieldedSpendCalls {
        PlatformWalletNativeShieldedSpendCalls(
            planSpend: { _, _, _, _, _, _, _, _ in log.unexpected("planSpend") },
            planWithdrawal: { _, _, _, _, _, _, _, _ in log.unexpected("planWithdrawal") },
            transfer: { _, _, _, _, _, _, _, slot in log.enter("transfer", slot) },
            transferWithPlan: { _, _, _, _, _, _, _, _, slot in log.enter("transferWithPlan", slot) },
            shield: { _, _, _, _, _, _, slot in log.enter("shield", slot) },
            shieldFromIdentity: { _, _, _, _, _, _, newBalance, slot in
                newBalance?.pointee = 7
                return log.enter("shieldFromIdentity", slot)
            },
            shieldToRecipient: { _, _, _, _, _, _, _, _, slot in log.enter("shieldToRecipient", slot) },
            shieldWithP2pqkh: { _, _, _, _, _, _, _, slot in log.enter("shieldWithP2pqkh", slot) },
            shieldToRecipientWithP2pqkh: { _, _, _, _, _, _, _, _, _, slot in
                log.enter("shieldToRecipientWithP2pqkh", slot)
            },
            shieldWithinFeeLimit: { _, _, _, _, _, _, _, slot in log.enter("shieldWithinFeeLimit", slot) },
            shieldToRecipientWithinFeeLimit: { _, _, _, _, _, _, _, _, _, slot in
                log.enter("shieldToRecipientWithinFeeLimit", slot)
            },
            shieldWithP2pqkhWithinFeeLimit: { _, _, _, _, _, _, _, _, slot in
                log.enter("shieldWithP2pqkhWithinFeeLimit", slot)
            },
            shieldToRecipientWithP2pqkhWithinFeeLimit: { _, _, _, _, _, _, _, _, _, _, slot in
                log.enter("shieldToRecipientWithP2pqkhWithinFeeLimit", slot)
            },
            unshield: { _, _, _, _, _, _, slot in log.enter("unshield", slot) },
            unshieldWithPlan: { _, _, _, _, _, _, _, slot in log.enter("unshieldWithPlan", slot) },
            identityTopUpFromPool: { _, _, _, _, _, _, slot in log.enter("identityTopUpFromPool", slot) },
            identityTopUpFromPoolWithPlan: { _, _, _, _, _, _, _, slot in
                log.enter("identityTopUpFromPoolWithPlan", slot)
            },
            tokenPurchaseFromPool: { _, _, _, _, _, _, _, _, _ in log.unexpected("tokenPurchaseFromPool") },
            withdraw: { _, _, _, _, _, _, _, slot in log.enter("withdraw", slot) },
            withdrawWithPlan: { _, _, _, _, _, _, _, _, slot in log.enter("withdrawWithPlan", slot) },
            identityCreateFromPool: { _, _, _, _, _, _, _, _, _, _, _, outIdentityId, slot in
                if let outIdentityId {
                    UnsafeMutableRawBufferPointer(start: outIdentityId, count: 32)
                        .copyBytes(from: Array(repeating: UInt8(9), count: 32))
                }
                return log.enter("identityCreateFromPool", slot)
            },
            abandonIdentityDebit: { _, _, _, _, _ in log.unexpected("abandonIdentityDebit") }
        )
    }

    private func manager(_ log: SlotLog) -> PlatformWalletManager {
        let manager = PlatformWalletManager.makeForTesting(handle: Handle.max - 4, calls: noopTeardownCalls)
        manager.nativeShieldedSpendCalls = Self.spendCalls(log)
        manager.nativeShieldedTipCalls = PlatformWalletNativeShieldedTipCalls(
            sendTip: { _, _, _, _, _, _, _, _, _, _, _, slot in log.enter("sendTip", slot) },
            sendTipWithPlan: { _, _, _, _, _, _, _, _, _, _, _, _, slot in log.enter("sendTipWithPlan", slot) })
        manager.nativeShieldFromIdentityToRecipientCall = { _, _, _, _, _, _, _, _, newBalance, slot in
            newBalance.pointee = 7
            return log.enter("shieldFromIdentityToRecipient", slot)
        }
        return manager
    }

    func testShouldHandASlotOnlyFromTheTwinAndAdmitBothFormsAlike() async throws {
        let arguments = try ShieldedWriteArguments()
        let pairs = everyShieldedWritePair(arguments)
        XCTAssertEqual(Set(pairs.map(\.native)).count, 21, "every bridged export is covered once")
        for pair in pairs {
            let log = SlotLog()
            let manager = manager(log)
            var admitted: [String] = []
            manager.nativeOpAdmissionObserver = { admitted.append($0) }

            try await pair.plain(manager)
            XCTAssertEqual(log.take(), [pair.native], "\(pair.name): the plain form hands no slot")
            let evidence = try await pair.withEvidence(manager)
            XCTAssertEqual(log.take(), ["\(pair.native)+slot"], "\(pair.name): the twin hands a slot")
            XCTAssertEqual(evidence, .failure(.notWritten), "\(pair.name): no evidence was written")
            XCTAssertEqual(admitted, [pair.operation, pair.operation], "\(pair.name) admission")
            XCTAssertFalse(manager.hasAdmittedNativeOp, "\(pair.name) left its admission held")
            await manager.shutdown()
        }
    }

    /// The twins that return a value return the plain form's.
    func testShouldReturnThePlainFormsValueBesideTheEvidence() async throws {
        let a = try ShieldedWriteArguments()
        let manager = manager(SlotLog())
        let shielded = try await manager.shieldedShieldFromIdentityWithWaitResult(
            walletId: a.walletId, identityId: a.id32, amount: 1, identitySigner: a.signer)
        XCTAssertEqual(shielded.value, 7)
        let toRecipient = try await manager.shieldedShieldFromIdentityToRecipientWithWaitResult(
            walletId: a.walletId, identityId: a.id32, recipientRaw43: a.raw43, amount: 1,
            identitySigner: a.signer)
        XCTAssertEqual(toRecipient.value, 7)
        let created = try await manager.shieldedIdentityCreateFromPoolWithWaitResult(
            walletId: a.walletId, resolver: a.resolver, identityIndex: 0, identityPubkeys: [a.pubkey],
            denomination: 1, sendToAddressOnCreationFailure: a.fallback, identitySigner: a.signer)
        XCTAssertEqual(created.value, Data(repeating: 9, count: 32))
        await manager.shutdown()
    }
}

/// Every shielded twin beside its plain form through the real export, with a
/// manager handle next to `Handle.max`, which Rust's own tests use as "no such
/// handle": the registry hands out small numbers, so the calls miss every
/// live manager another test holds. Rust refuses the handle before anything is
/// reserved, proved, signed or sent, and both forms fail with the same error.
@MainActor
final class WalletWriteEvidenceShieldedParityTests: XCTestCase {
    private func refusal(_ write: () async throws -> Void) async -> String {
        do {
            try await write()
            return "succeeded"
        } catch {
            return String(describing: error)
        }
    }

    func testShouldFailAlikeInBothFormsOfEveryShieldedWrite() async throws {
        let arguments = try ShieldedWriteArguments()
        let handle = Handle.max - 3
        let manager = PlatformWalletManager.makeForTesting(handle: handle, calls: noopTeardownCalls)
        // Rust's registry, not a Swift guard: no Swift check names the handle.
        let registryRefusal = "invalidHandle(\"invalid manager handle: \(handle)\", payment: nil)"
        for pair in everyShieldedWritePair(arguments) {
            let plain = await refusal { try await pair.plain(manager) }
            let withEvidence = await refusal { _ = try await pair.withEvidence(manager) }
            XCTAssertEqual(plain, registryRefusal, "\(pair.name) did not reach the handle registry")
            XCTAssertEqual(plain, withEvidence, pair.name)
        }
        await manager.shutdown()
    }
}
