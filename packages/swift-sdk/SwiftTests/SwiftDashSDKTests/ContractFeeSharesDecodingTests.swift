import Foundation
import XCTest
@testable import SwiftDashSDK

/// Hermetic tests for the fee share JSON the `rs-sdk-ffi` reads
/// (`dash_sdk_contract_get_fee_share_*`) and the `rs-platform-wallet-ffi`
/// writes (`platform_wallet_contract_fee_share_*`) return, decoded exactly as
/// the `SDK` and `ManagedPlatformWallet` wrappers decode it.
///
/// The payloads are the ones the FFI crates' own tests pin
/// (`packages/rs-sdk-ffi/src/contract_fee_shares.rs` and
/// `packages/rs-platform-wallet-ffi/src/contract_fee_shares.rs`). No SDK
/// handle, no wallet handle, no network.
final class ContractFeeSharesDecodingTests: XCTestCase {
    private let id1 = "4vJ9JU1bJJE96FWSJKvHsmmFADCg4gpZQff4P3bkLKi"
    private let id2 = "8qbHbw2BbbTHBW1sbeqakYXVKRQM8Ne7pLK7m6CVfeR"
    private let id3 = "CktRuQ2mttgRGkXJtyksdKHjUdc2C4TgDzyB98oEzy8"

    /// 2^64, the first value 64 bits do not hold.
    private let wideIndex = UInt128(UInt64.max) + 1
    private let wideIndexText = "18446744073709551616"
    private let maxText = "340282366920938463463374607431768211455"

    // MARK: Reads

    func testShouldDecodeAHoldingStateWithItsWideValuesExactly() throws {
        let state = try ContractModerationJSON.decode(ContractFeeShareHoldingState.self, from: """
        {"contractId":"\(id1)",\
        "holding":{"shares":300000,"settledIndex":"\(wideIndexText)","unclaimed":18446744073709551615},\
        "potCredits":18446744073709551615,"paidOut":"\(maxText)"}
        """)
        XCTAssertEqual(state.contractId, id1)
        XCTAssertEqual(
            state.holding,
            ContractFeeShareHolding(shares: 300_000, settledIndex: wideIndex, unclaimed: .max))
        XCTAssertEqual(state.potCredits, .max)
        XCTAssertEqual(state.paidOut, UInt128.max)
    }

    /// An identity without a holding on a contract without fee shares: Rust
    /// writes neither key, and neither is made up here.
    func testShouldDecodeAStateWithoutAHoldingAndWithoutFeeShares() throws {
        let state = try ContractModerationJSON.decode(
            ContractFeeShareHoldingState.self, from: "{\"contractId\":\"\(id1)\",\"potCredits\":7}")
        XCTAssertNil(state.holding)
        XCTAssertNil(state.paidOut)
        XCTAssertEqual(state.potCredits, 7)
    }

    func testShouldDecodeAHoldersPageInTheOrderItCameWithItsCursor() throws {
        let page = try ContractModerationJSON.decode(ContractFeeShareHoldersPage.self, from: """
        {"holders":[\
        {"identityId":"\(id3)","shares":5,"settledIndex":"12","unclaimed":0},\
        {"identityId":"\(id2)","shares":0,"settledIndex":"\(wideIndexText)","unclaimed":7200000}],\
        "nextStartAfter":"\(id2)"}
        """)
        XCTAssertEqual(
            page.holders,
            [
                ContractFeeShareHolder(identityId: id3, shares: 5, settledIndex: 12, unclaimed: 0),
                ContractFeeShareHolder(
                    identityId: id2, shares: 0, settledIndex: wideIndex, unclaimed: 7_200_000),
            ])
        XCTAssertEqual(page.holders.map(\.id), [id3, id2], "the order is the node's, not sorted here")
        XCTAssertEqual(page.holders[1].holding.unclaimed, 7_200_000)
        XCTAssertEqual(page.nextStartAfter, id2)

        let last = try ContractModerationJSON.decode(
            ContractFeeShareHoldersPage.self, from: "{\"holders\":[]}")
        XCTAssertTrue(last.holders.isEmpty)
        XCTAssertNil(last.nextStartAfter, "a page without a cursor is the last")
    }

    /// Offers come in seller id order whatever their prices are: the dearest
    /// stays first.
    func testShouldDecodeAnOffersPageWithoutSortingItByPrice() throws {
        let page = try ContractModerationJSON.decode(ContractFeeShareOffersPage.self, from: """
        {"offers":[\
        {"sellerId":"\(id1)","shares":200000,"pricePerShare":18446744073709551615},\
        {"sellerId":"\(id2)","shares":1,"pricePerShare":1}]}
        """)
        XCTAssertEqual(
            page.offers,
            [
                ContractFeeShareOpenOffer(sellerId: id1, shares: 200_000, pricePerShare: .max),
                ContractFeeShareOpenOffer(sellerId: id2, shares: 1, pricePerShare: 1),
            ])
        XCTAssertNil(page.nextStartAfter)

        let one = try ContractModerationJSON.decode(ContractFeeShareOpenOffer.self, from: """
        {"sellerId":"\(id3)","shares":200000,"pricePerShare":1000}
        """)
        XCTAssertEqual(one, ContractFeeShareOpenOffer(sellerId: id3, shares: 200_000, pricePerShare: 1_000))
    }

