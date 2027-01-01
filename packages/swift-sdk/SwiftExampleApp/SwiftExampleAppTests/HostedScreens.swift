import SwiftUI
import UIKit
import XCTest

/// A SwiftUI screen shown in a window of its own, and the way through the
/// lists below it: a test taps rows and reads the title of the screen on top.
@MainActor
final class HostedScreens {
    private let window: UIWindow

    private init(window: UIWindow) {
        self.window = window
    }

    static func show(_ root: some View) async throws -> HostedScreens {
        let window = UIWindow(windowScene: try await HostAppScene.connected())
        window.rootViewController = UIHostingController(rootView: root)
        window.makeKeyAndVisible()
        return HostedScreens(window: window)
    }

    func close() {
        window.isHidden = true
    }

    /// Tap the first row of a section of the list on top, and wait for the
    /// screen it opens.
    func open(section: Int, title: String) async throws {
        let watchdog = MainThreadWatchdog(during: "it opens \(title)")
        defer { watchdog.stop() }
        let list = try XCTUnwrap(lists(in: window).last)
        let row = IndexPath(item: 0, section: section)
        list.scrollToItem(at: row, at: .centeredVertically, animated: false)
        try await Task.sleep(for: .milliseconds(200))
        list.selectItem(at: row, animated: false, scrollPosition: [])
        list.delegate?.collectionView?(list, didSelectItemAt: row)
        list.delegate?.collectionView?(list, performPrimaryActionForItemAt: row)
        try await waitForTitle(title)
        // The push is over, and the main thread still answers.
        try await Task.sleep(for: .seconds(1))
    }

    func waitForTitle(_ title: String) async throws {
        for _ in 0..<100 where topTitle != title { try await Task.sleep(for: .milliseconds(100)) }
        XCTAssertEqual(topTitle, title)
    }

    private var topTitle: String? {
        views(UINavigationBar.self, in: window).last?.topItem?.title
    }

    private func lists(in view: UIView) -> [UICollectionView] { views(UICollectionView.self, in: view) }

    private func views<V: UIView>(_ type: V.Type, in view: UIView) -> [V] {
        (view as? V).map { [$0] } ?? view.subviews.flatMap { views(type, in: $0) }
    }
}

/// Ends the run with a reason when the main thread stops answering. A test
/// cannot fail by itself then: it waits on that thread.
final class MainThreadWatchdog: @unchecked Sendable {
    private let lock = NSLock()
    private var stopped = false

    init(during step: String) {
        Thread.detachNewThread { [self] in
            while !lock.withLock({ stopped }) {
                let answered = DispatchSemaphore(value: 0)
                DispatchQueue.main.async { answered.signal() }
                if answered.wait(timeout: .now() + 30) == .timedOut, !lock.withLock({ stopped }) {
                    fatalError("The app hangs while \(step)")
                }
                Thread.sleep(forTimeInterval: 0.2)
            }
        }
    }

    func stop() { lock.withLock { stopped = true } }
}
