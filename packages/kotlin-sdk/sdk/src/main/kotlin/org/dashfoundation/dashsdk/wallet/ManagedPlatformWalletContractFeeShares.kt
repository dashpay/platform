package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.sendWithWaitResult
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareOfferState
import org.dashfoundation.dashsdk.feeshares.ContractFeeSharePurchaseState
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareTransferState
import org.dashfoundation.dashsdk.feeshares.ContractFeeSharesJson
import org.dashfoundation.dashsdk.ffi.ContractFeeSharesNative

// Contract fee shares: the writes (protocol version 16). Handing fee shares on, offering them
// for sale, withdrawing the offer and buying from an offer are platform wallet operations
// (`platform_wallet_contract_fee_share_transfer`, `..._offer`, `..._withdraw_offer`,
// `..._purchase`). rs-sdk, the wallet and Platform decide everything: the signing key, the
// number of shares and the price a transition may name, whether the network runs protocol
// version 16, and what a refusal is. These wrappers marshal the arguments in and the JSON
// out. They check no number: 0 shares, a price of 0, a transfer to the sender and a purchase
// from the buyer are refused by Rust, with dpp's consensus error, before anything is signed.
//
// Port of `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/ManagedPlatformWalletContractFeeShares.swift`.
// The names follow the JavaScript SDK's `transferFeeShares`, `offerFeeShares`,
// `withdrawFeeShareOffer` and `purchaseFeeShares`.
//
// Every result is the state the proof shows for the keys the transition names, at the
// proof's block. That is the affected state, not evidence that the transition executed. A
// failure after a transition was signed leaves its result open, and the error's delivery
// class says so (`DashSdkError.delivery`): send no second one by itself. The holding and
// the balance read again show the state they are in, not whether this transition executed.
//
// A share count is an unsigned 32 bit number and crosses JNI as a `Long`. A price is an
// unsigned 64 bit amount of credits and crosses as its two's-complement `Long`.
//
// Each write has a `...WithWaitResult` twin, as Swift's `ManagedPlatformWallet` has: the same
// call, refusing, failing and succeeding exactly as the plain form does, with the same checks
// and error classes, that also hands back the evidence of its wait beside the state
// (`WalletWriteResult`). The plain form asks for none and reads none. Each has one step
// (`WriteStep.FeeShareTransfer`, `FeeShareOffer`, `FeeShareOfferWithdrawal`, `FeeSharePurchase`),
// which always holds what the wait established: these writes give no absent reason.
// - A returned result means the write succeeded. A thrown error is the plain form's, and does
//   not by itself mean that nothing was sent: read its payment class (`DashSdkError.delivery`,
//   `isRetryable`) and resolve the wallet's pending operation (`pendingOperations`) before
//   running the write again. A panic in the native call is such an error, classed as possibly
//   sent.
// - An evidence with no steps means this call holds no result of a wait. It never means that
//   nothing was sent: the write's state, not its evidence, decides whether to try again.
// A write the network confirmed is returned even if the caller was cancelled while the native
// call ran, by the plain form and the twin alike.

/**
 * Hand [shares] of the fee shares [senderIdentityId] holds of [contractId] to
 * [recipientIdentityId]. Ids are 32 bytes.
 *
 * The wallet signs with a CRITICAL authentication or transfer key of the sender that
 * [signerHandle] holds. The sender keeps what the shares earned until now.
 *
 * A transfer the network confirmed is returned even if the caller was cancelled while the
 * native call ran ([opReturningCompletedResult]); a result Kotlin cannot read carries Rust's
 * handback class, as the transfer was already sent.
 *
 * Port of Swift's `ManagedPlatformWallet.transferFeeShares`.
 *
 * @param shares how many shares move, passed on as it is.
 * @param signerHandle a native `SignerHandle`; the caller keeps it alive through the call.
 * @return the state the proof shows: the holdings of both identities and the sender's offer.
 * @throws IllegalArgumentException for an id that is not 32 bytes.
 * @throws org.dashfoundation.dashsdk.errors.DashSdkError when this wallet holds no such
 *   signing identity, or Platform refuses the transfer (with its consensus code: more shares
 *   than the sender holds, 41127, or than its release rule has freed, 41129, a recipient that
 *   is no identity, 40216, a contract that declares no fee shares, 41126, or is locked,
 *   41128).
 */
