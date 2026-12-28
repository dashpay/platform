import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// What the identity funding screens read off an account's Platform credits
/// and off Rust's answer for a fallback address, without a network or a
/// wallet. Which addresses a spend draws from is Rust's and is tested there.
@MainActor
final class AccountAddressFundingTests: XCTestCase {
    /// Stands in for `ManagedPlatformAddressWallet.P2pqkhAddress`, which only
    /// the SDK builds.
    private struct StandInAddress: Equatable {
        let bytes: Data
    }

    private let postQuantumBytes = Data([2]) + Data(repeating: 0x22, count: 32)
    private let classicalBytes = Data([0]) + Data(repeating: 0x11, count: 20)

    private func fallback(
        _ recipient: OwnFundingRecipient<StandInAddress>,
        classical: Data?
    ) -> ShieldedCreationFallbackAddress {
        ShieldedCreationFallbackAddress.decide(
            recipient: recipient,
            postQuantumBytes: { $0.bytes },
            classicalBytes: classical)
    }

    // MARK: - Account funds

    func testShouldOfferAnAccountHoldingOnlyPostQuantumCredits() {
        let funds = OwnPlatformFunds.byAccount(
            classical: [(accountIndex: 0, credits: 0)],
            postQuantum: [(accountIndex: 0, credits: 20_000_000_000), (accountIndex: 1, credits: 5)])
        XCTAssertEqual(funds[0]?.total, 20_000_000_000)
        XCTAssertEqual(funds[0]?.classical, 0)
        XCTAssertEqual(funds[1]?.total, 5)
    }

    func testShouldShowOnlyTheTotalWithoutPostQuantumCredits() {
        let funds = PlatformAccountFunds(accountIndex: 0, classical: 50_000_000_000, postQuantum: 0)
        XCTAssertEqual(PlatformAccountFundsText.balance(funds), "0.5 DASH")
    }

    func testShouldNameThePostQuantumPartOfABalance() {
        let funds = PlatformAccountFunds(
            accountIndex: 0, classical: 30_000_000_000, postQuantum: 20_000_000_000)
        XCTAssertEqual(PlatformAccountFundsText.balance(funds), "0.5 DASH (0.2 post-quantum)")
    }

    // MARK: - Fee reserve

    func testShouldPassZeroForABlankFeeReserve() {
        XCTAssertEqual(FeeReserveInput.credits(from: ""), 0)
        XCTAssertEqual(FeeReserveInput.credits(from: "  \n"), 0)
        XCTAssertNil(FeeReserveInput.problem(""))
    }

    func testShouldReadAFeeReserveInCredits() {
        let locale = Locale(identifier: "en_US_POSIX")
        XCTAssertEqual(FeeReserveInput.credits(from: "0.001", locale: locale), 100_000_000)
        XCTAssertNil(FeeReserveInput.problem("0.001", locale: locale))
    }

    func testShouldRefuseAFeeReserveThatIsNotAnAmount() {
        let locale = Locale(identifier: "en_US_POSIX")
        for text in ["abc", "-1", "1.2.3", "0.000000000001"] {
            XCTAssertNil(FeeReserveInput.credits(from: text, locale: locale), text)
            XCTAssertNotNil(FeeReserveInput.problem(text, locale: locale), text)
        }
    }

    // MARK: - Shielded creation fallback address

    func testShouldUseThePostQuantumAddressRustOffers() {
        XCTAssertEqual(
            fallback(.postQuantum(StandInAddress(bytes: postQuantumBytes)), classical: classicalBytes),
            .use(postQuantumBytes))
    }

    func testShouldUseAClassicalAddressOnlyWhenRustSaysTheNetworkHasNoPostQuantumOnes() {
        XCTAssertEqual(fallback(.classical, classical: classicalBytes), .use(classicalBytes))
        XCTAssertEqual(
            fallback(.classical, classical: nil),
            .refuse(ShieldedCreationFallbackAddress.noClassicalAddress))
    }

    func testShouldRefuseWithRustsMessageWhenNoAddressIsOffered() {
        let refusal = fallback(
            .unavailable(message: "no unused address", canDerive: false), classical: classicalBytes)
        guard case .refuse(let text) = refusal else { return XCTFail("expected a refusal") }
        XCTAssertTrue(text.contains("no unused address"))
        XCTAssertFalse(text.contains("Derive"))
    }

    func testShouldPointToDerivingWhenTheWalletHasAddressesLeftToDerive() {
        let refusal = fallback(
            .unavailable(message: "no unused address", canDerive: true), classical: classicalBytes)
        guard case .refuse(let text) = refusal else { return XCTFail("expected a refusal") }
        XCTAssertTrue(text.contains("Derive"))
    }

    func testShouldRefuseWhileRustHasNotAnswered() {
        guard case .refuse = fallback(.asking, classical: classicalBytes) else {
            return XCTFail("expected a refusal")
        }
    }

    func testShouldReadTheFallbackFromRustsAnswer() {
        struct Refused: Error {}
        let unavailable = OwnFundingRecipient<StandInAddress>.resolved(
            offer: .failure(Refused()), addressesToDerive: 2)
        guard case .refuse = fallback(unavailable, classical: classicalBytes) else {
            return XCTFail("a refusal Rust did not class as a missing protocol version uses no P2PKH address")
        }
        let offered = OwnFundingRecipient.resolved(
            offer: .success(StandInAddress(bytes: postQuantumBytes)), addressesToDerive: nil)
        XCTAssertEqual(fallback(offered, classical: classicalBytes), .use(postQuantumBytes))
    }
}
