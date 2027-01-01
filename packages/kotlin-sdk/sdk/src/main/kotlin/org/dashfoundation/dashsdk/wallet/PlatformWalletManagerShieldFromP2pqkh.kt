package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.walletWriteEvidenceResult
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.ShieldP2pqkhNative
import org.json.JSONObject

// Platform to shielded from the wallet's own P2PQKH (`dash1q…`) addresses as
// well as its P2PKH ones. Port of
// `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PlatformWalletManagerShieldFromP2pqkh.swift`.
// Rust chooses the inputs, decides whether the mnemonic is needed and signs
// for the P2PQKH addresses; these calls marshal.

/**
 * What a Platform payment account can shield now
 * ([shieldedShieldPreflightWithP2pqkh]). Port of Swift's
 * `ShieldedShieldPreflight`. Every figure is Rust's.
 *
 * @property accountBalanceCredits everything the account holds.
 * @property usableBalanceCredits the balance of the inputs Rust would choose.
 * @property feeReserveCredits what the paying address keeps for the fee: the
 *   shared fee reserve and, from protocol version 16, the archive fee of the
 *   transition's bytes. Pass it to [shieldedShieldWithP2pqkh] as the limit
 *   once the user has seen it.
 * @property maxShieldableCredits the most one shield from the account can carry.
 * @property reason why the account cannot shield; null when [canShield].
 */
data class ShieldedShieldPreflight(
    val canShield: Boolean,
    val accountBalanceCredits: Long,
    val usableBalanceCredits: Long,
    val feeReserveCredits: Long,
    val maxShieldableCredits: Long,
    val reason: String?,
) {
    internal companion object {
        fun decode(json: String): ShieldedShieldPreflight {
            val value = JSONObject(json)
            return ShieldedShieldPreflight(
                canShield = value.getBoolean("canShield"),
                accountBalanceCredits = value.getLong("accountBalanceCredits"),
                usableBalanceCredits = value.getLong("usableBalanceCredits"),
                feeReserveCredits = value.getLong("feeReserveCredits"),
                maxShieldableCredits = value.getLong("maxShieldableCredits"),
                reason = if (value.isNull("reason")) null else value.getString("reason"),
            )
        }
    }
}

/**
 * The amount [paymentAccount] can shield with [shieldedShieldWithP2pqkh], from
 * the balances the wallet has cached: a P2PQKH address counts with what
 * Platform last proved for it, and for nothing while no proof has spoken for
 * it. No mnemonic is read and nothing is signed; Rust may ask the network for
 * its protocol version. Below protocol version 16, which has no P2PQKH
 * addresses, only the P2PKH ones count. Port of Swift's
 * `shieldedShieldPreflightWithP2pqkh(walletId:paymentAccount:)`.
 *
 * Only meaningful on a shielded build ([org.dashfoundation.dashsdk.Sdk.hasShielded]);
 * the native entry point is absent otherwise.
 */
suspend fun PlatformWalletManager.shieldedShieldPreflightWithP2pqkh(
    walletId: ByteArray,
    paymentAccount: Int = 0,
): ShieldedShieldPreflight = teardownGate.op {
    ShieldedShieldPreflight.decode(
        mapNativeErrors { ShieldP2pqkhNative.preflight(managerHandle, walletId, paymentAccount) },
    )
}

