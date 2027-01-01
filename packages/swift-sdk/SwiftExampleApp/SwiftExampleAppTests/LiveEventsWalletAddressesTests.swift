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

    private func row(
        _ hash: UInt8, keyType: UInt8 = 5, index: UInt32 = 0, isUsed: Bool = false
    ) -> PersistentPlatformP2pqkhAddress {
        PersistentPlatformP2pqkhAddress(
            networkRaw: 0, walletId: walletId, accountIndex: 0, keyClass: 0, keyType: keyType,
            addressIndex: index, addressHash: Data(repeating: hash, count: 32), isUsed: isUsed)
    }

    /// The addresses written out as Rust does, whatever the wallet lists.
    private func toWatch(_ stored: [PersistentPlatformP2pqkhAddress]) -> PostQuantumAddressList {
        PostQuantumAddressList.toWatch(stored: stored) { $0.map { "q\($0[0])" } }
    }

    /// Of a key type a search found unused the wallet stores one address, which it does not
    /// list. The screen used to wait for the wallet to list it, so it could never start.
    func testShouldWatchAWalletThatStoresAddressesItDoesNotList() {
        let listed = [row(1, index: 0, isUsed: true), row(2, index: 1)]
        let onlyWatched = [row(8, keyType: 6), row(9, keyType: 7)]

        XCTAssertEqual(toWatch(listed + onlyWatched), .read(["q2", "q8", "q9", "q1"]), "unused ones first")
    }

    /// It is stored before the wallet's own list has it.
    func testShouldWatchAnAddressDerivedAMomentAgo() {
        let derived = row(2, index: 1)

        XCTAssertEqual(toWatch([row(1), derived]), .read(["q1", "q2"]))
        XCTAssertEqual(toWatch([row(1), derived, row(8, keyType: 6)]), .read(["q1", "q2", "q8"]))
    }

    func testShouldSayWhyTheAddressesCouldNotBeRead() {
        let failed = PostQuantumAddressList.toWatch(stored: [row(1)]) { _ in
            throw PlatformWalletError.walletOperation("no handle")
        }
        guard case .failed(let message) = failed else { return XCTFail("\(failed)") }
        XCTAssertTrue(message.contains("no handle"), message)

        // Not a wallet without post-quantum addresses.
        let notFetched = PostQuantumAddressList.toWatch(
            stored: [], fetchError: PlatformWalletError.walletOperation("no store")) { _ in [] }
        guard case .failed(let reason) = notFetched else { return XCTFail("\(notFetched)") }
        XCTAssertTrue(reason.contains("no store"), reason)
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
