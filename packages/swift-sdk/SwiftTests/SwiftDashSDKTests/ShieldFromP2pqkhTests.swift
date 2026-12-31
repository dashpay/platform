import DashSDKFFI
import SwiftData
import XCTest
@testable import SwiftDashSDK

/// `shieldedShieldWithP2pqkh`, `shieldedShieldToRecipientWithP2pqkh` and
/// `shieldedShieldPreflightWithP2pqkh`. Which addresses a shield spends, what
/// it keeps for the fee and when the mnemonic is read is tested in Rust
/// (`shield_from_p2pqkh/tests.rs`, `shield_p2pqkh_tests.rs`); here it is that
/// Swift hands the values, a fee limit included, and the errors over as they
/// are.
@MainActor
final class ShieldFromP2pqkhTests: XCTestCase {
    private static let walletId = Data(repeating: 1, count: 32)
    private static let recipient = Data((0..<43).map { UInt8($0) })

    /// Answers with one mnemonic and counts how often it is asked.
    private final class CountingWalletStorage: WalletStorage, @unchecked Sendable {
        private let mnemonic: String
        private let lock = NSLock()
        private var count = 0

        var requests: Int { lock.withLock { count } }

        init(mnemonic: String) {
            self.mnemonic = mnemonic
            super.init()
        }

        override func retrieveMnemonicUTF8Bytes(for walletId: Data) throws -> Data {
            lock.withLock { count += 1 }
            return Data(mnemonic.utf8)
        }

        // The base read would go to the Keychain.
        override func retrievePassphraseUTF8Bytes(for walletId: Data) throws -> Data? { nil }
    }

    /// What one of the two exports was called with.
    private struct NativeCall: Equatable {
        let export: String
        let handle: Handle
        let walletId: Data?
        let shieldedAccount: UInt32
        let paymentAccount: UInt32
        let recipient: Data?
        let amount: UInt64
        let memo: String?
        var maxFeeCredits: UInt64? = nil
        let hasSigner: Bool
        let hasResolver: Bool
    }

    /// Records the calls the exports receive and answers each with `code`.
    private final class NativeLog: @unchecked Sendable {
        private let lock = NSLock()
        private var seen: [NativeCall] = []
        let code: PlatformWalletFFIResultCode

        init(code: PlatformWalletFFIResultCode = PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS) {
            self.code = code
        }

        var calls: [NativeCall] { lock.withLock { seen } }

        func record(_ call: NativeCall) -> PlatformWalletFFIResult {
            lock.withLock { seen.append(call) }
            return PlatformWalletFFIResult(code: code, message: nil)
        }
    }

