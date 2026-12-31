import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// What the DashPay screens make of the route Rust names for a contact: the
/// order the wallet needs, what they say of each route, and how a send or an
/// accept through a key exchange that threw is shown. No test here reaches a
/// network.
@MainActor
final class ContactRequestRoutesTests: XCTestCase {
    private let contact = Data(repeating: 1, count: 32)

    private var notSent: PlatformPaymentClass {
        PlatformPaymentClass(delivery: .notSent, isRetryable: false)
    }

    private var notRead: PlatformWalletError {
        .privateContactStoreNotRead(
            "not read", payment: PlatformPaymentClass(delivery: .notSent, isRetryable: true))
    }

    // MARK: - Sync, then route

    func testShouldReadTheRequestsBeforeEveryRoute() async throws {
        var calls: [String] = []
        for _ in 0..<2 {
            let route = try await ContactRequestRouteReader.read(
                sync: { calls.append("sync"); return nil },
                route: { calls.append("route"); return .keyExchange })
            XCTAssertEqual(route, .keyExchange)
        }
        XCTAssertEqual(calls, ["sync", "route", "sync", "route"])
    }

    /// Rust says whether the route needs the read, so one that failed does not
    /// stop a route that can be named without it.
    func testShouldTakeTheRouteRustNamesAlthoughTheReadIsUnfinished() async throws {
        let route = try await ContactRequestRouteReader.read(
            sync: { .init(problem: "locked", rest: "") }, route: { .classical })
        XCTAssertEqual(route, .classical)
    }

    func testShouldSayWhyTheReadIsUnfinishedWhereTheRouteNeedsIt() async {
        let locked = ContactReadError(message: "locked. Nothing was sent.", messageOfRead: "locked")
        for (unfinished, expected, ofRead) in [
            (locked, "locked. Nothing was sent.", "locked"),
            (nil, ContactRequestSubmissionOutcome.privateStoreNotReadMessage,
             "Still reading private contact requests. Try again in a moment."),
        ] as [(ContactReadError?, String, String)] {
            do {
                _ = try await ContactRequestRouteReader.read(
                    sync: { unfinished }, route: { throw self.notRead })
                XCTFail("Rust refused the route")
            } catch {
                XCTAssertEqual(PlatformRefusalText.describe(error), expected)
                XCTAssertEqual(ContactReadError.text(ofRead: error), ofRead)
            }
        }
    }

    /// With Platform unreachable the wallet's own text is a bare transport
    /// error: it may follow the plain words, never stand alone.
    func testShouldSayInPlainWordsThatTheRouteCouldNotBeRead() async {
        let raw = "SDK error: Dapi client error: transport error: ConnectionRefused"
        let plain = "Your contact requests could not be read, so nothing was sent. Try again. "
        for error in [
            PlatformWalletError.walletOperation(raw),
            .walletOperation(raw, payment: .maybeSent),
            .identityNotFound(raw),
        ] {
            do {
                _ = try await ContactRequestRouteReader.read(sync: { nil }, route: { throw error })
                XCTFail("the route failed")
            } catch {
                let shown = PlatformRefusalText.describe(error)
                XCTAssertTrue(shown.hasPrefix(plain), shown)
                XCTAssertTrue(shown.contains(raw), shown)
                XCTAssertEqual(
                    ContactRequestSubmissionOutcome.of(error, sentOn: nil), .failed(shown),
                    "every screen shows the same words, once")
                let ofRead = ContactReadError.text(ofRead: error)
                XCTAssertTrue(ofRead.hasPrefix("Your contact requests could not be read. Try again. "), ofRead)
                XCTAssertTrue(ofRead.contains(raw), ofRead)
            }
        }
    }

    func testShouldSayInPlainWordsThatANameCouldNotBeLookedUp() {
        let shown = ContactRequestRouteReader.nameNotLookedUp(
            "alice", after: PlatformWalletError.walletOperation("transport error", payment: .maybeSent)).message
        XCTAssertTrue(
            shown.hasPrefix("alice could not be looked up, so nothing was sent. Try again. "), shown)
        XCTAssertTrue(shown.contains("transport error"), shown)
    }

    func testShouldStayQuietAboutANetworkWithoutKeyExchanges() {
        XCTAssertNil(ContactRequestRouteReader.unfinished(
            after: PlatformWalletError.protocolVersionNotActive("needs protocol version 16")))
        XCTAssertNil(ContactRequestRouteReader.unfinished(
            .readAgain, secureStoreLocked: false, unpersistedIdentityCount: 0))
        for text in [
            ContactRequestRouteReader.unfinished(.blocked, secureStoreLocked: true, unpersistedIdentityCount: 0),
            ContactRequestRouteReader.unfinished(.readAgain, secureStoreLocked: false, unpersistedIdentityCount: 1),
            ContactRequestRouteReader.unfinished(.blocked, secureStoreLocked: false, unpersistedIdentityCount: 0),
            ContactRequestRouteReader.unfinished(
                after: PlatformWalletError.walletOperation("no node answered")),
        ] {
            XCTAssertTrue(text?.message.contains("othing was sent") == true, text?.message ?? "nil")
            XCTAssertFalse(text?.messageOfRead.contains("sent") == true, "no tap asked to send")
        }
    }

    /// Code 31, which Rust classes as maybe sent although the read pays for
    /// nothing. It is said as what it is, and with no advice to try again.
    func testShouldSayThatTheRecoveryPhraseIsMissing() {
        let error = PlatformWalletError.signingKeyUnavailable(
            "signer_error:key_unavailable: x", payment: .maybeSent)
        for text in [
            ContactRequestRouteReader.unfinished(after: error)?.message,
            ContactRequestRouteReader.unfinished(after: error)?.messageOfRead,
            ContactRequestReadIssue(error, reading: "Private requests")?.text,
        ] {
            XCTAssertTrue(text?.contains("recovery phrase is not stored") == true, text ?? "nil")
            for wrong in ["signer_error", "ry again", "may have gone through"] {
                XCTAssertFalse(text?.contains(wrong) == true, text ?? "nil")
            }
        }
    }

    // MARK: - The request an accept answers

