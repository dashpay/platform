use crate::version::drive_versions::drive_contract_method_versions::{
    DriveContractCostsMethodVersions, DriveContractGetMethodVersions,
    DriveContractInsertMethodVersions, DriveContractMethodVersions,
};
use crate::version::drive_versions::drive_identity_method_versions::{
    DriveIdentityMethodVersions, DriveIdentityUpdateMethodVersions,
};
use crate::version::drive_versions::drive_smart_contract_method_versions::v2::DRIVE_SMART_CONTRACT_METHOD_VERSIONS_V2;
use crate::version::drive_versions::drive_state_transition_method_versions::v7::DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V7;
use crate::version::drive_versions::drive_vote_method_versions::v6::DRIVE_VOTE_METHOD_VERSIONS_V6;
use crate::version::drive_versions::v11::DRIVE_VERSION_V11;
use crate::version::drive_versions::{
    DriveBalancesMethodVersions, DriveBatchOperationsMethodVersion,
    DriveInitializationMethodVersions, DriveMethodVersions, DriveVersion,
};

/// Drive version 12. Introduced in protocol version 17 with smart contracts: their storage, the
/// credits they hold in the check that no credit is lost, the votes about them, and the initial
/// state structure that creates the tree for them.
///
/// `apply_balance_change_from_fee_to_identity` 2 knows that storage may be paid for by a contract.
/// Its refund goes to the contract's main bucket, where generation 1 asks for the balance of an
/// identity. A contract that was wiped is refunded no more than somebody who is not registered.
///
/// `add_contract_to_storage` 2 keeps the last revision of a block time, where generation 1 fails if
/// a contract that keeps its history is changed twice in one block. Its code may do that, and so may
/// two transactions neither of which did anything wrong.
///
/// `get_contract_with_fetch_info` 2 keeps every contract it reads in memory, and bills what building
/// it takes beside the read. Under generation 1 a contract that no node has in memory is built again
/// for each document that refers to it and each transition about it, at the price of its stored bytes.
/// `estimated_contract_fetch_cost` 1 adds the most that may come to, for check tx to reserve.
///
/// `apply_drive_operations` 3 knows on which level of the root tree the smart contracts tree sits,
/// which generation 2 needs to estimate a write under it.
pub const DRIVE_VERSION_V12: DriveVersion = DriveVersion {
    methods: DriveMethodVersions {
        initialization: DriveInitializationMethodVersions {
            create_initial_state_structure: 6, // changed in v12: the smart contracts tree
        },
        balances: DriveBalancesMethodVersions {
            calculate_total_credits_balance: 3, // changed in v12: the credits contracts hold
            ..DRIVE_VERSION_V11.methods.balances
        },
        batch_operations: DriveBatchOperationsMethodVersion {
            apply_drive_operations: 3, // changed in v12: the root levels of a root with the smart contracts tree
            ..DRIVE_VERSION_V11.methods.batch_operations
        },
        contract: DriveContractMethodVersions {
            insert: DriveContractInsertMethodVersions {
                add_contract_to_storage: 2, // changed in v12: a revision takes the place of one of the same time
                ..DRIVE_VERSION_V11.methods.contract.insert
            },
            get: DriveContractGetMethodVersions {
                get_contract_with_fetch_info: 2, // changed in v12: a contract is kept, and building it is billed
                ..DRIVE_VERSION_V11.methods.contract.get
            },
            costs: DriveContractCostsMethodVersions {
                estimated_contract_fetch_cost: Some(1), // changed in v12: a read bills what building the contract takes
                ..DRIVE_VERSION_V11.methods.contract.costs
            },
            ..DRIVE_VERSION_V11.methods.contract
        },
        identity: DriveIdentityMethodVersions {
            update: DriveIdentityUpdateMethodVersions {
                apply_balance_change_from_fee_to_identity: 2, // changed in v12: a refund may be owed to a contract
                ..DRIVE_VERSION_V11.methods.identity.update
            },
            ..DRIVE_VERSION_V11.methods.identity
        },
        smart_contract: DRIVE_SMART_CONTRACT_METHOD_VERSIONS_V2, // changed in v12: contracts have code
        state_transitions: DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V7, // changed in v12: a contract may sell a document
        vote: DRIVE_VOTE_METHOD_VERSIONS_V6, // changed in v12: votes about contracts
        ..DRIVE_VERSION_V11.methods
    },
    ..DRIVE_VERSION_V11
};
