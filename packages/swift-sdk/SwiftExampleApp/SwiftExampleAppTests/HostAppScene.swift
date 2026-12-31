import UIKit
import XCTest

/// The window scene of the app that hosts these tests, for a test that shows a
/// window of its own.
///
/// UIKit connects it when SpringBoard brings the app to the front. That can come
/// after the first test, so this waits for it. An app that a simulator started in
/// the background gets none for as long as it runs, and cannot ask for one: an
/// iPhone refuses `activateSceneSession(for:)` with "The current device does not
/// support multiple scenes". The test then fails with what is known about it.
/// `run_tests.sh` boots the simulator first, so that this does not happen.
@MainActor
enum HostAppScene {
    /// XCTest prints the description of an error that a test throws.
    struct NotConnected: Error, CustomStringConvertible {
        let waited: Duration
        let state: UIApplication.State

        var description: String {
            let state = switch state {
            case .active: "active"
            case .inactive: "inactive"
            case .background: "in the background"
            @unknown default: "in state \(state.rawValue)"
            }
            return "The app that hosts the tests has no window scene after \(waited), and is \(state). "
                + "The simulator did not bring it to the front, so no test can show a window."
        }
    }

    static func connected(
        within limit: Duration = .seconds(10), find: () -> UIWindowScene? = { current }
    ) async throws -> UIWindowScene {
        let end = ContinuousClock.now + limit
        while true {
            if let scene = find() { return scene }
            guard ContinuousClock.now < end else {
                throw NotConnected(waited: limit, state: UIApplication.shared.applicationState)
            }
            try await Task.sleep(for: .milliseconds(50))
        }
    }

    private static var current: UIWindowScene? {
        UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
    }
}

@MainActor
final class HostAppSceneTests: XCTestCase {
    func testShouldWaitForASceneThatConnectsLate() async throws {
        let scene = try await HostAppScene.connected()
        var looks = 0
        let found = try await HostAppScene.connected {
            looks += 1
            return looks < 4 ? nil : scene
        }
        XCTAssertIdentical(found, scene)
        XCTAssertEqual(looks, 4)
    }

    func testShouldSayThatNoSceneConnected() async {
        do {
            _ = try await HostAppScene.connected(within: .milliseconds(100)) { nil }
            XCTFail("found a scene where there is none")
        } catch {
            XCTAssertTrue("\(error)".contains("has no window scene after 0.1 seconds"), "\(error)")
        }
    }
}