    /// The read before the route can find our own reply. The request is then
    /// gone because it is answered, not because the wallet lost it.
    func testShouldTakeARequestThatIsGoneAsAnsweredOnlyForAContact() {
        for (isContact, expected) in [(true, "answered"), (false, "missing")] {
            let found = RequestToAccept<String>.find(incoming: { nil }, isContact: { isContact })
            switch found {
            case .answered: XCTAssertEqual("answered", expected)
            case .missing: XCTAssertEqual("missing", expected)
            case .waiting(let request): XCTFail("there is no request, got \(request)")
            }
        }
    }

    /// One that waits is accepted, also from a contact who sent a new one.
    func testShouldAcceptARequestThatStillWaits() {
        var asked = false
        let found = RequestToAccept<String>.find(
            incoming: { "theirs" }, isContact: { asked = true; return true })
        guard case .waiting("theirs") = found else { return XCTFail("\(found)") }
        XCTAssertFalse(asked)
    }

    func testShouldNotTakeAFailedReadForAnAnswer() {
        let error = PlatformWalletError.walletOperation("read failed")
        XCTAssertThrowsError(try RequestToAccept<String>.find(
            incoming: { throw error }, isContact: { true }))
        XCTAssertThrowsError(try RequestToAccept<String>.find(
            incoming: { nil }, isContact: { throw error }))
    }

    // MARK: - What a route shows

    func testShouldSayWhenARequestIsPrivateAndPaid() {
        XCTAssertNil(ContactRequestRoute.classical.note)
        XCTAssertNil(ContactRequestRoute.classical.missingKeys)
        XCTAssertNil(ContactRequestRoute.keyExchange.missingKeys)
        let note = ContactRequestRoute.keyExchange.note
        XCTAssertTrue(note?.contains("private") == true && note?.contains("shielded balance") == true)
    }

    /// Each missing pair has a card of its own on the DashPay tab, and the
    /// text names the one that adds it.
    func testShouldPointToTheCardThatAddsTheMissingKeys() {
        for (route, kind) in [
            (ContactRequestRoute.keyExchangeKeysMissing, DashPayKeysKind.keyExchange),
            (.classicalKeysMissing, .classical),
        ] {
            XCTAssertEqual(route.missingKeys, kind)
            XCTAssertTrue(route.note?.contains(kind.title) == true, route.note ?? "nil")
        }
    }

    /// The accept from Add Contact's collision alert is paid for on a key
    /// exchange route, whatever the toggle of the older kinds says.
    func testShouldSayThatACollisionAcceptThroughAKeyExchangeIsPaid() {
        for sendPrivately in [true, false] {
            let accept = CollisionAccept.of(
                route: .keyExchange, repliesPrivately: false, sendPrivately: sendPrivately)
            XCTAssertEqual(accept, .throughKeyExchange)
            XCTAssertTrue(accept.isPaidFromShieldedBalance)
            XCTAssertEqual(accept.buttonTitle, CollisionAccept.privateReply.buttonTitle)
            XCTAssertEqual(accept.message, CollisionAccept.privateReply.message)
        }
    }

    /// Whichever private kind the request is: an older one is paid for as one
    /// through a key exchange is.
    func testShouldAskBeforeEveryAcceptThatIsPaidFromTheShieldedBalance() {
        for (route, accept) in [
            (ContactRequestRoute.keyExchange, CollisionAccept.throughKeyExchange),
            (.classical, .privateReply),
        ] {
            XCTAssertEqual(AcceptStep.next(on: route, agreedTo: nil) { true }, .ask(accept))
            XCTAssertEqual(AcceptStep.next(on: route, agreedTo: accept) { true }, .send(accept))
        }
        XCTAssertEqual(
            AcceptStep.next(on: .classical, agreedTo: nil) { false }, .send(.publicReply),
            "an ordinary document fee needs no question")
    }

    /// The wallet found a private request only during a public accept, about which
    /// nobody was asked: it sends and pays nothing, and the next tap asks.
    func testShouldSayWhyAPublicAcceptOfAPrivateRequestSentNothing() {
        let refused = PlatformWalletError.privateContactRequestNeedsPrivateReply("raw", payment: notSent)
        XCTAssertEqual(
            ContactRequestSubmissionOutcome.of(refused, sentOn: .classical),
            .failed("Nothing was sent. " + ContactRequestSubmissionOutcome.needsPrivateReplyMessage))
    }

    /// A private send that found the earlier public request delivered sent and
    /// paid nothing: the app says the connection is public already.
    func testShouldSayThatTheEarlierPublicRequestArrivedWhenAPrivateSendIsRefusedForIt() {
        let refused = PlatformWalletError.publicContactRequestAlreadyDelivered("raw", payment: notSent)
        XCTAssertEqual(
            ContactRequestSubmissionOutcome.of(refused, sentOn: .classical),
            .failed("Nothing was sent. " + ContactRequestSubmissionOutcome.publicRequestDeliveredMessage))
    }

    func testShouldSendNoReplyThatTheUserDidNotAgreeTo() {
        let changed = AcceptStep.stop(ContactRequestRoute.changedMessage)
        XCTAssertEqual(AcceptStep.next(on: .classical, agreedTo: .throughKeyExchange) { true }, changed)
        XCTAssertEqual(AcceptStep.next(on: .keyExchange, agreedTo: .privateReply) { true }, changed)
        for route in [ContactRequestRoute.keyExchangeKeysMissing, .classicalKeysMissing] {
            XCTAssertEqual(
                AcceptStep.next(on: route, agreedTo: nil) { true }, .stop(route.note ?? "no note"))
        }
        XCTAssertThrowsError(
            try AcceptStep.next(on: .classical, agreedTo: nil) {
                throw PlatformWalletError.walletOperation("closed")
            },
            "it is not known whether it is paid for")
    }

    /// A rotation pays every time, which only its warning says.
    func testShouldWarnThatARotationPaysAgain() {
        let warning = KeyExchangeRotationSection.warning(contactName: "alice")
        XCTAssertTrue(warning.contains("alice"))
        XCTAssertTrue(warning.contains("paid again each time"))
    }

