import XCTest

@testable import SwiftDashSDK

/// The `PlatformWalletManager` bridges over `platform_wallet_manager_state_transition_watch_*`,
/// against a native manager configured over the FFI mock SDK (no network). What the watch
/// streams and when it runs is Rust's, covered by the shared tests in
/// `packages/rs-platform-wallet-ffi/src/state_transition_watch.rs`; these check that each
/// wrapper reaches the export and carries its value both ways.
@MainActor
final class PlatformWalletStateTransitionWatchTests: XCTestCase {

    override class func setUp() {
        super.setUp()
        SDK.initialize()
    }

    private func configuredManager() throws -> PlatformWalletManager {
        let sdk = try SDK(mockVectorsDirectory: nil)
        let manager = PlatformWalletManager()
        try manager.configure(sdk: sdk, modelContainer: try DashModelContainer.createInMemory())
        return manager
    }

    func testShouldStreamPlatformAddressesOnlyOnceTurnedOnAndReadTheSettingBack() async throws {
        let manager = try configuredManager()

        XCTAssertFalse(try manager.streamsPlatformAddresses(), "off on a new manager")
        try manager.setStreamPlatformAddresses(true)
        XCTAssertTrue(try manager.streamsPlatformAddresses())
        try manager.setStreamPlatformAddresses(false)
        XCTAssertFalse(try manager.streamsPlatformAddresses())

        await manager.shutdown()
    }

    func testShouldReportAWatchThatIsNotRunningOrStreamingBeforeAnySyncStarts() async throws {
        let manager = try configuredManager()

        XCTAssertFalse(try manager.isStateTransitionWatchRunning())
        XCTAssertFalse(try manager.isStateTransitionWatchStreaming())

        await manager.shutdown()
    }

    func testShouldRefuseEveryWatchCallOnAnUnconfiguredManager() {
        let manager = PlatformWalletManager()

        for (name, call) in [
            ("isStateTransitionWatchRunning", { _ = try manager.isStateTransitionWatchRunning() }),
            ("isStateTransitionWatchStreaming", { _ = try manager.isStateTransitionWatchStreaming() }),
            ("setStreamPlatformAddresses", { try manager.setStreamPlatformAddresses(true) }),
            ("streamsPlatformAddresses", { _ = try manager.streamsPlatformAddresses() }),
        ] as [(String, () throws -> Void)] {
            XCTAssertThrowsError(try call(), name) { error in
                guard case PlatformWalletError.invalidHandle = error else {
                    return XCTFail("\(name): expected invalidHandle, got \(error)")
                }
            }
        }
    }
}
