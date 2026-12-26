//! V5 (PV16) adds private document buckets and defaults token claims into a pool to
//! version 1, which signs the amount. Version 0 claims remain valid.
//!
//! `PrivateDocumentCreateFromShieldedPoolTransition` version 1 names the stores its entries go
//! to, one or several, each a bucket of a private document type of a contract with its entries,
//! and exists from this table, which only protocol version 16 selects. Version 0, which appends
//! to bucket 0 of one type, stays accepted and stays the default: a client signs the bundle over
//! the sighash of the version it builds, and one that builds version 0 keeps building what it
//! signed. A client names a bucket, or several stores, by building version 1.

use crate::version::dpp_versions::dpp_state_transition_serialization_versions::v4::STATE_TRANSITION_SERIALIZATION_VERSIONS_V4;
use crate::version::dpp_versions::dpp_state_transition_serialization_versions::DPPStateTransitionSerializationVersions;
use versioned_feature_core::FeatureVersionBounds;

pub const STATE_TRANSITION_SERIALIZATION_VERSIONS_V5: DPPStateTransitionSerializationVersions =
    DPPStateTransitionSerializationVersions {
        split_form: Some(FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        }),
        token_claim_to_pool_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 1,
            default_current_version: 1,
        },
        private_document_create_from_shielded_pool_state_transition: FeatureVersionBounds {
            min_version: 0,
            max_version: 1,
            default_current_version: 0,
        },
        ..STATE_TRANSITION_SERIALIZATION_VERSIONS_V4
    };
