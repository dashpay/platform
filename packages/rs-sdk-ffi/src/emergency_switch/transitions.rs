//! Emergency switch writes: an evonode's vote that flips a switch or withdraws its flip.

use super::required_switch;
use crate::decision_proposal::sdk_wrapper;
use crate::types::{FFINetwork, SDKHandle, SignerHandle};
use crate::voting::masternode_vote::MasternodeVoter;
use crate::wait_result::{with_wait_result, WaitEvidence};
use crate::{DashSDKResult, FFIError};
use dash_sdk::dpp::identity::signer::Signer;
use dash_sdk::dpp::prelude::IdentityPublicKey;
use std::ffi::c_char;

/// Flips an emergency switch for an evonode (`flipped` true), or withdraws its flip
/// (`flipped` false): builds the vote, signs it with the masternode voting key derived from
/// `voting_private_key`, broadcasts it for `voter_pro_tx_hash` and waits for the response.
/// Every argument is read before anything reaches the network. The vote is free.
///
/// Platform decides whether the vote is accepted: only an evonode's counts, a flip changes a
/// limited number of times, and it is not withdrawn while the feature is paused. A refused
/// vote fails with Platform's error; nothing is checked here. A network below protocol
/// version 16 has no emergency switches, which is an error.
///
/// The signer, the voting key and the voter identity are derived exactly as
/// `dash_sdk_decision_proposal_cast_vote` derives them, and a refused voting key is
/// explained the same way.
///
/// # Parameters
/// * `sdk_handle` - Handle to the SDK instance.
/// * `switch_name` - The switch's camelCase name, as `dash_sdk_emergency_switches_get` writes
///   it (for example `"stopTransfersToCore"`).
/// * `flipped` - `true` to flip the switch, `false` to withdraw this evonode's flip.
/// * `voter_pro_tx_hash` - Pointer to the evonode's 32-byte pro_tx_hash in wire order, as
///   `dash_sdk_decision_proposal_cast_vote` takes it (NOT the byte order of the hex Core
///   displays, which is its reverse). The bytes are reversed here.
/// * `voting_private_key` - Pointer to the 32-byte masternode voting private key. It never
///   leaves this call.
/// * `network` - The network, used for the WIF encoding inside the signer only.
///
/// # Returns
/// No data on success, or an error.
///
/// # Safety
/// - `sdk_handle` must be a valid pointer to an initialized `SDKHandle`.
/// - `switch_name` must be a valid pointer to a NUL-terminated string.
/// - `voter_pro_tx_hash` and `voting_private_key` must each point to 32 readable bytes. All
///   must stay valid for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_emergency_switch_vote(
    sdk_handle: *const SDKHandle,
    switch_name: *const c_char,
    flipped: bool,
    voter_pro_tx_hash: *const u8,
    voting_private_key: *const u8,
    network: FFINetwork,
) -> DashSDKResult {
    emergency_switch_vote(
        sdk_handle,
        switch_name,
        flipped,
        voter_pro_tx_hash,
        voting_private_key,
        network,
        &mut WaitEvidence::discard(),
    )
}

/// The same as [`dash_sdk_emergency_switch_vote`], and on success it also writes the evidence of the wait
/// (`crate::wait_result`) to `wait_result_json_out`, to be freed with
/// `dash_sdk_string_free`. On failure `wait_result_json_out` is left null.
///
/// # Safety
/// - As for [`dash_sdk_emergency_switch_vote`].
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_emergency_switch_vote_with_wait_result(
    sdk_handle: *const SDKHandle,
    switch_name: *const c_char,
    flipped: bool,
    voter_pro_tx_hash: *const u8,
    voting_private_key: *const u8,
    network: FFINetwork,
    wait_result_json_out: *mut *mut c_char,
) -> DashSDKResult {
    with_wait_result(wait_result_json_out, |evidence| {
        emergency_switch_vote(
            sdk_handle,
            switch_name,
            flipped,
            voter_pro_tx_hash,
            voting_private_key,
            network,
            evidence,
        )
    })
}

unsafe fn emergency_switch_vote(
    sdk_handle: *const SDKHandle,
    switch_name: *const c_char,
    flipped: bool,
    voter_pro_tx_hash: *const u8,
    voting_private_key: *const u8,
    network: FFINetwork,
    evidence: &mut WaitEvidence,
) -> DashSDKResult {
    match vote_inner(sdk_handle, switch_name, flipped, evidence, || {
        MasternodeVoter::from_raw(voter_pro_tx_hash, voting_private_key, network)
    }) {
        Ok(()) => DashSDKResult::success(std::ptr::null_mut()),
        Err(error) => DashSDKResult::error(error.into()),
    }
}

