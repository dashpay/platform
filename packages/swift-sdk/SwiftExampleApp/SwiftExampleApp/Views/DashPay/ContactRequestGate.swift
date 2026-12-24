import Foundation
import SwiftDashSDK

/// Whether the network still takes a version 1 DashPay contact request,
/// asked before a send or an accept signs anything.
///
/// Rust answers (`ManagedPlatformWallet.newIdentityTakesClassicalDashPayKeys()`),
/// at the protocol version the network proves at that moment: `false` where
/// the network has the key exchange contract (protocol version 16 on), where
/// DashPay closes the document types a version 1 request writes. This type
/// reads that answer for one action and words it; it holds no protocol
/// version and keeps no answer between actions.
enum ContactRequestGate {
    /// What the network answered for one action.
    enum Answer: Equatable {
        /// The network takes the request: go on to sign and send.
        case open
        /// The network no longer takes it: nothing is signed.
        case closed
        /// The network could not be asked: nothing is signed.
        case notChecked
    }

    /// Thrown in place of a send or an accept the gate stopped.
    enum Refusal: LocalizedError, Equatable {
        case closed
        case notChecked

        var errorDescription: String? {
            switch self {
            case .closed: return ContactRequestGate.closedNotice
            case .notChecked: return ContactRequestGate.notCheckedNotice
            }
        }
    }

    static let closedNotice = "Contact requests are not available on this network: from protocol "
        + "version 16 DashPay takes no new requests of this kind. Nothing was signed or sent. "
        + "Your existing contacts work as before."

    static let notCheckedNotice = "Couldn't check whether this network still takes contact "
        + "requests. Nothing was signed or sent. Check the connection and try again."

    /// Reads Rust's answer, or its failure to answer.
    static func answer(from read: Result<Bool, Error>) -> Answer {
        switch read {
        case .success(true): return .open
        case .success(false): return .closed
        case .failure: return .notChecked
        }
    }

    /// The refusal an answer stands for, `nil` when the action may go on.
    static func refusal(for answer: Answer) -> Refusal? {
        switch answer {
        case .open: return nil
        case .closed: return .closed
        case .notChecked: return .notChecked
        }
    }

    /// Asks the network now.
    static func ask(_ wallet: ManagedPlatformWallet) async -> Answer {
        do {
            return answer(from: .success(try await wallet.newIdentityTakesClassicalDashPayKeys()))
        } catch {
            return answer(from: .failure(error))
        }
    }

    /// Asks the network and throws the refusal when the action must not go
    /// on. Call it first in a send or an accept, before any signer is made.
    static func require(_ wallet: ManagedPlatformWallet) async throws {
        if let refusal = refusal(for: await ask(wallet)) { throw refusal }
    }
}
