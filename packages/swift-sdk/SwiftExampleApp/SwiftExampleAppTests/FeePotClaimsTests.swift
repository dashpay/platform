import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

/// Who a claim of a contract's fee pot is made as (TEST_PLAN DC-12). The
/// screen appears again each time its "Claim as" list closes, and reads again
/// after Reload and after a claim: none of these may move the claim to
/// another identity.
final class FeePotClaimsTests: XCTestCase {
    private let scope = ModerationScope(contractId: "contract", generation: 1)
    private let wallet = Data([0x01])

    private func eligibility(owners: [(id: String, owed: UInt64)]) -> FeePotEligibility {
        var eligibility = FeePotEligibility()
        eligibility.add(
            ContractFeeClaimEligibility(
                contractId: "contract",
                ownerPotClaimants: owners.map(\.id),
                feeShareOwed: owners.map { ContractFeeShareOwed(identityId: $0.id, owed: $0.owed) },
                moderatorsPotClaimants: ["moderator"],
                moderatorsPotTeam: .declared
            ),
            of: wallet
        )
        return eligibility
    }

    private func read(_ owners: [(id: String, owed: UInt64)], into claims: inout FeePotClaims) throws {
        let question = try XCTUnwrap(claims.ask(about: scope))
        claims.answer(question, eligibility(owners: owners))
    }

    private func pick(_ identityId: String, in claims: inout FeePotClaims) throws {
        let claimant = try XCTUnwrap(
            claims.claimants(of: .owner).first { $0.identityIdBase58 == identityId })
        claims.pick(claimant.id, for: .owner)
    }

    /// The screen with two holders, the first owed nothing, the second picked.
    private func secondPicked() throws -> FeePotClaims {
        var claims = FeePotClaims()
        claims.show(scope)
        try read([("first", 0), ("second", 15_000_000)], into: &claims)
        XCTAssertEqual(claims.claimant(of: .owner)?.identityIdBase58, "first")
        try pick("second", in: &claims)
        return claims
    }

    private func claimed() throws -> ClaimedContractFees {
        try ClaimedContractFees.decode(fromJSON: """
        {"contractId":"contract","pot":"owner","potAfterClaim":{"credits":0},"balances":[]}
        """)
    }

    func testShouldKeepThePickWhenTheScreenAppearsAgain() throws {
        var claims = try secondPicked()

        claims.show(scope)
        XCTAssertEqual(claims.claimant(of: .owner)?.identityIdBase58, "second")

        try read([("first", 0), ("second", 15_000_000)], into: &claims)
        let claimant = try XCTUnwrap(claims.claimant(of: .owner))
        XCTAssertEqual(claimant.identityIdBase58, "second")
        XCTAssertEqual(claimant.feeShareOwed, 15_000_000)
        XCTAssertEqual(claims.claimant(of: .moderators)?.identityIdBase58, "moderator")
    }

    func testShouldKeepThePickAfterItsClaim() throws {
        var claims = try secondPicked()
        let claim = try XCTUnwrap(claims.begin(XCTUnwrap(claims.claimant(of: .owner))))
        XCTAssertTrue(claims.finish(claim, result: try claimed(), errorText: nil))

        try read([("first", 0), ("second", 0)], into: &claims)
        XCTAssertEqual(claims.claimant(of: .owner)?.identityIdBase58, "second")
        XCTAssertEqual(claims.claimant(of: .owner)?.feeShareOwed, 0)
    }

    func testShouldFallBackToTheFirstClaimantWhenThePickedOneMayNoLongerClaim() throws {
        var claims = try secondPicked()
        try read([("first", 3), ("third", 5)], into: &claims)

        XCTAssertEqual(claims.claimant(of: .owner)?.identityIdBase58, "first")
        XCTAssertEqual(claims.claimant(of: .owner)?.feeShareOwed, 3)
    }

    func testShouldKeepTheResultAndTheErrorWhenTheScreenAppearsAgain() throws {
        var claims = try secondPicked()
        let second = try XCTUnwrap(claims.claimant(of: .owner))
        let refused = try XCTUnwrap(claims.begin(second))
        XCTAssertTrue(claims.finish(refused, result: nil, errorText: "refused"))

        claims.show(scope)
        try pick("first", in: &claims)
        try read([("first", 0), ("second", 1)], into: &claims)
        XCTAssertEqual(claims.errorText, "refused")
        XCTAssertEqual(claims.attemptedAs, second, "the error is not the newly picked identity's")

        let proved = try XCTUnwrap(claims.begin(second))
        XCTAssertNil(claims.errorText)
        XCTAssertTrue(claims.finish(proved, result: try claimed(), errorText: nil))
        claims.show(scope)
        XCTAssertEqual(claims.result, try claimed())
    }

