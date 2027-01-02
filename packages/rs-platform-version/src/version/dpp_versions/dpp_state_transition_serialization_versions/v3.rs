//! V3 (PV14): identical to V2 except the new
//! `document_index_only_delete_state_transition` kind exists (`Some`, V0
//! only) — the indexOnly delete-by-values transition
//! (`DocumentIndexOnlyDeleteTransition`). It is its own kind, not a
//! version of the delete transition: `document_delete_state_transition`
//! keeps V2's bounds and keeps evolving independently for stored types.
//! `shield_from_asset_lock_state_transition` moves to version 1 alone: its
//! bundle binds its kind and its asset lock, and version 0 is not admitted
//! (`StateTransition::active_version_range` refuses it at decode).

use crate::version::dpp_versions::dpp_state_transition_serialization_versions::{
    DPPStateTransitionSerializationVersions, DocumentFeatureVersionBounds,
};
use versioned_feature_core::FeatureVersionBounds;

pub const STATE_TRANSITION_SERIALIZATION_VERSIONS_V3: DPPStateTransitionSerializationVersions =
    DPPStateTransitionSerializationVersions {
        split_form: None,
        identity_public_key_in_creation: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        identity_create_from_addresses_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        identity_create_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        identity_update_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        identity_key_limits_update_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        identity_top_up_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        identity_top_up_from_addresses_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        identity_credit_withdrawal_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        identity_credit_transfer_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        identity_credit_transfer_to_addresses_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        masternode_vote_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        contract_create_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 1, // changed: version 1 registers contract groups and declares contract group memberships
            default_current_version: 1,
        },
        contract_update_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        contract_user_moderation_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        contract_fee_claim_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        smart_contract_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        batch_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 1,
            default_current_version: 1,
        },
        // Version 2 of the base carries the action fee agreement and is what the builders
        // produce from this version. The earlier tables say `max_version: 0` beside a default
        // of 1 because nothing reads these bounds to admit a base: a batch carrying a version 2
        // base is inactive before protocol version 14 (`StateTransition::active_version_range`).
        document_base_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 2,
            default_current_version: 2,
        },
        document_create_state_transition: DocumentFeatureVersionBounds {
            bounds: FeatureVersionBounds {
                min_version: 0,
                max_version: 0,
                default_current_version: 0,
            },
        },
        document_replace_state_transition: DocumentFeatureVersionBounds {
            bounds: FeatureVersionBounds {
                min_version: 0,
                max_version: 0,
                default_current_version: 0,
            },
        },
        document_delete_state_transition: DocumentFeatureVersionBounds {
            bounds: FeatureVersionBounds {
                min_version: 0,
                max_version: 0,
                default_current_version: 0,
            },
        },
        document_index_only_delete_state_transition: Some(DocumentFeatureVersionBounds {
            bounds: FeatureVersionBounds {
                min_version: 0,
                max_version: 0,
                default_current_version: 0,
            },
        }),
        // The erase kind joins the wire at protocol version 15.
        document_erase_state_transition: None,
        document_transfer_state_transition: DocumentFeatureVersionBounds {
            bounds: FeatureVersionBounds {
                min_version: 0,
                max_version: 0,
                default_current_version: 0,
            },
        },
        document_update_price_state_transition: DocumentFeatureVersionBounds {
            bounds: FeatureVersionBounds {
                min_version: 0,
                max_version: 0,
                default_current_version: 0,
            },
        },
        document_purchase_state_transition: DocumentFeatureVersionBounds {
            bounds: FeatureVersionBounds {
                min_version: 0,
                max_version: 0,
                default_current_version: 0,
            },
        },
        address_funds_transfer_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        address_funding_from_asset_lock_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        address_credit_withdrawal_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        shield_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        shielded_transfer_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        unshield_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        shield_from_asset_lock_state_transition: FeatureVersionBounds {
            min_version: 1, // changed: version 0, whose bundle binds nothing, is refused from here
            max_version: 1, // changed: version 1's bundle binds its kind and its asset lock
            default_current_version: 1,
        },
        shielded_withdrawal_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        identity_create_from_shielded_pool_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        shield_from_identity_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        identity_top_up_from_shielded_pool_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        token_shielded_transfer_with_shielded_fee_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        token_unshield_with_shielded_fee_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        token_purchase_from_shielded_pool_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        // Preserve the client's version 0 claim without a signed amount.
        token_claim_to_pool_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
        private_document_create_from_shielded_pool_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        },
    };
