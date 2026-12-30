//! The `_with_wait_result` forms of the key updates, the DPNS registration and marketplace,
//! the proposals, the contract moderation, the masternode vote and withdrawals, and the fee
//! share writes.

use super::*;
use crate::contract_fee_shares::*;
use crate::contract_user_moderation::*;
use crate::decision_proposal::*;
use crate::dpns::*;
use crate::dpns_marketplace::*;
use crate::identity_key_limits::*;
use crate::identity_update::*;
use crate::masternode_vote::*;
use crate::masternode_withdrawal::*;
use crate::multiple_choice_proposal::*;
use crate::tracked_masternode::*;

/// A DPNS registration is several state transitions, and a host reads them in the order they
/// were sent: the delete of an expiring preorder, the preorder (here one an earlier
/// registration left, so it carries the reason it has no wait) and the domain.
#[test]
fn should_write_the_steps_of_a_dpns_registration_in_the_order_they_were_sent() {
    let evidence = WriteEvidence::new(vec![
        StepEvidence {
            step: WriteStep::DpnsExpiringPreorderDelete,
            wait: StepWait::Waited(wait()),
        },
        StepEvidence {
            step: WriteStep::DpnsPreorder,
            wait: StepWait::Absent(AbsentWait::EarlierResultAdopted),
        },
        StepEvidence {
            step: WriteStep::DpnsDomain,
            wait: StepWait::Waited(wait()),
        },
    ]);

    assert_eq!(
        write_evidence_to_json(&evidence),
        json!({"steps": [
            {
                "step": "dpns_expiring_preorder_delete",
                "wait_result": wait_result_to_json(&wait()),
                "absent": null,
            },
            {
                "step": "dpns_preorder",
                "wait_result": null,
                "absent": {"type": "earlier_result_adopted", "tag": 0},
            },
            {
                "step": "dpns_domain",
                "wait_result": wait_result_to_json(&wait()),
                "absent": null,
            },
        ]})
    );
}

/// A write of each family hands its host the evidence in the one shape, under its own step.
#[test]
fn should_write_a_step_of_each_of_these_families_under_its_own_name() {
    for (step, name) in [
        (WriteStep::IdentityUpdate, "identity_update"),
        (
            WriteStep::IdentityKeyLimitsUpdate,
            "identity_key_limits_update",
        ),
        (WriteStep::DpnsNameDelete, "dpns_name_delete"),
        (WriteStep::DpnsNameTombstone, "dpns_name_tombstone"),
        (
            WriteStep::ContractUserModeration,
            "contract_user_moderation",
        ),
        (WriteStep::MasternodeVote, "masternode_vote"),
        (WriteStep::FeeShareTransfer, "fee_share_transfer"),
        (WriteStep::FeeShareOffer, "fee_share_offer"),
        (
            WriteStep::FeeShareOfferWithdrawal,
            "fee_share_offer_withdrawal",
        ),
        (WriteStep::FeeSharePurchase, "fee_share_purchase"),
    ] {
        let written = Written {
            value: 7u64,
            evidence: WriteEvidence::waited(step, wait()),
        };
        let mut out: *mut c_char = ptr::null_mut();

        let result = unsafe {
            with_wait_result(&mut out, |evidence| {
                assert_eq!(keep(evidence, written), 7);
                PlatformWalletFFIResult::ok()
            })
        };

        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(
            unsafe { take_string(out) },
            Some(json!({"steps": [{
                "step": name,
                "wait_result": wait_result_to_json(&wait()),
                "absent": null,
            }]}))
        );
    }
}

/// Runs the plain form and the `_with_wait_result` form of one write, which must refuse the
/// same inputs with the same result, the second one writing no evidence, and returns the
/// code both refused with.
pub(super) unsafe fn refused_alike(
    name: &'static str,
    plain: impl FnOnce() -> PlatformWalletFFIResult,
    with_wait_result: impl FnOnce(*mut *mut c_char) -> PlatformWalletFFIResult,
) -> (&'static str, PlatformWalletFFIResultCode) {
    let mut out: *mut c_char = ptr::NonNull::dangling().as_ptr();
    let refused = failure(plain());
    assert_eq!(failure(with_wait_result(&mut out)), refused, "{name}");
    assert!(out.is_null(), "{name}: evidence written for a failure");
    (name, refused.0)
}

