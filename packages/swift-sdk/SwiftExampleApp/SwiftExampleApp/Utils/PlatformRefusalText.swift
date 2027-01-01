import Foundation
import SwiftDashSDK

/// Plain wording for the refusals the wallet and Platform make from protocol
/// version 16 on, for every screen that shows a failed operation.
///
/// Rust decides each refusal and classes it; this type only words it. It
/// reads the error's case, or the consensus code Platform refused with, and
/// the error's payment class for whether anything was sent. An error it has
/// no wording for keeps the SDK's own description.
///
/// Every text for an error Platform refused with a consensus code ends with
/// that code, whatever the payment class is: the code names the rule, and
/// says nothing about whether the request was sent.
///
/// An error Rust marked as Platform's refusal (`isPlatformRefusal`) is a
/// `.maybeSent` one, and it keeps every hold that goes with that class. Its
/// texts start with `platformRefusalNote` instead of saying it may have gone
/// through.
enum PlatformRefusalText {
    /// Consensus codes of the refusals worded here, as rs-dpp numbers them.
    /// They name a refusal Platform (or the wallet, before signing) already
    /// made; nothing is decided from them.
    enum ConsensusCode {
        /// A document type that takes no new documents.
        static let documentCreationNotAllowed: UInt32 = 10416
        /// A classical key that may no longer be added: a type other than
        /// ECDSA secp256k1 and P-384, a P-384 key at MASTER, or one above
        /// MEDIUM without an expiry.
        static let classicalIdentityPublicKeyNotAllowed: UInt32 = 10541
        /// A temporary classical key with no total budget, or one too high.
        static let temporaryIdentityPublicKeyBudget: UInt32 = 10542
        /// A payment to a Platform address type the network stopped crediting.
        static let deprecatedPlatformAddressType: UInt32 = 10830
        /// A temporary classical key that would last too long.
        static let temporaryIdentityPublicKeyLimitExceeded: UInt32 = 40223
    }

    /// The refusals worded here.
    enum Refusal: Equatable {
        /// The Platform fee would be above the one that was shown (FFI 116).
        case feeAboveLimit(feeCredits: UInt64, maxFeeCredits: UInt64)
        /// The network refuses the keys of a new identity (FFI 117).
        case newIdentityKeys
        /// The document type takes no new documents (FFI 118, or 10416).
        case documentTypeClosed
        /// The network refuses a key an identity update adds (FFI 119).
        case identityKeysUpdate(reason: String)
        /// A new identity no longer registers the classical DashPay pair.
        case classicalDashPayKeys
        /// A classical key that may no longer be added (10541).
        case classicalKeyNotAllowed
        /// A temporary key's expiry or budget is out of bounds (10542, 40223).
        case temporaryKeyOutOfBounds
        /// The recipient address is of a type no longer credited (10830).
        case platformAddressTypeRetired
        /// This build has no tables for the network's protocol version.
        case networkVersionUnsupported
        /// Other shielded notes are held by an unsettled payment (FFI 130).
        case shieldedBalanceHeld
        /// An earlier shielded transfer holds the wallet (FFI 133).
        case shieldedTransferUnsettled
        /// No spendable shielded notes to pay for a key exchange (FFI 120).
        case keyExchangeNoShieldedFunds
        /// The shielded balance is not scanned yet (FFI 121).
        case keyExchangeShieldedBalanceNotKnown
        /// The identity has no key that signs a key exchange (FFI 122).
        case keyExchangeSigningKeyMissing
        /// The contact has no key to write an exchange to (FFI 123).
        case keyExchangeRecipientUnavailable
        /// What the wallet read to decide it was not settled (FFI 126).
        case keyExchangeReadNotSettled(canRetry: Bool)
        /// The network turned the exchange's signature type off (FFI 127).
        case keyExchangeSigningTurnedOff
        /// No further request to the contact can be sent (FFI 128).
        case keyExchangeRequestsUsedUp
    }

