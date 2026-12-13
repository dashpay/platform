import DashSDKFFI
import SwiftData
import XCTest

@testable import SwiftDashSDK

/// The DashPay auto-accept drain signs with the identity signer the manager
/// builds for the drained wallet's network, or the network `configure`
/// captured when the wallet's cannot be read: never for a guessed network.
@MainActor
final class AutoAcceptIdentitySignerTests: XCTestCase {

    func testNoSignerWithoutPersistence() {
        let manager = PlatformWalletManager()
        manager.signerNetwork = .mainnet
        XCTAssertNil(manager.autoAcceptIdentitySigner(walletNetwork: .mainnet))
    }

    func testTheSignerIsForTheWalletsNetworkOverTheConfiguredOne() throws {
        let manager = PlatformWalletManager()
        manager.modelContainer = try DashModelContainer.createInMemory()
        manager.signerNetwork = .testnet
        XCTAssertEqual(manager.autoAcceptIdentitySigner(walletNetwork: .mainnet)?.network, .mainnet)
    }

    func testTheSignerIsForTheConfiguredNetworkWhenTheWalletsIsUnknown() throws {
        let manager = PlatformWalletManager()
        manager.modelContainer = try DashModelContainer.createInMemory()
        manager.signerNetwork = .mainnet
        XCTAssertEqual(manager.autoAcceptIdentitySigner(walletNetwork: nil)?.network, .mainnet)
    }

    func testADrainedWalletGetsItsOwnNetworkOverTheConfiguredOne() async throws {
        // Every network the Swift side holds from configure is mainnet; only
        // the Rust wallet, built on the regtest SDK, knows regtest.
        let sdk = try SDK(network: .regtest, contextProvider: .spv)
        let innerSdk = try XCTUnwrap(dash_sdk_get_inner_sdk_ptr(try XCTUnwrap(sdk.handle)))
        let manager = PlatformWalletManager()
        try manager.configure(
            sdkPointer: UnsafeRawPointer(innerSdk),
            modelContainer: DashModelContainer.createInMemory(),
            network: .mainnet
        )
        let wallet = try await manager.createWallet(
            mnemonic: try Mnemonic.generate(wordCount: 12), network: .regtest, name: nil, createDefaultAccounts: false)
        XCTAssertEqual(manager.signerNetwork, .mainnet)
        XCTAssertEqual(manager.autoAcceptIdentitySigner(for: wallet)?.network, .regtest)
        _ = await manager.shutdown()
    }

    func testADrainedWalletWhoseNetworkCannotBeReadGetsTheConfiguredNetwork() throws {
        let manager = PlatformWalletManager()
        manager.modelContainer = try DashModelContainer.createInMemory()
        manager.signerNetwork = .mainnet
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: Data(repeating: 0x5A, count: 32))
        XCTAssertThrowsError(try wallet.coreWallet())
        XCTAssertEqual(manager.autoAcceptIdentitySigner(for: wallet)?.network, .mainnet)
    }

    func testNoSignerWithoutAnyNetworkAndTheSkipIsLogged() throws {
        let sessionDirectory = FileManager.default.temporaryDirectory
            .appendingPathComponent("auto-accept-signer-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: sessionDirectory) }
        XCTAssertTrue(SDKLogger.installFileSink(at: sessionDirectory, includeDebug: false))
        defer { SDKLogger.removeFileSink() }

        let manager = PlatformWalletManager()
        manager.modelContainer = try DashModelContainer.createInMemory()
        XCTAssertNil(manager.autoAcceptIdentitySigner(walletNetwork: nil))

        SDKLogger.flush()
        let logURL = sessionDirectory.appendingPathComponent("swift").appendingPathComponent("run.log")
        let log = try String(contentsOf: logURL, encoding: .utf8)
        XCTAssertTrue(log.contains("event=auto_accept_signer_unavailable"))
        XCTAssertTrue(log.contains("reason=\"no_network\""))
    }
}
