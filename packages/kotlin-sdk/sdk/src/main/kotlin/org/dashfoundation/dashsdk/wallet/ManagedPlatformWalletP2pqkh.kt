package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.sendWithWaitResult
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.ffi.P2pqkhNative
import org.json.JSONArray
import org.json.JSONObject

// The wallet's own post-quantum (P2PQKH, `dash1q…`) Platform addresses. Port
// of `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/ManagedPlatformAddressWalletP2pqkh.swift`.
//
// They stand beside the P2PKH ones: `addressesWithBalances()` leaves them
// out, `totalCredits()` counts them. A wallet holds such addresses only on a
// manager built to store them (`PlatformWalletManager(storesP2pqkhAddresses
// = true)`). On any other the list is empty, the balance is zero, and the
// calls that count or derive addresses throw the storage-unsupported error.
//
// Every level of their derivation path is hardened, so the wallet cannot
// extend them without its mnemonic, and it does so in groups. A balance sync
// can therefore mark an address used and cannot derive the ones after it. A
// host hands the wallet its mnemonic for that once when the wallet is
// restored and once each time it is unlocked, with the one call that finds
// every address (`PlatformWalletManagerP2pqkhDiscovery.kt`):
//
//     val found = manager.discoverP2pqkhAddresses(wallet.walletId)
//     if (!found.showsEveryCredit) { /* say that the balance may be missing credits */ }
//
// Rust derives what is missing, syncs, and does both again until nothing is
// missing. A host never loops over `deriveP2pqkhAddresses` and a sync itself.
// `p2pqkhAddressesToDerive` and `deriveP2pqkhAddresses` stay for a screen
// that needs an address now and finds none to receive at. How many
// addresses, which keys and which address comes next are all
// `platform-wallet`'s to decide; this file copies values.

/**
 * One P2PQKH address in each form it is used in, as Rust writes it out. A
 * host that kept one (a bridge that handed it to its own caller, say)
 * rebuilds it with this constructor; only [hash] reaches Rust again, in
 * [refreshP2pqkhAddresses].
 *
 * @property destination the address as the calls that pay a Platform
 *   address take it.
 * @property bech32m the text to show or share, on the wallet's network
 *   (`dash1q…`, `tdash1q…`), written by Rust.
 */
class P2pqkhAddress(
    hash: ByteArray,
    val destination: PlatformAddressDestination,
    val bech32m: String,
) {
    private val hashBytes = hash.copyOf()

    init {
        require(hashBytes.size == 32) { "a P2PQKH address hash is 32 bytes, got ${hashBytes.size}" }
    }

    /** The 32-byte hash, as the stored row holds it; a copy. */
    val hash: ByteArray get() = hashBytes.copyOf()

    override fun equals(other: Any?): Boolean =
        other is P2pqkhAddress && hashBytes.contentEquals(other.hashBytes) &&
            destination == other.destination && bech32m == other.bech32m

    override fun hashCode(): Int = hashBytes.contentHashCode()

    override fun toString(): String = "P2pqkhAddress($bech32m)"
}

/**
 * What the last proof the wallet has for a P2PQKH address showed.
 *
 * @property nonce the nonce of that state; [asOfHeight] speaks for the
 *   balance, not for this nonce.
 * @property asOfHeight the Platform block height the balance is current as of.
 */
data class P2pqkhFunds(val balance: Long, val nonce: Long, val asOfHeight: Long)

/**
 * One of the wallet's P2PQKH addresses: where its key is derived and what
 * Platform is proven to hold for it. Port of Swift's `P2pqkhAddressRecord`.
 *
 * @property accountIndex the Platform payment account, the `account'` level.
 * @property keyClass the `key_class'` level of the path.
 * @property keyType the key type (`KeyType` raw value), the `key_type'` level.
 * @property addressIndex the `index'` level of the path.
 * @property funds null until a proof has spoken for the address: not known,
 *   which is not zero.
 * @property isUsed whether the address is known to have held credits.
 */
data class P2pqkhAddressRecord(
    val address: P2pqkhAddress,
    val accountIndex: Long,
    val keyClass: Long,
    val keyType: Int,
    val addressIndex: Long,
    val funds: P2pqkhFunds?,
    val isUsed: Boolean,
)