    /// A table in which only the shields from Platform addresses answer: any
    /// other is a wrapper reaching the wrong export, and fails the test.
    private nonisolated static func calls(_ log: NativeLog) -> PlatformWalletNativeShieldedSpendCalls {
        @Sendable func unexpected(_ name: String) -> PlatformWalletFFIResult {
            XCTFail("\(name) must not be called")
            return PlatformWalletFFIResult(
                code: PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_WALLET_OPERATION, message: nil)
        }
        return PlatformWalletNativeShieldedSpendCalls(
            planSpend: { _, _, _, _, _, _, _, _ in unexpected("planSpend") },
            planWithdrawal: { _, _, _, _, _, _, _, _ in unexpected("planWithdrawal") },
            transfer: { _, _, _, _, _, _, _, _ in unexpected("transfer") },
            transferWithPlan: { _, _, _, _, _, _, _, _, _ in unexpected("transferWithPlan") },
            shield: { handle, walletId, shielded, payment, amount, signer, _ in
                log.record(
                    NativeCall(
                        export: "shield", handle: handle,
                        walletId: walletId.map { Data(bytes: $0, count: 32) },
                        shieldedAccount: shielded, paymentAccount: payment, recipient: nil,
                        amount: amount, memo: nil, hasSigner: signer != nil,
                        hasResolver: false))
            },
            shieldFromIdentity: { _, _, _, _, _, _, _, _ in unexpected("shieldFromIdentity") },
            shieldToRecipient: {
                handle, walletId, shielded, payment, recipient, amount, memo, signer, _ in
                log.record(
                    NativeCall(
                        export: "shieldToRecipient", handle: handle,
                        walletId: walletId.map { Data(bytes: $0, count: 32) },
                        shieldedAccount: shielded, paymentAccount: payment,
                        recipient: recipient.map { Data(bytes: $0, count: 43) },
                        amount: amount, memo: memo.map { String(cString: $0) },
                        hasSigner: signer != nil, hasResolver: false))
            },
            shieldWithP2pqkh: { handle, walletId, shielded, payment, amount, signer, resolver, _ in
                log.record(
                    NativeCall(
                        export: "shieldWithP2pqkh", handle: handle,
                        walletId: walletId.map { Data(bytes: $0, count: 32) },
                        shieldedAccount: shielded, paymentAccount: payment, recipient: nil,
                        amount: amount, memo: nil, hasSigner: signer != nil,
                        hasResolver: resolver != nil))
            },
            shieldToRecipientWithP2pqkh: {
                handle, walletId, shielded, payment, recipient, amount, memo, signer, resolver, _ in
                log.record(
                    NativeCall(
                        export: "shieldToRecipientWithP2pqkh", handle: handle,
                        walletId: walletId.map { Data(bytes: $0, count: 32) },
                        shieldedAccount: shielded, paymentAccount: payment,
                        recipient: recipient.map { Data(bytes: $0, count: 43) },
                        amount: amount, memo: memo.map { String(cString: $0) },
                        hasSigner: signer != nil, hasResolver: resolver != nil))
            },
            shieldWithinFeeLimit: { handle, walletId, shielded, payment, amount, maxFee, signer, _ in
                log.record(
                    NativeCall(
                        export: "shieldWithinFeeLimit", handle: handle,
                        walletId: walletId.map { Data(bytes: $0, count: 32) },
                        shieldedAccount: shielded, paymentAccount: payment, recipient: nil,
                        amount: amount, memo: nil, maxFeeCredits: maxFee,
                        hasSigner: signer != nil, hasResolver: false))
            },
            shieldToRecipientWithinFeeLimit: {
                handle, walletId, shielded, payment, recipient, amount, memo, maxFee, signer, _ in
                log.record(
                    NativeCall(
                        export: "shieldToRecipientWithinFeeLimit", handle: handle,
                        walletId: walletId.map { Data(bytes: $0, count: 32) },
                        shieldedAccount: shielded, paymentAccount: payment,
                        recipient: recipient.map { Data(bytes: $0, count: 43) },
                        amount: amount, memo: memo.map { String(cString: $0) },
                        maxFeeCredits: maxFee, hasSigner: signer != nil, hasResolver: false))
            },
            shieldWithP2pqkhWithinFeeLimit: {
                handle, walletId, shielded, payment, amount, maxFee, signer, resolver, _ in
                log.record(
                    NativeCall(
                        export: "shieldWithP2pqkhWithinFeeLimit", handle: handle,
                        walletId: walletId.map { Data(bytes: $0, count: 32) },
                        shieldedAccount: shielded, paymentAccount: payment, recipient: nil,
                        amount: amount, memo: nil, maxFeeCredits: maxFee,
                        hasSigner: signer != nil, hasResolver: resolver != nil))
            },
            shieldToRecipientWithP2pqkhWithinFeeLimit: {
                handle, walletId, shielded, payment, recipient, amount, memo, maxFee, signer,
                resolver, _ in
                log.record(
                    NativeCall(
                        export: "shieldToRecipientWithP2pqkhWithinFeeLimit", handle: handle,
                        walletId: walletId.map { Data(bytes: $0, count: 32) },
                        shieldedAccount: shielded, paymentAccount: payment,
                        recipient: recipient.map { Data(bytes: $0, count: 43) },
                        amount: amount, memo: memo.map { String(cString: $0) },
                        maxFeeCredits: maxFee, hasSigner: signer != nil,
                        hasResolver: resolver != nil))
            },
            unshield: { _, _, _, _, _, _, _ in unexpected("unshield") },
            unshieldWithPlan: { _, _, _, _, _, _, _, _ in unexpected("unshieldWithPlan") },
            identityTopUpFromPool: { _, _, _, _, _, _, _ in unexpected("identityTopUpFromPool") },
            identityTopUpFromPoolWithPlan: { _, _, _, _, _, _, _, _ in
                unexpected("identityTopUpFromPoolWithPlan")
            },
            tokenPurchaseFromPool: { _, _, _, _, _, _, _, _, _ in unexpected("tokenPurchaseFromPool") },
            withdraw: { _, _, _, _, _, _, _, _ in unexpected("withdraw") },
            withdrawWithPlan: { _, _, _, _, _, _, _, _, _ in unexpected("withdrawWithPlan") },
            identityCreateFromPool: { _, _, _, _, _, _, _, _, _, _, _, _, _ in
                unexpected("identityCreateFromPool")
            },
            abandonIdentityDebit: { _, _, _, _, _ in unexpected("abandonIdentityDebit") })
    }

