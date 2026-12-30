import XCTest
import DashSDKFFI
@testable import SwiftDashSDK

/// The async calls of `ManagedPlatformAddressWallet` hold the native-operation
/// admission of the manager the wallet came from, so the manager's
/// `shutdown()` waits for a transfer or withdrawal still running, and refuses
/// a new one once it has begun. The asset-lock fundings, fresh or resumed, are
/// deliberately left out, as the manager leaves its own fresh funding out: a
/// lock can wait for its ChainLock with no deadline (#6003). Each
/// `...WithWaitResult` form is admitted, or left out, as its plain form is.
///
/// The address wallets here hold a null handle of their own: every native
/// call answers at once with an error, without the network and without
/// touching another test's registry entry, so only the admission is under
/// test. The managers carry a fake handle and injected teardown calls.
///
/// Every wait is bounded, so a leaked admission fails the test instead of
/// hanging it.
@MainActor
final class PlatformAddressWalletAdmissionTests: XCTestCase {
    private typealias Wallet = ManagedPlatformAddressWallet

    private static let finishTimeout: TimeInterval = 5

    private final class DestroyCounter: @unchecked Sendable {
        private let lock = NSLock()
        private var count = 0
        func destroy() { lock.withLock { count += 1 } }
        var value: Int { lock.withLock { count } }
    }

    /// Holds a native-call stand-in until `release()`. Idempotent, so a
    /// `defer` can also release it after a failed assertion.
    private final class Gate: @unchecked Sendable {
        private let semaphore = DispatchSemaphore(value: 0)
        private let lock = NSLock()
        private var released = false

        func wait() {
            XCTAssertEqual(semaphore.wait(timeout: .now() + 10), .success, "the gate was never released")
        }

        func release() {
            let first = lock.withLock { () -> Bool in
                defer { released = true }
                return !released
            }
            if first { semaphore.signal() }
        }
    }

    /// A storage whose mnemonic reads fail without reaching the Keychain.
    /// No call here gets as far as reading one.
    private final class NoMnemonicStorage: WalletStorage, @unchecked Sendable {
        override func retrieveMnemonicUTF8Bytes(for walletId: Data) throws -> Data {
            throw WalletStorageError.mnemonicNotFound
        }

        override func retrievePassphraseUTF8Bytes(for walletId: Data) throws -> Data? { nil }
    }

    private nonisolated static func makeTeardownCalls(
        _ counter: DestroyCounter
    ) -> PlatformWalletNativeTeardownCalls {
        let ok: PlatformWalletNativeTeardownCalls.Call = { _ in
            PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }
        return PlatformWalletNativeTeardownCalls(
            spvStop: ok, platformAddressSyncStop: ok, shieldedSyncStop: ok,
            dashPaySyncStop: ok, dpnsSyncStop: ok,
            destroy: { _ in
                counter.destroy()
                return PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
            })
    }

    private func makeManager(
        handle: Handle = 71, _ destroys: DestroyCounter = DestroyCounter()
    ) -> PlatformWalletManager {
        PlatformWalletManager.makeForTesting(handle: handle, calls: Self.makeTeardownCalls(destroys))
    }

    /// An address wallet of `manager` with a null handle of its own.
    private func addressWallet(of manager: PlatformWalletManager?) -> Wallet {
        Wallet(handle: NULL_HANDLE, manager: manager)
    }

