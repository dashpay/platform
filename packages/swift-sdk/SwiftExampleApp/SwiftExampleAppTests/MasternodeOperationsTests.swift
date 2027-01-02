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

    private func withDefaults(_ body: @MainActor (UserDefaults) async throws -> Void) async throws {
        let name = "MasternodeOperationsTests"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defaults.removePersistentDomain(forName: name)
        defer { defaults.removePersistentDomain(forName: name) }
        try await body(defaults)
    }

    private func key(_ index: UInt32, wallet: UInt8 = 1) -> MasternodeServiceValues.OperatorKey {
        .init(walletId: Data(repeating: wallet, count: 32), index: index)
    }

    private let refusal = PlatformWalletError.invalidParameter(
        "used", payment: .init(delivery: .notSent, isRetryable: false))

    /// A rotation clears the service values, so a second one before the
    /// reactivation must not replace the ones kept first.
    func testShouldKeepTheServiceValuesOfTheFirstRotation() async throws {
        try await withDefaults { defaults in
            for (service, index) in [("1.2.3.4:9999" as String?, UInt32(1)), (nil, 2)] {
                _ = try await MasternodeServiceValues.rotating(
                    self.masternode(3, service: service), to: self.key(index), in: defaults) { Data() }
            }
            let kept = MasternodeServiceValues.stored(for: Data(repeating: 3, count: 32), in: defaults)
            XCTAssertEqual(kept?.serviceAddress, "1.2.3.4:9999")
            XCTAssertEqual(kept?.platformHTTPPort, 1443)
            XCTAssertEqual(kept?.platformNodeId?.count, 20)
            XCTAssertEqual(kept?.reactivationKey, self.key(2))
        }
    }

    func testShouldKeepTheOperatorKeyOfTheLastSentRotationWhenOneIsRefused() async throws {
        try await withDefaults { defaults in
            let node = self.masternode(3, service: "1.2.3.4:9999")
            _ = try await MasternodeServiceValues.rotating(node, to: self.key(1, wallet: 7), in: defaults) { Data() }
            _ = try? await MasternodeServiceValues.rotating(node, to: self.key(2), in: defaults) { throw self.refusal }
            XCTAssertEqual(
                MasternodeServiceValues.stored(for: node.proTxHash, in: defaults)?.reactivationKey,
                self.key(1, wallet: 7))
        }
    }

    /// Both an unconfirmed broadcast and an error without a class, such as an
    /// owner key that cannot be read: neither says that nothing was sent.
    func testShouldKeepAnUncertainRotationBesideTheLastOneThatWasSent() async throws {
        for error in [
            PlatformWalletError.transactionBroadcastUnconfirmed("no answer", payment: .maybeSent),
            PlatformWalletError.invalidParameter("owner key"),
        ] {
            try await withDefaults { defaults in
                let node = self.masternode(3, service: "1.2.3.4:9999")
                _ = try await MasternodeServiceValues.rotating(node, to: self.key(1, wallet: 7), in: defaults) { Data() }
                XCTAssertNil(MasternodeServiceValues.stored(for: node.proTxHash, in: defaults)?.uncertainKeyNote)

                _ = try? await MasternodeServiceValues.rotating(node, to: self.key(4), in: defaults) { throw error }
                let kept = MasternodeServiceValues.stored(for: node.proTxHash, in: defaults)
                XCTAssertEqual(kept?.reactivationKey, self.key(1, wallet: 7))
                XCTAssertEqual(kept?.attemptedOperatorKey, self.key(4))
                XCTAssertEqual(kept?.uncertainKeyNote?.contains("index 4"), true)
            }
        }
    }

    func testShouldSayThatAFirstRotationMayNotHaveBeenSent() async throws {
        try await withDefaults { defaults in
            let node = self.masternode(3, service: "1.2.3.4:9999")
            _ = try? await MasternodeServiceValues.rotating(node, to: self.key(4), in: defaults) {
                throw PlatformWalletError.transactionBroadcastUnconfirmed("no answer", payment: .maybeSent)
            }
            let kept = MasternodeServiceValues.stored(for: node.proTxHash, in: defaults)
            XCTAssertEqual(kept?.reactivationKey, self.key(4))
            XCTAssertEqual(kept?.uncertainKeyNote?.contains("may not have been sent"), true)
        }
    }

    func testShouldKeepTheServiceValuesAndTheKeyBeforeTheSend() async throws {
        try await withDefaults { defaults in
            let node = self.masternode(3, service: "1.2.3.4:9999")
            _ = try await MasternodeServiceValues.rotating(node, to: self.key(4), in: defaults) {
                let kept = MasternodeServiceValues.stored(for: node.proTxHash, in: defaults)
                XCTAssertEqual(kept?.serviceAddress, "1.2.3.4:9999")
                XCTAssertEqual(kept?.reactivationKey, self.key(4))
                return Data()
            }
        }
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

    func testShouldConfirmThePayoutAddressAndWarnOfTheBanOnlyForTheOperatorKey() {
        let warning = MasternodeRotationText.operatorWarning
        let rotatesOperator = MasternodeRotationText.confirmation(
            rotatesOperator: true, rotatesVoting: false, payoutAddress: "yPay")
        let rotatesVoting = MasternodeRotationText.confirmation(
            rotatesOperator: false, rotatesVoting: true, payoutAddress: "yPay")
        XCTAssertTrue(rotatesOperator.contains(warning))
        XCTAssertFalse(rotatesVoting.contains(warning))
        XCTAssertTrue(rotatesOperator.contains("paid to yPay"))
        XCTAssertTrue(rotatesVoting.contains("paid to yPay"))
    }
}
