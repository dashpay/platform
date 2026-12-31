package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.sendWithWaitResult
import org.dashfoundation.dashsdk.batch.walletWriteEvidenceResult

// Token shielded pool operations an identity signs and pays for: the deposits
// into a token's pool (shield, purchase, mint) and the spends of the wallet's
// notes there with the fee paid by an identity (transfer, unshield, burn).
// Ports of the same-named Swift methods in
// `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PlatformWalletManagerShieldedSync.swift`,
// kept in their own file. Only meaningful on a shielded build
// ([org.dashfoundation.dashsdk.Sdk.hasShielded]).
//
// Rust decides everything: that the network serves the transition, that the
// token has a pool, which notes are spent and how many one batch carries,
// which key signs, whether the identity holds the credits for the fee, and
// when a shielded sync should look for the result. Each call signs with the
// identity's AUTHENTICATION key at CRITICAL level through this manager's
// identity signer ([PlatformWalletManager.signerHandle]), as its other token
// transitions do; the spends also take this manager's mnemonic resolver
// ([PlatformWalletManager.mnemonicResolverHandle]) for the spend authority
// over the notes. The bodies are in `ShieldedTokenPoolWrites.kt`.
//
// Each call broadcasts, so it runs through [opReturningCompletedResult]: a
// caller cancelled while the native call runs still gets the completed
// result. Errors are read as for [PlatformWalletManager.shieldedTokenTransfer]:
// [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed]
// (and the other "result not known" errors) mean the operation may have
// gone through, so do not repeat it before a shielded sync has settled it. A
// panic in the native call comes back as that error. The spends keep their
// token notes reserved until then; the deposits spend no notes.
// [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedIdentityDebitPending]
// means an earlier deposit of this token from this identity is still
// unsettled and this one was never sent. Any other error carries Rust's reason
// and its payment class
// ([org.dashfoundation.dashsdk.errors.DashSdkError.delivery]): read it before
// repeating the operation.
//
// Each has a `...WithWaitResult` twin, the same call with the evidence of its
// wait: a returned result means the write was submitted and its wait came back,
// and a thrown error is the plain form's. The write is one state transition,
// and its step carries the wait as it came. The proof in that wait shows the
// state the transition affects, which alone does not prove that this
// transition executed; a verified receipt of its success, when the node sent
// one, does ([org.dashfoundation.dashsdk.batch.WaitEvidence.executionProved]
// says which). The wallet keeps the write pending until a shielded sync
// confirms it either way, as the plain form's return says.

/**
 * Send [amount] of the token at [tokenPosition] of [contractId] from the
 * notes of [account] in that token's shielded pool to the Orchard address
 * [recipientRaw43] in the same pool, with the fee paid in credits by
 * [identityId]: a batch carrying `TokenTransition::ShieldedTransfer`. Unlike
 * [PlatformWalletManager.shieldedTokenTransfer], no note of the credit pool
 * is spent; the identity's token balance does not change. The change goes
 * back to the account. Platform meters the fee; there is no fee quote for
 * this kind.
 *
 * Returning means the nullifiers of the spent token notes were proved
 * spent. That does not prove this transfer paid [recipientRaw43]: another
 * spend of the same notes leaves the same evidence. The notes stay reserved,
 * and [PlatformWalletManager.shieldedTokenPoolBalances] shows them as
 * pending, until a shielded sync has seen them spent. No shielded activity
 * row is written.
 *
 * Port of Swift's `PlatformWalletManager.shieldedTokenTransferFromIdentity`.
 *
 * @param amount tokens to send, in the token's smallest unit.
 * @param recipientRaw43 the recipient's raw 43-byte Orchard payment address.
 * @param account the ZIP-32 shielded account whose notes are spent.
 */
@Suppress("LongParameterList")
suspend fun PlatformWalletManager.shieldedTokenTransferFromIdentity(
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    recipientRaw43: ByteArray,
    amount: ULong,
    account: Int = 0,
): Unit = teardownGate.opReturningCompletedResult {
    sendShieldedTokenTransferFromIdentity(
        managerHandle, { mnemonicResolverHandle }, { signerHandle }, walletId, identityId, contractId,
        tokenPosition, recipientRaw43, amount, account, false, ShieldedTokenPoolWritesNative.Jni,
    )
}

