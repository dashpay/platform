package org.dashfoundation.dashsdk.reactnative

import android.util.Log
import com.facebook.react.bridge.Arguments
import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.WritableArray
import com.facebook.react.bridge.WritableMap
import kotlinx.coroutines.CoroutineExceptionHandler
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel

/**
 * The plumbing every module of the package shares ([DashSdkModule],
 * [DashSdkWalletModule], and each area's): it runs a call on the module's
 * coroutine scope and settles its promise, and inside the call it finds a
 * manager and a wallet by id and builds React Native's values.
 *
 * Each module extends its own generated `Native<Module>Spec`, so it holds one
 * of these rather than inheriting it, and closes it in `invalidate`:
 *
 * ```kotlin
 * private val calls = ModuleCalls(reactContext)
 *
 * override fun invalidate() {
 *     calls.close()
 *     super.invalidate()
 * }
 *
 * override fun shieldedBalance(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
 *     val key = Marshal.hex(walletIdBytes(walletId))
 *     manager(managerId).shieldedBalances.value[key]?.let { map(Results.shieldedBalanceUpdate(it)) }
 * }
 * ```
 *
 * Every argument is read and converted inside the call, where a value that
 * does not convert throws a [BridgeException] and rejects as a `bridge`
 * error, before any SDK call. Managers are looked up in the process's
 * registry ([KotlinSdkBackend.registry]), whichever module opened them.
 */
internal class ModuleCalls(reactContext: ReactApplicationContext) {
    /** The process's open managers, by the id `openManager` issued. */
    val registry = KotlinSdkBackend.registry(reactContext)

    private val scope = CoroutineScope(
        SupervisorJob() + Dispatchers.IO + CoroutineExceptionHandler { _, error ->
            logFailure("Unexpected failure in a module call", error)
        },
    )

    /**
     * Runs [block] on the module's scope and settles [promise] with what it
     * returns (already a React Native value: a string, a number, a boolean,
     * a `WritableMap`, a `WritableArray` or `null`) or with the [ErrorInfo]
     * of what it throws. Nothing escapes: a host app never crashes on the
     * glue.
     */
    fun run(promise: Promise, block: suspend ModuleCalls.() -> Any?) = run(promise, onSettled = {}, block)

    /** [run], with [onSettled] run once the promise was settled, also when [block] never started. */
    fun run(promise: Promise, onSettled: () -> Unit, block: suspend ModuleCalls.() -> Any?) =
        scope.launchSettlingOnce(PromiseOf(promise), ::logFailure, onSettled) { block() }

    /** [run] for a call that pays: every rejection says whether something may have been sent ([launchPayingOnce]). */
    fun runPaying(promise: Promise, block: suspend ModuleCalls.(onPaying: () -> Unit) -> Any?) =
        scope.launchPayingOnce(PromiseOf(promise), ::logFailure) { onPaying -> block(onPaying) }

    /** Cancels the calls in flight, whose promises reject; later calls reject at once. */
    fun close() {
        scope.cancel()
    }

    /**
     * An [EventGate] for a module's own emitter: [deliver] is the module's
     * generated `emit<Name>`. Close it first thing in the module's
     * `invalidate`.
     */
    fun eventGate(deliver: (WritableMap) -> Unit): EventGate<WritableMap> = EventGate(
        convert = { event: Map<String, Any?> -> Arguments.makeNativeMap(event) },
        deliver = deliver,
        report = ::logFailure,
    )

    /** The open manager [managerId] names. */
    fun entry(managerId: String?): ManagerEntry = registry.get(Marshal.present(managerId, "managerId"))

    fun manager(managerId: String?) = entry(managerId).manager

    /** The loaded wallet [walletId] of the manager [managerId]. */
    fun wallet(managerId: String?, walletId: String?) = entry(managerId).wallet(walletIdBytes(walletId))

    fun map(value: Map<String, Any?>): WritableMap = Arguments.makeNativeMap(value)

    fun array(value: List<Any?>): WritableArray = Arguments.makeNativeArray(value)

    fun walletIdBytes(hex: String?) =
        Marshal.bytes(Marshal.present(hex, "walletId"), "walletId", ByteLength.WALLET_ID)

    fun identityIdBytes(hex: String?, field: String) =
        Marshal.bytes(Marshal.present(hex, field), field, ByteLength.IDENTITY_ID)

    fun logFailure(message: String, error: Throwable) {
        Log.w(TAG, message, error)
    }

    /** React Native's promise as a [PromiseTarget]: a rejection carries `DASH_SDK_ERROR` and the [ErrorInfo]. */
    private class PromiseOf(private val promise: Promise) : PromiseTarget {
        override fun resolve(value: Any?) = promise.resolve(value)

        override fun reject(error: Throwable) {
            val info = ErrorInfo.of(error)
            promise.reject(ErrorInfo.NATIVE_ERROR_CODE, info.message, Arguments.makeNativeMap(info.toMap()))
        }
    }

    companion object {
        const val TAG = "DashSdkReactNative"
    }
}
