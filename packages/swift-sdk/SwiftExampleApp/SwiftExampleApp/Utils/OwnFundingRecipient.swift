import Foundation
import SwiftDashSDK

/// Which of the wallet's own Platform addresses a funding from Core credits,
/// as Rust answered when asked for the wallet's P2PQKH receive address
/// (`ManagedPlatformAddressWallet.p2pqkhReceiveAddress`).
///
/// Rust decides which address type the network credits. It offers a P2PQKH
/// address only where credits can arrive at one (from protocol version 16),
/// and refuses with its own error code where the network, or this SDK, does
/// not have the type. This reads that answer and decides nothing else.
///
/// `Address` is `ManagedPlatformAddressWallet.P2pqkhAddress` in the app; the
/// SDK alone builds one, so tests stand another type in for it.
enum OwnFundingRecipient<Address: Equatable>: Equatable {
    /// Rust has not answered yet.
    case asking
    /// Rust offers this address: fund it.
    case postQuantum(Address)
    /// Rust refused because the network does not have
    /// post-quantum addresses: fund one of the wallet's P2PKH addresses, as
    /// before protocol version 16.
    case classical
    /// Rust offered no address for another reason (`message`): the wallet
    /// holds no unused one, or the network could not be asked. `canDerive`
    /// when Rust says the wallet has addresses left to derive. No P2PKH
    /// address is used instead: nothing says the network would credit it.
    case unavailable(message: String, canDerive: Bool)

    /// - Parameters:
    ///   - offer: what `p2pqkhReceiveAddress` returned or threw.
    ///   - addressesToDerive: what `p2pqkhAddressesToDerive` returned, `nil`
    ///     when it was not asked or failed.
    static func resolved(
        offer: Result<Address, Error>,
        addressesToDerive: UInt64?
    ) -> OwnFundingRecipient {
        switch offer {
        case .success(let address):
            return .postQuantum(address)
        case .failure(let error):
            switch error as? PlatformWalletError {
            case .sdkPinnedBelowProtocolVersion?:
                // The SDK pin says nothing about which outputs the network credits.
                return .unavailable(message: error.localizedDescription, canDerive: false)
            case .protocolVersionNotActive?:
                return .classical
            default:
                break
            }
            return .unavailable(
                message: error.localizedDescription,
                canDerive: (addressesToDerive ?? 0) > 0
            )
        }
    }
}

extension OwnFundingRecipient {
    /// The same answer with the address in another form, such as its text.
    func map<Other: Equatable>(_ transform: (Address) -> Other) -> OwnFundingRecipient<Other> {
        switch self {
        case .asking: return .asking
        case .postQuantum(let address): return .postQuantum(transform(address))
        case .classical: return .classical
        case .unavailable(let message, let canDerive):
            return .unavailable(message: message, canDerive: canDerive)
        }
    }
}

/// What Receive → Platform shows for the wallet's own Platform address,
/// read from Rust's answer (`OwnFundingRecipient`) and the classical row the
/// wallet would receive at next.
///
/// Rust decides which type the network credits; this only lays the answer
/// out: the post-quantum address with the classical one marked as retired
/// under it, the classical one alone where Rust says the network has no
/// post-quantum addresses, and a notice with no address otherwise. A
/// classical address is never shown in place of a post-quantum one Rust
/// could not offer: nothing says the network would credit it.
enum PlatformReceiveAddress: Equatable {
    /// Rust has not answered yet.
    case asking
    /// Receive at this post-quantum address; `retired` is the classical
    /// address the network no longer credits, when the wallet has one.
    case postQuantum(address: String, retired: String?)
    /// Receive at this classical address.
    case classical(address: String)
    /// No address to receive at, and why.
    case unavailable(notice: String)

    static let noClassicalAddressNotice = "No Platform receive address available yet — create a wallet "
        + "after enabling Platform address persistence."

    static func resolved(
        recipient: OwnFundingRecipient<String>,
        classicalAddress: String?
    ) -> PlatformReceiveAddress {
        switch recipient {
        case .asking:
            return .asking
        case .postQuantum(let address):
            return .postQuantum(address: address, retired: classicalAddress)
        case .classical:
            return classicalAddress.map { .classical(address: $0) }
                ?? .unavailable(notice: noClassicalAddressNotice)
        case .unavailable(let message, _):
            return .unavailable(
                notice: "The wallet has no post-quantum Platform address to receive at: \(message)")
        }
    }

    /// The address to show and share, `nil` when there is none.
    var address: String? {
        switch self {
        case .postQuantum(let address, _), .classical(let address): return address
        case .asking, .unavailable: return nil
        }
    }

    /// The classical address to show as no longer credited.
    var retiredAddress: String? {
        if case .postQuantum(_, let retired) = self { return retired }
        return nil
    }

    /// The text shown in place of an address.
    var notice: String {
        switch self {
        case .unavailable(let notice): return notice
        case .asking, .postQuantum, .classical: return ""
        }
    }

    var isClassical: Bool {
        if case .classical = self { return true }
        return false
    }

    var isAsking: Bool { self == .asking }
}
