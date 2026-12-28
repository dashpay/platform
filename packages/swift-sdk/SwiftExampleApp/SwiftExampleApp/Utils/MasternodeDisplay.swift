import SwiftDashSDK
import SwiftUI

/// Rendering of the SDK's masternode records for the tracked masternode
/// screens. The wallet-owned screens read the same things off
/// `PersistentMasternode`, which a tracked masternode has no row in.
enum MasternodeDisplay {
    /// Wire-order proTxHash as explorers print it.
    static func proTxHashHex(_ proTxHash: Data) -> String {
        proTxHash.reversed().map { String(format: "%02x", $0) }.joined()
    }

    /// "a1b2c3…d4e5f6", the form `PersistentMasternode.proTxHashShort` has.
    static func proTxHashShort(_ proTxHash: Data) -> String {
        let hex = proTxHashHex(proTxHash)
        guard hex.count >= 12 else { return hex }
        return "\(hex.prefix(6))…\(hex.suffix(6))"
    }

    static func typeName(isEvonode: Bool) -> String {
        isEvonode ? "Evonode" : "Masternode"
    }

    static func color(of status: MasternodeStatus) -> Color {
        switch status {
        case .active: return .green
        case .inactive: return .orange
        case .retired: return .red
        case .unknown: return .secondary
        }
    }

    static func roleName(_ role: MasternodeKeyRole) -> String {
        switch role {
        case .owner: return "Owner"
        case .voting: return "Voting"
        case .operator: return "Operator"
        case .platformNode: return "Platform node"
        case .ownerPayout: return "Payout address"
        case .operatorPayout: return "Operator payout address"
        }
    }
}

extension PlatformMasternode {
    var typeName: String { MasternodeDisplay.typeName(isEvonode: isEvonode) }
    var proTxHashHex: String { MasternodeDisplay.proTxHashHex(proTxHash) }
    var proTxHashShort: String { MasternodeDisplay.proTxHashShort(proTxHash) }
    var statusKind: MasternodeStatus { MasternodeStatus(rawValue: status) ?? .unknown }
}