    /// The refusal `error` stands for, `nil` when it is none of them.
    static func refusal(of error: Error) -> Refusal? {
        if let wallet = error as? PlatformWalletError {
            switch wallet {
            case .addressFeeAboveLimit(let feeCredits, let maxFeeCredits, _):
                return .feeAboveLimit(feeCredits: feeCredits, maxFeeCredits: maxFeeCredits)
            case .newIdentityKeysRefused:
                return .newIdentityKeys
            case .documentTypeClosedToNewDocuments:
                return .documentTypeClosed
            case .identityKeysUpdateRefused(let reason, _):
                return .identityKeysUpdate(reason: reason)
            case .newIdentityClassicalDashPayKeys:
                return .classicalDashPayKeys
            case .networkProtocolVersionUnsupported:
                return .networkVersionUnsupported
            case .shieldedBalanceHeld:
                return .shieldedBalanceHeld
            case .shieldedTransferUnresolved:
                return .shieldedTransferUnsettled
            case .keyExchangeNoShieldedFunds:
                return .keyExchangeNoShieldedFunds
            case .keyExchangeShieldedBalanceNotKnown:
                return .keyExchangeShieldedBalanceNotKnown
            case .keyExchangeSigningKeyMissing:
                return .keyExchangeSigningKeyMissing
            case .keyExchangeRecipientUnavailable:
                return .keyExchangeRecipientUnavailable
            case .keyExchangeReadNotSettled(_, let payment):
                return .keyExchangeReadNotSettled(canRetry: payment?.isRetryable ?? false)
            case .keyExchangeSigningTurnedOff:
                return .keyExchangeSigningTurnedOff
            case .keyExchangeRequestsUsedUp:
                return .keyExchangeRequestsUsedUp
            default:
                break
            }
        }
        return consensusCode(of: error).flatMap(refusal(consensusCode:))
    }

    /// The refusal a consensus code names, `nil` for a code not worded here.
    static func refusal(consensusCode code: UInt32) -> Refusal? {
        switch code {
        case ConsensusCode.documentCreationNotAllowed:
            return .documentTypeClosed
        case ConsensusCode.classicalIdentityPublicKeyNotAllowed:
            return .classicalKeyNotAllowed
        case ConsensusCode.temporaryIdentityPublicKeyBudget,
             ConsensusCode.temporaryIdentityPublicKeyLimitExceeded:
            return .temporaryKeyOutOfBounds
        case ConsensusCode.deprecatedPlatformAddressType:
            return .platformAddressTypeRetired
        default:
            return nil
        }
    }

    /// The consensus code Platform refused with, when the error carries one.
    static func consensusCode(of error: Error) -> UInt32? {
        switch error {
        case let wallet as PlatformWalletError: return wallet.consensusError?.code
        case let sdk as SDKError: return sdk.consensusError?.code
        case let create as ShieldedIdentityCreateUnconfirmedError: return create.consensusError?.code
        default: return nil
        }
    }

    /// What the app shows for an error Rust marked as Platform's refusal,
    /// before its description and consensus code. It takes the place of the
    /// "may have gone through" text only: the error stays `.maybeSent`, and
    /// every hold, title and disabled control that follows that class stays
    /// (← Kotlin app `PLATFORM_REFUSAL_NOTE`).
    static let platformRefusalNote = "Platform refused this. Check before trying again."

    /// Whether Rust marked the error as Platform's refusal
    /// (`PlatformPaymentClass.isPlatformRefusal`): read from its class,
    /// never derived from its code or case.
    static func isPlatformRefusal(_ error: Error) -> Bool {
        PaymentFailure.paymentClass(of: error)?.isPlatformRefusal ?? false
    }

    /// `note`, a screen's own "may have gone through" text, or
    /// `platformRefusalNote` when Rust marked `error` as Platform's refusal.
    /// The hold that goes with `note` stays either way.
    static func maybeSentNote(_ note: String, for error: Error) -> String {
        isPlatformRefusal(error) ? platformRefusalNote : note
    }

    /// `maybeSentNote(_:for:)`, then the error's `detail(for:)` below it: the
    /// whole text of a screen whose submission may have gone through.
    static func maybeSentMessage(_ note: String, for error: Error) -> String {
        "\(maybeSentNote(note, for: error))\n\n\(detail(for: error))"
    }

    /// Whether Rust classed the error as one where nothing left the device.
    static func sentNothing(_ error: Error) -> Bool {
        if case .notSent? = PaymentFailure.paymentClass(of: error)?.delivery { return true }
        return false
    }

    /// The wording for `error`, `nil` when it is not a refusal worded here.
    /// Ends with "Nothing was sent." when Rust classed it so.
    static func message(for error: Error) -> String? {
        guard let refusal = refusal(of: error) else { return nil }
        return message(for: refusal, sentNothing: sentNothing(error))
    }

    /// The wording alone, for a screen that states what was sent itself
    /// (`PaymentFailure`, which also says when Platform refused it), or the
    /// error's own description. Ends with the consensus code when the error
    /// carries one.
    static func detail(for error: Error) -> String {
        withConsensusCode(of: error, refusal(of: error).map(sentence(for:)) ?? error.localizedDescription)
    }

    /// `message(for:)`, or the error's own description. Ends with the
    /// consensus code when the error carries one, and starts with
    /// `platformRefusalNote` when Rust marked it as Platform's refusal.
    static func describe(_ error: Error) -> String {
        withPlatformRefusal(
            of: error,
            withConsensusCode(of: error, message(for: error) ?? error.localizedDescription)
        )
    }