/**
 * [PlatformWalletManager.shieldedShield] spending from the P2PQKH addresses of
 * [paymentAccount] as well as its P2PKH ones: [amount] credits into the
 * wallet's own shielded pool. Every amount up to
 * [ShieldedShieldPreflight.maxShieldableCredits] is one this call can make
 * from the same cached balances. The manager's signer signs for the P2PKH
 * addresses; Rust signs for the P2PQKH ones and reads the mnemonic, through
 * the manager's resolver, only when one of them may be spent from. Port of
 * Swift's `shieldedShieldWithP2pqkh(walletId:shieldedAccount:paymentAccount:amount:maxFeeCredits:addressSigner:storage:)`.
 *
 * [maxFeeCredits] is the most the shield may keep for its fee, normally the
 * [ShieldedShieldPreflight.feeReserveCredits] the user saw. Rust plans the
 * inputs again when the shield runs, and one that would keep more throws
 * [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.AddressFeeAboveLimit]
 * with nothing signed or sent. Null sets no limit.
 *
 * Throws what [PlatformWalletManager.shieldedShield] throws, the unconfirmed
 * outcome included (do NOT retry). The balances of the addresses spent from
 * are not written back: complete a Platform address sync before the next
 * preflight. [refreshP2pqkhAddresses] alone does not update P2PKH balances. A
 * shield that completed after its caller was cancelled returns normally.
 * Blocks for the ~30s Halo 2 proof.
 *
 * Only meaningful on a shielded build ([org.dashfoundation.dashsdk.Sdk.hasShielded]);
 * the native entry point is absent otherwise.
 */
suspend fun PlatformWalletManager.shieldedShieldWithP2pqkh(
    walletId: ByteArray,
    amount: Long,
    shieldedAccount: Int = 0,
    paymentAccount: Int = 0,
    maxFeeCredits: Long? = null,
): Unit = teardownGate.opReturningCompletedResult {
    sendShieldWithP2pqkh(
        managerHandle, { signerHandle }, { mnemonicResolverHandle }, walletId, amount, shieldedAccount, paymentAccount,
        if (maxFeeCredits == null) ShieldFeeLimit.None else ShieldFeeLimit.Credits(maxFeeCredits, wantWaitResult = false),
        ShieldedWritesNative.Jni,
    )
}

/**
 * [shieldedShieldWithP2pqkh] within the fee limit [maxFeeCredits], with the evidence of its
 * wait: the same call, refusing, failing and succeeding exactly as it does. Its one step,
 * [WriteStep.Shield][org.dashfoundation.dashsdk.batch.WriteStep.Shield], holds what the wait established, or, when the wait
 * returned no verified result, names what the proved reads made afterwards showed:
 * - [AbsentWait.ProvedByLaterRead][org.dashfoundation.dashsdk.batch.AbsentWait.ProvedByLaterRead]: a proved block holds this call's own shield, with result code 0;
 * - [AbsentWait.EffectProvedByLaterRead][org.dashfoundation.dashsdk.batch.AbsentWait.EffectProvedByLaterRead]: only its effect was read, the nonces it signed used and the pool recording every
 *   nullifier of its bundle as spent.
 *
 * The limit is required here: the evidence form of the shield without one waits on
 * the bridging rule, as the reference Swift app always passes a limit. The evidence form of
 * Swift's
 * `shieldedShieldWithP2pqkh(walletId:shieldedAccount:paymentAccount:amount:maxFeeCredits:addressSigner:storage:)`.
 *
 * A returned result means the shield succeeded. A thrown error is the plain form's, and does not
 * by itself mean that nothing was sent: read its payment class
 * ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
 * [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable]) before shielding
 * again. The unconfirmed outcome
 * ([ShieldedSpendUnconfirmed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedSpendUnconfirmed])
 * must not be sent again, and a panic in the native call comes back as it. An evidence with no
 * steps means this call holds no result of a wait; it never means that nothing was sent.
 */
suspend fun PlatformWalletManager.shieldedShieldWithP2pqkhWithWaitResult(
    walletId: ByteArray,
    amount: Long,
    maxFeeCredits: Long,
    shieldedAccount: Int = 0,
    paymentAccount: Int = 0,
): WalletWriteEvidenceResult = teardownGate.opReturningCompletedResult {
    walletWriteEvidenceResult(
        sendShieldWithP2pqkh(
            managerHandle, { signerHandle }, { mnemonicResolverHandle }, walletId, amount, shieldedAccount,
            paymentAccount, ShieldFeeLimit.Credits(maxFeeCredits, wantWaitResult = true), ShieldedWritesNative.Jni,
        ),
    )
}
