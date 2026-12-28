import XCTest
import DashSDKFFI
@testable import SwiftDashSDK

/// Swift-host coverage for `ManagedCoreWallet.pooledSpendableBalance` and
/// `pooledMaxSendable` (`core_wallet_pooled_spendable_balance` /
/// `core_wallet_pooled_max_sendable`), mirroring the Kotlin
/// `CoreWalletPooledMaxSendableBindingTest` consumer cases.
///
/// Both run through the public API on a real, unfunded, offline wallet: the
/// answers are 0, and a missing account surfaces as a typed
/// `PlatformWalletError` rather than a 0. The funded figures (a max amount
/// that builds, the input cap, the dust floor, only final coins counted) are
/// covered by the Rust `pooled_*` tests in
/// `rs-platform-wallet/src/wallet/core/transaction/tests.rs`.
@MainActor
final class ManagedCoreWalletPooledTests: XCTestCase {

    /// Runs `body` on the Core wallet of a fresh, unfunded, offline wallet.
    private func withUnfundedCoreWallet(
        _ body: (ManagedCoreWallet) throws -> Void
    ) async throws {
        let sdk = try SDK(mockVectorsDirectory: nil)
        let container = try DashModelContainer.createInMemory()
        let manager = PlatformWalletManager()
        try manager.configure(sdk: sdk, modelContainer: container)
        do {
            let mnemonic = try Mnemonic.generate(wordCount: 12)
            let wallet = try await manager.createWallet(mnemonic: mnemonic, network: sdk.network)
            try body(try wallet.coreWallet())
        } catch {
            _ = await manager.shutdown()
            throw error
        }
        _ = await manager.shutdown()
    }

    func testShouldReportZeroForAnUnfundedWalletThroughThePublicApi() async throws {
        try await withUnfundedCoreWallet { core in
            XCTAssertEqual(try core.pooledSpendableBalance(), 0)
            XCTAssertEqual(try core.pooledMaxSendable(), 0)
            XCTAssertEqual(try core.pooledMaxSendable(feeRateSatPerKb: 1_000), 0)
            XCTAssertEqual(try core.pooledSpendableBalance(accountType: .bip44), 0)
            XCTAssertEqual(try core.pooledMaxSendable(accountType: .bip44), 0)
        }
    }

    func testShouldMapAMissingAccountToATypedPlatformWalletError() async throws {
        try await withUnfundedCoreWallet { core in
            // A single named account is resolved strictly in Rust: BIP44
            // index 9 was never created, so both reads must fail, and reach
            // the caller as a typed error, not as a 0.
            let calls: [(String, () throws -> UInt64)] = [
                ("pooledSpendableBalance", { try core.pooledSpendableBalance(accountType: .bip44, accountIndex: 9) }),
                ("pooledMaxSendable", { try core.pooledMaxSendable(accountType: .bip44, accountIndex: 9) }),
            ]
            for (name, call) in calls {
                XCTAssertThrowsError(try call(), "\(name) on a missing account must throw") { error in
                    guard let walletError = error as? PlatformWalletError else {
                        return XCTFail("\(name) must throw PlatformWalletError, got \(type(of: error)): \(error)")
                    }
                    XCTAssertTrue(
                        walletError.localizedDescription.contains("not found"),
                        "\(name) must name the missing account, got: \(walletError.localizedDescription)")
                }
            }
        }
    }
}