/**
 * The credits of the wallet's P2PQKH addresses as far as proofs have spoken
 * for them: what the wallet last saw, not a current total.
 *
 * @property proven the sum of the balances last proven.
 * @property unprovenAddresses how many addresses no proof has spoken for
 *   yet; they may hold credits [proven] leaves out.
 */
data class P2pqkhBalance(val proven: Long, val unprovenAddresses: Long)

/**
 * The full-balance withdrawal preflight with P2PQKH addresses counted
 * ([preflightWithdrawalWithP2pqkh]). Port of the fields Swift's
 * `WithdrawalPreflight` carries for it.
 */
data class P2pqkhWithdrawalPreflight(
    val canWithdraw: Boolean,
    /** What the chain would pay out; 0 unless [canWithdraw]. */
    val netWithdrawable: Long,
    /** The transition fee reserved; 0 unless [canWithdraw]. */
    val estimatedFee: Long,
    /** Rust's reason when nothing can be withdrawn; null otherwise. */
    val reason: String?,
)

/** The key type and account Rust uses unless asked for others, read from Rust once. */
object P2pqkhDefaults {
    private val defaults: LongArray by lazy { P2pqkhNative.defaults() }

    /** `PLATFORM_WALLET_DEFAULT_P2PQKH_KEY_TYPE`. */
    val keyType: Int get() = defaults[0].toInt()

    /** `PLATFORM_WALLET_DEFAULT_P2PQKH_ACCOUNT`. */
    val accountIndex: Int get() = defaults[1].toInt()
}

/** Decodes the JSON `P2pqkhNative` returns. Internal; tested on the JVM. */
internal object P2pqkhCodec {
    fun address(value: JSONObject): P2pqkhAddress = P2pqkhAddress(
        hash = value.getString("hash").hexBytes(),
        destination = PlatformAddressDestination(value.getString("storageBytes").hexBytes()),
        bech32m = value.getString("bech32m"),
    )

    fun addresses(json: String): List<P2pqkhAddress> {
        val rows = JSONArray(json)
        return (0 until rows.length()).map { address(rows.getJSONObject(it)) }
    }

    fun records(json: String): List<P2pqkhAddressRecord> {
        val rows = JSONArray(json)
        return (0 until rows.length()).map { index ->
            val row = rows.getJSONObject(index)
            val funds = if (row.isNull("funds")) {
                null
            } else {
                row.getJSONObject("funds").let {
                    P2pqkhFunds(it.getLong("balance"), it.getLong("nonce"), it.getLong("asOfHeight"))
                }
            }
            P2pqkhAddressRecord(
                address = address(row.getJSONObject("address")),
                accountIndex = row.getLong("accountIndex"),
                keyClass = row.getLong("keyClass"),
                keyType = row.getInt("keyType"),
                addressIndex = row.getLong("addressIndex"),
                funds = funds,
                isUsed = row.getBoolean("isUsed"),
            )
        }
    }

    fun preflight(json: String): P2pqkhWithdrawalPreflight {
        val value = JSONObject(json)
        return P2pqkhWithdrawalPreflight(
            canWithdraw = value.getBoolean("canWithdraw"),
            netWithdrawable = value.getLong("netWithdrawable"),
            estimatedFee = value.getLong("estimatedFee"),
            reason = if (value.isNull("reason")) null else value.getString("reason"),
        )
    }

    /**
     * What `P2pqkhNative.discover` returns:
     * `{"end","derived","passes","showsEveryCredit"}`. `showsEveryCredit` is
     * true only for a JSON `true`: missing, null or of another type it reads
     * as false, so a balance is never shown as whole on a field that could
     * not be read. Nor is it true beside an end Kotlin does not know.
     */
    fun discovery(json: String): P2pqkhDiscovery {
        val value = JSONObject(json)
        // Read as a Long: narrowing a number past an Int could land on a
        // known end, and an end Kotlin does not know must not read as one.
        val raw = value.getLong("end")
        val end = if (raw == raw.toInt().toLong()) {
            P2pqkhDiscoveryEnd.fromRaw(raw.toInt())
        } else {
            P2pqkhDiscoveryEnd.NOT_ENDED
        }
        return P2pqkhDiscovery(
            end = end,
            derived = value.getLong("derived"),
            passes = value.getInt("passes"),
            showsEveryCredit = value.opt("showsEveryCredit") == true && end != P2pqkhDiscoveryEnd.NOT_ENDED,
        )
    }

