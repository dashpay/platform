import Foundation
import SwiftDashSDK

/// The token a transition form's picker chose, written `contractId:position`.
/// A contract can hold several tokens, so both parts name it: the form scales
/// the amount by this token's decimals and sends the operation for its position.
struct TokenSelection: Equatable {
    let contractId: String
    let position: UInt16

    init?(_ text: String) {
        let parts = text.split(separator: ":", omittingEmptySubsequences: false)
        guard parts.count == 2, !parts[0].isEmpty, let position = UInt16(parts[1]) else { return nil }
        self.contractId = String(parts[0])
        self.position = position
    }

    /// `text` in the smallest unit of this token, by the decimals it is stored
    /// with; `nil` when it is not an amount or the token is not in `tokens`.
    func amount(_ text: String, in tokens: [PersistentToken]) -> UInt64? {
        tokens
            .first { $0.contractIdBase58 == contractId && $0.position == Int(position) }
            .flatMap { parseTokenAmount(text, decimals: $0.decimals) }
    }
}
