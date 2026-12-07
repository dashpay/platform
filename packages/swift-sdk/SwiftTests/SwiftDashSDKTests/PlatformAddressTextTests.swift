import XCTest
@testable import SwiftDashSDK

/// `PlatformAddressText.storageBytes(fromBech32m:)` through
/// `dash_sdk_decode_platform_address`: a bech32m string of every address type
/// comes back as the storage form the address queries take, and a string
/// that is no Platform address comes back as Rust's refusal.
///
/// The strings are pinned in the Rust test
/// `should_decode_the_strings_the_host_tests_pin` (rs-sdk-ffi
/// `src/address/mod.rs`) and the Kotlin `PlatformAddressTextBindingTest`.
/// Change them together.
final class PlatformAddressTextTests: XCTestCase {
    private static let pinned: [(text: String, storage: Data)] = [
        (
            "tdash1kqg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zy6dv7vl",
            Data([0x00] + [UInt8](repeating: 0x11, count: 20))
        ),
        (
            "tdash1sq3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg56x7tw",
            Data([0x01] + [UInt8](repeating: 0x22, count: 20))
        ),
        (
            "tdash1qqenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenx2m592q",
            Data([0x02] + [UInt8](repeating: 0x33, count: 32))
        ),
        (
            "dash1mpzyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zygqxksq8",
            Data([0x03] + [UInt8](repeating: 0x44, count: 32))
        ),
    ]

    func testShouldDecodeEveryAddressTypeToItsStorageForm() throws {
        for (text, storage) in Self.pinned {
            XCTAssertEqual(try PlatformAddressText.storageBytes(fromBech32m: text), storage, text)
        }
    }

    func testShouldRefuseABadChecksumWithRustsReason() {
        // The pinned P2PQKH string with its last character changed.
        let text = "tdash1qqenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenx2m592p"
        XCTAssertThrowsError(try PlatformAddressText.storageBytes(fromBech32m: text)) { error in
            guard case SDKError.invalidParameter(let reason) = error else {
                return XCTFail("expected invalidParameter, got \(error)")
            }
            XCTAssertTrue(reason.contains("checksum"), reason)
        }
    }

    /// Rust reads a C string up to its first NUL, so a valid address with
    /// text after a NUL must not decode as that address.
    func testShouldRefuseAStringHoldingANulBeforeItCrossesToRust() {
        let valid = Self.pinned[2].text
        for text in [valid + "\0junk", valid + "\0", "\0" + valid] {
            XCTAssertThrowsError(try PlatformAddressText.storageBytes(fromBech32m: text)) { error in
                guard case SDKError.invalidParameter(let reason) = error else {
                    return XCTFail("expected invalidParameter, got \(error)")
                }
                XCTAssertTrue(reason.contains("NUL"), reason)
            }
        }
        XCTAssertEqual(try PlatformAddressText.storageBytes(fromBech32m: valid), Self.pinned[2].storage)
    }

    func testShouldRefuseAnEmptyStringAndAnotherChainsAddress() {
        XCTAssertThrowsError(try PlatformAddressText.storageBytes(fromBech32m: ""))
        let other = "bc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqzk5jj0"
        XCTAssertThrowsError(try PlatformAddressText.storageBytes(fromBech32m: other)) { error in
            XCTAssertTrue("\(error)".contains("not a platform address"), "\(error)")
        }
    }
}
