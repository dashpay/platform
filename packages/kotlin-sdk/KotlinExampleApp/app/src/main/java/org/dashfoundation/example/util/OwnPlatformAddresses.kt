package org.dashfoundation.example.util

import kotlinx.coroutines.CancellationException
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.persistence.entities.PlatformAddressEntity
import org.dashfoundation.dashsdk.persistence.entities.PlatformP2pqkhAddressEntity
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.P2pqkhAddress
import org.dashfoundation.dashsdk.wallet.P2pqkhDefaults
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestination
import org.dashfoundation.dashsdk.wallet.p2pqkhAddressesToDerive
import org.dashfoundation.dashsdk.wallet.p2pqkhReceiveAddress

/**
 * Which of the wallet's own Platform addresses can be credited, as Rust
 * answered when asked for the wallet's post-quantum (P2PQKH) receive address
 * ([p2pqkhReceiveAddress]). Port of `OwnFundingRecipient.swift`.
 *
 * Rust decides which address type the network credits. It offers a P2PQKH
 * address only where credits can arrive at one (from protocol version 16),
 * and refuses with its own error code where the network does not have the
 * type. This reads that answer and decides nothing else.
 */
sealed interface OwnFundingRecipient {
    /** Rust has not answered yet. */
    data object Asking : OwnFundingRecipient

    /** Rust offers this address: credit it. */
    data class PostQuantum(val address: P2pqkhAddress) : OwnFundingRecipient

    /**
     * Rust refused because the network does not have post-quantum addresses:
     * credit one of the wallet's P2PKH addresses, as before version 16.
     */
    data object Classical : OwnFundingRecipient

    /**
     * Rust offered no address for another reason ([message]): the wallet
     * holds no unused one, or the network could not be asked. [canDerive]
     * when Rust says the wallet has addresses left to derive. No P2PKH
     * address is used instead: nothing says the network would credit it.
     */
    data class Unavailable(val message: String, val canDerive: Boolean) : OwnFundingRecipient

    companion object {
        /** Ask [wallet]'s Rust side; it may ask the network for its protocol version. */
        suspend fun ask(
            wallet: ManagedPlatformWallet,
            accountIndex: Int = P2pqkhDefaults.accountIndex,
        ): OwnFundingRecipient = ask(
            offer = { wallet.p2pqkhReceiveAddress(accountIndex) },
            addressesToDerive = { wallet.p2pqkhAddressesToDerive() },
        )

        /** [ask] over the two SDK calls it makes, for tests. */
        internal suspend fun ask(
            offer: suspend () -> P2pqkhAddress,
            addressesToDerive: suspend () -> Long,
        ): OwnFundingRecipient = try {
            PostQuantum(offer())
        } catch (e: CancellationException) {
            throw e
        } catch (_: DashSdkError.PlatformWallet.ProtocolVersionNotActive) {
            Classical
        } catch (e: DashSdkError.PlatformWallet.SdkPinnedBelowProtocolVersion) {
            // The SDK pin says nothing about which addresses the network credits.
            Unavailable(e.reason(), canDerive = false)
        } catch (e: Exception) {
            val missing = try {
                addressesToDerive()
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                0L
            }
            Unavailable(e.reason(), canDerive = missing > 0)
        }

        private fun Exception.reason(): String =
            (this as? DashSdkError)?.userMessage?.takeIf { it.isNotBlank() }
                ?: message
                ?: javaClass.simpleName
    }
}

/**
 * What Receive → Platform shows, read from Rust's answer and the P2PKH row
 * the wallet would receive at next. Port of Swift's `PlatformReceiveAddress`
 * (`OwnFundingRecipient.swift`). A P2PKH address is never shown in place of a
 * post-quantum one Rust could not offer.
 */
sealed interface PlatformReceiveAddress {
    /** Rust has not answered yet. */
    data object Asking : PlatformReceiveAddress

    /**
     * Receive at this post-quantum address; [retired] is the P2PKH address
     * the network no longer credits, when the wallet has one.
     */
    data class PostQuantum(val address: String, val retired: String?) : PlatformReceiveAddress

    /** Receive at the wallet's P2PKH address. */
    data class Classical(val row: PlatformAddressEntity) : PlatformReceiveAddress

    /** No address to receive at, and why. */
    data class Unavailable(val notice: String) : PlatformReceiveAddress

    companion object {
        const val NO_CLASSICAL_ADDRESS =
            "No Platform receive address available yet — create a wallet with Platform address persistence."

        fun of(recipient: OwnFundingRecipient, classical: PlatformAddressEntity?): PlatformReceiveAddress =
            when (recipient) {
                OwnFundingRecipient.Asking -> Asking
                is OwnFundingRecipient.PostQuantum -> PostQuantum(recipient.address.bech32m, classical?.address)
                OwnFundingRecipient.Classical ->
                    classical?.let(::Classical) ?: Unavailable(NO_CLASSICAL_ADDRESS)
                is OwnFundingRecipient.Unavailable -> Unavailable(
                    "The wallet has no post-quantum Platform address to receive at: ${recipient.message}",
                )
            }
    }
}

/**
 * The address a shielded identity creation names for its value should the
 * creation fail. Port of `ShieldedCreationFallbackAddress.swift`: Rust
 * decides the address type, this copies the bytes of the address it named.
 */
sealed interface ShieldedCreationFallback {
    /** `PlatformAddress` storage bytes to hand to the SDK. */
    data class Use(val destination: PlatformAddressDestination) : ShieldedCreationFallback

    /** No address: nothing is sent, and this is why. */
    data class Refuse(val reason: String) : ShieldedCreationFallback