/// Flips an emergency switch for an evonode, or withdraws its flip, with the host's signer:
/// the same vote as `dash_sdk_emergency_switch_vote`, from the same switch and `flipped`
/// arguments read the same way, signed by `signer_handle` instead of a raw voting private
/// key. Every argument is read before anything reaches the network.
///
/// The voting key is built from `voting_address` exactly as
/// `dash_sdk_decision_proposal_cast_vote_with_signer` builds it, so the signer's callback
/// receives the voting address as the key data. The private key stays with the host.
///
/// # Parameters
/// * `sdk_handle` - Handle to the SDK instance.
/// * `switch_name` - The switch's camelCase name.
/// * `flipped` - `true` to flip the switch, `false` to withdraw this evonode's flip.
/// * `voter_pro_tx_hash` - Pointer to the evonode's 32-byte pro_tx_hash in wire order, as
///   `dash_sdk_emergency_switch_vote` takes it. The bytes are reversed here.
/// * `voting_address` - Pointer to the evonode's 20-byte voting address: the hash160 of the
///   compressed voting public key (`dash_sdk_masternode_voting_address_from_private_key`
///   forms it from the private key).
/// * `signer_handle` - The signer that signs with the voting key.
///
/// # Returns
/// No data on success, or an error. A signer that cannot sign with the voting key fails the
/// call with the signer's error.
///
/// # Safety
/// - `sdk_handle` must be a valid pointer to an initialized `SDKHandle`.
/// - `switch_name` must be a valid pointer to a NUL-terminated string.
/// - `voter_pro_tx_hash` must point to 32 readable bytes and `voting_address` to 20. All must
///   stay valid for the duration of the call.
/// - `signer_handle` must be a valid signer handle that outlives the call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_emergency_switch_vote_with_signer(
    sdk_handle: *const SDKHandle,
    switch_name: *const c_char,
    flipped: bool,
    voter_pro_tx_hash: *const u8,
    voting_address: *const u8,
    signer_handle: *const SignerHandle,
) -> DashSDKResult {
    emergency_switch_vote_with_signer(
        sdk_handle,
        switch_name,
        flipped,
        voter_pro_tx_hash,
        voting_address,
        signer_handle,
        &mut WaitEvidence::discard(),
    )
}

/// The same as [`dash_sdk_emergency_switch_vote_with_signer`], and on success it also writes the evidence of the wait
/// (`crate::wait_result`) to `wait_result_json_out`, to be freed with
/// `dash_sdk_string_free`. On failure `wait_result_json_out` is left null.
///
/// # Safety
/// - As for [`dash_sdk_emergency_switch_vote_with_signer`].
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_emergency_switch_vote_with_signer_with_wait_result(
    sdk_handle: *const SDKHandle,
    switch_name: *const c_char,
    flipped: bool,
    voter_pro_tx_hash: *const u8,
    voting_address: *const u8,
    signer_handle: *const SignerHandle,
    wait_result_json_out: *mut *mut c_char,
) -> DashSDKResult {
    with_wait_result(wait_result_json_out, |evidence| {
        emergency_switch_vote_with_signer(
            sdk_handle,
            switch_name,
            flipped,
            voter_pro_tx_hash,
            voting_address,
            signer_handle,
            evidence,
        )
    })
}

unsafe fn emergency_switch_vote_with_signer(
    sdk_handle: *const SDKHandle,
    switch_name: *const c_char,
    flipped: bool,
    voter_pro_tx_hash: *const u8,
    voting_address: *const u8,
    signer_handle: *const SignerHandle,
    evidence: &mut WaitEvidence,
) -> DashSDKResult {
    match vote_inner(sdk_handle, switch_name, flipped, evidence, || {
        MasternodeVoter::from_signer_handle(voter_pro_tx_hash, voting_address, signer_handle)
    }) {
        Ok(()) => DashSDKResult::success(std::ptr::null_mut()),
        Err(error) => DashSDKResult::error(error.into()),
    }
}