suspend fun ManagedPlatformWallet.transferFeeShares(
    senderIdentityId: ByteArray,
    contractId: ByteArray,
    recipientIdentityId: ByteArray,
    shares: UInt,
    signerHandle: Long,
): ContractFeeShareTransferState {
    requireTransfer(senderIdentityId, contractId, recipientIdentityId, signerHandle)
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        sendFeeShareTransfer(
            walletHandle, senderIdentityId, contractId, recipientIdentityId, shares, signerHandle, null,
            ContractFeeShareWritesNative.Jni,
        )
    }
}

/**
 * [transferFeeShares] with the evidence of its wait beside the state. Its one step is
 * [WriteStep.FeeShareTransfer][org.dashfoundation.dashsdk.batch.WriteStep.FeeShareTransfer].
 * Port of Swift's `ManagedPlatformWallet.transferFeeSharesWithWaitResult`. The comment at the
 * top of this file says what a returned result, a thrown error and an evidence with no steps
 * mean.
 */
suspend fun ManagedPlatformWallet.transferFeeSharesWithWaitResult(
    senderIdentityId: ByteArray,
    contractId: ByteArray,
    recipientIdentityId: ByteArray,
    shares: UInt,
    signerHandle: Long,
): WalletWriteResult<ContractFeeShareTransferState> {
    requireTransfer(senderIdentityId, contractId, recipientIdentityId, signerHandle)
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        sendWithWaitResult { out ->
            sendFeeShareTransfer(
                walletHandle, senderIdentityId, contractId, recipientIdentityId, shares, signerHandle, out,
                ContractFeeShareWritesNative.Jni,
            )
        }
    }
}

private fun requireTransfer(
    senderIdentityId: ByteArray,
    contractId: ByteArray,
    recipientIdentityId: ByteArray,
    signerHandle: Long,
) {
    requireId(senderIdentityId, "senderIdentityId")
    requireId(contractId, "contractId")
    requireId(recipientIdentityId, "recipientIdentityId")
    require(signerHandle != 0L) { "signerHandle must not be 0" }
}

/** The body [transferFeeShares] and its twin share. */
@Suppress("LongParameterList")
internal fun sendFeeShareTransfer(
    walletHandle: Long,
    senderIdentityId: ByteArray,
    contractId: ByteArray,
    recipientIdentityId: ByteArray,
    shares: UInt,
    signerHandle: Long,
    waitResultOut: Array<String?>?,
    native: ContractFeeShareWritesNative,
): ContractFeeShareTransferState {
    val json = mapNativeErrors {
        native.transfer(
            walletHandle, senderIdentityId, contractId, recipientIdentityId, shares.toLong(), signerHandle,
            waitResultOut,
        )
    }
    return readingPaidOutput("the fee share transfer") { ContractFeeSharesJson.transferState(json) }
}

/**
 * Offer [shares] of the fee shares [sellerIdentityId] holds of [contractId] for sale at
 * [pricePerShare] credits each, in place of the offer it has: a seller has one offer for a
 * contract. The offered shares stay in the seller's holding and keep earning.
 *
 * Port of Swift's `ManagedPlatformWallet.offerFeeShares`.
 *
 * @param shares how many of its shares it offers, passed on as it is.
 * @param pricePerShare the credits a buyer pays for one share, passed on as it is.
 * @return the state the proof shows: the seller's offer.
 * @throws IllegalArgumentException for an id that is not 32 bytes.
 * @throws org.dashfoundation.dashsdk.errors.DashSdkError as [transferFeeShares], with Rust
 *   refusing no shares (10907) and no price (10909) before anything is signed, and Platform
 *   more shares than the seller holds (41127) or has free (41129).
 */
suspend fun ManagedPlatformWallet.offerFeeShares(
    sellerIdentityId: ByteArray,
    contractId: ByteArray,
    shares: UInt,
    pricePerShare: ULong,
    signerHandle: Long,
): ContractFeeShareOfferState {
    requireSeller(sellerIdentityId, contractId, signerHandle)
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        sendFeeShareOffer(
            walletHandle, sellerIdentityId, contractId, shares, pricePerShare, signerHandle, null,
            ContractFeeShareWritesNative.Jni,
        )
    }
}

