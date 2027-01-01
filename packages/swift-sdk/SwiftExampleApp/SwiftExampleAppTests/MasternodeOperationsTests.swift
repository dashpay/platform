import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

@MainActor
final class MasternodeOperationsTests: XCTestCase {
    private func masternode(
        _ byte: UInt8, service: String?, keys: OperatedMasternode.Keys = .typed
    ) -> OperatedMasternode {
        OperatedMasternode(
            proTxHash: Data(repeating: byte, count: 32), isEvonode: true, payoutAddress: nil,
            serviceAddress: service, platformNodeId: service.map { _ in Data(repeating: 1, count: 20) },
            platformHTTPPort: service.map { _ in 1443 }, keys: keys)
    }

    func testShouldShowTheTransactionIdAsExplorersPrintIt() async {
        let operations = MasternodeOperations()
        await operations.send(.updateService) { Data((0..<32).map { UInt8($0) }) }?.value

        XCTAssertEqual(operations.txid?.hasPrefix("1f1e1d"), true)
        XCTAssertTrue(operations.canSend)
    }

    func testShouldHoldEveryOperationWhenOneIsUnconfirmed() async {
        let operations = MasternodeOperations()
        await operations.send(.rotateKeys) {
            throw PlatformWalletError.transactionBroadcastUnconfirmed("no answer", payment: .maybeSent)
        }?.value
        XCTAssertFalse(operations.canSend)
        XCTAssertNil(operations.send(.reactivate) {
            XCTFail("an unconfirmed transaction holds the masternode")
            return Data()
        })

        operations.releaseHold()
        XCTAssertTrue(operations.canSend)
    }

    func testShouldAllowACorrectedRequestAfterARefusal() async {
        let operations = MasternodeOperations()
        await operations.send(.updateService) {
            throw PlatformWalletError.invalidParameter(
                "payout", payment: .init(delivery: .notSent, isRetryable: false))
        }?.value
        XCTAssertNotNil(operations.failure)
        XCTAssertTrue(operations.canSend)
    }

    func testShouldKeepOneStatePerMasternode() {
        let one = Data(repeating: 0xA1, count: 32)
        XCTAssertTrue(MasternodeOperations.of(one) === MasternodeOperations.of(one))
        XCTAssertFalse(MasternodeOperations.of(one) === MasternodeOperations.of(Data(repeating: 0xA2, count: 32)))
    }

    /// A rotation clears the service values, so a second one before the
    /// reactivation must not replace the ones kept first.
    func testShouldKeepTheServiceValuesOfTheFirstRotation() throws {
        let name = "MasternodeOperationsTests"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { defaults.removePersistentDomain(forName: name) }

        MasternodeServiceValues.keep(of: masternode(3, service: "1.2.3.4:9999"), newOperatorKeyIndex: 1, in: defaults)
        MasternodeServiceValues.keep(of: masternode(3, service: nil), newOperatorKeyIndex: 2, in: defaults)

        let kept = MasternodeServiceValues.stored(for: Data(repeating: 3, count: 32), in: defaults)
        XCTAssertEqual(kept?.serviceAddress, "1.2.3.4:9999")
        XCTAssertEqual(kept?.platformHTTPPort, 1443)
        XCTAssertEqual(kept?.platformNodeId?.count, 20)
        XCTAssertEqual(kept?.operatorKeyIndex, 2)
    }

    func testShouldOfferOnlyWhatTheWalletHoldsTheKeyFor() {
        let walletId = Data(repeating: 9, count: 32)
        let operatorOnly = masternode(
            4, service: nil, keys: .wallet(walletId: walletId, ownerKeyIndex: nil, operatorKeyIndex: 0))
        XCTAssertTrue(operatorOnly.canUpdateService)
        XCTAssertFalse(operatorOnly.canRotateKeys)
        XCTAssertEqual(operatorOnly.ownWalletId, walletId)
        XCTAssertTrue(masternode(4, service: nil).canRotateKeys)
    }

    func testShouldTellAnEmptyPortFromAnUnreadableOne() {
        XCTAssertEqual(OptionalEntry(" ") { UInt16($0) }, .empty)
        XCTAssertEqual(OptionalEntry(" 26656 ") { UInt16($0) }, .value(26656))
        XCTAssertEqual(OptionalEntry("70000") { UInt16($0) }, .invalid)
    }

    func testShouldWarnOfTheBanOnlyWhenTheOperatorKeyIsRotated() {
        let warning = MasternodeRotationText.operatorWarning
        XCTAssertTrue(
            MasternodeRotationText.confirmation(rotatesOperator: true, rotatesVoting: false).contains(warning))
        XCTAssertFalse(
            MasternodeRotationText.confirmation(rotatesOperator: false, rotatesVoting: true).contains(warning))
    }
}
