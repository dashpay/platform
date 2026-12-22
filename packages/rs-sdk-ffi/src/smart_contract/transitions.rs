//! An evonode's vote in a poll about a contract with code.

use super::required_json;
use crate::decision_proposal::{required_identifier, sdk_wrapper};
use crate::types::{FFINetwork, SDKHandle, SignerHandle};
use crate::voting::masternode_vote::MasternodeVoter;
use crate::wait_result::{with_wait_result, WaitEvidence};
use crate::{DashSDKResult, FFIError};
use dash_sdk::dpp::identity::signer::Signer;
use dash_sdk::dpp::prelude::IdentityPublicKey;
use dash_sdk::dpp::smart_contract::poll::ContractPollSubject;
use std::ffi::c_char;

/// Votes for an evonode in a poll about a contract: that its node is ready to run a version, or
/// that the network should act against the contract (`in_favour` true), or withdraws its vote
/// (`in_favour` false). Builds the vote, signs it with the masternode voting key derived from
/// `voting_private_key`, broadcasts it for `voter_pro_tx_hash` and waits for the response. Every
/// argument is read before anything reaches the network. The vote is free.
///
/// Platform decides whether the vote is accepted: only an evonode's counts, in a poll that is
/// open, and it changes a limited number of times. A network below protocol version 17 has no
/// such polls, which is an error.
///
/// # Parameters
/// * `sdk_handle` - Handle to the SDK instance.
/// * `contract_id` - The contract's id, base58.
/// * `subject_json` - What the poll is about, as `dash_sdk_smart_contract_query` writes the
///   `subject` of a poll.
/// * `in_favour` - `true` to vote in favour, `false` to withdraw this evonode's vote.
/// * `voter_pro_tx_hash` - Pointer to the evonode's 32-byte pro_tx_hash in wire order, as
///   `dash_sdk_emergency_switch_vote` takes it (NOT the byte order of the hex Core displays,
///   which is its reverse).
/// * `voting_private_key` - Pointer to the 32-byte masternode voting private key. It never
///   leaves this call.
/// * `network` - The network, used for the WIF encoding inside the signer only.
///
/// # Returns
/// No data on success, or an error.
///
/// # Safety
/// - `sdk_handle` must be a valid pointer to an initialized `SDKHandle`.
/// - `contract_id` and `subject_json` must be valid pointers to NUL-terminated strings.
/// - `voter_pro_tx_hash` and `voting_private_key` must each point to 32 readable bytes. All
///   must stay valid for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_smart_contract_vote(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    subject_json: *const c_char,
    in_favour: bool,
    voter_pro_tx_hash: *const u8,
    voting_private_key: *const u8,
    network: FFINetwork,
) -> DashSDKResult {
    smart_contract_vote(
        sdk_handle,
        contract_id,
        subject_json,
        in_favour,
        voter_pro_tx_hash,
        voting_private_key,
        network,
        &mut WaitEvidence::discard(),
    )
}

/// The same as [`dash_sdk_smart_contract_vote`], and on success it also writes the evidence of
/// the wait (`crate::wait_result`) to `wait_result_json_out`, to be freed with
/// `dash_sdk_string_free`. On failure `wait_result_json_out` is left null.
///
/// # Safety
/// - As for [`dash_sdk_smart_contract_vote`].
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn dash_sdk_smart_contract_vote_with_wait_result(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    subject_json: *const c_char,
    in_favour: bool,
    voter_pro_tx_hash: *const u8,
    voting_private_key: *const u8,
    network: FFINetwork,
    wait_result_json_out: *mut *mut c_char,
) -> DashSDKResult {
    with_wait_result(wait_result_json_out, |evidence| {
        smart_contract_vote(
            sdk_handle,
            contract_id,
            subject_json,
            in_favour,
            voter_pro_tx_hash,
            voting_private_key,
            network,
            evidence,
        )
    })
}