/**
 * [offerFeeShares] with the evidence of its wait beside the state. Its one step is
 * [WriteStep.FeeShareOffer][org.dashfoundation.dashsdk.batch.WriteStep.FeeShareOffer].
 * Port of Swift's `ManagedPlatformWallet.offerFeeSharesWithWaitResult`.
 */
suspend fun ManagedPlatformWallet.offerFeeSharesWithWaitResult(
    sellerIdentityId: ByteArray,
    contractId: ByteArray,
    shares: UInt,
    pricePerShare: ULong,
    signerHandle: Long,
): WalletWriteResult<ContractFeeShareOfferState> {
    requireSeller(sellerIdentityId, contractId, signerHandle)
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        sendWithWaitResult { out ->
            sendFeeShareOffer(
                walletHandle, sellerIdentityId, contractId, shares, pricePerShare, signerHandle, out,
                ContractFeeShareWritesNative.Jni,
            )
        }
    }
}

/** The body [offerFeeShares] and its twin share. */
@Suppress("LongParameterList")
internal fun sendFeeShareOffer(
    walletHandle: Long,
    sellerIdentityId: ByteArray,
    contractId: ByteArray,
    shares: UInt,
    pricePerShare: ULong,
    signerHandle: Long,
    waitResultOut: Array<String?>?,
    native: ContractFeeShareWritesNative,
): ContractFeeShareOfferState {
    val json = mapNativeErrors {
        native.offer(
            walletHandle, sellerIdentityId, contractId, shares.toLong(), pricePerShare.toLong(), signerHandle,
            waitResultOut,
        )
    }
    return readingPaidOutput("the fee share offer") { ContractFeeSharesJson.offerState(json) }
}

/**
 * Withdraw the offer [sellerIdentityId] has of the fee shares of [contractId].
 *
 * Port of Swift's `ManagedPlatformWallet.withdrawFeeShareOffer`.
 *
 * @return the state the proof shows: the seller's offer, null once the withdrawal executed.
 * @throws IllegalArgumentException for an id that is not 32 bytes.
 * @throws org.dashfoundation.dashsdk.errors.DashSdkError as [transferFeeShares], with
 *   Platform refusing the withdrawal of an offer the seller does not have (41130).
 */
suspend fun ManagedPlatformWallet.withdrawFeeShareOffer(
    sellerIdentityId: ByteArray,
    contractId: ByteArray,
    signerHandle: Long,
): ContractFeeShareOfferState {
    requireSeller(sellerIdentityId, contractId, signerHandle)
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        sendFeeShareOfferWithdrawal(
            walletHandle, sellerIdentityId, contractId, signerHandle, null, ContractFeeShareWritesNative.Jni,
        )
    }
}

/**
 * [withdrawFeeShareOffer] with the evidence of its wait beside the state. Its one step is
 * [WriteStep.FeeShareOfferWithdrawal][org.dashfoundation.dashsdk.batch.WriteStep.FeeShareOfferWithdrawal].
 * Port of Swift's `ManagedPlatformWallet.withdrawFeeShareOfferWithWaitResult`.
 */
suspend fun ManagedPlatformWallet.withdrawFeeShareOfferWithWaitResult(
    sellerIdentityId: ByteArray,
    contractId: ByteArray,
    signerHandle: Long,
): WalletWriteResult<ContractFeeShareOfferState> {
    requireSeller(sellerIdentityId, contractId, signerHandle)
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        sendWithWaitResult { out ->
            sendFeeShareOfferWithdrawal(
                walletHandle, sellerIdentityId, contractId, signerHandle, out, ContractFeeShareWritesNative.Jni,
            )
        }
    }
}

private fun requireSeller(sellerIdentityId: ByteArray, contractId: ByteArray, signerHandle: Long) {
    requireId(sellerIdentityId, "sellerIdentityId")
    requireId(contractId, "contractId")
    require(signerHandle != 0L) { "signerHandle must not be 0" }
}

