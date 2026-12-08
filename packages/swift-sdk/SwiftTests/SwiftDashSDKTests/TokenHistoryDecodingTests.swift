import Foundation
import XCTest
@testable import SwiftDashSDK

/// Hermetic tests for what the `ManagedPlatformWallet` token history reads
/// send to and decode from `rs-platform-wallet-ffi`'s `tokens/history.rs`:
/// the numbers of the query arguments and the page JSON, decoded exactly as
/// the wrapper decodes it.
///
/// The payloads are the ones the FFI's `tokens/history.rs` tests pin.
/// No wallet handle, no network.
final class TokenHistoryDecodingTests: XCTestCase {
    /// 32 bytes of 1, of 2 and of 3 in base58, as in the FFI's tests.
    private let id1 = "4vJ9JU1bJJE96FWSJKvHsmmFADCg4gpZQff4P3bkLKi"
    private let id2 = "8qbHbw2BbbTHBW1sbeqakYXVKRQM8Ne7pLK7m6CVfeR"
    private let id3 = "CktRuQ2mttgRGkXJtyksdKHjUdc2C4TgDzyB98oEzy8"

    private func bytes(_ byte: UInt8) -> Data {
        Data(repeating: byte, count: 32)
    }

    /// A one-entry page around `event`, the envelope the FFI's tests render.
    private func page(type: String, event: String, next: String = "null") -> Data {
        Data(
            (#"{"entries":[{"documentId":"\#(id3)","actorId":"\#(id1)","createdAtMs":1765000000000,"#
                + #""blockHeight":774044,"type":"\#(type)","event":\#(event)}],"nextStartAfter":\#(next)}"#)
                .utf8
        )
    }

    private func decodedEvent(type: String, event: String) throws -> TokenHistoryEvent {
        let page = try ManagedPlatformWallet.decodeTokenHistoryPage(page(type: type, event: event))
        XCTAssertEqual(page.entries.count, 1)
        return try XCTUnwrap(page.entries.first).event
    }

    // MARK: Arguments

    /// The numbers must agree with the order of the Rust wallet's
    /// `TokenHistoryKind::ALL`, which the FFI's
    /// `should_decode_a_kind_as_its_position_in_the_wallets_list` pins by
    /// document type name.
    func testShouldSendTheKindsAsTheirPositionsInTheWalletsList() {
        let names = TokenHistoryKind.allCases.map { "\($0)" }
        XCTAssertEqual(
            names,
            [
                "mint", "burn", "transfer", "claim", "directPricing", "directPurchase",
                "freeze", "unfreeze", "destroyFrozenFunds", "emergencyAction", "configUpdate",
            ]
        )
        XCTAssertEqual(TokenHistoryKind.allCases.map(\.rawValue), Array(0...10))
    }

    func testShouldSendRolesAndEmergencyActionsAsTheFFINumbers() {
        XCTAssertEqual(TokenHistoryRole.actor.rawValue, 0)
        XCTAssertEqual(TokenHistoryRole.subject.rawValue, 1)
        XCTAssertEqual(TokenHistoryEmergencyAction.pause.rawValue, 0)
        XCTAssertEqual(TokenHistoryEmergencyAction.resume.rawValue, 1)
    }

    /// The answers are the Rust wallet's, asked through the FFI (no wallet, no
    /// network); the FFI's `should_report_which_reads_the_wallet_has_for_each_kind`
    /// pins the same four.
    func testShouldAskTheWalletWhichReadsAKindHas() throws {
        XCTAssertTrue(try TokenHistoryKind.mint.isIndexedByDate())
        XCTAssertFalse(try TokenHistoryKind.freeze.isIndexedByDate())
        XCTAssertTrue(try TokenHistoryKind.freeze.isIndexed(byIdentityAs: .subject))
        XCTAssertFalse(try TokenHistoryKind.claim.isIndexed(byIdentityAs: .actor))
    }

    /// A page built in code equals the one decoded from the FFI's JSON.
    func testShouldBuildAPageEqualToTheDecodedOne() throws {
        let decoded = try ManagedPlatformWallet.decodeTokenHistoryPage(
            page(
                type: "directPurchase",
                event: #"{"amount":"5","totalCost":"5000"}"#,
                next: #""\#(id3)""#
            )
        )
        let built = TokenHistoryPage(
            entries: [
                TokenHistoryEntry(
                    documentId: bytes(3),
                    actorId: bytes(1),
                    createdAtMs: 1_765_000_000_000,
                    blockHeight: 774_044,
                    event: .directPurchase(amount: 5, totalCost: 5000)
                ),
            ],
            nextStartAfter: bytes(3)
        )
        XCTAssertEqual(decoded, built)
    }

    // MARK: Page

    func testShouldDecodeTheEnvelopeOfAnEntryAndTheCursorOfTheNextPage() throws {
        let page = try ManagedPlatformWallet.decodeTokenHistoryPage(
            page(
                type: "directPurchase",
                event: #"{"amount":"5","totalCost":"5000"}"#,
                next: #""\#(id3)""#
            )
        )
        let entry = try XCTUnwrap(page.entries.first)
        XCTAssertEqual(entry.documentId, bytes(3))
        XCTAssertEqual(entry.actorId, bytes(1))
        XCTAssertEqual(entry.createdAtMs, 1_765_000_000_000)
        XCTAssertEqual(entry.blockHeight, 774_044)
        XCTAssertEqual(entry.event, .directPurchase(amount: 5, totalCost: 5000))
        XCTAssertEqual(entry.event.kind, .directPurchase)
        XCTAssertEqual(page.nextStartAfter, bytes(3))
    }

    func testShouldDecodeTheLastPageWithoutACursor() throws {
        let page = try ManagedPlatformWallet.decodeTokenHistoryPage(
            Data(#"{"entries":[],"nextStartAfter":null}"#.utf8)
        )
        XCTAssertTrue(page.entries.isEmpty)
        XCTAssertNil(page.nextStartAfter)
    }

    /// The order is the wallet's (newest first); nothing here sorts.
    func testShouldKeepEntriesInTheOrderReceived() throws {
        let entry = { (height: Int) in
            #"{"documentId":"\#(self.id3)","actorId":"\#(self.id1)","createdAtMs":1,"blockHeight":\#(height),"#
                + #""type":"directPurchase","event":{"amount":"1","totalCost":"1"}}"#
        }
        let json = #"{"entries":[\#(entry(5)),\#(entry(9)),\#(entry(2))],"nextStartAfter":null}"#
        let page = try ManagedPlatformWallet.decodeTokenHistoryPage(Data(json.utf8))
        XCTAssertEqual(page.entries.map(\.blockHeight), [5, 9, 2])
    }

    // MARK: Events

    func testShouldDecodeAMintAndABurnWithStringAmounts() throws {
        XCTAssertEqual(
            try decodedEvent(
                type: "mint",
                event: #"{"amount":"18446744073709551615","recipientId":"\#(id2)","note":"first"}"#
            ),
            .mint(amount: .max, recipientId: bytes(2), note: "first")
        )
        XCTAssertEqual(
            try decodedEvent(
                type: "burn",
                event: #"{"amount":"100000000","burnFromId":"\#(id2)","note":null}"#
            ),
            .burn(amount: 100_000_000, burnFromId: bytes(2), note: nil)
        )
    }

    func testShouldDecodeATransferWithItsEncryptedNotesAsStored() throws {
        let withNotes = try decodedEvent(
            type: "transfer",
            event: #"{"amount":"50000000","recipientId":"\#(id2)","publicNote":"rent","#
                + #""sharedEncryptedNote":{"senderKeyIndex":1,"recipientKeyIndex":2,"data":"dead"},"#
                + #""personalEncryptedNote":{"rootEncryptionKeyIndex":3,"derivationEncryptionKeyIndex":4,"data":"beef"}}"#
        )
        guard case let .transfer(amount, recipientId, publicNote, shared, personal) = withNotes else {
            return XCTFail("expected a transfer, got \(withNotes)")
        }
        XCTAssertEqual(amount, 50_000_000)
        XCTAssertEqual(recipientId, bytes(2))
        XCTAssertEqual(publicNote, "rent")
        XCTAssertEqual(shared?.senderKeyIndex, 1)
        XCTAssertEqual(shared?.recipientKeyIndex, 2)
        XCTAssertEqual(shared?.data, Data([0xde, 0xad]))
        XCTAssertEqual(personal?.rootEncryptionKeyIndex, 3)
        XCTAssertEqual(personal?.derivationEncryptionKeyIndex, 4)
        XCTAssertEqual(personal?.data, Data([0xbe, 0xef]))

        XCTAssertEqual(
            try decodedEvent(
                type: "transfer",
                event: #"{"amount":"1","recipientId":"\#(id2)","publicNote":null,"#
                    + #""sharedEncryptedNote":null,"personalEncryptedNote":null}"#
            ),
            .transfer(
                amount: 1,
                recipientId: bytes(2),
                publicNote: nil,
                sharedEncryptedNote: nil,
                personalEncryptedNote: nil
            )
        )
    }

    func testShouldDecodeAClaimWithItsDistributionAndTheKindOfRecipient() throws {
        let cases: [(String, String, TokenHistoryClaimDistribution, TokenHistoryClaimRecipientKind)] = [
            ("preProgrammed", "identity", .preProgrammed, .identity),
            ("perpetual", "contractOwner", .perpetual, .contractOwner),
            ("perpetual", "identity", .perpetual, .identity),
            ("perpetual", "evonode", .perpetual, .evonode),
            ("oncePerIdentity", "identity", .oncePerIdentity, .identity),
        ]
        for (distribution, recipientKind, expectedDistribution, expectedKind) in cases {
            XCTAssertEqual(
                try decodedEvent(
                    type: "claim",
                    event: #"{"amount":"7","recipientId":"\#(id2)","distribution":"\#(distribution)","#
                        + #""recipientKind":"\#(recipientKind)","note":null}"#
                ),
                .claim(
                    amount: 7,
                    recipientId: bytes(2),
                    distribution: expectedDistribution,
                    recipientKind: expectedKind,
                    note: nil
                )
            )
        }
    }

    func testShouldDecodeAPriceChangeAsNoPriceASinglePriceOrTiers() throws {
        XCTAssertEqual(
            try decodedEvent(type: "directPricing", event: #"{"priceSchedule":null,"note":null}"#),
            .directPricing(priceSchedule: nil, note: nil)
        )
        XCTAssertEqual(
            try decodedEvent(
                type: "directPricing",
                event: #"{"priceSchedule":{"kind":"singlePrice","price":"1000"},"note":"sale"}"#
            ),
            .directPricing(priceSchedule: .singlePrice(1000), note: "sale")
        )
        XCTAssertEqual(
            try decodedEvent(
                type: "directPricing",
                event: #"{"priceSchedule":{"kind":"setPrices","tiers":[{"amount":"1","price":"100"},"#
                    + #"{"amount":"10","price":"90"}]},"note":null}"#
            ),
            .directPricing(
                priceSchedule: .setPrices([
                    TokenPriceTier(minimumAmount: 1, pricePerToken: 100),
                    TokenPriceTier(minimumAmount: 10, pricePerToken: 90),
                ]),
                note: nil
            )
        )
    }

    func testShouldDecodeTheFreezeFamilyWithTheFrozenIdentity() throws {
        let frozen = #"{"frozenIdentityId":"\#(id2)","note":"why"}"#
        XCTAssertEqual(
            try decodedEvent(type: "freeze", event: frozen),
            .freeze(frozenIdentityId: bytes(2), note: "why")
        )
        XCTAssertEqual(
            try decodedEvent(type: "unfreeze", event: frozen),
            .unfreeze(frozenIdentityId: bytes(2), note: "why")
        )
        XCTAssertEqual(
            try decodedEvent(
                type: "destroyFrozenFunds",
                event: #"{"frozenIdentityId":"\#(id2)","amount":"42","note":null}"#
            ),
            .destroyFrozenFunds(frozenIdentityId: bytes(2), amount: 42, note: nil)
        )
    }

    func testShouldDecodeAnEmergencyActionByName() throws {
        XCTAssertEqual(
            try decodedEvent(type: "emergencyAction", event: #"{"action":"pause","note":"halt"}"#),
            .emergencyAction(action: .pause, note: "halt")
        )
        XCTAssertEqual(
            try decodedEvent(type: "emergencyAction", event: #"{"action":"resume","note":null}"#),
            .emergencyAction(action: .resume, note: nil)
        )
    }

    func testShouldDecodeAConfigUpdateWithTheItemNumberAndRsDppsDescription() throws {
        XCTAssertEqual(
            try decodedEvent(
                type: "configUpdate",
                event: #"{"changeItemType":4,"description":"Max Supply: 500","note":null}"#
            ),
            .configUpdate(changeItemType: 4, description: "Max Supply: 500", note: nil)
        )
    }

    // MARK: Refusals

    private func assertRefused(type: String, event: String, file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertThrowsError(
            try ManagedPlatformWallet.decodeTokenHistoryPage(page(type: type, event: event)),
            file: file,
            line: line
        ) { error in
            guard case PlatformWalletError.deserialization = error else {
                return XCTFail("expected a deserialization error, got \(error)", file: file, line: line)
            }
        }
    }

    /// An entry is never dropped or shown as something else: a page with one
    /// this SDK cannot read is refused whole.
    func testShouldRefuseAPageWithAnEventTypeItDoesNotKnow() {
        assertRefused(type: "shield", event: #"{"amount":"1"}"#)
    }

    func testShouldRefuseAnAmountThatIsNotAUInt64() {
        assertRefused(type: "directPurchase", event: #"{"amount":"-1","totalCost":"1"}"#)
        assertRefused(type: "directPurchase", event: #"{"amount":"18446744073709551616","totalCost":"1"}"#)
        assertRefused(type: "directPurchase", event: #"{"amount":5,"totalCost":"1"}"#)
    }

    func testShouldRefuseAnIdentifierThatIsNot32BytesOfBase58() {
        assertRefused(type: "mint", event: #"{"amount":"1","recipientId":"0OIl","note":null}"#)
        assertRefused(type: "mint", event: #"{"amount":"1","recipientId":"2g","note":null}"#)
    }

    func testShouldRefuseAnUnknownActionScheduleKindOrNoteThatIsNotHex() {
        assertRefused(type: "emergencyAction", event: #"{"action":"halt","note":null}"#)
        assertRefused(type: "directPricing", event: #"{"priceSchedule":{"kind":"auction"},"note":null}"#)
        assertRefused(
            type: "transfer",
            event: #"{"amount":"1","recipientId":"\#(id2)","publicNote":null,"#
                + #""sharedEncryptedNote":{"senderKeyIndex":1,"recipientKeyIndex":2,"data":"xyz"},"#
                + #""personalEncryptedNote":null}"#
        )
    }
}
