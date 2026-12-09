use crate::version::drive_versions::drive_address_funds_method_versions::v3::DRIVE_ADDRESS_FUNDS_METHOD_VERSIONS_V3;
use crate::version::drive_versions::drive_contract_method_versions::{
    DriveContractApplyMethodVersions, DriveContractFeePotMethodVersions,
    DriveContractMethodVersions,
};
use crate::version::drive_versions::drive_identity_method_versions::{
    DriveIdentityCostEstimationMethodVersions, DriveIdentityFetchFullIdentityMethodVersions,
    DriveIdentityFetchMethodVersions, DriveIdentityKeyHashesToIdentityInsertMethodVersions,
    DriveIdentityKeysMethodVersions, DriveIdentityMethodVersions, DriveIdentityProveMethodVersions,
};
use crate::version::drive_versions::drive_token_method_versions::v3::DRIVE_TOKEN_METHOD_VERSIONS_V3;
use crate::version::drive_versions::drive_verify_method_versions::v5::DRIVE_VERIFY_METHOD_VERSIONS_V5;
use crate::version::drive_versions::drive_vote_method_versions::v5::DRIVE_VOTE_METHOD_VERSIONS_V5;
use crate::version::drive_versions::v10::DRIVE_VERSION_V10;
use crate::version::drive_versions::{
    DriveInitializationMethodVersions, DriveMethodVersions,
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
/// * **Post-quantum platform addresses** (protocol v16 note 12): `create_initial_state_structure`
///   5 also creates `[AddressBalances, ADDRESS_PUBLIC_KEYS]`, the tree of the public keys that
///   `P2pqkh` addresses asked to have stored, and the upgrade to protocol v16 inserts it
///   through the same helper (`Drive::insert_address_public_keys_tree`).
///   `DRIVE_ADDRESS_FUNDS_METHOD_VERSIONS_V3`: the methods that write, read and prove a stored
///   key, `None` in every earlier table, are active, and `for_address_balance_update` 2
///   describes the balances layer with a 33 byte key and the layer above it with the tree of
///   the stored public keys.
///   `DRIVE_VERIFY_METHOD_VERSIONS_V5`: `verify_address_public_keys` `Some(0)`.
/// * **A key that is not unique pays for the hash it is found by** (protocol v16 note 5):
///   `insert_reference_to_non_unique_key` 1 returns the operation that pays for hashing the
///   key, for a key whose hash is computed from its data: an ML_KEM_768, ML_KEM_1024 or
///   ML_DSA_65_HASH256 key, the key types of protocol v16 that are not unique. Generation 0
///   built the operation and left it out of what it returned, which cost nothing while the
///   data of every such key was its hash already.
/// * **A unique key pays for the hash it is found by** (protocol v16 note 20):
///   `insert_reference_to_unique_key` 1 returns the same operation for a key of a unique
///   type, whose hash is always computed from its data. Generation 0 built the operation and
///   left it out of what it returned, so no unique key paid for its hash before protocol v16.
/// * **An identity with the keys a request selects** (protocol v16 note 21):
///   `fetch_identity_with_keys` `Some(0)` and `prove_identity_with_keys` `Some(0)`, `None` in
///   every earlier table, read and prove an identity's balance and revision with the keys a
///   request names, or with one page of all its keys.
///   `DRIVE_VERIFY_METHOD_VERSIONS_V5`: `verify_identity_with_keys` `Some(0)`.
///
/// Everything else matches `DRIVE_VERSION_V10`.
pub const DRIVE_VERSION_V11: DriveVersion = DriveVersion {
    methods: DriveMethodVersions {
        initialization: DriveInitializationMethodVersions {
            create_initial_state_structure: 5, // changed in v11: the token order escrow trees
        },
        token: DRIVE_TOKEN_METHOD_VERSIONS_V3, // changed in v11: escrow methods, escrow in the token conservation check
        vote: DRIVE_VOTE_METHOD_VERSIONS_V5, // changed in v11: the emergency switches' flips and statuses; register_identity_vote 2 and remove_all_votes_given_by_identities 2 know a flip
        address_funds: DRIVE_ADDRESS_FUNDS_METHOD_VERSIONS_V3, // changed in v11: the stored public keys of P2pqkh addresses; for_address_balance_update 2 describes their 33 byte keys and the stored keys tree in the layer above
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
            keys: DriveIdentityKeysMethodVersions {
                insert_key_hash_identity_reference:
                    DriveIdentityKeyHashesToIdentityInsertMethodVersions {
                        insert_reference_to_non_unique_key: 1, // changed in v11: a key whose hash is computed from its data pays for the hash
                        insert_reference_to_unique_key: 1, // changed in v11: a unique key pays for the hash computed from its data
                        ..DRIVE_VERSION_V10
                            .methods
                            .identity
                            .keys
                            .insert_key_hash_identity_reference
                    },
                ..DRIVE_VERSION_V10.methods.identity.keys
            },
            fetch: DriveIdentityFetchMethodVersions {
                full_identity: DriveIdentityFetchFullIdentityMethodVersions {
                    fetch_identity_with_keys: Some(0), // changed in v11: an identity with the keys a request selects
                    ..DRIVE_VERSION_V10.methods.identity.fetch.full_identity
                },
                ..DRIVE_VERSION_V10.methods.identity.fetch
            },
            prove: DriveIdentityProveMethodVersions {
                prove_identity_with_keys: Some(0), // changed in v11: an identity with the keys a request selects
                ..DRIVE_VERSION_V10.methods.identity.prove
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
