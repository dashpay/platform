import SwiftDashSDK
import SwiftUI
import XCTest
@testable import SwiftExampleApp

/// Where the contact's page shows what came of a rotation (TEST_PLAN DP-63). A
/// tap on the button pays, so an answer nobody sees leads to a second payment.
@MainActor
final class KeyExchangeRotationRowsTests: XCTestCase {
    private let pair = ContactRequestPair(
        identityId: Data(repeating: 1, count: 32), contactId: Data(repeating: 2, count: 32))
    private var window: UIWindow?

    override func tearDown() async throws {
        window?.isHidden = true
        window = nil
    }

    // MARK: - The states of the section

    private func state(
        held: Bool? = false, isSettled: Bool = true, _ change: (ContactRequestActivity) -> Void = { _ in }
    ) -> KeyExchangeRotationState {
        let activity = ContactRequestActivity()
        change(activity)
        var holds = PrivateRepliesPendingSnapshot()
        if let held {
            let contacts: Set<Data> = held ? [pair.contactId] : []
            holds.record(
                ContactRequestHolds(privatelyHeld: contacts, keyExchangeHeld: contacts), for: [pair.contactId])
        }
        let latest = held.map {
            LatestRequestsRead.answer($0 || !isSettled ? .earlierUnsettled : .possible, of: pair, activity)
        }
        return KeyExchangeRotationState(of: pair, activity: activity, holds: holds, latest: latest ?? .init())
    }

    private var idle: KeyExchangeRotationState { state() }
    private var running: KeyExchangeRotationState { state { _ = $0.begin(self.pair, .preparing) } }
    private var sent: KeyExchangeRotationState { state { $0.keep(.rotationSent, of: self.pair, at: .contactPage) } }
    private var alreadySent: KeyExchangeRotationState {
        state { $0.keep(.rotationAlreadySent, of: self.pair, at: .contactPage) }
    }
    private var refused: KeyExchangeRotationState {
        state { $0.keep(.init(text: "Nothing was sent. x"), of: self.pair, at: .contactPage) }
    }
    private var maybePaid: KeyExchangeRotationState {
        state(isSettled: false) {
            $0.keepRefusal(
                .mayHaveGoneThrough, error: PlatformWalletError.shieldedSpendUnconfirmed("x", payment: .maybeSent),
                of: self.pair, holds: PrivateRepliesPendingSnapshot(), isRotation: true)
        }
    }

    func testShouldShowEveryAnswerAboveTheButton() {
        for (name, state, rows) in [
            ("not read", state(held: nil), [.rotate]),
            ("idle", idle, [.rotate]),
            ("running", running, [.answer, .rotate]),
            ("sent", sent, [.answer, .rotate]),
            ("already sent", alreadySent, [.answer, .sync, .rotate]),
            ("refused", refused, [.answer, .rotate]),
            ("may be paid for", maybePaid, [.answer, .sync, .rotate]),
            ("held by the wallet", state(held: true), [.answer, .sync, .rotate]),
        ] as [(String, KeyExchangeRotationState, [KeyExchangeRotationRow])] {
            XCTAssertEqual(state.rows(hasLastSent: false), rows, name)
            XCTAssertEqual(state.rows(hasLastSent: true), [.lastSent] + rows, name)
        }
    }

    /// The app's colors for a payment: red where nothing was sent, orange where
    /// something may be paid for. What was sent, and what had been, is neither.
    func testShouldTellARefusalFromAPaymentThatMayHaveGoneOut() {
        for (name, state, mark) in [
            ("idle", idle, nil),
            ("running", running, nil),
            ("sent", sent, nil),
            ("already sent", alreadySent, nil),
            ("refused", refused, .failed),
            ("may be paid for", maybePaid, .unsettled),
            ("held by the wallet", state(held: true), .unsettled),
            ("refused for an earlier one", state(isSettled: false) {
                $0.keepRefusal(
                    .privateRequestPending, error: PlatformWalletError.privateContactRequestPending("x"),
                    of: self.pair, holds: PrivateRepliesPendingSnapshot(), isRotation: true)
            }, .unsettled),
            ("the sync failed", state {
                $0.keep(.init(text: "could not be read", asksForSync: true), of: self.pair, at: .contactPage)
            }, .failed),
        ] as [(String, KeyExchangeRotationState, FailureMark?)] {
            XCTAssertEqual(state.mark, mark, name)
        }
    }

    /// The page moves for what is new, not for what was there when it was opened
    /// or for a text that goes.
    func testShouldTellANewAnswerFromOneThatWasThere() {
        XCTAssertTrue(running.hasNewAnswer(after: idle))
        for ending in [sent, alreadySent, refused, maybePaid, state(held: true)] {
            XCTAssertTrue(ending.hasNewAnswer(after: running))
            XCTAssertFalse(ending.hasNewAnswer(after: ending))
            XCTAssertFalse(idle.hasNewAnswer(after: ending))
        }
        XCTAssertTrue(refused.hasNewAnswer(after: alreadySent), "a sync that failed")
        XCTAssertFalse(state(held: true).hasNewAnswer(after: state(held: nil)), "the page was just opened")
    }

