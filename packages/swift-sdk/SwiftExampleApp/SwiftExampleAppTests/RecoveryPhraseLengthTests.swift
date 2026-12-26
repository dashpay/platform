import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// The number of words the backup and import screens name (TEST_PLAN CORE-01,
/// CORE-03). No assertion here takes a phrase, so none can end up in a log.
@MainActor
final class RecoveryPhraseLengthTests: XCTestCase {
    func testShouldNameTheNumberOfWordsToWriteDown() throws {
        for count in [12, 24] {
            let screen = SeedBackupView(
                mnemonic: try SwiftDashSDK.Mnemonic.generate(wordCount: UInt32(count)), onConfirm: {})
            XCTAssertTrue(screen.instruction.hasPrefix("Write down these \(count) words in order"))
        }
    }

    func testShouldNameEveryAcceptedLengthInTheImportForm() {
        XCTAssertTrue(RecoveryPhraseLength.importText.contains("12, 15, 18, 21 or 24 words"))
    }

    /// The offered and named lengths are the ones the wallet makes.
    func testShouldListTheLengthsTheWalletMakes() {
        let made = (1...30).filter { (try? SwiftDashSDK.Mnemonic.generate(wordCount: UInt32($0))) != nil }
        XCTAssertEqual(made, RecoveryPhraseLength.all)
    }
}
