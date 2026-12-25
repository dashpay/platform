import SwiftDashSDK

/// What the add-key form's key type picker offers and which type it selects.
/// The types, their order and what the network takes come from Rust
/// (`ManagedPlatformWallet.addableIdentityKeyTypes`); this type only presents
/// them.
enum KeyTypeChoice: Equatable {
    struct Option: Equatable {
        let keyType: KeyType
        let label: String
    }

    /// Rust has not answered yet.
    case loading
    /// The types Rust reports; the first is the one to preselect.
    case loaded([ManagedPlatformWallet.AddableKeyType])
    /// Rust could not tell, for the reason given. The `fallback` types are
    /// offered, and none is preselected: which one the network takes is not
    /// known.
    case failed(String, fallback: [KeyType])

    var options: [Option] {
        switch self {
        case .loading:
            return []
        case .loaded(let types):
            return types.map { type in
                Option(
                    keyType: type.keyType,
                    label: type.lasting ? type.keyType.name : "\(type.keyType.name) (temporary only)"
                )
            }
        case .failed(_, let fallback):
            return fallback.map { Option(keyType: $0, label: $0.name) }
        }
    }

    /// The selected type: the user's pick while it is offered, else the first
    /// type Rust reported.
    func selection(picked: KeyType?) -> KeyType? {
        if let picked, options.contains(where: { $0.keyType == picked }) {
            return picked
        }
        guard case .loaded(let types) = self else { return nil }
        return types.first?.keyType
    }
}
