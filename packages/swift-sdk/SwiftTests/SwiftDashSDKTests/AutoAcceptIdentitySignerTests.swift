import SwiftData
import XCTest

@testable import SwiftDashSDK

/// The DashPay auto-accept drain signs with the identity signer the manager
/// builds from what `configure` captured: never for a network it was not given.
@MainActor
final class AutoAcceptIdentitySignerTests: XCTestCase {

    func testNoSignerWithoutPersistence() {
        let manager = PlatformWalletManager()
        manager.signerNetwork = .mainnet
        XCTAssertNil(manager.autoAcceptIdentitySigner())
    }

    func testASignerWithPersistenceAndANetwork() throws {
        let manager = PlatformWalletManager()
        manager.modelContainer = try DashModelContainer.createInMemory()
        manager.signerNetwork = .mainnet
        XCTAssertNotNil(manager.autoAcceptIdentitySigner())
    }

    func testNoSignerWithoutANetworkAndTheSkipIsLogged() throws {
        let sessionDirectory = FileManager.default.temporaryDirectory
            .appendingPathComponent("auto-accept-signer-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: sessionDirectory) }
        XCTAssertTrue(SDKLogger.installFileSink(at: sessionDirectory, includeDebug: false))
        defer { SDKLogger.removeFileSink() }

        let manager = PlatformWalletManager()
        manager.modelContainer = try DashModelContainer.createInMemory()
        XCTAssertNil(manager.autoAcceptIdentitySigner())

        SDKLogger.flush()
        let logURL = sessionDirectory.appendingPathComponent("swift").appendingPathComponent("run.log")
        let log = try String(contentsOf: logURL, encoding: .utf8)
        XCTAssertTrue(log.contains("event=auto_accept_signer_unavailable"))
        XCTAssertTrue(log.contains("reason=\"no_network\""))
    }
}
