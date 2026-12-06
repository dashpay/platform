use crate::version::drive_versions::drive_contract_method_versions::{
    DriveContractFeePotMethodVersions, DriveContractMethodVersions,
};
use crate::version::drive_versions::drive_identity_method_versions::{
    DriveIdentityCostEstimationMethodVersions, DriveIdentityMethodVersions,
};
use crate::version::drive_versions::drive_state_transition_method_versions::v6::DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6;
use crate::version::drive_versions::drive_token_method_versions::v3::DRIVE_TOKEN_METHOD_VERSIONS_V3;
use crate::version::drive_versions::v11::DRIVE_VERSION_V11;
use crate::version::drive_versions::{
    DriveBatchOperationsMethodVersion, DriveInitializationMethodVersions, DriveMethodVersions,
    DrivePrefundedSpecializedMethodVersions, DriveVersion,
};

/// Drive version 12, introduced in protocol v17:
///
/// * **Token marketplace** (protocol v17 note 1): `create_initial_state_structure` 6 creates
///   the two escrow trees at genesis: `[Tokens, TOKEN_ORDER_ESCROW_KEY]`, a BigSumTree of one
///   SumTree per token of the tokens its open listings hold, and
///   `[PreFundedSpecializedBalances, PREFUNDED_BALANCES_FOR_TOKEN_ORDERS]`, a SumTree of the
///   credits open offers hold. The upgrade to protocol v17 inserts them through the same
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
/// * **Frozen listings** (protocol v17 note 5): `DRIVE_TOKEN_METHOD_VERSIONS_V3` reads a frozen
///   identity's open listings (`order_escrow.fetch_frozen_listings`), and
///   `DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6` has `TokenDestroyFrozenFunds` destroy what they
///   hold with its balance (`token_destroy_frozen_funds_transition` 1).
/// * **Document operations built against their batch** (protocol v17 note 5):
///   `lower_document_operation` 1 builds a batch's document adds, updates, deletes and force
///   deletes against the batch's operations built before it, so the listings one destroy
///   deletes, which share their owner's index trees, empty and remove those trees together, and
///   an insert into a tree an earlier delete of the batch empties keeps the tree.
///   `apply_drive_operations` 2 and `convert_drive_operations_to_grove_operations` 2 are
///   unchanged: the lowering reads the field.
///
/// Everything else matches `DRIVE_VERSION_V11`.
pub const DRIVE_VERSION_V12: DriveVersion = DriveVersion {
    methods: DriveMethodVersions {
        initialization: DriveInitializationMethodVersions {
            create_initial_state_structure: 6, // changed in v12: the token order escrow trees
        },
        token: DRIVE_TOKEN_METHOD_VERSIONS_V3, // changed in v12: escrow methods, escrow in the token conservation check; a frozen identity's listings are read
        batch_operations: DriveBatchOperationsMethodVersion {
            lower_document_operation: 1, // changed in v12: document adds, updates, deletes and force deletes are built against the batch's earlier operations
            ..DRIVE_VERSION_V11.methods.batch_operations
        },
        state_transitions: DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6, // changed in v12: TokenDestroyFrozenFunds also destroys the frozen identity's escrowed listings
        contract: DriveContractMethodVersions {
            fee_pots: DriveContractFeePotMethodVersions {
                add_estimation_costs_for_contract_fee_pot_update: 1, // changed in v12: keeps a deeper layer description
                ..DRIVE_VERSION_V11.methods.contract.fee_pots
            },
            ..DRIVE_VERSION_V11.methods.contract
        },
        identity: DriveIdentityMethodVersions {
            cost_estimation: DriveIdentityCostEstimationMethodVersions {
                for_balances: 1,       // changed in v12: keeps a deeper layer description
                for_token_balances: 1, // changed in v12: keeps a deeper layer description
                ..DRIVE_VERSION_V11.methods.identity.cost_estimation
            },
            ..DRIVE_VERSION_V11.methods.identity
        },
        prefunded_specialized_balances: DrivePrefundedSpecializedMethodVersions {
            estimated_cost_for_prefunded_specialized_balance_update: 2, // changed in v12: keeps a deeper layer description
            ..DRIVE_VERSION_V11.methods.prefunded_specialized_balances
        },
        ..DRIVE_VERSION_V11.methods
    },
    ..DRIVE_VERSION_V11
};
