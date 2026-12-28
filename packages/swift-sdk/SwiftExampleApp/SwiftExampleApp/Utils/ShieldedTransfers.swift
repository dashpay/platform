import Combine
import Foundation
import SwiftDashSDK

/// A shielded transfer as it is kept until its outcome is known: the user has to
/// find it in the history before they release it.
struct ShieldedTransferRecord: Codable, Equatable {
    /// How a transfer ended that may have gone through.
    struct Outcome: Codable, Equatable {
        let detail: String
        /// Whether the wallet gave the failure a class (`PaymentFailure.Recovery`).
        let isClassified: Bool
        let isPlatformRefusal: Bool
    }

    let credits: UInt64
    /// The contact's name, else the address.
    let recipient: String
    let address: String
    let startedAt: Date
    /// Nil while it runs, and for good where the app was ended meanwhile.
    var outcome: Outcome?

    var title: String { "\(formatCreditsAsDash(credits)) to \(recipient)" }

    var details: String {
        "Started \(AppDate.formatted(startedAt))." + (recipient == address ? "" : " Address: \(address)")
    }

    /// What a form says of it, the same after a restart.
    var failure: PaymentFailure {
        guard let outcome else {
            return PaymentFailure(payment: nil, detail: "The app was ended while this transfer was being sent.")
        }
        return PaymentFailure(
            payment: outcome.isClassified
                ? PlatformPaymentClass(
                    delivery: .maybeSent, isRetryable: false, isPlatformRefusal: outcome.isPlatformRefusal) : nil,
            detail: outcome.detail)
    }
}

/// The transfer was not started: it could not be kept, so nothing would hold a
/// second one.
struct ShieldedTransferNotRecorded: LocalizedError {
    var errorDescription: String? {
        "This transfer could not be recorded on this device, so nothing was sent. Try again."
    }
}

/// Each wallet's shielded transfer that runs, or that may have gone through.
///
/// Not state of the Send form: after an uncertain transfer the user closes the
/// form to check it, and the wallet does not refuse a second transfer to the
/// same address. So no form of that wallet offers one, whichever screen opened
/// it, until the user releases the first (`ReleasePaymentHoldButton`). Nothing
/// else ends that: no sync, no balance and no restart of the app.
///
/// The app keeps the record itself. The wallet's own (`PersistentShieldedActivity`)
/// settles by a sync, and so would end the hold without the user.
///
/// The wallet's id alone says whose transfer it is. It names one wallet of one network:
/// the network is part of it, and of an older id without one the store has one row too.
@MainActor
final class ShieldedTransfers: ObservableObject {
    static let shared = ShieldedTransfers(
        directory: URL.applicationSupportDirectory.appending(path: "ShieldedTransfers", directoryHint: .isDirectory))

    private enum State {
        /// The id tells the transfer from one that began after its wallet was deleted and
        /// added again.
        case running(UUID)
        /// The failure holds its slot (`PaymentFailure.holdsSlot`). No record where it
        /// could not be read.
        case held(PaymentFailure, ShieldedTransferRecord?)
    }

    @Published private var states: [Data: State] = [:]

    /// Where the record of each wallet's transfer is kept, one file for each. It is
    /// there from before the wallet is called until the transfer is known to be over,
    /// or released. Nil keeps none, for a test of one run of the app.
    private let directory: URL?

    /// The wallets whose transfer is over or released, and whose file could not be
    /// removed: it holds nothing any more, and the next transfer writes over it.
    private var leftOver: Set<Data> = []

    init(directory: URL? = nil) {
        self.directory = directory
        guard let directory else { return }
        let names = (try? FileManager.default.contentsOfDirectory(atPath: directory.path)) ?? []
        for walletId in names.compactMap(Data.init(hexString:)) {
            states[walletId] = Self.held(by: directory.appending(path: walletId.toHexString()))
        }
    }

    func recordURL(of walletId: Data) -> URL? { directory?.appending(path: walletId.toHexString()) }

