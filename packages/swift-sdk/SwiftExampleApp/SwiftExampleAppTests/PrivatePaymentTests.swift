import DashSDKFFI
import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

/// Paying a contact at the private address of their latest request (TEST_PLAN
/// DP-66): what the contact's page offers, and the Send form it opens.
@MainActor
final class PrivatePaymentTests: XCTestCase {
    private let bob = Data(repeating: 2, count: 32)
    private let walletId = Data(repeating: 3, count: 32)
    private let network = Network.testnet

    /// Two addresses the wallet reads as shielded ones
    private let address = Data(hexString:
        "e126993647eb0c9a4b476e2823380ead099e803ea52c980146e6fa42cfeb9d2ef8f7b1d6e764821d706397")!
    private let newerAddress = Data(hexString:
        "936389bea5f4472a82d8c933ce9763f88ce0d8955ebc61b0cbe42914350f1c9b38978c673e4a1247b890ba")!

    /// What the wallet says of bob's private address, and how far the requests were
    /// read in this run of the app.
    private var said: Result<Data?, Error> = .success(nil)
    private var reads = ContactRequestReads.State.complete

    private struct Unread: Error {}

    private func text(_ address: Data) throws -> String {
        try XCTUnwrap(DashPayProfile.paymentAddressString(kind: .shielded, bytes: address, network: network))
    }

    private func latest() throws -> String? {
        try confirmedPrivateAddress(reads) { try said.get().map(text) }
    }

    // MARK: - What the contact's page offers

    func testShouldOfferToPayOnlyAnAddressReadSinceTheAppWasStarted() {
        let pay = PrivatePaymentOffer(reads: .complete, address: .success("x"))
        XCTAssertEqual(pay, .pay)
        XCTAssertEqual(
            pay.text,
            "Paid from this wallet's shielded balance to the private address this contact gave you.")
        XCTAssertNil(pay.readControl)

        for address in [.success("x"), .success(nil), .failure(Unread())] as [Result<String?, Error>] {
            let notRead = PrivatePaymentOffer(reads: .notRead, address: address)
            XCTAssertEqual(
                notRead.text,
                "Not read yet. This contact's private address is read with the contact requests, and that "
                    + "has not happened since the app was started.")
            XCTAssertEqual(notRead.readControl, "Read now")
            for (state, control) in [
                (.reading, nil), (.incomplete("why"), "Read again"), (.failed("why"), "Read again"),
            ] as [(ContactRequestReads.State, String?)] {
                let offer = PrivatePaymentOffer(reads: state, address: address)
                XCTAssertEqual(offer, .unread(state), "the stored address may be an older one")
                XCTAssertEqual(offer.text, state.text(isListEmpty: true))
                XCTAssertEqual(offer.readControl, control)
            }
        }
    }

    func testShouldSayThatAContactGaveNoAddressOnlyAfterACompleteRead() {
        let none = PrivatePaymentOffer(reads: .complete, address: .success(nil))
        XCTAssertEqual(none, .noAddress)
        XCTAssertEqual(none.text, "This contact gave no private address, so it cannot be paid privately.")
        XCTAssertNil(none.readControl)
    }

    /// That the wallet could not say does not mean that there is none.
    func testShouldNotSayThatAContactGaveNoAddressWhereTheWalletCouldNotSay() {
        let unknown = PrivatePaymentOffer(reads: .complete, address: .failure(Unread()))
        XCTAssertEqual(unknown.text, "This contact's private address is not known right now.")
        XCTAssertEqual(unknown.readControl, "Read again")
        XCTAssertEqual(unknown.identifier, "dashpay.detail.payPrivately.readFailed")
    }

    /// By which a test finds the texts; KotlinExampleApp uses the same.
    func testShouldNameEachTextOnThePage() {
        let ids = [
            PrivatePaymentOffer.pay, .noAddress, .unread(.notRead), .unread(.reading), .unread(.failed("x")),
            .unread(.incomplete("x")),
        ].map(\.identifier)
        XCTAssertEqual(Set(ids).count, ids.count)
        XCTAssertEqual(ids[1], "dashpay.detail.payPrivately.none")
        XCTAssertEqual(ids[2], "dashpay.detail.payPrivately.notRead")
    }

    // MARK: - Send Dash

