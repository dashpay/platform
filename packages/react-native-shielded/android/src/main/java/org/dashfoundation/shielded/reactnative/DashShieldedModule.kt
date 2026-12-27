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

    /** Lets the calls under way finish on their own; their promises are no longer awaited. */
    override fun invalidate() {
        scope.cancel()
        super.invalidate()
    }

    /** Wallet files go under the app's own files folder, which only the app can read. */
    private fun ensureDocumentDirectory() {
        if (directoryReady) return
        synchronized(directoryLock) {
            if (directoryReady) return
            val directory = File(reactContext.filesDir, "dash-shielded")
            directory.mkdirs()
            uniffi.dash.setDocumentDirectory(directory.absolutePath)
            directoryReady = true
        }
    }

    /**
     * Runs [block] off the main thread and settles [promise] with its result.
     * A failure rejects with the code of `src/errors.ts` that matches the
     * library's own class of it.
     */
    private fun run(promise: Promise, block: () -> Any?) {
        scope.launch {
            try {
                ensureDocumentDirectory()
                promise.resolve(block())
            } catch (error: DashException.NotSent) {
                promise.reject(if (error.retryable) NOT_SENT_RETRYABLE else NOT_SENT, error.reason, error)
            } catch (error: DashException.MaybeSent) {
                promise.reject(MAYBE_SENT, error.reason, error)
            } catch (error: DashException.Internal) {
                promise.reject(SHIELDED_ERROR, error.reason, error)
            } catch (error: Throwable) {
                // Not the library's own error: a refused argument, or the library failing to load.
                promise.reject(SHIELDED_ERROR, error.message ?: error.toString(), error)
            }
        }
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
        uniffi.dash.initialize(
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
        uniffi.dash.stop(alias)
    }

    override fun startSync(alias: String, promise: Promise) = run(promise) {
        uniffi.dash.startSync(alias)
        null
    }

    override fun stopSync(alias: String, promise: Promise) = run(promise) {
        uniffi.dash.stopSync(alias)
        null
    }

    override fun deriveShieldedAddress(alias: String, promise: Promise) = run(promise) {
        Arguments.createMap().apply {
            putString("shieldedAddress", uniffi.dash.deriveShieldedAddress(alias).shieldedAddress)
        }
    }

    override fun platformReceiveAddress(alias: String, account: Double, promise: Promise) = run(promise) {
        uniffi.dash.platformReceiveAddress(alias, index(account, "account"))
    }

    override fun poll(alias: String, promise: Promise) = run(promise) {
        pollMap(uniffi.dash.poll(alias))
    }

    override fun proposeTransfer(
        alias: String,
        amountCredits: String,
        toAddress: String,
        memo: String?,
        promise: Promise,
    ) = run(promise) {
        val proposal = uniffi.dash.proposeTransfer(alias, amountCredits, toAddress, memo)
        Arguments.createMap().apply {
            putString("proposalId", proposal.proposalId)
            putString("feeCredits", proposal.feeCredits)
        }
    }

    override fun createTransfer(
        alias: String,
        proposalId: String,
        mnemonicSeed: String,
        promise: Promise,
    ) = run(promise) {
        val spend = uniffi.dash.createTransfer(alias, proposalId, mnemonicSeed)
        Arguments.createMap().apply {
            putString("txid", spend.txid)
            putString("amountCredits", spend.amountCredits)
            putString("feeCredits", spend.feeCredits)
            putString("toAddress", spend.toAddress)
        }
    }

    override fun unshield(
        alias: String,
        toAddress: String,
        amountCredits: String,
        mnemonicSeed: String,
        promise: Promise,
    ) = run(promise) {
        uniffi.dash.unshield(alias, toAddress, amountCredits, mnemonicSeed)
    }

    override fun shieldedWithdraw(
        alias: String,
        toCoreAddress: String,
        amountCredits: String,
        coreFeePerByte: Double,
        mnemonicSeed: String,
        promise: Promise,
    ) = run(promise) {
        uniffi.dash.shieldedWithdraw(
            alias,
            toCoreAddress,
            amountCredits,
            index(coreFeePerByte, "coreFeePerByte"),
            mnemonicSeed,
        )
    }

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
