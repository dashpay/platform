package org.dashfoundation.dashsdk.persistence

import org.dashfoundation.dashsdk.ffi.ChainForkTestHook
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.persistence.entities.DashpayPaymentEntity

/** Rust's side of the store in [ChainForkStoreTest]. */
internal interface ForkHost {
    val rules: StoreRules

    /** What a fork's round came to: its code, and the transactions that went when it is 0. */
    class Answer(val code: Int, val removed: List<ByteArray>)

    @Suppress("LongParameterList")
    fun follow(
        handler: PlatformWalletPersistenceHandler,
        walletId: ByteArray,
        height: Int,
        removed: List<ByteArray>,
        unconfirmed: List<ByteArray>,
        restored: List<ByteArray>,
    ): Answer

    /** Send a round's InstantSend locks, inside the open round. */
    fun sendLocks(handler: PlatformWalletPersistenceHandler, walletId: ByteArray, txids: List<ByteArray>): Int

    /** Send one DashPay payment, inside the open round. */
    fun sendPayment(handler: PlatformWalletPersistenceHandler, walletId: ByteArray, payment: DashpayPaymentEntity): Int
}

/** Rust itself, through the callback tables a wallet manager gets. */
internal object NativeForkHost : ForkHost {
    override val rules: StoreRules = NativeStoreRules

    override fun follow(
        handler: PlatformWalletPersistenceHandler,
        walletId: ByteArray,
        height: Int,
        removed: List<ByteArray>,
        unconfirmed: List<ByteArray>,
        restored: List<ByteArray>,
    ): ForkHost.Answer = try {
        val gone = checkNotNull(
            ChainForkTestHook.nativeFollowChainFork(
                handler, walletId, height, removed.packed(), unconfirmed.packed(), restored.packed(),
            ),
        ) { "the store does not follow forks" }
        ForkHost.Answer(0, chunks(gone, 32))
    } catch (e: DashSDKException) {
        ForkHost.Answer(e.code, emptyList())
    }

    override fun sendLocks(
        handler: PlatformWalletPersistenceHandler,
        walletId: ByteArray,
        txids: List<ByteArray>,
    ): Int = ChainForkTestHook.nativeSendInstantLocks(handler, walletId, txids.packed())

    override fun sendPayment(
        handler: PlatformWalletPersistenceHandler,
        walletId: ByteArray,
        payment: DashpayPaymentEntity,
    ): Int = with(payment) {
        ChainForkTestHook.nativeSendDashPayPayment(
            handler, walletId, ownerIdentityId, counterpartyIdentityId, amountDuffs, directionRaw, statusRaw, txid, memo,
        )
    }
}

internal fun List<ByteArray>.packed(): ByteArray = fold(ByteArray(0)) { all, item -> all + item }

/** The outpoints a transaction of [ChainForkStoreTest] spends: none for a stub without a body. */
internal fun inputsOf(body: ByteArray): List<ByteArray> =
    if (body.isEmpty()) emptyList() else List(body[4].toInt()) { body.copyOfRange(5 + it * 41, 5 + it * 41 + 36) }