    func testShouldForgetEverythingForAnotherContractOrConnection() throws {
        for other in [
            ModerationScope(contractId: "other", generation: 1),
            ModerationScope(contractId: "contract", generation: 2),
        ] {
            var claims = try secondPicked()
            let claim = try XCTUnwrap(claims.begin(XCTUnwrap(claims.claimant(of: .owner))))
            XCTAssertTrue(claims.finish(claim, result: try claimed(), errorText: nil))

            claims.show(other)
            XCTAssertNil(claims.claimant(of: .owner))
            XCTAssertNil(claims.result)
            XCTAssertNil(claims.attemptedAs)
            let question = try XCTUnwrap(claims.ask(about: other))
            claims.answer(question, eligibility(owners: [("first", 0), ("second", 1)]))
            XCTAssertEqual(claims.claimant(of: .owner)?.identityIdBase58, "first")
        }
    }

    /// A claim that was never sent names its identity beside the error too.
    func testShouldNameTheIdentityOfAClaimThatCouldNotBeSent() throws {
        var claims = try secondPicked()
        let second = try XCTUnwrap(claims.claimant(of: .owner))
        claims.refuse(second, "no wallet")
        try pick("first", in: &claims)

        XCTAssertNil(claims.sending)
        XCTAssertEqual(claims.errorText, "no wallet")
        XCTAssertEqual(claims.attemptedAs, second)
    }

    /// A replaced SDK clears the screen while a read and a claim still run.
    func testShouldDropWhatARunningReadAndClaimBringBackAfterAClear() throws {
        var claims = try secondPicked()
        let question = try XCTUnwrap(claims.ask(about: scope))
        let claim = try XCTUnwrap(claims.begin(XCTUnwrap(claims.claimant(of: .owner))))

        claims.clear()
        claims.answer(question, eligibility(owners: [("first", 0)]))
        XCTAssertFalse(claims.finish(claim, result: nil, errorText: "late"))

        XCTAssertNil(claims.claimant(of: .owner))
        XCTAssertNil(claims.sending)
        XCTAssertNil(claims.errorText)
    }

    func testShouldTakeOnlyTheNewestOfTwoReads() throws {
        var claims = try secondPicked()
        let older = try XCTUnwrap(claims.ask(about: scope))
        try read([("first", 1), ("second", 2)], into: &claims)
        claims.answer(older, eligibility(owners: [("first", 0)]))

        XCTAssertEqual(claims.claimant(of: .owner)?.identityIdBase58, "second")
        XCTAssertEqual(claims.claimant(of: .owner)?.feeShareOwed, 2)
        XCTAssertNil(claims.ask(about: ModerationScope(contractId: "other", generation: 1)))
    }

    /// The list read while a claim is sent may no longer name its identity:
    /// the screen still shows the one that signs, and no second claim starts.
    func testShouldShowTheIdentityThatSignsWhileItsClaimIsSent() throws {
        var claims = try secondPicked()
        let second = try XCTUnwrap(claims.claimant(of: .owner))
        let claim = try XCTUnwrap(claims.begin(second))
        try read([("first", 7)], into: &claims)

        XCTAssertEqual(claims.claimant(of: .owner), second)
        XCTAssertTrue(claims.claimants(of: .owner).contains(second))
        XCTAssertNil(claims.begin(try XCTUnwrap(claims.claimants(of: .owner).last)))

        XCTAssertTrue(claims.finish(claim, result: nil, errorText: "refused"))
        XCTAssertEqual(claims.claimant(of: .owner)?.identityIdBase58, "first")
        XCTAssertEqual(claims.claimant(of: .owner)?.feeShareOwed, 7)
    }

    /// Two wallets can hold the same identity: the pick is of one of them.
    func testShouldPickTheWalletWithTheIdentity() throws {
        var both = eligibility(owners: [("same", 4)])
        both.add(
            ContractFeeClaimEligibility(
                contractId: "contract", ownerPotClaimants: ["same"], feeShareOwed: [],
                moderatorsPotClaimants: [], moderatorsPotTeam: .declared),
            of: Data([0x02])
        )
        var claims = FeePotClaims()
        claims.show(scope)
        claims.answer(try XCTUnwrap(claims.ask(about: scope)), both)
        claims.pick(claims.claimants(of: .owner)[1].id, for: .owner)
        claims.show(scope)

        XCTAssertEqual(claims.claimant(of: .owner)?.walletId, Data([0x02]))
    }
}