/**
 * [shieldedTokenTransferFromIdentity] with the evidence of its wait: the same call, refusing,
 * failing and succeeding exactly as it does. Its one step,
 * [WriteStep.TokenShieldedTransfer][org.dashfoundation.dashsdk.batch.WriteStep.TokenShieldedTransfer],
 * carries the wait as it came (see this file's notes). The evidence form of Swift's
 * `PlatformWalletManager.shieldedTokenTransferFromIdentity`.
 *
 * A returned result means the transfer was submitted and its wait came back. It does not by itself
 * mean that the transfer executed: the step's
 * [executionProved][org.dashfoundation.dashsdk.batch.WaitEvidence.executionProved] says whether a
 * verified receipt showed it, and the transfer stays pending until a shielded sync settles it. A
 * thrown error is the plain form's, and does not by itself mean that nothing was sent: read its
 * payment class ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
 * [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable]) before sending again.
 * [ShieldedSpendUnconfirmed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed]
 * means the transfer may have executed and must not be sent again: its token notes stay reserved
 * until a shielded sync resolves it. A panic in the native call comes back as that error.
 */
@Suppress("LongParameterList")
suspend fun PlatformWalletManager.shieldedTokenTransferFromIdentityWithWaitResult(
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    recipientRaw43: ByteArray,
    amount: ULong,
    account: Int = 0,
): WalletWriteEvidenceResult = teardownGate.opReturningCompletedResult {
    walletWriteEvidenceResult(
        sendShieldedTokenTransferFromIdentity(
            managerHandle, { mnemonicResolverHandle }, { signerHandle }, walletId, identityId, contractId,
            tokenPosition, recipientRaw43, amount, account, true, ShieldedTokenPoolWritesNative.Jni,
        ),
    )
}

/**
 * Move [amount] of the token at [tokenPosition] of [contractId] from the
 * notes of [account] in that token's shielded pool into the token balance of
 * [recipientIdentityId] (any identity, [identityId] included), with the fee
 * paid in credits by [identityId]. Unlike
 * [PlatformWalletManager.shieldedTokenUnshield], no note of the credit pool
 * is spent. The change goes back to the account.
 *
 * Returning means the proof the unshield came back with shows the
 * recipient's token balance; that does not prove this unshield changed it.
 * The notes stay reserved until a shielded sync has seen them spent. No
 * shielded activity row is written.
 *
 * Port of Swift's `PlatformWalletManager.shieldedTokenUnshieldFromIdentity`.
 */
@Suppress("LongParameterList")
suspend fun PlatformWalletManager.shieldedTokenUnshieldFromIdentity(
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    recipientIdentityId: ByteArray,
    amount: ULong,
    account: Int = 0,
): Unit = teardownGate.opReturningCompletedResult {
    sendShieldedTokenUnshieldFromIdentity(
        managerHandle, { mnemonicResolverHandle }, { signerHandle }, walletId, identityId, contractId,
        tokenPosition, recipientIdentityId, amount, account, false, ShieldedTokenPoolWritesNative.Jni,
    )
}

/**
 * [shieldedTokenUnshieldFromIdentity] with the evidence of its wait: the same call, refusing,
 * failing and succeeding exactly as it does. Its one step,
 * [WriteStep.TokenUnshield][org.dashfoundation.dashsdk.batch.WriteStep.TokenUnshield], carries the
 * wait as it came (see this file's notes). The evidence form of Swift's
 * `PlatformWalletManager.shieldedTokenUnshieldFromIdentity`.
 *
 * A returned result means the unshield was submitted and its wait came back. It does not by itself
 * mean that the unshield executed: the step's
 * [executionProved][org.dashfoundation.dashsdk.batch.WaitEvidence.executionProved] says whether a
 * verified receipt showed it, and the unshield stays pending until a shielded sync settles it. A
 * thrown error is the plain form's, and does not by itself mean that nothing was sent: read its
 * payment class ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
 * [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable]) before sending again.
 * [ShieldedSpendUnconfirmed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed]
 * means the unshield may have executed and must not be sent again: its token notes stay reserved
 * until a shielded sync resolves it. A panic in the native call comes back as that error.
 */
@Suppress("LongParameterList")
suspend fun PlatformWalletManager.shieldedTokenUnshieldFromIdentityWithWaitResult(
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    recipientIdentityId: ByteArray,
    amount: ULong,
    account: Int = 0,
): WalletWriteEvidenceResult = teardownGate.opReturningCompletedResult {
    walletWriteEvidenceResult(
        sendShieldedTokenUnshieldFromIdentity(
            managerHandle, { mnemonicResolverHandle }, { signerHandle }, walletId, identityId, contractId,
            tokenPosition, recipientIdentityId, amount, account, true, ShieldedTokenPoolWritesNative.Jni,
        ),
    )
}