    /** [hashes] end to end, as `P2pqkhNative.refresh` and `P2pqkhNative.addressForms` take them. */
    fun pack(hashes: List<ByteArray>): ByteArray {
        val packed = ByteArray(hashes.size * 32)
        hashes.forEachIndexed { index, hash ->
            require(hash.size == 32) { "a P2PQKH address hash is 32 bytes, got ${hash.size}" }
            hash.copyInto(packed, index * 32)
        }
        return packed
    }

    private fun String.hexBytes(): ByteArray {
        require(length % 2 == 0) { "odd-length hex" }
        return ByteArray(length / 2) { substring(it * 2, it * 2 + 2).toInt(16).toByte() }
    }
}

/**
 * Every P2PQKH address the wallet holds, with what Platform is proven to hold
 * for each. No network call and no mnemonic. Port of Swift's `p2pqkhAddresses()`.
 */
suspend fun ManagedPlatformWallet.p2pqkhAddresses(): List<P2pqkhAddressRecord> = gate.op {
    P2pqkhCodec.records(mapNativeErrors { P2pqkhNative.addresses(handle) })
}

/**
 * The addresses with these 32-byte [hashes], in that order, written out by
 * Rust on the wallet's network: for the rows of
 * `PlatformP2pqkhAddressDao.observeByWallet`, which hold the hash alone. They
 * include the addresses the wallet stores only to notice when they are paid,
 * which [p2pqkhAddresses] leaves out until then. So use them to watch for
 * payments, and offer the address of [p2pqkhReceiveAddress] to be paid at. Does
 * not say whether the wallet holds an address. No network call and no mnemonic.
 * Port of Swift's `p2pqkhAddressForms(hashes:)`.
 */
suspend fun ManagedPlatformWallet.p2pqkhAddressForms(hashes: List<ByteArray>): List<P2pqkhAddress> = gate.op {
    val packed = P2pqkhCodec.pack(hashes)
    P2pqkhCodec.addresses(mapNativeErrors { P2pqkhNative.addressForms(handle, packed) })
}

/** The credits of the wallet's P2PQKH addresses as far as proofs have spoken. Port of Swift's `p2pqkhBalance()`. */
suspend fun ManagedPlatformWallet.p2pqkhBalance(): P2pqkhBalance = gate.op {
    val pair = mapNativeErrors { P2pqkhNative.balance(handle) }
    P2pqkhBalance(proven = pair[0], unprovenAddresses = pair[1])
}

/**
 * The addresses whose proven state or used marker the wallet holds and the
 * store does not, because a write of it failed; [refreshP2pqkhAddresses]
 * writes their rows again. Empty after a restart. Port of Swift's
 * `p2pqkhAddressesAwaitingStorage()`.
 */
suspend fun ManagedPlatformWallet.p2pqkhAddressesAwaitingStorage(): List<P2pqkhAddress> = gate.op {
    P2pqkhCodec.addresses(mapNativeErrors { P2pqkhNative.awaitingStorage(handle) })
}

/**
 * The address to receive at next in Platform payment account
 * [accountIndex]: the lowest derived one not known to have held credits.
 * Nothing is derived. Throws when the wallet holds no unused address of the
 * key type in the account ([deriveP2pqkhAddresses], then ask again), and on
 * a network shown to run a protocol version before 16, which has no such
 * addresses; Rust may ask the network for its version. Port of Swift's
 * `p2pqkhReceiveAddress(accountIndex:keyType:)`.
 */
suspend fun ManagedPlatformWallet.p2pqkhReceiveAddress(
    accountIndex: Int = P2pqkhDefaults.accountIndex,
    keyType: Int = P2pqkhDefaults.keyType,
): P2pqkhAddress = gate.op {
    P2pqkhCodec.address(JSONObject(mapNativeErrors { P2pqkhNative.receiveAddress(handle, accountIndex, keyType) }))
}

