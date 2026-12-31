import SwiftDashSDK
import XCTest
@testable import SwiftExampleApp

/// The hold after a shielded transfer of unknown outcome is the wallet's. The app
/// shows what the wallet reports and keeps nothing of its own, but for the file an
/// earlier version of the app left (`EarlierShieldedTransferFiles`). What a Send form
/// makes of it: `SendShieldedTransferHoldTests`.
@MainActor
final class ShieldedTransferHoldsTests: XCTestCase {
    private let walletId = Data(repeating: 1, count: 32)
    private let otherWallet = Data(repeating: 2, count: 32)
    private let network = Network.testnet
    private let recipient = Data(repeating: 0x42, count: 43)
    private var folder: URL!

    private struct ReadFailed: LocalizedError {
        var errorDescription: String? { "the store cannot list the records" }
    }

    override func setUp() async throws {
        folder = FileManager.default.temporaryDirectory.appending(path: "ShieldedTransferHoldsTests-\(UUID())")
    }

    override func tearDown() async throws {
        try? FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: folder.path)
        try? FileManager.default.removeItem(at: folder)
    }

    private var transfer: UnresolvedShieldedTransfer {
        UnresolvedShieldedTransfer(
            accountIndex: 0, activityId: Data(repeating: 7, count: 32), recipient: recipient,
            amount: 200_000_000, fee: 150_000_000, startedAtMs: 1_800_000_000_000, rebroadcasts: 0)
    }

    private var held: ShieldedTransferHold { ShieldedTransferHold(transfers: [transfer], unreadable: false) }
    private let unreadable = ShieldedTransferHold(transfers: [], unreadable: true)
    private let nothing = ShieldedTransferHold(transfers: [], unreadable: false)

    // MARK: - What the wallet reports

    func testShouldShowWhatTheWalletLastReported() async {
        for reported in [held, unreadable] {
            let holds = ShieldedTransferHolds()
            XCTAssertEqual(holds.hold(of: walletId), WalletShieldedTransferHold(), "nothing was read yet")
            XCTAssertFalse(holds.hold(of: walletId).isOn)

            await holds.read(walletId) { reported }
            let hold = holds.hold(of: walletId)
            XCTAssertEqual(hold.answer, reported)
            XCTAssertTrue(hold.isReported)
            XCTAssertTrue(hold.isOn)
            XCTAssertFalse(hold.isHeldByEarlierVersion)
            XCTAssertFalse(holds.hold(of: otherWallet).isOn, "only the wallet that is held")

            // A sync settled it, or the user released it: the wallet reports nothing
            await holds.read(walletId) { self.nothing }
            XCTAssertFalse(holds.hold(of: walletId).isOn)
        }
    }

    /// A read that fails says nothing of the wallet: what it said before stands, and
    /// where it said nothing yet, nothing is kept off and the wallet refuses by itself.
    func testShouldKeepTheLastAnswerWhenAReadFails() async {
        let holds = ShieldedTransferHolds()
        await holds.read(walletId) { throw ReadFailed() }
        var hold = holds.hold(of: walletId)
        XCTAssertNil(hold.answer)
        XCTAssertEqual(hold.readFailure, "the store cannot list the records")
        XCTAssertFalse(hold.isOn, "not read is not held: the wallet refuses by itself")

        await holds.read(walletId) { self.held }
        XCTAssertNil(holds.hold(of: walletId).readFailure)
        await holds.read(walletId) { throw ReadFailed() }
        hold = holds.hold(of: walletId)
        XCTAssertEqual(hold.answer, held)
        XCTAssertTrue(hold.isOn)
        XCTAssertNotNil(hold.readFailure)
    }

    /// A read asked before a release can return after the one asked behind it.
    func testShouldNotReplaceAnAnswerByOneThatWasAskedEarlier() async {
        let holds = ShieldedTransferHolds()
        await holds.read(walletId) {
            await holds.read(self.walletId) { self.nothing }
            return self.held
        }
        XCTAssertEqual(holds.hold(of: walletId).answer, nothing)
    }

    // MARK: - What the rows say

    func testShouldNameATransferByWhatTheWalletCanReadOfIt() {
        let address = DashAddress.encodeOrchard(rawBytes: recipient, network: network) ?? ""
        XCTAssertFalse(address.isEmpty)
        XCTAssertEqual(transfer.title(network: network), "\(formatCreditsAsDash(200_000_000)) to \(address)")
        XCTAssertTrue(transfer.details.hasPrefix("Started "), transfer.details)
        XCTAssertTrue(transfer.details.hasSuffix("Fee \(formatCreditsAsDash(150_000_000))."), transfer.details)
        // A payment into the pool for an own address is never refused, as after a move of
        // a private balance, which pays the wallet itself
        XCTAssertTrue(
            transfer.refusals.hasSuffix("for the same recipient, unless that is this wallet itself."),
            transfer.refusals)

        // After its wallet was removed and added again, before the paying account is bound
        let bare = UnresolvedShieldedTransfer(
            accountIndex: 0, activityId: Data(repeating: 7, count: 32), recipient: nil, amount: nil, fee: nil,
            startedAtMs: nil, rebroadcasts: 2)
        XCTAssertEqual(
            bare.title(network: network), "An amount the wallet cannot read to a recipient the wallet cannot read")
        // `rebroadcasts` is not a number of sendings, so the row names none
        for rebroadcasts in [1, 2, 12] as [UInt32] {
            let sentAgain = UnresolvedShieldedTransfer(
                accountIndex: 0, activityId: Data(repeating: 7, count: 32), recipient: nil, amount: nil,
                fee: nil, startedAtMs: nil, rebroadcasts: rebroadcasts)
            // The claim is saved before the sending, so it says no more than an attempt
            XCTAssertEqual(sentAgain.details, "A shielded sync has tried to send it again.")
        }
        XCTAssertFalse(transfer.details.contains("send it again"), "none was claimed yet")
        XCTAssertTrue(bare.refusals.hasSuffix("for anyone but itself."), "it counts as paying anyone")
    }

    // MARK: - The file an earlier version of the app left

    private func leaveFile(of walletId: Data, _ contents: String = "{") throws {
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        try Data(contents.utf8).write(to: folder.appending(path: walletId.toHexString()))
    }

    private func hasFile(of walletId: Data) -> Bool {
        FileManager.default.fileExists(atPath: folder.appending(path: walletId.toHexString()).path)
    }

    /// The app as it is after a start: it knows what is in the folder alone.
    private func started() -> ShieldedTransferHolds {
        ShieldedTransferHolds(earlier: EarlierShieldedTransferFiles(folder: folder))
    }

    private func isOn(_ holds: ShieldedTransferHolds) -> Bool { holds.hold(of: walletId).isOn }

    /// The update must not lose the hold: the file holds, whatever it says, until the
    /// wallet has spoken. A read that fails is not an answer.
    func testShouldHoldByAFileOfTheEarlierVersionUntilTheWalletWasRead() async throws {
        for contents in ["{\"credits\":1}", "{", ""] {
            try leaveFile(of: walletId, contents)
            let holds = started()
            XCTAssertTrue(holds.hold(of: walletId).isHeldByEarlierVersion)
            XCTAssertTrue(isOn(holds))
            XCTAssertFalse(holds.hold(of: otherWallet).isOn, "only the wallet of the file")
            XCTAssertTrue(isOn(started()), "after a restart too")

            await holds.read(walletId) { throw ReadFailed() }
            XCTAssertTrue(holds.hold(of: walletId).isHeldByEarlierVersion, "a read that failed says nothing")
            XCTAssertNotNil(holds.hold(of: walletId).readFailure, "the screen says why it still holds")
            XCTAssertTrue(isOn(holds))
            XCTAssertTrue(hasFile(of: walletId))
            XCTAssertTrue(isOn(started()), "nor does a restart end it")

            await holds.read(walletId) { self.nothing }
            XCTAssertFalse(isOn(holds))
            XCTAssertFalse(hasFile(of: walletId))
        }
    }

    /// The wallet reports no open transfer: the hold of the earlier version ends, with
    /// nothing tapped, and the file goes for good. The wallet holds whatever is still
    /// open, and reports nothing for what is settled.
    ///
    /// Known gap: a wallet that was deleted and added again on a build from before the
    /// wallet kept the hold has no record in the wallet, as that build removed it with the
    /// wallet. The wallet reports nothing for it too, so its hold ends with the update.
    func testShouldEndTheHoldOfAnEarlierVersionWhenTheWalletListsNothing() async throws {
        try leaveFile(of: walletId)
        let holds = started()
        XCTAssertTrue(isOn(holds))

        await holds.read(walletId) { self.nothing }
        let hold = holds.hold(of: walletId)
        XCTAssertFalse(hold.isHeldByEarlierVersion)
        XCTAssertEqual(hold.answer, nothing)
        XCTAssertNil(hold.readFailure)
        XCTAssertFalse(hold.isOn)
        XCTAssertFalse(hasFile(of: walletId))
        XCTAssertFalse(isOn(started()), "also after a restart")

        // A read that fails later brings nothing back
        await holds.read(walletId) { throw ReadFailed() }
        XCTAssertFalse(isOn(holds))
    }

    /// The wallet holds what is still open, so the file goes, and what ends the hold
    /// from then on is the wallet's.
    func testShouldLeaveTheHoldToTheWalletOnceItReportsTheTransfer() async throws {
        for reported in [held, unreadable] {
            try leaveFile(of: walletId)
            let holds = started()
            await holds.read(walletId) { reported }
            let hold = holds.hold(of: walletId)
            XCTAssertFalse(hold.isHeldByEarlierVersion)
            XCTAssertEqual(hold.answer, reported)
            XCTAssertTrue(isOn(holds))
            XCTAssertFalse(hasFile(of: walletId))

            await holds.read(walletId) { self.nothing }
            XCTAssertFalse(isOn(holds), "a sync settled it")
        }
    }

    func testShouldKeepTheFileOfAWalletThatWasNotRead() async throws {
        try leaveFile(of: walletId)
        try leaveFile(of: otherWallet)
        let holds = started()
        await holds.read(walletId) { self.nothing }
        XCTAssertFalse(hasFile(of: walletId))
        XCTAssertTrue(hasFile(of: otherWallet))
        XCTAssertTrue(holds.hold(of: otherWallet).isHeldByEarlierVersion)
    }

    /// As in the earlier version: the wallet has spoken, so the file holds nothing more
    /// in this run. After a restart it holds until the wallet was read again.
    func testShouldNotHoldByAFileThatCouldNotBeRemoved() async throws {
        for reported in [nothing, held] {
            try leaveFile(of: walletId)
            try FileManager.default.setAttributes([.posixPermissions: 0o500], ofItemAtPath: folder.path)
            let holds = started()
            await holds.read(walletId) { reported }
            XCTAssertTrue(hasFile(of: walletId), "the removal failed")
            XCTAssertFalse(holds.hold(of: walletId).isHeldByEarlierVersion)
            XCTAssertEqual(isOn(holds), reported == held, "what the wallet reports, and no more")

            let restarted = started()
            XCTAssertTrue(restarted.hold(of: walletId).isHeldByEarlierVersion, "after a restart")
            try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: folder.path)
            await restarted.read(walletId) { self.nothing }
            XCTAssertFalse(isOn(restarted))
            XCTAssertFalse(hasFile(of: walletId))
        }
    }

    /// Not known is not none: where the device cannot say whether the file is there, the
    /// wallet is held as by one, until a read of the wallet succeeds.
    func testShouldHoldWhereTheFolderCannotBeLookedInto() async throws {
        try leaveFile(of: walletId)
        try FileManager.default.setAttributes([.posixPermissions: 0o000], ofItemAtPath: folder.path)
        let holds = started()
        XCTAssertTrue(holds.hold(of: walletId).isHeldByEarlierVersion)
        XCTAssertTrue(holds.hold(of: otherWallet).isHeldByEarlierVersion, "it may have one too")
        await holds.read(walletId) { throw ReadFailed() }
        XCTAssertTrue(isOn(holds))
        await holds.read(walletId) { self.nothing }
        XCTAssertFalse(isOn(holds))
        XCTAssertTrue(isOn(started()), "after a restart it holds until the wallet was read again")
    }

    func testShouldHoldNothingWhereNoEarlierVersionRan() {
        XCTAssertFalse(started().hold(of: walletId).isHeldByEarlierVersion, "no folder")
        XCTAssertFalse(ShieldedTransferHolds().hold(of: walletId).isOn)
        XCTAssertEqual(
            EarlierShieldedTransferFiles.folder.lastPathComponent, "ShieldedTransfers",
            "where the earlier version wrote")
    }
}
