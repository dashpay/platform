import DashSDKFFI
import SwiftData
import UIKit
import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

/// Contact codes in the app (TEST_PLAN DP-67): what is said under a code it shows,
/// which requests are listed first, and what goes out after a scan. The wallet
/// makes and reads the codes, and says which requests came from one. No test here
/// reaches a network.
@MainActor
final class ContactCodeTests: XCTestCase {
    private let pair = ContactRequestPair(
        identityId: Data(repeating: 1, count: 32), contactId: Data(repeating: 2, count: 32))
    private let scanned = ContactRequestActivity.Submission(
        kind: .request, way: .privately, contactName: "alice", contactCode: "dash:?du=alice&dapk=x")

    // MARK: - The owner

    private func shown(
        _ kind: ContactCodeKind, recorded: Bool, until: Date = Date(timeIntervalSince1970: 1_800_000_000)
    ) -> ShownContactCode {
        ShownContactCode(code: "dash:?du=bob&dapk=x", validUntil: until, kind: kind, recorded: recorded)
    }

    func testShouldSayUntilWhenACodeIsValidAndWhatItsRequestsBecome() throws {
        for recorded in [true, false] {
            XCTAssertEqual(
                ContactCodeTexts.caption(of: shown(.keyExchangeRequest, recorded: recorded)),
                "Scan to send me a contact request. Valid until "
                    + "\(AppDate.formatted(Date(timeIntervalSince1970: 1_800_000_000))).")
        }
        XCTAssertEqual(
            ContactCodeTexts.requestsNote(of: shown(.keyExchangeRequest, recorded: true)),
            "Private requests that come from it are shown first in Requests. Nothing is paid without a tap on "
                + "Accept.")
        XCTAssertEqual(
            ContactCodeTexts.requestsNote(of: shown(.keyExchangeRequest, recorded: false)),
            "This device could not note this code, so requests from it will arrive as ordinary ones here. The "
                + "code works all the same.")
    }

    /// The text on screen is shortened, and there is no camera to scan the image with:
    /// the button is how a code is passed on, of either kind.
    func testShouldCopyTheWholeCode() {
        let text = "dash:?du=bob&dapk=" + String(repeating: "x", count: 52)
        for kind in [ContactCodeKind.keyExchangeRequest, .olderRequest] {
            let pasteboard = UIPasteboard.withUniqueName()
            defer { UIPasteboard.remove(withName: pasteboard.name) }
            let until = Date().addingTimeInterval(3_600)
            let code = ShownContactCode(code: text, validUntil: until, kind: kind, recorded: false)

            let note = code.copy(to: pasteboard)
            XCTAssertEqual(pasteboard.string, text)
            XCTAssertEqual(pasteboard.numberOfItems, 1)
            XCTAssertEqual(note, "Copied. It can be pasted on this device until \(AppDate.formatted(until)).")
        }
    }

    /// The copy ends with the code: at a time before the code's end, but with an end
    /// that is long over, nothing is left on the pasteboard.
    func testShouldEndTheCopyWithTheCode() {
        let pasteboard = UIPasteboard.withUniqueName()
        defer { UIPasteboard.remove(withName: pasteboard.name) }
        let code = shown(.keyExchangeRequest, recorded: true, until: Date(timeIntervalSince1970: 2_000))
        _ = code.copy(to: pasteboard, at: Date(timeIntervalSince1970: 1_000))
        XCTAssertNil(pasteboard.string)
    }

    /// "Copied" would be untrue then, and what was copied before stays.
    func testShouldNotCopyACodeThatHasExpired() {
        let pasteboard = UIPasteboard.withUniqueName()
        defer { UIPasteboard.remove(withName: pasteboard.name) }
        pasteboard.string = "before"
        let code = shown(.keyExchangeRequest, recorded: true, until: Date(timeIntervalSince1970: 2_000))
        XCTAssertEqual(
            code.copy(to: pasteboard, at: Date(timeIntervalSince1970: 2_000)),
            "This code has expired. Close this page and open it again for a new one.")
        XCTAssertEqual(pasteboard.string, "before")
    }

    /// The other kind has no record on any device, which is no failure to speak of.
    func testShouldLeaveWhatIsSaidUnderTheOtherKindOfCode() {
        XCTAssertEqual(
            ContactCodeTexts.caption(of: shown(.olderRequest, recorded: false)),
            "Scan to send me a contact request — auto-accepted for 1 hour.")
        XCTAssertNil(ContactCodeTexts.requestsNote(of: shown(.olderRequest, recorded: false)))
    }

