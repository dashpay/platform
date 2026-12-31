import CryptoKit
import Foundation
import SwiftDashSDK

/// The addresses of a wallet one event subscription watches (← Kotlin `WatchedAddresses`): the
/// post-quantum ones first, since from protocol version 16, which a subscription needs, only
/// they can be credited, then the P2PKH ones, which can still be spent from. Each kind keeps
/// the order given, so the last ones are left out first.
struct WatchedAddresses: Equatable {
    /// `MAX_ADDRESSES_PER_FILTER` and `MAX_FILTERS` of `dash-platform-queries`, which refuses more.
    static let maxPerFilter = 256
    static let maxFilters = 16

    let postQuantum: [String]
    let classical: [String]
    /// How many addresses do not fit into one subscription.
    let leftOut: Int

    init(postQuantum: [String], classical: [String], limit: Int = maxPerFilter * maxFilters) {
        self.postQuantum = Array(postQuantum.prefix(limit))
        self.classical = Array(classical.prefix(limit - self.postQuantum.count))
        leftOut = postQuantum.count + classical.count - self.postQuantum.count - self.classical.count
    }

    var all: [String] { postQuantum + classical }

    /// What a subscription to these addresses opens with, `nil` when there are none. A node
    /// takes a limited number of addresses in one filter, so a longer list goes into several; a
    /// transition that matches any of them is delivered.
    func target(network: String, walletId: Data) -> LiveEventsViewModel.Target? {
        let all = all
        guard !all.isEmpty else { return nil }
        let filters = stride(from: 0, to: all.count, by: Self.maxPerFilter).map { start in
            PlatformEventFilter.addresses(AddressEventFilter(
                addresses: Array(all[start..<min(start + Self.maxPerFilter, all.count)])))
        }
        // Names the very list of addresses, in any order: a height saved for another list says
        // nothing about an address that was not on it.
        let list = SHA256.hash(data: Data(all.sorted().joined(separator: "\n").utf8))
            .prefix(16).map { String(format: "%02x", $0) }.joined()
        return LiveEventsViewModel.Target(
            filters: filters, key: "\(network)/addresses/\(walletId.toHexString())/\(list)")
    }
}

/// The wallet's post-quantum addresses as the Live Events screen knows them.
enum PostQuantumAddressList: Equatable {
    case reading
    case read([String])
    case failed(String)

    /// Reads the wallet's list until it has every one of the `stored` hashes. The wallet stores
    /// a derived address before its own list has it, so a read that a stored row triggered can
    /// come too early. Unused addresses come first: the one the wallet offers to receive at is
    /// unused. `nil` when the task was cancelled.
    @MainActor
    static func readUntilComplete(
        stored: Set<Data>,
        attempts: Int = 20,
        interval: Duration = .milliseconds(500),
        read: () throws -> [(hash: Data, bech32m: String, isUsed: Bool)]
    ) async -> PostQuantumAddressList? {
        for _ in 0..<attempts {
            do {
                let found = try read()
                if stored.isSubset(of: found.map(\.hash)) {
                    return .read((found.filter { !$0.isUsed } + found.filter(\.isUsed)).map(\.bech32m))
                }
            } catch {
                return .failed(error.localizedDescription)
            }
            do {
                try await Task.sleep(for: interval)
            } catch {
                return nil
            }
        }
        return .failed("the wallet does not list every address that is stored for it")
    }

    /// What a person must know about the listed addresses before relying on the events.
    /// `earlierListSize`: how many addresses the running stream watches, when that is another
    /// list.
    func notes(watched: WatchedAddresses?, earlierListSize: Int?) -> [String] {
        var notes: [String] = []
        switch self {
        case .reading:
            break
        case .failed(let message):
            notes.append(
                "The post-quantum addresses could not be read, so nothing can be started here: "
                    + "\(message). Leave this screen and come back to try again.")
        case .read(let addresses):
            if addresses.isEmpty {
                notes.append(
                    "The wallet has no post-quantum address, and from protocol version 16 only those "
                        + "can receive credits. Derive them under Wallet → Platform Balance → ⋯ → "
                        + "Post-Quantum Addresses.")
            }
        }
        if let watched, watched.leftOut > 0 {
            notes.append("\(watched.leftOut) more do not fit into one subscription and are not watched.")
        }
        if let earlierListSize {
            notes.append(
                "The wallet's addresses changed since the start, and the stream still watches the "
                    + "earlier list of \(earlierListSize).")
        }
        return notes
    }
}