    func testShouldRefuseAWideValueThatIsNotADecimalNumber() {
        for bad in ["\"0x10\"", "\"-1\"", "\"340282366920938463463374607431768211456\"", "12"] {
            XCTAssertThrowsError(
                try ContractModerationJSON.decode(ContractFeeShareHolding.self, from: """
                {"shares":1,"settledIndex":\(bad),"unclaimed":0}
                """),
                bad
            ) { error in
                guard case SDKError.serializationError = error else {
                    return XCTFail("\(bad): expected a serialization error, got \(error)")
                }
            }
        }
    }

    // MARK: Writes

    func testShouldDecodeTheStateATransferAffects() throws {
        let state = try ContractFeeShareTransferState.decode(fromJSON: """
        {"contractId":"\(id1)","senderId":"\(id2)",\
        "senderHolding":{"shares":500000,"settledIndex":"\(wideIndexText)","unclaimed":7200000},\
        "senderOffer":{"shares":100000,"pricePerShare":18446744073709551615},\
        "recipientId":"\(id3)","recipientHolding":null}
        """)
        XCTAssertEqual(state.contractId, id1)
        XCTAssertEqual(state.senderId, id2)
        XCTAssertEqual(
            state.senderHolding,
            ContractFeeShareHolding(shares: 500_000, settledIndex: wideIndex, unclaimed: 7_200_000))
        XCTAssertEqual(state.senderOffer, ContractFeeShareOffer(shares: 100_000, pricePerShare: .max))
        XCTAssertEqual(state.recipientId, id3)
        XCTAssertNil(state.recipientHolding)
    }

    func testShouldDecodeAnOfferAndNoOfferOnceItIsWithdrawn() throws {
        let offered = try ContractFeeShareOfferState.decode(fromJSON: """
        {"contractId":"\(id1)","sellerId":"\(id2)","offer":{"shares":200000,"pricePerShare":1000}}
        """)
        XCTAssertEqual(offered.offer, ContractFeeShareOffer(shares: 200_000, pricePerShare: 1_000))
        XCTAssertEqual(offered.sellerId, id2)

        let withdrawn = try ContractFeeShareOfferState.decode(fromJSON: """
        {"contractId":"\(id1)","sellerId":"\(id2)","offer":null}
        """)
        XCTAssertNil(withdrawn.offer)
    }

    func testShouldDecodeTheStateAPurchaseAffects() throws {
        let state = try ContractFeeSharePurchaseState.decode(fromJSON: """
        {"contractId":"\(id1)","buyerId":"\(id2)",\
        "buyerHolding":{"shares":50000,"settledIndex":"12","unclaimed":0},\
        "buyerBalance":18446744073709551615,"sellerId":"\(id3)",\
        "sellerHolding":{"shares":550000,"settledIndex":"12","unclaimed":7200000},\
        "sellerOffer":{"shares":150000,"pricePerShare":1000},"sellerBalance":50000000}
        """)
        XCTAssertEqual(state.buyerId, id2)
        XCTAssertEqual(state.buyerHolding?.shares, 50_000)
        XCTAssertEqual(state.buyerBalance, .max)
        XCTAssertEqual(state.sellerId, id3)
        XCTAssertEqual(state.sellerHolding?.unclaimed, 7_200_000)
        XCTAssertEqual(state.sellerOffer, ContractFeeShareOffer(shares: 150_000, pricePerShare: 1_000))
        XCTAssertEqual(state.sellerBalance, 50_000_000)

        let bare = try ContractFeeSharePurchaseState.decode(fromJSON: """
        {"contractId":"\(id1)","buyerId":"\(id2)","buyerHolding":null,"buyerBalance":1,\
        "sellerId":"\(id3)","sellerHolding":null,"sellerOffer":null,"sellerBalance":null}
        """)
        XCTAssertNil(bare.buyerHolding)
        XCTAssertNil(bare.sellerHolding)
        XCTAssertNil(bare.sellerOffer)
        XCTAssertNil(bare.sellerBalance)
    }

    /// A write decodes its output through `readingPaidOutput` once Rust
    /// reported the transition as sent: an output that does not decode reads
    /// as "may have gone through", never as a refusal before any payment.
    func testShouldClassAnUnreadableOutputOfAWriteAsMaybeSent() {
        let reads: [(String, () throws -> Any)] = [
            ("transfer", { try ContractFeeShareTransferState.decode(fromJSON: "[]") }),
            ("offer", { try ContractFeeShareOfferState.decode(fromJSON: "{\"contractId\":1}") }),
            ("purchase", { try ContractFeeSharePurchaseState.decode(fromJSON: "{}") }),
        ]
        for (what, read) in reads {
            XCTAssertThrowsError(try PlatformWalletError.readingPaidOutput(read), what) { error in
                guard case PlatformWalletError.deserialization(_, let payment) = error else {
                    return XCTFail("\(what): expected a deserialization error, got \(error)")
                }
                XCTAssertEqual(payment, .maybeSent, what)
            }
        }
    }

