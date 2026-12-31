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
        _ activity: ContactRequestActivity, isSettled: Bool = true
    ) -> KeyExchangeRotationState {
        let latest = LatestContactRequests(
            sent: .throughKeyExchange, received: .none, rotation: isSettled ? .possible : .earlierUnsettled)
        return KeyExchangeRotationState(
            of: pair, activity: activity, standing: ContactStanding(latest, restoring: nil) { .throughKeyExchange },
            isRead: true)
    }

    /// The wallet took it for an earlier rotation it had not read back: nothing
    /// was paid, and it must not read as "Sent.".
    func testShouldSayThatARotationWasAlreadySentAndOfferItAgainAfterTheSync() {
        let activity = ContactRequestActivity()
        activity.keep(.rotationAlreadySent, of: pair, at: .contactPage)
        for isSettled in [true, false] {
            let state = page(activity, isSettled: isSettled)
            XCTAssertEqual(state.kind, .alreadySent)
            XCTAssertEqual(
                state.text,
                "This contact already has a newer private address from this identity. Nothing new was sent, "
                    + "and nothing was paid. Once requests are synced, asking again sends another one, "
                    + "which is paid for.")
            XCTAssertTrue(state.offersSync)
        }
        XCTAssertFalse(page(activity, isSettled: false).offersRotation, "the wallet waits for one")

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
        XCTAssertEqual(page(activity, isSettled: false).kind, .running)
        XCTAssertFalse(page(activity).offersRotation)
        activity.end(pair)

        activity.keep(.rotationSent, of: pair, at: .contactPage)
        XCTAssertEqual(page(activity).kind, .sent)
        XCTAssertTrue(page(activity).offersRotation)
        XCTAssertEqual(page(activity, isSettled: false).kind, .message, "what the wallet waits for comes first")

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

    // MARK: - What a sheet says as it closes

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