/**
 * How many P2PQKH addresses the wallet should hold and does not: those of
 * [keyType], and those missing from its addresses of other key types. Above
 * zero, [deriveP2pqkhAddresses] derives them. No mnemonic and no network
 * call. For a screen that shows the count or needs an address now: at
 * restore and at unlock call [discoverP2pqkhAddresses], which asks this
 * itself. Port of Swift's `p2pqkhAddressesToDerive(keyType:)`.
 */
suspend fun ManagedPlatformWallet.p2pqkhAddressesToDerive(keyType: Int = P2pqkhDefaults.keyType): Long = gate.op {
    mapNativeErrors { P2pqkhNative.addressesToDerive(handle, keyType) }
}

/**
 * Derive the P2PQKH addresses the wallet should hold and does not, store
 * them, and return the new ones. Rust reads the mnemonic through
 * [resolverHandle] (`PlatformWalletManager.mnemonicResolverHandle`) for this
 * call only when an address is missing, so call it while the mnemonic can
 * be read. A failure to store the addresses fails the call, and the same
 * call derives them again. Port of Swift's `deriveP2pqkhAddresses(keyType:storage:)`.
 *
 * For a screen that needs an address now. It derives one group and runs no
 * sync, so it does not find the addresses past a used group: at restore and
 * at unlock call [discoverP2pqkhAddresses] instead, and do not loop over
 * this and a sync.
 */
suspend fun ManagedPlatformWallet.deriveP2pqkhAddresses(
    resolverHandle: Long,
    keyType: Int = P2pqkhDefaults.keyType,
): List<P2pqkhAddressRecord> = gate.op {
    P2pqkhCodec.records(mapNativeErrors { P2pqkhNative.derive(handle, keyType, resolverHandle) })
}

/**
 * Ask Platform, with a proof, what [addresses] hold now, store the answer,
 * and return the rows recorded, in no given order. The node asked learns
 * that the addresses belong together. Throws, naming no address to the
 * network, when the wallet does not hold one of them. Port of Swift's
 * `refreshP2pqkhAddresses(_:)`.
 */
suspend fun ManagedPlatformWallet.refreshP2pqkhAddresses(
    addresses: List<P2pqkhAddress>,
): List<P2pqkhAddressRecord> = gate.op {
    P2pqkhCodec.records(mapNativeErrors { P2pqkhNative.refresh(handle, P2pqkhCodec.pack(addresses.map { it.hash })) })
}

/**
 * Transfer credits to [destinations], spending from the wallet's P2PQKH
 * addresses as well as its P2PKH ones. [inputs] null lets Rust choose among
 * both kinds in [accountIndex]; otherwise each row's credits come from the
 * address it names. [signerHandle] signs for the P2PKH addresses; the
 * P2PQKH ones are signed for in Rust with keys derived through
 * [resolverHandle]. Returns the P2PKH addresses that changed, never a P2PQKH
 * one: read [p2pqkhAddresses] after the call. Port of Swift's
 * `transferWithP2pqkh(accountIndex:inputs:destinations:signer:storage:)`.
 */
suspend fun ManagedPlatformWallet.transferWithP2pqkh(
    accountIndex: Int,
    inputs: List<PlatformAddressDestinationCredit>?,
    destinations: List<PlatformAddressDestinationCredit>,
    signerHandle: Long,
    resolverHandle: Long,
): List<ManagedPlatformWallet.UpdatedBalance> = gate.opReturningCompletedResult {
    val blob = mapNativeErrors {
        P2pqkhNative.transfer(
            handle,
            accountIndex,
            inputs?.let(::encodeDestinationCredits),
            encodeDestinationCredits(destinations),
            signerHandle,
            resolverHandle,
        )
    }
    readingPaidOutput("the address changeset") { decodeChangesetRows(blob) }
}

/**
 * Withdraw everything [accountIndex] can withdraw, from its P2PQKH addresses
 * as well as its P2PKH ones, to [coreAddress]. Preflight with
 * [preflightWithdrawalWithP2pqkh] at the same rate. Signers and the returned
 * balances as in [transferWithP2pqkh]. Port of Swift's
 * `withdrawWithP2pqkh(accountIndex:coreAddress:coreFeePerByte:signer:storage:)`.
 */
