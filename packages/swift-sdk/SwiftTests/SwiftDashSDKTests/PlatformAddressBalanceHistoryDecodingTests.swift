import DashSDKFFI
import XCTest

@testable import SwiftDashSDK

/// The entries of `platform_address_wallet_balance_history_typed` carry an
/// address of any type as its storage bytes: 33 for a post-quantum address,
/// 21 followed by zeroes for a P2PKH one.
final class PlatformAddressBalanceHistoryDecodingTests: XCTestCase {
    private typealias Wallet = ManagedPlatformAddressWallet

    func testShouldDecodeAPostQuantumAndAClassicalAddressOfRecentEntries() throws {
        let text = try XCTUnwrap(strdup("tdash1example"))
        defer { free(text) }
        var postQuantum = TypedAddressBalanceChangeEntryFFI()
        postQuantum.block_height = 12
        fill(&postQuantum.address, with: [2] + [UInt8](repeating: 9, count: 32))
        postQuantum.address_len = 33
        postQuantum.address_bech32m = text
        postQuantum.kind = 1
        postQuantum.credits = 400
        var classical = postQuantum
        classical.address = TypedAddressBalanceChangeEntryFFI().address
        fill(&classical.address, with: [0] + [UInt8](repeating: 7, count: 20))
        classical.address_len = 21
        classical.kind = 0
        var rows = [postQuantum, classical]

        let entries = try rows.withUnsafeMutableBufferPointer {
            try Wallet.recentEntries($0.baseAddress, count: UInt($0.count))
        }

        XCTAssertEqual(
            entries,
            [
                .init(
                    blockHeight: 12, addressType: 2, hash: Data(repeating: 9, count: 32),
                    address: "tdash1example", change: .added(400)),
                .init(
                    blockHeight: 12, addressType: 0, hash: Data(repeating: 7, count: 20),
                    address: "tdash1example", change: .set(400)),
            ])
    }

    func testShouldDecodeAPostQuantumAddressOfACompactedEntry() throws {
        let text = try XCTUnwrap(strdup("tdash1example"))
        defer { free(text) }
        var additions = [
            BlockCreditsFFI(block_height: 5, credits: 20),
            BlockCreditsFFI(block_height: 2, credits: 10),
        ]
        let entries = try additions.withUnsafeMutableBufferPointer { additions in
            var row = TypedCompactedAddressBalanceChangeEntryFFI()
            row.start_block_height = 1
            row.end_block_height = 5
            fill(&row.address, with: [3] + [UInt8](repeating: 8, count: 32))
            row.address_len = 33
            row.address_bech32m = text
            row.kind = 1
            row.credits = 30
            row.additions = additions.baseAddress
            row.additions_count = UInt(additions.count)
            return try Wallet.compactedEntries(&row, count: 1)
        }

        XCTAssertEqual(
            entries,
            [
                .init(
                    startBlockHeight: 1, endBlockHeight: 5, addressType: 3,
                    hash: Data(repeating: 8, count: 32), address: "tdash1example",
                    change: .additions(
                        total: 30,
                        entries: [
                            .init(blockHeight: 5, credits: 20), .init(blockHeight: 2, credits: 10),
                        ]))
            ])
    }

    func testShouldRefuseAnEntryWithoutAddressBytes() {
        var row = TypedAddressBalanceChangeEntryFFI()

        XCTAssertThrowsError(try Wallet.recentEntries(&row, count: 1))
    }

    private func fill<Tuple>(_ tuple: inout Tuple, with bytes: [UInt8]) {
        withUnsafeMutableBytes(of: &tuple) { $0.copyBytes(from: bytes) }
    }
}
