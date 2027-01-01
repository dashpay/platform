import Foundation
import SwiftDashSDK

/// The private key exchanges of the wallet's identities, as the screen shows
/// them: what the last read found, and the send that runs or ended. Not state of
/// a view: a send takes a minute and goes on when its screen is left, and one
/// tapped twice would be paid for twice. Nothing is kept after the app ends, as
/// Rust reads the exchanges again from the network.
@MainActor
final class PrivateKeyExchanges: ObservableObject {
    static let shared = PrivateKeyExchanges()

    enum Read: Equatable {
        case notRead
        case reading
        case read(KeyExchangeSyncResult)
        case failed(String)

        var text: String {
            switch self {
            case .notRead:
                return "Not read since the app was started. Read them to see them."
            case .reading:
                return "Reading. The first time can take a minute."
            case .failed(let reason):
                return "The key exchanges could not be read: \(reason)"
            case .read(let result):
                let found = "\(result.exchangesOpened) new, \(result.entriesRead) entries read."
                if result.wrappingKeyUnavailable {
                    return "\(found) Some were left because this device's secure storage is locked. Unlock it and "
                        + "read again."
                }
                switch result.disposition {
                case .complete: return "\(found) Everything was read."
                case .readAgain: return "\(found) Some are left. Read again to get them."
                case .blocked: return "\(found) Some are left that cannot be read right now. Try again later."
                }
            }
        }
    }

    /// How a send ended.
    enum Ending: Equatable {
        /// Paid for, and read back from the network.
        case proved
        /// Paid for, and not read back yet.
        case notReadBack
        case failed(PaymentFailure)

        var title: String {
            switch self {
            case .proved: return "Key exchange sent"
            case .notReadBack: return "Paid for, not seen yet"
            case .failed(let failure): return failure.title
            }
        }

        var text: String {
            switch self {
            case .proved:
                return "The other identity finds it when it reads its key exchanges."
            case .notReadBack:
                return "The key exchange was paid for and could not be read back yet. Do not send it again. Read "
                    + "the key exchanges: it is listed once it is found."
            case .failed(let failure):
                return failure.message
            }
        }

        /// Whether another one to the same identity could be paid twice.
        var holdsRecipient: Bool {
            switch self {
            case .proved: return false
            case .notReadBack: return true
            case .failed(let failure): return failure.holdsSlot
            }
        }
    }

    struct Send: Equatable {
        let recipientId: Data
        /// Nil while it runs.
        var ending: Ending?
    }

    struct State {
        var read: Read = .notRead
        /// Newest first, as the wallet lists them.
        var exchanges: [KeyExchange] = []
        /// The last send.
        var send: Send?
        /// The sends that hold their recipient, by recipient.
        fileprivate(set) var held: [Data: Ending] = [:]

        var isSending: Bool { send.map { $0.ending == nil } ?? false }

        func maySend(to recipientId: Data) -> Bool { !isSending && held[recipientId] == nil }
    }

    @Published private var states: [Data: State] = [:]

    func state(of identityId: Data) -> State { states[identityId] ?? State() }

    /// Shows what the wallet holds now. It asks no network.
    func list(_ identityId: Data, _ list: () throws -> [KeyExchange]) {
        do {
            let exchanges = try list()
            var state = state(of: identityId)
            state.exchanges = exchanges
            // One that is listed arrived, and the wallet refuses another to it
            for exchange in exchanges where exchange.initiatedByOwner {
                state.held[exchange.counterpartyId] = nil
            }
            states[identityId] = state
        } catch {
            states[identityId, default: State()].read = .failed(PlatformRefusalText.describe(error))
        }
    }

    /// Reads them from the network, then shows what the wallet holds.
    func read(
        _ identityId: Data, sync: @MainActor () async throws -> KeyExchangeSyncResult,
        list: @MainActor () throws -> [KeyExchange]
    ) async {
        guard state(of: identityId).read != .reading else { return }
        states[identityId, default: State()].read = .reading
        do {
            let result = try await sync()
            states[identityId, default: State()].read = .read(result)
        } catch {
            states[identityId, default: State()].read = .failed(PlatformRefusalText.describe(error))
            return
        }
        self.list(identityId, list)
    }

    /// Sends one, once, and shows what the wallet holds after it.
    func send(
        from identityId: Data, to recipientId: Data,
        _ call: @MainActor () async throws -> KeyExchangeSendResult, list: @MainActor () throws -> [KeyExchange]
    ) async {
        guard state(of: identityId).maySend(to: recipientId) else { return }
        states[identityId, default: State()].send = Send(recipientId: recipientId)
        let ending: Ending
        do {
            ending = try await call().proved ? .proved : .notReadBack
        } catch {
            ending = .failed(PaymentFailure(error))
        }
        states[identityId, default: State()].send = Send(recipientId: recipientId, ending: ending)
        states[identityId, default: State()].held[recipientId] = ending.holdsRecipient ? ending : nil
        if case .failed = ending { return }
        self.list(identityId, list)
    }

    /// The user checked the payment that may have gone through.
    func release(from identityId: Data, to recipientId: Data) {
        guard case .failed(let failure)? = states[identityId]?.held[recipientId],
              failure.releasableAfterReconciliation else { return }
        states[identityId]?.held[recipientId] = nil
        if states[identityId]?.send?.recipientId == recipientId { states[identityId]?.send = nil }
    }
}