    /// A manager over a handle Rust does not know, whose two exports answer
    /// through `log`.
    private func manager(handle: Handle, log: NativeLog) -> PlatformWalletManager {
        let ok: PlatformWalletNativeTeardownCalls.Call = { _ in
            PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }
        let manager = PlatformWalletManager.makeForTesting(
            handle: handle,
            calls: PlatformWalletNativeTeardownCalls(
                spvStop: ok, platformAddressSyncStop: ok, shieldedSyncStop: ok,
                dashPaySyncStop: ok, dpnsSyncStop: ok, destroy: ok))
        manager.nativeShieldedSpendCalls = Self.calls(log)
        return manager
    }

    private func signer() throws -> KeychainSigner {
        KeychainSigner(modelContainer: try DashModelContainer.createInMemory(), network: .testnet)
    }

    private func assertThrows(
        _ call: () async throws -> Void,
        _ expected: (PlatformWalletError) -> Bool,
        line: UInt = #line
    ) async {
        do {
            try await call()
            XCTFail("expected an error", line: line)
        } catch let error as PlatformWalletError {
            XCTAssertTrue(expected(error), "\(error)", line: line)
        } catch {
            XCTFail("expected a PlatformWalletError, got \(error)", line: line)
        }
    }

    private func isInvalidParameter(_ error: PlatformWalletError) -> Bool {
        if case .invalidParameter = error { return true }
        return false
    }

    func testShouldHandEveryArgumentToTheExportThatTakesTheResolver() async throws {
        let log = NativeLog()
        let manager = manager(handle: 0x5C01, log: log)
        let signer = try signer()
        let storage = CountingWalletStorage(mnemonic: "unused")

        try await manager.shieldedShieldWithP2pqkh(
            walletId: Self.walletId, shieldedAccount: 3, paymentAccount: 4, amount: 5,
            addressSigner: signer, storage: storage)
        for memo in ["hi", "", nil] {
            try await manager.shieldedShieldToRecipientWithP2pqkh(
                walletId: Self.walletId, shieldedAccount: 6, paymentAccount: 7,
                recipientRaw43: Self.recipient, amount: 8, memo: memo, addressSigner: signer,
                storage: storage)
        }

        let toRecipient: (String?) -> NativeCall = { memo in
            NativeCall(
                export: "shieldToRecipientWithP2pqkh", handle: 0x5C01, walletId: Self.walletId,
                shieldedAccount: 6, paymentAccount: 7, recipient: Self.recipient, amount: 8,
                memo: memo, hasSigner: true, hasResolver: true)
        }
        XCTAssertEqual(
            log.calls,
            [
                NativeCall(
                    export: "shieldWithP2pqkh", handle: 0x5C01, walletId: Self.walletId,
                    shieldedAccount: 3, paymentAccount: 4, recipient: nil, amount: 5, memo: nil,
                    hasSigner: true, hasResolver: true),
                toRecipient("hi"),
                // No memo crosses as a null pointer, an empty one too.
                toRecipient(nil),
                toRecipient(nil),
            ])
        // Swift reads no mnemonic itself: Rust asks for it when it needs it.
        XCTAssertEqual(storage.requests, 0)
        await manager.shutdown()
    }

