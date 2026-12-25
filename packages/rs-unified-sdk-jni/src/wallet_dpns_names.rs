//! JNI exports for an identity's DPNS names and contests on a
//! `platform-wallet` wallet: the name sync of one identity
//! (`platform_wallet_sync_dpns_names`) and the vote state of a contest the
//! identity contends in (`platform_wallet_fetch_contest_vote_state`).
//!
//! Each export calls one `platform-wallet-ffi` entry point. The wallet
//! decides what is fetched, merged and persisted (the names reach the host's
//! store through the persistence callback); this module only reads the JVM
//! arguments and copies the plain result into compact JSON, freeing the
//! Rust-owned snapshot before it returns.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.WalletDpnsNative`,
//! driven by `ManagedPlatformWalletDpnsNames.kt`. Swift calls the same
//! functions from `ManagedPlatformWallet.syncDpnsNames(identityId:)` and
//! `fetchContestVoteState(identityId:label:)`.

use crate::dpns_marketplace::{hex32, new_jstring, read_cstring, read_id32};
use crate::support::{guard, take_pwffi_error};
use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jlong, jstring};
use jni::JNIEnv;
use platform_wallet_ffi::dpns::{
    contest_vote_state_ffi_free, ContestContenderFFI, ContestVoteStateFFI, ContestWinnerKindFFI,
};
use platform_wallet_ffi::handle::Handle;
use serde_json::{json, Value};
use std::ffi::CStr;
use std::ptr;

/// `WalletDpnsNative.syncDpnsNames(walletHandle, identityId): Long`, over
/// `platform_wallet_sync_dpns_names`: the number of labels the sync added to
/// the identity's names (a `u32`, carried exactly in a `long`).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletDpnsNative_syncDpnsNames(
    mut env: JNIEnv,
    _class: JClass,
    wallet: jlong,
    identity_id: JByteArray,
) -> jlong {
    guard(&mut env, 0, |env| {
        let Some(identity_id) = read_id32(env, &identity_id, "identityId") else {
            return 0;
        };
        let mut added = 0u32;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_sync_dpns_names(
                wallet as Handle,
                identity_id.as_ptr(),
                &mut added,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        jlong::from(added)
    })
}

/// The winner of a contest as `{"kind": ...}`, with the identity for a won
/// contest. A kind byte this build does not know is written as its number,
/// so the Kotlin decoder refuses it rather than reading it as open.
fn winner_json(kind: u8, identity_id: &[u8; 32]) -> Value {
    if kind == ContestWinnerKindFFI::None as u8 {
        json!({ "kind": "none" })
    } else if kind == ContestWinnerKindFFI::WonByIdentity as u8 {
        json!({ "kind": "wonByIdentity", "identityId": hex32(identity_id) })
    } else if kind == ContestWinnerKindFFI::Locked as u8 {
        json!({ "kind": "locked" })
    } else {
        json!({ "kind": kind })
    }
}

/// `{"label", "endTimeMs": decimal string, "contenders": [{"identityId": hex,
/// "voteTally"}], "abstainVotes", "lockVotes", "winner": {"kind", "identityId"?}}`.
/// `endTimeMs` is a `u64`, written as a decimal string so no JSON reader
/// rounds it.
///
/// # Safety
/// `state` must be a snapshot `platform_wallet_fetch_contest_vote_state`
/// filled: `label` null or a C string, `contenders_ptr` null or
/// `contenders_count` readable rows.
unsafe fn contest_vote_state_json(state: &ContestVoteStateFFI) -> String {
    let label = if state.label.is_null() {
        String::new()
    } else {
        CStr::from_ptr(state.label).to_string_lossy().into_owned()
    };
    let contenders: &[ContestContenderFFI] =
        if state.contenders_ptr.is_null() || state.contenders_count == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(state.contenders_ptr, state.contenders_count)
        };
    json!({
        "label": label,
        "endTimeMs": state.end_time_ms.to_string(),
        "contenders": contenders
            .iter()
            .map(|c| json!({ "identityId": hex32(&c.identity_id), "voteTally": c.vote_tally }))
            .collect::<Vec<_>>(),
        "abstainVotes": state.abstain_votes,
        "lockVotes": state.lock_votes,
        "winner": winner_json(state.winner_kind, &state.winner_identity_id),
    })
    .to_string()
}

