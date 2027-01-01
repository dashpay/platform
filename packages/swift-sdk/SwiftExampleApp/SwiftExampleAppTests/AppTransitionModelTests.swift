import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

@MainActor
final class AppTransitionModelTests: XCTestCase {
    private let suite = "AppTransitionModelTests"
    private var defaults: UserDefaults!
    private let walletId = Data(repeating: 1, count: 32)
    private let signed = SignedAppTransition(signedBytes: Data([9]), transactionId: Data([8]))

    override func setUp() async throws {
        defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defaults.removePersistentDomain(forName: suite)
    }

    override func tearDown() async throws {
        defaults.removePersistentDomain(forName: suite)
    }

    private func review(
        kind: ManagedPlatformWallet.ParsedStateTransitionKind = .other, complete: Bool = true
    ) -> AppTransitionReview {
        AppTransitionReview(
            ownerId: Data(repeating: 2, count: 32), transitionHash: Data(repeating: 3, count: 32),
            signingKey: .init(id: 4, purpose: .transfer, securityLevel: .critical, keyType: .ecdsaSecp256k1),
            summary: .init(
                kindName: "Kind", ownerId: nil, isSigned: false, userFeeIncrease: 0, complete: complete,
                serialized: Data(), details: complete ? nil : "everything", kind: kind))
    }

    private func signedModel(
        kind: ManagedPlatformWallet.ParsedStateTransitionKind = .other
    ) async -> AppTransitionModel {
        let model = AppTransitionModel(walletId: walletId, defaults: defaults)
        await model.review(Data([7])) { _ in self.review(kind: kind) }
        await model.sign { _, _ in self.signed }
        return model
    }

    func testShouldSignTheReviewedBytesOnly() async {
        let model = AppTransitionModel(walletId: walletId, defaults: defaults)
        await model.review(Data([7])) { _ in self.review() }
        var given: Data?
        await model.sign { bytes, _ in
            given = bytes
            return self.signed
        }
        XCTAssertEqual(given, Data([7]))
        XCTAssertEqual(model.kept?.signedBytes, Data([9]))
    }

    func testShouldNotSignAfterTheBytesWereEdited() async {
        let model = AppTransitionModel(walletId: walletId, defaults: defaults)
        await model.review(Data([7])) { _ in self.review() }
        model.inputChanged()
        XCTAssertFalse(model.canSign)
    }

    func testShouldSubmitTheSameBytesAgainAsPossiblySent() async {
        let model = await signedModel()
        var calls: [(Data, Bool)] = []
        for _ in 0..<2 {
            await model.submit(perform: { bytes, sent in
                calls.append((bytes, sent))
                return .pending
            })
        }
        XCTAssertEqual(calls.map(\.0), [Data([9]), Data([9])])
        XCTAssertEqual(calls.map(\.1), [false, true])
        XCTAssertFalse(model.canReview)
        XCTAssertTrue(model.discardNeedsWarning)
    }

    func testShouldRememberAPossiblySentTransitionAfterARelaunch() async {
        let model = await signedModel()
        await model.submit(perform: { _, _ in .pending })

        let relaunched = AppTransitionModel(walletId: walletId, defaults: defaults)
        XCTAssertEqual(relaunched.kept?.signedBytes, Data([9]))
        XCTAssertEqual(relaunched.kept?.mayHaveBeenSent, true)
        XCTAssertTrue(relaunched.discardNeedsWarning)
        XCTAssertFalse(relaunched.canReview)
    }

    func testShouldStoreThatACopyMayBeOutBeforeTheCall() async {
        let model = await signedModel()
        await model.submit(perform: { _, _ in
            let stored = KeptAppTransition.stored(for: self.walletId, in: self.defaults)
            XCTAssertEqual(stored?.mayHaveBeenSent, true)
            return .confirmed
        })
        XCTAssertFalse(model.discardNeedsWarning)
    }

    func testShouldNotCallATransitionSentWhenNoNodeTookIt() async {
        let model = await signedModel()
        await model.submit(perform: { _, _ in .notSent })
        XCTAssertEqual(model.kept?.mayHaveBeenSent, false)

        await model.submit(perform: { _, _ in
            throw PlatformWalletError.walletOperation(
                "gone", payment: .init(delivery: .notSent, isRetryable: false))
        })
        XCTAssertEqual(model.kept?.mayHaveBeenSent, false)
        XCTAssertNotNil(model.errorText)
    }

    func testShouldTreatAnUnconfirmedErrorAsPending() async {
        let model = await signedModel()
        await model.submit(perform: { _, _ in
            throw PlatformWalletError.transactionBroadcastUnconfirmed("no answer", payment: .maybeSent)
        })
        XCTAssertEqual(model.outcome, .pending)
        XCTAssertEqual(model.kept?.mayHaveBeenSent, true)
    }

    func testShouldReadTheIdentityAgainOnceItsUpdateIsConfirmed() async {
        let identityId = Data(repeating: 5, count: 32)
        let model = await signedModel(
            kind: .identityUpdate(.init(identityId: identityId, addPublicKeys: [], disablePublicKeyIds: [1])))
        var refreshed: [Data] = []
        await model.submit(perform: { _, _ in .pending }, refreshIdentity: { refreshed.append($0) })
        XCTAssertEqual(refreshed, [])
        await model.submit(perform: { _, _ in .confirmed }, refreshIdentity: { refreshed.append($0) })
        XCTAssertEqual(refreshed, [identityId])
    }