    /// The state a file left by an earlier run stands for. One that cannot be read
    /// holds too: it was written for a transfer.
    private static func held(by file: URL) -> State {
        guard let data = try? Data(contentsOf: file),
              let record = try? JSONDecoder().decode(ShieldedTransferRecord.self, from: data)
        else {
            return .held(
                PaymentFailure(
                    payment: nil,
                    detail: "The record of an earlier shielded transfer cannot be read. Check every recent one."),
                nil)
        }
        return .held(record.failure, record)
    }

    private func keep(_ record: ShieldedTransferRecord, of walletId: Data) throws {
        guard let directory, let file = recordURL(of: walletId) else { return }
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try JSONEncoder().encode(record).write(to: file, options: .atomic)
        leftOver.remove(walletId)
    }

    /// Drops what is known of the wallet's transfer: it is over, released, or the wallet
    /// was deleted. Throws where the file stays. That holds nothing in this run of the
    /// app, and after a restart it costs the user one more release.
    func forget(_ walletId: Data) throws {
        states[walletId] = nil
        guard let file = recordURL(of: walletId), FileManager.default.fileExists(atPath: file.path) else { return }
        do {
            try FileManager.default.removeItem(at: file)
        } catch {
            leftOver.insert(walletId)
            throw error
        }
    }

    func isRunning(_ walletId: Data) -> Bool {
        if case .running? = states[walletId] { return true }
        return false
    }

    private func isRunning(_ walletId: Data, as id: UUID) -> Bool {
        if case .running(let running)? = states[walletId] { return running == id }
        return false
    }

    /// Why no other transfer may start, once one ended uncertain.
    func failure(of walletId: Data) -> PaymentFailure? {
        if case .held(let failure, _)? = states[walletId] { return failure }
        return nil
    }

    /// The transfer that ended uncertain, nil also where its record cannot be read.
    func heldTransfer(of walletId: Data) -> ShieldedTransferRecord? {
        if case .held(_, let record)? = states[walletId] { return record }
        return nil
    }

    func permitsTransfer(from walletId: Data) -> Bool { states[walletId] == nil }

    /// Runs `transfer`, described by `record`, as the only one of `walletId`. Returns
    /// false, without running it, while another one runs or may have gone through.
    /// Throws `ShieldedTransferNotRecorded`, without running it, where the record
    /// cannot be kept. Nothing is kept of it where the wallet is deleted meanwhile.
    func run(
        _ record: ShieldedTransferRecord, from walletId: Data, _ transfer: () async throws -> Void
    ) async throws -> Bool {
        guard permitsTransfer(from: walletId) else { return false }
        if !leftOver.contains(walletId), let file = recordURL(of: walletId),
           FileManager.default.fileExists(atPath: file.path) {
            // Of an earlier run, which could not be listed then
            states[walletId] = Self.held(by: file)
            return false
        }
        do {
            // Before the wallet is called: the app can be ended at any moment after that
            try keep(record, of: walletId)
        } catch {
            throw ShieldedTransferNotRecorded()
        }
        let id = UUID()
        states[walletId] = .running(id)
        do {
            try await transfer()
        } catch {
            guard isRunning(walletId, as: id) else { throw error }
            guard let failure = PaymentFailure.ofPayment(error), failure.holdsSlot else {
                try? forget(walletId)
                throw error
            }
            var record = record
            record.outcome = .init(
                detail: failure.detail, isClassified: failure.recovery != .unconfirmed,
                isPlatformRefusal: failure.platformRefusal)
            // The record from before the call holds the wallet too, should this fail
            try? keep(record, of: walletId)
            states[walletId] = .held(failure, record)
            throw error
        }
        if isRunning(walletId, as: id) { try? forget(walletId) }
        return true
    }

    /// The user checked the transfer that may have gone through.
    func release(_ walletId: Data) {
        guard failure(of: walletId) != nil else { return }
        try? forget(walletId)
    }
}
