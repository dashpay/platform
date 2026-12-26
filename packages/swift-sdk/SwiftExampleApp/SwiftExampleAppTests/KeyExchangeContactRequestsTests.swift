import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// What the DashPay tab says of reading contact requests through a key exchange
/// (protocol version 16). Rust reads them; the app only words the outcome.
@MainActor
final class KeyExchangeContactRequestsTests: XCTestCase {
    func testShouldStayQuietWhenTheNetworkHasNoKeyExchangesYet() {
        XCTAssertNil(ContactRequestReadIssue(
            PlatformWalletError.protocolVersionNotActive("needs protocol version 16")))
    }

    func testShouldTellTheUserOnlyWhatTheyCanActOn() {
        XCTAssertNil(KeyExchangeContactRefreshNotice.notice(
            secureStoreLocked: false, unpersistedIdentityCount: 0, isComplete: true))
        XCTAssertEqual(
            KeyExchangeContactRefreshNotice.notice(
                secureStoreLocked: false, unpersistedIdentityCount: 1, isComplete: false),
            "Contact requests for 1 identity were read but not saved. Pull to refresh again.")
        XCTAssertEqual(
            KeyExchangeContactRefreshNotice.notice(
                secureStoreLocked: true, unpersistedIdentityCount: 1, isComplete: false),
            KeyExchangeContactRefreshNotice.secureStoreLockedMessage)
    }

    /// Rust left some for later and names no reason the user can act on: said
    /// all the same, or an empty list would read as "there are none".
    func testShouldSayThatAReadLeftSomeForLater() {
        XCTAssertEqual(
            KeyExchangeContactRefreshNotice.notice(
                secureStoreLocked: false, unpersistedIdentityCount: 0, isComplete: false),
            KeyExchangeContactRefreshNotice.notCompleteMessage)
        XCTAssertEqual(
            PrivateContactRefreshNotice.notice(unpersistedIdentityCount: 0, isComplete: false),
            KeyExchangeContactRefreshNotice.notCompleteMessage)
    }

    // MARK: - How far the requests were read

    private typealias State = ContactRequestReads.State
    private typealias Outcome = ContactRequestReads.Outcome

    private let missing = ContactRequestReadNotice([.known("some are missing")])

    /// The list is empty until the first read ended, which takes a while: it
    /// says so, and "none" only after a read that went to the end.
    func testShouldCallAListCompleteOnlyAfterAReadToTheEnd() async {
        let reads = ContactRequestReads()
        XCTAssertEqual(reads.state(of: "a"), .notRead)
        await reads.read(for: ["a"]) {
            XCTAssertEqual(reads.state(of: "a"), .reading)
            return Outcome(readFor: ["a"], notice: missing)
        }
        XCTAssertEqual(reads.state(of: "a"), .incomplete("some are missing"))
        await reads.read(for: ["a"]) { Outcome(readFor: ["a"], notice: nil) }
        XCTAssertEqual(reads.state(of: "a"), .complete)
        XCTAssertEqual(reads.state(of: "b"), .notRead, "another identity's list")

        // Another read starts while one runs, and the first one ends
        await reads.read(for: ["a"]) {
            await reads.read(for: ["a"]) { Outcome(readFor: ["a"], notice: nil) }
            XCTAssertEqual(reads.state(of: "a"), .reading, "one still runs")
            return Outcome(readFor: ["a"], notice: nil)
        }
        XCTAssertEqual(reads.state(of: "a"), .complete)
    }

    /// A slow read ends after one that started later: its answer is the older one.
    func testShouldKeepTheAnswerOfTheReadThatStartedLast() async {
        let reads = ContactRequestReads()
        await reads.read(for: ["a", "b"]) {
            await reads.read(for: ["a"]) { Outcome(readFor: ["a"], notice: nil) }
            return Outcome(readFor: ["a", "b"], notice: missing)
        }
        XCTAssertEqual(reads.state(of: "a"), .complete)
        XCTAssertEqual(reads.state(of: "b"), .incomplete("some are missing"), "read by the first one alone")
        await reads.read(for: ["a"]) { Outcome(readFor: ["a"], notice: missing) }
        XCTAssertEqual(reads.state(of: "a"), .incomplete("some are missing"), "the next one counts")
    }

    func testShouldNeverLeaveAnEmptyListWithoutAWordOrAControl() {
        for state in [State.notRead, .reading, .incomplete("why"), .failed("why")] {
            XCTAssertNotNil(state.text(isListEmpty: true), "\(state)")
        }
        XCTAssertNil(State.complete.text(isListEmpty: true), "the list says that there are none")
        XCTAssertEqual(State.notRead.control(isListEmpty: true), "Read now")
        for state in [State.incomplete("why"), .failed("why")] {
            for isListEmpty in [true, false] {
                XCTAssertEqual(state.text(isListEmpty: isListEmpty), "why")
                XCTAssertEqual(state.control(isListEmpty: isListEmpty), "Read again")
            }
        }
        XCTAssertNil(State.notRead.text(isListEmpty: false), "stored rows are shown as before")
        XCTAssertEqual(State.failed("why").identifier, "dashpay.requests.readFailed")
        XCTAssertEqual(State.incomplete("why").identifier, "dashpay.requests.privateRefreshNotice")
        XCTAssertEqual(State.failed("why").mark, .failed)
        XCTAssertEqual(State.incomplete("why").mark, .unsettled)
        XCTAssertNil(State.reading.mark)
    }

    // MARK: - What one refresh came to

    private let identities: [AnyHashable: Data] = ["row a": Data([1]), "row b": Data([2])]
    private let offline = PlatformWalletError.walletOperation("no node answered")

