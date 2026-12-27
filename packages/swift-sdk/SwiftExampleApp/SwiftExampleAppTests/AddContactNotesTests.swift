import SwiftDashSDK
import SwiftUI
import XCTest
@testable import SwiftExampleApp

/// What Add Contact says around its button, and in what order: a request that
/// may be paid for comes before a read that failed (TEST_PLAN DP-65).
@MainActor
final class AddContactNotesTests: XCTestCase {
    private let settling = ContactRequestWait(
        text: ContactRequestSubmissionOutcome.keyExchangeRequestPendingMessage, control: .syncPrivate)
    private let notRead = ContactReadError(problem: "Your contact requests could not be read", rest: "Try again. x")

    private func notes(
        wait: ContactRequestWait? = nil, hasEarlierRequest: Bool = false, notice: EarlierRequestNotice? = nil,
        error: AddContactError? = nil
    ) -> AddContactNotes {
        AddContactNotes(wait: wait, hasEarlierRequest: hasEarlierRequest, notice: notice, error: error)
    }

    // MARK: - A hold comes first

    func testShouldSayWhatTheContactWaitsForBeforeAnythingThatFailed() {
        let error = AddContactError(text: notRead.message, isOfRead: true)
        for notice in [nil, .answer("asked again")] as [EarlierRequestNotice?] {
            for error in [nil, error] {
                let held = notes(wait: settling, hasEarlierRequest: true, notice: notice, error: error)
                XCTAssertEqual(held.rows.first, .wait)
                XCTAssertEqual(held.rows.count, notice == nil && error == nil ? 1 : 2)
            }
        }
        XCTAssertEqual(notes(error: error).rows, [.error])
        XCTAssertEqual(notes().rows, [])
    }

    // MARK: - What the switch means

    /// A public request names both identities, so the form says so before the tap.
    /// The other sentence would let it pass for a private one.
    func testShouldSayBeforeTheTapWhetherTheRequestIsPublic() {
        XCTAssertEqual(
            AddContactNotes.ofSwitch(sendPrivately: false),
            "This request is public: anybody can see on chain which two identities it connects.")
        XCTAssertEqual(
            AddContactNotes.ofSwitch(sendPrivately: true),
            "Paid from this wallet's shielded balance, so nothing on chain names either of you.")
    }

    // MARK: - A read that failed says only that

    func testShouldSayThatNothingWasSentOnlyWhereATapAskedToSend() {
        XCTAssertEqual(ContactReadError.text(ofRead: notRead), "Your contact requests could not be read. Try again. x")
        XCTAssertEqual(
            PlatformRefusalText.describe(notRead),
            "Your contact requests could not be read, so nothing was sent. Try again. x")
        let other = PlatformWalletError.walletOperation("No loaded wallet")
        XCTAssertEqual(ContactReadError.text(ofRead: other), PlatformRefusalText.describe(other))
    }

    /// The earlier one may have been sent, so only nothing new was.
    func testShouldSayThatNothingNewWasSentBesideAnEarlierRequest() {
        let error = AddContactError(text: notRead.message, isOfRead: true)
        XCTAssertEqual(notes(error: error).error, notRead.message)
        XCTAssertEqual(
            notes(wait: settling, hasEarlierRequest: true, error: error).error,
            "Your contact requests could not be read, so nothing new was sent. Try again. x")
        for (text, expected) in [
            ("Nothing was sent. x", "Nothing new was sent. x"),
            ("Still reading. Nothing was sent; try again.", "Still reading. Nothing new was sent; try again."),
            ("Nothing was sent. The wallet: nothing was sent", "Nothing new was sent. The wallet: nothing was sent"),
            ("Search failed: x", "Search failed: x"),
        ] {
            XCTAssertEqual(ContactRequestSubmissionOutcome.sayingNothingNewSent(text), expected)
        }
    }

    // MARK: - A read error does not outlive its cause

