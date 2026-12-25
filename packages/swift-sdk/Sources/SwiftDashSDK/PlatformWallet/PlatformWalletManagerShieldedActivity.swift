import DashSDKFFI
import Foundation

extension PlatformWalletManager {
    /// The text a shielded note memo carries, for display, or `nil` when it
    /// carries none. Rust owns the rule
    /// (`platform_wallet::wallet::shielded::shielded_memo_text`): a text
    /// memo's text, or a payment reference that is text once its zero
    /// padding is removed. `nil` for no memo, an empty text, a memo that is
    /// not text (a payment reference that is a hash, or a kind this version
    /// does not read), bytes that are not one 36-byte memo, and a text with
    /// a NUL character in it. Show the memo's bytes in hexadecimal then. Do
    /// not parse the memo on the host.
    ///
    /// A pure read: no wallet, no network, and it does not wait.
    ///
    /// - Parameter memo: the memo bytes a shielded activity row stores
    ///   (`PersistentShieldedActivity.memo`), passed as stored; empty when
    ///   the row has none.
    nonisolated public static func shieldedMemoText(_ memo: Data) -> String? {
        var out: UnsafeMutablePointer<CChar>?
        let result = memo.withUnsafeBytes { raw in
            platform_wallet_shielded_memo_text(
                raw.baseAddress?.assumingMemoryBound(to: UInt8.self),
                UInt(raw.count),
                &out
            )
        }
        // The call fails only for a null output or a null non-empty buffer,
        // neither of which this passes; it then writes no text.
        guard (try? result.check()) != nil, let out else { return nil }
        defer { platform_wallet_string_free(out) }
        return String(cString: out)
    }
}
