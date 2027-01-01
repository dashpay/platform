import Foundation
import DashSDKFFI

extension ManagedPlatformWallet {
    /// Whether to clear an identity's main-name pick (`mainName`, `nil` for no
    /// pick) after
    /// ``giveUpDpnsName(ownerIdentityId:name:expectedDocumentId:method:signer:)``
    /// returned success for `givenUpName`.
    ///
    /// Rust owns the rule (`platform_wallet::give_up_clears_main_dpns_name`):
    /// `true` exactly when `mainName` names the same DPNS name as
    /// `givenUpName`, compared by normalized label (`"Alice"` and
    /// `"a11ce.dash"` are one name). A `nil` `mainName`, or one whose label is
    /// empty (`""`, `".dash"`), names nothing, so the answer is `false`.
    ///
    /// Pure: no wallet, no network, so reading it before a give-up (to say the
    /// name is the main name) is fine. Only clearing the pick waits for a
    /// confirmed give-up, never an error.
    ///
    /// - Returns: Whether the pick names the given-up name.
    /// - Throws: `PlatformWalletError.invalidParameter` when either name holds
    ///   a NUL character (C reads a string only up to its first NUL, so Rust
    ///   would compare a prefix); otherwise the error Rust reports.
    public static func giveUpClearsMainName(mainName: String?, givenUpName: String) throws -> Bool {
        try KeyDerivation.requireNoNUL(givenUpName, "givenUpName")
        if let mainName {
            try KeyDerivation.requireNoNUL(mainName, "mainName")
        }
        var clears = false
        let result = givenUpName.withCString { givenUpPtr in
            KeyDerivation.withOptionalCString(mainName) { mainPtr in
                platform_wallet_dpns_give_up_clears_main_name(mainPtr, givenUpPtr, &clears)
            }
        }
        try result.check()
        return clears
    }
}