/**
 * Burn [amount] of the token at [tokenPosition] of [contractId] from the
 * notes of [account] in that token's shielded pool, with the fee paid in
 * credits by [identityId]. The pool and the token's total supply both fall
 * by [amount]; no identity's balance changes, and a burn cannot be undone.
 * Rust refuses a token whose manual burning rule does not let [identityId]
 * burn by itself. The change goes back to the account.
 *
 * Returning means the nullifiers of the spent notes were proved spent; that
 * does not prove this burn spent them. The notes stay reserved until a
 * shielded sync has seen them spent. No shielded activity row is written.
 *
 * Port of Swift's `PlatformWalletManager.shieldedTokenBurnFromPoolFromIdentity`.
 */
@Suppress("LongParameterList")
suspend fun PlatformWalletManager.shieldedTokenBurnFromPoolFromIdentity(
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    amount: ULong,
    account: Int = 0,
): Unit = teardownGate.opReturningCompletedResult {
    sendShieldedTokenBurnFromPoolFromIdentity(
        managerHandle, { mnemonicResolverHandle }, { signerHandle }, walletId, identityId, contractId,
        tokenPosition, amount, account, false, ShieldedTokenPoolWritesNative.Jni,
    )
}

/**
 * [shieldedTokenBurnFromPoolFromIdentity] with the evidence of its wait: the same call, refusing,
 * failing and succeeding exactly as it does. Its one step,
 * [WriteStep.TokenBurnFromPool][org.dashfoundation.dashsdk.batch.WriteStep.TokenBurnFromPool],
 * carries the wait as it came (see this file's notes). The evidence form of Swift's
 * `PlatformWalletManager.shieldedTokenBurnFromPoolFromIdentity`.
 *
 * A returned result means the burn was submitted and its wait came back. It does not by itself mean
 * that the burn executed: the step's
 * [executionProved][org.dashfoundation.dashsdk.batch.WaitEvidence.executionProved] says whether a
 * verified receipt showed it, and the burn stays pending until a shielded sync settles it. A thrown
 * error is the plain form's, and does not by itself mean that nothing was sent: read its payment
 * class ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
 * [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable]) before sending again.
 * [ShieldedSpendUnconfirmed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed]
 * means the burn may have executed and must not be sent again: its token notes stay reserved until
 * a shielded sync resolves it. A panic in the native call comes back as that error.
 */
@Suppress("LongParameterList")
suspend fun PlatformWalletManager.shieldedTokenBurnFromPoolFromIdentityWithWaitResult(
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    amount: ULong,
    account: Int = 0,
): WalletWriteEvidenceResult = teardownGate.opReturningCompletedResult {
    walletWriteEvidenceResult(
        sendShieldedTokenBurnFromPoolFromIdentity(
            managerHandle, { mnemonicResolverHandle }, { signerHandle }, walletId, identityId, contractId,
            tokenPosition, amount, account, true, ShieldedTokenPoolWritesNative.Jni,
        ),
    )
}

/**
 * Move [amount] of the token at [tokenPosition] of [contractId] from
 * [identityId]'s token balance into the token's shielded pool, as one note
 * for [shieldedAccount]'s default Orchard address: a batch carrying
 * `TokenTransition::Shield`. The identity pays the fee in credits. Rust
 * watches the pool by itself.
 *
 * Returns the identity's token balance that the result proof shows. The note
 * appears in [PlatformWalletManager.shieldedTokenPoolBalances] once a
 * shielded sync finds it. Once a sync has found it, a further call is a new
 * shield that moves [amount] again.
 *
 * Port of Swift's `PlatformWalletManager.shieldedTokenShieldFromIdentity`.
 *
 * @param amount tokens to shield, in the token's smallest unit.
 */
@Suppress("LongParameterList")
suspend fun PlatformWalletManager.shieldedTokenShieldFromIdentity(
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    amount: ULong,
    shieldedAccount: Int = 0,
): ULong = teardownGate.opReturningCompletedResult {
    sendShieldedTokenShieldFromIdentity(
        managerHandle, { signerHandle }, walletId, identityId, contractId, tokenPosition, amount,
        shieldedAccount, null, ShieldedTokenPoolWritesNative.Jni,
    )
}

