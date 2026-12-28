import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// The form that sends an identity's credits to a Platform address: what it
/// reads from the typed text, and when it may send.
final class IdentityToAddressTransferTests: XCTestCase {
    private let locale = Locale(identifier: "en_US")
    private let balance: Int64 = 100_000_000_000

    /// Storage bytes of a P2PKH and of a P2PQKH address.
    private let addresses = [
        Data([0]) + Data(repeating: 0x11, count: 20),
        Data([2]) + Data(repeating: 0x22, count: 32),
    ]

    private func input(_ recipient: String, _ amount: String) -> IdentityToAddressTransferInput {
        IdentityToAddressTransferInput(recipientText: recipient, amountText: amount)
    }

    // MARK: - Input

    func testShouldReadARequestForAnAddressOfAnyType() throws {
        for bytes in addresses {
            let text = try XCTUnwrap(PlatformRecipientInput.displayAddress(
                type: bytes[0], hash: Data(bytes.dropFirst()), network: .testnet))
            XCTAssertEqual(
                input(" \(text)\n", "0.1").request(on: .testnet, balance: balance, locale: locale),
                .init(recipient: bytes, credits: 10_000_000_000), text)
            // The same text names no address on mainnet.
            XCTAssertNil(input(text, "0.1").request(on: .mainnet, balance: balance, locale: locale))
            XCTAssertTrue(input(text, "0.1").hasRecipientProblem(on: .mainnet))
        }
    }

    func testShouldReadTheAmountToTheCredit() {
        let cases: [(String, UInt64?)] = [
            ("1", 100_000_000_000), ("0.00000000001", 1), (".5", 50_000_000_000),
            ("0", nil), ("", nil), ("-1", nil), ("1e3", nil), ("0.000000000001", nil),
        ]
        for (text, credits) in cases {
            XCTAssertEqual(input("", text).credits(locale: locale), credits, text)
        }
        // The decimal pad of a comma locale types a comma.
        XCTAssertEqual(input("", "0,1").credits(locale: Locale(identifier: "pl_PL")), 10_000_000_000)
    }

    func testShouldNameTheProblemOfAnAmountOnlyOnceTyped() {
        let cases: [(String, Int64, IdentityToAddressTransferInput.AmountProblem?)] = [
            ("", balance, nil), ("  ", balance, nil),
            ("abc", balance, .notAnAmount), ("0", balance, .notAnAmount),
            // The whole balance is not refused here: Rust judges the fee.
            ("1", balance, nil),
            ("1.00000000001", balance, .aboveBalance),
            ("0.1", 0, .aboveBalance), ("0.1", -5, .aboveBalance),
        ]
        for (text, balance, problem) in cases {
            XCTAssertEqual(
                input("", text).amountProblem(balance: balance, locale: locale), problem, "\(text) of \(balance)")
        }
    }

    func testShouldHaveNoRequestWhileAnInputIsMissingOrWrong() {
        let recipient = addresses[1].toHexString()
        XCTAssertNotNil(input(recipient, "1").request(on: .testnet, balance: balance, locale: locale))
        for incomplete in [
            input("", "1"), input("tdash1nonsense", "1"), input(recipient, ""), input(recipient, "2"),
        ] {
            XCTAssertNil(incomplete.request(on: .testnet, balance: balance, locale: locale), "\(incomplete)")
        }
        XCTAssertFalse(input(" ", "1").hasRecipientProblem(on: .testnet))
        XCTAssertTrue(input("tdash1nonsense", "1").hasRecipientProblem(on: .testnet))
    }

    func testShouldFillInTheAddressTheWalletOffers() {
        var form = input("old recipient", "0.1")
        form.useOwnAddress(.postQuantum("tdash1own"))
        XCTAssertEqual(form.recipientText, "tdash1own")
        XCTAssertNil(form.ownAddressNotice)
        XCTAssertEqual(form.amountText, "0.1")
    }

    /// Without an own address nothing stays ready to send to the recipient
    /// the user meant to replace, whatever is typed as the amount after it.
    func testShouldDropTheEarlierRecipientWhenTheWalletOffersNoAddress() {
        let earlier = addresses[1].toHexString()
        for answer: OwnFundingRecipient<String> in [
            .asking, .classical, .unavailable(message: "offline", canDerive: false),
        ] {
            var form = input(earlier, "0.1")
            XCTAssertNotNil(form.request(on: .testnet, balance: balance, locale: locale))
            form.useOwnAddress(answer)
            form.amountText = "0.2"
            XCTAssertNil(form.request(on: .testnet, balance: balance, locale: locale), "\(answer)")
            XCTAssertEqual(form.ownAddressNotice == nil, answer == .asking, "\(answer)")
        }
    }

    // MARK: - Holds

    private let identityId = Data(repeating: 3, count: 32)
    private let otherId = Data(repeating: 4, count: 32)

    private func error(_ payment: PlatformPaymentClass?) -> Error {
        PlatformWalletError.walletOperation("refused", payment: payment)
    }

    @MainActor
    func testShouldRefuseASecondTransferWhileOneRuns() {
        let transfers = IdentityToAddressTransfers()
        XCTAssertTrue(transfers.begin(identityId))
        XCTAssertTrue(transfers.isRunning(identityId))
        XCTAssertFalse(transfers.begin(identityId))
        XCTAssertTrue(transfers.permitsTransfer(from: otherId), "only the identity that sends")

        transfers.succeed(identityId)
        XCTAssertFalse(transfers.isRunning(identityId))
        XCTAssertNil(transfers.failure(of: identityId))
        XCTAssertTrue(transfers.begin(identityId))
    }

    /// Editing the form, or opening it again, clears a refusal that sent
    /// nothing. One that may have gone through stays until it is released.
    @MainActor
    func testShouldHoldAfterATransferThatMayHaveGoneThroughUntilReleased() {
        for payment in [PlatformPaymentClass.maybeSent, nil] {
            let transfers = IdentityToAddressTransfers()
            XCTAssertTrue(transfers.begin(identityId))
            transfers.fail(identityId, error: error(payment))
            transfers.clearSettledFailure(of: identityId)
            XCTAssertNotNil(transfers.failure(of: identityId))
            XCTAssertFalse(transfers.begin(identityId))
            XCTAssertTrue(transfers.permitsTransfer(from: otherId))

            transfers.release(identityId)
            XCTAssertTrue(transfers.begin(identityId))
        }
    }

    @MainActor
    func testShouldAllowANewTransferAfterOneThatSentNothing() {
        let transfers = IdentityToAddressTransfers()
        XCTAssertTrue(transfers.begin(identityId))
        transfers.fail(identityId, error: error(PlatformPaymentClass(delivery: .notSent, isRetryable: false)))
        XCTAssertEqual(transfers.failure(of: identityId)?.message.hasPrefix("Nothing was sent."), true)
        XCTAssertTrue(transfers.permitsTransfer(from: identityId))
        transfers.clearSettledFailure(of: identityId)
        XCTAssertNil(transfers.failure(of: identityId))

        // An error raised before the wallet was asked is no failed payment.
        XCTAssertTrue(transfers.begin(identityId))
        transfers.fail(identityId, error: CocoaError(.fileNoSuchFile))
        XCTAssertNil(transfers.failure(of: identityId))
        XCTAssertTrue(transfers.permitsTransfer(from: identityId))
    }
}
