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
