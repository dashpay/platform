import XCTest
import SwiftDashSDK
@testable import SwiftExampleApp

/// The token history screen's wording and input mapping (`TokenHistoryUI`),
/// from entries built in memory. No wallet handle, no network.
@MainActor
final class TokenHistoryPresentationTests: XCTestCase {

    private static let english = Locale(identifier: "en_US")

    private static func bytes(_ value: UInt8) -> Data {
        Data(repeating: value, count: 32)
    }

    private static func entry(
        _ event: TokenHistoryEvent,
        document: UInt8 = 1,
        actor: UInt8 = 2,
        createdAtMs: UInt64 = 1_796_000_000_000,
        blockHeight: UInt64 = 774_044
    ) -> TokenHistoryEntry {
        TokenHistoryEntry(
            documentId: bytes(document),
            actorId: bytes(actor),
            createdAtMs: createdAtMs,
            blockHeight: blockHeight,
            event: event
        )
    }

    private func fields(_ event: TokenHistoryEvent, decimals: Int = 8) -> [TokenHistoryField] {
        TokenHistoryUI.fields(
            for: Self.entry(event),
            decimals: decimals,
            locale: Self.english,
            formatDate: { "<\($0)>" }
        )
    }

    private func value(_ label: String, in fields: [TokenHistoryField]) -> String? {
        fields.first { $0.label == label }?.value
    }

    private func labels(_ fields: [TokenHistoryField]) -> [String] {
        fields.map(\.label)
    }

    private func token(configure: (PersistentToken) -> Void = { _ in }) -> PersistentToken {
        let token = PersistentToken(
            contractId: Self.bytes(9),
            position: 0,
            name: "Test",
            baseSupply: "1000"
        )
        configure(token)
        return token
    }

    // MARK: Rows

    func testShouldEndEveryRowWithActorTimeAndBlock() {
        let fields = fields(.directPurchase(amount: 5, totalCost: 5000))

        XCTAssertEqual(labels(fields), ["Total cost", "Actor", "Time", "Block"])
        XCTAssertEqual(value("Actor", in: fields), Self.bytes(2).toBase58String())
        XCTAssertEqual(value("Time", in: fields), "<1796000000000>")
        XCTAssertEqual(value("Block", in: fields), "774044")
        XCTAssertEqual(value("Total cost", in: fields), "5000 credits")
    }

    func testShouldScaleTheHeadlineAmountByTheTokenDecimals() {
        let entry = Self.entry(.mint(amount: 200_000_000, recipientId: Self.bytes(3), note: nil))

        XCTAssertEqual(TokenHistoryUI.headline(entry, decimals: 8, locale: Self.english), "Mint 2")
        XCTAssertEqual(TokenHistoryUI.headline(entry, decimals: 0, locale: Self.english), "Mint 200000000")
    }

    func testShouldShowNoAmountInTheHeadlineOfAnEventWithoutOne() {
        let entry = Self.entry(.freeze(frozenIdentityId: Self.bytes(3), note: nil))

        XCTAssertEqual(TokenHistoryUI.headline(entry, decimals: 8, locale: Self.english), "Freeze")
    }

    func testShouldShowMintAndBurnWithTheirIdentityAndNote() {
        let mint = fields(.mint(amount: 1, recipientId: Self.bytes(3), note: "hello"))
        XCTAssertEqual(value("Recipient", in: mint), Self.bytes(3).toBase58String())
        XCTAssertEqual(value("Note", in: mint), "hello")

        let burn = fields(.burn(amount: 1, burnFromId: Self.bytes(4), note: nil))
        XCTAssertEqual(value("Burned from", in: burn), Self.bytes(4).toBase58String())
        XCTAssertNil(value("Note", in: burn))
    }

    func testShouldShowATransfersEncryptedNotesAsSizesNotText() {
        let fields = fields(.transfer(
            amount: 50_000_000,
            recipientId: Self.bytes(3),
            publicNote: "rent",
            sharedEncryptedNote: TokenHistorySharedEncryptedNote(
                senderKeyIndex: 1, recipientKeyIndex: 2, data: Data(repeating: 0xAA, count: 40)
            ),
            personalEncryptedNote: TokenHistoryPersonalEncryptedNote(
                rootEncryptionKeyIndex: 3, derivationEncryptionKeyIndex: 4, data: Data(repeating: 0xBB, count: 16)
            )
        ))

        XCTAssertEqual(value("Recipient", in: fields), Self.bytes(3).toBase58String())
        XCTAssertEqual(value("Public note", in: fields), "rent")
        XCTAssertEqual(
            value("Shared encrypted note", in: fields),
            "40 bytes, sender key 1, recipient key 2"
        )
        XCTAssertEqual(
            value("Personal encrypted note", in: fields),
            "16 bytes, root key 3, derivation key 4"
        )
    }