suspend fun ManagedPlatformWallet.withdrawWithP2pqkh(
    accountIndex: Int,
    coreAddress: String,
    coreFeePerByte: Int,
    signerHandle: Long,
    resolverHandle: Long,
): List<ManagedPlatformWallet.UpdatedBalance> = gate.opReturningCompletedResult {
    val blob = mapNativeErrors {
        P2pqkhNative.withdraw(handle, accountIndex, null, coreAddress, coreFeePerByte, signerHandle, resolverHandle)
    }
    readingPaidOutput("the address changeset") { decodeChangesetRows(blob) }
}

/**
 * Withdraw everything as above, with a limit on the fee: [maxFeeCredits] is
 * normally the [P2pqkhWithdrawalPreflight.estimatedFee] the user saw. Rust
 * plans the withdrawal again when it runs, and one that would keep more for
 * its fee throws
 * [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.AddressFeeAboveLimit]
 * with nothing signed or sent. The signer and the mnemonic resolver are those
 * of the manager this wallet came from. Port of the `maxFeeCredits` argument of Swift's
 * `withdrawWithP2pqkh(accountIndex:coreAddress:coreFeePerByte:maxFeeCredits:signer:storage:)`.
 */
suspend fun ManagedPlatformWallet.withdrawWithP2pqkh(
    accountIndex: Int,
    coreAddress: String,
    coreFeePerByte: Int,
    maxFeeCredits: Long,
): List<ManagedPlatformWallet.UpdatedBalance> = gate.opReturningCompletedResult {
    sendWithdrawalWithinFeeLimit(
        handle, accountIndex, coreAddress, coreFeePerByte, maxFeeCredits, ownSignerHandle(), ownResolverHandle(), null,
        PlatformAddressWritesNative.Jni,
    )
}

/**
 * [withdrawWithP2pqkh] within a fee limit, with the evidence of its wait beside the updated
 * balances: the same call, refusing, failing and succeeding exactly as it does. Its one step,
 * [WriteStep.AddressCreditWithdrawal][org.dashfoundation.dashsdk.batch.WriteStep.AddressCreditWithdrawal],
 * holds what the wait established, or, when the wait returned no verified result,
 * [AbsentWait.ProvedByLaterRead][org.dashfoundation.dashsdk.batch.AbsentWait.ProvedByLaterRead]:
 * a proved block made afterwards holds this call's own withdrawal, with result code 0. Only such a
 * block shows it executed, so this write gives no other absent reason. The evidence form of
 * Swift's `withdrawWithP2pqkh(accountIndex:coreAddress:coreFeePerByte:maxFeeCredits:signer:storage:)`.
 *
 * A returned result means the withdrawal succeeded. A thrown error is the plain form's, and does
 * not by itself mean that nothing was sent: read its payment class
 * ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
 * [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable]) before withdrawing
 * again. A panic in the native call is such an error, possibly sent
 * ([TransactionBroadcastUnconfirmed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed]).
 * An evidence with no steps means this call holds no result of a wait; it never means that
 * nothing was sent. A withdrawal that completed after the caller was cancelled still returns its
 * result.
 */
suspend fun ManagedPlatformWallet.withdrawWithP2pqkhWithWaitResult(
    accountIndex: Int,
    coreAddress: String,
    coreFeePerByte: Int,
    maxFeeCredits: Long,
): WalletWriteResult<List<ManagedPlatformWallet.UpdatedBalance>> = gate.opReturningCompletedResult {
    sendWithWaitResult { out ->
        sendWithdrawalWithinFeeLimit(
            handle, accountIndex, coreAddress, coreFeePerByte, maxFeeCredits, ownSignerHandle(), ownResolverHandle(),
            out, PlatformAddressWritesNative.Jni,
        )
    }
}

/** The manager's signer, read inside the gate. */
private fun ManagedPlatformWallet.ownSignerHandle(): Long =
    checkNotNull(managerSignerHandle) { "this wallet has no manager signer" }()

