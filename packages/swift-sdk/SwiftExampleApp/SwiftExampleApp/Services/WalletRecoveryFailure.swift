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