    func testShouldShowAClaimsDistributionAndRecipientKind() {
        let fields = fields(.claim(
            amount: 100,
            recipientId: Self.bytes(3),
            distribution: .preProgrammed,
            recipientKind: .contractOwner,
            note: nil
        ))

        XCTAssertEqual(value("Distribution", in: fields), "Pre-programmed")
        XCTAssertEqual(value("Recipient kind", in: fields), "Contract owner")
    }

    func testShouldShowEachShapeOfADirectPrice() {
        XCTAssertEqual(
            value("Price", in: fields(.directPricing(priceSchedule: nil, note: nil))),
            "Direct purchase off"
        )
        XCTAssertEqual(
            value("Price", in: fields(.directPricing(priceSchedule: .singlePrice(1000), note: nil))),
            "1000 credits per base unit"
        )
        let tiers = fields(
            .directPricing(
                priceSchedule: .setPrices([
                    TokenPriceTier(minimumAmount: 1, pricePerToken: 1000),
                    TokenPriceTier(minimumAmount: 10, pricePerToken: 900),
                ]),
                note: "sale"
            ),
            decimals: 0
        )
        XCTAssertEqual(value("Price from 1", in: tiers), "1000 credits per base unit")
        XCTAssertEqual(value("Price from 10", in: tiers), "900 credits per base unit")
        XCTAssertEqual(value("Note", in: tiers), "sale")
    }

    func testShouldShowFreezeUnfreezeAndDestroyedFundsWithTheFrozenIdentity() {
        let id = Self.bytes(5).toBase58String()

        XCTAssertEqual(value("Frozen identity", in: fields(.freeze(frozenIdentityId: Self.bytes(5), note: nil))), id)
        XCTAssertEqual(value("Frozen identity", in: fields(.unfreeze(frozenIdentityId: Self.bytes(5), note: nil))), id)
        let destroyed = Self.entry(.destroyFrozenFunds(frozenIdentityId: Self.bytes(5), amount: 300, note: nil))
        XCTAssertEqual(
            TokenHistoryUI.headline(destroyed, decimals: 2, locale: Self.english),
            "Destroy frozen funds 3"
        )
    }

    func testShouldShowAnEmergencyActionAndAConfigUpdateAsReturned() {
        XCTAssertEqual(
            value("Action", in: fields(.emergencyAction(action: .pause, note: nil))),
            "Pause"
        )
        let update = fields(.configUpdate(changeItemType: 4, description: "Max Supply: 7000", note: nil))
        XCTAssertEqual(value("Change", in: update), "Max Supply: 7000")
        XCTAssertEqual(value("Change item type", in: update), "4")
    }

    func testShouldNameARowByItsDocumentId() {
        let first = Self.entry(.directPurchase(amount: 1, totalCost: 1), document: 1)
        let second = Self.entry(.directPurchase(amount: 1, totalCost: 1), document: 7)

        XCTAssertNotEqual(TokenHistoryUI.rowIdentifier(first), TokenHistoryUI.rowIdentifier(second))
        XCTAssertEqual(TokenHistoryUI.rowIdentifier(first), TokenHistoryUI.rowIdentifier(first))
    }

    // MARK: Empty state

    func testShouldSayTheTokenKeepsNoHistoryOnlyWhenItsFlagIsOff() {
        let keeping = token()
        XCTAssertNil(TokenHistoryUI.notKeptText(.transfer, token: keeping))

        let notKeeping = token { $0.keepsTransferHistory = false }
        XCTAssertEqual(
            TokenHistoryUI.notKeptText(.transfer, token: notKeeping),
            "This token's configuration does not keep transfer history."
        )
        XCTAssertNil(TokenHistoryUI.notKeptText(.mint, token: notKeeping))
    }

    func testShouldHaveNoKeepingFlagForKindsTheConfigurationHasNoneFor() {
        let token = token {
            $0.keepsTransferHistory = false
            $0.keepsFreezingHistory = false
            $0.keepsMintingHistory = false
            $0.keepsBurningHistory = false
            $0.keepsDirectPricingHistory = false
            $0.keepsDirectPurchaseHistory = false
        }

        for kind in [TokenHistoryKind.claim, .destroyFrozenFunds, .emergencyAction, .configUpdate] {
            XCTAssertNil(TokenHistoryUI.notKeptText(kind, token: token), "\(kind)")
        }
        for kind in [TokenHistoryKind.mint, .burn, .transfer, .freeze, .unfreeze, .directPricing, .directPurchase] {
            XCTAssertNotNil(TokenHistoryUI.notKeptText(kind, token: token), "\(kind)")
        }
    }