    /// The new texts name a contact without a known name by its base58 id, as
    /// the tab names identities. The contact rows keep theirs.
    func testShouldNameAnUnknownContactByItsShortIdentityId() {
        let id = Data(repeating: 7, count: 32)
        let short = shortIdentityId(id)
        XCTAssertEqual(short, String(id.toBase58String().prefix(12)) + "…")
        XCTAssertFalse(id.toHexString().hasPrefix(String(short.dropLast())))
        XCTAssertNil(dashPayKnownContactName(alias: " ", profileDisplayName: nil, dpnsLabel: ""))
        XCTAssertEqual(
            dashPayKnownContactName(alias: nil, profileDisplayName: " Alice ", dpnsLabel: "alice"), "Alice")
        XCTAssertEqual(
            dashPayContactDisplayName(contactId: id, knownName: nil),
            String(id.toHexString().prefix(12)) + "…")
    }

    // MARK: - How a call through a key exchange ended

    /// Code 71 comes with both classes: only the class says whether this
    /// request was paid for.
    func testShouldReadTheClassOfAPendingRequestBeforeItsCode() {
        for route in [ContactRequestRoute.keyExchange, .classical] {
            XCTAssertEqual(
                ContactRequestSubmissionOutcome.of(
                    PlatformWalletError.privateContactRequestPending("x", payment: notSent), sentOn: route),
                .privateRequestPending)
            XCTAssertEqual(
                ContactRequestSubmissionOutcome.of(
                    PlatformWalletError.privateContactRequestPending("x", payment: .maybeSent), sentOn: route),
                .paidNotReadBack)
        }
    }

    /// Before a send or an accept was called nothing can have been sent,
    /// whatever class the error carries: a failed name lookup is maybe sent.
    func testShouldTakeOnlyACallThatWasMadeForPossiblySent() {
        let errors: [PlatformWalletError] = [
            .walletOperation("Failed to resolve DPNS name 'alice'", payment: .maybeSent),
            .privateContactRequestPending("x", payment: .maybeSent),
            .shieldedSpendUnconfirmed("x", payment: .maybeSent),
            .walletOperation("no class"),
        ]
        for error in errors {
            let before = ContactRequestSubmissionOutcome.of(error, sentOn: nil)
            XCTAssertEqual(before, .failed("Nothing was sent. " + PlatformRefusalText.describe(error)))
            XCTAssertNil(ContactRequestClosingNotice.after(before, error: error), "the sheet stays open")

            let called = ContactRequestSubmissionOutcome.of(error, sentOn: .keyExchange)
            XCTAssertEqual(ContactRequestClosingNotice.after(called, error: error)?.title, "Submitted")
        }
        // What the user can act on is still told apart
        XCTAssertEqual(ContactRequestSubmissionOutcome.of(notRead, sentOn: nil), .privateStoreNotRead)
    }

    /// The SDK refuses these itself, before Rust is asked: nothing was built,
    /// so nothing may have gone through.
    func testShouldSayThatACallStoppedBeforeRustWasAskedSentNothing() {
        let closing = PlatformWalletError.invalidHandle("manager shutdown is in progress; send rejected")
        XCTAssertEqual(
            ContactRequestSubmissionOutcome.of(closing, sentOn: .keyExchange),
            .failed(ContactRequestSubmissionOutcome.walletClosingMessage))
        XCTAssertTrue(
            ContactRequestSubmissionOutcome.walletClosingMessage.contains("nothing was sent"))
        let bad = PlatformWalletError.invalidParameter("walletId must be exactly 32 bytes")
        guard case .failed(let text) = ContactRequestSubmissionOutcome.of(bad, sentOn: .keyExchange) else {
            return XCTFail("nothing was sent")
        }
        XCTAssertTrue(text.hasPrefix("Nothing was sent."), text)
        // An older send is refused at the same place
        XCTAssertEqual(
            ContactRequestSubmissionOutcome.of(closing, sentOn: .classical),
            .failed(ContactRequestSubmissionOutcome.walletClosingMessage))
        // The class of the same case still wins
        XCTAssertEqual(
            ContactRequestSubmissionOutcome.of(
                PlatformWalletError.invalidHandle("x", payment: .maybeSent), sentOn: .keyExchange),
            .mayHaveGoneThrough)
    }

    /// A paid call that failed with no class is unconfirmed. An older request
    /// keeps what it showed before.
    func testShouldKeepAnUnclassifiedFailureOfAPaidCallUnconfirmed() {
        let error = PlatformWalletError.walletOperation("lost")
        XCTAssertEqual(ContactRequestSubmissionOutcome.of(error, sentOn: .keyExchange), .mayHaveGoneThrough)
        XCTAssertEqual(
            ContactRequestSubmissionOutcome.of(error, sentOn: .classical), .failed(error.localizedDescription))
    }

    /// Once a paid call was made, only Rust's class says that nothing was sent:
    /// not an outcome the SDK could not read after the call returned, and not an
    /// error of another type, which has no class.
    func testShouldTakeAnErrorOfAPaidCallWithoutRustsWordForPossiblySent() {
        struct OtherError: Error {}
        let unread = PlatformWalletError.deserialization(
            "Unknown contact request outcome 9", payment: PlatformPaymentClass.handbackFailure)
        for error in [unread, OtherError(), CancellationError()] as [Error] {
            let outcome = ContactRequestSubmissionOutcome.of(error, sentOn: .keyExchange)
            XCTAssertEqual(outcome, .mayHaveGoneThrough, "\(error)")
            XCTAssertEqual(ContactRequestClosingNotice.after(outcome, error: error)?.title, "Submitted")
        }
        guard case .failed = ContactRequestSubmissionOutcome.of(OtherError(), sentOn: nil) else {
            return XCTFail("nothing was called")
        }
    }

    /// What may be paid for already is not told as a plain failure, after which a
    /// user tries again.
    func testShouldMarkWhatMayBePaidForApartFromWhatSentNothing() {
        for (error, mark) in [
            (.shieldedSpendUnconfirmed("x", payment: .maybeSent), .unsettled),
            (.privateContactRequestPending("x", payment: .maybeSent), .unsettled),
            (.privateContactRequestPending("x", payment: notSent), .unsettled),
            (.keyExchangePending("x", payment: notSent), .unsettled),
            (.walletOperation("transport error", payment: notSent), .failed),
            (notRead, .failed),
        ] as [(PlatformWalletError, FailureMark)] {
            XCTAssertEqual(ContactRequestSubmissionOutcome.of(error, sentOn: .keyExchange).mark, mark, "\(error)")
        }
        XCTAssertNil(ContactRequestActivity.Ending.rotationSent.mark)
        XCTAssertNil(ContactRequestActivity.Ending.rotationAlreadySent.mark, "nothing was paid, and nothing failed")
    }

