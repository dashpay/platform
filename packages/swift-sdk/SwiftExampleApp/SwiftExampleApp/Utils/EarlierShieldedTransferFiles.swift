import Foundation

/// The hold an earlier version of this app kept itself: one file for each wallet
/// under Application Support/ShieldedTransfers, written before the wallet was
/// asked for a shielded transfer and removed when the transfer was over or the
/// user released it. The wallet keeps that hold now
/// (https://github.com/dashpay/platform/issues/8115), and this version writes no
/// such file.
///
/// A file that version left still holds its wallet, so that an update loses no
/// hold: until the wallet's own hold has been read once
/// (`ShieldedTransferHolds`). From then on the wallet speaks for whatever is
/// still open, and reports nothing for what is settled, so the file is removed.
/// While that read fails the file stays, and holds. That the file is there is
/// all that counts: what it says is not read, so one that cannot be read holds
/// as any other, and so does one of which the device cannot say whether it is
/// there.
///
/// Known gap: before the wallet kept the hold, deleting a wallet removed the
/// wallet's record of an open transfer, and only the app's file held the wallet
/// when it was added again. Such a wallet has no record in the wallet, so the
/// wallet reports nothing and its hold ends with the update.
///
/// Temporary. It can be deleted, with the folder, one release after the first
/// one that has it.
@MainActor
final class EarlierShieldedTransferFiles {
    static let folder = URL.applicationSupportDirectory.appending(
        path: "ShieldedTransfers", directoryHint: .isDirectory)

    private let folder: URL?
    /// Whether its file holds each wallet that was asked about in this run of the
    /// app. Asked once: this version writes none.
    private var held: [Data: Bool] = [:]

    /// `folder` nil: no earlier version ran here, as in a test of other things.
    init(folder: URL?) {
        self.folder = folder
    }

    private func file(of walletId: Data) -> URL? { folder?.appending(path: walletId.toHexString()) }

    /// Whether a file of the earlier version holds `walletId`.
    func holds(_ walletId: Data) -> Bool {
        if let known = held[walletId] { return known }
        let isThere = file(of: walletId).map(Self.mayBeThere) ?? false
        held[walletId] = isThere
        return isThere
    }

    /// False only where the device says that there is no such file. Not known is
    /// not none: a folder that cannot be looked into holds.
    private static func mayBeThere(_ file: URL) -> Bool {
        do {
            return try file.checkResourceIsReachable()
        } catch CocoaError.fileReadNoSuchFile, CocoaError.fileNoSuchFile {
            return false
        } catch {
            return true
        }
    }

    /// The wallet's own hold was read, so the file has nothing more to say. One
    /// that cannot be removed holds nothing more in this run of the app, as in
    /// the earlier version; after a restart it holds until the wallet was read
    /// again.
    func walletAnswered(for walletId: Data) {
        guard holds(walletId), let file = file(of: walletId) else { return }
        held[walletId] = false
        try? FileManager.default.removeItem(at: file)
    }
}