    /// The wallet's own answer, by which it refuses the payment. Without one, as
    /// before the contact was read, Send Dash stays and the wallet still refuses.
    func testShouldReplaceSendDashOnlyWhereTheWalletSaysTheRequestCameThroughAKeyExchange() {
        for offer in [PrivatePaymentOffer.pay, .noAddress, .unread(.notRead), .unread(.reading)] {
            for answer in [LatestContactRequest.olderType, LatestContactRequest.none, nil] as [LatestContactRequest?] {
                XCTAssertNil(offer.textInPlaceOfSendDash(for: answer))
            }
        }
        let text = "This contact cannot be paid on the Core chain yet: their request came through a key "
            + "exchange and gives no Core address."
        XCTAssertEqual(
            PrivatePaymentOffer.pay.textInPlaceOfSendDash(for: .throughKeyExchange), text + " Pay privately instead.")
        for offer in [
            PrivatePaymentOffer.noAddress, .unread(.notRead), .unread(.reading), .unread(.incomplete("x")),
            .unread(.failed("x")),
        ] {
            XCTAssertEqual(
                offer.textInPlaceOfSendDash(for: .throughKeyExchange), text,
                "it names no control that the page does not offer")
        }
    }

    // MARK: - The address

    private func contact(receivedPrivately: Bool, _ address: Data?) -> PrivateContactInfo {
        var ffi = PrivateContactFFI()
        ffi.received_privately = receivedPrivately
        ffi.sent_privately = true
        ffi.has_shielded_address = address != nil
        if let address { withUnsafeMutableBytes(of: &ffi.shielded_address) { $0.copyBytes(from: address) } }
        return PrivateContactInfo(ffi: ffi)
    }

    /// The wallet keeps the address of a private request, also of the kind before the
    /// key exchange, apart from the one of a public request.
    func testShouldTakeTheAddressOfTheContactsLatestRequest() {
        for (contact, address) in [
            (contact(receivedPrivately: true, newerAddress), newerAddress),
            (contact(receivedPrivately: true, nil), nil),
            // Theirs came publicly, or neither is private
            (contact(receivedPrivately: false, nil), self.address),
            (nil, self.address),
        ] as [(PrivateContactInfo?, Data?)] {
            XCTAssertEqual(latestPrivateAddress(contact) { self.address }, address)
        }
        XCTAssertNil(latestPrivateAddress(nil) { nil })
    }

    /// A snapshot of the identity that is gone was not asked.
    func testShouldTellAWalletThatCouldNotSayFromAContactWithoutAnAddress() throws {
        let identity = try ManagedIdentity.fromIdentityBytes(Data([0]) + walletId + Data(count: 3))
        XCTAssertNil(try latestPrivateAddress(of: bob, in: identity))
        XCTAssertEqual(PlatformWalletResult(managed_identity_destroy(identity.handle)).code, .success)
        XCTAssertThrowsError(try latestPrivateAddress(of: bob, in: identity))
        XCTAssertThrowsError(try privateAddress(of: bob, givenTo: walletId, by: nil, network: network))
    }

    // MARK: - The form

    private func openForm() throws -> SendViewModel {
        let recipient = FixedShieldedRecipient(name: "bob", address: try XCTUnwrap(latest()), latest: { try self.latest() })
        let form = SendViewModel(
            network: network, walletId: walletId, shieldedTransfers: ShieldedTransfers(), recipient: recipient)
        form.reconcileSource(available: form.availableSources(SendSourceBalances(
            core: 1, shielded: 1, platformAddresses: 1, largestIdentity: 1)))
        form.amountString = "0.001"
        return form
    }

    /// The flow the form would send on a tap now.
    private func tap(_ form: SendViewModel) -> SendFlow? {
        form.admitSend(
            tappedFlow: form.detectedFlow, tappedRecipient: form.recipientAddress,
            tappedAmountText: form.amountString, accountZeroShieldedBalance: 1)
    }

    func testShouldPayTheContactFromTheShieldedBalanceAlone() throws {
        said = .success(address)
        let form = try openForm()
        XCTAssertEqual(form.recipientAddress, try text(address))
        XCTAssertEqual(form.offeredSources, [.shielded])
        XCTAssertEqual(form.detectedFlow, .shieldedToShielded)
        XCTAssertTrue(form.canSend)
        XCTAssertEqual(tap(form), .shieldedToShielded)
        XCTAssertNil(form.recipientRefusal)

        let empty = form.availableSources(SendSourceBalances(
            core: 1, shielded: 0, platformAddresses: 1, largestIdentity: 1))
        XCTAssertEqual(empty, [], "no other source stands in for it")
    }