    // MARK: - A rotation on the contact's page

    private var pair: ContactRequestPair {
        ContactRequestPair(identityId: Data(repeating: 9, count: 32), contactId: contact)
    }

    private func page(
        _ activity: ContactRequestActivity, _ holds: ContactRequestHolds? = ContactRequestHolds(),
        isSettled: Bool = true
    ) -> KeyExchangeRotationState {
        var snapshot = PrivateRepliesPendingSnapshot()
        snapshot.record(holds, for: [contact])
        return KeyExchangeRotationState(
            of: pair, activity: activity, holds: snapshot,
            latest: .answer(
                isSettled && holds?.keyExchangeHeld.isEmpty != false ? .possible : .earlierUnsettled, of: pair, activity))
    }

    /// The wallet took it for an earlier rotation it had not read back: nothing
    /// was paid, and it must not read as "Sent.".
    func testShouldSayThatARotationWasAlreadySentAndOfferItAgainAfterTheSync() {
        let activity = ContactRequestActivity()
        activity.keep(.rotationAlreadySent, of: pair, at: .contactPage)
        for holds in [ContactRequestHolds(), held(keyExchange: true)] {
            let state = page(activity, holds)
            XCTAssertEqual(state.kind, .alreadySent)
            XCTAssertEqual(
                state.text,
                "This contact already has a newer private address from this identity. Nothing new was sent, "
                    + "and nothing was paid. Once requests are synced, asking again sends another one, "
                    + "which is paid for.")
            XCTAssertTrue(state.offersSync)
        }
        XCTAssertFalse(page(activity, held(keyExchange: true)).offersRotation, "the wallet holds the contact")

        // The sync left nothing to say: the text goes, and the button is on. What
        // another tap sends is the wallet's to decide.
        activity.keep(nil, of: pair, at: .contactPage)
        let synced = page(activity)
        XCTAssertNil(synced.text)
        XCTAssertFalse(synced.offersSync)
        XCTAssertTrue(synced.offersRotation)
    }

    func testShouldSayWhatBecameOfARotation() {
        let activity = ContactRequestActivity()
        XCTAssertTrue(page(activity).offersRotation)
        XCTAssertNil(page(activity).text)

        XCTAssertTrue(activity.begin(pair, .preparing))
        XCTAssertEqual(page(activity, held(keyExchange: true)).kind, .running)
        XCTAssertFalse(page(activity).offersRotation)
        activity.end(pair)

        activity.keep(.rotationSent, of: pair, at: .contactPage)
        XCTAssertEqual(page(activity).kind, .sent)
        XCTAssertTrue(page(activity).offersRotation)
        XCTAssertEqual(page(activity, held(keyExchange: true)).kind, .message, "the wallet's hold comes first")

        activity.keep(.init(text: "Nothing was sent. x"), of: pair, at: .contactPage)
        XCTAssertEqual(page(activity).kind, .message)
        XCTAssertFalse(page(activity).offersSync)

    }

    /// The wallet refuses a call at once while another request to the contact is
    /// being paid: code 71, not sent, not retryable (`ErrorHandlingTests` reads
    /// it off the C result). A rotation, a first request and an accept say so,
    /// and none as possibly sent.
    func testShouldSayThatTheWalletRefusedASecondCallAtOnce() {
        let refusal = PlatformWalletError.privateContactRequestPending(
            "in flight", payment: PlatformPaymentClass(delivery: .notSent, isRetryable: false))
        let text = "Another private request to this contact is still being sent, or may already be paid for, "
            + "so nothing new was sent. Sync requests before you try again."
        let outcome = ContactRequestSubmissionOutcome.of(refusal, sentOn: .keyExchange)
        XCTAssertEqual(outcome, .privateRequestPending)

        // A first request, an accept, and the request after a claim
        XCTAssertNil(ContactRequestClosingNotice.after(outcome, error: refusal), "never Submitted")
        XCTAssertEqual(outcome.text(for: refusal), text)
        XCTAssertEqual(outcome.textOfAccept(for: refusal, wasCalled: true), text)
        XCTAssertEqual(outcome.textAfterClaim(for: refusal), "Identity claimed. Contact request: " + text)

        // Once the wallet's read holds nothing for the contact, on each screen
        var holds = PrivateRepliesPendingSnapshot()
        holds.record(ContactRequestHolds(), for: [contact])
        XCTAssertEqual(holds.unheldNotice(of: outcome, for: contact), text)
        XCTAssertEqual(
            holds.wait(of: contact, isSubmitting: false, refusal: text),
            ContactRequestWait(text: text, control: .syncPrivate))
        let activity = ContactRequestActivity()
        activity.keepRefusal(outcome, error: refusal, of: pair, holds: holds, isRotation: true)
        XCTAssertEqual(page(activity, isSettled: false).kind, .message)
        XCTAssertEqual(page(activity, isSettled: false).text, text)
        XCTAssertTrue(page(activity, isSettled: false).offersSync)
        XCTAssertFalse(page(activity, isSettled: false).offersRotation, "one may be in flight")
        activity.endRefusals(of: pair.identityId) // the sync beside it, then the wallet's answer
        activity.acceptAnswer(
            LatestContactRequests(sent: .throughKeyExchange, received: .none, rotation: .possible),
            of: pair, askedAt: activity.moment)
        XCTAssertNil(page(activity).text)
        XCTAssertTrue(page(activity).offersRotation)
    }

    // MARK: - A call that sent nothing

    /// What the wallet says when no node answers in the middle of a send.
    private let transportText = "contact request failed: SDK error: Dapi client error: "
        + "transport error: grpc error: Unavailable"

    private var unanswered: PlatformWalletError { .walletOperation(transportText, payment: notSent) }

    /// How the call ended, of every kind: the older ones too, a public request
    /// among them, which pays nothing from the shielded balance.
    private func outcomes(of error: PlatformWalletError) -> [ContactRequestSubmissionOutcome] {
        [ContactRequestRoute.keyExchange, .classical].map { .of(error, sentOn: $0) }
    }

