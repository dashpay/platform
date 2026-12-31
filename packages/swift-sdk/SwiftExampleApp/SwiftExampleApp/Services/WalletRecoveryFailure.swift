import Foundation
import SwiftDashSDK

/// Why one wallet could not be recovered from its stored recovery phrase, and
/// the message that joins the failures of a whole recovery.
struct WalletRecoveryFailure: Equatable {
    let text: String
    /// The wallet lives on a devnet and Settings holds no Quorum URL, so there
    /// is no address to reach that devnet at.
    let needsDevnetAddress: Bool

    init(_ text: String) {
        self.text = text
        needsDevnetAddress = false
    }

    /// The wallet manager of the wallet's network could not be built.
    /// `devnetQuorumURL` is the devnet address saved in Settings
    /// (`platformQuorumURL`), which goes when the app is deleted, while the
    /// recovery phrases stay in the Keychain. The other networks' addresses
    /// are built in.
    init(walletName: String, network: Network, devnetQuorumURL: String?, error: Error) {
        let wallet = "\"\(walletName)\" (\(network.displayName))"
        needsDevnetAddress = network == .devnet && (devnetQuorumURL ?? "").isEmpty
        text = needsDevnetAddress
            ? "\(wallet): the address of the devnet is not set."
            : "\(wallet): failed to prepare wallet manager: \(error.localizedDescription)"
    }

    /// One message for every failure of a recovery, so none gets lost, with
    /// what to do about a missing devnet address said once.
    static func message(for failures: [WalletRecoveryFailure]) -> String {
        let prefix = failures.count == 1
            ? "Recovery failed: "
            : "Recovery failed for \(failures.count) wallets:\n"
        let message = prefix + failures.map(\.text).joined(separator: "\n")
        guard failures.contains(where: \.needsDevnetAddress) else { return message }
        return message + "\n\nIn Settings, pick Devnet, enter its Quorum URL and Devnet Name, and pick "
            + "Devnet again. The app then offers to recover again. The recovery phrases stay on this device."
    }
}

/// The wallets whose recovery failed for want of their devnet's address, by
/// wallet id. Other wallets are offered for recovery again meanwhile. Kept in
/// memory only, so the next launch offers every wallet.
struct DevnetAddressWait {
    private var walletIds: Set<Data> = []

    var isEmpty: Bool { walletIds.isEmpty }

    func contains(_ walletId: Data) -> Bool { walletIds.contains(walletId) }

    mutating func add(_ walletId: Data) { walletIds.insert(walletId) }

    /// Which of `orphans` to offer for recovery now. Once a devnet address is
    /// saved nothing waits any more.
    mutating func offerable(_ orphans: [Data], devnetQuorumURL: String?) -> [Data] {
        if !(devnetQuorumURL ?? "").isEmpty { walletIds = [] }
        return orphans.filter { !walletIds.contains($0) }
    }
}