/// Frees the snapshot's owned allocations when it goes out of scope, on
/// every path (an error, a JNI failure, an unwind).
struct ContestVoteStateGuard(ContestVoteStateFFI);

impl Drop for ContestVoteStateGuard {
    fn drop(&mut self) {
        unsafe { contest_vote_state_ffi_free(&mut self.0) };
    }
}

/// `WalletDpnsNative.fetchContestVoteState(walletHandle, identityId, label):
/// String?`, over `platform_wallet_fetch_contest_vote_state`: the JSON of
/// [`contest_vote_state_json`], or null with no exception when the wallet
/// finds no such contest for the identity.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletDpnsNative_fetchContestVoteState(
    mut env: JNIEnv,
    _class: JClass,
    wallet: jlong,
    identity_id: JByteArray,
    label: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(identity_id) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let Some(label) = read_cstring(env, &label, "label") else {
            return ptr::null_mut();
        };
        let mut state = ContestVoteStateGuard(ContestVoteStateFFI::empty());
        let mut found = false;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_fetch_contest_vote_state(
                wallet as Handle,
                identity_id.as_ptr(),
                label.as_ptr(),
                &mut state.0,
                &mut found,
            )
        };
        if take_pwffi_error(env, result) || !found {
            return ptr::null_mut();
        }
        let json = unsafe { contest_vote_state_json(&state.0) };
        new_jstring(env, json)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    #[test]
    fn should_write_a_won_contest_with_its_winner_and_the_end_time_as_text() {
        let mut contenders = [
            ContestContenderFFI {
                identity_id: [0x01; 32],
                vote_tally: 3,
            },
            ContestContenderFFI {
                identity_id: [0x02; 32],
                vote_tally: 0,
            },
        ];
        let label = CString::new("al\"ice").unwrap();
        let state = ContestVoteStateFFI {
            label: label.as_ptr() as *mut _,
            end_time_ms: u64::MAX,
            contenders_ptr: contenders.as_mut_ptr(),
            contenders_count: contenders.len(),
            abstain_votes: 4,
            lock_votes: 5,
            winner_kind: ContestWinnerKindFFI::WonByIdentity as u8,
            winner_identity_id: [0x01; 32],
        };
        let value: Value =
            serde_json::from_str(&unsafe { contest_vote_state_json(&state) }).unwrap();
        assert_eq!(value["label"], "al\"ice");
        assert_eq!(value["endTimeMs"], u64::MAX.to_string());
        assert_eq!(value["contenders"][0]["identityId"], "01".repeat(32));
        assert_eq!(value["contenders"][0]["voteTally"], 3);
        assert_eq!(value["contenders"][1]["voteTally"], 0);
        assert_eq!(value["abstainVotes"], 4);
        assert_eq!(value["lockVotes"], 5);
        assert_eq!(value["winner"]["kind"], "wonByIdentity");
        assert_eq!(value["winner"]["identityId"], "01".repeat(32));
    }

    #[test]
    fn should_write_an_open_contest_with_no_contenders_and_no_winner_identity() {
        let state = ContestVoteStateFFI::empty();
        let value: Value =
            serde_json::from_str(&unsafe { contest_vote_state_json(&state) }).unwrap();
        assert_eq!(value["label"], "");
        assert_eq!(value["endTimeMs"], "0");
        assert_eq!(value["contenders"], json!([]));
        assert_eq!(value["winner"], json!({ "kind": "none" }));
    }

    #[test]
    fn should_write_a_locked_contest_without_an_identity_and_an_unknown_kind_as_its_number() {
        assert_eq!(
            winner_json(ContestWinnerKindFFI::Locked as u8, &[0x09; 32]),
            json!({ "kind": "locked" })
        );
        assert_eq!(winner_json(7, &[0x09; 32]), json!({ "kind": 7 }));
    }
}