/**
 * [shieldedTokenShieldFromIdentity] with the evidence of its wait beside the identity's token
 * balance: the same call, refusing, failing and succeeding exactly as it does. Its one step,
 * [WriteStep.TokenShield][org.dashfoundation.dashsdk.batch.WriteStep.TokenShield], carries the
 * wait as it came (see this file's notes). The value is the balance
 * [shieldedTokenShieldFromIdentity] returns. The evidence form of Swift's
 * `PlatformWalletManager.shieldedTokenShieldFromIdentity`.
 *
 * A returned result means the shield was submitted and its wait came back. It does not by itself
 * mean that the shield executed: the step's
 * [executionProved][org.dashfoundation.dashsdk.batch.WaitEvidence.executionProved] says whether a
 * verified receipt showed it, and the shield stays pending until a shielded sync settles it. A
 * thrown error is the plain form's, and does not by itself mean that nothing was sent: read its
 * payment class ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
 * [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable]) before sending again.
 * The shield spends no notes.
 * [ShieldedSpendUnconfirmed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed]
 * means it may have executed and must not be sent again; while it is unsettled, a later deposit of
 * this token from this identity is refused with
 * [ShieldedIdentityDebitPending][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedIdentityDebitPending]
 * and never sent. A panic in the native call comes back as
 * [ShieldedSpendUnconfirmed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed].
 */
@Suppress("LongParameterList")
suspend fun PlatformWalletManager.shieldedTokenShieldFromIdentityWithWaitResult(
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    amount: ULong,
    shieldedAccount: Int = 0,
): WalletWriteResult<ULong> = teardownGate.opReturningCompletedResult {
    sendWithWaitResult { out ->
        sendShieldedTokenShieldFromIdentity(
            managerHandle, { signerHandle }, walletId, identityId, contractId, tokenPosition, amount,
            shieldedAccount, out, ShieldedTokenPoolWritesNative.Jni,
        )
    }
}

/**
 * [identityId] buys [tokenCount] of the token at [tokenPosition] of
 * [contractId] at its direct purchase price with its credits, and the tokens
 * become one note for [shieldedAccount]'s default Orchard address in the
 * token's shielded pool: a batch carrying `TokenTransition::DirectPurchaseToPool`.
 * The identity's token balance does not change.
 *
 * [totalAgreedPrice] is the most the buyer agrees to pay for the whole count,
 * in credits, passed to Rust as given: Platform charges the scheduled price
 * when it is no more than that and refuses the purchase otherwise (after the
 * broadcast, so that refusal reads as the unconfirmed error).
 *
 * Returning means the result proof showed the token's pool, not that the
 * note is there yet: it appears in
 * [PlatformWalletManager.shieldedTokenPoolBalances] once a shielded sync
 * finds it.
 *
 * Port of Swift's `PlatformWalletManager.shieldedTokenPurchaseToPoolFromIdentity`.
 */
@Suppress("LongParameterList")
suspend fun PlatformWalletManager.shieldedTokenPurchaseToPoolFromIdentity(
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    tokenCount: ULong,
    totalAgreedPrice: ULong,
    shieldedAccount: Int = 0,
): Unit = teardownGate.opReturningCompletedResult {
    sendShieldedTokenPurchaseToPoolFromIdentity(
        managerHandle, { signerHandle }, walletId, identityId, contractId, tokenPosition, tokenCount,
        totalAgreedPrice, shieldedAccount, false, ShieldedTokenPoolWritesNative.Jni,
    )
}

/**
 * [shieldedTokenPurchaseToPoolFromIdentity] with the evidence of its wait: the same call,
 * refusing, failing and succeeding exactly as it does. Its one step,
 * [WriteStep.TokenDirectPurchaseToPool][org.dashfoundation.dashsdk.batch.WriteStep.TokenDirectPurchaseToPool],
 * carries the wait as it came (see this file's notes). The evidence form of Swift's
 * `PlatformWalletManager.shieldedTokenPurchaseToPoolFromIdentity`.
 *
 * A returned result means the purchase was submitted and its wait came back. It does not by itself
 * mean that the purchase executed: the step's
 * [executionProved][org.dashfoundation.dashsdk.batch.WaitEvidence.executionProved] says whether a
 * verified receipt showed it, and the purchase stays pending until a shielded sync settles it. A
 * thrown error is the plain form's, and does not by itself mean that nothing was sent: read its
 * payment class ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
 * [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable]) before sending again.
 * The purchase spends no notes.
 * [ShieldedSpendUnconfirmed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed]
 * means it may have executed and must not be sent again; while it is unsettled, a later deposit of
 * this token from this identity is refused with
 * [ShieldedIdentityDebitPending][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedIdentityDebitPending]
 * and never sent. A panic in the native call comes back as
 * [ShieldedSpendUnconfirmed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed].
 */
