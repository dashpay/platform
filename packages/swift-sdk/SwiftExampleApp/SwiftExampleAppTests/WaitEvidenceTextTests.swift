import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

@MainActor
final class WaitEvidenceTextTests: XCTestCase {
    private let metadata = BatchResponseMetadata(
        height: 42, coreChainLockedHeight: 1, epoch: 2, timeMs: 1_800_000_000_000, protocolVersion: 16, chainId: "c")

    private func evidence(_ state: StateBeforeBlockVerification) -> WaitEvidence {
        WaitEvidence(
            guarantee: .executionProved, executionProved: true, ownerBalance: 70, metadata: metadata,
            receipt: nil, stateBeforeBlock: state)
    }

    func testShouldShowBothBalancesBeforeATransfer() {
        let text = WaitEvidenceText.waited(evidence(.verifiedBalanceTransfer(
            sender: .init(identityId: Data(repeating: 1, count: 32), balance: 100, revision: nil),
            recipient: .init(identityId: Data(repeating: 2, count: 32), balance: nil, revision: nil),
            ownerBalance: 100, metadata: metadata)))

        XCTAssertEqual(text.stateBefore, ["Sender: 100 credits", "Recipient: no balance yet"])
        XCTAssertEqual(text.executionProved, "Yes")
        XCTAssertEqual(text.ownerBalance, "70 credits")
        XCTAssertTrue(text.block.hasPrefix("42, "))
        XCTAssertEqual(text.receipt, "None sent")
    }

    func testShouldSayThatADocumentWasAbsent() {
        let id = Data(repeating: 3, count: 32)
        let lines = WaitEvidenceText.stateBefore(.verifiedEntries(
            [.init(key: .document(contractId: id, documentType: "note", documentId: id, contested: false), state: .absent)],
            ownerBalance: nil, metadata: metadata))
        XCTAssertEqual(lines.count, 1)
        XCTAssertTrue(lines[0].hasPrefix("Document note "))
        XCTAssertTrue(lines[0].hasSuffix(": absent"))
    }

    /// Missing evidence never reads as a failed write.
    func testShouldSayThatTheWriteWentThroughWithoutEvidence() {
        for error in [WalletWriteEvidenceError.notWritten, .unreadable("shape")] {
            guard case .unavailable(let text) = WaitEvidenceText.steps(.failure(error)).first?.content else {
                return XCTFail("expected no evidence for \(error)")
            }
            XCTAssertTrue(text.hasPrefix("The write went through."))
        }
    }

    func testShouldListEveryStepOfAWrite() {
        let steps = WaitEvidenceText.steps(.success(.init(steps: [
            .init(step: .identityCreditTransfer, wait: .waited(evidence(.notInResponse))),
            .init(step: .documentCreate, wait: .absent(.provedByLaterRead)),
        ])))
        XCTAssertEqual(steps.map(\.title), ["Identity Credit Transfer", "Document Create"])
        guard case .waited(let waited) = steps[0].content, case .unavailable = steps[1].content else {
            return XCTFail("unexpected contents")
        }
        XCTAssertEqual(waited.stateBefore, ["The node did not prove it"])
    }

    func testShouldHoldTheNextWriteAfterAnUnknownOutcome() async {
        let model = WriteEvidenceModel()
        await model.send { throw PlatformWalletError.transactionBroadcastUnconfirmed("no answer", payment: .maybeSent) }
        XCTAssertFalse(model.canSend)
        await model.send {
            XCTFail("the first write may have gone through")
            return .init(value: "", evidence: .failure(.notWritten))
        }
        model.releaseHold()
        XCTAssertTrue(model.canSend)
    }

    func testShouldAllowAnotherWriteAfterARefusal() async {
        let model = WriteEvidenceModel()
        await model.send {
            throw PlatformWalletError.invalidParameter("amount", payment: .init(delivery: .notSent, isRetryable: false))
        }
        XCTAssertNotNil(model.failure)
        XCTAssertTrue(model.canSend)
    }
}
