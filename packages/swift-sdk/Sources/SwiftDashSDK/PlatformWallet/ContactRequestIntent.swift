import DashSDKFFI
import Foundation

/// Which contact request of DashPay's older types, public or private, is wanted:
/// the user's to say (`CONTACT_REQUEST_INTENT_*`).
public enum ContactRequestIntent: Sendable, Equatable {
    /// The first one to the contact. One already sent, of any type and from any
    /// device with this wallet's phrase, is the answer, and nothing is published
    /// or paid.
    case first
    /// Another one, after the one the wallet knows of: the repair for a contact
    /// whose payments do not arrive. It is published or paid again, so send it
    /// only on the user's explicit wish. It carries the same Core key as the one
    /// before it; only the shielded address in it is new. One sent meanwhile, by
    /// another device or by a call whose answer was lost, is the answer, and
    /// nothing is published or paid.
    case again

    var ffi: UInt8 {
        switch self {
        case .first: return UInt8(CONTACT_REQUEST_INTENT_FIRST)
        case .again: return UInt8(CONTACT_REQUEST_INTENT_AGAIN)
        }
    }
}

/// How a send of one of DashPay's older contact requests ended
/// (`CONTACT_REQUEST_OUTCOME_*`), with the request the contact has.
public enum ContactRequestOutcome: Sendable {
    /// This call sent the request.
    case sent(ContactRequest)
    /// This request was sent before, and can be of another type than the one
    /// asked for. Nothing was published or paid.
    case alreadySent(ContactRequest)

    init(ffi outcome: UInt8, request: ContactRequest) throws {
        switch outcome {
        case UInt8(CONTACT_REQUEST_OUTCOME_SENT): self = .sent(request)
        case UInt8(CONTACT_REQUEST_OUTCOME_ALREADY_SENT): self = .alreadySent(request)
        default:
            throw PlatformWalletError.deserialization(
                "Unknown contact request outcome \(outcome)")
        }
    }

    public var request: ContactRequest {
        switch self {
        case .sent(let request), .alreadySent(let request): return request
        }
    }
}