    // MARK: Inputs

    private func draft(
        listing: TokenHistoryListing = .byDate,
        kind: TokenHistoryKind = .mint,
        role: TokenHistoryRole = .actor,
        identityText: String = "",
        action: TokenHistoryEmergencyAction = .pause,
        changeItemTypeText: String = "",
        limit: UInt32 = 25
    ) -> TokenHistoryDraft {
        TokenHistoryUI.draft(
            listing: listing,
            kind: kind,
            role: role,
            identityText: identityText,
            action: action,
            changeItemTypeText: changeItemTypeText,
            limit: limit
        )
    }

    func testShouldReadByDateForAKindWithNoExtraInput() {
        XCTAssertEqual(
            draft(kind: .burn, limit: 5),
            .ready(TokenHistoryRequest(query: .byDate(kind: .burn), limit: 5))
        )
    }

    func testShouldUseTheDedicatedReadsForEmergencyActionsAndConfigUpdates() {
        XCTAssertEqual(
            draft(kind: .emergencyAction, action: .resume),
            .ready(TokenHistoryRequest(query: .emergencyAction(.resume), limit: 25))
        )
        XCTAssertEqual(
            draft(kind: .configUpdate, changeItemTypeText: " 4 "),
            .ready(TokenHistoryRequest(query: .configUpdate(changeItemType: 4), limit: 25))
        )
    }

    func testShouldAskForAChangeItemTypeThatIsANumber() {
        guard case .needsInput = draft(kind: .configUpdate) else {
            return XCTFail("an empty change item type is not a read")
        }
        guard case .needsInput = draft(kind: .configUpdate, changeItemTypeText: "max") else {
            return XCTFail("text is not a change item type")
        }
    }

    func testShouldReadByIdentityOnlyWithBase58Text() {
        let id = Self.bytes(6)

        XCTAssertEqual(
            draft(listing: .byIdentity, kind: .transfer, role: .subject, identityText: " \(id.toBase58String())\n"),
            .ready(TokenHistoryRequest(
                query: .byIdentity(kind: .transfer, role: .subject, identityId: id),
                limit: 25
            ))
        )
        guard case .needsInput = draft(listing: .byIdentity) else {
            return XCTFail("an empty identity is not a read")
        }
        guard case .needsInput = draft(listing: .byIdentity, identityText: "not base58: 0OIl") else {
            return XCTFail("text outside base58 is not a read")
        }
    }

    func testShouldStartOverWhenThePageSizeChanges() {
        XCTAssertNotEqual(draft(limit: 1), draft(limit: 25))
    }

    // MARK: Kinds offered

    func testShouldOfferOnlyTheKindsTheWalletSaysItReads() {
        let support = TokenHistoryKindSupport(
            byDate: [.mint, .burn],
            byActor: [.mint, .freeze],
            bySubject: [.claim]
        )

        XCTAssertEqual(
            TokenHistoryUI.offeredKinds(listing: .byDate, role: .actor, support: support),
            [.mint, .burn, .emergencyAction, .configUpdate]
        )
        XCTAssertEqual(
            TokenHistoryUI.offeredKinds(listing: .byIdentity, role: .actor, support: support),
            [.mint, .freeze]
        )
        XCTAssertEqual(
            TokenHistoryUI.offeredKinds(listing: .byIdentity, role: .subject, support: support),
            [.claim]
        )
    }

    func testShouldOfferEveryKindUntilTheWalletAnswered() {
        XCTAssertEqual(
            TokenHistoryUI.offeredKinds(listing: .byIdentity, role: .actor, support: nil),
            TokenHistoryKind.allCases
        )
    }

    // MARK: Paging

    func testShouldHandTheWalletsEntriesAndCursorToTheLoaderUnchanged() {
        let entries = [
            Self.entry(.directPurchase(amount: 2, totalCost: 2), document: 8, blockHeight: 20),
            Self.entry(.directPurchase(amount: 1, totalCost: 1), document: 7, blockHeight: 10),
        ]

        let page = TokenHistoryUI.loaderPage(TokenHistoryPage(entries: entries, nextStartAfter: Self.bytes(7)))
        XCTAssertEqual(page.items, entries)
        XCTAssertEqual(page.nextCursor, Self.bytes(7))

        let last = TokenHistoryUI.loaderPage(TokenHistoryPage(entries: [], nextStartAfter: nil))
        XCTAssertTrue(last.items.isEmpty)
        XCTAssertNil(last.nextCursor)
    }
}