    /// The error's own description, never the wording, then the consensus
    /// code: for a write to any contract, where Platform's message names the
    /// document type and the rule that the wording leaves out. Starts with
    /// `platformRefusalNote` when Rust marked it as Platform's refusal.
    static func ownDescription(of error: Error) -> String {
        withPlatformRefusal(of: error, withConsensusCode(of: error, error.localizedDescription))
    }

    /// `instruction` (a screen's "outcome unknown" text), then Platform's
    /// message and code when the error carries a consensus error. Any other
    /// error leaves it as it is. An error Rust marked as Platform's refusal
    /// shows `ownDescription(of:)` alone, which starts with
    /// `platformRefusalNote`, instead of the instruction; the screen's hold
    /// stays.
    static func instruction(_ instruction: String, withRefusalOf error: Error) -> String {
        if isPlatformRefusal(error) { return ownDescription(of: error) }
        guard consensusCode(of: error) != nil else { return instruction }
        return "\(instruction)\n\n\(ownDescription(of: error))"
    }

    /// `text` after `platformRefusalNote` when Rust marked `error` as
    /// Platform's refusal, once.
    private static func withPlatformRefusal(of error: Error, _ text: String) -> String {
        guard isPlatformRefusal(error), !text.hasPrefix(platformRefusalNote) else { return text }
        return text.isEmpty ? platformRefusalNote : "\(platformRefusalNote)\n\(text)"
    }

    /// `text` with the consensus code as its last line, once.
    private static func withConsensusCode(of error: Error, _ text: String) -> String {
        guard let code = consensusCode(of: error) else { return text }
        let line = "\n\nConsensus error code: \(code)"
        return text.hasSuffix(line) ? text : text + line
    }

    static func message(for refusal: Refusal, sentNothing: Bool) -> String {
        let sentence = sentence(for: refusal)
        return sentNothing ? "\(sentence) Nothing was sent." : sentence
    }

    private static func sentence(for refusal: Refusal) -> String {
        switch refusal {
        case .feeAboveLimit(let feeCredits, let maxFeeCredits):
            return "The Platform fee is now up to \(KeyLimitsFormatting.dash(feeCredits)), above the "
                + "\(KeyLimitsFormatting.dash(maxFeeCredits)) that was shown. Review the new fee and confirm again."
        case .newIdentityKeys:
            return "The network does not accept the keys this build gives a new identity. Update the app, then try again."
        case .documentTypeClosed:
            return "The network no longer accepts this kind of request."
        case .identityKeysUpdate(let reason):
            return "The network would refuse a key this update adds, so the wallet did not sign it. \(reason)"
        case .classicalDashPayKeys:
            return "The network no longer registers the classical DashPay keys with a new identity. "
                + "Create the identity again without them."
        case .classicalKeyNotAllowed:
            return "The network no longer accepts this key. Choose a post-quantum key type or an ECDSA "
                + "secp256k1 key. An ECDSA P-384 key is taken for authentication only: at MEDIUM, or at "
                + "HIGH or CRITICAL with an expiry and a budget."
        case .temporaryKeyOutOfBounds:
            return "The network does not accept this expiry or spending limit for a temporary key."
        case .platformAddressTypeRetired:
            return "The network no longer accepts payments to this type of Platform address. "
                + "Use a post-quantum address instead."
        case .networkVersionUnsupported:
            return "The network runs a protocol version this build does not support. Update the app."
        case .shieldedBalanceHeld:
            return "Your free shielded funds do not cover this payment. Others are held by an earlier "
                + "payment that is not settled yet. Let the shielded sync settle it, then try again."
        case .shieldedTransferUnsettled:
            return "An earlier shielded transfer from this wallet is not settled. Until a shielded sync settles "
                + "it, or you release it, the wallet sends no other shielded transfer, and no payment into "
                + "the pool for the recipient of that transfer, unless that is this wallet itself. Where the "
                + "wallet cannot read that recipient, it sends none for anyone but itself."
        case .keyExchangeNoShieldedFunds:
            return "This wallet has no shielded funds to pay with. Shield some funds, then try again."
        case .keyExchangeShieldedBalanceNotKnown:
            return "This wallet's shielded balance has not been read yet. Let the shielded sync finish, "
                + "then try again."
        case .keyExchangeSigningKeyMissing:
            return DashPayKeysKind.keyExchange.addFirstMessage
        case .keyExchangeRecipientUnavailable:
            return "This contact cannot be reached through a key exchange yet: their identity has no key "
                + "for one. They have to add it first."
        case .keyExchangeReadNotSettled(let canRetry):
            return "The wallet could not finish checking its key exchanges with the network."
                + (canRetry ? " Try again in a moment." : "")
        case .keyExchangeSigningTurnedOff:
            return "The network has turned off the signatures key exchanges need, so no private request "
                + "can be sent through one."
        case .keyExchangeRequestsUsedUp:
            return "This identity has used up its private requests to this contact, so no more can be "
                + "sent. The contact stays as it is."
        }
    }
}
