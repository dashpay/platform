//! Test-only entry point: build a `ShieldedSpendPlanData` through the REAL
//! JNI construction a successful `FundingNative.shieldedPlanSpend` returns.
//!
//! A real plan needs a wallet holding spendable shielded notes, so every
//! offline device test of `shieldedPlanSpend` stops at an error before the
//! plan object is built, and the JVM tests construct `ShieldedSpendPlanData`
//! directly. Neither exercises the hand-written constructor descriptor or
//! the order of its fields. The instrumented `ShieldedSpendPlanBindingTest`
//! instead hands a fixed `ShieldedSpendPlanFFI`, every field distinct, to
//! [`shielded_spend_plan_to_java`], the same function the production export
//! calls, and checks each field on the Kotlin side.
//!
//! It is compiled only with the `test-hooks` feature
//! (`./build_android.sh --test-hooks`) and declared only in the androidTest
//! source set (`ShieldedPlanTestHook`), so release libraries neither export
//! nor declare it. It reads no wallet state and grants no access.

use crate::funding::shielded_spend_plan_to_java;
use crate::support::guard;
use jni::objects::JClass;
use jni::sys::jobject;
use jni::JNIEnv;
use platform_wallet_ffi::{ShieldedSpendPlanFFI, SHIELDED_SPEND_PLAN_MAX_NOTES};
use std::ptr;

/// TEST ONLY — see the module doc. Returns the Kotlin plan transport for a
/// fixed withdrawal plan whose fields are all distinct (the `Long` fields
/// are above `i32::MAX`, so a field narrowed to an `Int` also shows), and
/// whose digest bytes are `0, 1, …, 31`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ShieldedPlanTestHook_nativeShieldedSpendPlanData(
    mut env: JNIEnv,
    _class: JClass,
) -> jobject {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut digest = [0u8; 32];
        for (i, byte) in digest.iter_mut().enumerate() {
            *byte = i as u8;
        }
        let plan = ShieldedSpendPlanFFI {
            kind: 2,
            core_fee_per_byte: 7,
            amount: 10_000_000_001,
            recipient_amount: 20_000_000_002,
            fee: 30_000_000_003,
            total_input: 40_000_000_004,
            total_debited: 50_000_000_005,
            note_count: 6,
            digest,
            // Kotlin's plan does not carry the nullifiers.
            nullifiers: [[0; 32]; SHIELDED_SPEND_PLAN_MAX_NOTES],
        };
        shielded_spend_plan_to_java(env, &plan)
    })
}
