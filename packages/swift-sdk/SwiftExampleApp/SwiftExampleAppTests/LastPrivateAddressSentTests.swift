import SwiftData
import XCTest
@testable import SwiftDashSDK
@testable import SwiftExampleApp

/// When the last private address was sent to a contact (TEST_PLAN DP-63), read
/// from the row the wallet stores. Another rotation is paid for, and after the
/// app was ended twice this line is all that tells of the one before.
@MainActor
final class LastPrivateAddressSentTests: XCTestCase {
    private let alice = Data(repeating: 1, count: 32)
    private let bob = Data(repeating: 2, count: 32)
    private let walletId = Data(repeating: 3, count: 32)
    private let sentAt: UInt64 = 1_766_700_000_000

    private var container: ModelContainer!
    private var handler: PlatformWalletPersistenceHandler!

    override func setUp() async throws {
        container = try DashModelContainer.createInMemory()
        let context = ModelContext(container)
        context.insert(PersistentIdentity(identityId: alice, network: .testnet))
        try context.save()
        handler = PlatformWalletPersistenceHandler(modelContainer: container, network: .testnet)
    }

    /// Stores a request between the two as the wallet does.
    private func store(isOutgoing: Bool, at millis: UInt64) throws {
        handler.beginChangeset(walletId: walletId)
        try handler.persistContacts(
            walletId: walletId,
            upserts: [.init(
                ownerIdentityId: alice, contactIdentityId: bob, isOutgoing: isOutgoing,
                senderKeyIndex: 0, recipientKeyIndex: 0, accountReference: 0,
                encryptedPublicKey: Data(), encryptedAccountLabel: nil, autoAcceptProof: nil,
                coreHeightCreatedAt: 0, createdAtMillis: millis, paymentChannelBroken: false,
                contactAlias: nil, contactNote: nil, contactHidden: false, contactAccountLabel: nil,
                contactAcceptedAccounts: [])],
            removedSent: [], removedIncoming: [], ignored: [])
        XCTAssertTrue(handler.endChangeset(walletId: walletId, success: true))
    }

    private func line(sentThroughKeyExchange: Bool = true) throws -> String? {
        let rows = try ModelContext(container).fetch(FetchDescriptor<PersistentDashpayContactRequest>())
        return lastPrivateAddressSentText(rows: rows, sentThroughKeyExchange: sentThroughKeyExchange)
    }

    private func text(at millis: UInt64) -> String {
        let date = Date(timeIntervalSince1970: TimeInterval(millis) / 1000)
        return "Last private address sent to this contact: \(AppDate.formatted(date))."
    }

    func testShouldSayWhenTheLastOneWasSentAndFollowANewerOne() throws {
        try store(isOutgoing: false, at: sentAt - 86_400_000)
        try store(isOutgoing: true, at: sentAt)
        XCTAssertEqual(try line(), text(at: sentAt))

        // The same day: the time of day tells them apart
        let newer = sentAt + 60_000
        try store(isOutgoing: true, at: newer)
        XCTAssertEqual(try line(), text(at: newer))
        XCTAssertNotEqual(text(at: newer), text(at: sentAt))
    }

    func testShouldSayNothingWithoutARequestSentThroughAKeyExchange() throws {
        XCTAssertNil(try line())
        try store(isOutgoing: false, at: sentAt)
        XCTAssertNil(try line(), "the contact's own request is not one this identity sent")
        try store(isOutgoing: true, at: sentAt)
        XCTAssertNil(try line(sentThroughKeyExchange: false), "an older request gave no private address")
    }

    /// What a rotation of unknown outcome is measured by (`holdRotation`).
    func testShouldReadTheTimeOfThisIdentitysOwnLatestRequest() throws {
        let pair = ContactRequestPair(identityId: alice, contactId: bob)
        XCTAssertEqual(storedLastRequestSentAt(in: container, pair), 0)
        try store(isOutgoing: false, at: sentAt + 1)
        XCTAssertEqual(storedLastRequestSentAt(in: container, pair), 0, "the contact's own")
        for time in [sentAt, sentAt + 60_000] {
            try store(isOutgoing: true, at: time)
            XCTAssertEqual(storedLastRequestSentAt(in: container, pair), time)
        }
    }

    func testShouldNotMakeUpATimeTheStoredRequestDoesNotHave() throws {
        try store(isOutgoing: true, at: 0)
        XCTAssertNil(try line())
    }
}