@Suppress("LongParameterList")
suspend fun PlatformWalletManager.shieldedTokenPurchaseToPoolFromIdentityWithWaitResult(
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    tokenCount: ULong,
    totalAgreedPrice: ULong,
    shieldedAccount: Int = 0,
): WalletWriteEvidenceResult = teardownGate.opReturningCompletedResult {
    walletWriteEvidenceResult(
        sendShieldedTokenPurchaseToPoolFromIdentity(
            managerHandle, { signerHandle }, walletId, identityId, contractId, tokenPosition, tokenCount,
            totalAgreedPrice, shieldedAccount, true, ShieldedTokenPoolWritesNative.Jni,
        ),
    )
}

/**
 * [identityId] mints [amount] of the token at [tokenPosition] of
 * [contractId] into the token's shielded pool, as one note for
 * [shieldedAccount]'s default Orchard address. The identity pays the fee in
 * credits. Rust refuses a token whose configuration does not let this
 * identity mint into the pool by itself.
 *
 * [publicNote] is the mint's optional public note, passed to Rust as given;
 * null or an empty string means none. A note holding a NUL character is
 * refused, since it cannot cross as a C string whole.
 *
 * Returning means the result proof showed the token's pool, not that the
 * note is there yet: it appears in
 * [PlatformWalletManager.shieldedTokenPoolBalances] once a shielded sync
 * finds it.
 *
 * Port of Swift's `PlatformWalletManager.shieldedTokenMintToPoolFromIdentity`.
 */
@Suppress("LongParameterList")
suspend fun PlatformWalletManager.shieldedTokenMintToPoolFromIdentity(
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    amount: ULong,
    publicNote: String? = null,
    shieldedAccount: Int = 0,
): Unit = teardownGate.opReturningCompletedResult {
    sendShieldedTokenMintToPoolFromIdentity(
        managerHandle, { signerHandle }, walletId, identityId, contractId, tokenPosition, amount, publicNote,
        shieldedAccount, false, ShieldedTokenPoolWritesNative.Jni,
    )
}

/**
 * [shieldedTokenMintToPoolFromIdentity] with the evidence of its wait: the same call, refusing,
 * failing and succeeding exactly as it does. Its one step,
 * [WriteStep.TokenMintToPool][org.dashfoundation.dashsdk.batch.WriteStep.TokenMintToPool], carries
 * the wait as it came (see this file's notes). The evidence form of Swift's
 * `PlatformWalletManager.shieldedTokenMintToPoolFromIdentity`.
 *
 * A returned result means the mint was submitted and its wait came back. It does not by itself mean
 * that the mint executed: the step's
 * [executionProved][org.dashfoundation.dashsdk.batch.WaitEvidence.executionProved] says whether a
 * verified receipt showed it, and the mint stays pending until a shielded sync settles it. A thrown
 * error is the plain form's, and does not by itself mean that nothing was sent: read its payment
 * class ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
 * [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable]) before sending again.
 * The mint spends no notes.
 * [ShieldedSpendUnconfirmed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed]
 * means it may have executed and must not be sent again; while it is unsettled, a later deposit of
 * this token from this identity is refused with
 * [ShieldedIdentityDebitPending][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedIdentityDebitPending]
 * and never sent. A panic in the native call comes back as
 * [ShieldedSpendUnconfirmed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed].
 */
@Suppress("LongParameterList")
suspend fun PlatformWalletManager.shieldedTokenMintToPoolFromIdentityWithWaitResult(
    walletId: ByteArray,
    identityId: ByteArray,
    contractId: ByteArray,
    tokenPosition: Int,
    amount: ULong,
    publicNote: String? = null,
    shieldedAccount: Int = 0,
): WalletWriteEvidenceResult = teardownGate.opReturningCompletedResult {
    walletWriteEvidenceResult(
        sendShieldedTokenMintToPoolFromIdentity(
            managerHandle, { signerHandle }, walletId, identityId, contractId, tokenPosition, amount,
            publicNote, shieldedAccount, true, ShieldedTokenPoolWritesNative.Jni,
        ),
    )
}
