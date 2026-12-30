//! How the Kotlin store follows a chain fork, and the wallet rules it asks for on the way.
//!
//! Kotlin counterparts: `NativePersistenceBridge.onLoadChainForkRows` and `onFollowChainFork` for
//! the slot, `StoreRulesNative` for the rules.
//!
//! The fork slot is two bridge calls with the plan made between them here. So the planner, which
//! is only valid while the slot runs and plans one fork once, never reaches Kotlin.

use crate::persistence::{
    id32, jint_height, pack_outpoint_key, read_bytes_field_vec, read_u32_array_field,
    slice_or_fail, with_bridge,
};
use crate::support::guard;
use jni::objects::{JClass, JObject, JValue};
use jni::sys::{jboolean, jint, JNI_FALSE};
use jni::JNIEnv;
use platform_wallet_ffi::error::{platform_wallet_ffi_result_free, PlatformWalletFFIResultCode};
use platform_wallet_ffi::{
    platform_wallet_dashpay_payment_status_after_fork, platform_wallet_plan_chain_fork,
    platform_wallet_shared_transaction_claim_counts, platform_wallet_shared_transaction_context,
    platform_wallet_shared_transaction_keeps_block, platform_wallet_sweep_winner_settles,
    ChainForkPlanFFI, ChainForkPlannerFFI, ChainTruncationFFI, OutPointFFI, ReplacedTransactionFFI,
    SharedTransactionContextFFI, StoredSpenderFFI,
};
use std::ffi::{c_void, CStr};
use std::ptr;

/// `onLoadChainForkRows(walletId, height, restoredOutpoints)`.
pub(crate) const LOAD_CHAIN_FORK_ROWS_DESCRIPTOR: &str =
    "([BI[B)Lorg/dashfoundation/dashsdk/ffi/ChainForkRowsData;";

/// `onFollowChainFork(walletId, height, removed, unconfirmed, unspent)`.
pub(crate) const FOLLOW_CHAIN_FORK_DESCRIPTOR: &str = "([BI[B[B[B)I";

/// `onWalletChangesetInstantLocks(walletId, txids, count)`.
pub(crate) const WALLET_CHANGESET_INSTANT_LOCKS_DESCRIPTOR: &str = "([B[BI)I";

/// The bits of `ChainForkRowsData`'s flags.
const FLAG_INSTANT_LOCK: u8 = 1;
const FLAG_LOCKED_ASSET_LOCK: u8 = 2;
const FLAG_WALLET_HAS_PART: u8 = 4;

/// What a plan is refused for. It fails the round, so it is only logged.
type PlanError = String;

/// The rows of a `ChainForkRowsData`: one entry per transaction in each column, the coins and the
/// bytes of all spenders in one array each.
#[derive(Debug, Clone, Default)]
struct ChainForkRows {
    replaced_txids: Vec<u8>,
    replaced_flags: Vec<u8>,
    spender_txids: Vec<u8>,
    spender_flags: Vec<u8>,
    spender_contexts: Vec<u32>,
    spender_heights: Vec<u32>,
    spender_coin_counts: Vec<u32>,
    spender_coins: Vec<u8>,
    spender_tx_lengths: Vec<u32>,
    spender_tx_bytes: Vec<u8>,
}

/// A plan in the packing the handler reads: 32 bytes a txid, 36 an outpoint.
#[derive(Debug, Default, PartialEq, Eq)]
struct PackedPlan {
    removed: Vec<u8>,
    unconfirmed: Vec<u8>,
    unspent: Vec<u8>,
}

impl ChainForkRows {
    fn read(env: &mut JNIEnv, rows: &JObject) -> Result<Self, jni::errors::Error> {
        Ok(Self {
            replaced_txids: read_bytes_field_vec(env, rows, "replacedTxids")?,
            replaced_flags: read_bytes_field_vec(env, rows, "replacedFlags")?,
            spender_txids: read_bytes_field_vec(env, rows, "spenderTxids")?,
            spender_flags: read_bytes_field_vec(env, rows, "spenderFlags")?,
            spender_contexts: read_u32_array_field(env, rows, "spenderContexts")?,
            spender_heights: read_u32_array_field(env, rows, "spenderHeights")?,
            spender_coin_counts: read_u32_array_field(env, rows, "spenderCoinCounts")?,
            spender_coins: read_bytes_field_vec(env, rows, "spenderCoins")?,
            spender_tx_lengths: read_u32_array_field(env, rows, "spenderTxLengths")?,
            spender_tx_bytes: read_bytes_field_vec(env, rows, "spenderTxBytes")?,
        })
    }

