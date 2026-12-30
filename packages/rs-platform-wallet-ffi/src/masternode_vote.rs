//! FFI binding for casting a masternode vote signed with the wallet's own HD
//! voting key — `platform_wallet::wallet::masternode_vote`.
//!
//! [`platform_wallet_manager_masternode_cast_contested_resource_vote`] is
//! keyed by `(manager, wallet_id, pro_tx_hash)` like the masternode
//! withdrawal, and signs through the host's mnemonic resolver like every
//! other wallet-key signing path, so no voting private key is handed to the
//! host. The masternode is resolved from the same records
//! `platform_wallet_manager_list_masternodes` renders, so the voting key the
//! vote is signed with is the one the list shows as registered.
//!
//! The vote arguments are the ones `dash_sdk_contested_resource_cast_vote`
//! takes, read by the same function
//! (`rs_sdk_ffi::contested_resource_vote_from_ffi`).

use std::os::raw::c_char;
use std::ptr;

use platform_wallet::MasternodeVotingKey;
use rs_sdk_ffi::{
    contested_resource_vote_from_ffi, MnemonicResolverCoreSigner, MnemonicResolverHandle,
};

use crate::error::*;
use crate::handle::*;
use crate::masternode_withdrawal::resolve_masternode;
use crate::runtime::block_on_worker;
use crate::wait_result::{guarded_write, keep, WritePanic, WRITE_PANIC_GUIDANCE};
use crate::{check_ptr, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::WaitEvidence;

/// Cast the masternode `pro_tx_hash`'s vote on a contested resource, signed
/// with the wallet's `ProviderVotingKeys` key that the masternode registered
/// as its voting key. The key is found and derived inside Rust through the
/// host's mnemonic resolver; it is never returned to the host.
///
/// - `pro_tx_hash`: 32 bytes, wire order, as the masternode list returns it.
/// - `contract_id`, `document_type_name`, `index_name`, `index_values_json`:
///   the vote poll, exactly as `dash_sdk_contested_resource_cast_vote` takes
///   it (base58 contract id; JSON array of index values).
/// - `vote_choice`: 0 towards `contender_identity_id` (base58, required), 1
///   abstain, 2 lock. `contender_identity_id` is ignored for 1 and 2.
/// - `voting_key_index_hint` (honoured when `has_voting_key_index_hint`): a
///   `ProviderVotingKeys` index the host already knows for this key. Rust
///   VERIFIES it before falling back to a scan of the voting pool.
///
/// On success Platform recorded the vote and its proof matches the vote that
/// was sent; `out_voting_key_index` is the index of the key that signed.
///
/// Fails WITHOUT signing or sending when the wallet does not know the
/// masternode (`NotFound`), the masternode has no voting key on record
/// (`ErrorInvalidParameter`), or no voting key of this wallet has the
/// registered hash (`NotFound`). A resolver that has no mnemonic for the
/// wallet (the wallet is locked) fails with `ErrorSigningKeyUnavailable`
/// before anything is sent. Platform's own refusals carry their consensus
/// code. `ErrorTransactionBroadcastUnconfirmed` means the vote may have been
/// recorded: the host reads the masternode's vote on the poll before voting
/// again, since Platform refuses a repeat of the recorded choice and counts
/// every changed choice against the masternode's vote changes.
///
/// The host authenticates the user before this call if it requires that; this
/// function asks nothing of the user.
///
/// # Safety
/// `wallet_id` / `pro_tx_hash` must point at 32 readable bytes; `contract_id`,
/// `document_type_name`, `index_name` and `index_values_json` must be
/// NUL-terminated UTF-8 strings; `contender_identity_id` is null or one;
/// `mnemonic_resolver_handle` must come from
/// `dash_sdk_mnemonic_resolver_create` and outlive this call;
/// `out_voting_key_index` must be writable.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_masternode_cast_contested_resource_vote(
    manager_handle: Handle,
    wallet_id: *const u8,
    pro_tx_hash: *const u8,
    contract_id: *const c_char,
    document_type_name: *const c_char,
    index_name: *const c_char,
    index_values_json: *const c_char,
    vote_choice: u8,
    contender_identity_id: *const c_char,
    has_voting_key_index_hint: bool,
    voting_key_index_hint: u32,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_voting_key_index: *mut u32,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_manager_masternode_cast_contested_resource_vote",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            masternode_cast_contested_resource_vote(
                manager_handle,
                wallet_id,
                pro_tx_hash,
                contract_id,
                document_type_name,
                index_name,
                index_values_json,
                vote_choice,
                contender_identity_id,
                has_voting_key_index_hint,
                voting_key_index_hint,
                mnemonic_resolver_handle,
                out_voting_key_index,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_manager_masternode_cast_contested_resource_vote`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_manager_masternode_cast_contested_resource_vote_with_wait_result(
    manager_handle: Handle,
    wallet_id: *const u8,
    pro_tx_hash: *const u8,
    contract_id: *const c_char,
    document_type_name: *const c_char,
    index_name: *const c_char,
    index_values_json: *const c_char,
    vote_choice: u8,
    contender_identity_id: *const c_char,
    has_voting_key_index_hint: bool,
    voting_key_index_hint: u32,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_voting_key_index: *mut u32,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_manager_masternode_cast_contested_resource_vote",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            masternode_cast_contested_resource_vote(
                manager_handle,
                wallet_id,
                pro_tx_hash,
                contract_id,
                document_type_name,
                index_name,
                index_values_json,
                vote_choice,
                contender_identity_id,
                has_voting_key_index_hint,
                voting_key_index_hint,
                mnemonic_resolver_handle,
                out_voting_key_index,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_manager_masternode_cast_contested_resource_vote`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
#[allow(clippy::too_many_arguments)]
unsafe fn masternode_cast_contested_resource_vote(
    manager_handle: Handle,
    wallet_id: *const u8,
    pro_tx_hash: *const u8,
    contract_id: *const c_char,
    document_type_name: *const c_char,
    index_name: *const c_char,
    index_values_json: *const c_char,
    vote_choice: u8,
    contender_identity_id: *const c_char,
    has_voting_key_index_hint: bool,
    voting_key_index_hint: u32,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    out_voting_key_index: *mut u32,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_voting_key_index);
    *out_voting_key_index = 0;
    check_ptr!(wallet_id);
    check_ptr!(pro_tx_hash);
    check_ptr!(contract_id);
    check_ptr!(document_type_name);
    check_ptr!(index_name);
    check_ptr!(index_values_json);
    check_ptr!(mnemonic_resolver_handle);

    let vote = match contested_resource_vote_from_ffi(
        contract_id,
        document_type_name,
        index_name,
        index_values_json,
        vote_choice,
        contender_identity_id,
    ) {
        Ok(vote) => vote,
        Err(e) => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                e.to_string(),
            )
        }
    };

    let (wallet, mn) =
        unwrap_result_or_return!(resolve_masternode(manager_handle, wallet_id, pro_tx_hash));
    let network = wallet.network();

    // Key resolution is blocking (wallet-manager read lock + seedless
    // derive-and-compare): it runs here on the caller thread, before the
    // async vote below.
    let voting_key: MasternodeVotingKey = unwrap_result_or_return!(wallet.masternode_voting_key(
        mn.voting_key_hash.as_ref(),
        has_voting_key_index_hint.then_some(voting_key_index_hint),
    ));
    let voting_key_index = voting_key.index;

    // SAFETY: `signer_addr` came from `mnemonic_resolver_handle`, which the
    // caller keeps alive for this call; the calling thread blocks until the
    // future completes, so the signer is dropped before this frame returns.
    let signer_addr = mnemonic_resolver_handle as usize;
    let wallet_id_bytes = wallet.wallet_id();
    let voted = unwrap_result_or_return!(block_on_worker(async move {
        let signer = MnemonicResolverCoreSigner::new(
            signer_addr as *mut MnemonicResolverHandle,
            wallet_id_bytes,
            network,
        );
        wallet
            .masternode_cast_vote(mn.pro_tx_hash, &voting_key, &vote, &signer)
            .await
    }));
    keep(evidence, voted);

    *out_voting_key_index = voting_key_index;
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rs_sdk_ffi::{dash_sdk_mnemonic_resolver_create, dash_sdk_mnemonic_resolver_destroy};
    use std::ffi::CString;
    use std::os::raw::c_void;

    const DPNS_CONTRACT_ID: &str = "GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec";
    const ABSTAIN: u8 = 1;

    unsafe extern "C" fn never_resolve(
        _ctx: *const c_void,
        _wallet_id_bytes: *const u8,
        _out_buf: *mut c_char,
        _out_capacity: usize,
        _out_len: *mut usize,
    ) -> i32 {
        unreachable!("rejected before any mnemonic is resolved");
    }

    unsafe extern "C" fn noop_destroy(_ctx: *mut c_void) {}

    /// The call with a manager handle nothing is registered under, a valid
    /// DPNS poll, and the given choice and contender.
    fn cast(
        contract_id: Option<&str>,
        vote_choice: u8,
        contender: Option<&str>,
    ) -> (PlatformWalletFFIResult, u32) {
        let resolver = unsafe {
            dash_sdk_mnemonic_resolver_create(std::ptr::null_mut(), never_resolve, noop_destroy)
        };
        let wallet_id = [0u8; 32];
        let pro_tx_hash = [1u8; 32];
        let contract_id = contract_id.map(|id| CString::new(id).unwrap());
        let document_type_name = CString::new("domain").unwrap();
        let index_name = CString::new("parentNameAndLabel").unwrap();
        let index_values = CString::new(r#"["dash","alice"]"#).unwrap();
        let contender = contender.map(|id| CString::new(id).unwrap());
        let mut out_index = u32::MAX;
        let result = unsafe {
            platform_wallet_manager_masternode_cast_contested_resource_vote(
                Handle::MAX,
                wallet_id.as_ptr(),
                pro_tx_hash.as_ptr(),
                contract_id
                    .as_ref()
                    .map_or(std::ptr::null(), |id| id.as_ptr()),
                document_type_name.as_ptr(),
                index_name.as_ptr(),
                index_values.as_ptr(),
                vote_choice,
                contender
                    .as_ref()
                    .map_or(std::ptr::null(), |id| id.as_ptr()),
                false,
                0,
                resolver,
                &mut out_index,
            )
        };
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
        (result, out_index)
    }

    #[test]
    fn should_reject_a_null_vote_poll_argument() {
        let (result, out_index) = cast(None, ABSTAIN, None);
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
        assert_eq!(
            out_index, 0,
            "the out parameter is initialised on every path"
        );
    }

    #[test]
    fn should_reject_a_vote_choice_that_is_not_one_of_the_three() {
        let (result, _) = cast(Some(DPNS_CONTRACT_ID), 3, None);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
    }

    #[test]
    fn should_require_a_contender_for_a_vote_towards_an_identity() {
        let (result, _) = cast(Some(DPNS_CONTRACT_ID), 0, None);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
    }

    #[test]
    fn should_reject_a_contract_id_that_is_not_32_bytes() {
        let (result, _) = cast(Some("abc"), ABSTAIN, None);
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorInvalidParameter
        );
    }

    /// A well-formed vote reaches the handle lookup, and no mnemonic is
    /// resolved for a masternode the manager cannot find.
    #[test]
    fn should_report_an_unknown_manager_handle_before_resolving_a_mnemonic() {
        let (result, out_index) = cast(Some(DPNS_CONTRACT_ID), 0, Some(DPNS_CONTRACT_ID));
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorInvalidHandle);
        assert_eq!(out_index, 0);
    }
}
