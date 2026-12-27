package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for revealing a core address's private key, and the BIP-44
 * account 0 reads behind the scanned reveal: mirrors
 * `rs-unified-sdk-jni/src/address_private_key.rs`, one export per
 * `platform-wallet-ffi` function.
 *
 * Internal: the public API is
 * [org.dashfoundation.dashsdk.wallet.PlatformWalletManager.coreAddressPrivateKey],
 * [org.dashfoundation.dashsdk.wallet.PlatformWalletManager.bip44AddressPrivateKey],
 * [org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.findBip44AddressPath] and
 * [org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.bip44AccountXpub].
 * Rust zeroes its copies of the key; the returned array is the caller's to zero.
 */
internal object AddressPrivateKeyNative {

    /**
     * The private key of [address], one of the wallet's tracked core addresses,
     * as `u8 hexLen ‖ hex ‖ u8 wifLen ‖ wif` (ASCII). Bridges
     * `platform_wallet_address_private_key` (Swift
     * `ManagedPlatformWallet.coreAddressPrivateKey(address:)`).
     *
     * @param walletHandle the native `PlatformWallet` handle.
     * @param resolverHandle the manager's `MnemonicResolverHandle`; Rust reads
     *   the mnemonic through it only when the wallet has no resident keys.
     * @throws DashSDKException with the platform-wallet error when the wallet
     *   does not track [address], holds no key for it, or the derive fails.
     */
    external fun revealCoreAddressPrivateKey(
        walletHandle: Long,
        resolverHandle: Long,
        address: String,
    ): ByteArray

    /**
     * The private key of [address] at the path [findBip44AddressPath] finds,
     * in the [revealCoreAddressPrivateKey] layout and with its key source.
     * Bridges `platform_wallet_bip44_address_private_key` (Swift
     * `ManagedPlatformWallet.bip44AddressPrivateKey(address:storage:)`, in
     * `SwiftDashSDK/PlatformWallet/ManagedPlatformWallet.swift`).
     *
     * @throws DashSDKException with the platform-wallet error when the scan
     *   does not reach [address], the wallet has no BIP-44 account 0, or the
     *   derive fails.
     */
    external fun revealBip44AddressPrivateKey(
        walletHandle: Long,
        resolverHandle: Long,
        address: String,
    ): ByteArray

    /**
     * The derivation path of [address] within the BIP-44 account 0 scan, such
     * as `m/44'/5'/0'/0/7`, or null when the scan does not reach it. Bridges
     * `platform_wallet_find_bip44_address_path` (Swift
     * `ManagedPlatformWallet.findBIP44AddressPath(address:)`, in
     * `SwiftDashSDK/PlatformWallet/ManagedPlatformWallet.swift`).
     *
     * @throws DashSDKException with the platform-wallet error when [address]
     *   is not valid on the wallet's network or the wallet has no BIP-44
     *   account 0.
     */
    external fun findBip44AddressPath(walletHandle: Long, address: String): String?

    /**
     * The `xpub…` / `tpub…` of BIP-44 account 0. Bridges
     * `platform_wallet_bip44_account_xpub` (Swift
     * `ManagedPlatformWallet.bip44AccountXpub()`, in
     * `SwiftDashSDK/PlatformWallet/ManagedPlatformWallet.swift`).
     *
     * @throws DashSDKException with the platform-wallet error when the wallet
     *   has no BIP-44 account 0.
     */
    external fun bip44AccountXpub(walletHandle: Long): String
}
