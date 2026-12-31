import XCTest
@testable import SwiftExampleApp

/// What the app shows and offers for a document's price (TEST_PLAN DOC-06,
/// DOC-07). `zeroPriceIsFree` is the SDK's answer: `false` on a network at
/// protocol version 15, `true` from 16 on, `nil` before any verified answer.
final class DocumentPriceOfferTests: XCTestCase {

    func testShouldNotOfferADocumentWithoutAPrice() {
        for zeroPriceIsFree in [false, true, nil] {
            let offer = DocumentPriceOffer(price: nil, zeroPriceIsFree: zeroPriceIsFree)
            XCTAssertNil(offer.purchasePrice)
            XCTAssertEqual(offer.priceText, "Not for sale")
            XCTAssertEqual(offer.refusal, "This document is not currently for sale.")
        }
    }

    func testShouldOfferAPriceOf0AsFreeWhereTheNetworkCarriesItOut() {
        let offer = DocumentPriceOffer(price: 0, zeroPriceIsFree: true)
        XCTAssertEqual(offer.purchasePrice, 0)
        XCTAssertEqual(offer.priceText, "Free, only the fees are paid")
        XCTAssertEqual(offer.purchaseTitle, "Purchase for Free (only the fees)")
        XCTAssertNil(offer.refusal)
    }

    func testShouldSayWhyAPriceOf0IsNotOfferedElsewhere() {
        for (zeroPriceIsFree, reason) in [(false, "cannot carry out"), (nil, "not known yet")] as [(Bool?, String)] {
            let offer = DocumentPriceOffer(price: 0, zeroPriceIsFree: zeroPriceIsFree)
            XCTAssertNil(offer.purchasePrice)
            XCTAssertEqual(offer.priceText, "0 credits")
            XCTAssertEqual(offer.refusal?.contains(reason), true, offer.refusal ?? "nil")
            XCTAssertEqual(offer.refusal?.contains("for sale"), false, "0 is not the same as no price")
        }
    }

    func testShouldOfferAPositivePriceOnEveryNetwork() {
        for zeroPriceIsFree in [false, true, nil] {
            let offer = DocumentPriceOffer(price: 1_000, zeroPriceIsFree: zeroPriceIsFree)
            XCTAssertEqual(offer.purchasePrice, 1_000)
            XCTAssertEqual(offer.priceText, "1000 credits")
            XCTAssertEqual(offer.purchaseTitle, "Purchase for 1000 credits")
            XCTAssertNil(offer.refusal)
        }
    }

    func testShouldWarnAnOwnerOnlyAboutAPriceOf0() {
        for text in ["0", " 0 ", "000"] {
            XCTAssertTrue(DocumentPriceOffer.isZero(text), text)
        }
        for text in ["", "1", "10", "abc", "-0.5"] {
            XCTAssertFalse(DocumentPriceOffer.isZero(text), text)
        }
        XCTAssertTrue(DocumentPriceOffer.zeroPriceWarning.contains("free"))
    }
}
