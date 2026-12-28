import Foundation
import SwiftDashSDK

/// Whether **Disable Key** is offered for a key, as the wallet answers it
/// (`ManagedPlatformWallet.identityKeyDisableRefusal`). Nothing is decided
/// here, and the update itself checks again in Rust.
enum KeyDisableGate: Equatable {
    case allowed
    /// `reason` is Rust's text, shown to the user.
    case refused(reason: String)

    /// What the answer depends on, for a view to ask again when it changes.
    struct Inputs: Equatable {
        let keys: [IdentityPublicKey]
        let walletLoaded: Bool

        init(keys: [IdentityPublicKey], wallet: ManagedPlatformWallet?) {
            self.keys = keys.sorted { $0.id < $1.id }
            walletLoaded = wallet != nil
        }
    }

    static func ask(
        _ wallet: ManagedPlatformWallet?,
        identityId: Identifier,
        keyId: KeyID
    ) async -> KeyDisableGate {
        guard let wallet else {
            return .refused(reason: "Wallet not loaded; this identity's keys cannot sign here.")
        }
        return await ask { try await wallet.identityKeyDisableRefusal(identityId: identityId, keyId: keyId) }
    }

    /// The gate for the answer of `refusal`. A failure to answer does not
    /// allow the key.
    static func ask(_ refusal: () async throws -> String?) async -> KeyDisableGate {
        do {
            return try await refusal().map { .refused(reason: $0) } ?? .allowed
        } catch {
            return .refused(reason: error.localizedDescription)
        }
    }
}
