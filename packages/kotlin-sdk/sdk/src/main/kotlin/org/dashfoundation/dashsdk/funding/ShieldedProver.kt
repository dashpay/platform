package org.dashfoundation.dashsdk.funding

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.FundingNative
import org.dashfoundation.dashsdk.ffi.NativeLoader

/**
 * Thin wrapper over the process-global shielded-funding support JNI
 * surface (`FundingNative`) — the Halo 2 prover warm-up / readiness probe
 * that backs the shielded funding screens' prover-status indicator.
 *
 * The shielded fee estimator lives on
 * [org.dashfoundation.dashsdk.wallet.PlatformWalletManager.estimateShieldedFee]
 * (it resolves the manager's network-tracked platform version, so it needs
 * the manager handle); only its [FeeKind] selector is declared here.
 *
 * Only meaningful on a shielded build
 * ([org.dashfoundation.dashsdk.Sdk.hasShielded]); the caller must gate on
 * that before use. Neither call needs a manager: an app may warm the key up
 * as its first SDK call.
 */
object ShieldedProver {

    /**
     * Fee-kind selector for
     * [org.dashfoundation.dashsdk.wallet.PlatformWalletManager.estimateShieldedFee].
     */
    enum class FeeKind(val raw: Int) {
        /** ShieldedTransfer / Shield (the base flat fee). */
        TransferOrShield(0),

        /** Unshield (base + the flat balance-to-address output cost). */
        Unshield(1),

        /**
         * ShieldedWithdrawal (base + the flat Core withdrawal-document cost and, from protocol
         * version 16, the charge for the quorum's threshold signature).
         */
        Withdrawal(2),

        /**
         * ShieldFromIdentity (Type 21): the conservative complete-fee floor
         * (`compute_shielded_identity_balance_write_fee`: compute + note storage
         * allowance + identity write allowance) consensus requires the identity
         * to hold on top of the amount. The exact fee is metered through GroveDB
         * against the identity balance at execution. Backs
         * [org.dashfoundation.dashsdk.wallet.PlatformWalletManager.shieldedShieldFromIdentity].
         */
        ShieldFromIdentity(3),

        /**
         * IdentityTopUpFromShieldedPool (Type 22): base plus the flat
         * identity-balance write cost, carved from the value balance like
         * the other pool-paid kinds. Backs
         * [org.dashfoundation.dashsdk.wallet.PlatformWalletManager.shieldedIdentityTopUpFromPool].
         */
        IdentityTopUpFromPool(4),

        /**
         * TokenPurchaseFromShieldedPool (Type 28): the fee a purchase paid
         * from one or two notes adds on top of the price
         * (`compute_token_purchase_from_pool_fee`); more notes raise it.
         * Backs
         * [org.dashfoundation.dashsdk.wallet.PlatformWalletManager.shieldedTokenPurchaseFromPool].
         * Swift: `ShieldedFeeKind.tokenPurchaseFromPool`.
         */
        TokenPurchaseFromPool(5),
    }

    /**
     * Build the Halo 2 proving key in the background (~30s) and return once it is built: port
     * of Swift `PlatformWalletManager.warmUpShieldedProver()`. A call made during the build
     * waits for it, and later calls return at once. A build that fails is logged and leaves
     * [isReady] false; the next shielded send builds the key.
     */
    suspend fun warmUp() = withContext(Dispatchers.IO) {
        NativeLoader.ensureLoaded()
        mapNativeErrors { FundingNative.warmUpProver() }
    }

    /** Whether the Halo 2 proving key is already built. */
    suspend fun isReady(): Boolean = withContext(Dispatchers.IO) {
        NativeLoader.ensureLoaded()
        mapNativeErrors { FundingNative.proverIsReady() }
    }
}
