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

/// Whether a contact request of DashPay's older types, a reply included, gives the
/// contact a shielded address of the sender's to pay them at: the user's to say, for
/// each request. It is about this request alone. The contact's wallet drops an address
/// that an earlier request gave once it reads this one, but whoever kept that address can
/// still pay it, as anybody can pay one that the sender's profile publishes. A request
/// through a key exchange always gives one.
public enum ShieldedAddressChoice: Sendable, Equatable {
    /// Give one where the wallet can (`MissingShieldedAddress` says why it could not).
    case give
    /// The user does not want to be paid at one by this contact: leave it out.
    case leaveOut

    /// The C interface's `leave_out_shielded_address`.
    var leavesOut: Bool { self == .leaveOut }
}

/// How a send of one of DashPay's older contact requests ended
/// (`CONTACT_REQUEST_OUTCOME_*`), with the request the contact has.
public enum ContactRequestOutcome: Sendable {
    /// This call sent the request. `missingShieldedAddress` is why it carries no
    /// shielded address of the sender, nil where it carries one.
    case sent(ContactRequest, missingShieldedAddress: MissingShieldedAddress?)
    /// This request was sent before, and can be of another type than the one
    /// asked for. Nothing was published or paid.
    case alreadySent(ContactRequest)

    init(
        ffi outcome: UInt8, request: ContactRequest, missingAddress: MissingShieldedAddressFFI
    ) throws {
        switch outcome {
        case UInt8(CONTACT_REQUEST_OUTCOME_SENT):
            self = .sent(request, missingShieldedAddress: try MissingShieldedAddress(ffi: missingAddress))
        case UInt8(CONTACT_REQUEST_OUTCOME_ALREADY_SENT): self = .alreadySent(request)
        default:
            throw PlatformWalletError.deserialization(
                "Unknown contact request outcome \(outcome)")
        }
    }

    public var request: ContactRequest {
        switch self {
        case .sent(let request, _), .alreadySent(let request): return request
        }
    }

    /// Why the request this call sent carries no shielded address of the sender. Nil
    /// where it carries one, and where the call sent none.
    public var missingShieldedAddress: MissingShieldedAddress? {
        switch self {
        case .sent(_, let missing): return missing
        case .alreadySent: return nil
        }
    }
}

/// What an accept with a reply of DashPay's older types came to.
public struct AcceptedContactRequest: Sendable {
    /// The contact, with whom requests now went both ways.
    public let contact: EstablishedContact
    /// Why the reply this call sent carries no shielded address of the accepting
    /// identity. Nil where it carries one, and where the call sent no reply but
    /// found the one sent before.
    public let missingShieldedAddress: MissingShieldedAddress?

    /// Takes the contact of `handle` over before the reason is read, so that one
    /// that does not read releases it.
    init(handle: Handle, missingAddress: MissingShieldedAddressFFI) throws {
        contact = EstablishedContact(handle: handle)
        missingShieldedAddress = try MissingShieldedAddress(ffi: missingAddress)
    }
}

/// Why a contact request of DashPay's older types, a reply included, went out
/// without the sender's shielded address, so that the contact has none of theirs to
/// pay them at privately. The request was sent all the same. One through a key
/// exchange is never sent without the address.
public struct MissingShieldedAddress: Sendable, Equatable {
    /// `MISSING_SHIELDED_ADDRESS_*`.
    public enum Reason: Sendable, Equatable, CaseIterable {
        /// The network's contact requests do not carry one yet.
        case networkDoesNotCarryIt
        /// The native library was built without shielded support.
        case builtWithoutShielded
        /// The wallet's shielded side was not set up when the request was sent.
        /// Another request sent once it is can carry the address.
        case shieldedNotSetUp
        /// The wallet could not prove that the identity is its own. Finding the
        /// identity again helps where the wallet holds it at a wrong index, and then
        /// another request carries the address.
        case identityNotProved
        /// The identity moved to another index in the wallet while the address was derived. Another
        /// request carries it.
        case identityChanged
        /// The identity's index is past the ones that have a shielded account.
        case noShieldedAccount
        /// The user did not want the contact to get one
        /// (`ShieldedAddressChoice.leaveOut`).
        case notWanted
    }

    public let reason: Reason
    /// Whether there is nothing to tell the user, as that is so for every request this
    /// wallet sends, on this network and with this library, or is what they asked for.
    /// Rust decides.
    public let isExpected: Bool

    public init(reason: Reason, isExpected: Bool) {
        self.reason = reason
        self.isExpected = isExpected
    }

    /// Nil where there is nothing to say (`MISSING_SHIELDED_ADDRESS_NONE`).
    init?(ffi missing: MissingShieldedAddressFFI) throws {
        let reason: Reason
        switch missing.reason {
        case UInt8(MISSING_SHIELDED_ADDRESS_NONE): return nil
        case UInt8(MISSING_SHIELDED_ADDRESS_NETWORK_DOES_NOT_CARRY_IT): reason = .networkDoesNotCarryIt
        case UInt8(MISSING_SHIELDED_ADDRESS_BUILT_WITHOUT_SHIELDED): reason = .builtWithoutShielded
        case UInt8(MISSING_SHIELDED_ADDRESS_SHIELDED_NOT_SET_UP): reason = .shieldedNotSetUp
        case UInt8(MISSING_SHIELDED_ADDRESS_IDENTITY_NOT_PROVED): reason = .identityNotProved
        case UInt8(MISSING_SHIELDED_ADDRESS_IDENTITY_CHANGED): reason = .identityChanged
        case UInt8(MISSING_SHIELDED_ADDRESS_NO_SHIELDED_ACCOUNT): reason = .noShieldedAccount
        case UInt8(MISSING_SHIELDED_ADDRESS_NOT_WANTED): reason = .notWanted
        default:
            throw PlatformWalletError.deserialization(
                "Unknown reason \(missing.reason) for a missing shielded address")
        }
        self.init(reason: reason, isExpected: missing.is_expected)
    }
}
