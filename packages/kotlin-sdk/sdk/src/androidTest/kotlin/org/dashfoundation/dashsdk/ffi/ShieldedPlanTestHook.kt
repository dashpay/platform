package org.dashfoundation.dashsdk.ffi

/**
 * Test-only binding to the native shielded spend plan hook
 * (`rs-unified-sdk-jni/src/shielded_plan_test_hook.rs`).
 *
 * The export is compiled into the native library only with the
 * `test-hooks` cargo feature (`./build_android.sh --test-hooks`) and the
 * default `shielded` feature. A library built without them has no such
 * symbol, and a call throws [UnsatisfiedLinkError].
 */
internal object ShieldedPlanTestHook {

    init { NativeLoader.ensureLoaded() }

    /**
     * A fixed withdrawal plan built by the same native construction a
     * successful [FundingNative.shieldedPlanSpend] returns: kind 2, core fee
     * rate 7, amount 10_000_000_001, recipient amount 20_000_000_002, fee
     * 30_000_000_003, total input 40_000_000_004, total debited
     * 50_000_000_005, note count 6, digest bytes `0, 1, …, 31`.
     *
     * @throws UnsatisfiedLinkError when the native library was built without
     *   the `test-hooks` cargo feature.
     */
    external fun nativeShieldedSpendPlanData(): ShieldedSpendPlanData
}
