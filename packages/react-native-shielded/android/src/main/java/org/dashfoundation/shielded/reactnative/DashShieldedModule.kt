package org.dashfoundation.shielded.reactnative

import com.facebook.react.bridge.Arguments
import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import java.io.File

/**
 * The module `DashShielded`: the codegen spec of `src/NativeDashShielded.ts`
 * over `libdashshielded`, whose calls are in [DashShieldedLibrary].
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
     * This instance as the library knows it. No other instance reaches the wallets it opens, which
     * the library keeps open for the process, longer than React Native keeps the instance.
     *
     * Made by the first call: it loads the library, and a device the library is not built for should
     * fail that call, not the creation of this module.
     */
    private val host by lazy { DashShieldedLibrary.hostNew() }

    /**
     * React Native drops this instance, as on a reload. Lets the calls under way finish on their own,
     * their promises no longer awaited, and has the library close the wallets the instance opened, so
     * the next instance can open them. A payment is finished before its wallet closes.
     */
    override fun invalidate() {
        scope.cancel()
        try {
            DashShieldedLibrary.hostAbandon(host)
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
            valueOf(DashShieldedLibrary.setDocumentDirectory(directory.absolutePath))
            directoryReady = true
        }
    }

    /**
     * Runs [call], a library call that moves no value, off the main thread and settles [promise] with
     * its result.
     */
    private fun run(promise: Promise, call: () -> Array<String?>) {
        scope.launch {
            try {
                ensureDocumentDirectory()
                promise.resolve(toJs(call()))
            } catch (error: Throwable) {
                reject(promise, error, SHIELDED_ERROR)
            }
        }
    }

    /**
     * Runs a call that spends. [prepare] reads the arguments, and [call] is the library call and
     * nothing else.
     *
     * The library classes its own failures. Any other one is classed by when it struck: before
     * [call], as [unplaced]; from there on, as `MAYBE_SENT`, because the payment may be out, also
     * when only its result could not be handed back.
     */
    private fun <A> spend(
        promise: Promise,
        unplaced: String,
        prepare: () -> A,
        call: (A) -> Array<String?>,
    ) {
        scope.launch {
            var otherwise = unplaced
            try {
                ensureDocumentDirectory()
                val arguments = prepare()
                otherwise = MAYBE_SENT
                promise.resolve(toJs(call(arguments)))
            } catch (error: Throwable) {
                reject(promise, error, otherwise)
            }
        }
    }

    private fun reject(promise: Promise, error: Throwable, otherwise: String) {
        promise.reject(codeOf(error, otherwise), error.message ?: error.toString(), error)
    }

    /** The result in [answer], in the shapes of `src/NativeDashShielded.ts`. */
    private fun toJs(answer: Array<String?>): Any? = when (val value = valueOf(answer)) {
        is Map<*, *> -> Arguments.makeNativeMap(value.mapKeys { it.key.toString() })
        else -> value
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
        DashShieldedLibrary.initialize(
            host,
            mnemonicSeed,
            index(account, "account"),
            alias,
            network,
            defaultHost,
            index(defaultPort, "defaultPort"),
        )
    }

    override fun stop(alias: String, promise: Promise) = run(promise) {
        DashShieldedLibrary.stop(host, alias)
    }

    override fun startSync(alias: String, promise: Promise) = run(promise) {
        DashShieldedLibrary.startSync(host, alias)
    }

    override fun stopSync(alias: String, promise: Promise) = run(promise) {
        DashShieldedLibrary.stopSync(host, alias)
    }

    override fun deriveShieldedAddress(alias: String, promise: Promise) = run(promise) {
        DashShieldedLibrary.deriveShieldedAddress(host, alias)
    }

    override fun platformReceiveAddress(alias: String, account: Double, promise: Promise) = run(promise) {
        DashShieldedLibrary.platformReceiveAddress(host, alias, index(account, "account"))
    }

    override fun poll(alias: String, promise: Promise) = run(promise) {
        DashShieldedLibrary.poll(host, alias)
    }

    override fun proposeTransfer(
        alias: String,
        amountCredits: String,
        toAddress: String,
        memo: String?,
        promise: Promise,
    ) = run(promise) {
        DashShieldedLibrary.proposeTransfer(host, alias, amountCredits, toAddress, memo)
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
        prepare = { host },
        call = { host -> DashShieldedLibrary.createTransfer(host, alias, proposalId, mnemonicSeed) },
    )

    override fun transferHold(alias: String, promise: Promise) = run(promise) {
        DashShieldedLibrary.transferHold(host, alias)
    }

    override fun releaseTransferHold(
        alias: String,
        account: Double,
        txid: String,
        acknowledgePossibleExecution: Boolean,
        promise: Promise,
    ) = run(promise) {
        DashShieldedLibrary.releaseTransferHold(
            host,
            alias,
            index(account, "account"),
            txid,
            acknowledgePossibleExecution,
        )
    }

    override fun releaseUnreadableTransferHold(
        alias: String,
        acknowledgePossibleExecution: Boolean,
        promise: Promise,
    ) = run(promise) {
        DashShieldedLibrary.releaseUnreadableTransferHold(host, alias, acknowledgePossibleExecution)
    }

    override fun unshield(
        alias: String,
        toAddress: String,
        amountCredits: String,
        mnemonicSeed: String,
        promise: Promise,
    ) = spend(
        promise,
        unplaced = NOT_SENT,
        prepare = { host },
        call = { host -> DashShieldedLibrary.unshield(host, alias, toAddress, amountCredits, mnemonicSeed) },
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
        prepare = { host to index(coreFeePerByte, "coreFeePerByte") },
        call = { (host, rate) ->
            DashShieldedLibrary.shieldedWithdraw(host, alias, toCoreAddress, amountCredits, rate, mnemonicSeed)
        },
    )

    override fun isValidAddress(address: String, network: String, promise: Promise) = run(promise) {
        DashShieldedLibrary.isValidAddress(address, network)
    }

    override fun deriveViewingKey(mnemonicSeed: String, network: String, promise: Promise) = run(promise) {
        DashShieldedLibrary.deriveViewingKey(mnemonicSeed, network)
    }

    override fun deriveShieldedAddressFromSeed(
        mnemonicSeed: String,
        network: String,
        account: Double,
        promise: Promise,
    ) = run(promise) {
        DashShieldedLibrary.deriveShieldedAddressFromSeed(mnemonicSeed, network, index(account, "account"))
    }

    override fun warmUpProver(promise: Promise) = run(promise) {
        DashShieldedLibrary.warmUpProver()
    }

    override fun isProverReady(promise: Promise) = run(promise) {
        DashShieldedLibrary.isProverReady()
    }

    companion object {
        const val NOT_SENT = "NOT_SENT"
        const val MAYBE_SENT = "MAYBE_SENT"
        const val SHIELDED_ERROR = "SHIELDED_ERROR"

        /**
         * The code of `src/errors.ts` for a failure: the library's own class of it, or [otherwise]
         * when the library did not class it.
         */
        fun codeOf(error: Throwable, otherwise: String): String =
            (error as? LibraryFailure)?.code ?: otherwise

        /**
         * A JS number as the unsigned 32-bit integer the library takes. A JS
         * number is a double, and `toLong()` would turn a fraction, a negative
         * or an oversized value into some other index without saying so.
         */
        fun index(value: Double, name: String): Long {
            require(value >= 0 && value <= UInt.MAX_VALUE.toDouble() && value == Math.floor(value)) {
                "$name must be a whole number from 0 to ${UInt.MAX_VALUE}, got $value"
            }
            return value.toLong()
        }
    }
}