/// Each of these writes shares its body with its `_with_wait_result` form: the same inputs
/// are refused with the same code and message, and a refused call hands out no evidence. A
/// real signer and an unknown wallet take the calls that sign with a signer past their
/// marshalling to the wallet lookup. The two masternode calls that sign through a mnemonic
/// resolver are refused for a null one, and the tracked masternode's for a manager handle
/// that is none.
#[test]
fn should_refuse_the_same_inputs_in_both_forms_of_each_of_these_writes() {
    use PlatformWalletFFIResultCode::{ErrorInvalidHandle, ErrorNullPointer, NotFound};

    let id = [7u8; 32];
    let id = id.as_ptr();
    let signer = refusing_signer();
    let name = CString::new("alice").unwrap();
    let name = name.as_ptr();
    let text = CString::new("a title").unwrap();
    let text = text.as_ptr();
    let fields = CString::new("{}").unwrap();
    let fields = fields.as_ptr();
    let no_text: *const c_char = ptr::null();
    let no_id: *const u8 = ptr::null();
    let no_resolver = ptr::null_mut();
    let bytes = [1u8, 2, 3];
    let mut json: *mut c_char = ptr::null_mut();
    let json: *mut *mut c_char = &mut json;
    let mut document_id = [0u8; 32];
    let document_id: *mut u8 = document_id.as_mut_ptr();
    let mut state: *mut DpnsMarketplaceNameFFI = ptr::null_mut();
    let state: *mut *mut DpnsMarketplaceNameFFI = &mut state;
    let mut given_up = DpnsNameGivenUpFFI::default();
    let given_up: *mut DpnsNameGivenUpFFI = &mut given_up;
    let mut number = 0u64;
    let number: *mut u64 = &mut number;
    let mut index = 0u32;
    let index: *mut u32 = &mut index;
    let reviewed = IdentityKeyLimitsUpdatePreviewFFI {
        identity_id: [7; 32],
        key_id: 4,
        signing_key_id: 0,
        has_current_total_budget: true,
        current_total_budget: 10,
        has_current_expires_at: false,
        current_expires_at: 0,
        has_new_total_budget: true,
        new_total_budget: 20,
        has_new_expires_at: false,
        new_expires_at: 0,
    };
    let proposal = DecisionProposalParamsFFI {
        title: text,
        description: text,
        url: no_text,
        pass_percent: 60,
        minimum_turnout_percent: 10,
        end_date_ms: 4_000_000_000_000,
    };
    let proposal_edit = DecisionProposalEditFFI {
        title: text,
        description: no_text,
        url: no_text,
        remove_url: false,
    };
    let choices = MultipleChoiceProposalParamsFFI {
        title: text,
        description_document: ptr::null(),
        url: no_text,
        open: true,
    };
    let choices_edit = MultipleChoiceProposalEditFFI {
        title: text,
        description_document: ptr::null(),
        remove_description_document: false,
        url: no_text,
        remove_url: false,
    };
    let choice = ChoiceParamsFFI {
        title: text,
        description: text,
    };

    let refused = unsafe {
        vec![
            // Key updates.
            refused_alike(
                "identity update",
                || {
                    platform_wallet_update_identity_with_signer(
                        NO_WALLET,
                        id,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        signer,
                        no_resolver,
                    )
                },
                |out| {
                    platform_wallet_update_identity_with_signer_with_wait_result(
                        NO_WALLET,
                        id,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        ptr::null(),
                        0,
                        signer,
                        no_resolver,
                        out,
                    )
                },
            ),
            refused_alike(
                "key limits update",
                || {
                    platform_wallet_update_identity_key_limits_with_signer(
                        NO_WALLET, id, 4, true, 10, false, 0, signer,
                    )
                },
                |out| {
                    platform_wallet_update_identity_key_limits_with_signer_with_wait_result(
                        NO_WALLET, id, 4, true, 10, false, 0, signer, out,
                    )
                },
            ),
            refused_alike(
                "key limits update as reviewed",
                || {
                    platform_wallet_update_identity_key_limits_as_reviewed_with_signer(
                        NO_WALLET, &reviewed, signer,
                    )
                },
                |out| {
                    platform_wallet_update_identity_key_limits_as_reviewed_with_signer_with_wait_result(
                        NO_WALLET, &reviewed, signer, out,
                    )
                },
            ),
            // DPNS.
            refused_alike(
                "name registration",
                || {
                    platform_wallet_register_dpns_name_with_signer(
                        NO_WALLET, id, name, 0, signer, json,
                    )
                },
                |out| {
                    platform_wallet_register_dpns_name_with_signer_with_wait_result(
                        NO_WALLET, id, name, 0, signer, json, out,
                    )
                },
            ),
            refused_alike(
                "name price",
                || platform_wallet_dpns_set_name_price(NO_WALLET, id, name, 10, signer, state),
                |out| {
                    platform_wallet_dpns_set_name_price_with_wait_result(
                        NO_WALLET, id, name, 10, signer, state, out,
                    )
                },
            ),
            refused_alike(
                "name delisting",
                || platform_wallet_dpns_delist_name(NO_WALLET, id, name, signer, state),
                |out| {
                    platform_wallet_dpns_delist_name_with_wait_result(
                        NO_WALLET, id, name, signer, state, out,
                    )
                },
            ),
            refused_alike(
                "name transfer",
                || platform_wallet_dpns_transfer_name(NO_WALLET, id, name, id, signer, state),
                |out| {
                    platform_wallet_dpns_transfer_name_with_wait_result(
                        NO_WALLET, id, name, id, signer, state, out,
                    )
                },
            ),
            refused_alike(
                "name purchase",
                || platform_wallet_dpns_purchase_name(NO_WALLET, id, name, 10, signer, state),
                |out| {
                    platform_wallet_dpns_purchase_name_with_wait_result(
                        NO_WALLET, id, name, 10, signer, state, out,
                    )
                },
            ),
            refused_alike(
                "name give-up",
                || {
                    platform_wallet_dpns_give_up_name(
                        NO_WALLET,
                        id,
                        name,
                        id,
                        DPNS_NAME_GIVE_UP_METHOD_DELETE,
                        signer,
                        given_up,
                    )
                },
                |out| {
                    platform_wallet_dpns_give_up_name_with_wait_result(
                        NO_WALLET,
                        id,
                        name,
                        id,
                        DPNS_NAME_GIVE_UP_METHOD_DELETE,
                        signer,
                        given_up,
                        out,
                    )
                },
            ),
            // Proposals.
            refused_alike(
                "decision proposal",
                || {
                    platform_wallet_decision_proposal_create(
                        NO_WALLET,
                        id,
                        &proposal,
                        signer,
                        document_id,
                        json,
                    )
                },
                |out| {
                    platform_wallet_decision_proposal_create_with_wait_result(
                        NO_WALLET,
                        id,
                        &proposal,
                        signer,
                        document_id,
                        json,
                        out,
                    )
                },
            ),
            refused_alike(
                "decision proposal edit",
                || {
                    platform_wallet_decision_proposal_edit(
                        NO_WALLET,
                        id,
                        id,
                        &proposal_edit,
                        signer,
                        json,
                    )
                },
                |out| {
                    platform_wallet_decision_proposal_edit_with_wait_result(
                        NO_WALLET,
                        id,
                        id,
                        &proposal_edit,
                        signer,
                        json,
                        out,
                    )
                },
            ),
            refused_alike(
                "multiple choice proposal",
                || {
                    platform_wallet_multiple_choice_proposal_create(
                        NO_WALLET,
                        id,
                        &choices,
                        signer,
                        document_id,
                        json,
                    )
                },
                |out| {
                    platform_wallet_multiple_choice_proposal_create_with_wait_result(
                        NO_WALLET,
                        id,
                        &choices,
                        signer,
                        document_id,
                        json,
                        out,
                    )
                },
            ),
            refused_alike(
                "multiple choice proposal edit",
                || {
                    platform_wallet_multiple_choice_proposal_edit(
                        NO_WALLET,
                        id,
                        id,
                        &choices_edit,
                        signer,
                        json,
                    )
                },
                |out| {
                    platform_wallet_multiple_choice_proposal_edit_with_wait_result(
                        NO_WALLET,
                        id,
                        id,
                        &choices_edit,
                        signer,
                        json,
                        out,
                    )
                },
            ),
            refused_alike(
                "choice",
                || {
                    platform_wallet_multiple_choice_proposal_enter_choice(
                        NO_WALLET,
                        id,
                        id,
                        &choice,
                        signer,
                        document_id,
                        json,
                    )
                },
                |out| {
                    platform_wallet_multiple_choice_proposal_enter_choice_with_wait_result(
                        NO_WALLET,
                        id,
                        id,
                        &choice,
                        signer,
                        document_id,
                        json,
                        out,
                    )
                },
            ),
            // Moderation.
            refused_alike(
                "user moderation",
                || {
                    platform_wallet_contract_user_moderate(
                        NO_WALLET,
                        id,
                        id,
                        id,
                        0,
                        ptr::null(),
                        text,
                        no_id,
                        signer,
                        json,
                    )
                },
                |out| {
                    platform_wallet_contract_user_moderate_with_wait_result(
                        NO_WALLET,
                        id,
                        id,
                        id,
                        0,
                        ptr::null(),
                        text,
                        no_id,
                        signer,
                        json,
                        out,
                    )
                },
            ),
            refused_alike(
                "document deletion",
                || {
                    platform_wallet_contract_document_delete(
                        NO_WALLET, id, id, name, id, text, no_id, signer, json,
                    )
                },
                |out| {
                    platform_wallet_contract_document_delete_with_wait_result(
                        NO_WALLET, id, id, name, id, text, no_id, signer, json, out,
                    )
                },
            ),
            refused_alike(
                "document restore",
                || {
                    platform_wallet_contract_document_restore(
                        NO_WALLET,
                        id,
                        id,
                        name,
                        bytes.as_ptr(),
                        bytes.len(),
                        signer,
                        json,
                    )
                },
                |out| {
                    platform_wallet_contract_document_restore_with_wait_result(
                        NO_WALLET,
                        id,
                        id,
                        name,
                        bytes.as_ptr(),
                        bytes.len(),
                        signer,
                        json,
                        out,
                    )
                },
            ),
            refused_alike(
                "document field change",
                || {
                    platform_wallet_contract_document_change_fields(
                        NO_WALLET, id, id, name, id, fields, text, no_id, signer, json,
                    )
                },
                |out| {
                    platform_wallet_contract_document_change_fields_with_wait_result(
                        NO_WALLET, id, id, name, id, fields, text, no_id, signer, json, out,
                    )
                },
            ),
            refused_alike(
                "settled deletion proposal",
                || {
                    platform_wallet_contract_document_propose_settled_deletion(
                        NO_WALLET, id, id, name, id, text, no_id, signer, json,
                    )
                },
                |out| {
                    platform_wallet_contract_document_propose_settled_deletion_with_wait_result(
                        NO_WALLET, id, id, name, id, text, no_id, signer, json, out,
                    )
                },
            ),
            refused_alike(
                "team action approval",
                || {
                    platform_wallet_contract_team_action_approve(
                        NO_WALLET, id, id, id, signer, json,
                    )
                },
                |out| {
                    platform_wallet_contract_team_action_approve_with_wait_result(
                        NO_WALLET, id, id, id, signer, json, out,
                    )
                },
            ),
            // Fee shares.
            refused_alike(
                "fee share transfer",
                || {
                    platform_wallet_contract_fee_share_transfer(
                        NO_WALLET, id, id, id, 5, signer, json,
                    )
                },
                |out| {
                    platform_wallet_contract_fee_share_transfer_with_wait_result(
                        NO_WALLET, id, id, id, 5, signer, json, out,
                    )
                },
            ),
            refused_alike(
                "fee share offer",
                || platform_wallet_contract_fee_share_offer(NO_WALLET, id, id, 5, 10, signer, json),
                |out| {
                    platform_wallet_contract_fee_share_offer_with_wait_result(
                        NO_WALLET, id, id, 5, 10, signer, json, out,
                    )
                },
            ),
            refused_alike(
                "fee share offer withdrawal",
                || {
                    platform_wallet_contract_fee_share_withdraw_offer(
                        NO_WALLET, id, id, signer, json,
                    )
                },
                |out| {
                    platform_wallet_contract_fee_share_withdraw_offer_with_wait_result(
                        NO_WALLET, id, id, signer, json, out,
                    )
                },
            ),
            refused_alike(
                "fee share purchase",
                || {
                    platform_wallet_contract_fee_share_purchase(
                        NO_WALLET, id, id, id, 5, 50, signer, json,
                    )
                },
                |out| {
                    platform_wallet_contract_fee_share_purchase_with_wait_result(
                        NO_WALLET, id, id, id, 5, 50, signer, json, out,
                    )
                },
            ),
            // Masternodes.
            refused_alike(
                "masternode vote",
                || {
                    platform_wallet_manager_masternode_cast_contested_resource_vote(
                        NO_WALLET,
                        id,
                        id,
                        name,
                        name,
                        name,
                        fields,
                        0,
                        no_text,
                        false,
                        0,
                        no_resolver,
                        index,
                    )
                },
                |out| {
                    platform_wallet_manager_masternode_cast_contested_resource_vote_with_wait_result(
                        NO_WALLET,
                        id,
                        id,
                        name,
                        name,
                        name,
                        fields,
                        0,
                        no_text,
                        false,
                        0,
                        no_resolver,
                        index,
                        out,
                    )
                },
            ),
            refused_alike(
                "masternode withdrawal",
                || {
                    platform_wallet_manager_masternode_withdraw(
                        NO_WALLET,
                        id,
                        id,
                        10,
                        true,
                        no_text,
                        false,
                        0,
                        no_resolver,
                        number,
                    )
                },
                |out| {
                    platform_wallet_manager_masternode_withdraw_with_wait_result(
                        NO_WALLET,
                        id,
                        id,
                        10,
                        true,
                        no_text,
                        false,
                        0,
                        no_resolver,
                        number,
                        out,
                    )
                },
            ),
            refused_alike(
                "tracked masternode withdrawal",
                || {
                    platform_wallet_manager_tracked_masternode_withdraw(
                        NO_WALLET, id, 10, 0, name, no_text, number,
                    )
                },
                |out| {
                    platform_wallet_manager_tracked_masternode_withdraw_with_wait_result(
                        NO_WALLET, id, 10, 0, name, no_text, number, out,
                    )
                },
            ),
        ]
    };
    unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };

    assert_eq!(refused.len(), 27);
    let reached_the_wallet_lookup: Vec<_> = refused
        .iter()
        .filter(|(_, code)| *code == NotFound)
        .map(|(name, _)| *name)
        .collect();
    let stopped_earlier: Vec<_> = refused
        .iter()
        .filter(|(_, code)| *code != NotFound)
        .copied()
        .collect();
    assert_eq!(
        stopped_earlier,
        [
            ("masternode vote", ErrorNullPointer),
            ("masternode withdrawal", ErrorNullPointer),
            ("tracked masternode withdrawal", ErrorInvalidHandle),
        ],
        "reached the wallet lookup: {reached_the_wallet_lookup:?}"
    );
}
