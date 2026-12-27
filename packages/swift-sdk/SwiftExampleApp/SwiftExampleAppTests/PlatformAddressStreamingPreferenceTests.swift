import XCTest
@testable import SwiftExampleApp

/// The Sync tab compares the manager's setting with the stored choice as it is
/// now, not with the one a running task started with.
final class PlatformAddressStreamingPreferenceTests: XCTestCase {
    private var stored: Any?

    override func setUp() {
        super.setUp()
        stored = UserDefaults.standard.object(forKey: PlatformAddressStreamingPreference.key)
    }

    override func tearDown() {
        UserDefaults.standard.set(stored, forKey: PlatformAddressStreamingPreference.key)
        super.tearDown()
    }

    func testShouldFollowTheStoredChoiceAfterTheToggleChanges() {
        for enabled in [false, true, false] {
            UserDefaults.standard.set(enabled, forKey: PlatformAddressStreamingPreference.key)
            XCTAssertNil(PlatformAddressStreamingPreference.mismatchText(applied: enabled))
            XCTAssertEqual(
                PlatformAddressStreamingPreference.mismatchText(applied: !enabled)?
                    .hasSuffix(enabled ? "off." : "on."),
                true)
        }
    }
}
