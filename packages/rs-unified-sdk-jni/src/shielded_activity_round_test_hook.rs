//! Test-only entry point: deliver one shielded activity correction round to
//! a Kotlin `NativePersistenceBridge` through the REAL native persistence
//! path.
//!
//! A correction round is otherwise produced only when a restore splits a
//! legacy scan aggregate, which needs a wallet with old scan history. The
//! instrumented `WalletManagerRoundTripTest` instead builds the round's
//! `ShieldedChangeSet` here and hands it to an `FFIPersister` wired to the
//! bridge as `nativeCreate` wires the manager's, with the capabilities the
//! bridge declares. So `FFIPersister::store`, the removal and activity JNI
//! trampolines and the Kotlin handler all run for real.
//!
//! Compiled only with the `test-hooks` feature and declared only in the
//! androidTest source set (`ShieldedActivityRoundTestHook`). It writes only
//! into the bridge the caller passes.

use crate::persistence::{
    build_extension, build_vtable, restrict_account_writers, KotlinPersistenceCtx,
};
use crate::support::{guard, throw_sdk_exception};
use jni::objects::{JByteArray, JClass, JObject};
use jni::sys::jint;
use jni::JNIEnv;
use platform_wallet::changeset::{
    PersistenceCapabilities, PlatformWalletChangeSet, PlatformWalletPersistence, ShieldedChangeSet,
};
use platform_wallet::wallet::shielded::{
    ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
    SubwalletId,
};
use platform_wallet_ffi::{FFIPersister, PersistenceExtensionCallbacks};
use std::collections::BTreeSet;
use std::ffi::c_void;

/// Split a byte array of concatenated 32-byte ids.
fn ids(bytes: &[u8]) -> Result<Vec<[u8; 32]>, String> {
    let (chunks, rest) = bytes.as_chunks::<32>();
    if !rest.is_empty() {
        return Err(format!(
            "{} bytes is not a list of 32-byte ids",
            bytes.len()
        ));
    }
    Ok(chunks.to_vec())
}

/// The round: retire `removed` and upsert one confirmed scan receipt per
/// `upserted` id (its amount is `amount`, its only commitment its id).
fn build_round(
    id: SubwalletId,
    removed: Vec<[u8; 32]>,
    upserted: Vec<[u8; 32]>,
    amount: u64,
) -> ShieldedChangeSet {
    let mut round = ShieldedChangeSet::default();
    if !removed.is_empty() {
        round
            .removed_activity_ids
            .insert(id, removed.into_iter().collect::<BTreeSet<_>>());
    }
    for entry_id in upserted {
        round.record_activity_entry(
            id,
            ShieldedActivityEntry {
                id: entry_id,
                kind: ShieldedActivityKind::Received,
                direction: ShieldedDirection::In,
                amount,
                fee: None,
                counterparty: None,
                memo: None,
                block_height: None,
                status: ShieldedActivityStatus::Confirmed,
                created_at_ms: 0,
                min_note_position: None,
                note_cmxs: vec![entry_id],
                spent_nullifiers: Vec::new(),
            },
        );
    }
    round
}

/// TEST ONLY — see the module doc. Delivers one round for `walletId` and
/// `accountIndex` to `bridge`: `removedIds` and `upsertedIds` are
/// concatenated 32-byte entry ids. Throws `DashSDKException` when the
/// fixture is malformed or the round fails.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ShieldedActivityRoundTestHook_nativeDeliverShieldedActivityRound(
    mut env: JNIEnv,
    _class: JClass,
    bridge: JObject,
    wallet_id: JByteArray,
    account_index: jint,
    removed_ids: JByteArray,
    upserted_ids: JByteArray,
    amount: jni::sys::jlong,
) {
    guard(&mut env, (), |env| {
        let fixture = (|| -> Result<([u8; 32], ShieldedChangeSet, u64), String> {
            let wallet: [u8; 32] = env
                .convert_byte_array(&wallet_id)
                .map_err(|e| e.to_string())?
                .try_into()
                .map_err(|_| "walletId must be 32 bytes".to_string())?;
            let account =
                u32::try_from(account_index).map_err(|_| "negative account".to_string())?;
            let removed = ids(&env
                .convert_byte_array(&removed_ids)
                .map_err(|e| e.to_string())?)?;
            let upserted = ids(&env
                .convert_byte_array(&upserted_ids)
                .map_err(|e| e.to_string())?)?;
            let amount = u64::try_from(amount).map_err(|_| "negative amount".to_string())?;
            let bits = env
                .call_method(&bridge, "persistenceCapabilitiesBits", "()J", &[])
                .and_then(|value| value.j())
                .map_err(|e| e.to_string())?;
            Ok((
                wallet,
                build_round(SubwalletId::new(wallet, account), removed, upserted, amount),
                bits as u64,
            ))
        })();
        let (wallet, round, bits) = match fixture {
            Ok(value) => value,
            Err(message) => {
                throw_sdk_exception(env, 99, &format!("shielded activity fixture: {message}"));
                return;
            }
        };
        let global = match env.new_global_ref(&bridge) {
            Ok(global) => global,
            Err(_) => {
                throw_sdk_exception(env, 99, "NewGlobalRef(persistence bridge) failed");
                return;
            }
        };
        // The persister owns the context box and frees it on drop.
        let ctx = Box::into_raw(Box::new(KotlinPersistenceCtx::new(global)));
        let mut vtable = build_vtable(ctx as *mut c_void);
        restrict_account_writers(env, &bridge, &mut vtable);
        let extension = build_extension(env, &bridge);
        let persister = FFIPersister::new_with_persistence_capabilities_and_extensions(
            vtable,
            PersistenceCapabilities::from_bits_retain(bits),
            PersistenceExtensionCallbacks {
                remove_shielded_activity: extension.on_remove_shielded_activity_fn,
                ..Default::default()
            },
        );
        let result = persister.store(
            wallet,
            PlatformWalletChangeSet {
                shielded: Some(round),
                ..Default::default()
            },
        );
        drop(persister);
        if let Err(e) = result {
            throw_sdk_exception(env, 99, &format!("shielded activity round failed: {e}"));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_build_one_removal_set_and_a_receipt_per_upsert() {
        let id = SubwalletId::new([1; 32], 2);
        let round = build_round(id, vec![[3; 32]], vec![[4; 32], [5; 32]], 700);
        assert_eq!(round.removed_activity_ids[&id], BTreeSet::from([[3; 32]]));
        let rows = &round.activity_entries[&id];
        assert_eq!(rows.len(), 2);
        assert!(rows
            .iter()
            .all(|row| row.amount == 700 && row.note_cmxs == [row.id]));
        assert!(build_round(id, Vec::new(), Vec::new(), 1).is_empty());
    }

    #[test]
    fn should_reject_a_partial_id() {
        assert!(ids(&[0; 33]).is_err());
        assert_eq!(ids(&[7; 64]).unwrap(), [[7; 32], [7; 32]]);
    }
}