/** The body [withdrawFeeShareOffer] and its twin share. */
internal fun sendFeeShareOfferWithdrawal(
    walletHandle: Long,
    sellerIdentityId: ByteArray,
    contractId: ByteArray,
    signerHandle: Long,
    waitResultOut: Array<String?>?,
    native: ContractFeeShareWritesNative,
): ContractFeeShareOfferState {
    val json = mapNativeErrors {
        native.withdrawOffer(walletHandle, sellerIdentityId, contractId, signerHandle, waitResultOut)
    }
    return readingPaidOutput("the fee share offer withdrawal") { ContractFeeSharesJson.offerState(json) }
}

/**
 * Buy [shares] of the fee shares [sellerIdentityId] offers of [contractId], for
 * [buyerIdentityId] and for at most [totalAgreedPrice] credits in all.
 *
 * [totalAgreedPrice] is the caller's own limit, passed on as it is: nothing here, in the
 * wallet or in rs-sdk reads the offer to fill it in. Read the offer with
 * `Sdk.contractFeeShares.offer`, let the user agree to a total, and pass that. Platform
 * charges the seller's price when it comes to less, and refuses the purchase when it comes to
 * more. A limit above the price shown is room for the seller to raise it.
 *
 * Port of Swift's `ManagedPlatformWallet.purchaseFeeShares`.
 *
 * @param shares how many of the offered shares it buys, passed on as it is. Any part of an
 *   offer may be bought.
 * @return the state the proof shows: the holdings and the balances of both, and the seller's
 *   offer. It does not say what was charged.
 * @throws IllegalArgumentException for an id that is not 32 bytes.
 * @throws org.dashfoundation.dashsdk.errors.DashSdkError as [transferFeeShares], with Rust
 *   refusing no shares (10907), a purchase from the buyer itself (10911) and a total below
 *   one credit a share (10910) before anything is signed, and Platform a seller without an
 *   offer (41130), an offer of fewer shares (41131), a price above the total agreed (41132)
 *   and a balance that does not cover the price (40210). A failure after the purchase was
 *   signed leaves it open whether the buyer paid: the error's `delivery` says so.
 */
suspend fun ManagedPlatformWallet.purchaseFeeShares(
    buyerIdentityId: ByteArray,
    contractId: ByteArray,
    sellerIdentityId: ByteArray,
    shares: UInt,
    totalAgreedPrice: ULong,
    signerHandle: Long,
): ContractFeeSharePurchaseState {
    requirePurchase(buyerIdentityId, contractId, sellerIdentityId, signerHandle)
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        sendFeeSharePurchase(
            walletHandle, buyerIdentityId, contractId, sellerIdentityId, shares, totalAgreedPrice, signerHandle,
            null, ContractFeeShareWritesNative.Jni,
        )
    }
}

/**
 * [purchaseFeeShares] with the evidence of its wait beside the state. Its one step is
 * [WriteStep.FeeSharePurchase][org.dashfoundation.dashsdk.batch.WriteStep.FeeSharePurchase].
 * Port of Swift's `ManagedPlatformWallet.purchaseFeeSharesWithWaitResult`.
 */
@Suppress("LongParameterList")
suspend fun ManagedPlatformWallet.purchaseFeeSharesWithWaitResult(
    buyerIdentityId: ByteArray,
    contractId: ByteArray,
    sellerIdentityId: ByteArray,
    shares: UInt,
    totalAgreedPrice: ULong,
    signerHandle: Long,
): WalletWriteResult<ContractFeeSharePurchaseState> {
    requirePurchase(buyerIdentityId, contractId, sellerIdentityId, signerHandle)
    val walletHandle = handle
    return gate.opReturningCompletedResult {
        sendWithWaitResult { out ->
            sendFeeSharePurchase(
                walletHandle, buyerIdentityId, contractId, sellerIdentityId, shares, totalAgreedPrice,
                signerHandle, out, ContractFeeShareWritesNative.Jni,
            )
        }
    }
}

