package org.dashfoundation.example.ui.funding

import kotlinx.coroutines.CancellationException
import org.dashfoundation.dashsdk.persistence.entities.PlatformAddressEntity
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.P2pqkhAddressRecord
import org.dashfoundation.dashsdk.wallet.P2pqkhDefaults
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestination
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestinationFunding
import org.dashfoundation.example.services.assetlock.AddressFundFromAssetLockController
import org.dashfoundation.example.util.OwnFundingRecipient
import org.dashfoundation.example.util.destination

/**
 * The address of this wallet a funding from Core credits, on Platform payment
 * account [accountIndex]. ← Swift `FundFromAssetLockPlatformAddressView.resolvedRecipient`.
 *
 * @property text the address as the user sees it.
 * @property hash the address's hash: 20 bytes, or 32 for a post-quantum one.
 */
internal class OwnFundingTarget(
    val accountIndex: Int,
    val destination: PlatformAddressDestination,
    val text: String,
    val hash: ByteArray,
    val isPostQuantum: Boolean,
) {
    /** The storage type byte Rust wrote first; the funding slot carries it. */
    val type: Int get() = destination.storageBytes.first().toInt()

    /** The one recipient, credited with all that the lock holds after the fee. */
    val fundings: List<PlatformAddressDestinationFunding>
        get() = listOf(PlatformAddressDestinationFunding(destination, credits = null))

    /**
     * The credits this address holds once the funding returned [updates], or
     * null when nothing establishes them. The updates list P2PKH addresses
     * only; a post-quantum address's balance is read with [records], from what
     * the wallet recorded by then. The funding went through, so a read that
     * fails shows no balance and never turns it into a failure.
     */
    suspend fun balanceAfter(
        updates: List<ManagedPlatformWallet.UpdatedBalance>,
        records: suspend () -> List<P2pqkhAddressRecord>,
    ): Long? {
        if (!isPostQuantum) return AddressFundFromAssetLockController.reportedBalance(hash, updates)
        return try {
            records().firstOrNull { it.address.hash.contentEquals(hash) }?.funds?.balance
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            null
        }
    }

    companion object {
        /**
         * The address to fund, by Rust's answer for its default account: the
         * post-quantum one it offers there, or, where it says the network has
         * no such addresses, the first unused P2PKH one of [rows] with no
         * balance. Null while there is no answer or no such address.
         */
        fun of(
            recipient: OwnFundingRecipient,
            rows: List<PlatformAddressEntity>,
            defaultAccountIndex: () -> Int = { P2pqkhDefaults.accountIndex },
        ): OwnFundingTarget? = when (recipient) {
            is OwnFundingRecipient.PostQuantum -> OwnFundingTarget(
                accountIndex = defaultAccountIndex(),
                destination = recipient.address.destination,
                text = recipient.address.bech32m,
                hash = recipient.address.hash,
                isPostQuantum = true,
            )
            OwnFundingRecipient.Classical -> rows
                .filter { !it.isUsed && it.balance == 0L }
                .minWithOrNull(compareBy({ it.accountIndex }, { it.addressIndex }))
                ?.let {
                    OwnFundingTarget(it.accountIndex, it.destination(), it.address, it.addressHash, isPostQuantum = false)
                }
            OwnFundingRecipient.Asking, is OwnFundingRecipient.Unavailable -> null
        }
    }
}
