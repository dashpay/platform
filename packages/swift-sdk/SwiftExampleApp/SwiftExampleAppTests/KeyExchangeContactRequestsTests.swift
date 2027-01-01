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

    /// The wallet says whether requests may be missing. What it counted beside that
    /// only chooses the words.
    func testShouldTakeFromTheWalletAloneWhetherRequestsMayBeMissing() {
        typealias Notice = KeyExchangeContactRefreshNotice
        for (disposition, isLocked, unsaved, text) in [
            (.complete, false, 0, nil),
            (.complete, true, 1, nil),
            (.readAgain, false, 0, Notice.notCompleteMessage),
            (.blocked, false, 0, Notice.blockedMessage),
            (.blocked, true, 1, Notice.secureStoreLockedMessage),
            (.readAgain, false, 1, "Contact requests for 1 identity were read but not saved. Pull to refresh again."),
            (.readAgain, false, 2, "Contact requests for 2 identities were read but not saved. Pull to refresh again."),
        ] as [(KeyExchangeReadDisposition, Bool, UInt32, String?)] {
            XCTAssertEqual(
                Notice.notice(of: disposition, secureStoreLocked: isLocked, unpersistedIdentityCount: unsaved), text)
        }
        XCTAssertEqual(
            PrivateContactRefreshNotice.notice(unpersistedIdentityCount: 0, isComplete: false),
            Notice.notCompleteMessage)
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
        missed: PublicRequestsMissed = .init(),
        publicError: Error? = nil,
        privateIssue: ContactRequestReadIssue? = nil,
        settles: Bool = false,
        settleFailure: String? = nil,
        in reads: ContactRequestReads? = nil
    ) async -> (states: [AnyHashable: State], calls: [String], outcome: ContactRequestReads.Outcome) {
        let reads = reads ?? ContactRequestReads()
        var made: [String] = []
        let calls = ContactRequestReadCalls(
            loadedIdentities: {
                made.append("loaded")
                guard let loaded else { throw PlatformWalletError.walletOperation("busy") }
                return loaded
            },
            syncEveryWallet: { made.append("every") },
            syncPublicRequests: {
                made.append("public")
                if let publicError { throw publicError }
                return missed
            },
            syncOlderPrivateRequests: { made.append("older"); return nil },
            settleByShieldedSync: settles ? { @MainActor in made.append("shielded"); return settleFailure } : nil,
            syncKeyExchangeRequests: { made.append("key exchanges"); return privateIssue })
        let outcome = await reads.read(for: Set(identities.keys)) { await calls.read(for: identities) }
        return (identities.keys.reduce(into: [:]) { $0[$1] = reads.state(of: $1) }, made, outcome)
    }

    /// The syncs that can settle a request, in the order each needs: a request that the older
    /// store gave back is settled by the shielded sync after it, and the read of the key
    /// exchanges has to reach the payments that sync found.
    func testShouldRunEverySyncThatCanSettleARequestInOrder() async {
        let settled = await refresh(settles: true)
        XCTAssertEqual(settled.calls, ["loaded", "every", "older", "shielded", "key exchanges", "public"])
        XCTAssertNil(settled.outcome.settleFailure)
        XCTAssertEqual(settled.outcome.readPrivately, Set(identities.keys))

        let failed = await refresh(settles: true, settleFailure: "still running")
        XCTAssertEqual(failed.calls, settled.calls, "the reads go on")
        XCTAssertEqual(failed.outcome.settleFailure, "still running")
        XCTAssertEqual(failed.states, ["row a": .complete, "row b": .complete], "the requests were read")

        let read = await refresh()
        XCTAssertEqual(read.calls, ["loaded", "every", "older", "key exchanges", "public"], "nothing waits")
    }

    /// **Check again** beside a public request says why that could not be checked. Beside a
    /// private one a public read that failed says nothing.
    func testShouldSayWhyWhatTheContactWaitsForWasNotSettled() async {
        for read in [
            await refresh(publicError: offline, settles: true),
            await refresh(missed: .init(notRead: [Data([1])]), settles: true),
        ] {
            XCTAssertNotNil(read.outcome.settleFailure(of: "row a", isPublic: true))
            XCTAssertNil(read.outcome.settleFailure(of: "row a", isPublic: false))
        }
        let stopped = await refresh(settles: true, settleFailure: "still running")
        for isPublic in [true, false] {
            XCTAssertEqual(stopped.outcome.settleFailure(of: "row a", isPublic: isPublic), "still running")
        }
    }

    /// Public requests that could not be read are no word about the private ones.
    func testShouldTellTheReadOfThePrivateRequestsFromThatOfThePublicOnes() async {
        for read in [
            await refresh(), await refresh(publicError: offline), await refresh(missed: .init(notRead: [Data([1])])),
            await refresh(missed: .init(notSaved: [Data([1])])), await refresh(missed: .init(isAll: true)),
        ] {
            XCTAssertNil(read.outcome.textOfPrivateRead(of: "row a"), "\(read.states)")
        }
        let failed = await refresh(privateIssue: .known("left some"))
        XCTAssertEqual(failed.outcome.textOfPrivateRead(of: "row a"), "left some")
        let notLoaded = await refresh(loaded: [Data([2])])
        XCTAssertFalse(notLoaded.outcome.readPrivately.contains("row a"), "read for another identity")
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

    /// The public read goes on past an identity it could not read, and succeeds.
    /// Only the ones it covered were read, and only they may say "none".
    func testShouldNotCountAPublicReadForAnIdentityItMissed() async {
        let plain = "Contact requests could not be read, so this list may be incomplete. Platform "
        let notRead = plain + "did not answer for this identity. Try again in a moment."
        let noneRead = plain + "answered for none of this wallet's identities. Try again in a moment."
        let missed = await refresh(missed: .init(notRead: [Data([2])]))
        XCTAssertEqual(missed.states, ["row a": .complete, "row b": .failed(notRead)])

        let unsaved = await refresh(missed: .init(notSaved: [Data([1])]))
        XCTAssertEqual(
            unsaved.states,
            ["row a": .incomplete("Contact requests for 1 identity were read but not saved. Pull to refresh again."),
             "row b": .complete])

        // Platform answered for none: the read succeeds all the same
        let none = await refresh(missed: .init(isAll: true))
        XCTAssertEqual(none.states, ["row a": .failed(noneRead), "row b": .failed(noneRead)])

        // Beside what the private stores left
        let both = await refresh(missed: .init(notRead: [Data([2])]), privateIssue: .known("left some"))
        XCTAssertEqual(both.states, ["row a": .incomplete("left some"), "row b": .failed("\(notRead)\nleft some")])

        let notLoaded = await refresh(loaded: [Data([1])], missed: .init(notRead: [Data([2])]))
        XCTAssertEqual(notLoaded.states["row b"], .notRead)
    }

    /// The DashPay sync of every wallet does not say which identities it read, so
    /// every refresh reads the public requests of this wallet, also after a
    /// private read that failed.
    func testShouldReadThePublicRequestsInEveryRefresh() async {
        for issue in [nil, .failed("x", reading: "y")] as [ContactRequestReadIssue?] {
            let ran = await refresh(privateIssue: issue)
            XCTAssertEqual(ran.calls, ["loaded", "every", "older", "key exchanges", "public"])
        }
        let failed = await refresh(publicError: offline)
        XCTAssertEqual(
            failed.states["row a"],
            .failed("Contact requests could not be read, so this list may be incomplete. "
                + PlatformRefusalText.describe(offline)))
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