/** The manager's mnemonic resolver, read inside the gate. */
private fun ManagedPlatformWallet.ownResolverHandle(): Long =
    checkNotNull(managerMnemonicResolverHandle) { "this wallet has no manager resolver" }()

/**
 * Withdraw the credits [inputs] name, each from the address its row names,
 * P2PQKH or P2PKH, to [coreAddress]. The first input in canonical address
 * order (P2PKH before P2PQKH) must hold the Platform fee on top. Port of
 * Swift's `withdrawWithP2pqkh(accountIndex:coreAddress:inputs:coreFeePerByte:signer:storage:)`.
 */
suspend fun ManagedPlatformWallet.withdrawWithP2pqkh(
    accountIndex: Int,
    coreAddress: String,
    inputs: List<PlatformAddressDestinationCredit>,
    coreFeePerByte: Int,
    signerHandle: Long,
    resolverHandle: Long,
): List<ManagedPlatformWallet.UpdatedBalance> = gate.opReturningCompletedResult {
    val blob = mapNativeErrors {
        P2pqkhNative.withdraw(
            handle,
            accountIndex,
            encodeDestinationCredits(inputs),
            coreAddress,
            coreFeePerByte,
            signerHandle,
            resolverHandle,
        )
    }
    readingPaidOutput("the address changeset") { decodeChangesetRows(blob) }
}

/**
 * Withdraw exactly [amountCredits] to [coreAddress], Rust choosing among
 * the account's P2PQKH addresses as well as its P2PKH ones. An amount the
 * account can not meet throws
 * [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.WithdrawalAmountOutOfRange]
 * before anything is signed. Port of Swift's
 * `withdrawWithP2pqkh(accountIndex:coreAddress:amountCredits:coreFeePerByte:signer:storage:)`.
 */
suspend fun ManagedPlatformWallet.withdrawWithP2pqkh(
    accountIndex: Int,
    coreAddress: String,
    amountCredits: Long,
    coreFeePerByte: Int,
    signerHandle: Long,
    resolverHandle: Long,
): List<ManagedPlatformWallet.UpdatedBalance> = gate.opReturningCompletedResult {
    val blob = mapNativeErrors {
        P2pqkhNative.withdrawAmount(
            handle,
            accountIndex,
            amountCredits,
            coreAddress,
            coreFeePerByte,
            signerHandle,
            resolverHandle,
        )
    }
    readingPaidOutput("the address changeset") { decodeChangesetRows(blob) }
}

/**
 * Preflight the full-balance [withdrawWithP2pqkh]: what it would withdraw
 * and the fee, with the addresses of both kinds counted. No mnemonic is read
 * and nothing is signed; [signerHandle] is the one the withdrawal will be
 * given (Rust asks it which P2PKH addresses it can sign for). One proof
 * query. Port of Swift's `preflightWithdrawalWithP2pqkh(accountIndex:coreFeePerByte:signer:)`.
 */
suspend fun ManagedPlatformWallet.preflightWithdrawalWithP2pqkh(
    accountIndex: Int,
    coreFeePerByte: Int,
    signerHandle: Long,
): P2pqkhWithdrawalPreflight = gate.op {
    P2pqkhCodec.preflight(
        mapNativeErrors { P2pqkhNative.preflightWithdrawal(handle, accountIndex, coreFeePerByte, signerHandle) },
    )
}

/**
 * Preflight the amount [withdrawWithP2pqkh]: as [preflightWithdrawal] with
 * `amountCredits`, with the addresses of both kinds counted. Port of Swift's
 * `preflightWithdrawalWithP2pqkh(accountIndex:amountCredits:coreFeePerByte:signer:)`.
 */
suspend fun ManagedPlatformWallet.preflightWithdrawalWithP2pqkh(
    accountIndex: Int,
    amountCredits: Long,
    coreFeePerByte: Int,
    signerHandle: Long,
): WithdrawalAmountPreflight = gate.op {
    WithdrawalAmountPreflight.decode(
        mapNativeErrors {
            P2pqkhNative.preflightWithdrawalAmount(handle, accountIndex, amountCredits, coreFeePerByte, signerHandle)
        },
    )
}
