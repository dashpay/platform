import SwiftData
import XCTest

@testable import SwiftDashSDK

/// The DashPay auto-accept drain signs with the identity signer the manager
/// builds for the drained wallet's network, or the network `configure`
/// captured while the wallet is not loaded: never for a guessed network.
@MainActor
final class AutoAcceptIdentitySignerTests: XCTestCase {

    func testNoSignerWithoutPersistence() {
        let manager = PlatformWalletManager()
        manager.signerNetwork = .mainnet
        XCTAssertNil(manager.autoAcceptIdentitySigner(walletId: Data(repeating: 0x5A, count: 32)))
    }

    func testASignerWithPersistenceAndTheConfiguredNetworkForAWalletNotLoaded() throws {
        let manager = PlatformWalletManager()
        manager.modelContainer = try DashModelContainer.createInMemory()
        manager.signerNetwork = .mainnet
        XCTAssertNotNil(manager.autoAcceptIdentitySigner(walletId: Data(repeating: 0x5A, count: 32)))
    }

    func testNoSignerWithoutAnyNetworkAndTheSkipIsLogged() throws {
        let sessionDirectory = FileManager.default.temporaryDirectory
            .appendingPathComponent("auto-accept-signer-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: sessionDirectory) }
        XCTAssertTrue(SDKLogger.installFileSink(at: sessionDirectory, includeDebug: false))
        defer { SDKLogger.removeFileSink() }

        let manager = PlatformWalletManager()
        manager.modelContainer = try DashModelContainer.createInMemory()
        XCTAssertNil(manager.autoAcceptIdentitySigner(walletId: Data(repeating: 0x5A, count: 32)))

        SDKLogger.flush()
        let logURL = sessionDirectory.appendingPathComponent("swift").appendingPathComponent("run.log")
        let log = try String(contentsOf: logURL, encoding: .utf8)
        XCTAssertTrue(log.contains("event=auto_accept_signer_unavailable"))
        XCTAssertTrue(log.contains("reason=\"no_network\""))
    }
}