    /// The state of each identity after one refresh with these answers, and the
    /// calls it made.
    private func refresh(
        loaded: [Data]? = [Data([1]), Data([2])],
        everyWallet: Bool = true,
        publicError: Error? = nil,
        privateIssues: [ContactRequestReadIssue] = [],
        in reads: ContactRequestReads? = nil
    ) async -> (states: [AnyHashable: State], calls: [String]) {
        let reads = reads ?? ContactRequestReads()
        var made: [String] = []
        let calls = ContactRequestReadCalls(
            loadedIdentities: {
                made.append("loaded")
                guard let loaded else { throw PlatformWalletError.walletOperation("busy") }
                return loaded
            },
            syncEveryWallet: { made.append("every"); return everyWallet },
            syncPublicRequests: { made.append("public"); if let publicError { throw publicError } },
            syncPrivateRequests: { made.append("private"); return privateIssues })
        await reads.read(for: Set(identities.keys)) { await calls.read(for: identities) }
        return (identities.keys.reduce(into: [:]) { $0[$1] = reads.state(of: $1) }, made)
    }

    /// Rust answers a read that had no identity to read for as one that left
    /// nothing: that says nothing about an identity loaded since.
    func testShouldNotCountAReadForAnIdentityTheWalletHadNotLoaded() async {
        let one = await refresh(loaded: [Data([1])])
        XCTAssertEqual(one.states, ["row a": .complete, "row b": .notRead])
        XCTAssertEqual(one.calls.first, "loaded", "asked before anything is read")
        for loaded in [[], nil] as [[Data]?] {
            let none = await refresh(loaded: loaded)
            XCTAssertEqual(none.states, ["row a": .notRead, "row b": .notRead])
        }
    }

    /// The public requests come with the DashPay sync. It names no wallet and no
    /// reason when it failed, or ran for another caller: this wallet is asked.
    func testShouldSayWhenThePublicRequestsCouldNotBeRead() async {
        let ran = await refresh(publicError: offline)
        XCTAssertEqual(ran.states["row a"], .complete)
        XCTAssertEqual(ran.calls, ["loaded", "every", "private"], "nothing is read twice")
        let offlineToo = await refresh(everyWallet: false, privateIssues: [.failed("x", reading: "y")])
        XCTAssertEqual(offlineToo.calls, ["loaded", "every", "private"], "one failure is enough to say")

        let reads = ContactRequestReads()
        let failed = await refresh(everyWallet: false, publicError: offline, in: reads)
        XCTAssertEqual(
            failed.states["row a"],
            .failed("Contact requests could not be read, so this list may be incomplete. "
                + PlatformRefusalText.describe(offline)))

        let another = await refresh(everyWallet: false, in: reads)
        XCTAssertEqual(another.states["row a"], .complete, "only another wallet failed")
        XCTAssertEqual(another.calls, ["loaded", "every", "private", "public"])
    }

    /// Entries that arrived while a read ran may be other people's. One more
    /// read tells; a third is the user's to ask for.
    func testShouldReadOnceMoreOnlyWhereNewerEntriesWereLeft() async throws {
        for (answers, expected) in [
            (["left newer", "complete", "never"], ["left newer", "complete"]),
            (["left newer", "left newer", "never"], ["left newer", "left newer"]),
            (["left others", "never"], ["left others"]),
            (["complete", "never"], ["complete"]),
        ] {
            var made: [String] = []
            let result = try await ContactRequestReadCalls.readingNewerEntries(
                { made.append(answers[made.count]); return made.last ?? "" },
                leftOnlyNewer: { $0 == "left newer" })
            XCTAssertEqual(made, expected)
            XCTAssertEqual(result, expected.last)
        }
    }

    func testShouldSayEachSentenceOnce() throws {
        let left = ContactRequestReadIssue.known(KeyExchangeContactRefreshNotice.notCompleteMessage)
        let both = ContactRequestReadNotice([left, left])
        XCTAssertEqual(both?.text, KeyExchangeContactRefreshNotice.notCompleteMessage)
        XCTAssertEqual(both?.isFailure, false)
        XCTAssertNil(ContactRequestReadNotice([]))

        // Offline every read fails, each with a text of its own
        let failure = try XCTUnwrap(ContactRequestReadIssue(offline, reading: "Private requests"))
        let all = ContactRequestReadNotice([failure, left, .failed("another", reading: "x"), failure])
        XCTAssertEqual(
            all?.text,
            "Contact requests could not be read, so this list may be incomplete. "
                + PlatformRefusalText.describe(offline))
        XCTAssertEqual(all?.isFailure, true)
        XCTAssertEqual(
            failure.text, "Private requests could not be read: " + PlatformRefusalText.describe(offline),
            "Add Contact and a contact's page have no list")
    }

    /// A reason the app has words for keeps them, whichever store gave it and
    /// beside another failure too.
    func testShouldKeepItsOwnWordsForAReasonItKnows() throws {
        let locked = ContactRequestReadIssue.known(KeyExchangeContactRefreshNotice.secureStoreLockedMessage)
        XCTAssertEqual(
            ContactRequestReadNotice([.failed("x", reading: "y"), locked])?.text,
            "Contact requests could not be read, so this list may be incomplete. x\n"
                + KeyExchangeContactRefreshNotice.secureStoreLockedMessage)
        for reading in ["Private requests", "Contact requests"] {
            let phrase = try XCTUnwrap(ContactRequestReadIssue(
                PlatformWalletError.signingKeyUnavailable("signer_error:key_unavailable: x"), reading: reading))
            let notice = ContactRequestReadNotice([phrase])
            XCTAssertEqual(notice?.text, phrase.text)
            XCTAssertEqual(notice?.text.contains("recovery phrase is not stored"), true)
            XCTAssertEqual(notice?.text.contains("signer_error"), false)
            XCTAssertEqual(notice?.isFailure, false)
        }
    }
}
