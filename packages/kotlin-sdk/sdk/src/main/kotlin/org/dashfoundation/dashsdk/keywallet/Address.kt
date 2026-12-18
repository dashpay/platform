package org.dashfoundation.dashsdk.keywallet

import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.ffi.KeyWalletNative

/** Core address checks — port of `SwiftDashSDK/KeyWallet/Address.swift`. */
object Address {

    /**
     * Whether [address] is a valid Core address on [network]. False when it
     * does not parse, belongs to another network, or holds U+0000.
     */
    fun validate(address: String, network: Network): Boolean {
        Sdk.initialize()
        return KeyWalletNative.addressValidate(address, network.ffiValue)
    }
}
