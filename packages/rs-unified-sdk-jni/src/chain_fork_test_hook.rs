//! Test-only entry points: have a Kotlin `NativePersistenceBridge` follow a chain fork, and take
//! InstantSend locks, through the callback tables a wallet manager gets.
//!
//! A fork otherwise needs a synced wallet whose chain is replaced. Compiled only with the
//! `test-hooks` feature and declared only in the SDK's test sources (`ChainForkTestHook`).

use crate::chain_fork::{outpoints, txids};
use crate::persistence::KotlinPersistenceCtx;
use crate::support::{guard, throw_sdk_exception};
use crate::wallet_manager::{bridge_persistence, BridgePersistence};
use jni::objects::{JByteArray, JClass, JObject};
use jni::sys::{jbyteArray, jint};
use jni::JNIEnv;
use platform_wallet_ffi::platform_wallet_test_host_chain_fork;
use platform_wallet_ffi::types::{platform_wallet_identifier_array_free, IdentifierArray};
use std::ptr;

fn wallet_id(env: &JNIEnv, id: &JByteArray) -> Result<[u8; 32], String> {
    env.convert_byte_array(id)
        .map_err(|error| error.to_string())?
        .try_into()
        .map_err(|_| "walletId must be 32 bytes".to_string())
}

/// Follow a fork as `platform_wallet_test_host_chain_fork` describes. The lists are packed as in
/// `onFollowChainFork`. Returns the txids that went, or `null` for a bridge that does not follow
/// forks. A round that failed throws `DashSDKException` with its code.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ChainForkTestHook_nativeFollowChainFork(
    mut env: JNIEnv,
    _class: JClass,
    bridge: JObject,
    wallet: JByteArray,
    height: jint,
    removed: JByteArray,
    unconfirmed: JByteArray,
    restored: JByteArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let fork = (|| {
            let read = |list| {
                env.convert_byte_array(list)
                    .map_err(|error| error.to_string())
            };
            Ok::<_, String>((
                wallet_id(env, &wallet)?,
                txids("removed", &read(&removed)?)?,
                txids("unconfirmed", &read(&unconfirmed)?)?,
                outpoints(&read(&restored)?)?,
            ))
        })();
        let (id, removed, unconfirmed, restored) = match fork {
            Ok(fork) => fork,
            Err(error) => {
                throw_sdk_exception(env, 99, &error);
                return ptr::null_mut();
            }
        };
        let Some(BridgePersistence {
            callbacks,
            extension,
            declared,
            ..
        }) = bridge_persistence(env, &bridge)
        else {
            return ptr::null_mut();
        };
        let mut follows = false;
        let mut gone = IdentifierArray::empty();
        // SAFETY: the tables are live and fully sized, every list is as long as counted, and the
        // vtable's `release_fn` frees the context before this returns.
        let rc = unsafe {
            platform_wallet_test_host_chain_fork(
                &callbacks,
                &declared,
                &extension,
                id.as_ptr(),
                height as u32,
                removed.as_ptr(),
                removed.len(),
                unconfirmed.as_ptr(),
                unconfirmed.len(),
                restored.as_ptr(),
                restored.len(),
                &mut follows,
                &mut gone,
            )
        };
        // SAFETY: `gone` is the array the call above filled, or the empty one.
        let packed = unsafe {
            let packed = crate::persistence::slice_or_empty(gone.items, gone.count).concat();
            platform_wallet_identifier_array_free(&mut gone);
            packed
        };
        if rc != 0 {
            throw_sdk_exception(env, rc, "the store did not follow the chain fork");
            return ptr::null_mut();
        }
        if !follows {
            return ptr::null_mut();
        }
        env.byte_array_from_slice(&packed)
            .map(|array| array.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Call the slot of a round's InstantSend locks, inside whatever round the caller opened, and
/// return its code. Throws for a bridge the slot is not wired for.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ChainForkTestHook_nativeSendInstantLocks(
    mut env: JNIEnv,
    _class: JClass,
    bridge: JObject,
    wallet: JByteArray,
    locked: JByteArray,
) -> jint {
    guard(&mut env, 1, |env| {
        let locks = (|| {
            let locked = env
                .convert_byte_array(&locked)
                .map_err(|error| error.to_string())?;
            Ok::<_, String>((wallet_id(env, &wallet)?, txids("locked", &locked)?))
        })();
        let (id, locked) = match locks {
            Ok(locks) => locks,
            Err(error) => {
                throw_sdk_exception(env, 99, &error);
                return 1;
            }
        };
        let Some(BridgePersistence {
            context, extension, ..
        }) = bridge_persistence(env, &bridge)
        else {
            return 1;
        };
        let code = extension
            .on_persist_wallet_changeset_instant_locks_fn
            // SAFETY: the context is the live one of this bridge, the list as long as counted.
            .map(|slot| unsafe {
                slot(context.cast(), id.as_ptr(), locked.as_ptr(), locked.len())
            });
        // SAFETY: boxed by `bridge_persistence` and handed to no manager.
        drop(unsafe { Box::<KotlinPersistenceCtx>::from_raw(context) });
        code.unwrap_or_else(|| {
            throw_sdk_exception(env, 99, "the bridge takes no InstantSend locks");
            1
        })
    })
}
