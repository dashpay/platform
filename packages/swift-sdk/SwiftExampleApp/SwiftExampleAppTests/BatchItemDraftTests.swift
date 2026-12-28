//
//  BatchItemDraftTests.swift
//  SwiftExampleAppTests
//
//  How the batch composer reads typed text into one item.
//

import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

final class BatchItemDraftTests: XCTestCase {
    private static func id(_ byte: UInt8) -> Data { Data(repeating: byte, count: 32) }
    private static func b58(_ byte: UInt8) -> String { id(byte).toBase58String() }

    func testShouldNotCarryATotalPriceIntoAPricePerToken() throws {
        var draft = BatchItemDraft()
        draft.contractId = Self.b58(3)
        draft.amount = "5"
        draft.kind = .tokenDirectPurchase
        draft.price = "100"

        draft.kind = .tokenSetPrice
        XCTAssertEqual(draft.price, "", "a total is not a price per token")
        XCTAssertEqual(
            try draft.item(),
            .tokenSetPrice(contractId: Self.id(3), tokenPosition: 0, pricing: nil, publicNote: nil))

        // Back on the purchase, its total is still there.
        draft.kind = .tokenDirectPurchase
        XCTAssertEqual(draft.price, "100")
    }

    func testShouldNotCarryAFreezeTargetIntoAMintRecipient() throws {
        var draft = BatchItemDraft()
        draft.contractId = Self.b58(3)
        draft.amount = "5"
        draft.kind = .tokenFreeze
        draft.identityId = Self.b58(7)

        draft.kind = .tokenMint
        XCTAssertEqual(draft.identityId, "", "the identity a freeze acts on is not a recipient")
        XCTAssertEqual(
            try draft.item(),
            .tokenMint(contractId: Self.id(3), tokenPosition: 0, amount: 5, recipientId: nil, publicNote: nil))

        // Kinds that name the same identity share it.
        draft.kind = .tokenUnfreeze
        XCTAssertEqual(draft.identityId, Self.b58(7))
    }

    func testShouldRefuseAnIdentifierThatIsNot32Bytes() throws {
        var draft = BatchItemDraft()
        draft.kind = .tokenTransfer
        draft.amount = "1"
        draft.contractId = Self.b58(3)
        draft.identityId = Self.b58(4)
        XCTAssertEqual(
            try draft.item(),
            .tokenTransfer(contractId: Self.id(3), tokenPosition: 0, amount: 1, recipientId: Self.id(4), publicNote: nil))

        // "1" is valid base58 for a single zero byte, not an identifier.
        for short in ["1", "", Self.id(3).prefix(31).toBase58String()] {
            draft.contractId = short
            XCTAssertThrowsError(try draft.item(), "contract id \(short.debugDescription)") { error in
                XCTAssertTrue(error.localizedDescription.hasPrefix("Contract id"), error.localizedDescription)
            }
        }
        draft.contractId = Self.b58(3)
        draft.identityId = "1"
        XCTAssertThrowsError(try draft.item()) { error in
            XCTAssertTrue(error.localizedDescription.hasPrefix("Recipient id"), error.localizedDescription)
        }
    }
}