    // MARK: - On the page, in a list on screen

    private final class Page: ObservableObject {
        @Published var state: KeyExchangeRotationState
        init(_ state: KeyExchangeRotationState) { self.state = state }
    }

    /// The section between others, as on the contact's page.
    private struct PageView: View {
        @ObservedObject var page: Page
        let above: Int

        var body: some View {
            List {
                Section { ForEach(0..<above, id: \.self) { Text("Above \($0)") } }
                Section {
                    KeyExchangeRotationRows(
                        state: page.state, lastSent: "Last private address sent to this contact: today.",
                        warning: "", isSyncing: false, onRotate: {}, onSync: {})
                }
                Section { ForEach(0..<30, id: \.self) { Text("Below \($0)") } }
            }
            .bringsRotationAnswerIntoView(page.state)
        }
    }

    private func show(_ page: Page, above: Int) async throws -> UICollectionView {
        let window = UIWindow(windowScene: try XCTUnwrap(
            UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first))
        window.rootViewController = UIHostingController(rootView: PageView(page: page, above: above))
        window.makeKeyAndVisible()
        self.window = window
        try await settle()
        func list(in view: UIView) -> UICollectionView? {
            view as? UICollectionView ?? view.subviews.lazy.compactMap(list(in:)).first
        }
        return try XCTUnwrap(list(in: window))
    }

    /// Two scrolls, one after the other
    private func settle() async throws { try await Task.sleep(for: .milliseconds(1_500)) }

    /// The part of the list no bar covers.
    private func visible(_ list: UICollectionView) -> CGRect { list.bounds.inset(by: list.adjustedContentInset) }

    private func frame(_ row: KeyExchangeRotationRow, of page: Page, in list: UICollectionView) throws -> CGRect {
        let item = try XCTUnwrap(page.state.rows(hasLastSent: true).firstIndex(of: row))
        return try XCTUnwrap(list.layoutAttributesForItem(at: IndexPath(item: item, section: 1))).frame
    }

    /// Puts the bottom of the button at `y` of the visible part.
    private func put(_ page: Page, in list: UICollectionView, buttonAt y: CGFloat) async throws {
        list.scrollToItem(at: IndexPath(item: 0, section: 1), at: .centeredVertically, animated: false)
        try await settle()
        list.contentOffset.y += try frame(.rotate, of: page, in: list).maxY - visible(list).minY - y
        try await settle()
    }

    private func assertInView(
        _ page: Page, _ list: UICollectionView, _ label: String, line: UInt = #line
    ) throws {
        let visible = visible(list).insetBy(dx: 0, dy: -1)
        for row in page.state.rows(hasLastSent: true) where row != .lastSent {
            let frame = try frame(row, of: page, in: list)
            XCTAssertTrue(
                visible.minY <= frame.minY && frame.maxY <= visible.maxY,
                "\(label): \(row) at \(frame.minY)...\(frame.maxY), visible \(visible.minY)...\(visible.maxY)",
                line: line)
        }
    }

    /// The tester's case: the button right above the tab bar.
    func testShouldBringTheAnswerIntoViewWithTheButtonAtTheLowerEdge() async throws {
        for (name, ending) in [("already sent", alreadySent), ("sent", sent), ("may be paid for", maybePaid)] {
            let page = Page(idle)
            let list = try await show(page, above: 30)
            try await put(page, in: list, buttonAt: visible(list).height)
            try assertInView(page, list, "\(name), before")
            page.state = running
            try await settle()
            try assertInView(page, list, "\(name), running")
            page.state = ending
            try await settle()
            try assertInView(page, list, name)
        }
    }

    /// The user scrolled on while it ran, either way.
    func testShouldComeBackToTheAnswerFromElsewhereOnThePage() async throws {
        for offset in [-900, 900] as [CGFloat] {
            let page = Page(running)
            let list = try await show(page, above: 30)
            try await put(page, in: list, buttonAt: visible(list).height / 2)
            list.contentOffset.y += offset
            try await settle()
            page.state = alreadySent
            try await settle()
            try assertInView(page, list, "from \(offset)")
        }
    }

    func testShouldNotMoveThePageWhenTheAnswerIsInView() async throws {
        let page = Page(idle)
        let list = try await show(page, above: 30)
        try await put(page, in: list, buttonAt: visible(list).height / 2)
        let offset = list.contentOffset.y
        for state in [running, alreadySent, idle, state(held: true)] {
            page.state = state
            try await settle()
            XCTAssertEqual(list.contentOffset.y, offset, accuracy: 1)
        }
    }

    /// What the wallet's first read finds is no answer to a tap on this page.
    func testShouldNotMoveThePageWhenItWasJustOpened() async throws {
        let page = Page(state(held: nil))
        let list = try await show(page, above: 30)
        let offset = list.contentOffset.y
        page.state = state(held: true)
        try await settle()
        XCTAssertEqual(list.contentOffset.y, offset, accuracy: 1)
    }
}
