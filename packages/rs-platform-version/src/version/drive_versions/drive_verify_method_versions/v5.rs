use crate::version::drive_versions::drive_verify_method_versions::v4::DRIVE_VERIFY_METHOD_VERSIONS_V4;
use crate::version::drive_versions::drive_verify_method_versions::{
    DriveVerifyAddressFundsMethodVersions, DriveVerifyContractModerationMethodVersions,
    DriveVerifyIdentityMethodVersions, DriveVerifyMethodVersions,
    DriveVerifyStateTransitionMethodVersions, DriveVerifySystemMethodVersions,
    DriveVerifyTokenMethodVersions, DriveVerifyVoteMethodVersions,
};

/// Version 5 of the Drive verify method versions, introduced in protocol version 16 with the
/// emergency switches: `voting.verify_emergency_switch_statuses_proof`,
/// `voting.verify_emergency_switch_flips_proof` and
/// `voting.verify_masternode_emergency_switch_vote` are `Some(0)` (`None`, not active, in every
/// earlier table), and with post-quantum platform addresses:
/// `address_funds.verify_address_public_keys` is `Some(0)` (`None` in every earlier table),
/// with the keys an identity request selects: `identity.verify_identity_with_keys` is
/// `Some(0)` (`None` in every earlier table), and with document permissions:
/// `state_transition.verify_state_transition_was_executed_with_proof` is 2, which on a document
/// type with permissions takes the owner and the price of a replaced document from the proof
/// and reports a replace or a price update as the affected state. On every document type it
/// reports a delete as the affected state. Generation 2 also
/// verifies a merged V1 batch as affected state when the producer admits multiple items, and
/// on every document type compares the document any other create or replace describes with
/// the proved one as the type stores each property.
/// `system.verify_finalized_epoch_infos` is 1, which keeps the pool root keys out of the range
/// it verifies. `system.verify_epoch_infos` is 1, which verifies `getEpochsInfo` proofs with the
/// query of generation 0, the one released clients use, and lists a descending request newest
/// first.
/// `state_transition.verify_state_transition_prior_state_with_proof` is `Some(0)`, where every
/// earlier table has `None`: it reads the state before every kind whose proof names keys that
/// can be listed. A credit transfer, a top-up and a credit withdrawal are read as their
/// balances, a batch of document and token items as each key of each item, and the other
/// kinds as entries, each key a value or absent, with the credit balance of the transition's
/// owner when the proof carries it. A batch of several items is read from a producer whose
/// merged prover (`prove_batch_state_transition`) takes it. A node proves the state before its
/// block for the kinds its own generation reads, so only from this table on.
/// `token.verify_token_pre_programmed_distributions` is 1: it verifies the proof of a token's
/// schedule against the same query as generation 0 and leaves out the token's last claims,
/// which that proof carries once a recipient has claimed and generation 0 refused.
/// `contract_moderation.verify_contract_fee_share_holding` is `Some(0)` (`None` in every
/// earlier table): it verifies one identity's holding of a contract's fee shares, or that it
/// holds none, for a caller that asks about a holding alone. The proof of a claim of an owner
/// pot is read whole by the reader of that proof, not through it.
/// `contract_moderation.verify_contract_fee_share_holding_state` and
/// `verify_contract_fee_share_holders` are `Some(0)` (`None` in every earlier table): they
/// verify the answers of the fee share queries, and
/// `contract_moderation.verify_contract_fee_share_offers`, `Some(0)` as well, the answer of
/// the offers query.
/// `state_transition.verify_fee_share_item` is `Some(0)` (`None` in every earlier table): it
/// verifies the proof of a batch of one fee share item.
/// `state_transition.verify_owner_pot_claim_shows_fee_shares` is `Some(0)` (`None` in every
/// earlier table): it tells a client whether the state a claim of an owner pot is proved in
/// holds fee shares, so that one whose contract is from before them fetches it again.
/// Everything else matches `DRIVE_VERIFY_METHOD_VERSIONS_V4`.
pub const DRIVE_VERIFY_METHOD_VERSIONS_V5: DriveVerifyMethodVersions = DriveVerifyMethodVersions {
    system: DriveVerifySystemMethodVersions {
        verify_epoch_infos: 1,
        verify_finalized_epoch_infos: 1,
        ..DRIVE_VERIFY_METHOD_VERSIONS_V4.system
    },
    identity: DriveVerifyIdentityMethodVersions {
        verify_identity_with_keys: Some(0),
        ..DRIVE_VERIFY_METHOD_VERSIONS_V4.identity
    },
    voting: DriveVerifyVoteMethodVersions {
        verify_emergency_switch_statuses_proof: Some(0),
        verify_emergency_switch_flips_proof: Some(0),
        verify_masternode_emergency_switch_vote: Some(0),
        ..DRIVE_VERIFY_METHOD_VERSIONS_V4.voting
    },
    address_funds: DriveVerifyAddressFundsMethodVersions {
        verify_address_public_keys: Some(0),
        ..DRIVE_VERIFY_METHOD_VERSIONS_V4.address_funds
    },
    state_transition: DriveVerifyStateTransitionMethodVersions {
        verify_state_transition_was_executed_with_proof: 2,
        verify_state_transition_prior_state_with_proof: Some(0),
        verify_fee_share_item: Some(0),
        verify_owner_pot_claim_shows_fee_shares: Some(0),
    },
    token: DriveVerifyTokenMethodVersions {
        verify_token_pre_programmed_distributions: 1,
        ..DRIVE_VERIFY_METHOD_VERSIONS_V4.token
    },
    contract_moderation: DriveVerifyContractModerationMethodVersions {
        verify_contract_fee_share_holding: Some(0),
        verify_contract_fee_share_holding_state: Some(0),
        verify_contract_fee_share_holders: Some(0),
        verify_contract_fee_share_offer: Some(0),
        verify_contract_fee_share_offers: Some(0),
        ..DRIVE_VERIFY_METHOD_VERSIONS_V4.contract_moderation
    },
    ..DRIVE_VERIFY_METHOD_VERSIONS_V4
};