    /// Ask the running slot's `planner` for the plan.
    ///
    /// # Safety
    /// `planner` is the one the running slot was handed.
    unsafe fn plan(&self, planner: *mut ChainForkPlannerFFI) -> Result<PackedPlan, PlanError> {
        let replaced_txids = txids("replaced", &self.replaced_txids)?;
        let spender_txids = txids("spender", &self.spender_txids)?;
        let spenders = spender_txids.len();
        if self.replaced_flags.len() != replaced_txids.len()
            || [
                self.spender_flags.len(),
                self.spender_contexts.len(),
                self.spender_heights.len(),
                self.spender_coin_counts.len(),
                self.spender_tx_lengths.len(),
            ]
            .iter()
            .any(|length| *length != spenders)
        {
            return Err("the columns of the fork's rows differ in length".to_string());
        }
        let coins = outpoints(&self.spender_coins)?;

        let replaced: Vec<ReplacedTransactionFFI> = replaced_txids
            .iter()
            .zip(&self.replaced_flags)
            .map(|(txid, flags)| ReplacedTransactionFFI {
                txid: *txid,
                has_instant_lock: flags & FLAG_INSTANT_LOCK != 0,
                funds_locked_asset_lock: flags & FLAG_LOCKED_ASSET_LOCK != 0,
            })
            .collect();
        let mut coins_left = coins.as_slice();
        let mut bytes_left = self.spender_tx_bytes.as_slice();
        let mut rows = Vec::with_capacity(spenders);
        for (index, txid) in spender_txids.iter().enumerate() {
            let linked_coins = split(&mut coins_left, self.spender_coin_counts[index])?;
            let tx_bytes = split(&mut bytes_left, self.spender_tx_lengths[index])?;
            let flags = self.spender_flags[index];
            rows.push(StoredSpenderFFI {
                txid: *txid,
                context: self.spender_contexts[index],
                block_height: self.spender_heights[index],
                wallet_has_part: flags & FLAG_WALLET_HAS_PART != 0,
                has_instant_lock: flags & FLAG_INSTANT_LOCK != 0,
                funds_locked_asset_lock: flags & FLAG_LOCKED_ASSET_LOCK != 0,
                linked_coins: linked_coins.as_ptr(),
                linked_coins_count: linked_coins.len(),
                tx_bytes: tx_bytes.as_ptr(),
                tx_bytes_len: tx_bytes.len(),
            });
        }
        if !coins_left.is_empty() || !bytes_left.is_empty() {
            return Err("the fork's rows carry more than their counts name".to_string());
        }

        let mut plan = ChainForkPlanFFI {
            removed_txids: ptr::null(),
            removed_txids_count: 0,
            unconfirmed_txids: ptr::null(),
            unconfirmed_txids_count: 0,
            unspent_outpoints: ptr::null(),
            unspent_outpoints_count: 0,
        };
        let mut result = platform_wallet_plan_chain_fork(
            planner,
            replaced.as_ptr(),
            replaced.len(),
            rows.as_ptr(),
            rows.len(),
            &mut plan,
        );
        if result.code != PlatformWalletFFIResultCode::Success {
            let message = if result.message.is_null() {
                format!("code {}", result.code as i32)
            } else {
                CStr::from_ptr(result.message)
                    .to_string_lossy()
                    .into_owned()
            };
            platform_wallet_ffi_result_free(&mut result);
            return Err(message);
        }
        let list = |start, count| slice_or_fail(start, count).map_err(|error| error.to_string());
        Ok(PackedPlan {
            removed: list(plan.removed_txids, plan.removed_txids_count)?.concat(),
            unconfirmed: list(plan.unconfirmed_txids, plan.unconfirmed_txids_count)?.concat(),
            unspent: slice_or_fail(plan.unspent_outpoints, plan.unspent_outpoints_count)
                .map_err(|error| error.to_string())?
                .iter()
                .flat_map(pack_outpoint_key)
                .collect(),
        })
    }
}