    // MARK: The claim of a shared owner pot

    /// The claim of a shared owner pot has the four keys of a whole pot's
    /// claim and `sharedOwnerPot` beside them. It names no amount paid.
    func testShouldDecodeTheClaimOfASharedOwnerPot() throws {
        let claimed = try ClaimedContractFees.decode(fromJSON: """
        {"contractId":"\(id1)","pot":"owner","potAfterClaim":{"credits":5145000},\
        "balances":[{"identityId":"\(id3)","balance":9000000}],\
        "sharedOwnerPot":{"claimantId":"\(id3)","payout":"holding",\
        "holding":{"shares":600000,"settledIndex":"\(wideIndexText)","unclaimed":0},\
        "owed":0,"paidOut":"\(maxText)"}}
        """)
        XCTAssertEqual(claimed.pot, .owner)
        XCTAssertEqual(claimed.potAfterClaim.credits, 5_145_000)
        XCTAssertNil(claimed.potAfterClaim.lastClaimEpoch, "the pot was never paid out whole")
        XCTAssertEqual(claimed.balances, [ContractFeeClaimBalance(identityId: id3, balance: 9_000_000)])
        XCTAssertEqual(
            claimed.sharedOwnerPot,
            ContractSharedOwnerPotClaim(
                claimantId: id3,
                payout: .holding,
                holding: ContractFeeShareHolding(shares: 600_000, settledIndex: wideIndex, unclaimed: 0),
                owed: 0,
                paidOut: .max))
    }

    func testShouldDecodeEveryPayoutRustNamesAndAHoldingTheClaimRemoved() throws {
        for (name, payout) in [
            ("holding", ContractSharedOwnerPotPayout.holding),
            ("wholePotOrHolding", .wholePotOrHolding),
            ("notEstablished", .notEstablished),
        ] {
            let claimed = try ClaimedContractFees.decode(fromJSON: """
            {"contractId":"\(id1)","pot":"owner",\
            "potAfterClaim":{"credits":0,"lastClaimEpoch":2,"lastClaimTimeMs":1600000000000,\
            "lastClaimantId":"\(id3)"},"balances":[],\
            "sharedOwnerPot":{"claimantId":"\(id3)","payout":"\(name)","holding":null,\
            "owed":7,"paidOut":"0"}}
            """)
            XCTAssertEqual(claimed.sharedOwnerPot?.payout, payout)
            XCTAssertNil(claimed.sharedOwnerPot?.holding)
            XCTAssertEqual(claimed.sharedOwnerPot?.owed, 7)
            XCTAssertEqual(claimed.potAfterClaim.lastClaimantId, id3)
        }
        XCTAssertEqual(
            ContractSharedOwnerPotPayout.allCases.map(\.rawValue),
            ["holding", "wholePotOrHolding", "notEstablished"])
    }

    /// A pot paid out whole has no `sharedOwnerPot`, and none is made up.
    func testShouldLeaveSharedOwnerPotNilForAPotPaidOutWhole() throws {
        let claimed = try ClaimedContractFees.decode(fromJSON: """
        {"contractId":"\(id1)","pot":"owner","potAfterClaim":{"credits":2,"lastClaimEpoch":12,\
        "lastClaimTimeMs":1700000000000,"lastClaimantId":"\(id3)"},"balances":[]}
        """)
        XCTAssertNil(claimed.sharedOwnerPot)
    }

    /// A payout this SDK does not know is refused, not read as one it knows:
    /// the claim was sent, so the failure is classed as maybe sent.
    func testShouldRefuseAPayoutItDoesNotKnow() {
        XCTAssertThrowsError(
            try PlatformWalletError.readingPaidOutput {
                try ClaimedContractFees.decode(fromJSON: """
                {"contractId":"\(self.id1)","pot":"owner","potAfterClaim":{"credits":0},"balances":[],\
                "sharedOwnerPot":{"claimantId":"\(self.id3)","payout":"refunded","holding":null,\
                "owed":0,"paidOut":"0"}}
                """)
            }
        ) { error in
            guard case PlatformWalletError.deserialization(_, let payment) = error else {
                return XCTFail("expected a deserialization error, got \(error)")
            }
            XCTAssertEqual(payment, .maybeSent)
        }
    }

    func testShouldDecodeWhatEachOwnerPotClaimantIsOwed() throws {
        let eligibility = try ContractFeeClaimEligibility.decode(fromJSON: """
        {"contractId":"\(id1)","ownerPotClaimants":["\(id2)"],\
        "feeShareOwed":[{"identityId":"\(id2)","owed":7200000}],\
        "moderatorsPotClaimants":["\(id2)","\(id3)"],"moderatorsPotTeam":"electedSeated"}
        """)
        XCTAssertEqual(eligibility.feeShareOwed, [ContractFeeShareOwed(identityId: id2, owed: 7_200_000)])
        XCTAssertEqual(eligibility.claimants(of: .owner), [id2])
    }
}
