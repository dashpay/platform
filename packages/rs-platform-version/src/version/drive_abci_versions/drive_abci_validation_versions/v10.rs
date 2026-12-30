use crate::version::drive_abci_versions::drive_abci_validation_versions::{
    DriveAbciAssetLockValidationVersions, DriveAbciDocumentsStateTransitionValidationVersions,
    DriveAbciStateTransitionCommonValidationVersions, DriveAbciStateTransitionValidationVersion,
    DriveAbciStateTransitionValidationVersions, DriveAbciValidationConstants,
    DriveAbciValidationDataTriggerAndBindingVersions, DriveAbciValidationDataTriggerVersions,
    DriveAbciValidationVersions, PenaltyAmounts,
};

// PROTOCOL_VERSION_14: bump `document_create_transition_structure_validation` to
// 1, which cross-checks the index named by a document create transition's
// prefunded voting balance against the contested index the document itself
// resolves to, and checks the ciphertext shape of every `encryptedFor`
// property (replace structure validation 0 gained the same shape check in
// place, inert before this version). Also bump document create state validation to 2, adding
// `refersTo` document reference validation (referenced identities and
// contracts must exist) and rejecting a non-contested create whose id is
// already held by a live contested document. Document replace state
// validation 1 adds the same `refersTo` validation, and this table introduces
// the `document_reference_validation` feature version. Also bump
// `delete_withdrawal_data_trigger` to 2 so owners can delete withdrawals in the
// terminal FAILED status the withdrawals contract v2 admits.
// Document create structure validation 1 also refuses a `distinctFrom`
// identifier property whose value equals the named sibling property or the
// writer's `$ownerId` (DocumentPropertyNotDistinctError, 10419). Document
// replace, transfer and purchase structure validation stay at 0: their v0
// gained the same judgement in place (replace on the transition's data,
// transfer and purchase on the stored document and its new owner), which is
// inert before this version, where no property carries the keyword.
// Document create and replace structure validation also refuse a document that
// breaks a rule of its type's `propertyConstraints`
// (DocumentPropertyConstraintViolatedError, 10422): the check runs inside dpp's
// `DataContract::validate_document_properties` 0, which both call, and is inert
// before this version through its own dpp gate.
// Document create state validation 2 also refuses a document that would add a
// contender to a contest holding `max_contenders_per_contest` already
// (DocumentContestMaximumContendersReachedError, 40141), and
// `maximum_contenders_to_consider` rises from 100 to 10,000 so the end of a poll
// tallies and cleans up every contender of a poll within the 1,000 a contest
// accepts, and up to 10,000 of one that grew past it before this version.
// Document create state validation 2 also treats a contender's prefunded voting balance as
// the most it pays: it refuses one stating less than the fund to join, the contest's fund
// doubled once the contest holds `contested_document_contenders_before_fund_doubling` (250)
// contenders and again for every `contested_document_contenders_per_fund_doubling` (50) more
// (DocumentContestNotPaidForError), and charges one stating more only that fund. Structure
// validation 1 leaves the amount to it where 0 wanted exactly the contest's fund.
// Shield and shield from asset lock transform_into_action 1 refuse an action
// nullifier repeated inside the bundle or already recorded in state
// (NullifierAlreadySpentError), the same check the spends run.
// v9 remains unchanged for PROTOCOL_VERSION_13 chain replay.
pub const DRIVE_ABCI_VALIDATION_VERSIONS_V10: DriveAbciValidationVersions =
    DriveAbciValidationVersions {
        state_transitions: DriveAbciStateTransitionValidationVersions {
            common_validation_methods: DriveAbciStateTransitionCommonValidationVersions {
                asset_locks: DriveAbciAssetLockValidationVersions {
                    fetch_asset_lock_transaction_output_sync: 0,
                    verify_asset_lock_is_not_spent_and_has_enough_balance: 0,
                    validate_instant_asset_lock_proof: 0,
                    validate_chain_asset_lock_proof: 0,
                },
                validate_identity_public_key_contract_bounds: 2,
                validate_identity_public_keys_limits: Some(0),
                validate_identity_public_key_ids_dont_exist_in_state: 0,
                validate_identity_public_key_ids_exist_in_state: 0,
                validate_state_transition_identity_signed: 1,
                validate_unique_identity_public_key_hashes_in_state: 1,
                validate_master_key_uniqueness: 0,
                validate_non_masternode_identity_exists: 0,
                validate_identity_exists: 0,
            },
            max_asset_lock_usage_attempts: 16,
            identity_create_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(0),
                advanced_structure: Some(1), // identity id and key proof failures are refused unpaid
                identity_signatures: Some(0),
                nonce: None,
                state: 1,
                transform_into_action: 0,
            },
            identity_update_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(0),
                advanced_structure: Some(0),
                identity_signatures: Some(0),
                nonce: Some(0),
                state: 1,
                transform_into_action: 0,
            },
            identity_key_limits_update_state_transition:
                DriveAbciStateTransitionValidationVersion {
                    basic_structure: Some(0),
                    advanced_structure: None,
                    identity_signatures: Some(0),
                    nonce: Some(0),
                    state: 0,
                    transform_into_action: 0,
                },
            identity_top_up_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(0),
                advanced_structure: None,
                identity_signatures: None,
                nonce: None,
                state: 0,
                transform_into_action: 0,
            },
            identity_credit_withdrawal_state_transition:
                DriveAbciStateTransitionValidationVersion {
                    // v2 adds the protocol-14 Core fee limit and post-fee output floor.
                    basic_structure: Some(2),
                    advanced_structure: None,
                    identity_signatures: None,
                    nonce: Some(0),
                    state: 0,
                    transform_into_action: 1,
                },
            identity_credit_withdrawal_state_transition_purpose_matches_requirements: 0,
            identity_credit_transfer_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(0),
                advanced_structure: None,
                identity_signatures: None,
                nonce: Some(0),
                state: 0,
                transform_into_action: 0,
            },
            identity_credit_transfer_to_addresses_state_transition:
                DriveAbciStateTransitionValidationVersion {
                    basic_structure: Some(0),
                    advanced_structure: None,
                    identity_signatures: None,
                    nonce: Some(0),
                    state: 0,
                    transform_into_action: 0,
                },
            masternode_vote_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: None,
                advanced_structure: Some(0),
                identity_signatures: None,
                nonce: Some(1),
                state: 1, // changed in v14: refuses a Lock vote on a contested index resolved without locking, and a vote towards an identity that is not a contender
                transform_into_action: 0,
            },
            masternode_vote_state_transition_balance_pre_check: 0,
            contract_create_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(2), // changed: rejects `requiredSince` other than 1 on a newly created contract — the annotation must name the version the change arrives with, and a fresh contract is version 1
                advanced_structure: Some(1),
                identity_signatures: None,
                nonce: Some(0),
                state: 1, // changed: runs data_contract_reference_validation on the created contract's refersTo declarations
                transform_into_action: 0,
            },
            contract_update_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(2), // changed: validates the contract moderation declaration of a config V2
                advanced_structure: None,
                identity_signatures: None,
                nonce: Some(0),
                state: 1, // changed: runs data_contract_reference_validation on the updated contract's refersTo declarations
                transform_into_action: 0,
            },
            contract_user_moderation_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(0),
                advanced_structure: None,
                identity_signatures: Some(0),
                nonce: Some(0),
                state: 0,
                transform_into_action: 0,
            },
            contract_fee_claim_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(0),
                advanced_structure: None,
                identity_signatures: Some(0),
                nonce: Some(0),
                state: 0,
                transform_into_action: 0,
            },
            smart_contract_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(0),
                advanced_structure: None,
                identity_signatures: Some(0),
                nonce: Some(0),
                state: 0,
                transform_into_action: 0,
            },
            data_contract_reference_validation: 0,
            batch_state_transition: DriveAbciDocumentsStateTransitionValidationVersions {
                basic_structure: 0,
                advanced_structure: 1,
                state: 0,
                revision: 0,
                // PROTOCOL_VERSION_12 (v3.1 hard fork): batch state transition
                // fee accounting fixes. This single field gates multiple
                // related billing changes so they all activate together at
                // the same hard fork. On v0 every behavior below is the
                // legacy under-billing, preserved verbatim for
                // PROTOCOL_VERSION_11 chain replay.
                //
                // Gated by `transform_into_action: 1`:
                //   * B7 — outer `execution_context` is threaded through the
                //     batch transformer (was a dropped local) so per-
                //     transition fee_results in `try_into_action_v0` are
                //     billed.
                //   * B4 — `query_documents` cost in
                //     `fetch_documents_for_transitions_knowing_contract_and_document_type`
                //     is added to `execution_context`.
                //   * B5 — `query_documents` cost in `fetch_document_with_id`
                //     is added to `execution_context`.
                //   * T1 — DPNS data trigger parent-domain
                //     `query_documents` cost.
                //   * T2 — DPNS data trigger preorder `query_documents` cost.
                //   * T3 — DashPay data trigger recipient identity-balance
                //     fetch cost (switched to `fetch_identity_balance_with_costs`).
                //   * T4 — withdrawals data trigger `query_documents` cost.
                // `transform_into_action: 2` (protocol version 14): when the batch is
                // signed by a key bound to a contract group, it also resolves the
                // contract group memberships of the batch's contracts into the action.
                // Any other batch is transformed exactly as under 1.
                transform_into_action: 2,
                // PROTOCOL_VERSION_12 (v3.1 hard fork): per-transition
                // failure paths in `transform_document_transition` now emit
                // a `BumpIdentityDataContractNonce` action so the user pays
                // for the validation work that already ran (fetch +
                // ownership/revision check). v0 stays for chain
                // reproducibility on PROTOCOL_VERSION_11 and below.
                failed_per_transition_action: 1,
                // Contract moderation (protocol version 14): the batch transformer gates the
                // document transitions of a moderated contract on the signer's status.
                contract_moderation_gate: Some(0),
                // PROTOCOL_VERSION_12 (v3.1 hard fork): fetch_documents
                // helpers bumped to v1 which bill the grovedb cost of
                // their query_documents calls. v0 stays for PV11 chain
                // replay (the v0 helpers pass epoch=None and never call
                // add_operation — byte-identical to pre-PR behavior).
                fetch_documents_for_transitions_knowing_contract_and_document_type: 1,
                fetch_document_with_id: 1,
                data_triggers: DriveAbciValidationDataTriggerAndBindingVersions {
                    // PROTOCOL_VERSION_14: v2 adds DashPay `profile`
                    // Create/Replace triggers enforcing the DIP-33
                    // payment-address type byte (0x00 P2PKH / 0x01 P2SH).
                    // It keeps v1's PROTOCOL_VERSION_13 change: no reject
                    // bindings for Transfer, Purchase and UpdatePrice on
                    // DPNS `domain` documents (username transfers/sales).
                    bindings: 2,
                    triggers: DriveAbciValidationDataTriggerVersions {
                        // PROTOCOL_VERSION_12 (v3.1 hard fork): triggers
                        // that perform drive reads now have `_v1` versions
                        // that bill the cost via add_operation on the
                        // outer execution_context. v0 versions remain
                        // byte-identical to PV11 (don't bill).
                        create_contact_request_data_trigger: 1,
                        validate_profile_payment_addresses_data_trigger: 0,
                        create_domain_data_trigger: 1,
                        delete_domain_data_trigger: None,
                        create_identity_data_trigger: 0,
                        create_feature_flag_data_trigger: 0,
                        create_masternode_reward_shares_data_trigger: 0,
                        delete_withdrawal_data_trigger: 2, // changed in v14: FAILED withdrawals may be deleted like COMPLETE ones
                        // Reject does no drive reads — stays at v0.
                        reject_data_trigger: 0,
                    },
                },
                // PROTOCOL_VERSION_14: a batch that asks the contract owner to pay its gas
                // only has to fund its principal (purchases, contest collateral) itself.
                // Otherwise, a batch carrying shielded pool bundles has to hold the compute
                // fee they will be charged on top of the flat per-sub-transition minimum,
                // which is orders of magnitude smaller than one bundle verification.
                identity_minimum_balance_pre_check: 1,
                document_create_transition_structure_validation: 1, // changed: v1 also cross-checks the prefunded voting balance against the contested index, leaves its amount to state validation, and refuses a `distinctFrom` identifier property equal to the value it must differ from
                // Reject deletes on legacy keep-history types as paid consensus errors.
                // Protocols through 13 retain the original internal-error outcome.
                document_delete_transition_structure_validation: 1,
                document_index_only_delete_transition_structure_validation: 0,
                document_erase_transition_structure_validation: None,
                document_replace_transition_structure_validation: 0, // unchanged: v0 gained the `distinctFrom` refusal in place, inert before this version
                document_transfer_transition_structure_validation: 0, // unchanged: v0 gained the `distinctFrom: $ownerId` judgement in place, inert before this version
                document_purchase_transition_structure_validation: 0, // unchanged: v0 gained the `distinctFrom: $ownerId` judgement in place, inert before this version
                document_update_price_transition_structure_validation: 0,
                document_base_transition_state_validation: 2, // changed: transparent document token payments enforce pause and the issuer's frozen-recipient policy; pool payments retain separate validation
                document_create_transition_state_validation: 2,
                document_delete_transition_state_validation: 1, // changed: v1 judges the document type's `deleteConstraints` on the stored document
                document_index_only_delete_transition_state_validation: 0,
                document_erase_transition_state_validation: None,
                document_erase_transition_refund_recipient_reservation: None,
                document_replace_transition_state_validation: 1,
                document_transfer_transition_state_validation: 0,
                document_purchase_transition_state_validation: 0,
                document_update_price_transition_state_validation: 0,
                document_reference_validation: 0,
                choose_first_reservation: 0,
                reference_lookup_reservation: 0,
                permission_reservation: None,
                contract_code_gate: None,
                share_transfer_transition_structure_validation: None,
                share_transfer_transition_state_validation: None,
                share_set_price_transition_structure_validation: None,
                share_set_price_transition_state_validation: None,
                share_purchase_transition_structure_validation: None,
                share_purchase_transition_state_validation: None,
                token_mint_transition_structure_validation: 0,
                token_burn_transition_structure_validation: 0,
                token_transfer_transition_structure_validation: 0,
                token_mint_transition_state_validation: 1, // changed: `i64::MAX` bounds the total supply when no max supply is set
                token_burn_transition_state_validation: 0,
                token_transfer_transition_state_validation: 0,
                token_base_transition_structure_validation: 0,
                token_base_transition_state_validation: 1,
                token_freeze_transition_structure_validation: 0,
                token_unfreeze_transition_structure_validation: 0,
                token_freeze_transition_state_validation: 0,
                token_unfreeze_transition_state_validation: 0,
                token_destroy_frozen_funds_transition_structure_validation: 0,
                token_destroy_frozen_funds_transition_state_validation: 0,
                token_emergency_action_transition_structure_validation: 0,
                token_emergency_action_transition_state_validation: 0,
                token_config_update_transition_structure_validation: 0,
                token_config_update_transition_state_validation: 1,
                token_base_transition_group_action_validation: 1,
                token_claim_transition_structure_validation: 0,
                token_claim_transition_state_validation: 0,
                token_direct_purchase_transition_structure_validation: 0,
                token_direct_purchase_transition_state_validation: 1, // changed: `i64::MAX` bounds the total supply when no max supply is set
                token_set_price_for_direct_purchase_transition_structure_validation: 0,
                token_set_price_for_direct_purchase_transition_state_validation: 0,
                token_shield_transition_structure_validation: 0,
                token_shield_transition_state_validation: 0,
                token_mint_to_pool_transition_structure_validation: 0,
                token_mint_to_pool_transition_state_validation: 0,
                token_burn_from_pool_transition_structure_validation: 0,
                token_burn_from_pool_transition_state_validation: 0,
                token_claim_to_pool_transition_structure_validation: 0,
                token_claim_to_pool_transition_state_validation: 0,
                token_direct_purchase_to_pool_transition_structure_validation: 0,
                token_direct_purchase_to_pool_transition_state_validation: 0,
                token_unshield_transition_structure_validation: 0,
                token_unshield_transition_state_validation: 0,
                token_shielded_transfer_transition_structure_validation: 0,
                token_shielded_transfer_transition_state_validation: 0,
            },
            identity_create_from_addresses_state_transition:
                DriveAbciStateTransitionValidationVersion {
                    basic_structure: Some(0),
                    advanced_structure: Some(1), // a key proof of possession failure is refused unpaid
                    identity_signatures: Some(0),
                    nonce: Some(0),
                    state: 1,
                    transform_into_action: 0,
                },
            identity_top_up_from_addresses_state_transition:
                DriveAbciStateTransitionValidationVersion {
                    basic_structure: Some(0),
                    advanced_structure: None,
                    identity_signatures: None,
                    nonce: Some(0),
                    state: 0,
                    transform_into_action: 0,
                },
            address_credit_withdrawal: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(0),
                advanced_structure: None,
                identity_signatures: None,
                nonce: Some(0),
                state: 0,
                transform_into_action: 1,
            },
            address_funds_from_asset_lock: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(0),
                advanced_structure: Some(0),
                identity_signatures: None,
                nonce: Some(0),
                state: 0,
                transform_into_action: 0,
            },
            address_funds_transfer: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(0),
                advanced_structure: None,
                identity_signatures: None,
                nonce: Some(0),
                state: 0,
                transform_into_action: 0,
            },
            shield_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(0),
                advanced_structure: None,
                identity_signatures: None,
                nonce: None,
                state: 0,
                transform_into_action: 1, // changed: nullifier checks
            },
            shielded_transfer_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(0),
                advanced_structure: None,
                identity_signatures: None,
                nonce: None,
                state: 0,
                transform_into_action: 0,
            },
            unshield_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(0),
                advanced_structure: None,
                identity_signatures: None,
                nonce: None,
                state: 0,
                transform_into_action: 0,
            },
            shield_from_asset_lock_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(0),
                advanced_structure: None,
                identity_signatures: None,
                nonce: None,
                state: 0,
                transform_into_action: 1, // changed: the bundle's sighash binds its kind tag and the asset lock it is funded from, and the nullifiers its actions reveal are checked against the bundle and the state and then recorded
            },
            shielded_withdrawal_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(0),
                advanced_structure: None,
                identity_signatures: None,
                nonce: None,
                state: 0,
                transform_into_action: 1,
            },
            identity_create_from_shielded_pool_state_transition:
                DriveAbciStateTransitionValidationVersion {
                    basic_structure: Some(0),
                    advanced_structure: None,
                    identity_signatures: None,
                    nonce: None,
                    state: 1,
                    transform_into_action: 0,
                },
            shield_from_identity_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(0),
                advanced_structure: None,
                identity_signatures: Some(0),
                nonce: Some(0),
                state: 0,
                transform_into_action: 0,
            },
            identity_top_up_from_shielded_pool_state_transition:
                DriveAbciStateTransitionValidationVersion {
                    basic_structure: Some(0),
                    advanced_structure: None,
                    identity_signatures: None,
                    nonce: None,
                    state: 0,
                    transform_into_action: 0,
                },
            token_shielded_transfer_with_shielded_fee_state_transition:
                DriveAbciStateTransitionValidationVersion {
                    basic_structure: Some(0),
                    advanced_structure: None,
                    identity_signatures: None,
                    nonce: None,
                    state: 0,
                    transform_into_action: 0,
                },
            token_unshield_with_shielded_fee_state_transition:
                DriveAbciStateTransitionValidationVersion {
                    basic_structure: Some(0),
                    advanced_structure: None,
                    identity_signatures: None,
                    nonce: None,
                    state: 0,
                    transform_into_action: 0,
                },
            token_purchase_from_shielded_pool_state_transition:
                DriveAbciStateTransitionValidationVersion {
                    basic_structure: Some(0),
                    advanced_structure: None,
                    identity_signatures: None,
                    nonce: None,
                    state: 0,
                    transform_into_action: 0,
                },
            private_document_create_from_shielded_pool_state_transition:
                DriveAbciStateTransitionValidationVersion {
                    basic_structure: None, // no private document create before protocol version 15
                    advanced_structure: None,
                    identity_signatures: None,
                    nonce: None,
                    state: 0,
                    transform_into_action: 0,
                },
        },
        has_nonce_validation: 1,
        has_address_witness_validation: 0,
        validate_address_witnesses: 0,
        validate_shielded_proof: 1,
        validate_minimum_shielded_fee: 0,
        process_state_transition: 0,
        state_transition_to_execution_event_for_check_tx: 0,
        validate_emergency_switches: None,
        validate_large_withdrawal_total_credits: None,
        sha256_block_count: 0,
        penalties: PenaltyAmounts {
            identity_id_not_correct: 50000000,
            unique_key_already_present: 10000000,
            validation_of_added_keys_structure_failure: 10000000,
            validation_of_added_keys_proof_of_possession_failure: 50000000,
            address_funds_insufficient_balance: 10000000,
            shielded_proof_verification_failure: 50000000,
        },
        event_constants: DriveAbciValidationConstants {
            maximum_vote_polls_to_process: 2,
            // Raised for protocol 14 above the most contenders a contest accepts
            // (`max_contenders_per_contest`, 1,000), so the tally and the cleanup at the end of a
            // poll reach every contender of a poll within it, and up to 10,000 of one that grew
            // past it before 14. The tally reads only the contenders there are; 10,000 x 2 + 3
            // results still fit the u16 query limit
            maximum_contenders_to_consider: 10_000,
            minimum_pool_notes_for_outgoing: 250,
            shielded_anchor_retention_blocks: 1000,
            shielded_anchor_pruning_interval: 100,
            // Rebalanced for protocol 14: one Halo 2 bundle verification is
            // ~5 ms; at the fee model's ~8M credits/ms of CPU this prices it
            // at ~27x a BLS signature verification — reserved for compute
            // alone, never for database work (the storage allowance below
            // covers that independently).
            shielded_proof_verification_fee: 40_000_000,
            // Retained from protocol 13, versioned independently of the
            // rebalanced bundle proof fee above: it prices the per-action
            // work — the marginal Halo 2 verification CPU (~1.1 ms/action),
            // the RedPallas spend-auth check, the nullifier duplicate check
            // and the tree-insertion processing — and its ~18M headroom over
            // the ~3.5M credits of metered per-append GroveDB processing is
            // deliberate, not a shared calibration rate with the 40M bundle
            // fee.
            shielded_per_action_processing_fee: 22_000_000,
            // Rebalanced for protocol 14 alongside the proof fee: the
            // GROVE_V4 fixed per-append model meters a 1-action transfer at
            // 17,882,707 credits total, 14,337,000 of it storage — 523
            // bytes at the full 27,400 credits/byte rate, the declared
            // 344-byte payload plus Merk framing, dense path records and
            // the amortized chunk framing. 550 covers that with headroom,
            // so the storage component alone pays for the database work and
            // the compute fees above stay reserved for compute.
            shielded_storage_bytes_per_action: 550,
            // Fee admission estimates note/nullifier paths at depth 16 and identity
            // writes at the maximum-element depth. These effective-byte allowances
            // cover that estimate and its validation context, including a BLS signature;
            // they do not change the metered charge or the pool-paid fee formula.
            shielded_identity_action_write_storage_bytes: 400,
            shielded_identity_balance_write_storage_bytes: 500,
            shielded_unshield_address_storage_bytes: 222,
            shielded_implicit_fee_cap: 20_000_000_000,
            // 0.1, 0.3, 0.5, 1.0 DASH in credits (1 DASH = 10^8 duffs, CREDITS_PER_DUFF = 1000).
            // v13 revises the v8 set: adds 0.03 and 0.25 DASH, retires 0.3 DASH.
            shielded_identity_create_denominations: &[
                3_000_000_000,   // 0.03 DASH
                10_000_000_000,  // 0.1 DASH
                25_000_000_000,  // 0.25 DASH
                50_000_000_000,  // 0.5 DASH
                100_000_000_000, // 1 DASH
            ],
        },
    };