/// The 32-byte txids `packed` holds.
pub(crate) fn txids(what: &str, packed: &[u8]) -> Result<Vec<[u8; 32]>, PlanError> {
    let (txids, rest) = packed.as_chunks::<32>();
    if !rest.is_empty() {
        return Err(format!("the {what} txids are not 32 bytes each"));
    }
    Ok(txids.to_vec())
}

/// The outpoints `packed` holds, in the handler's 36-byte keys.
pub(crate) fn outpoints(packed: &[u8]) -> Result<Vec<OutPointFFI>, PlanError> {
    let (keys, rest) = packed.as_chunks::<36>();
    if !rest.is_empty() {
        return Err("the outpoints are not 36 bytes each".to_string());
    }
    Ok(keys
        .iter()
        .map(|key| {
            let mut txid = [0u8; 32];
            txid.copy_from_slice(&key[..32]);
            OutPointFFI {
                txid,
                vout: u32::from_le_bytes([key[32], key[33], key[34], key[35]]),
            }
        })
        .collect())
}

fn split<'a, T>(left: &mut &'a [T], count: u32) -> Result<&'a [T], PlanError> {
    let (taken, rest) = left
        .split_at_checked(count as usize)
        .ok_or("the fork's rows carry less than their counts name")?;
    *left = rest;
    Ok(taken)
}

/// The fork slot (see `PersistChainTruncationFn`).
///
/// Every failure returns the plain code. Rust offers a fork it may still place every second and
/// holds back every later wallet event until then, and nothing here can say that the next try
/// succeeds.
pub(crate) unsafe extern "C" fn tramp_persist_chain_truncation(
    context: *mut c_void,
    wallet_id: *const u8,
    truncation: *const ChainTruncationFFI,
    planner: *mut ChainForkPlannerFFI,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        let truncation = truncation
            .as_ref()
            .ok_or(jni::errors::Error::NullPtr("the chain truncation"))?;
        let height = JValue::Int(jint_height(truncation.height)?);
        let restored: Vec<u8> = slice_or_fail(
            truncation.restored_outpoints,
            truncation.restored_outpoints_count,
        )?
        .iter()
        .flat_map(pack_outpoint_key)
        .collect();
        let restored = env.byte_array_from_slice(&restored)?;
        let rows = env
            .call_method(
                bridge,
                "onLoadChainForkRows",
                LOAD_CHAIN_FORK_ROWS_DESCRIPTOR,
                &[(&wid).into(), height, (&restored).into()],
            )?
            .l()?;
        let plan = match ChainForkRows::read(env, &rows)?.plan(planner) {
            Ok(plan) => plan,
            Err(error) => {
                log::error!("the chain fork could not be planned: {error}");
                return Ok(1);
            }
        };
        let removed = env.byte_array_from_slice(&plan.removed)?;
        let unconfirmed = env.byte_array_from_slice(&plan.unconfirmed)?;
        let unspent = env.byte_array_from_slice(&plan.unspent)?;
        env.call_method(
            bridge,
            "onFollowChainFork",
            FOLLOW_CHAIN_FORK_DESCRIPTOR,
            &[
                (&wid).into(),
                height,
                (&removed).into(),
                (&unconfirmed).into(),
                (&unspent).into(),
            ],
        )?
        .i()
    })
}

/// The slot of a round's InstantSend locks (see `PersistWalletChangesetInstantLocksFn`).
pub(crate) unsafe extern "C" fn tramp_persist_wallet_changeset_instant_locks(
    context: *mut c_void,
    wallet_id: *const u8,
    txids: *const [u8; 32],
    count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        let txids = slice_or_fail(txids, count)?;
        let packed = env.byte_array_from_slice(&txids.concat())?;
        env.call_method(
            bridge,
            "onWalletChangesetInstantLocks",
            WALLET_CHANGESET_INSTANT_LOCKS_DESCRIPTOR,
            &[
                (&wid).into(),
                (&packed).into(),
                JValue::Int(txids.len() as i32),
            ],
        )?
        .i()
    })
}