/// The body both entry points share. `read_voter` reads the evonode's arguments (see
/// `crate::voting::masternode_vote`), after the switch and before anything reaches the
/// network.
unsafe fn vote_inner<S, F>(
    sdk_handle: *const SDKHandle,
    switch_name: *const c_char,
    flipped: bool,
    evidence: &mut WaitEvidence,
    read_voter: F,
) -> Result<(), FFIError>
where
    S: Signer<IdentityPublicKey>,
    F: FnOnce() -> Result<MasternodeVoter<S>, FFIError>,
{
    let wrapper = sdk_wrapper(sdk_handle)?;
    let switch = required_switch(switch_name)?;
    let voter = read_voter()?;
    wrapper.runtime.block_on(async {
        let vote = wrapper.sdk.emergency_switch_vote(switch, flipped).await?;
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

    /// `result`'s error code; the error is freed.
    unsafe fn error_code(result: DashSDKResult) -> DashSDKErrorCode {
        assert!(result.data.is_null());
        assert!(!result.error.is_null(), "expected an error");
        let code = (*result.error).code;
        dash_sdk_error_free(result.error);
        code
    }

    /// The vote reads every argument before it builds the vote, which asks the network for
    /// its protocol version.
    #[test]
    fn should_refuse_a_vote_with_unreadable_arguments() {
        let handle = create_mock_sdk_handle();
        let switch = CString::new("stopTransfersToCore").expect("no NUL");
        let unknown = CString::new("stopEverything").expect("no NUL");
        let pro_tx_hash = [1u8; 32];
        let voting_key = [2u8; 32];
        let zero_key = [0u8; 32];
        unsafe {
            for result in [
                dash_sdk_emergency_switch_vote(
                    std::ptr::null(),
                    switch.as_ptr(),
                    true,
                    pro_tx_hash.as_ptr(),
                    voting_key.as_ptr(),
                    FFINetwork::Testnet,
                ),
                dash_sdk_emergency_switch_vote(
                    handle,
                    std::ptr::null(),
                    true,
                    pro_tx_hash.as_ptr(),
                    voting_key.as_ptr(),
                    FFINetwork::Testnet,
                ),
                dash_sdk_emergency_switch_vote(
                    handle,
                    unknown.as_ptr(),
                    true,
                    pro_tx_hash.as_ptr(),
                    voting_key.as_ptr(),
                    FFINetwork::Testnet,
                ),
                dash_sdk_emergency_switch_vote(
                    handle,
                    switch.as_ptr(),
                    false,
                    std::ptr::null(),
                    voting_key.as_ptr(),
                    FFINetwork::Testnet,
                ),
                dash_sdk_emergency_switch_vote(
                    handle,
                    switch.as_ptr(),
                    false,
                    pro_tx_hash.as_ptr(),
                    std::ptr::null(),
                    FFINetwork::Testnet,
                ),
                dash_sdk_emergency_switch_vote(
                    handle,
                    switch.as_ptr(),
                    true,
                    pro_tx_hash.as_ptr(),
                    zero_key.as_ptr(),
                    FFINetwork::Testnet,
                ),
            ] {
                assert_eq!(error_code(result), DashSDKErrorCode::InvalidParameter);
            }
            destroy_mock_sdk_handle(handle);
        }
    }

    /// The signer form reads every argument, the voting address and the signer included,
    /// before it builds the vote.
    #[test]
    fn should_refuse_a_vote_with_a_signer_with_unreadable_arguments() {
        let handle = create_mock_sdk_handle();
        let signer = signer_handle_from_single_key(
            SingleKeySigner::new_from_slice(&[2u8; 32], Network::Testnet).expect("a valid key"),
        );
        let switch = CString::new("keyTypeBls12381").expect("no NUL");
        let unknown = CString::new("KeyTypeBls12381").expect("no NUL");
        let pro_tx_hash = [1u8; 32];
        let voting_address = [3u8; 20];
        let sdk_handle: *const SDKHandle = handle;
        let signer_ptr: *const SignerHandle = signer;
        unsafe {
            for (sdk, name, pro_tx_hash, address, signer_handle) in [
                (
                    std::ptr::null(),
                    switch.as_ptr(),
                    pro_tx_hash.as_ptr(),
                    voting_address.as_ptr(),
                    signer_ptr,
                ),
                (
                    sdk_handle,
                    std::ptr::null(),
                    pro_tx_hash.as_ptr(),
                    voting_address.as_ptr(),
                    signer_ptr,
                ),
                (
                    sdk_handle,
                    unknown.as_ptr(),
                    pro_tx_hash.as_ptr(),
                    voting_address.as_ptr(),
                    signer_ptr,
                ),
                (
                    sdk_handle,
                    switch.as_ptr(),
                    std::ptr::null(),
                    voting_address.as_ptr(),
                    signer_ptr,
                ),
                (
                    sdk_handle,
                    switch.as_ptr(),
                    pro_tx_hash.as_ptr(),
                    std::ptr::null(),
                    signer_ptr,
                ),
                (
                    sdk_handle,
                    switch.as_ptr(),
                    pro_tx_hash.as_ptr(),
                    voting_address.as_ptr(),
                    std::ptr::null(),
                ),
            ] {
                let result = dash_sdk_emergency_switch_vote_with_signer(
                    sdk,
                    name,
                    true,
                    pro_tx_hash,
                    address,
                    signer_handle,
                );
                assert_eq!(error_code(result), DashSDKErrorCode::InvalidParameter);
            }
            dash_sdk_signer_destroy(signer);
            destroy_mock_sdk_handle(handle);
        }
    }
}
