import Foundation

/// The address a shielded identity creation names for its value should the
/// creation fail (`sendToAddressOnCreationFailure`), read off Rust's answer
/// to `p2pqkhReceiveAddress` (`OwnFundingRecipient`). Rust decides the
/// address type; this copies the bytes of the one it named.
enum ShieldedCreationFallbackAddress: Equatable {
    /// `PlatformAddress` storage bytes to hand to the SDK.
    case use(Data)
    /// No address: nothing is sent, and this is why.
    case refuse(String)

    static let noClassicalAddress = "No Platform Payment address is available on this wallet to use as "
        + "the required shielded creation-failure fallback. Generate one first."

    /// - Parameters:
    ///   - recipient: Rust's answer for the wallet.
    ///   - postQuantumBytes: the storage bytes of the address Rust offered.
    ///   - classicalBytes: storage bytes of one of the wallet's P2PKH
    ///     addresses, `nil` when it has none. Used only when Rust said the
    ///     network has no post-quantum addresses.
    static func decide<Address>(
        recipient: OwnFundingRecipient<Address>,
        postQuantumBytes: (Address) -> Data,
        classicalBytes: Data?
    ) -> ShieldedCreationFallbackAddress {
        switch recipient {
        case .postQuantum(let address):
            return .use(postQuantumBytes(address))
        case .classical:
            guard let classicalBytes else { return .refuse(noClassicalAddress) }
            return .use(classicalBytes)
        case .unavailable(let message, let canDerive):
            var text = "No fallback address for a failed creation, so nothing was sent: \(message)"
            if canDerive {
                text += " Derive the wallet's post-quantum addresses first "
                    + "(Wallet → Platform Balance → Post-Quantum Addresses)."
            }
            return .refuse(text)
        case .asking:
            return .refuse("The fallback address for a failed creation is not known yet, so nothing was sent.")
        }
    }
}