    func testShouldListTheRequestsFromTheCodeFirstAndEachGroupNewestFirst() throws {
        let context = ModelContext(try DashModelContainer.createInMemory())
        let owner = PersistentIdentity(identityId: pair.identityId, network: .testnet)
        context.insert(owner)
        let rows = [3, 5, 1, 4, 2].map { (sender: UInt8) -> PersistentDashpayContactRequest in
            let row = PersistentDashpayContactRequest(
                owner: owner, contactIdentityId: Data(repeating: sender, count: 32), isOutgoing: false,
                senderKeyIndex: 0, recipientKeyIndex: 0, accountReference: 0, encryptedPublicKey: Data(),
                coreHeightCreatedAt: 0, createdAtMillis: UInt64(sender) * 10)
            context.insert(row)
            return row
        }
        func listed(_ fromCode: [UInt8]) -> [UInt8] {
            incomingRequestsInOrder(rows, fromCode: Set(fromCode.map { Data(repeating: $0, count: 32) }))
                .compactMap(\.contactIdentityId.first)
        }
        XCTAssertEqual(listed([1, 3]), [3, 1, 5, 4, 2])
        XCTAssertEqual(listed([]), [5, 4, 3, 2, 1])
        XCTAssertEqual(listed([5, 9]), [5, 4, 3, 2, 1], "one that is not listed adds nothing")
    }

    /// The wallet's last word counts, and no other: a sender it does not name any
    /// more is an ordinary one, and so is every one when it cannot say.
    func testShouldKeepNoMarkTheWalletDoesNotGive() async {
        let fromCode = RequestsFromCode()
        let (alice, bob) = (Data(repeating: 1, count: 32), Data(repeating: 2, count: 32))
        await fromCode.ask { [alice, bob] }
        XCTAssertEqual(fromCode.senders, [alice, bob])
        await fromCode.ask { [bob] }
        XCTAssertEqual(fromCode.senders, [bob])
        await fromCode.ask { throw PlatformWalletError.walletOperation("busy") }
        XCTAssertEqual(fromCode.senders, [])
    }

    /// A question can wait behind a scan. What is asked meanwhile is asked once after
    /// it, and an older answer never replaces a newer one.
    func testShouldAskOneQuestionAtATimeAndTheLastOneAgain() async {
        let fromCode = RequestsFromCode()
        let (alice, bob) = (Data(repeating: 1, count: 32), Data(repeating: 2, count: 32))
        let (began, gate) = (expectation(description: "asked"), AsyncStream<Void>.makeStream())
        var asked: [String] = []
        let first = Task {
            await fromCode.ask {
                asked.append("first")
                began.fulfill()
                for await _ in gate.stream { break }
                return [alice]
            }
        }
        await fulfillment(of: [began], timeout: 5)
        for name in ["second", "third"] {
            await fromCode.ask {
                asked.append(name)
                return [bob]
            }
        }
        XCTAssertEqual(asked, ["first"], "nothing runs beside it")
        gate.continuation.yield()
        await first.value
        XCTAssertEqual(asked, ["first", "third"])
        XCTAssertEqual(fromCode.senders, [bob])
    }

    // MARK: - Whoever scans it

    /// The wallet says whether the request carries the proof. A public one that does
    /// only closes the sheet, as every public request.
    func testShouldSayAfterAScanWhetherTheRequestShowsThatItCameFromTheCode() {
        func said(_ route: ContactRequestRoute, _ hasProof: Bool?) -> String? {
            ContactCodeTexts.closingNotice(after: scanned, on: route, hasProof: hasProof)?.message
        }
        XCTAssertEqual(
            said(.keyExchange, true), "Sent, with the proof that it came from their code. They have to accept it.")
        XCTAssertEqual(said(.keyExchange, false), "Sent. They will see it as an ordinary request.")
        XCTAssertEqual(said(.classical, false), "Sent. They will see it as an ordinary request.")
        XCTAssertNil(said(.classical, true))
        XCTAssertEqual(
            said(.keyExchange, nil), "Your private request to alice was sent.",
            "a request that was sent is never told as a failure")
        XCTAssertNil(said(.classical, nil))

        let missing = MissingShieldedAddress(reason: .noShieldedAccount, isExpected: false)
        let why = "This contact did not get a shielded address to pay you at, because this identity has no "
            + "shielded account."
        func saidWithout(_ hasProof: Bool?) -> String? {
            ContactCodeTexts.closingNotice(
                after: scanned, on: .classical, hasProof: hasProof, without: missing)?.message
        }
        XCTAssertEqual(saidWithout(false), "Sent. They will see it as an ordinary request. \(why)")
        XCTAssertEqual(saidWithout(true), "Sent. \(why)")
        XCTAssertEqual(saidWithout(nil), "Sent. \(why)")
    }

    /// A name can go to another identity between two looks, so the question names the
    /// identity too: the request goes to that one or to nobody.
    func testShouldAskAboutTheIdentityBehindTheName() {
        let owner = ScannedCodeOwner(username: "alice", identityId: pair.contactId)
        XCTAssertEqual(
            ContactCodeTexts.question(about: owner),
            "This request is private and paid from this wallet's shielded balance. Nothing on chain names either "
                + "of you. alice (identity \(shortIdentityId(pair.contactId))) has to accept it.")
    }

