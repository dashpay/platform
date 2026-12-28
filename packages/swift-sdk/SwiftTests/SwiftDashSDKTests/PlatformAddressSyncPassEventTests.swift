import Foundation
import XCTest
import DashSDKFFI
@testable import SwiftDashSDK

/// A platform-address sync pass reaches the manager through the event
/// extension's `on_platform_address_sync_pass_completed_fn`, which carries the
/// pass id; the legacy `on_platform_address_sync_completed_fn` stays unwired,
/// so Rust never delivers a pass twice.
@MainActor
final class PlatformAddressSyncPassEventTests: XCTestCase {
    private nonisolated static func noOpTeardownCalls() -> PlatformWalletNativeTeardownCalls {
        let success: PlatformWalletNativeTeardownCalls.Call = { _ in
            PlatformWalletFFIResult(
                code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS,
                message: nil
            )
        }
        return PlatformWalletNativeTeardownCalls(
            spvStop: success,
            platformAddressSyncStop: success,
            shieldedSyncStop: success,
            dashPaySyncStop: success,
            dpnsSyncStop: success,
            destroy: success
        )
    }

    func testCallbacksWireThePassSlotInsteadOfTheLegacySlot() async {
        let manager = PlatformWalletManager.makeForTesting(
            handle: 74,
            calls: Self.noOpTeardownCalls()
        )
        let handler = PlatformWalletEventHandler(manager: manager)

        let callbacks = handler.makeCallbacks()
        XCTAssertNil(callbacks.on_platform_address_sync_completed_fn)
        // Balance the retain `makeCallbacks()` hands to Rust, as Rust would.
        callbacks.release_fn?(callbacks.context)

        let eventExtension = handler.makeCallbacksExtension()
        XCTAssertEqual(
            eventExtension.struct_size,
            UInt(MemoryLayout<EventHandlerCallbacksExtension>.size)
        )
        XCTAssertNotNil(eventExtension.on_platform_address_sync_pass_completed_fn)
        await manager.shutdown()
    }

    func testPassSlotPublishesTheEventWithItsPassId() async {
        let manager = PlatformWalletManager.makeForTesting(
            handle: 75,
            calls: Self.noOpTeardownCalls()
        )
        let handler = PlatformWalletEventHandler(manager: manager)

        let walletId = Data(repeating: 0x77, count: 32)
        var ffi = PlatformAddressSyncWalletResultFFI()
        _ = withUnsafeMutableBytes(of: &ffi.wallet_id) { destination in
            walletId.copyBytes(to: destination)
        }
        ffi.success = false

        let context = Unmanaged.passUnretained(handler).toOpaque()
        "ephemeral error".withCString { errorPointer in
            ffi.error_message = errorPointer
            withUnsafePointer(to: &ffi) { resultPointer in
                platformAddressSyncPassCompletedCallback(
                    context: context,
                    resultsPtr: resultPointer,
                    count: 1,
                    syncUnixSeconds: 123,
                    passId: 42
                )
            }
        }

        for _ in 0..<10 where manager.lastPlatformAddressSyncEvent == nil {
            await Task.yield()
        }

        let event = manager.lastPlatformAddressSyncEvent
        XCTAssertEqual(event?.passId, 42)
        XCTAssertEqual(event?.syncUnixSeconds, 123)
        XCTAssertEqual(event?.walletResults.count, 1)
        XCTAssertEqual(event?.result(for: walletId)?.errorMessage, "ephemeral error")
        await manager.shutdown()
    }

    func testSyncNowRejectsUnconfiguredManager() async {
        let manager = PlatformWalletManager()
        do {
            _ = try await manager.syncPlatformAddressNow()
            XCTFail("Expected invalidHandle")
        } catch PlatformWalletError.invalidHandle {
            // Expected.
        } catch {
            XCTFail("Expected invalidHandle, got \(error)")
        }
    }
}