    func testShouldRefuseMalformedArgumentsBeforeAnyNativeCall() async throws {
        let log = NativeLog()
        let manager = manager(handle: 0x5C02, log: log)
        let signer = try signer()
        let short = Data(repeating: 1, count: 31)

        await assertThrows(
            {
                try await manager.shieldedShieldWithP2pqkh(
                    walletId: short, amount: 1, addressSigner: signer)
            }, isInvalidParameter)
        await assertThrows(
            {
                try await manager.shieldedShieldToRecipientWithP2pqkh(
                    walletId: short, recipientRaw43: Self.recipient, amount: 1,
                    addressSigner: signer)
            }, isInvalidParameter)
        await assertThrows(
            {
                try await manager.shieldedShieldToRecipientWithP2pqkh(
                    walletId: Self.walletId, recipientRaw43: Self.recipient.dropLast(),
                    amount: 1, addressSigner: signer)
            }, isInvalidParameter)
        await assertThrows(
            {
                try await manager.shieldedShieldToRecipientWithP2pqkh(
                    walletId: Self.walletId, recipientRaw43: Self.recipient, amount: 1,
                    memo: "a\u{0}b", addressSigner: signer)
            }, isInvalidParameter)
        await assertThrows(
            {
                _ = try await manager.shieldedShieldPreflightWithP2pqkh(walletId: short)
            }, isInvalidParameter)

        XCTAssertEqual(log.calls, [])
        await manager.shutdown()
    }

    func testShouldThrowWhatRustRefusedTheShieldWith() async throws {
        let signer = try signer()
        let refusals: [(PlatformWalletFFIResultCode, (PlatformWalletError) -> Bool)] = [
            (
                PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_INSUFFICIENT_BALANCE,
                { if case .shieldedInsufficientBalance = $0 { return true } else { return false } }
            ),
            (
                PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_SHIELDED_SPEND_UNCONFIRMED,
                { if case .shieldedSpendUnconfirmed = $0 { return true } else { return false } }
            ),
            (
                PLATFORM_WALLET_FFI_RESULT_CODE_ERROR_WALLET_OPERATION,
                { if case .walletOperation = $0 { return true } else { return false } }
            ),
        ]
        for (index, (code, matches)) in refusals.enumerated() {
            let log = NativeLog(code: code)
            let manager = manager(handle: Handle(0x5C10 + index), log: log)
            await assertThrows(
                {
                    try await manager.shieldedShieldWithP2pqkh(
                        walletId: Self.walletId, amount: 1, addressSigner: signer)
                }, matches)
            await assertThrows(
                {
                    try await manager.shieldedShieldToRecipientWithP2pqkh(
                        walletId: Self.walletId, recipientRaw43: Self.recipient, amount: 1,
                        addressSigner: signer)
                }, matches)
            XCTAssertEqual(log.calls.count, 2)
            await manager.shutdown()
        }
    }

