package org.dashfoundation.dashsdk.keywallet

import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.ffi.WalletUtilitiesNative

/** Core address utilities: port of `SwiftDashSDK/KeyWallet/Address.swift`. */
object Address {

    /**
     * Whether [address] is a Core address of [network], as Rust's
     * `platform_wallet_address_validate` decides: it parses the address and
     * requires its network. Text holding a NUL character is not valid.
     */
    fun validate(address: String, network: Network = Network.MAINNET): Boolean {
        Sdk.initialize()
        return WalletUtilitiesNative.addressValidate(address, network.ffiValue)
    }
}