    func testShouldDropAReadErrorAfterAReadThatSucceeded() {
        XCTAssertNil(AddContactError(text: "x", isOfRead: true).afterRead())
        let refused = AddContactError(text: "Nothing was sent. No funds")
        XCTAssertEqual(refused.afterRead(), refused, "a read says nothing about it")

        for (error, outcome, isOfRead) in [
            (notRead, .failed(notRead.message), true),
            (PlatformWalletError.walletOperation("x"), .privateStoreNotRead, true),
            (PlatformWalletError.walletOperation("x"), .failed("Nothing was sent. x"), false),
        ] as [(Error, ContactRequestSubmissionOutcome, Bool)] {
            XCTAssertEqual(outcome.isFailedRead(error), isOfRead)
        }
    }

    /// The network came back and the request had arrived: what failed until then
    /// goes. What a later tap came to stays.
    func testShouldTellThatTheRequestArrivedFromWhatFailsAfterIt() {
        let error = AddContactError(text: notRead.message, isOfRead: true)
        let held = notes(wait: settling, hasEarlierRequest: true, error: error)
        let arrived = notes(notice: .arrived("Your private request to alice was sent."))
        XCTAssertTrue(arrived.hasArrived(since: held))
        XCTAssertEqual(arrived.rows, [.arrived])

        let after = notes(notice: .arrived("Your private request to alice was sent."), error: error)
        XCTAssertFalse(after.hasArrived(since: arrived))
        XCTAssertEqual(after.rows, [.arrived, .error])
        XCTAssertFalse(notes().hasArrived(since: held), "the hold ended without a request")
    }

    // MARK: - In a form on screen

    private final class Page: ObservableObject {
        @Published var notes: AddContactNotes
        init(_ notes: AddContactNotes) { self.notes = notes }
    }

    private struct PageView: View {
        @ObservedObject var page: Page

        var body: some View {
            Form {
                Section { ForEach(0..<30, id: \.self) { Text("Above \($0)") } }
                AddContactNoteSections(
                    notes: page.notes, isSyncing: false, isChecking: false, onSync: {}, onCheck: {}, onRetry: {})
                Section { ForEach(0..<30, id: \.self) { Text("Below \($0)") } }
            }
            .bringsWaitIntoView(page.notes)
        }
    }

    private var window: UIWindow?

    override func tearDown() async throws { window = nil }

    /// As when a held contact is picked, and when the wallet answers for one.
    func testShouldBringWhatTheContactWaitsForIntoView() async throws {
        let page = Page(notes())
        let window = UIWindow(windowScene: try XCTUnwrap(
            UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first))
        window.rootViewController = UIHostingController(rootView: PageView(page: page))
        window.makeKeyAndVisible()
        self.window = window
        try await Task.sleep(for: .milliseconds(1_000))
        func list(in view: UIView) -> UICollectionView? {
            view as? UICollectionView ?? view.subviews.lazy.compactMap(list(in:)).first
        }
        let form = try XCTUnwrap(list(in: window))
        func assertInView(_ label: String, section: Int = 1, line: UInt = #line) throws {
            let frame = try XCTUnwrap(form.layoutAttributesForItem(at: IndexPath(item: 0, section: section))).frame
            let visible = form.bounds.inset(by: form.adjustedContentInset).insetBy(dx: 0, dy: -1)
            XCTAssertTrue(
                visible.minY <= frame.minY && frame.maxY <= visible.maxY, "\(label): \(frame) in \(visible)", line: line)
        }

        page.notes = notes(wait: settling, hasEarlierRequest: true)
        try await Task.sleep(for: .milliseconds(1_000))
        try assertInView("picked")

        form.contentOffset.y = -form.adjustedContentInset.top
        try await Task.sleep(for: .milliseconds(500))
        page.notes = notes(
            wait: settling, hasEarlierRequest: true, error: .init(text: notRead.message, isOfRead: true))
        try await Task.sleep(for: .milliseconds(1_500))
        try assertInView("asked again, not read")
        try assertInView("the answer to it", section: 2)
    }
}