#[allow(clippy::too_many_arguments)]
unsafe fn smart_contract_vote(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    subject_json: *const c_char,
    in_favour: bool,
    voter_pro_tx_hash: *const u8,
    voting_private_key: *const u8,
    network: FFINetwork,
    evidence: &mut WaitEvidence,
) -> DashSDKResult {
    match vote_inner(
        sdk_handle,
        contract_id,
        subject_json,
        in_favour,
        evidence,
        || MasternodeVoter::from_raw(voter_pro_tx_hash, voting_private_key, network),
    ) {
        Ok(()) => DashSDKResult::success(std::ptr::null_mut()),
        Err(error) => DashSDKResult::error(error.into()),
    }
}

/// Votes for an evonode in a poll about a contract with the host's signer: the vote of
/// `dash_sdk_smart_contract_vote`, signed by `signer_handle` instead of a raw voting private
/// key. The voting key is built from `voting_address` exactly as
/// `dash_sdk_emergency_switch_vote_with_signer` builds it, so the signer's callback receives the
/// voting address as the key data. The private key stays with the host.
///
/// # Parameters
/// * `voting_address` - Pointer to the evonode's 20-byte voting address: the hash160 of the
///   compressed voting public key (`dash_sdk_masternode_voting_address_from_private_key`
///   forms it from the private key).
/// * `signer_handle` - The signer that signs with the voting key.
///
/// The others are those of `dash_sdk_smart_contract_vote`.
///
/// # Returns
/// No data on success, or an error. A signer that cannot sign with the voting key fails the
/// call with the signer's error.
///
/// # Safety
/// - `sdk_handle` must be a valid pointer to an initialized `SDKHandle`.
/// - `contract_id` and `subject_json` must be valid pointers to NUL-terminated strings.
/// - `voter_pro_tx_hash` must point to 32 readable bytes and `voting_address` to 20. All must
///   stay valid for the duration of the call.
/// - `signer_handle` must be a valid signer handle that outlives the call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_smart_contract_vote_with_signer(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    subject_json: *const c_char,
    in_favour: bool,
    voter_pro_tx_hash: *const u8,
    voting_address: *const u8,
    signer_handle: *const SignerHandle,
) -> DashSDKResult {
    smart_contract_vote_with_signer(
        sdk_handle,
        contract_id,
        subject_json,
        in_favour,
        voter_pro_tx_hash,
        voting_address,
        signer_handle,
        &mut WaitEvidence::discard(),
    )
}

/// The same as [`dash_sdk_smart_contract_vote_with_signer`], and on success it also writes the
/// evidence of the wait (`crate::wait_result`) to `wait_result_json_out`, to be freed with
/// `dash_sdk_string_free`. On failure `wait_result_json_out` is left null.
///
/// # Safety
/// - As for [`dash_sdk_smart_contract_vote_with_signer`].
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn dash_sdk_smart_contract_vote_with_signer_with_wait_result(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    subject_json: *const c_char,
    in_favour: bool,
    voter_pro_tx_hash: *const u8,
    voting_address: *const u8,
    signer_handle: *const SignerHandle,
    wait_result_json_out: *mut *mut c_char,
) -> DashSDKResult {
    with_wait_result(wait_result_json_out, |evidence| {
        smart_contract_vote_with_signer(
            sdk_handle,
            contract_id,
            subject_json,
            in_favour,
            voter_pro_tx_hash,
            voting_address,
            signer_handle,
            evidence,
        )
    })
}

#[allow(clippy::too_many_arguments)]
unsafe fn smart_contract_vote_with_signer(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    subject_json: *const c_char,
    in_favour: bool,
    voter_pro_tx_hash: *const u8,
    voting_address: *const u8,
    signer_handle: *const SignerHandle,
    evidence: &mut WaitEvidence,
) -> DashSDKResult {
    match vote_inner(
        sdk_handle,
        contract_id,
        subject_json,
        in_favour,
        evidence,
        || MasternodeVoter::from_signer_handle(voter_pro_tx_hash, voting_address, signer_handle),
    ) {
        Ok(()) => DashSDKResult::success(std::ptr::null_mut()),
        Err(error) => DashSDKResult::error(error.into()),
    }
}