/// A shared transaction's context in one `Int`: the raw context in the low byte, then whether it
/// is in a block and whether it is settled.
fn pack_context(context: SharedTransactionContextFFI) -> jint {
    context.context as jint | jint::from(context.in_block) << 8 | jint::from(context.settled) << 9
}

/// `StoreRulesNative.sharedTransactionContext`: `platform_wallet_shared_transaction_context`,
/// packed as `SharedTransactionContext.unpack` reads it.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_StoreRulesNative_sharedTransactionContext(
    mut env: JNIEnv,
    _class: JClass,
    stored_context: jint,
    wallet_has_part: jboolean,
    has_instant_lock: jboolean,
    funds_locked_asset_lock: jboolean,
) -> jint {
    guard(&mut env, 0, |_| {
        pack_context(platform_wallet_shared_transaction_context(
            stored_context as u32,
            wallet_has_part != JNI_FALSE,
            has_instant_lock != JNI_FALSE,
            funds_locked_asset_lock != JNI_FALSE,
        ))
    })
}

/// `StoreRulesNative.sharedTransactionKeepsBlock`:
/// `platform_wallet_shared_transaction_keeps_block`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_StoreRulesNative_sharedTransactionKeepsBlock(
    mut env: JNIEnv,
    _class: JClass,
    stored_context: jint,
    block_height: jint,
    fork_height: jint,
    others_synced_height: jint,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |_| {
        platform_wallet_shared_transaction_keeps_block(
            stored_context as u32,
            block_height as u32,
            fork_height as u32,
            others_synced_height as u32,
        )
        .into()
    })
}

/// `StoreRulesNative.sweepWinnerSettles`: `platform_wallet_sweep_winner_settles`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_StoreRulesNative_sweepWinnerSettles(
    mut env: JNIEnv,
    _class: JClass,
    own_sweep: jboolean,
    winner_is_mined: jboolean,
    took_coin: jboolean,
    has_row: jboolean,
    stored_context: jint,
    wallet_has_part: jboolean,
    has_instant_lock: jboolean,
    funds_locked_asset_lock: jboolean,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |_| {
        platform_wallet_sweep_winner_settles(
            own_sweep != JNI_FALSE,
            winner_is_mined != JNI_FALSE,
            took_coin != JNI_FALSE,
            has_row != JNI_FALSE,
            stored_context as u32,
            wallet_has_part != JNI_FALSE,
            has_instant_lock != JNI_FALSE,
            funds_locked_asset_lock != JNI_FALSE,
        )
        .into()
    })
}

/// `StoreRulesNative.claimCounts`: `platform_wallet_shared_transaction_claim_counts`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_StoreRulesNative_claimCounts(
    mut env: JNIEnv,
    _class: JClass,
    own_claim: jboolean,
    stored_context: jint,
    wallet_has_part: jboolean,
    has_instant_lock: jboolean,
    funds_locked_asset_lock: jboolean,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |_| {
        platform_wallet_shared_transaction_claim_counts(
            own_claim != JNI_FALSE,
            stored_context as u32,
            wallet_has_part != JNI_FALSE,
            has_instant_lock != JNI_FALSE,
            funds_locked_asset_lock != JNI_FALSE,
        )
        .into()
    })
}

/// `StoreRulesNative.dashpayPaymentStatusAfterFork`:
/// `platform_wallet_dashpay_payment_status_after_fork`. A value that is no discriminant byte
/// leaves the status as it is, like one Rust does not know.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_StoreRulesNative_dashpayPaymentStatusAfterFork(
    mut env: JNIEnv,
    _class: JClass,
    direction: jint,
    status: jint,
) -> jint {
    guard(&mut env, status, |_| {
        match (u8::try_from(direction), u8::try_from(status)) {
            (Ok(direction), Ok(status)) => {
                platform_wallet_dashpay_payment_status_after_fork(direction, status).into()
            }
            _ => status,
        }
    })
}

#[cfg(test)]
mod tests;
