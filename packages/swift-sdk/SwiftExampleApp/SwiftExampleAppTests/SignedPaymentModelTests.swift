import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

@MainActor
final class SignedPaymentModelTests: XCTestCase {
    private func payment(
        broadcast: @escaping @Sendable () async throws -> String = { "aa" },
        release: @escaping @Sendable () async throws -> Void = {}
    ) -> SignedPayment {
        SignedPayment(
            request: .init(address: "yTo", amountDuffs: 150_000_000, opReturnText: "memo"), txid: "aa", feeDuffs: 226, rawTransaction: Data([1]), broadcast: broadcast, release: release)
    }

    private nonisolated static let notSent = PlatformPaymentClass(delivery: .notSent, isRetryable: false)

    func testShouldNotBuildAnotherPaymentWhileOneIsSigned() async {
        let model = SignedPaymentModel()
        await model.build { self.payment() }
        XCTAssertEqual(model.stage, .signed)
        XCTAssertFalse(model.canBuild)

        await model.build {
            XCTFail("the coins of the first payment are still reserved")
            return self.payment()
        }
    }

    func testShouldBuildAgainAfterARelease() async {
        let model = SignedPaymentModel()
        await model.build { self.payment() }
        await model.release()
        XCTAssertEqual(model.stage, .released)
        XCTAssertTrue(model.canBuild)
        XCTAssertTrue(model.canRelease, "releasing it again does nothing")
    }

    func testShouldStaySentWhenTheUsedPaymentIsRefused() async {
        let calls = Calls()
        let model = SignedPaymentModel()
        await model.build {
            self.payment(broadcast: {
                guard await calls.next() == 1 else {
                    throw PlatformWalletError.reservationTokenConsumed("used", payment: Self.notSent)
                }
                return "aa"
            })
        }
        await model.broadcast()
        XCTAssertEqual(model.stage, .sent)

        await model.broadcast()
        XCTAssertEqual(model.stage, .sent)
        XCTAssertNotNil(model.errorText)
        XCTAssertTrue(model.canBuild)
    }

    func testShouldHoldEverythingWhenTheBroadcastIsUnconfirmed() async {
        let model = SignedPaymentModel()
        await model.build {
            self.payment(broadcast: {
                throw PlatformWalletError.transactionBroadcastUnconfirmed("no answer", payment: .maybeSent)
            })
        }
        await model.broadcast()
        XCTAssertEqual(model.stage, .unconfirmed)
        XCTAssertFalse(model.canBuild)
        XCTAssertFalse(model.canBroadcast)
        XCTAssertFalse(model.canRelease)

        model.releaseHold()
        XCTAssertTrue(model.canBuild)
        XCTAssertNil(model.payment)
    }

    func testShouldAllowANewPaymentAfterARefusedBroadcast() async {
        let model = SignedPaymentModel()
        await model.build {
            self.payment(broadcast: {
                throw PlatformWalletError.staleReservationToken("aged out", payment: Self.notSent)
            })
        }
        await model.broadcast()
        XCTAssertEqual(model.stage, .notSent)
        XCTAssertTrue(model.canBuild)
        XCTAssertFalse(model.canBroadcast)
    }

    func testShouldKeepNothingWhenSigningFails() async {
        let model = SignedPaymentModel()
        await model.build { throw PlatformWalletError.coreInsufficientFunds("short", payment: Self.notSent) }
        XCTAssertEqual(model.stage, .none)
        XCTAssertNil(model.payment)
        XCTAssertTrue(model.canBuild)
    }

    func testShouldNameWhatIsSentFromTheSignedPayment() {
        let lines = SignedPaymentText.lines(payment().request)
        XCTAssertEqual(lines.count, 2)
        XCTAssertTrue(lines[0].hasSuffix("DASH to yTo"))
        XCTAssertEqual(lines[1], "OP_RETURN: memo")
    }

    func testShouldReleaseAndForgetTheSignedPaymentOfADeletedWallet() async {
        let walletId = Data(repeating: 0xD1, count: 32)
        let calls = Calls()
        let model = SignedPaymentModel.of(walletId)
        await model.build { self.payment(release: { _ = await calls.next() }) }

        await SignedPaymentModel.forget(walletId)
        let released = await calls.count
        XCTAssertEqual(released, 1)
        XCTAssertTrue(SignedPaymentModel.of(walletId).canBuild)
    }

    func testShouldReleaseAPaymentThatIsSignedAfterItsWalletWasDeleted() async {
        let walletId = Data(repeating: 0xD3, count: 32)
        let calls = Calls()
        let model = SignedPaymentModel.of(walletId)
        await model.build {
            await SignedPaymentModel.forget(walletId)
            return self.payment(release: { _ = await calls.next() })
        }
        let released = await calls.count
        XCTAssertEqual(released, 1)
        XCTAssertFalse(SignedPaymentModel.of(walletId) === model)
        XCTAssertTrue(model.canBuild)
    }

    func testShouldKeepAnUnconfirmedBroadcastOfADeletedWallet() async {
        let walletId = Data(repeating: 0xD2, count: 32)
        let model = SignedPaymentModel.of(walletId)
        await model.build {
            self.payment(broadcast: {
                throw PlatformWalletError.transactionBroadcastUnconfirmed("no answer", payment: .maybeSent)
            })
        }
        await model.broadcast()

        await SignedPaymentModel.forget(walletId)
        XCTAssertTrue(SignedPaymentModel.of(walletId) === model)
        XCTAssertFalse(model.canBuild)
    }

    func testShouldUseTheBuilderOnlyForADepositOption() {
        XCTAssertTrue(SignedPaymentRequest(address: "y", amountDuffs: 1).isPlain)
        XCTAssertFalse(SignedPaymentRequest(address: "y", amountDuffs: 1, opReturnText: "x").isPlain)
        XCTAssertFalse(SignedPaymentRequest(address: "y", amountDuffs: 1, preservesOutputOrder: true).isPlain)
        XCTAssertFalse(SignedPaymentRequest(address: "y", amountDuffs: 1, sendsChangeToFirstInput: true).isPlain)
    }
}

private actor Calls {
    private(set) var count = 0
    func next() -> Int {
        count += 1
        return count
    }
}
