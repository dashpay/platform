package org.dashfoundation.dashsdk.ffi

/**
 * Test-only binding to the native shielded activity round hook
 * (`rs-unified-sdk-jni/src/shielded_activity_round_test_hook.rs`).
 *
 * The export is compiled into the native library only with the
 * `test-hooks` cargo feature (`./build_android.sh --test-hooks`). A library
 * built without it has no such symbol, and a call throws
 * [UnsatisfiedLinkError].
 */
internal object ShieldedActivityRoundTestHook {

    init { NativeLoader.ensureLoaded() }

    /**
     * Deliver one shielded activity round to [bridge] through the real
     * native persistence path — `FFIPersister::store` with the capabilities
     * [bridge] declares, and the removal and activity JNI trampolines — as a
     * restore that splits a legacy scan aggregate would.
     *
     * The round retires [removedIds] and upserts one confirmed scan receipt
     * of [amount] per id in [upsertedIds] for [walletId] and
     * [accountIndex]; both arrays are concatenated 32-byte entry ids.
     * Throws [DashSDKException] when the fixture is malformed or the round
     * fails.
     *
     * @throws UnsatisfiedLinkError when the native library was built without
     *   the `test-hooks` cargo feature.
     */
    external fun nativeDeliverShieldedActivityRound(
        bridge: NativePersistenceBridge,
        walletId: ByteArray,
        accountIndex: Int,
        removedIds: ByteArray,
        upsertedIds: ByteArray,
        amount: Long,
    )
}
