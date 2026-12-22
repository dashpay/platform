// ShieldedMemoTextTests.swift
//
// `PlatformWalletManager.shieldedMemoText` marshals: these tests pin that the
// stored memo bytes reach Rust as they are and that its answer comes back,
// text or none. The rule itself is tested in Rust.

import XCTest
@testable import SwiftDashSDK

final class ShieldedMemoTextTests: XCTestCase {

    /// A 36-byte memo of `kind` (4 bytes, little-endian) and `payload`,
    /// zero-padded to 32 bytes.
    private func memo(kind: UInt8, _ payload: [UInt8]) -> Data {
        var bytes = [UInt8](repeating: 0, count: 36)
        bytes[0] = kind
        bytes.replaceSubrange(4..<(4 + payload.count), with: payload)
        return Data(bytes)
    }

    func testShouldReturnTheTextOfATextMemo() {
        XCTAssertEqual(
            PlatformWalletManager.shieldedMemoText(memo(kind: 1, Array("qa-ios-a".utf8))),
            "qa-ios-a")
        XCTAssertEqual(
            PlatformWalletManager.shieldedMemoText(memo(kind: 1, Array("thanks 🍕".utf8))),
            "thanks 🍕")
        XCTAssertEqual(
            PlatformWalletManager.shieldedMemoText(memo(kind: 2, Array("INV-2026-0042".utf8))),
            "INV-2026-0042")
    }

    func testShouldReturnNilForAMemoThatCarriesNoText() {
        XCTAssertNil(PlatformWalletManager.shieldedMemoText(Data()))
        XCTAssertNil(PlatformWalletManager.shieldedMemoText(Data(count: 36)))
        XCTAssertNil(PlatformWalletManager.shieldedMemoText(memo(kind: 1, [])))
        XCTAssertNil(PlatformWalletManager.shieldedMemoText(memo(kind: 1, Array("qa".utf8)).prefix(35)))
        XCTAssertNil(PlatformWalletManager.shieldedMemoText(memo(kind: 9, Array("qa".utf8))))
        // A text with a NUL cannot cross as a C string; it is not cut there.
        XCTAssertNil(PlatformWalletManager.shieldedMemoText(memo(kind: 1, [0x61, 0x00, 0x62])))
    }
}