private fun requirePurchase(
    buyerIdentityId: ByteArray,
    contractId: ByteArray,
    sellerIdentityId: ByteArray,
    signerHandle: Long,
) {
    requireId(buyerIdentityId, "buyerIdentityId")
    requireId(contractId, "contractId")
    requireId(sellerIdentityId, "sellerIdentityId")
    require(signerHandle != 0L) { "signerHandle must not be 0" }
}

/** The body [purchaseFeeShares] and its twin share. */
@Suppress("LongParameterList")
internal fun sendFeeSharePurchase(
    walletHandle: Long,
    buyerIdentityId: ByteArray,
    contractId: ByteArray,
    sellerIdentityId: ByteArray,
    shares: UInt,
    totalAgreedPrice: ULong,
    signerHandle: Long,
    waitResultOut: Array<String?>?,
    native: ContractFeeShareWritesNative,
): ContractFeeSharePurchaseState {
    val json = mapNativeErrors {
        native.purchase(
            walletHandle,
            buyerIdentityId,
            contractId,
            sellerIdentityId,
            shares.toLong(),
            totalAgreedPrice.toLong(),
            signerHandle,
            waitResultOut,
        )
    }
    return readingPaidOutput("the fee share purchase") { ContractFeeSharesJson.purchaseState(json) }
}

/**
 * The JNI calls behind the fee share writes, one seam so unit tests can stand in for the native
 * library, which JVM tests never load. Production uses [Jni]. Each takes `waitResultOut`, null
 * for no evidence or a one-element array that receives the text
 * (`rs-unified-sdk-jni/src/wait_result.rs`).
 */
@Suppress("LongParameterList")
internal interface ContractFeeShareWritesNative {
    fun transfer(
        walletHandle: Long, senderIdentityId: ByteArray, contractId: ByteArray, recipientIdentityId: ByteArray,
        shares: Long, signerHandle: Long, waitResultOut: Array<String?>?,
    ): String

    fun offer(
        walletHandle: Long, sellerIdentityId: ByteArray, contractId: ByteArray, shares: Long, pricePerShare: Long,
        signerHandle: Long, waitResultOut: Array<String?>?,
    ): String

    fun withdrawOffer(
        walletHandle: Long, sellerIdentityId: ByteArray, contractId: ByteArray, signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String

    fun purchase(
        walletHandle: Long, buyerIdentityId: ByteArray, contractId: ByteArray, sellerIdentityId: ByteArray,
        shares: Long, totalAgreedPrice: Long, signerHandle: Long, waitResultOut: Array<String?>?,
    ): String

    /** [ContractFeeSharesNative]'s exports. */
    object Jni : ContractFeeShareWritesNative {
        override fun transfer(
            walletHandle: Long, senderIdentityId: ByteArray, contractId: ByteArray, recipientIdentityId: ByteArray,
            shares: Long, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String = ContractFeeSharesNative.transfer(
            walletHandle, senderIdentityId, contractId, recipientIdentityId, shares, signerHandle, waitResultOut,
        )

        override fun offer(
            walletHandle: Long, sellerIdentityId: ByteArray, contractId: ByteArray, shares: Long,
            pricePerShare: Long, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String = ContractFeeSharesNative.offer(
            walletHandle, sellerIdentityId, contractId, shares, pricePerShare, signerHandle, waitResultOut,
        )

        override fun withdrawOffer(
            walletHandle: Long, sellerIdentityId: ByteArray, contractId: ByteArray, signerHandle: Long,
            waitResultOut: Array<String?>?,
        ): String = ContractFeeSharesNative.withdrawOffer(
            walletHandle, sellerIdentityId, contractId, signerHandle, waitResultOut,
        )

        override fun purchase(
            walletHandle: Long, buyerIdentityId: ByteArray, contractId: ByteArray, sellerIdentityId: ByteArray,
            shares: Long, totalAgreedPrice: Long, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String = ContractFeeSharesNative.purchase(
            walletHandle, buyerIdentityId, contractId, sellerIdentityId, shares, totalAgreedPrice, signerHandle,
            waitResultOut,
        )
    }
}

/** The JNI bridge reads exactly 32 bytes of an id; any other length cannot be handed to it. */
private fun requireId(id: ByteArray, name: String) {
    require(id.size == 32) { "$name must be exactly 32 bytes, got ${id.size}" }
}