    /// Add Contact, the contact's page (a rotation) and the sheet for a scanned
    /// code show this text.
    func testShouldSayOnASendThatNothingWasSentBeforeTheWalletsText() {
        for outcome in outcomes(of: unanswered) {
            XCTAssertNil(ContactRequestClosingNotice.after(outcome, error: unanswered), "the sheet stays open")
            let text = outcome.text(for: unanswered)
            XCTAssertTrue(text.hasPrefix("Nothing was sent. "), text)
            XCTAssertTrue(text.hasSuffix(transportText), text)
            XCTAssertFalse(text.contains("paid"), text)
        }
    }

    /// A Requests row and Add Contact's accept show this text.
    func testShouldSayOnAnAcceptThatNothingWasSentBeforeTheWalletsText() {
        for outcome in outcomes(of: unanswered) {
            let text = outcome.textOfAccept(for: unanswered, wasCalled: true)
            XCTAssertTrue(text.hasPrefix("Accept failed: Nothing was sent. "), text)
            XCTAssertTrue(text.hasSuffix(transportText), text)
        }
        // What was read before it failed
        let before = ContactRequestSubmissionOutcome.of(unanswered, sentOn: nil)
        XCTAssertTrue(before.textOfAccept(for: unanswered, wasCalled: false).hasPrefix("Nothing was sent. "))
    }

    /// The claim sheet shows this text.
    func testShouldSayAfterAClaimThatNothingWasSentBeforeTheWalletsText() {
        for outcome in outcomes(of: unanswered) {
            let text = outcome.textAfterClaim(for: unanswered)
            XCTAssertTrue(text.hasPrefix("Identity claimed. Contact request: Nothing was sent. "), text)
            XCTAssertTrue(text.hasSuffix(transportText), text)
        }
    }

    /// Said once, whatever outcome a call that sent nothing had.
    func testShouldSayOnceThatNothingWasSent() {
        let errors: [PlatformWalletError] = [
            unanswered,
            .walletOperation("refused; nothing was sent", payment: notSent),
            .documentTypeClosedToNewDocuments("x", payment: notSent),
            .privateContactRecoveryUnsupported("x", payment: notSent),
            .sdkPinnedBelowProtocolVersion("x", payment: notSent),
            .privateContactPaymentsNotRestored("x", payment: notSent),
            .privateContactStoreNotRead("x", payment: notSent),
            .privateContactRequestPending("x", payment: notSent),
            .keyExchangePending("x", payment: notSent),
            .keyExchangeNoShieldedFunds("x", payment: notSent),
        ]
        for error in errors {
            for outcome in outcomes(of: error) {
                let text = outcome.text(for: error).lowercased()
                let said = text.components(separatedBy: "nothing was sent").count
                    + text.components(separatedBy: "nothing new was sent").count
                    + text.components(separatedBy: "nothing was signed or sent").count - 3
                XCTAssertEqual(said, 1, text)
            }
        }
    }

    /// A call that may have gone through says nothing of the kind, also when
    /// Platform refused it, which it did after it was sent.
    func testShouldNotSayThatNothingWasSentWhereItMayHaveBeen() {
        let refused = PlatformPaymentClass(delivery: .maybeSent, isRetryable: false, isPlatformRefusal: true)
        for payment in [PlatformPaymentClass.maybeSent, refused] {
            let error = PlatformWalletError.walletOperation(transportText, payment: payment)
            for outcome in outcomes(of: error) {
                XCTAssertEqual(outcome, .mayHaveGoneThrough)
                for text in [
                    outcome.text(for: error), outcome.textOfAccept(for: error, wasCalled: true),
                    outcome.textAfterClaim(for: error),
                ] {
                    XCTAssertFalse(text.localizedCaseInsensitiveContains("nothing was sent"), text)
                }
            }
        }
    }

    func testShouldWordEveryRefusalOfAKeyExchangeInPlainWords() {
        let refusals: [PlatformWalletError] = [
            .shieldedBalanceHeld("raw", payment: notSent),
            .keyExchangeNoShieldedFunds("raw", payment: notSent),
            .keyExchangeShieldedBalanceNotKnown("raw", payment: notSent),
            .keyExchangeSigningKeyMissing("raw", payment: notSent),
            .keyExchangeRecipientUnavailable("raw", payment: notSent),
            .keyExchangeReadNotSettled("raw", payment: notSent),
            .keyExchangeSigningTurnedOff("raw", payment: notSent),
            .keyExchangeRequestsUsedUp("raw", payment: notSent),
        ]
        var texts: Set<String> = []
        for refusal in refusals {
            guard case .failed(let text) = ContactRequestSubmissionOutcome.of(refusal, sentOn: .keyExchange)
            else { return XCTFail("\(refusal)") }
            XCTAssertFalse(text.contains("raw"), text)
            XCTAssertTrue(text.hasSuffix("Nothing was sent."), text)
            texts.insert(text)
        }
        XCTAssertEqual(texts.count, refusals.count, "two refusals read the same")
    }

    /// Rust says whether the same call can be run again.
    func testShouldOfferToTryAgainOnlyWhereRustDoes() {
        for retryable in [true, false] {
            let text = PlatformRefusalText.describe(PlatformWalletError.keyExchangeReadNotSettled(
                "raw", payment: PlatformPaymentClass(delivery: .notSent, isRetryable: retryable)))
            XCTAssertEqual(text.contains("Try again"), retryable, text)
        }
    }

    /// A sheet closes only where nothing is left to submit.
    func testShouldLeaveASheetOnlyClosingAfterAPaidRequest() {
        let error = PlatformWalletError.privateContactRequestPending("x", payment: .maybeSent)
        XCTAssertEqual(
            ContactRequestClosingNotice.after(.paidNotReadBack, error: error)?.message,
            ContactRequestSubmissionOutcome.paidNotReadBackMessage)
        XCTAssertEqual(
            ContactRequestClosingNotice.after(.mayHaveGoneThrough, error: error)?.message,
            ContactRequestSubmissionOutcome.mayHaveGoneThroughMessage)
        for outcome in [
            ContactRequestSubmissionOutcome.privateRequestPending, .keyExchangePending,
            .publicRequestUnconfirmed, .privatePaymentsNotRestored, .privateStoreNotRead, .failed("x"),
        ] {
            XCTAssertNil(ContactRequestClosingNotice.after(outcome, error: error), "\(outcome)")
        }
    }