    companion object {
        const val NO_CLASSICAL_ADDRESS =
            "This wallet has no Platform-payment address for the required creation-failure fallback, " +
                "so nothing was sent."

        /** [rows] are the wallet's P2PKH rows, used only where the network has no post-quantum addresses. */
        fun of(recipient: OwnFundingRecipient, rows: List<PlatformAddressEntity>): ShieldedCreationFallback =
            when (recipient) {
                is OwnFundingRecipient.PostQuantum -> Use(recipient.address.destination)
                OwnFundingRecipient.Classical ->
                    rows.minWithOrNull(compareBy({ it.accountIndex }, { it.addressIndex }))
                        ?.let { Use(it.destination()) }
                        ?: Refuse(NO_CLASSICAL_ADDRESS)
                is OwnFundingRecipient.Unavailable -> Refuse(
                    "No fallback address for a failed creation, so nothing was sent: ${recipient.message}" +
                        if (recipient.canDerive) {
                            " Derive the wallet's post-quantum addresses first " +
                                "(Wallet → Platform Balance → Post-Quantum Addresses)."
                        } else {
                            ""
                        },
                )
                OwnFundingRecipient.Asking ->
                    Refuse("The fallback address for a failed creation is not known yet, so nothing was sent.")
            }
    }
}

/** The stored row's address as the calls that pay a Platform address take it. */
fun PlatformAddressEntity.destination(): PlatformAddressDestination =
    PlatformAddressDestination(byteArrayOf(addressType.toByte()) + addressHash)

/**
 * The credits of the wallet's post-quantum addresses, as its stored rows hold
 * them. Port of Swift's `WalletBalanceCardState.PostQuantum`.
 *
 * @property proven the credits proofs have shown.
 * @property unprovenAddresses the addresses no proof has spoken for yet.
 */
data class PostQuantumBalance(val proven: Long, val unprovenAddresses: Int) {
    val isComplete: Boolean get() = unprovenAddresses == 0
    val isKnownZero: Boolean get() = isComplete && proven == 0L

    /** The amount to show, or null: a partial positive sum is useful, a partial zero is unknown. */
    val shownAmount: Long? get() = proven.takeIf { it > 0 || isComplete }

    /**
     * Whether these addresses hold nothing for sure: proven, or [recipient]
     * says the network has no such addresses, so none can hold credits.
     */
    fun holdsNothing(recipient: OwnFundingRecipient): Boolean =
        recipient == OwnFundingRecipient.Classical || isKnownZero

    /** Whether the wallet card shows this balance; an unknown one only once Rust has answered. */
    fun isShown(recipient: OwnFundingRecipient): Boolean =
        !holdsNothing(recipient) && (proven > 0 || recipient != OwnFundingRecipient.Asking)

    companion object {
        fun of(rows: List<PlatformP2pqkhAddressEntity>): PostQuantumBalance = PostQuantumBalance(
            proven = rows.sumOf { it.balance ?: 0L },
            unprovenAddresses = rows.count { it.balance == null },
        )
    }
}

/**
 * The credits one Platform payment account holds over both of its address
 * types, for a screen to show and to offer the account by. Port of
 * `PlatformAccountFunds` in `OwnPlatformFunds.swift`. Both parts are what the
 * wallet last saw; which addresses a spend draws from is Rust's.
 */
data class PlatformAccountFunds(val accountIndex: Int, val classical: Long, val postQuantum: Long) {
    val total: Long get() = classical + postQuantum

    companion object {
        /**
         * The accounts holding credits, by index. An address of either type
         * below [minInput] is left out: Rust's selection does not spend from
         * it. Neither does one whose balance is not proven yet, which counts
         * with the next sync, as a P2PKH address does.
         */
        fun of(
            classical: List<PlatformAddressEntity>,
            postQuantum: List<PlatformP2pqkhAddressEntity>,
            minInput: Long = 0L,
        ): List<PlatformAccountFunds> {
            val classicalSums = classical.filter { it.balance >= minInput }
                .groupBy({ it.accountIndex }, { it.balance })
            val postQuantumSums = postQuantum.filter { (it.balance ?: 0L) >= minInput }
                .groupBy({ it.accountIndex.toInt() }, { it.balance ?: 0L })
            return (classicalSums.keys + postQuantumSums.keys).sorted()
                .map { PlatformAccountFunds(it, classicalSums[it].orEmpty().sum(), postQuantumSums[it].orEmpty().sum()) }
                .filter { it.total > 0 }
        }
    }
}

/**
 * A Platform address recipient as a person types it. Port of
 * `PlatformRecipientInput.swift`. Only the form is read here: which address
 * types the network credits is Rust's decision when the payment is submitted.
 */
object PlatformRecipientInput {
    private const val P2PKH_STORAGE_TYPE: Byte = 0
    private val bareHash = Regex("[0-9a-fA-F]{40}")

    /**
     * The address [text] names on [network], or null when it names none
     * there: a bech32m Platform address of any type, which Rust reads
     * through [parse], or the older bare 20-byte hash in hex, which names a
     * P2PKH address.
     */
    fun destination(
        text: String,
        network: Network,
        parse: (String, Network) -> DashAddressType = { input, on -> DashAddress.parse(input, on) },
    ): PlatformAddressDestination? {
        val trimmed = text.trim()
        if (bareHash.matches(trimmed)) {
            return PlatformAddressDestination(byteArrayOf(P2PKH_STORAGE_TYPE) + trimmed.hexToBytes())
        }
        return (parse(trimmed, network) as? DashAddressType.Platform)?.destination
    }
}
