package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for the fee shares of a data contract (protocol version 16): mirrors
 * `rs-unified-sdk-jni/src/contract_fee_shares.rs`, one export per C function, whose tests
 * check these parameter lists. Change both sides together.
 *
 * The reads marshal `rs-sdk-ffi` (`dash_sdk_contract_get_fee_share_*`): `sdk` is
 * `Sdk.handle`, ids are base58 strings, and each returns the JSON the C function wrote, or
 * null when it returned no data. A `limit` of [ContractModerationNative.NO_LIMIT] passes no
 * bound (the page cap of the network queried); any other value must fit a `u32` and is
 * passed as it is.
 *
 * The writes marshal `platform-wallet-ffi` (`platform_wallet_contract_fee_share_*`):
 * `walletHandle` is `ManagedPlatformWallet.handle`, ids are 32 bytes, `signerHandle` is a
 * native `SignerHandle`. `shares` is an unsigned 32-bit number as a `Long` that must fit it.
 * A price is an unsigned 64-bit amount of credits as its two's-complement `Long`
 * (`ULong.toLong()`). Each returns the JSON the C function wrote; that JSON is the output
 * of a transition that was sent, and one that cannot reach Kotlin throws Rust's handback
 * failure.
 *
 * Nothing is checked here or in the bridge beyond what the C types can hold: 0 shares, a
 * price of 0 and a transfer to the sender are Rust's to refuse. Errors throw
 * [DashSDKException].
 *
 * The wallet writes take the evidence of their waits as `CreditsNative` does
 * (`rs-unified-sdk-jni/src/wait_result.rs`): each takes `waitResultOut`, null
 * for none or a one-element array that receives the text on success. No text
 * means none was asked for or none was written.
 */
internal object ContractFeeSharesNative {

    /** One identity's holding with the pot and what was paid out (`dash_sdk_contract_get_fee_share_holding`). */
    external fun getHolding(sdk: Long, contractId: String, identityId: String): String?

    /** One page of the holders, in identity id order (`dash_sdk_contract_get_fee_share_holders`). */
    external fun getHolders(
        sdk: Long,
        contractId: String,
        startAfter: String?,
        limit: Long,
    ): String?

    /** One page of the open offers, in seller id order (`dash_sdk_contract_get_fee_share_offers`). */
    external fun getOffers(
        sdk: Long,
        contractId: String,
        startAfter: String?,
        limit: Long,
    ): String?

    /** One seller's open offer; null when it has none (`dash_sdk_contract_get_fee_share_offer`). */
    external fun getOffer(sdk: Long, contractId: String, sellerId: String): String?

    /** `platform_wallet_contract_fee_share_transfer_with_wait_result`. */
    external fun transfer(
        walletHandle: Long,
        senderIdentityId: ByteArray,
        contractId: ByteArray,
        recipientIdentityId: ByteArray,
        shares: Long,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    /** `platform_wallet_contract_fee_share_offer_with_wait_result`. */
    external fun offer(
        walletHandle: Long,
        sellerIdentityId: ByteArray,
        contractId: ByteArray,
        shares: Long,
        pricePerShare: Long,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    /** `platform_wallet_contract_fee_share_withdraw_offer_with_wait_result`. */
    external fun withdrawOffer(
        walletHandle: Long,
        sellerIdentityId: ByteArray,
        contractId: ByteArray,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    /**
     * `platform_wallet_contract_fee_share_purchase_with_wait_result`; [totalAgreedPrice] is the
     * caller's own limit.
     */
    external fun purchase(
        walletHandle: Long,
        buyerIdentityId: ByteArray,
        contractId: ByteArray,
        sellerIdentityId: ByteArray,
        shares: Long,
        totalAgreedPrice: Long,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String
}