    // MARK: - The pending mark

    private func held(keyExchange: Bool) -> ContactRequestHolds {
        ContactRequestHolds(privatelyHeld: [contact], keyExchangeHeld: keyExchange ? [contact] : [])
    }

    private func message(_ snapshot: PrivateRepliesPendingSnapshot) -> String? {
        ContactRequestSubmissionOutcome.rowMessage(
            pending: snapshot.isPending(contact),
            keyExchangePending: snapshot.isKeyExchangePending(contact),
            awaitingOutcome: snapshot.isAwaitingOutcome(contact),
            error: nil)
    }

    /// dashpay/platform#7711: a sync that returned says nothing about the
    /// payment, so the mark stays until the wallet reads the pair as free.
    func testShouldKeepTheMarkUntilTheWalletSaysThePaymentEnded() {
        var snapshot = PrivateRepliesPendingSnapshot()
        snapshot.recordOutcome(.paidNotReadBack, for: contact)
        XCTAssertFalse(snapshot.allowsSubmission(to: contact))
        for _ in 0..<3 {
            snapshot.record(held(keyExchange: true), for: [contact])
            XCTAssertFalse(snapshot.allowsSubmission(to: contact))
            XCTAssertEqual(
                message(snapshot), ContactRequestSubmissionOutcome.keyExchangeRequestPendingMessage)
        }
        snapshot.record(nil, for: [contact])
        XCTAssertFalse(snapshot.allowsSubmission(to: contact), "a failed read frees nothing")
        XCTAssertTrue(snapshot.isKeyExchangePending(contact))

        snapshot.record(ContactRequestHolds(), for: [contact])
        XCTAssertTrue(snapshot.allowsSubmission(to: contact))
        XCTAssertNil(message(snapshot))
    }

    func testShouldTellTheTwoPrivateKindsApart() {
        var snapshot = PrivateRepliesPendingSnapshot()
        snapshot.record(held(keyExchange: false), for: [contact])
        XCTAssertFalse(snapshot.isKeyExchangePending(contact))
        XCTAssertEqual(message(snapshot), ContactRequestSubmissionOutcome.privateRequestPendingMessage)
    }

    /// Only a held pair is asked which kind holds it: that read takes a new
    /// snapshot of the identity.
    func testShouldAskWhichKindHoldsOnlyForAHeldPair() {
        let free = Data(repeating: 2, count: 32)
        var asked: [Data] = []
        let holds = contactRequestHolds(
            contactIds: [contact, free],
            privatePairHeld: { $0 == self.contact },
            keyExchangePending: { asked.append($0); return true },
            publicUnconfirmed: { _ in false })
        XCTAssertEqual(asked, [contact])
        XCTAssertEqual(holds, held(keyExchange: true))
    }

    /// After a restart the wallet can refuse a request as pending although its
    /// read holds nothing: the refusal is then said, as no mark says it.
    func testShouldSayARefusalNoMarkShows() {
        for outcome in [ContactRequestSubmissionOutcome.privateRequestPending, .keyExchangePending] {
            var snapshot = PrivateRepliesPendingSnapshot()
            snapshot.recordOutcome(outcome, for: contact)
            XCTAssertNil(snapshot.unheldNotice(of: outcome, for: contact), "the mark says it")
            snapshot.record(held(keyExchange: true), for: [contact])
            XCTAssertNil(snapshot.unheldNotice(of: outcome, for: contact), "the mark says it")
            snapshot.record(ContactRequestHolds(), for: [contact])
            XCTAssertEqual(
                snapshot.unheldNotice(of: outcome, for: contact),
                ContactRequestSubmissionOutcome.earlierRequestSettlingMessage)
        }
    }

    /// Every text that asks for a sync has the button for it, also the one for
    /// an earlier request that the wallet refuses and its read does not hold.
    func testShouldOfferTheSyncBesideEveryTextThatAsksForIt() {
        let refusal = ContactRequestSubmissionOutcome.earlierRequestSettlingMessage
        var snapshot = PrivateRepliesPendingSnapshot()
        snapshot.record(ContactRequestHolds(), for: [contact])
        XCTAssertNil(snapshot.wait(of: contact, isSubmitting: false))
        XCTAssertEqual(
            snapshot.wait(of: contact, isSubmitting: false, refusal: refusal),
            ContactRequestWait(text: refusal, control: .syncPrivate))
        XCTAssertNil(snapshot.wait(of: contact, isSubmitting: true, refusal: refusal))

        for isKeyExchange in [true, false] {
            snapshot.record(held(keyExchange: isKeyExchange), for: [contact])
            XCTAssertEqual(snapshot.wait(of: contact, isSubmitting: false)?.control, .syncPrivate)
        }
        snapshot.record(nil, for: [contact])
        XCTAssertEqual(snapshot.wait(of: contact, isSubmitting: false)?.control, .syncPrivate)

        snapshot.record(ContactRequestHolds(publicUnconfirmed: [contact]), for: [contact])
        XCTAssertEqual(snapshot.wait(of: contact, isSubmitting: false)?.control, .checkPublic)
        snapshot.recordRestoringRefusal()
        let restoring = snapshot.wait(of: contact, isSubmitting: false)
        XCTAssertNotNil(restoring)
        XCTAssertNil(restoring?.control, "no sync restores private payments")
    }

    // MARK: - Their request waits

    /// A look that failed says nothing about their request: no first request,
    /// which may be paid for, goes out past it.
    func testShouldSendNothingWhenItCannotBeReadWhetherTheirRequestWaits() {
        for accept in [CollisionAccept.privateReply, .publicReply] {
            XCTAssertEqual(
                FirstRequestStep.after(theirRequestWaits: { true }, accept: { accept }), .askFirst(accept))
        }
        func closed<T>() throws -> T { throw PlatformWalletError.walletOperation("store closed") }
        XCTAssertEqual(FirstRequestStep.after(theirRequestWaits: { false }, accept: closed), .send)
        for step in [
            FirstRequestStep.after(theirRequestWaits: closed, accept: { .publicReply }),
            // The alert would not say that the answer is paid for
            FirstRequestStep.after(theirRequestWaits: { true }, accept: closed),
        ] {
            guard case .stop(let message) = step else { return XCTFail("\(step)") }
            XCTAssertTrue(
                message.hasPrefix(
                    "It could not be read whether this contact sent you a request, so nothing was sent. Try again. "),
                message)
            XCTAssertTrue(message.contains("store closed"), message)
        }
    }