    /// The contact rotated while the form was open: neither the old address nor,
    /// without the user knowing, the new one is paid. Nor is one that nobody confirms.
    func testShouldPayNothingOnceTheContactGaveANewerAddress() throws {
        let notKnown = "This contact's private address is not known right now, so nothing was sent. Open the "
            + "contact and read it again."
        for (newer, state, refusal, name) in [
            (.success(newerAddress), .complete,
             "This contact has given a newer private address since this screen was opened, so nothing was "
                 + "sent. Open it again to pay the new one.", "addressChanged"),
            (.success(nil), .complete,
             "Nothing was sent. This contact gave no private address, so it cannot be paid privately.",
             "addressGone"),
            (.failure(Unread()), .complete, notKnown, "addressNotKnown"),
            (.success(address), .failed("x"), notKnown, "addressNotKnown"),
            (.success(address), .incomplete("x"), notKnown, "addressNotKnown"),
        ] as [(Result<Data?, Error>, ContactRequestReads.State, String, String)] {
            (said, reads) = (.success(address), .complete)
            let form = try openForm()
            (said, reads) = (newer, state)
            XCTAssertTrue(form.canSend, "nobody looked since")
            XCTAssertNil(tap(form), name)
            XCTAssertEqual(form.recipientRefusal?.text, refusal)
            XCTAssertEqual(form.recipientRefusal?.identifier, "dashpay.detail.payPrivately.\(name)")
            XCTAssertFalse(form.canSend)
            (said, reads) = (.success(address), .complete)
            XCTAssertFalse(form.canSend, "it has to be opened again")
        }

        said = .success(newerAddress)
        XCTAssertEqual(try openForm().recipientAddress, try text(newerAddress), "opened again")
    }

    /// After an uncertain payment the page was left and opened again. The notes are
    /// spoken for, so there may be no balance left to pay from.
    func testShouldSayOnAFormOpenedAgainThatAPaymentMayHaveGoneThrough() async throws {
        said = .success(address)
        let transfers = ShieldedTransfers()
        let record = ShieldedTransferRecord(credits: 1, recipient: "x", address: "x", startedAt: Date())
        _ = try? await transfers.run(record, from: walletId) {
            throw PlatformWalletError.shieldedSpendUnconfirmed("x", payment: .maybeSent)
        }
        let recipient = FixedShieldedRecipient(
            name: "bob", address: try text(address), latest: { try self.latest() })
        let form = SendViewModel(
            network: network, walletId: walletId, shieldedTransfers: transfers, recipient: recipient)
        form.amountString = "0.001"
        for sources in [[FundSource.shielded], []] {
            form.reconcileSource(available: sources)
            XCTAssertTrue(form.isShieldedTransferHeld)
            XCTAssertFalse(form.canSend)
        }
        transfers.release(walletId)
        form.reconcileSource(available: [.shielded])
        XCTAssertTrue(form.canSend)
    }

    /// By which a form for somebody else says later which payment it holds.
    func testShouldNameAPaymentByItsAmountAndRecipient() throws {
        said = .success(address)
        let amount = formatCreditsAsDash(200_000_000)
        let toBob = try openForm().recordOfShieldedTransfer(of: 200_000_000, to: "tdash1x")
        XCTAssertEqual(toBob.title, "\(amount) to bob")
        XCTAssertTrue(toBob.details.hasSuffix(" Address: tdash1x"), "the history knows no name")
        let typed = SendViewModel(network: network, walletId: walletId, shieldedTransfers: ShieldedTransfers())
        XCTAssertEqual(typed.recordOfShieldedTransfer(of: 200_000_000, to: "tdash1x").title, "\(amount) to tdash1x")
    }

    /// Spending what arrives costs the contact the same fee. It is a hint: the
    /// payment goes, and the fee is the one the form shows.
    func testShouldSayWhenTheAmountIsLessThanTheFeeShown() throws {
        said = .success(address)
        let form = try openForm()
        form.amountString = "0.00000000001"
        XCTAssertFalse(form.isBelowPrivatePaymentFee, "Rust gave no fee yet")

        form.shieldedFeeEstimates = [.transfer: 169_000_000]
        form.updateFlow()
        XCTAssertEqual(form.estimatedFee, 169_000_000)
        for (amount, isBelow) in [
            ("0.00123", true), ("0.00168999999", true), ("0.00169", false), ("1", false), ("0", false),
            ("", false),
        ] {
            form.amountString = amount
            XCTAssertEqual(form.isBelowPrivatePaymentFee, isBelow, amount)
            XCTAssertEqual(form.canSend, !["0", ""].contains(amount), amount)
        }
    }

    func testShouldAskNoContactForARecipientTheUserTyped() throws {
        let form = SendViewModel(network: network, walletId: walletId, shieldedTransfers: ShieldedTransfers())
        XCTAssertNil(form.fixedRecipient)
        XCTAssertEqual(form.recipientAddress, "")
        XCTAssertFalse(form.isShieldedTransfer)

        // A private payment in all but the contact
        form.recipientAddress = try text(address)
        form.reconcileSource(available: [.shielded])
        form.shieldedFeeEstimates = [.transfer: 169_000_000]
        form.amountString = "0.00123"
        XCTAssertEqual(form.detectedFlow, .shieldedToShielded)
        XCTAssertFalse(form.isBelowPrivatePaymentFee)
    }
}
