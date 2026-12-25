import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// Which of a wallet's Platform addresses the Live Events screen watches, and under which name
/// it saves their resume height.
final class LiveEventsWalletAddressesTests: XCTestCase {
    private let walletId = Data(repeating: 0xAB, count: 32)

    private func names(_ prefix: String, _ count: Int) -> [String] {
        (0..<count).map { "\(prefix)\($0)" }
    }

    private func key(_ postQuantum: [String], _ classical: [String]) -> String? {
        WatchedAddresses(postQuantum: postQuantum, classical: classical)
            .target(network: "Devnet", walletId: walletId)?.key
    }

    func testShouldWatchThePostQuantumAddressesFirstAndSayWhatIsLeftOut() {
        let watched = WatchedAddresses(postQuantum: names("q", 3), classical: names("k", 3), limit: 4)

        XCTAssertEqual(watched.all, ["q0", "q1", "q2", "k0"])
        XCTAssertEqual(watched.leftOut, 2)
        XCTAssertEqual(WatchedAddresses(postQuantum: names("q", 5), classical: names("k", 1), limit: 4).leftOut, 2)
        XCTAssertEqual(WatchedAddresses(postQuantum: names("q", 1), classical: names("k", 1)).leftOut, 0)
    }

    func testShouldSplitAListLongerThanANodeTakesInOneFilter() throws {
        for (count, sizes) in [
            (1, [1]), (256, [256]), (257, [256, 1]), (5000, Array(repeating: 256, count: 16)),
        ] {
            let watched = WatchedAddresses(postQuantum: names("q", count), classical: [])
            let target = try XCTUnwrap(watched.target(network: "Devnet", walletId: walletId))
            let filters = target.filters.map { filter -> [String] in
                guard case .addresses(let addresses) = filter else { return [] }
                return addresses.addresses
            }
            XCTAssertEqual(filters.map(\.count), sizes)
            XCTAssertEqual(filters.flatMap { $0 }, watched.all)
            XCTAssertEqual(target.addressCount, watched.all.count)
        }
        XCTAssertNil(WatchedAddresses(postQuantum: [], classical: []).target(network: "Devnet", walletId: walletId))
    }

    /// A height saved for the older list would skip payments to an address added since. So does
    /// one saved before this, under the wallet alone.
    func testShouldNotResumeAChangedAddressListFromTheOldHeight() throws {
        let saved = try XCTUnwrap(key(["q0", "q1"], ["k0"]))

        XCTAssertEqual(key(["q1", "q0"], ["k0"]), saved, "the order says nothing")
        XCTAssertNotEqual(key(["q0", "q1", "q2"], ["k0"]), saved)
        XCTAssertNotEqual(key(["q0", "q1"], []), saved)
        XCTAssertNotEqual(saved, "Devnet/addresses/\(walletId.toHexString())")
    }

    @MainActor
    func testShouldReadUntilEveryStoredAddressIsListed() async {
        let first = (hash: Data([1]), bech32m: "used", isUsed: true)
        let second = (hash: Data([2]), bech32m: "unused", isUsed: false)
        var reads = 0
        let list = await PostQuantumAddressList.readUntilComplete(
            stored: [Data([1]), Data([2])], interval: .milliseconds(1)
        ) {
            reads += 1
            return reads < 3 ? [first] : [first, second]
        }
        XCTAssertEqual(list, .read(["unused", "used"]))
        XCTAssertEqual(reads, 3)
    }

    @MainActor
    func testShouldFailInsteadOfWatchingAnIncompleteList() async {
        let incomplete = await PostQuantumAddressList.readUntilComplete(
            stored: [Data([1])], attempts: 2, interval: .milliseconds(1)
        ) { [] }
        guard case .failed = incomplete else { return XCTFail("\(String(describing: incomplete))") }

        let failed = await PostQuantumAddressList.readUntilComplete(stored: []) {
            throw PlatformWalletError.walletOperation("no handle")
        }
        guard case .failed(let message) = failed else { return XCTFail("\(String(describing: failed))") }
        XCTAssertTrue(message.contains("no handle"), message)
    }

    func testShouldSayWhatTheListedAddressesDoNotCover() {
        let watched = WatchedAddresses(postQuantum: ["q0"], classical: ["k0"])
        XCTAssertEqual(PostQuantumAddressList.read(["q0"]).notes(watched: watched, earlierListSize: nil), [])
        XCTAssertEqual(PostQuantumAddressList.reading.notes(watched: nil, earlierListSize: nil), [])

        let none = PostQuantumAddressList.read([]).notes(watched: nil, earlierListSize: nil)
        XCTAssertTrue(none.first?.contains("no post-quantum address") == true)
        let failed = PostQuantumAddressList.failed("no handle").notes(watched: nil, earlierListSize: nil)
        XCTAssertTrue(failed.first?.contains("no handle") == true)
        let more = PostQuantumAddressList.read(["q0"]).notes(
            watched: WatchedAddresses(postQuantum: ["q0", "q1"], classical: [], limit: 1), earlierListSize: 7)
        XCTAssertEqual(more.count, 2)
        XCTAssertTrue(more[0].hasPrefix("1 more"))
        XCTAssertTrue(more[1].contains("earlier list of 7"))
    }
}