    // MARK: - Asking the wallet again about a held request

    /// Offered only for a first request, or a reply, that is held for a key
    /// exchange. A rotation would be paid for again.
    func testShouldOfferTheRetryOnlyForAHeldFirstRequest() {
        var snapshot = PrivateRepliesPendingSnapshot()
        snapshot.record(ContactRequestHolds(), for: [contact])
        XCTAssertFalse(snapshot.offersKeyExchangeRetry(to: contact, isRotation: false, isSubmitting: false), "nothing is held")
        snapshot.record(held(keyExchange: false), for: [contact])
        XCTAssertFalse(snapshot.offersKeyExchangeRetry(to: contact, isRotation: false, isSubmitting: false), "the older kind")

        snapshot.record(held(keyExchange: true), for: [contact])
        XCTAssertTrue(snapshot.offersKeyExchangeRetry(to: contact, isRotation: false, isSubmitting: false))
        XCTAssertFalse(snapshot.offersKeyExchangeRetry(to: contact, isRotation: true, isSubmitting: false))
        XCTAssertFalse(snapshot.allowsSubmission(to: contact), "an ordinary send stays off")

        snapshot.recordRestoringRefusal()
        XCTAssertFalse(snapshot.offersKeyExchangeRetry(to: contact, isRotation: false, isSubmitting: false), "it would be refused")
        snapshot = PrivateRepliesPendingSnapshot()
        snapshot.record(held(keyExchange: true), for: [contact])
        snapshot.record(nil, for: [contact])
        XCTAssertFalse(snapshot.offersKeyExchangeRetry(to: contact, isRotation: false, isSubmitting: false), "the read failed")
    }

    /// The wallet holds the pair from the start of a send. That is said only
    /// once the hold outlived the send: not while the screen's own one runs.
    func testShouldShowNoHoldWhileTheScreensOwnSendRuns() {
        var snapshot = PrivateRepliesPendingSnapshot()
        snapshot.record(held(keyExchange: true), for: [contact])
        func message(isSubmitting: Bool) -> String? {
            ContactRequestSubmissionOutcome.rowMessage(
                isSubmitting: isSubmitting, pending: snapshot.isPending(contact),
                keyExchangePending: snapshot.isKeyExchangePending(contact), error: "before")
        }
        XCTAssertNil(message(isSubmitting: true))
        XCTAssertNil(snapshot.wait(of: contact, isSubmitting: true))
        XCTAssertFalse(snapshot.offersKeyExchangeRetry(to: contact, isRotation: false, isSubmitting: true))
        XCTAssertFalse(snapshot.allowsSubmission(to: contact), "the pair stays held")

        XCTAssertEqual(
            message(isSubmitting: false), ContactRequestSubmissionOutcome.keyExchangeRequestPendingMessage)
        XCTAssertNotNil(snapshot.wait(of: contact, isSubmitting: false))
        XCTAssertTrue(snapshot.offersKeyExchangeRetry(to: contact, isRotation: false, isSubmitting: false))

        snapshot.record(ContactRequestHolds(), for: [contact])
        XCTAssertNil(snapshot.wait(of: contact, isSubmitting: false), "nothing is held")
    }

    /// Asked about a held rotation the wallet would answer about the request
    /// before it, so nothing is offered while it cannot say which is held.
    func testShouldOfferNoRetryWhenTheWalletCannotSayWhichRequestIsHeld() {
        var snapshot = PrivateRepliesPendingSnapshot()
        snapshot.record(held(keyExchange: true), for: [contact])
        XCTAssertFalse(snapshot.offersKeyExchangeRetry(to: contact, isRotation: nil, isSubmitting: false))
        XCTAssertNotNil(snapshot.wait(of: contact, isSubmitting: false), "the hold is still said")
    }

    /// The first request arrived: the wallet found it, and the sheet closes
    /// saying that nothing was paid.
    func testShouldShowAHeldRequestThatArrivedAsAlreadySent() {
        let notice = ContactRequestClosingNotice.alreadySent
        XCTAssertEqual(notice.title, "Already sent")
        XCTAssertTrue(notice.message.contains("nothing was paid"), notice.message)
    }

    /// Another request of an older type costs again: the notice that offers one says
    /// how, and promises no new Dash addresses.
    func testShouldNameThePriceWhereItOffersToSendAnOlderRequestAgain() {
        XCTAssertNil(ContactRequestClosingNotice.alreadySent.sendsAgain)
        let (shielded, credits) = ("shielded balance, about 0.002 DASH", "this identity's credits")
        for (asked, isPrivatePair, way, price) in [
            (ContactRequestActivity.Submission.Way.privately, false, ContactRequestActivity.Submission.Way.privately, shielded),
            (.publicly, false, .publicly, credits),
            (.publicly, true, .privately, shielded),
        ] {
            let notice = ContactRequestClosingNotice.alreadySent(
                offeringAgain: .init(kind: .request, way: asked, contactName: "bob"), isPrivatePair: isPrivatePair)
            XCTAssertEqual(notice.sendsAgain, way)
            XCTAssertTrue(notice.message.contains("If bob cannot pay you"), notice.message)
            XCTAssertTrue(notice.message.contains("nothing was paid"), notice.message)
            XCTAssertTrue(notice.message.contains(price), notice.message)
            XCTAssertTrue(notice.message.contains("same Dash addresses as before"), notice.message)
        }
    }

    /// Another request without an address takes away the one an earlier request gave.
    func testShouldSayThatARepeatWithoutAShieldedAddressTakesTheEarlierOneAway() {
        let older = ContactRequestActivity.Submission(kind: .request, way: .publicly, contactName: "bob")
        func said(_ choice: ShieldedAddressChoice) -> String {
            ContactRequestClosingNotice.alreadySent(
                offeringAgain: older, isPrivatePair: false, shieldedAddress: choice).message
        }
        XCTAssertTrue(said(.give).hasSuffix("only the shielded address in it is new."), said(.give))
        XCTAssertTrue(
            said(.leaveOut).hasSuffix("and no shielded address, also where they had one."), said(.leaveOut))
        XCTAssertNotEqual(
            AddContactNotes.ofSwitch(noShieldedAddress: true), AddContactNotes.ofSwitch(noShieldedAddress: false))
    }

