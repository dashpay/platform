use crate::version::drive_versions::drive_contract_method_versions::{
    DriveContractApplyMethodVersions, DriveContractFeePotMethodVersions,
    DriveContractMethodVersions,
};
use crate::version::drive_versions::drive_identity_method_versions::{
    DriveIdentityCostEstimationMethodVersions, DriveIdentityMethodVersions,
};
use crate::version::drive_versions::drive_state_transition_method_versions::v6::DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6;
use crate::version::drive_versions::drive_token_method_versions::v3::DRIVE_TOKEN_METHOD_VERSIONS_V3;
use crate::version::drive_versions::drive_verify_method_versions::v5::DRIVE_VERIFY_METHOD_VERSIONS_V5;
use crate::version::drive_versions::drive_vote_method_versions::v5::DRIVE_VOTE_METHOD_VERSIONS_V5;
use crate::version::drive_versions::v10::DRIVE_VERSION_V10;
use crate::version::drive_versions::{
    DriveBatchOperationsMethodVersion, DriveInitializationMethodVersions, DriveMethodVersions,
    DrivePrefundedSpecializedMethodVersions, DriveVersion,
};

/// Drive version 11, introduced in protocol v16:
///
/// * **Token marketplace** (protocol v16 note 1): `create_initial_state_structure` 5 creates
///   the two escrow trees at genesis: `[Tokens, TOKEN_ORDER_ESCROW_KEY]`, a BigSumTree of one
///   SumTree per token of the tokens its open listings hold, and
///   `[PreFundedSpecializedBalances, PREFUNDED_BALANCES_FOR_TOKEN_ORDERS]`, a SumTree of the
///   credits open offers hold. The upgrade to protocol v16 inserts them through the same
///   helper (`Drive::insert_token_order_escrow_trees`). `DRIVE_TOKEN_METHOD_VERSIONS_V3`:
///   `calculate_total_tokens_balance` 2 counts the escrowed tokens on the balance side of the
///   token conservation check, and the escrow methods (`order_escrow`), `None` in every earlier
///   table, are active.
/// * **Escrow layers described as deep as they are**: the offers' escrow key sits a level
///   below the other keys of the prefunded specialized balances layer, so
///   `estimated_cost_for_prefunded_specialized_balance_update` 2 and
///   `add_estimation_costs_for_contract_fee_pot_update` 1 keep a deeper description of that
///   layer another write of the batch registered, rather than lowering it to their keys' level.
///   Likewise the listings' escrow key sits deeper in the Tokens layer than the balances key,
///   and both escrows sit deeper in the root tree than the identity and token balances, so
///   `for_balances` 1 and `for_token_balances` 1 keep a deeper description of those layers.
/// * **Contracts stored as typed definitions**: from protocol v16 a contract held as typed
///   definitions is stored in format version 3, its typed definitions alone, with no compiled
///   document type, and one held as JSON schemas in format version 2, as before.
///   `apply_contract_with_serialization` 2 writes nothing for a contract applied again at its
///   own version that is the stored contract in the form both are held in: two held as
///   definitions when their typed definitions and other fields are the same, where
///   generation 1 compared the two in format version 1, which writes every schema back, and
///   two held as schemas when they are the same in format version 1, as in generation 1. A
///   contract applied in the other form than the stored one is held in counts as changed, and
///   goes through the rules of an update as any changed contract does: it is written in the
///   form it is held in, unless the stored contract is read-only, which an update refuses to
///   change (`UpdatingReadOnlyImmutableContract`), so that one stays stored as it was.
/// * **Frozen listings** (protocol v16 note 10): `DRIVE_TOKEN_METHOD_VERSIONS_V3` reads a frozen
///   identity's open listings (`order_escrow.fetch_frozen_listings`), and
///   `DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6` has `TokenDestroyFrozenFunds` destroy what they
///   hold with its balance (`token_destroy_frozen_funds_transition` 1).
/// * **Document operations built against their batch** (protocol v16 note 10):
///   `lower_document_operation` 1 builds a batch's document adds, updates, deletes and force
///   deletes against the batch's operations built before it, so the listings one destroy deletes, which
///   share their owner's index trees, empty and remove those trees together, and an insert into
///   a tree an earlier delete of the batch empties keeps the tree. `apply_drive_operations` 2 and
///   `convert_drive_operations_to_grove_operations` 2 are unchanged: the lowering reads the
///   field.
///
/// Everything else matches `DRIVE_VERSION_V10`.
pub const DRIVE_VERSION_V11: DriveVersion = DriveVersion {
    methods: DriveMethodVersions {
        initialization: DriveInitializationMethodVersions {
            create_initial_state_structure: 5, // changed in v11: the token order escrow trees
        },
        token: DRIVE_TOKEN_METHOD_VERSIONS_V3, // changed in v11: escrow methods, escrow in the token conservation check; a frozen identity's listings are read
        batch_operations: DriveBatchOperationsMethodVersion {
            lower_document_operation: 1, // changed in v11: document adds, updates, deletes and force deletes are built against the batch's earlier operations
            ..DRIVE_VERSION_V10.methods.batch_operations
        },
        state_transitions: DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6, // changed in v11: TokenDestroyFrozenFunds also destroys the frozen identity's escrowed listings
        vote: DRIVE_VOTE_METHOD_VERSIONS_V5, // changed in v11: the emergency switches' flips and statuses; register_identity_vote 2 and remove_all_votes_given_by_identities 2 know a flip
        verify: DRIVE_VERIFY_METHOD_VERSIONS_V5, // changed in v11: the emergency switch status and flip proof verifiers
        contract: DriveContractMethodVersions {
            fee_pots: DriveContractFeePotMethodVersions {
                add_estimation_costs_for_contract_fee_pot_update: 1, // changed in v11: keeps a deeper layer description
                ..DRIVE_VERSION_V10.methods.contract.fee_pots
            },
            apply: DriveContractApplyMethodVersions {
                apply_contract_with_serialization: 2, // changed in v11: an unchanged contract is told by its typed definitions
                ..DRIVE_VERSION_V10.methods.contract.apply
            },
            ..DRIVE_VERSION_V10.methods.contract
        },
        identity: DriveIdentityMethodVersions {
            cost_estimation: DriveIdentityCostEstimationMethodVersions {
                for_balances: 1,       // changed in v11: keeps a deeper layer description
                for_token_balances: 1, // changed in v11: keeps a deeper layer description
                ..DRIVE_VERSION_V10.methods.identity.cost_estimation
            },
            ..DRIVE_VERSION_V10.methods.identity
        },
        prefunded_specialized_balances: DrivePrefundedSpecializedMethodVersions {
            estimated_cost_for_prefunded_specialized_balance_update: 2, // changed in v11: keeps a deeper layer description
            ..DRIVE_VERSION_V10.methods.prefunded_specialized_balances
        },
        ..DRIVE_VERSION_V10.methods
    },
    ..DRIVE_VERSION_V10
};
