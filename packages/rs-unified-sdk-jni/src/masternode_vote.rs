//! JNI export for a masternode vote signed with the wallet's own HD voting
//! key: `platform_wallet_manager_masternode_cast_contested_resource_vote`.
//!
//! The wallet finds which of its `ProviderVotingKeys` keys the masternode
//! registered, derives it through the host's mnemonic resolver, signs,
//! broadcasts and waits for Platform's proof, all in Rust; no voting private
//! key crosses this boundary. This module only reads the JVM arguments,
//! refusing a number outside the width the FFI takes, and makes the one call.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.MasternodeVoteNative`,
//! driven by `PlatformWalletManagerMasternodeVote.kt`. Swift calls the same
//! function from `PlatformWalletManager.castMasternodeContestedResourceVote`.

use crate::dpns_marketplace::{read_cstring, read_id32};
use crate::support::{guard, read_jcstring, take_pwffi_error, throw_sdk_exception, JCStringError};
use crate::wait_result::{wanted_into, WaitResultOut};
use jni::objects::{JByteArray, JClass, JObjectArray, JString};
use jni::sys::{jboolean, jint, jlong, JNI_FALSE};
use jni::JNIEnv;
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::masternode_vote::platform_wallet_manager_masternode_cast_contested_resource_vote_with_wait_result;
use rs_sdk_ffi::MnemonicResolverHandle;
use std::ffi::CString;
use std::ptr;

/// The contender of a vote towards an identity: `Ok(None)` for JVM null.
/// A value holding a NUL, or one that cannot be read, throws.
fn read_optional_cstring(
    env: &mut JNIEnv,
    value: &JString,
    field: &str,
) -> Result<Option<CString>, ()> {
    if value.is_null() {
        return Ok(None);
    }
    match read_jcstring(env, value) {
        Ok(value) => Ok(Some(value)),
        Err(JCStringError::InteriorNul) => {
            throw_sdk_exception(env, 1, &format!("{field} must not contain NUL"));
            Err(())
        }
        Err(e) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} {e}"));
            Err(())
        }
    }
}

/// `MasternodeVoteNative.castContestedResourceVote(managerHandle, walletId,
/// proTxHash, dataContractId, documentTypeName, indexName, indexValuesJson,
/// voteChoice, contenderIdentityId, hasVotingKeyIndexHint,
/// votingKeyIndexHint, mnemonicResolverHandle): Long`.
///
/// Descriptor:
/// `(J[B[BLjava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;ILjava/lang/String;ZJJ)J`.
///
/// Returns the `ProviderVotingKeys` index of the key that signed (a `u32`,
/// carried exactly in a `long`). `voteChoice` is the FFI byte (0 towards
/// `contenderIdentityId`, 1 abstain, 2 lock) and `votingKeyIndexHint` a
/// `u32`: a value outside those widths is refused here before any call, so
/// it can not truncate into another choice or index.
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_MasternodeVoteNative_castContestedResourceVote(
    mut env: JNIEnv,
    _class: JClass,
    manager: jlong,
    wallet_id: JByteArray,
    pro_tx_hash: JByteArray,
    data_contract_id: JString,
    document_type_name: JString,
    index_name: JString,
    index_values_json: JString,
    vote_choice: jint,
    contender_identity_id: JString,
    has_voting_key_index_hint: jboolean,
    voting_key_index_hint: jlong,
    mnemonic_resolver: jlong,
    wait_result_out: JObjectArray,
) -> jlong {
    guard(&mut env, 0, |env| {
        let Some(wallet_id) = read_id32(env, &wallet_id, "walletId") else {
            return 0;
        };
        let Some(pro_tx_hash) = read_id32(env, &pro_tx_hash, "proTxHash") else {
            return 0;
        };
        let Some(contract_id) = read_cstring(env, &data_contract_id, "dataContractId") else {
            return 0;
        };
        let Some(document_type) = read_cstring(env, &document_type_name, "documentTypeName") else {
            return 0;
        };
        let Some(index_name) = read_cstring(env, &index_name, "indexName") else {
            return 0;
        };
        let Some(index_values) = read_cstring(env, &index_values_json, "indexValues") else {
            return 0;
        };
        let Ok(choice) = u8::try_from(vote_choice) else {
            throw_sdk_exception(
                env,
                1,
                &format!("voteChoice {vote_choice} is not a vote choice byte"),
            );
            return 0;
        };
        let Ok(contender) =
            read_optional_cstring(env, &contender_identity_id, "contenderIdentityId")
        else {
            return 0;
        };
        let has_hint = has_voting_key_index_hint != JNI_FALSE;
        let hint = if has_hint {
            let Ok(hint) = u32::try_from(voting_key_index_hint) else {
                throw_sdk_exception(
                    env,
                    1,
                    &format!(
                        "votingKeyIndexHint {voting_key_index_hint} is outside 0..={}",
                        u32::MAX
                    ),
                );
                return 0;
            };
            hint
        } else {
            0
        };
        if mnemonic_resolver == 0 {
            throw_sdk_exception(env, 1, "mnemonicResolverHandle must not be 0");
            return 0;
        }
        let mut key_index = 0u32;
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return 0;
        };
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_manager_masternode_cast_contested_resource_vote_with_wait_result(
                manager as Handle,
                wallet_id.as_ptr(),
                pro_tx_hash.as_ptr(),
                contract_id.as_ptr(),
                document_type.as_ptr(),
                index_name.as_ptr(),
                index_values.as_ptr(),
                choice,
                contender
                    .as_ref()
                    .map_or(ptr::null(), |value| value.as_ptr()),
                has_hint,
                hint,
                mnemonic_resolver as *mut MnemonicResolverHandle,
                &mut key_index,
                evidence.slot(wanted),
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        {
            let value = jlong::from(key_index);
            evidence.deliver(env, &wait_result_out);
            value
        }
    })
}
