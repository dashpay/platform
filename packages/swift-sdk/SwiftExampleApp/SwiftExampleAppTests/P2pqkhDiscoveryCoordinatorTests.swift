import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// When the app searches for post-quantum addresses, and what it says about
/// the last search. The search is a stand-in that ends when the test says so,
/// or as stopped once its stop was used.
@MainActor
final class P2pqkhDiscoveryCoordinatorTests: XCTestCase {
    private typealias State = P2pqkhDiscoveryCoordinator.State

    private let first = Data(repeating: 1, count: 32)
    private let second = Data(repeating: 2, count: 32)
    private let complete = P2pqkhDiscovery(end: .complete, derived: 20, passes: 2, showsEveryCredit: true)

    @MainActor
    private final class Searches {
        struct Failure: LocalizedError { var errorDescription: String? { "no node answered" } }

        var begun: [Data] = []
        var results: [Result<P2pqkhDiscovery, Error>] = []
        var running = 0
        var mostRunning = 0

        /// Waits for a result. Cancelled runs are not modelled: a stop is
        /// seen by the SDK alone, so a test hands over `.stopped` itself.
        func run(_ walletId: Data) async throws -> P2pqkhDiscovery {
            begun.append(walletId)
            running += 1
            mostRunning = max(mostRunning, running)
            defer { running -= 1 }
            while results.isEmpty { try await Task.sleep(for: .milliseconds(2)) }
            return try results.removeFirst().get()
        }
    }

    private func make() -> (P2pqkhDiscoveryCoordinator, Searches) {
        let searches = Searches()
        return (P2pqkhDiscoveryCoordinator { walletId, _ in try await searches.run(walletId) }, searches)
    }

    private func waitUntil(_ what: String, _ condition: () -> Bool) async {
        let deadline = Date().addingTimeInterval(5)
        while !condition(), Date() < deadline {
            try? await Task.sleep(for: .milliseconds(2))
        }
        XCTAssertTrue(condition(), "\(what) did not happen")
    }

    func testShouldSearchEachLoadedWalletOnceAndOneAtATime() async {
        let (coordinator, searches) = make()
        coordinator.searchOnce(walletIds: [first, second])
        coordinator.searchOnce(walletIds: [first, second])
        XCTAssertEqual(coordinator.states, [first: .searching, second: .searching])
        searches.results = [.success(complete), .failure(Searches.Failure())]
        await waitUntil("both ends") { coordinator.states[second] == .failed("no node answered") }
        XCTAssertEqual(coordinator.states[first], .ended(complete))
        XCTAssertEqual(searches.begun, [first, second])
        XCTAssertEqual(searches.mostRunning, 1)

        coordinator.searchOnce(walletIds: [first, second])
        XCTAssertEqual(coordinator.states[first], .ended(complete))
    }

    func testShouldSearchAgainAfterARestoreWhileAnEarlierSearchRuns() async {
        let (coordinator, searches) = make()
        coordinator.searchOnce(walletIds: [first])
        await waitUntil("the first search") { searches.begun.count == 1 }
        coordinator.startSearch(walletId: first)
        // The first one had no recovery phrase to read yet.
        searches.results = [.failure(Searches.Failure())]
        await waitUntil("the second search") { searches.begun.count == 2 }
        XCTAssertEqual(coordinator.states[first], .searching)
        searches.results = [.success(complete)]
        await waitUntil("its end") { coordinator.states[first] == .ended(complete) }
    }

    func testShouldStopInTheBackgroundAndStartAgainAfterIt() async {
        let (coordinator, searches) = make()
        let stopped = P2pqkhDiscovery(end: .stopped, derived: 0, passes: 0, showsEveryCredit: false)
        coordinator.startSearch(walletId: first)
        await waitUntil("the search") { searches.begun.count == 1 }
        coordinator.setInBackground(true)
        searches.results = [.success(stopped)]
        await waitUntil("the stop") { coordinator.states[first] == .ended(stopped) }
        coordinator.startSearch(walletId: second)
        XCTAssertNil(coordinator.states[second], "nothing starts in the background")

        searches.results = [.success(complete), .success(complete)]
        coordinator.setInBackground(false)
        await waitUntil("both ends") {
            coordinator.states == [first: .ended(complete), second: .ended(complete)]
        }
        XCTAssertEqual(searches.begun.count, 3)
    }

    func testShouldNotRepeatASearchThatEndedBeforeItsStopWasSeen() async {
        let (coordinator, searches) = make()
        coordinator.startSearch(walletId: first)
        await waitUntil("the search") { searches.begun.count == 1 }
        coordinator.setInBackground(true)
        searches.results = [.success(complete)]
        await waitUntil("its end") { coordinator.states[first] == .ended(complete) }
        coordinator.setInBackground(false)
        XCTAssertEqual(coordinator.states[first], .ended(complete))
        XCTAssertEqual(searches.begun.count, 1)
    }

    func testShouldStartAPausedSearchAgainThatFailedBeforeItsStopWasSeen() async {
        let (coordinator, searches) = make()
        coordinator.startSearch(walletId: first)
        await waitUntil("the search") { searches.begun.count == 1 }
        coordinator.setInBackground(true)
        searches.results = [.failure(Searches.Failure())]
        await waitUntil("its failure") { coordinator.states[first] == .failed("no node answered") }
        XCTAssertEqual(searches.begun.count, 1, "nothing starts in the background")
        searches.results = [.success(complete)]
        coordinator.setInBackground(false)
        await waitUntil("its end") { coordinator.states[first] == .ended(complete) }
        XCTAssertEqual(searches.begun.count, 2)
    }