    /// Polls `condition` until it holds or `timeout` passes.
    private func waitUntil(
        _ what: String, timeout: TimeInterval = finishTimeout,
        file: StaticString = #filePath, line: UInt = #line,
        _ condition: () -> Bool
    ) async -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition(), Date() < deadline {
            try? await Task.sleep(for: .milliseconds(10))
        }
        if !condition() {
            XCTFail("\(what) did not happen within \(timeout) s", file: file, line: line)
            return false
        }
        return true
    }

    private func isShutdownRefusal(_ error: Error, naming name: String) -> Bool {
        guard case .invalidHandle(let message, _) = error as? PlatformWalletError else { return false }
        return message.contains("manager shutdown is in progress; \(name) rejected")
    }

    /// One public async call with valid arguments, and the name it must be
    /// admitted under.
    private struct Call {
        let label: String
        let name: String
        let run: @MainActor (Wallet) async throws -> Void
    }

    private func admittedCalls() throws -> [Call] {
        let signer = KeychainSigner(modelContainer: try DashModelContainer.createInMemory(), network: .testnet)
        let storage = NoMnemonicStorage()
        let hash20 = Data(repeating: 1, count: 20)
        let p2pkh = PlatformAddressDestination(storageBytes: Data([0]) + hash20)
        let credit = PlatformAddressDestinationCredit(destination: p2pkh, credits: 1_000_000)
        let core = "yTestCoreAddress"
        let p2pqkh = Wallet.P2pqkhAddress(
            hash: Data(repeating: 9, count: 32),
            destination: PlatformAddressDestination(storageBytes: Data([2]) + Data(repeating: 9, count: 32)),
            bech32m: "tdash1q")
        return [
            Call(label: "transfer(outputs:)", name: "platformAddressTransfer") {
                _ = try await $0.transfer(
                    accountIndex: 0,
                    outputs: [Wallet.TransferOutput(addressType: 0, hash: hash20, credits: 1_000_000)],
                    signer: signer)
            },
            Call(label: "transferWithWaitResult(outputs:)", name: "platformAddressTransfer") {
                _ = try await $0.transferWithWaitResult(
                    accountIndex: 0,
                    outputs: [Wallet.TransferOutput(addressType: 0, hash: hash20, credits: 1_000_000)],
                    signer: signer)
            },
            Call(label: "transfer(destinations:)", name: "platformAddressTransfer") {
                _ = try await $0.transfer(accountIndex: 0, destinations: [credit], signer: signer)
            },
            Call(label: "transferWithWaitResult(destinations:)", name: "platformAddressTransfer") {
                _ = try await $0.transferWithWaitResult(
                    accountIndex: 0, destinations: [credit], signer: signer)
            },
            Call(label: "preflightWithdrawal", name: "platformAddressPreflightWithdrawal") {
                _ = try await $0.preflightWithdrawal(accountIndex: 0, coreFeePerByte: 1)
            },
            Call(label: "preflightWithdrawal(amountCredits:)", name: "platformAddressPreflightWithdrawal") {
                _ = try await $0.preflightWithdrawal(accountIndex: 0, amountCredits: 1_000_000, coreFeePerByte: 1)
            },
            Call(label: "withdraw", name: "platformAddressWithdraw") {
                _ = try await $0.withdraw(accountIndex: 0, coreAddress: core, coreFeePerByte: 1, signer: signer)
            },
            Call(label: "withdrawWithWaitResult", name: "platformAddressWithdraw") {
                _ = try await $0.withdrawWithWaitResult(
                    accountIndex: 0, coreAddress: core, coreFeePerByte: 1, signer: signer)
            },
            Call(label: "withdraw(amountCredits:)", name: "platformAddressWithdraw") {
                _ = try await $0.withdraw(
                    accountIndex: 0, coreAddress: core, amountCredits: 1_000_000, coreFeePerByte: 1,
                    signer: signer)
            },
            Call(label: "withdrawWithWaitResult(amountCredits:)", name: "platformAddressWithdraw") {
                _ = try await $0.withdrawWithWaitResult(
                    accountIndex: 0, coreAddress: core, amountCredits: 1_000_000, coreFeePerByte: 1,
                    signer: signer)
            },
            Call(label: "withdraw(inputs:)", name: "platformAddressWithdraw") {
                _ = try await $0.withdraw(
                    accountIndex: 0, coreAddress: core,
                    inputs: [Wallet.WithdrawalInput(addressType: 0, hash: hash20, credits: 1_000_000)],
                    coreFeePerByte: 1, signer: signer)
            },
            Call(label: "withdrawWithWaitResult(inputs:)", name: "platformAddressWithdraw") {
                _ = try await $0.withdrawWithWaitResult(
                    accountIndex: 0, coreAddress: core,
                    inputs: [Wallet.WithdrawalInput(addressType: 0, hash: hash20, credits: 1_000_000)],
                    coreFeePerByte: 1, signer: signer)
            },
            Call(label: "balanceHistory", name: "platformAddressBalanceHistory") {
                _ = try await $0.balanceHistory(includeCompacted: true, minProvedHeight: 0)
            },
            Call(label: "externalFundingIsUnpayable", name: "externalFundingIsUnpayable") {
                _ = try await $0.externalFundingIsUnpayable(
                    outPointTxid: Data(repeating: 4, count: 32), outPointVout: 0)
            },
            Call(label: "p2pqkhReceiveAddress", name: "p2pqkhReceiveAddress") {
                _ = try await $0.p2pqkhReceiveAddress()
            },
            Call(label: "p2pqkhAddressesToDerive", name: "p2pqkhAddressesToDerive") {
                _ = try await $0.p2pqkhAddressesToDerive()
            },
            Call(label: "deriveP2pqkhAddresses", name: "deriveP2pqkhAddresses") {
                _ = try await $0.deriveP2pqkhAddresses(storage: storage)
            },
            Call(label: "refreshP2pqkhAddresses", name: "refreshP2pqkhAddresses") {
                _ = try await $0.refreshP2pqkhAddresses([p2pqkh])
            },
            Call(label: "transferWithP2pqkh", name: "transferWithP2pqkh") {
                _ = try await $0.transferWithP2pqkh(
                    accountIndex: 0, destinations: [credit], signer: signer, storage: storage)
            },
            Call(label: "transferWithP2pqkhWithWaitResult", name: "transferWithP2pqkh") {
                _ = try await $0.transferWithP2pqkhWithWaitResult(
                    accountIndex: 0, destinations: [credit], signer: signer, storage: storage)
            },
            Call(label: "withdrawWithP2pqkh", name: "withdrawWithP2pqkh") {
                _ = try await $0.withdrawWithP2pqkh(
                    accountIndex: 0, coreAddress: core, coreFeePerByte: 1, signer: signer, storage: storage)
            },
            Call(label: "withdrawWithP2pqkhWithWaitResult", name: "withdrawWithP2pqkh") {
                _ = try await $0.withdrawWithP2pqkhWithWaitResult(
                    accountIndex: 0, coreAddress: core, coreFeePerByte: 1, signer: signer, storage: storage)
            },
            Call(label: "withdrawWithP2pqkh(inputs:)", name: "withdrawWithP2pqkh") {
                _ = try await $0.withdrawWithP2pqkh(
                    accountIndex: 0, coreAddress: core, inputs: [credit], coreFeePerByte: 1,
                    signer: signer, storage: storage)
            },
            Call(label: "withdrawWithP2pqkhWithWaitResult(inputs:)", name: "withdrawWithP2pqkh") {
                _ = try await $0.withdrawWithP2pqkhWithWaitResult(
                    accountIndex: 0, coreAddress: core, inputs: [credit], coreFeePerByte: 1,
                    signer: signer, storage: storage)
            },
            Call(label: "withdrawWithP2pqkh(amountCredits:)", name: "withdrawWithP2pqkh") {
                _ = try await $0.withdrawWithP2pqkh(
                    accountIndex: 0, coreAddress: core, amountCredits: 1_000_000, coreFeePerByte: 1,
                    signer: signer, storage: storage)
            },
            Call(label: "withdrawWithP2pqkhWithWaitResult(amountCredits:)", name: "withdrawWithP2pqkh") {
                _ = try await $0.withdrawWithP2pqkhWithWaitResult(
                    accountIndex: 0, coreAddress: core, amountCredits: 1_000_000, coreFeePerByte: 1,
                    signer: signer, storage: storage)
            },
            Call(label: "transferWithP2pqkh(maxFeeCredits:)", name: "transferWithP2pqkh") {
                _ = try await $0.transferWithP2pqkh(
                    accountIndex: 0, destinations: [credit], maxFeeCredits: 1_000, signer: signer,
                    storage: storage)
            },
            Call(label: "transferWithP2pqkhWithWaitResult(maxFeeCredits:)", name: "transferWithP2pqkh") {
                _ = try await $0.transferWithP2pqkhWithWaitResult(
                    accountIndex: 0, destinations: [credit], maxFeeCredits: 1_000, signer: signer,
                    storage: storage)
            },
            Call(label: "withdrawWithP2pqkh(maxFeeCredits:)", name: "withdrawWithP2pqkh") {
                _ = try await $0.withdrawWithP2pqkh(
                    accountIndex: 0, coreAddress: core, coreFeePerByte: 1, maxFeeCredits: 1_000,
                    signer: signer, storage: storage)
            },
            Call(label: "withdrawWithP2pqkh(amountCredits:maxFeeCredits:)", name: "withdrawWithP2pqkh") {
                _ = try await $0.withdrawWithP2pqkh(
                    accountIndex: 0, coreAddress: core, amountCredits: 1_000_000, coreFeePerByte: 1,
                    maxFeeCredits: 1_000, signer: signer, storage: storage)
            },
            Call(label: "withdrawWithP2pqkhWithWaitResult(maxFeeCredits:)", name: "withdrawWithP2pqkh") {
                _ = try await $0.withdrawWithP2pqkhWithWaitResult(
                    accountIndex: 0, coreAddress: core, coreFeePerByte: 1, maxFeeCredits: 1_000,
                    signer: signer, storage: storage)
            },
            Call(label: "withdrawWithP2pqkhWithWaitResult(amountCredits:maxFeeCredits:)", name: "withdrawWithP2pqkh") {
                _ = try await $0.withdrawWithP2pqkhWithWaitResult(
                    accountIndex: 0, coreAddress: core, amountCredits: 1_000_000, coreFeePerByte: 1,
                    maxFeeCredits: 1_000, signer: signer, storage: storage)
            },
            Call(label: "preflightWithdrawalWithP2pqkh", name: "preflightWithdrawalWithP2pqkh") {
                _ = try await $0.preflightWithdrawalWithP2pqkh(accountIndex: 0, coreFeePerByte: 1, signer: signer)
            },
            Call(label: "preflightWithdrawalWithP2pqkh(amountCredits:)", name: "preflightWithdrawalWithP2pqkh") {
                _ = try await $0.preflightWithdrawalWithP2pqkh(
                    accountIndex: 0, amountCredits: 1_000_000, coreFeePerByte: 1, signer: signer)
            },
        ]
    }

    private func assetLockFundingCalls() throws -> [Call] {
        let signer = KeychainSigner(modelContainer: try DashModelContainer.createInMemory(), network: .testnet)
        let hash20 = Data(repeating: 1, count: 20)
        let txid = Data(repeating: 4, count: 32)
        let p2pkh = PlatformAddressDestination(storageBytes: Data([0]) + hash20)
        let remainder = PlatformAddressDestinationFunding(destination: p2pkh, credits: nil)
        let recipient = Wallet.FundFromAssetLockRecipient(addressType: 0, hash: hash20, credits: nil)
        let external = Wallet.FundFromAssetLockRecipient(
            addressType: 0, hash: Data(repeating: 2, count: 20), credits: 1_000_000)
        return [
            Call(label: "fundFromAssetLock(recipients:)", name: "") {
                _ = try await $0.fundFromAssetLock(
                    amountDuffs: 100_000, fundingAccountIndex: 0, platformAccountIndex: 0,
                    recipients: [recipient], signer: signer)
            },
            Call(label: "fundFromAssetLockWithWaitResult(recipients:)", name: "") {
                _ = try await $0.fundFromAssetLockWithWaitResult(
                    amountDuffs: 100_000, fundingAccountIndex: 0, platformAccountIndex: 0,
                    recipients: [recipient], signer: signer)
            },
            Call(label: "fundFromAssetLock(destinations:)", name: "") {
                _ = try await $0.fundFromAssetLock(
                    amountDuffs: 100_000, fundingAccountIndex: 0, platformAccountIndex: 0,
                    destinations: [remainder], signer: signer)
            },
            Call(label: "fundFromAssetLockWithWaitResult(destinations:)", name: "") {
                _ = try await $0.fundFromAssetLockWithWaitResult(
                    amountDuffs: 100_000, fundingAccountIndex: 0, platformAccountIndex: 0,
                    destinations: [remainder], signer: signer)
            },
            Call(label: "fundFromAssetLockExternal(recipients:)", name: "") {
                _ = try await $0.fundFromAssetLockExternal(
                    amountDuffs: 100_000, fundingAccountIndex: 0, platformAccountIndex: 0,
                    recipients: [recipient, external], signer: signer)
            },
            Call(label: "fundFromAssetLockExternalWithWaitResult(recipients:)", name: "") {
                _ = try await $0.fundFromAssetLockExternalWithWaitResult(
                    amountDuffs: 100_000, fundingAccountIndex: 0, platformAccountIndex: 0,
                    recipients: [recipient, external], signer: signer)
            },
            Call(label: "fundFromAssetLockExternal(destinations:)", name: "") {
                _ = try await $0.fundFromAssetLockExternal(
                    amountDuffs: 100_000, fundingAccountIndex: 0, platformAccountIndex: 0,
                    destinations: [remainder], signer: signer)
            },
            Call(label: "fundFromAssetLockExternalWithWaitResult(destinations:)", name: "") {
                _ = try await $0.fundFromAssetLockExternalWithWaitResult(
                    amountDuffs: 100_000, fundingAccountIndex: 0, platformAccountIndex: 0,
                    destinations: [remainder], signer: signer)
            },
            Call(label: "resumeFundFromAssetLock(recipients:)", name: "") {
                _ = try await $0.resumeFundFromAssetLock(
                    outPointTxid: txid, outPointVout: 0, platformAccountIndex: 0,
                    recipients: [recipient], signer: signer)
            },
            Call(label: "resumeFundFromAssetLockWithWaitResult(recipients:)", name: "") {
                _ = try await $0.resumeFundFromAssetLockWithWaitResult(
                    outPointTxid: txid, outPointVout: 0, platformAccountIndex: 0,
                    recipients: [recipient], signer: signer)
            },
            Call(label: "resumeFundFromAssetLock(destinations:)", name: "") {
                _ = try await $0.resumeFundFromAssetLock(
                    outPointTxid: txid, outPointVout: 0, platformAccountIndex: 0,
                    destinations: [remainder], signer: signer)
            },
            Call(label: "resumeFundFromAssetLockWithWaitResult(destinations:)", name: "") {
                _ = try await $0.resumeFundFromAssetLockWithWaitResult(
                    outPointTxid: txid, outPointVout: 0, platformAccountIndex: 0,
                    destinations: [remainder], signer: signer)
            },
            Call(label: "resumeFundFromAssetLockExternal(recipients:)", name: "") {
                _ = try await $0.resumeFundFromAssetLockExternal(
                    outPointTxid: txid, outPointVout: 0, platformAccountIndex: 0,
                    recipients: [recipient, external], signer: signer)
            },
            Call(label: "resumeFundFromAssetLockExternalWithWaitResult(recipients:)", name: "") {
                _ = try await $0.resumeFundFromAssetLockExternalWithWaitResult(
                    outPointTxid: txid, outPointVout: 0, platformAccountIndex: 0,
                    recipients: [recipient, external], signer: signer)
            },
            Call(label: "resumeFundFromAssetLockExternal(destinations:)", name: "") {
                _ = try await $0.resumeFundFromAssetLockExternal(
                    outPointTxid: txid, outPointVout: 0, platformAccountIndex: 0,
                    destinations: [remainder], signer: signer)
            },
            Call(label: "resumeFundFromAssetLockExternalWithWaitResult(destinations:)", name: "") {
                _ = try await $0.resumeFundFromAssetLockExternalWithWaitResult(
                    outPointTxid: txid, outPointVout: 0, platformAccountIndex: 0,
                    destinations: [remainder], signer: signer)
            },
            Call(label: "resumeFundFromAssetLockToRecordedRecipients", name: "") {
                _ = try await $0.resumeFundFromAssetLockToRecordedRecipients(
                    outPointTxid: txid, outPointVout: 0, signer: signer)
            },
            Call(label: "resumeFundFromAssetLockToRecordedRecipientsWithWaitResult", name: "") {
                _ = try await $0.resumeFundFromAssetLockToRecordedRecipientsWithWaitResult(
                    outPointTxid: txid, outPointVout: 0, signer: signer)
            },
            Call(label: "refundUnpayableExternalFunding", name: "") {
                try await $0.refundUnpayableExternalFunding(
                    outPointTxid: txid, outPointVout: 0, confirmedRecipients: [remainder], signer: signer)
            },
            Call(label: "refundUnpayableExternalFundingWithWaitResult", name: "") {
                _ = try await $0.refundUnpayableExternalFundingWithWaitResult(
                    outPointTxid: txid, outPointVout: 0, confirmedRecipients: [remainder], signer: signer)
            },
        ]
    }

    // MARK: - Admission of each call

    func testShouldAdmitEveryAsyncAddressWalletCallUnderItsName() async throws {
        for call in try admittedCalls() {
            let manager = makeManager()
            var admitted: [String] = []
            manager.nativeOpAdmissionObserver = { admitted.append($0) }
            do {
                try await call.run(addressWallet(of: manager))
                XCTFail("\(call.label): a null address-wallet handle must not succeed")
            } catch {
                XCTAssertFalse(
                    isShutdownRefusal(error, naming: call.name), "\(call.label) was refused: \(error)")
            }
            XCTAssertEqual(admitted, [call.name], "\(call.label) was not admitted under its name")
            XCTAssertFalse(manager.hasAdmittedNativeOp, "\(call.label) left its admission held")
            await manager.shutdown()
        }
    }

    /// A funding, fresh or resumed, can wait for a ChainLock with no
    /// deadline, so the manager's shutdown must not wait for it (#6003).
    func testShouldNotAdmitTheAssetLockFundingsFreshOrResumed() async throws {
        for call in try assetLockFundingCalls() {
            let manager = makeManager()
            var admitted: [String] = []
            manager.nativeOpAdmissionObserver = { admitted.append($0) }
            _ = try? await call.run(addressWallet(of: manager))
            XCTAssertEqual(admitted, [], "\(call.label) must not be admitted")
            await manager.shutdown()
        }
    }

    // MARK: - Arguments of the refund of an unpayable payment

    /// A txid that is not 32 bytes is refused in Swift, before the call is
    /// admitted: copied into the C tuple it would name another lock.
    func testShouldRefuseAnUnpayablePaymentCallForATxidNot32Bytes() async throws {
        let signer = KeychainSigner(modelContainer: try DashModelContainer.createInMemory(), network: .testnet)
        let manager = makeManager()
        var admitted: [String] = []
        manager.nativeOpAdmissionObserver = { admitted.append($0) }
        let wallet = addressWallet(of: manager)
        for length in [0, 31, 33] {
            let txid = Data(repeating: 4, count: length)
            let calls: [() async throws -> Void] = [
                { _ = try await wallet.externalFundingIsUnpayable(outPointTxid: txid, outPointVout: 0) },
                {
                    try await wallet.refundUnpayableExternalFunding(
                        outPointTxid: txid, outPointVout: 0, confirmedRecipients: [], signer: signer)
                },
            ]
            for call in calls {
                do {
                    try await call()
                    XCTFail("a txid of \(length) bytes was taken")
                } catch PlatformWalletError.invalidParameter(let message, _) {
                    XCTAssertTrue(message.contains("exactly 32 bytes (was \(length))"), message)
                }
            }
        }
        XCTAssertEqual(admitted, [])
        await manager.shutdown()
    }

    /// The confirmed recipients reach Rust, which reads them before it looks
    /// the wallet up: an address it cannot read is refused as such, a readable
    /// list gets as far as the null wallet handle.
    func testShouldHandTheConfirmedRecipientsToRust() async throws {
        let signer = KeychainSigner(modelContainer: try DashModelContainer.createInMemory(), network: .testnet)
        let wallet = addressWallet(of: nil)
        func refusal(_ recipients: [PlatformAddressDestinationFunding]) async -> PlatformWalletError? {
            do {
                try await wallet.refundUnpayableExternalFunding(
                    outPointTxid: Data(repeating: 4, count: 32), outPointVout: 0,
                    confirmedRecipients: recipients, signer: signer)
                return nil
            } catch {
                return error as? PlatformWalletError
            }
        }
        func recipient(_ bytes: [UInt8], _ credits: UInt64?) -> PlatformAddressDestinationFunding {
            PlatformAddressDestinationFunding(
                destination: PlatformAddressDestination(storageBytes: Data(bytes)), credits: credits)
        }
        let payee = recipient([0] + [UInt8](repeating: 1, count: 20), 500_000)
        let remainder = recipient([2] + [UInt8](repeating: 2, count: 32), nil)

        let readable = await refusal([payee, remainder])
        guard case .notFound(let message, _) = readable else {
            return XCTFail("expected the null wallet handle, got \(String(describing: readable))")
        }
        XCTAssertTrue(message.contains("PlatformAddressWallet"), message)
        for unreadable in [[], [payee], [recipient([9, 9], 1), remainder]] {
            let refused = await refusal(unreadable)
            guard case .invalidParameter = refused else {
                XCTFail("\(unreadable): \(String(describing: refused))")
                continue
            }
        }
    }

    // MARK: - Shutdown

    func testShouldRefuseEveryAdmittedCallOnceShutdownHasBegun() async throws {
        let destroys = DestroyCounter()
        let manager = makeManager(destroys)
        // An admitted operation keeps the shutdown in its drain while the
        // address-wallet calls are tried.
        try manager.admitNativeOp("holder")
        let shutdown = Task { await manager.shutdown() }
        guard await waitUntil("shutdown start", { manager.shutdownRequested }) else {
            manager.finishNativeOp()
            return
        }

        var admitted: [String] = []
        manager.nativeOpAdmissionObserver = { admitted.append($0) }
        for call in try admittedCalls() {
            do {
                try await call.run(addressWallet(of: manager))
                XCTFail("\(call.label) ran during shutdown")
            } catch {
                XCTAssertTrue(
                    isShutdownRefusal(error, naming: call.name),
                    "\(call.label): expected the shutdown refusal, got \(error)")
            }
        }
        XCTAssertEqual(admitted, [], "a call was admitted after shutdown began")
        XCTAssertEqual(destroys.value, 0)

        manager.finishNativeOp()
        _ = await shutdown.value
        XCTAssertEqual(destroys.value, 1)
    }

    func testShouldKeepShutdownWaitingUntilAnAdmittedCallReturns() async throws {
        let destroys = DestroyCounter()
        let manager = makeManager(destroys)
        let wallet = addressWallet(of: manager)
        let gate = Gate()
        defer { gate.release() }

        let call = Task { try await wallet.runAdmittedDetached("probe") { gate.wait(); return 7 } }
        guard await waitUntil("admission", { manager.hasAdmittedNativeOp }) else { return }

        let shutdown = Task { await manager.shutdown() }
        guard await waitUntil("shutdown start", { manager.shutdownRequested }) else { return }
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(destroys.value, 0, "shutdown destroyed the manager while an address-wallet call ran")
        XCTAssertTrue(manager.hasAdmittedNativeOp)

        gate.release()
        let value = try await call.value
        XCTAssertEqual(value, 7)
        _ = await shutdown.value
        XCTAssertEqual(destroys.value, 1)
        XCTAssertFalse(manager.hasAdmittedNativeOp)
    }

    func testShouldHoldTheAdmissionWhenTheCallingTaskIsCancelled() async throws {
        let manager = makeManager()
        let wallet = addressWallet(of: manager)
        let gate = Gate()
        defer { gate.release() }

        let call = Task { try await wallet.runAdmittedDetached("probe") { gate.wait(); return 7 } }
        guard await waitUntil("admission", { manager.hasAdmittedNativeOp }) else { return }
        call.cancel()
        for _ in 0..<10 { await Task.yield() }
        XCTAssertTrue(manager.hasAdmittedNativeOp, "cancelling the caller released the admission early")

        gate.release()
        let value = try await call.value
        XCTAssertEqual(value, 7)
        XCTAssertFalse(manager.hasAdmittedNativeOp)
        await manager.shutdown()
    }

    func testShouldReleaseTheAdmissionWhenTheCallThrows() async throws {
        struct Failure: Error {}
        let manager = makeManager()
        let wallet = addressWallet(of: manager)
        do {
            _ = try await wallet.runAdmittedDetached("probe") { () -> Int in throw Failure() }
            XCTFail("the failure must reach the caller")
        } catch is Failure {
        }
        XCTAssertFalse(manager.hasAdmittedNativeOp)
        await manager.shutdown()
    }

    func testShouldRunUnadmittedWithoutAManager() async throws {
        let wallet = addressWallet(of: nil)
        let value = try await wallet.runAdmittedDetached("probe") { 7 }
        XCTAssertEqual(value, 7)
    }

    // MARK: - Where the manager comes from

    func testShouldGiveAWalletTheManagerThatCreatedIt() async throws {
        let manager = makeManager()
        manager.nativeCreateCalls = PlatformWalletNativeCreateCalls(createFromMnemonic: { _, _ in
            // A null wallet handle: its deinit can never reach another
            // test's registry entry.
            (PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil),
             NULL_HANDLE, Data(repeating: 0x33, count: 32))
        })
        let wallet = try await manager.createWallet(
            mnemonic: try Mnemonic.generate(wordCount: 12), network: .testnet)
        XCTAssertTrue(wallet.manager === manager)
        await manager.shutdown()
    }

    /// On a native wallet (mock SDK, no network), `platformAddressWallet()`
    /// hands the manager on, so the address wallet's calls are admitted and
    /// refused once shutdown has begun.
    func testShouldAdmitTheCallsOfANativeWalletsAddressWallet() async throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        let manager = PlatformWalletManager()
        try manager.configure(
            sdk: sdk, modelContainer: try DashModelContainer.createInMemory(),
            storesP2pqkhAddresses: true)
        let wallet = try await manager.createWallet(
            mnemonic: try Mnemonic.generate(wordCount: 12), network: sdk.network)
        let addresses = try wallet.platformAddressWallet()
        XCTAssertTrue(addresses.manager === manager)

        var admitted: [String] = []
        manager.nativeOpAdmissionObserver = { admitted.append($0) }
        _ = try await addresses.p2pqkhAddressesToDerive()
        XCTAssertEqual(admitted, ["p2pqkhAddressesToDerive"])
        XCTAssertFalse(manager.hasAdmittedNativeOp)

        await manager.shutdown()
        do {
            _ = try await addresses.p2pqkhAddressesToDerive()
            XCTFail("a call after shutdown must be refused")
        } catch {
            XCTAssertTrue(
                isShutdownRefusal(error, naming: "p2pqkhAddressesToDerive"),
                "expected the shutdown refusal, got \(error)")
        }
    }

    // MARK: - Tracked asset locks

    func testShouldThrowForTrackedAssetLocksOnAManagerNotConfigured() {
        let manager = PlatformWalletManager()
        XCTAssertThrowsError(try manager.trackedAssetLocks(for: Data(repeating: 1, count: 32))) { error in
            guard case .invalidHandle = error as? PlatformWalletError else {
                return XCTFail("expected invalidHandle, got \(error)")
            }
        }
    }

    func testShouldThrowForTrackedAssetLocksOfAWalletIdNot32Bytes() async {
        let manager = makeManager()
        XCTAssertThrowsError(try manager.trackedAssetLocks(for: Data(repeating: 1, count: 31))) { error in
            guard case .invalidParameter = error as? PlatformWalletError else {
                return XCTFail("expected invalidParameter, got \(error)")
            }
        }
        await manager.shutdown()
    }

    func testShouldThrowForTrackedAssetLocksAfterShutdown() async {
        let manager = makeManager()
        await manager.shutdown()
        XCTAssertThrowsError(try manager.trackedAssetLocks(for: Data(repeating: 1, count: 32))) { error in
            guard case .invalidHandle = error as? PlatformWalletError else {
                return XCTFail("expected invalidHandle, got \(error)")
            }
        }
    }

    /// A manager handle Rust does not know makes the native read fail; that
    /// failure is thrown, not read as "no tracked locks". The handle is one
    /// the sequential registry never hands out.
    func testShouldThrowWhenTheTrackedAssetLockReadFails() async {
        let manager = makeManager(handle: Handle.max)
        XCTAssertThrowsError(try manager.trackedAssetLocks(for: Data(repeating: 1, count: 32))) { error in
            guard case .invalidHandle(let message, _) = error as? PlatformWalletError else {
                return XCTFail("expected the native invalidHandle, got \(error)")
            }
            XCTAssertFalse(message.contains("not configured"), "the read never reached Rust: \(message)")
        }
        await manager.shutdown()
    }

    /// A native wallet that tracks no lock reads as an empty list.
    func testShouldReturnNoTrackedAssetLocksForANewNativeWallet() async throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        let manager = PlatformWalletManager()
        try manager.configure(sdk: sdk, modelContainer: try DashModelContainer.createInMemory())
        let wallet = try await manager.createWallet(
            mnemonic: try Mnemonic.generate(wordCount: 12), network: sdk.network)
        XCTAssertEqual(try manager.trackedAssetLocks(for: wallet.walletId).count, 0)
        await manager.shutdown()
    }
}
