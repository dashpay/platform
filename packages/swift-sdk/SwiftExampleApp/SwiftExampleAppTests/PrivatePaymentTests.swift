import SwiftData
import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

/// Paying a contact at the private address of their latest request (TEST_PLAN
/// DP-66): what the contact's page offers, and the Send form it opens.
@MainActor
final class PrivatePaymentTests: XCTestCase {
    private let alice = Data(repeating: 1, count: 32)
    private let bob = Data(repeating: 2, count: 32)
    private let carol = Data(repeating: 4, count: 32)
    private let walletId = Data(repeating: 3, count: 32)
    private let network = Network.testnet

    /// Two addresses the wallet reads as shielded ones
    private let address = Data(hexString:
        "e126993647eb0c9a4b476e2823380ead099e803ea52c980146e6fa42cfeb9d2ef8f7b1d6e764821d706397")!
    private let newerAddress = Data(hexString:
        "936389bea5f4472a82d8c933ce9763f88ce0d8955ebc61b0cbe42914350f1c9b38978c673e4a1247b890ba")!

    private var container: ModelContainer!
    private var handler: PlatformWalletPersistenceHandler!

    override func setUp() async throws {
        container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        context.insert(PersistentIdentity(identityId: alice, network: network))
        try context.save()
        handler = PlatformWalletPersistenceHandler(modelContainer: container, network: network)
    }

    /// Stores a request between alice and `contact` as the wallet does.
    private func store(_ address: Data?, of contact: Data, isOutgoing: Bool = false) throws {
        handler.beginChangeset(walletId: walletId)
        var request = PlatformWalletPersistenceHandler.ContactRequestSnapshot(
            ownerIdentityId: alice, contactIdentityId: contact, isOutgoing: isOutgoing,
            senderKeyIndex: 0, recipientKeyIndex: 0, accountReference: 0,
            encryptedPublicKey: Data(), encryptedAccountLabel: nil, autoAcceptProof: nil,
            coreHeightCreatedAt: 0, createdAtMillis: 1, paymentChannelBroken: false,
            contactAlias: nil, contactNote: nil, contactHidden: false, contactAccountLabel: nil,
            contactAcceptedAccounts: [])
        request.contactShieldedAddress = address
        try handler.persistContacts(
            walletId: walletId, upserts: [request], removedSent: [], removedIncoming: [], ignored: [])
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
    }

    private func text(_ address: Data) throws -> String {
        try XCTUnwrap(DashPayProfile.paymentAddressString(kind: .shielded, bytes: address, network: network))
    }

    private func latest() -> String? {
        storedPrivateAddress(in: container, of: bob, givenTo: alice, network: network)
    }

    // MARK: - What the contact's page offers

    func testShouldOfferToPayOnlyAnAddressReadSinceTheAppWasStarted() {
        let pay = PrivatePaymentOffer(reads: .complete, hasAddress: true)
        XCTAssertEqual(pay, .pay)
        XCTAssertEqual(
            pay.text,
            "Paid from this wallet's shielded balance to the private address this contact gave you.")
        XCTAssertNil(pay.readControl)

        for hasAddress in [true, false] {
            let notRead = PrivatePaymentOffer(reads: .notRead, hasAddress: hasAddress)
            XCTAssertEqual(
                notRead.text,
                "Not read yet. This contact's private address is read with the contact requests, and that "
                    + "has not happened since the app was started.")
            XCTAssertEqual(notRead.readControl, "Read now")
            for (state, control) in [
                (.reading, nil), (.incomplete("why"), "Read again"), (.failed("why"), "Read again"),
            ] as [(ContactRequestReads.State, String?)] {
                let offer = PrivatePaymentOffer(reads: state, hasAddress: hasAddress)
                XCTAssertEqual(offer, .unread(state), "the stored address may be an older one")
                XCTAssertEqual(offer.text, state.text(isListEmpty: true))
                XCTAssertEqual(offer.readControl, control)
            }
        }
    }

    func testShouldSayThatAContactGaveNoAddressOnlyAfterACompleteRead() {
        let none = PrivatePaymentOffer(reads: .complete, hasAddress: false)
        XCTAssertEqual(none, .noAddress)
        XCTAssertEqual(none.text, "This contact gave no private address, so it cannot be paid privately.")
        XCTAssertNil(none.readControl)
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

    // MARK: - The address

    func testShouldReadTheAddressOfTheContactsLatestRequest() throws {
        XCTAssertNil(latest())
        try store(newerAddress, of: bob, isOutgoing: true)
        try store(newerAddress, of: carol)
        XCTAssertNil(latest(), "neither this identity's own request nor another contact's")
        try store(address, of: bob)
        XCTAssertEqual(latest(), try text(address))
        try store(newerAddress, of: bob)
        XCTAssertEqual(latest(), try text(newerAddress))
        try store(nil, of: bob)
        XCTAssertNil(latest())
    }

    // MARK: - The form

    private func openForm() throws -> SendViewModel {
        let recipient = FixedShieldedRecipient(name: "bob", address: try XCTUnwrap(latest()), latest: latest)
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
        try store(address, of: bob)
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
    /// without the user knowing, the new one is paid.
    func testShouldPayNothingOnceTheContactGaveANewerAddress() throws {
        for (newer, refusal) in [
            (newerAddress,
             "This contact has given a newer private address since this screen was opened, so nothing was "
                 + "sent. Open it again to pay the new one."),
            (nil, "Nothing was sent. This contact gave no private address, so it cannot be paid privately."),
        ] as [(Data?, String)] {
            try store(address, of: bob)
            let form = try openForm()
            try store(newer, of: bob)
            XCTAssertTrue(form.canSend, "nothing was read since")
            XCTAssertNil(tap(form))
            XCTAssertEqual(form.recipientRefusal, refusal)
            XCTAssertFalse(form.canSend)
            try store(address, of: bob)
            XCTAssertFalse(form.canSend, "it has to be opened again")
        }

        try store(newerAddress, of: bob)
        XCTAssertEqual(try openForm().recipientAddress, try text(newerAddress), "opened again")
    }

    /// After an uncertain payment the page was left and opened again. The notes are
    /// spoken for, so there may be no balance left to pay from.
    func testShouldSayOnAFormOpenedAgainThatAPaymentMayHaveGoneThrough() async throws {
        try store(address, of: bob)
        let transfers = ShieldedTransfers()
        _ = try? await transfers.run(from: walletId) {
            throw PlatformWalletError.shieldedSpendUnconfirmed("x", payment: .maybeSent)
        }
        let recipient = FixedShieldedRecipient(name: "bob", address: try text(address), latest: latest)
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

    func testShouldAskNoContactForARecipientTheUserTyped() {
        let form = SendViewModel(network: network, walletId: walletId, shieldedTransfers: ShieldedTransfers())
        XCTAssertNil(form.fixedRecipient)
        XCTAssertEqual(form.recipientAddress, "")
        XCTAssertFalse(form.isShieldedTransfer)
    }
}
