package org.dashfoundation.shielded.reactnative

import com.facebook.react.bridge.Arguments
import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.WritableMap
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import uniffi.dash.DashException
import uniffi.dash.Poll
import uniffi.dash.WalletHost
import java.io.File

/**
 * The module `DashShielded`: the codegen spec of `src/NativeDashShielded.ts`
 * over `libdashshielded`, through the Kotlin UniFFI generates from the
 * crate's interface (`uniffi.dash`).
 *
 * It marshals only. Each call runs one library call on a background thread,
 * because every library call blocks until it returns. The library does its
 * work on threads of its own, so this thread only waits.
 */
class DashShieldedModule(
    private val reactContext: ReactApplicationContext,
) : NativeDashShieldedSpec(reactContext) {

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    /** Guards the one-time `setDocumentDirectory`. */
    private val directoryLock = Any()

    @Volatile
    private var directoryReady = false

    /**
     * The wallets this instance opens, which no other instance reaches. The library keeps them open
     * for the process, longer than React Native keeps the instance.
     *
     * Made by the first call: it loads the library, and a device the library is not built for should
     * fail that call, not the creation of this module.
     */
    private val host by lazy { WalletHost() }

    /**
     * React Native drops this instance, as on a reload. Lets the calls under way finish on their own,
     * their promises no longer awaited, and has the library close the wallets the instance opened, so
     * the next instance can open them. A payment is finished before its wallet closes.
     */
    override fun invalidate() {
        scope.cancel()
        try {
            host.abandon()
        } catch (_: LinkageError) {
            // The library is not built for this device, so it opened nothing.
        }
        super.invalidate()
    }

    /**
     * Wallet files go under the app's own folder that Android never backs up: the mnemonic restores
     * the wallet, and a copy restored on another device would hold an old state of it.
     */
    private fun ensureDocumentDirectory() {
        if (directoryReady) return
        synchronized(directoryLock) {
            if (directoryReady) return
            val directory = File(reactContext.noBackupFilesDir, "dash-shielded")
            directory.mkdirs()
            uniffi.dash.setDocumentDirectory(directory.absolutePath)
            directoryReady = true
        }
    }

    /**
     * Runs [block], a call that moves no value, off the main thread and settles [promise] with its
     * result.
     */
    private fun run(promise: Promise, block: () -> Any?) {
        scope.launch {
            try {
                ensureDocumentDirectory()
                promise.resolve(block())
            } catch (error: Throwable) {
                reject(promise, error, SHIELDED_ERROR)
            }
        }
    }

    /**
     * Runs a call that spends. [prepare] reads the arguments, [call] is the library call and nothing
     * else, and [result] turns its answer into what JS gets.
     *
     * The library classes its own failures. Any other one is classed by when it struck: before
     * [call], as [unplaced]; from there on, as `MAYBE_SENT`, because the payment may be out, also
     * when only its result could not be handed back.
     */
    private fun <A, T> spend(
        promise: Promise,
        unplaced: String,
        prepare: () -> A,
        call: (A) -> T,
        result: (T) -> Any?,
    ) {
        scope.launch {
            var otherwise = unplaced
            try {
                ensureDocumentDirectory()
                val arguments = prepare()
                otherwise = MAYBE_SENT
                promise.resolve(result(call(arguments)))
            } catch (error: Throwable) {
                reject(promise, error, otherwise)
            }
        }
    }

    private fun reject(promise: Promise, error: Throwable, otherwise: String) {
        val message = (error as? DashException)?.let(::reasonOf) ?: error.message ?: error.toString()
        promise.reject(codeOf(error, otherwise), message, error)
    }

    override fun initialize(
        mnemonicSeed: String,
        account: Double,
        alias: String,
        network: String,
        defaultHost: String,
        defaultPort: Double,
        promise: Promise,
    ) = run(promise) {
        host.initialize(
            mnemonicSeed,
            index(account, "account"),
            alias,
            network,
            defaultHost,
            index(defaultPort, "defaultPort"),
        )
        null
    }

    override fun stop(alias: String, promise: Promise) = run(promise) {
        host.stop(alias)
    }

    override fun startSync(alias: String, promise: Promise) = run(promise) {
        host.startSync(alias)
        null
    }

    override fun stopSync(alias: String, promise: Promise) = run(promise) {
        host.stopSync(alias)
        null
    }

    override fun deriveShieldedAddress(alias: String, promise: Promise) = run(promise) {
        Arguments.createMap().apply {
            putString("shieldedAddress", host.deriveShieldedAddress(alias).shieldedAddress)
        }
    }

    override fun platformReceiveAddress(alias: String, account: Double, promise: Promise) = run(promise) {
        host.platformReceiveAddress(alias, index(account, "account"))
    }

    override fun poll(alias: String, promise: Promise) = run(promise) {
        pollMap(host.poll(alias))
    }

    override fun proposeTransfer(
        alias: String,
        amountCredits: String,
        toAddress: String,
        memo: String?,
        promise: Promise,
    ) = run(promise) {
        val proposal = host.proposeTransfer(alias, amountCredits, toAddress, memo)
        Arguments.createMap().apply {
            putString("proposalId", proposal.proposalId)
            putString("feeCredits", proposal.feeCredits)
        }
    }

    // Unplaced, a transfer is not known to be unsent: an earlier call with this proposal may have
    // sent it, before the app was last started.
    override fun createTransfer(
        alias: String,
        proposalId: String,
        mnemonicSeed: String,
        promise: Promise,
    ) = spend(
        promise,
        unplaced = MAYBE_SENT,
        prepare = {},
        call = { host.createTransfer(alias, proposalId, mnemonicSeed) },
        result = { spend ->
            Arguments.createMap().apply {
                putString("txid", spend.txid)
                putString("amountCredits", spend.amountCredits)
                putString("feeCredits", spend.feeCredits)
                putString("toAddress", spend.toAddress)
            }
        },
    )

    override fun unshield(
        alias: String,
        toAddress: String,
        amountCredits: String,
        mnemonicSeed: String,
        promise: Promise,
    ) = spend(
        promise,
        unplaced = NOT_SENT,
        prepare = {},
        call = { host.unshield(alias, toAddress, amountCredits, mnemonicSeed) },
        result = { it },
    )

    override fun shieldedWithdraw(
        alias: String,
        toCoreAddress: String,
        amountCredits: String,
        coreFeePerByte: Double,
        mnemonicSeed: String,
        promise: Promise,
    ) = spend(
        promise,
        unplaced = NOT_SENT,
        prepare = { index(coreFeePerByte, "coreFeePerByte") },
        call = { rate -> host.shieldedWithdraw(alias, toCoreAddress, amountCredits, rate, mnemonicSeed) },
        result = { it },
    )

    override fun isValidAddress(address: String, network: String, promise: Promise) = run(promise) {
        uniffi.dash.isValidAddress(address, network)
    }

    override fun deriveViewingKey(mnemonicSeed: String, network: String, promise: Promise) = run(promise) {
        uniffi.dash.deriveViewingKey(mnemonicSeed, network)
    }

    override fun deriveShieldedAddressFromSeed(
        mnemonicSeed: String,
        network: String,
        account: Double,
        promise: Promise,
    ) = run(promise) {
        uniffi.dash.deriveShieldedAddressFromSeed(mnemonicSeed, network, index(account, "account"))
    }

    override fun warmUpProver(promise: Promise) = run(promise) {
        uniffi.dash.warmUpProver()
        null
    }

    override fun isProverReady(promise: Promise) = run(promise) {
        uniffi.dash.isProverReady()
    }

    private fun WritableMap.putOptional(key: String, value: Long?) =
        if (value == null) putNull(key) else putDouble(key, value.toDouble())

    private fun pollMap(poll: Poll): WritableMap {
        val transactions = Arguments.createArray()
        poll.transactions.forEach { transaction ->
            transactions.pushMap(
                Arguments.createMap().apply {
                    putString("txid", transaction.txid)
                    putOptional("blockTimeInSeconds", transaction.blockTimeInSeconds)
                    putOptional("minedHeight", transaction.minedHeight)
                    putString("direction", transaction.direction)
                    putString("value", transaction.value)
                    putString("fee", transaction.fee)
                    putString("toAddress", transaction.toAddress)
                    putArray("memos", Arguments.fromList(transaction.memos))
                    putString("status", transaction.status)
                },
            )
        }
        return Arguments.createMap().apply {
            putString("alias", poll.alias)
            putString("status", poll.status)
            putDouble("scanProgress", poll.scanProgress)
            putDouble("networkBlockHeight", poll.networkBlockHeight.toDouble())
            putString("availableCredits", poll.availableCredits)
            putString("totalCredits", poll.totalCredits)
            putArray("transactions", transactions)
        }
    }

    companion object {
        const val NOT_SENT = "NOT_SENT"
        const val NOT_SENT_RETRYABLE = "NOT_SENT_RETRYABLE"
        const val MAYBE_SENT = "MAYBE_SENT"
        const val SHIELDED_ERROR = "SHIELDED_ERROR"

        /**
         * The code of `src/errors.ts` for a failure: the library's own class of it, or [otherwise]
         * when the library did not class it.
         */
        fun codeOf(error: Throwable, otherwise: String): String = when (error) {
            is DashException.NotSent -> if (error.retryable) NOT_SENT_RETRYABLE else NOT_SENT
            is DashException.MaybeSent -> MAYBE_SENT
            else -> otherwise
        }

        private fun reasonOf(error: DashException): String = when (error) {
            is DashException.Internal -> error.reason
            is DashException.NotSent -> error.reason
            is DashException.MaybeSent -> error.reason
        }

        /**
         * A JS number as the unsigned 32-bit integer the library takes. A JS
         * number is a double, and `toUInt()` would turn a fraction, a negative
         * or an oversized value into some other index without saying so.
         */
        fun index(value: Double, name: String): UInt {
            require(value >= 0 && value <= UInt.MAX_VALUE.toDouble() && value == Math.floor(value)) {
                "$name must be a whole number from 0 to ${UInt.MAX_VALUE}, got $value"
            }
            return value.toLong().toUInt()
        }
    }
}
