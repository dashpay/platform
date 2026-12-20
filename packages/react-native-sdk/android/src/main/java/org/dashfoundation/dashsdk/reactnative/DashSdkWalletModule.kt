package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import org.dashfoundation.dashsdk.keywallet.Mnemonic

/**
 * The wallet area's module, `DashSdkWallet`: the codegen spec of
 * `src/NativeDashSdkWallet.ts` over the Kotlin SDK.
 *
 * The template of an area module: it extends its own generated spec, holds a
 * [ModuleCalls] for the shared plumbing, closes it in [invalidate], and makes
 * each call with [ModuleCalls.run], reading every argument there first. A
 * module that sends events adds an emitter to its spec, delivers through
 * `calls.eventGate { emitOnEvent(it) }` and closes that gate first in
 * [invalidate], as [DashSdkModule] does. A call that starts something per
 * manager cancels it in [ManagerEntry.onClose].
 */
class DashSdkWalletModule(reactContext: ReactApplicationContext) : NativeDashSdkWalletSpec(reactContext) {

    private val calls = ModuleCalls(reactContext)

    /** Cancels the calls in flight, whose promises reject. */
    override fun invalidate() {
        calls.close()
        super.invalidate()
    }

    // ── Mnemonics ──────────────────────────────────────────────────────

    /** `Mnemonic.generate(wordCount)`, English. */
    override fun generateMnemonic(wordCount: Double?, promise: Promise) = calls.run(promise) {
        Mnemonic.generate(Marshal.count(wordCount, "wordCount"))
    }

    /** Not available: the Kotlin SDK has no mnemonic validation. The argument is still read first, as on iOS. */
    override fun validateMnemonic(phrase: String?, promise: Promise) = calls.run(promise) {
        Marshal.present(phrase, "phrase")
        throw BridgeException(Unavailable.onAndroid("validateMnemonic", "Mnemonic.validate"))
    }

    companion object {
        const val NAME = NativeDashSdkWalletSpec.NAME
    }
}