/// The body both entry points share. `read_voter` reads the evonode's arguments, before anything
/// reaches the network.
unsafe fn vote_inner<S, F>(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
    subject_json: *const c_char,
    in_favour: bool,
    evidence: &mut WaitEvidence,
    read_voter: F,
) -> Result<(), FFIError>
where
    S: Signer<IdentityPublicKey>,
    F: FnOnce() -> Result<MasternodeVoter<S>, FFIError>,
{
    let wrapper = sdk_wrapper(sdk_handle)?;
    let contract_id = required_identifier(contract_id, "contract_id")?;
    let subject: ContractPollSubject = required_json(subject_json, "subject_json")?;
    let voter = read_voter()?;
    wrapper.runtime.block_on(async {
        let vote = wrapper
            .sdk
            .contract_vote(contract_id, &subject, in_favour)
            .await?;
        voter.put_vote(&wrapper.sdk, &vote, evidence).await
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signer::{dash_sdk_signer_destroy, signer_handle_from_single_key};
    use crate::test_utils::test_utils::{create_mock_sdk_handle, destroy_mock_sdk_handle};
    use crate::types::Network;
    use crate::{dash_sdk_error_free, DashSDKErrorCode};
    use simple_signer::SingleKeySigner;
    use std::ffi::CString;
    use std::ptr::null;

    /// Whether `result` failed because an argument is wrong; the error is freed.
    unsafe fn is_refused(result: DashSDKResult) -> bool {
        assert!(result.data.is_null());
        assert!(!result.error.is_null(), "expected an error");
        let code = (*result.error).code;
        dash_sdk_error_free(result.error);
        code == DashSDKErrorCode::InvalidParameter
    }

    #[test]
    fn should_read_every_argument_of_a_vote_before_it_reaches_the_network() {
        let handle = create_mock_sdk_handle();
        let contract_id =
            CString::new("8qbHbw2BbbTHBW1sbeqakYXVKRQM8Ne7pLK7m6CVfeR").expect("no NUL");
        let subject = CString::new(
            r#"{"$type":"versionReady","version":2,"manifestHash":"AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI="}"#,
        )
        .expect("no NUL");
        let other = CString::new("{}").expect("no NUL");
        let pro_tx_hash = [1u8; 32];
        let voting_key = [2u8; 32];
        let voting_address = [3u8; 20];
        let signer = signer_handle_from_single_key(
            SingleKeySigner::new_from_slice(&voting_key, Network::Testnet).expect("a key"),
        );
        let (id, about, hash) = (contract_id.as_ptr(), subject.as_ptr(), pro_tx_hash.as_ptr());
        unsafe {
            let vote = |sdk, id, about, hash, key| {
                is_refused(dash_sdk_smart_contract_vote(
                    sdk,
                    id,
                    about,
                    true,
                    hash,
                    key,
                    FFINetwork::Testnet,
                ))
            };
            let key = voting_key.as_ptr();
            assert!(vote(null(), id, about, hash, key));
            assert!(vote(handle, null(), about, hash, key));
            assert!(vote(handle, other.as_ptr(), about, hash, key));
            assert!(vote(handle, id, null(), hash, key));
            assert!(vote(handle, id, other.as_ptr(), hash, key));
            assert!(vote(handle, id, about, null(), key));
            assert!(vote(handle, id, about, hash, null()));

            let vote = |hash, address, signer| {
                is_refused(dash_sdk_smart_contract_vote_with_signer(
                    handle, id, about, true, hash, address, signer,
                ))
            };
            let address = voting_address.as_ptr();
            assert!(vote(null(), address, signer));
            assert!(vote(hash, null(), signer));
            assert!(vote(hash, address, null()));

            dash_sdk_signer_destroy(signer);
            destroy_mock_sdk_handle(handle);
        }
    }
}
