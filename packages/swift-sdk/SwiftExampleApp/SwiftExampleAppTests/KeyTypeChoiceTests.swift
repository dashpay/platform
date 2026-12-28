import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// `KeyTypeChoice`: the key types Rust reports, turned into the picker's
/// rows and its selection.
final class KeyTypeChoiceTests: XCTestCase {
    private let reported = KeyTypeChoice.loaded([
        .init(keyType: .mlDsa65, lasting: true, temporary: true),
        .init(keyType: .mlDsa44, lasting: true, temporary: true),
        .init(keyType: .ecdsaSecp256k1, lasting: false, temporary: true),
    ])

    func testShouldSelectTheFirstReportedTypeUntilTheUserPicksOne() {
        XCTAssertEqual(reported.selection(picked: nil), .mlDsa65)
        XCTAssertEqual(reported.selection(picked: .ecdsaSecp256k1), .ecdsaSecp256k1)
    }

    func testShouldSelectTheFirstReportedTypeWhenThePickIsNotOffered() {
        XCTAssertEqual(reported.selection(picked: .ecdsaHash160), .mlDsa65)
    }

    func testShouldKeepRustsOrderAndNameTheTypesThatAreTemporaryOnly() {
        XCTAssertEqual(
            reported.options,
            [
                .init(keyType: .mlDsa65, label: KeyType.mlDsa65.name),
                .init(keyType: .mlDsa44, label: KeyType.mlDsa44.name),
                .init(
                    keyType: .ecdsaSecp256k1,
                    label: "\(KeyType.ecdsaSecp256k1.name) (temporary only)"
                ),
            ]
        )
    }

    func testShouldOfferAndSelectNothingWhileLoading() {
        XCTAssertEqual(KeyTypeChoice.loading.options, [])
        XCTAssertNil(KeyTypeChoice.loading.selection(picked: .mlDsa65))
    }

    func testShouldPreselectNothingWhenTheTypesCouldNotBeRead() {
        let failed = KeyTypeChoice.failed("offline", fallback: [.mlDsa65, .ecdsaSecp256k1])
        XCTAssertEqual(failed.options.map(\.keyType), [.mlDsa65, .ecdsaSecp256k1])
        XCTAssertNil(failed.selection(picked: nil))
        XCTAssertEqual(failed.selection(picked: .ecdsaSecp256k1), .ecdsaSecp256k1)
    }

    func testShouldSelectNothingWhenTheNetworkTakesNoType() {
        XCTAssertNil(KeyTypeChoice.loaded([]).selection(picked: .mlDsa65))
    }
}