    /// Refused before anything was paid. An earlier request to the first identity that
    /// may have gone through is not touched by it.
    func testShouldSayThatTheNameOfACodeWentToSomebodyElse() async {
        let moved = PlatformWalletError.shieldedTipRecipientMismatch(
            "The username of this contact code now belongs to identity x",
            payment: PlatformPaymentClass(delivery: .notSent, isRetryable: false))
        let outcome = ContactRequestSubmissionOutcome.of(moved, sentOn: .keyExchange)
        XCTAssertEqual(outcome, .failed(ContactCodeTexts.nameMoved))
        XCTAssertEqual(outcome.mark, .failed)
        XCTAssertNil(ContactRequestClosingNotice.after(outcome, error: moved), "the sheet stays open")
        XCTAssertEqual(
            ContactCodeTexts.nameMoved,
            "Nothing was sent. The username of this code belongs to somebody else now. Scan the code again to see "
                + "whom a request would go to.")

        let activity = ContactRequestActivity()
        XCTAssertTrue(activity.begin(pair, .sending(scanned)))
        try? await activity.tracking(pair) { () -> Void in
            throw PlatformWalletError.shieldedSpendUnconfirmed("x", payment: .maybeSent)
        }
        activity.end(pair)
        XCTAssertTrue(activity.begin(pair, .sending(scanned)))
        try? await activity.tracking(pair) { () -> Void in throw moved }
        activity.keepRefusal(outcome, error: moved, of: pair, holds: PrivateRepliesPendingSnapshot(), isRetry: true)
        activity.end(pair)
        XCTAssertEqual(activity.heldSubmission(of: pair), scanned)
    }

    /// Every first request through a key exchange goes out by one function, which
    /// remembers what may be paid for. One from a code is sent from the code, now and
    /// when the wallet is asked again: another call would carry no proof.
    func testShouldSendAScannedRequestFromItsCode() async {
        let manager = PlatformWalletManager.makeForTesting(handle: 0x7FFF_FD51, calls: teardown)
        var admitted: [String] = []
        manager.nativeOpAdmissionObserver = { admitted.append($0) }
        let wallet = ManagedPlatformWallet(handle: NULL_HANDLE, walletId: Data(repeating: 9, count: 32))
        let typed = ContactRequestActivity.Submission(kind: .request, way: .privately, contactName: "alice")
        for submission in [scanned, typed] {
            do {
                _ = try await manager.sendThroughKeyExchange(submission, wallet: wallet, of: pair)
                XCTFail("Rust knows no such manager")
            } catch {
                XCTAssertEqual((error as? PlatformWalletError)?.delivery, .notSent, "\(error)")
            }
        }
        XCTAssertEqual(admitted, ["sendKeyExchangeContactRequestFromCode", "sendKeyExchangeContactRequest"])
        XCTAssertNil(ContactRequestActivity.shared.heldSubmission(of: pair), "nothing was paid for")
        await manager.shutdown()
    }

    private var teardown: PlatformWalletNativeTeardownCalls {
        let ok: PlatformWalletNativeTeardownCalls.Call = { _ in
            PlatformWalletFFIResult(code: PLATFORM_WALLET_FFI_RESULT_CODE_SUCCESS, message: nil)
        }
        return PlatformWalletNativeTeardownCalls(
            spvStop: ok, platformAddressSyncStop: ok, shieldedSyncStop: ok, dashPaySyncStop: ok, dpnsSyncStop: ok,
            destroy: ok)
    }

    /// What "Ask the wallet again" repeats holds the code. It is in memory alone:
    /// after the app was ended nothing is offered to send, and the wallet's hold
    /// stands until the request is read back.
    func testShouldRepeatAScannedRequestWithItsCodeAndOfferNoneAfterARestart() async {
        let unconfirmed = PlatformWalletError.shieldedSpendUnconfirmed("x", payment: .maybeSent)
        var held = PrivateRepliesPendingSnapshot()
        held.record(
            ContactRequestHolds(privatelyHeld: [pair.contactId], keyExchangeHeld: [pair.contactId]),
            for: [pair.contactId])

        let activity = ContactRequestActivity()
        XCTAssertTrue(activity.begin(pair, .sending(scanned)))
        try? await activity.tracking(pair) { () -> Void in throw unconfirmed }
        activity.keepRefusal(.mayHaveGoneThrough, error: unconfirmed, of: pair, holds: held)
        activity.end(pair)
        XCTAssertEqual(activity.heldSubmission(of: pair)?.contactCode, "dash:?du=alice&dapk=x")
        XCTAssertEqual(
            activity.offers(pair, holds: held, sentThroughKeyExchange: false),
            ContactRequestOffers(submit: false, retry: true))

        let restarted = ContactRequestActivity()
        XCTAssertEqual(restarted.offers(pair, holds: held, sentThroughKeyExchange: false), ContactRequestOffers())
        XCTAssertEqual(
            restarted.refusalOfFirstRequest(to: pair, on: .keyExchange, holds: held, sentThroughKeyExchange: false),
            ContactRequestSubmissionOutcome.keyExchangeRequestPendingMessage, "another scan of the code")
    }
}