    func testShouldHandAFeeLimitToTheExportThatTakesOneAndNoneToTheOneThatDoesNot() async throws {
        let log = NativeLog()
        let manager = manager(handle: 0x5C03, log: log)
        let signer = try signer()
        let storage = CountingWalletStorage(mnemonic: "unused")

        for limit in [UInt64(9), 0, nil] {
            try await manager.shieldedShield(
                walletId: Self.walletId, shieldedAccount: 3, paymentAccount: 4, amount: 5,
                maxFeeCredits: limit, addressSigner: signer)
            try await manager.shieldedShieldToRecipient(
                walletId: Self.walletId, shieldedAccount: 3, paymentAccount: 4,
                recipientRaw43: Self.recipient, amount: 5, memo: "hi", maxFeeCredits: limit,
                addressSigner: signer)
            try await manager.shieldedShieldWithP2pqkh(
                walletId: Self.walletId, shieldedAccount: 3, paymentAccount: 4, amount: 5,
                maxFeeCredits: limit, addressSigner: signer, storage: storage)
            try await manager.shieldedShieldToRecipientWithP2pqkh(
                walletId: Self.walletId, shieldedAccount: 3, paymentAccount: 4,
                recipientRaw43: Self.recipient, amount: 5, memo: "hi", maxFeeCredits: limit,
                addressSigner: signer, storage: storage)
        }

        let expected: (UInt64?) -> [NativeCall] = { limit in
            let suffix = limit == nil ? "" : "WithinFeeLimit"
            let call: (String, Bool, Bool) -> NativeCall = { export, toRecipient, resolver in
                NativeCall(
                    export: export + suffix, handle: 0x5C03, walletId: Self.walletId,
                    shieldedAccount: 3, paymentAccount: 4,
                    recipient: toRecipient ? Self.recipient : nil, amount: 5,
                    memo: toRecipient ? "hi" : nil, maxFeeCredits: limit, hasSigner: true,
                    hasResolver: resolver)
            }
            return [
                call("shield", false, false),
                call("shieldToRecipient", true, false),
                call("shieldWithP2pqkh", false, true),
                call("shieldToRecipientWithP2pqkh", true, true),
            ]
        }
        // A limit of zero is a limit: only `nil` reaches the exports without one.
        XCTAssertEqual(log.calls, expected(9) + expected(0) + expected(nil))
        XCTAssertEqual(storage.requests, 0)
        await manager.shutdown()
    }

    /// A native wallet on a mock SDK holds no credits: Rust reports no
    /// capacity from either preflight, and refuses the shield without asking
    /// for the mnemonic, as no P2PQKH address has credits to spend.
    func testShouldLeaveTheMnemonicAloneWhenNoP2pqkhAddressHoldsCredits() async throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        let mnemonic = try Mnemonic.generate(wordCount: 12)
        let manager = PlatformWalletManager()
        try manager.configure(
            sdk: sdk, modelContainer: try DashModelContainer.createInMemory(),
            storesP2pqkhAddresses: true)
        let wallet = try await manager.createWallet(mnemonic: mnemonic, network: sdk.network)
        let walletId = wallet.walletId
        let signer = try signer()
        let storage = CountingWalletStorage(mnemonic: mnemonic)

        let counted = try await manager.shieldedShieldPreflightWithP2pqkh(walletId: walletId)
        let classical = try await manager.shieldedShieldPreflight(walletId: walletId)
        XCTAssertFalse(counted.canShield)
        XCTAssertEqual(counted.accountBalanceCredits, 0)
        XCTAssertEqual(counted.maxShieldableCredits, 0)
        XCTAssertNotNil(counted.reason)
        XCTAssertEqual(counted.canShield, classical.canShield)
        XCTAssertEqual(counted.feeReserveCredits, classical.feeReserveCredits)

        await assertThrows(
            {
                try await manager.shieldedShieldWithP2pqkh(
                    walletId: walletId, amount: 1, addressSigner: signer, storage: storage)
            }, { _ in true })
        await assertThrows(
            {
                try await manager.shieldedShieldToRecipientWithP2pqkh(
                    walletId: walletId, recipientRaw43: Self.recipient, amount: 1,
                    addressSigner: signer, storage: storage)
            }, { _ in true })
        XCTAssertEqual(storage.requests, 0)
        _ = await manager.shutdown()
    }
}
