import Combine
import Foundation
import SwiftDashSDK

/// What a screen shows of the hold a shielded transfer of unknown outcome puts
/// on its wallet. The hold is the wallet's: Rust keeps it, refuses by it
/// (`PlatformWalletError.shieldedTransferUnresolved`) and ends it. This is the
/// wallet's last answer, for display.
struct WalletShieldedTransferHold: Equatable {
    /// The wallet's last answer in this run of the app, nil before the first.
    var answer: ShieldedTransferHold?
    /// Why the last read failed, nil after one that answered. Shown beside a
    /// hold that is on, where it says why that one may be out of date. Alone it
    /// is not shown: a wallet without shielded support fails every read, and
    /// the wallet's refusal says what holds a payment when one is refused.
    var readFailure: String?
    /// A file of an earlier version of the app still holds the wallet
    /// (`EarlierShieldedTransferFiles`).
    var isHeldByEarlierVersion = false

    /// Whether the wallet's last answer lists anything that holds it.
    var isReported: Bool { answer.map { $0.unreadable || !$0.transfers.isEmpty } == true }

    /// Whether a hold is on, as far as the app knows: a screen shows it, and a
    /// form keeps Send off for a shielded transfer. The wallet refuses one by
    /// itself, so for its own hold this only spares the user the tap.
    var isOn: Bool { isHeldByEarlierVersion || isReported }

    /// Whether the user may release the file of the earlier version: the wallet
    /// was read, and lists no transfer that would stand for it. Either a sync
    /// settled that transfer, or the wallet was deleted and added again with
    /// the earlier version, which removed the wallet's record of it. The wallet
    /// cannot say which, so only the user's release ends it.
    var canReleaseEarlierVersion: Bool { isHeldByEarlierVersion && answer != nil }
}

/// The transfer was refused before the wallet was asked for it, so nothing was sent and
/// nothing is to be checked.
struct ShieldedTransferNotStarted: LocalizedError {
    let errorDescription: String?

    /// Nil for any failure that can come from the wallet. It classes each of its own, so
    /// of these two cases one without a class comes from before the spend: the manager is
    /// closing or closed, or an argument cannot be passed on. No other case tells that,
    /// and without a class it may have gone through.
    init?(_ error: Error) {
        switch error {
        case PlatformWalletError.invalidHandle(_, payment: nil):
            errorDescription = ContactRequestSubmissionOutcome.walletClosingMessage
        case PlatformWalletError.invalidParameter(let reason, payment: nil):
            errorDescription = "Nothing was sent. \(reason)"
        default:
            return nil
        }
    }
}

/// Each wallet's shielded transfer hold as the wallet last reported it
/// (`PlatformWalletManager.shieldedTransferHold(walletId:)`), for every screen
/// of that wallet to show.
///
/// Nothing here is kept: the answers live as long as the app runs, and a screen
/// asks again when it appears, after every shielded sync and after every send.
/// An answer that is out of date costs a tap at most, as the wallet refuses a
/// held payment itself.
@MainActor
final class ShieldedTransferHolds: ObservableObject {
    static let shared = ShieldedTransferHolds(
        earlier: EarlierShieldedTransferFiles(folder: EarlierShieldedTransferFiles.folder))

    /// Why a shielded transfer is not sent while only the earlier version's file
    /// holds the wallet: no refusal of the wallet stands behind that one.
    static let earlierVersionRefusal = "Nothing was sent. An earlier version of this app recorded a shielded "
        + "transfer from this wallet that may have gone through. Release it at the top of this form first."

    @Published private var answers: [Data: ShieldedTransferHold] = [:]
    @Published private var readFailures: [Data: String] = [:]
    private let earlier: EarlierShieldedTransferFiles
    /// The number of the last read started for each wallet: an older one that
    /// returns later does not replace its answer.
    private var lastRead: [Data: UInt64] = [:]

    init(earlier: EarlierShieldedTransferFiles? = nil) {
        self.earlier = earlier ?? EarlierShieldedTransferFiles(folder: nil)
    }

    func hold(of walletId: Data) -> WalletShieldedTransferHold {
        WalletShieldedTransferHold(
            answer: answers[walletId], readFailure: readFailures[walletId],
            isHeldByEarlierVersion: earlier.holds(walletId))
    }

    func read(_ walletId: Data, from manager: PlatformWalletManager) async {
        await read(walletId) { try await manager.shieldedTransferHold(walletId: walletId) }
    }

    /// Asks the wallet through `ask` and shows what it says. A read that fails
    /// changes nothing but its reason: neither the answer before it nor the file
    /// of an earlier version goes. That file goes once the wallet lists a
    /// transfer, which it then holds itself.
    func read(_ walletId: Data, _ ask: () async throws -> ShieldedTransferHold) async {
        let number = (lastRead[walletId] ?? 0) + 1
        lastRead[walletId] = number
        let result: Result<ShieldedTransferHold, Error>
        do {
            result = .success(try await ask())
        } catch {
            result = .failure(error)
        }
        guard lastRead[walletId] == number else { return }
        switch result {
        case .success(let hold):
            readFailures[walletId] = nil
            answers[walletId] = hold
            if self.hold(of: walletId).isReported { earlier.remove(of: walletId) }
        case .failure(let error):
            readFailures[walletId] = error.localizedDescription
        }
    }
}

extension ShieldedTransferHolds {
    /// The user checked the transfer an earlier version of the app recorded,
    /// which the wallet does not list (`canReleaseEarlierVersion`).
    func releaseEarlierVersion(of walletId: Data) {
        guard hold(of: walletId).canReleaseEarlierVersion else { return }
        objectWillChange.send()
        earlier.remove(of: walletId)
    }
}

extension UnresolvedShieldedTransfer {
    /// The amount and the address it pays, each as far as the wallet can read it.
    func title(network: Network) -> String {
        let amount = amount.map { formatCreditsAsDash($0) } ?? "An amount the wallet cannot read"
        let address = recipient.flatMap { DashAddress.encodeOrchard(rawBytes: $0, network: network) }
        return "\(amount) to \(address ?? "a recipient the wallet cannot read")"
    }

    /// When it started, its fee and how often a sync sent it again, where known.
    var details: String {
        var parts: [String] = []
        if let startedAtMs {
            parts.append("Started \(AppDate.formatted(Date(timeIntervalSince1970: Double(startedAtMs) / 1000))).")
        }
        if let fee { parts.append("Fee \(formatCreditsAsDash(fee)).") }
        if rebroadcasts > 0 {
            parts.append("A shielded sync sent it again \(rebroadcasts == 1 ? "once" : "\(rebroadcasts) times").")
        }
        return parts.joined(separator: " ")
    }

    /// What the wallet refuses for it. Without a recipient it counts as paying
    /// anyone.
    var refusals: String {
        "It is being sent, or it may have gone through and the wallet has no proof of that yet. A shielded "
            + "sync settles it, and it then leaves this list by itself. Until then this wallet sends no other "
            + "shielded transfer, and no payment into the pool "
            + (recipient == nil ? "for anyone but itself." : "for the same recipient.")
    }
}