    /// The request is sent, so the text only adds what the contact did not get. Where
    /// Rust says that this is so for every request, the sheet closes as before.
    func testShouldSayWhyASentRequestCarriesNoShieldedAddressOnlyWhereThatIsNews() {
        let reply = ContactRequestActivity.Submission(kind: .reply, way: .publicly, contactName: "bob")
        let reasons: [(MissingShieldedAddress.Reason, String)] = [
            (.networkDoesNotCarryIt, "the network does not support it yet"),
            (.builtWithoutShielded, "this app was built without shielded support"),
            (.shieldedNotSetUp, "this wallet's shielded balance was not set up when the request was sent"),
            (.identityNotProved, "this wallet could not confirm that the identity comes from its recovery phrase"),
            (.identityChanged, "the identity changed while the request was being made"),
            (.noShieldedAccount, "this identity has no shielded account"),
            (.notWanted, "you chose not to give them one"),
        ]
        XCTAssertEqual(reasons.map(\.0), MissingShieldedAddress.Reason.allCases)
        for (reason, why) in reasons {
            let expected = MissingShieldedAddress(reason: reason, isExpected: true)
            XCTAssertNil(expected.textForUser)
            XCTAssertNil(ContactRequestClosingNotice.sent(reply, without: expected))

            let news = MissingShieldedAddress(reason: reason, isExpected: false)
            let notice = ContactRequestClosingNotice.sent(reply, without: news)
            XCTAssertEqual(notice?.title, "Sent")
            XCTAssertNil(notice?.sendsAgain)
            XCTAssertEqual(
                notice?.message,
                "Your reply to bob was sent. This contact did not get a shielded address to pay you at, "
                    + "because \(why).")
        }
        XCTAssertNil(ContactRequestClosingNotice.sent(reply, without: nil))
    }

    /// The earlier payment may still land: refused, said so, and the mark and
    /// the retry stay.
    func testShouldKeepAHeldRequestPendingWhenTheWalletStillWaits() {
        for error in [
            PlatformWalletError.privateContactRequestPending("x", payment: notSent),
            .keyExchangePending("x", payment: notSent),
        ] {
            var snapshot = PrivateRepliesPendingSnapshot()
            snapshot.record(held(keyExchange: true), for: [contact])
            let outcome = ContactRequestSubmissionOutcome.of(error, sentOn: .keyExchange)
            snapshot.recordOutcome(outcome, for: contact)
            snapshot.record(held(keyExchange: true), for: [contact])

            XCTAssertNil(ContactRequestClosingNotice.after(outcome, error: error), "nothing was sent")
            XCTAssertEqual(
                outcome.text(for: error), ContactRequestSubmissionOutcome.earlierRequestSettlingMessage)
            XCTAssertEqual(
                message(snapshot), ContactRequestSubmissionOutcome.keyExchangeRequestPendingMessage)
            XCTAssertTrue(snapshot.offersKeyExchangeRetry(to: contact, isRotation: false, isSubmitting: false))
        }
    }

    /// The wallet sent it again and is not sure of the result: the hold stays,
    /// and the sheet only closes.
    func testShouldKeepTheHoldOfARetryThatMayHaveBeenSent() {
        for error in [
            PlatformWalletError.shieldedSpendUnconfirmed("x", payment: .maybeSent),
            .privateContactRequestPending("x", payment: .maybeSent),
            .walletOperation("no class"),
        ] {
            var snapshot = PrivateRepliesPendingSnapshot()
            snapshot.record(held(keyExchange: true), for: [contact])
            let outcome = ContactRequestSubmissionOutcome.of(error, sentOn: .keyExchange)
            snapshot.recordOutcome(outcome, for: contact)
            XCTAssertFalse(snapshot.allowsSubmission(to: contact))
            snapshot.record(held(keyExchange: true), for: [contact])
            XCTAssertFalse(snapshot.allowsSubmission(to: contact))
            XCTAssertEqual(ContactRequestClosingNotice.after(outcome, error: error)?.title, "Submitted")
        }
    }

    /// A held rotation: the contact's page offers neither another one nor a
    /// second look, only the sync that reads it back.
    func testShouldOfferNoRotationWhileOneMayBePaidFor() {
        let activity = ContactRequestActivity()
        for ending in [nil, ContactRequestActivity.Ending(text: "Nothing was sent. x")] {
            activity.keep(ending, of: pair, at: .contactPage)
            let state = page(activity, held(keyExchange: true))
            XCTAssertFalse(state.offersRotation)
            XCTAssertEqual(state.text, ContactRequestSubmissionOutcome.keyExchangeRequestPendingMessage)
            XCTAssertTrue(state.offersSync)
        }
    }

    func testShouldSayWhatAskingTheWalletAgainCanDo() {
        let text = HeldRequestRetryButton.explanation
        XCTAssertTrue(text.contains("Only if it cannot go through any more"), text)
        XCTAssertTrue(text.contains("never pays twice for one request"), text)
    }

    // MARK: - A contact QR code

    /// The wallet reads the code. One it refuses is refused before anybody is
    /// looked up, whichever way the request would go: here the key is cut off.
    func testShouldRefuseAContactCodeTheWalletCannotRead() throws {
        // As the wallet writes one: the type, when it expires, the length, the key
        let key = (Data([0, 0, 0, 3, 0xE7, 32]) + Data(repeating: 9, count: 32)).toBase58String()
        XCTAssertEqual(try contactCodeUsername("dash:?du=alice&dapk=\(key)"), "alice")
        for code in ["dash:?du=alice", "dash:?du=alice&dapk=\(key.prefix(20))", "alice"] {
            XCTAssertThrowsError(try contactCodeUsername(code), code) {
                XCTAssertTrue(
                    $0.localizedDescription.hasPrefix("This contact code could not be read, so nothing was sent. "),
                    $0.localizedDescription)
            }
        }
    }
}