    func testShouldSearchAFailedWalletOnceMoreAfterABalancePassSucceededForIt() async {
        let (coordinator, searches) = make()
        let failed = State.failed("no node answered")
        coordinator.searchOnce(walletIds: [first, second])
        searches.results = [.failure(Searches.Failure()), .success(complete)]
        await waitUntil("both ends") { coordinator.states[second] == .ended(complete) }

        coordinator.balancePassSucceeded(for: [])
        coordinator.balancePassSucceeded(for: [second])
        XCTAssertEqual(coordinator.states[first], failed, "no pass succeeded for it")

        coordinator.balancePassSucceeded(for: [first, second])
        XCTAssertEqual(coordinator.states[first], .searching)
        searches.results = [.failure(Searches.Failure())]
        await waitUntil("the retry's end") { coordinator.states[first] == failed }
        XCTAssertEqual(searches.begun, [first, second, first])

        // Every later pass, until a search is asked for.
        coordinator.balancePassSucceeded(for: [first, second])
        XCTAssertEqual(coordinator.states[first], failed, "one retry, not a loop")
        coordinator.startSearch(walletId: first)
        searches.results = [.failure(Searches.Failure())]
        await waitUntil("its end") { searches.begun.count == 4 && coordinator.states[first] == failed }
        coordinator.balancePassSucceeded(for: [first])
        searches.results = [.success(complete)]
        await waitUntil("the last end") { coordinator.states[first] == .ended(complete) }
        XCTAssertEqual(searches.begun.count, 5)
    }

    func testShouldNotEarnASecondRetryByAPauseOfTheFirst() async {
        let (coordinator, searches) = make()
        let failed = State.failed("no node answered")
        let stopped = P2pqkhDiscovery(end: .stopped, derived: 0, passes: 0, showsEveryCredit: false)
        coordinator.startSearch(walletId: first)
        searches.results = [.failure(Searches.Failure())]
        await waitUntil("the failure") { coordinator.states[first] == failed }
        coordinator.balancePassSucceeded(for: [first])
        await waitUntil("the retry") { searches.begun.count == 2 }

        coordinator.setInBackground(true)
        searches.results = [.success(stopped)]
        await waitUntil("the stop") { coordinator.states[first] == .ended(stopped) }
        coordinator.setInBackground(false)
        searches.results = [.failure(Searches.Failure())]
        await waitUntil("the end of the retry") { coordinator.states[first] == failed }

        coordinator.balancePassSucceeded(for: [first])
        XCTAssertEqual(coordinator.states[first], failed)
        XCTAssertEqual(searches.begun.count, 3)
    }

    func testShouldDeleteAWalletWithNoSearchRunningAndForgetIt() async {
        let (coordinator, searches) = make()
        coordinator.searchOnce(walletIds: [first, second])
        await waitUntil("the search") { searches.begun.count == 1 }
        let stopped = P2pqkhDiscovery(end: .stopped, derived: 0, passes: 0, showsEveryCredit: false)
        searches.results = [.success(stopped), .success(stopped)]
        let gone = first
        await coordinator.withSearchesPaused {
            XCTAssertEqual(searches.running, 0)
            XCTAssertEqual(searches.begun.count, 2)
            coordinator.forgetWallet(walletId: gone)
        }
        searches.results = [.success(complete)]
        await waitUntil("the other wallet's end") { coordinator.states[second] == .ended(complete) }
        XCTAssertNil(coordinator.states[first])
        XCTAssertEqual(searches.begun.last, second)
        XCTAssertEqual(searches.begun.count, 3)
    }

    /// Rust says whether the balance may be short, whatever the end.
    func testShouldWarnOfMissingCreditsUnlessRustSaysTheBalanceShowsEveryOne() {
        for end in P2pqkhDiscoveryEnd.allCases {
            for showsEveryCredit in [true, false] {
                let state = State.ended(P2pqkhDiscovery(
                    end: end, derived: 0, passes: 0, showsEveryCredit: showsEveryCredit))
                XCTAssertEqual(State.hint(state) == nil, showsEveryCredit, "\(end)")
                XCTAssertEqual(State.hint(state)?.contains("may be missing credits") ?? true, true)
            }
        }
        XCTAssertNil(State.hint(.searching))
        XCTAssertNotNil(State.hint(nil))
        XCTAssertEqual(State.hint(.failed("no node answered"))?.hasSuffix("no node answered"), true)
    }

    func testShouldOnlyNoteThatTheNetworkHasNoPostQuantumAddressesYet() {
        let dormant = State.ended(P2pqkhDiscovery(
            end: .networkWithoutAddressType, derived: 0, passes: 0, showsEveryCredit: true))
        XCTAssertEqual(State.note(dormant), "This network does not have post-quantum addresses yet.")
        XCTAssertNil(State.hint(dormant))
        XCTAssertEqual(State.summary(dormant), "Nothing to find yet")

        XCTAssertNil(State.note(.ended(complete)))
        XCTAssertEqual(State.summary(.ended(complete)), "Complete")
        let stopped = State.ended(P2pqkhDiscovery(
            end: .stopped, derived: 0, passes: 0, showsEveryCredit: false))
        XCTAssertNil(State.note(stopped))
        XCTAssertEqual(State.summary(stopped), "Not complete")
        for state in [nil, .searching, .failed("no node answered")] as [State?] {
            XCTAssertNil(State.note(state))
        }
    }
}