    func testShouldDropAReviewWhoseBytesWereEditedMeanwhile() async {
        let model = AppTransitionModel(walletId: walletId, defaults: defaults)
        await model.review(Data([7])) { _ in
            model.inputChanged()
            return self.review()
        }
        XCTAssertNil(model.review)
        XCTAssertFalse(model.canSign)
        XCTAssertTrue(model.canReview)
    }

    func testShouldTreatExportedBytesAsPossiblySent() async {
        let model = await signedModel()
        XCTAssertFalse(model.discardNeedsWarning)
        XCTAssertEqual(model.export(), Data([9]))
        XCTAssertEqual(KeptAppTransition.stored(for: walletId, in: defaults)?.mayHaveBeenSent, true)
        XCTAssertTrue(model.discardNeedsWarning)

        var sentBefore: Bool?
        await model.submit(perform: { _, sent in
            sentBefore = sent
            return .confirmed
        })
        XCTAssertEqual(sentBefore, true)
    }

    func testShouldWarnOfADiscardAfterAnExportThatFollowsARefusal() async {
        let model = await signedModel()
        await model.submit(perform: { _, _ in .insufficientCredits })
        XCTAssertFalse(model.discardNeedsWarning)
        _ = model.export()
        XCTAssertTrue(model.discardNeedsWarning)

        await model.submit(perform: { _, _ in .confirmed })
        _ = model.export()
        XCTAssertEqual(model.outcome, .confirmed)
        XCTAssertFalse(model.discardNeedsWarning)
    }

    private func keyLines(
        bounds: ManagedPlatformWallet.ContractBounds? = nil, budget: UInt64? = nil, expiresAt: UInt64? = nil
    ) -> [String] {
        AppTransitionSummary.keyLines(.init(
            keyId: 9, keyType: .ecdsaSecp256k1, purpose: .authentication, securityLevel: .high,
            pubkeyBytes: Data([0xAB, 0xCD]), contractBounds: bounds, totalBudget: budget, expiresAt: expiresAt))
    }

    /// The app that asks for a key may hold it, so a key without limits must
    /// not read like a limited one.
    func testShouldNameEveryLimitAnAddedKeyDoesNotHave() {
        let unlimited = keyLines()
        XCTAssertTrue(unlimited.contains("Not limited to a contract"))
        XCTAssertTrue(unlimited.contains("No spending budget"))
        XCTAssertTrue(unlimited.contains("Never expires"))
        XCTAssertTrue(unlimited.contains("Key data: abcd"))

        let contract = Data(repeating: 4, count: 32)
        let limited = keyLines(
            bounds: .singleContractDocumentType(id: contract, documentTypeName: "note"),
            budget: 100_000_000_000, expiresAt: 1_800_000_000_000)
        XCTAssertTrue(limited.contains { $0.contains("type note") && $0.contains(contract.toBase58String()) })
        XCTAssertTrue(limited.contains { $0.hasPrefix("May spend") })
        XCTAssertTrue(limited.contains { $0.hasPrefix("Expires ") })
        XCTAssertTrue(Set(limited).isDisjoint(with: [
            "Not limited to a contract", "No spending budget", "Never expires",
        ]))
    }

    func testShouldNotCallAFrozenIdentityARecipient() {
        let id = Data(repeating: 6, count: 32)
        XCTAssertTrue(AppTransitionSummary.counterparty(ofTokenAction: "Transfer", id).hasPrefix("to "))
        for action in ["Freeze", "Unfreeze", "DestroyFrozenFunds"] {
            XCTAssertTrue(AppTransitionSummary.counterparty(ofTokenAction: action, id).hasPrefix("tokens of "))
        }
        XCTAssertTrue(AppTransitionSummary.counterparty(ofTokenAction: "Later", id).hasPrefix("identity "))
    }

    func testShouldNameTheContractOfABatchedWrite() {
        let contract = Data(repeating: 8, count: 32)
        let lines = AppTransitionSummary.lines(review(kind: .batch(.init(
            ownerId: Data(repeating: 2, count: 32),
            transitions: [.document(.init(
                dataContractId: contract, documentType: "note", documentId: Data(repeating: 3, count: 32),
                action: "Delete", amount: nil, recipientId: nil, complete: true, details: nil))]))).summary)
        XCTAssertTrue(lines.contains { $0.contains(contract.toBase58String()) })
    }

    func testShouldReadHexAndBase64() {
        XCTAssertEqual(AppTransitionInput.bytes(" 0a 0b\n"), Data([10, 11]))
        XCTAssertEqual(AppTransitionInput.bytes("-_8="), Data([0xFB, 0xFF]))
        XCTAssertEqual(AppTransitionInput.bytes("-_8"), Data([0xFB, 0xFF]))
        XCTAssertNil(AppTransitionInput.bytes("  "))
        XCTAssertNil(AppTransitionInput.bytes("not bytes!"))
    }

    func testShouldShowTheRawDetailsOfAnIncompleteSummary() {
        XCTAssertTrue(AppTransitionSummary.lines(review(complete: false).summary).contains("everything"))
        XCTAssertFalse(AppTransitionSummary.lines(review().summary).contains("everything"))
    }

    func testShouldNameTheRecipientAndAmountOfATransfer() {
        let recipient = Data(repeating: 6, count: 32)
        let lines = AppTransitionSummary.lines(review(kind: .creditTransfer(
            .init(identityId: Data(repeating: 2, count: 32), recipientId: recipient, amount: 100_000_000_000))).summary)
        XCTAssertTrue(lines.contains { $0.contains(recipient.toBase58String()) && $0.contains("DASH") })
    }
}
