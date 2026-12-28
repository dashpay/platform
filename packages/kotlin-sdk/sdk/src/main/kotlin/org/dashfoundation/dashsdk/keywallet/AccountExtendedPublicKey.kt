package org.dashfoundation.dashsdk.keywallet

import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.WalletUtilitiesNative

/**
 * An account's extended public key as text. Port of Swift
 * `PlatformWalletManager.accountExtendedPubKeyString(bytes:)`
 * (`PlatformWallet/PlatformWalletManager.swift`), over the same
 * `platform_wallet_account_xpub_to_string`.
 */
object AccountExtendedPublicKey {

    /**
     * The `xpub...` / `tpub...` text of the account's extended public key
     * [bytes] (an account row's `extendedPublicKeyBytes`), rendered by Rust.
     * Null for empty bytes or bytes Rust cannot read as an extended public
     * key, as the Swift SDK answers.
     */
    fun toText(bytes: ByteArray): String? {
        if (bytes.isEmpty()) return null
        Sdk.initialize()
        return try {
            mapNativeErrors { WalletUtilitiesNative.accountXpubToString(bytes) }
        } catch (_: DashSdkError) {
            null
        }
    }
}
