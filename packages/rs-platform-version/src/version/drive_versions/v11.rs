use crate::version::drive_versions::drive_address_funds_method_versions::v3::DRIVE_ADDRESS_FUNDS_METHOD_VERSIONS_V3;
use crate::version::drive_versions::drive_contract_method_versions::{
    DriveContractApplyMethodVersions, DriveContractCostsMethodVersions,
    DriveContractFeeShareMethodVersions, DriveContractInsertMethodVersions,
    DriveContractMethodVersions, DriveContractUpdateMethodVersions,
};
use crate::version::drive_versions::drive_credit_pool_method_versions::v2::CREDIT_POOL_METHOD_VERSIONS_V2;
use crate::version::drive_versions::drive_document_method_versions::{
    DriveDocumentIndexUniquenessMethodVersions, DriveDocumentMethodVersions,
    DriveDocumentQueryMethodVersions, DriveDocumentTimeRangeTtlMethodVersions,
    DriveDocumentUpdateMethodVersions,
};
use crate::version::drive_versions::drive_identity_method_versions::{
    DriveIdentityFetchFullIdentityMethodVersions, DriveIdentityFetchMethodVersions,
    DriveIdentityKeyHashesToIdentityInsertMethodVersions, DriveIdentityKeysFetchMethodVersions,
    DriveIdentityKeysInsertMethodVersions, DriveIdentityKeysMethodVersions,
    DriveIdentityMethodVersions, DriveIdentityProveMethodVersions,
    DriveIdentityUpdateMethodVersions,
};
use crate::version::drive_versions::drive_state_transition_method_versions::v6::DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6;
use crate::version::drive_versions::drive_token_method_versions::{
    DriveTokenFetchMethodVersions, DriveTokenMethodVersions,
};
use crate::version::drive_versions::drive_verify_method_versions::v5::DRIVE_VERIFY_METHOD_VERSIONS_V5;
use crate::version::drive_versions::drive_vote_method_versions::v5::DRIVE_VOTE_METHOD_VERSIONS_V5;
use crate::version::drive_versions::v10::DRIVE_VERSION_V10;
use crate::version::drive_versions::{
    DriveInitializationMethodVersions, DriveMethodVersions, DriveProveMethodVersions, DriveVersion,
};

/// Drive version 11, introduced in protocol v16:
///
/// * **Emergency switches** (protocol v16 note 2): `create_initial_state_structure` 5 creates
///   the emergency switches branch of the votes tree at genesis, and the upgrade to protocol
///   v16 inserts it through the same helper (`Drive::insert_emergency_switch_trees`).
///   `DRIVE_VOTE_METHOD_VERSIONS_V5` stores the flips and the statuses, and
///   `DRIVE_VERIFY_METHOD_VERSIONS_V5` verifies their proofs. The token marketplace's escrow
///   trees are not part of protocol v16: generation 7, which no protocol version of this
///   release selects, adds them to what generation 5 creates.
/// * **Archive fee pool**. Genesis and the upgrade create the pool below the first epoch key.
///   In `CREDIT_POOL_METHOD_VERSIONS_V2`, generation 1 of
///   `get_epoch_total_credits_for_distribution` includes the epoch's archive share.
/// * **Epoch query bounds**. In `CREDIT_POOL_METHOD_VERSIONS_V2`, generation 1 of
///   `add_update_epoch_storage_fee_pools_sequence_operations` matches balances by two-byte
///   epoch key. Generation 1 of `get_epochs_infos`, `get_epochs_protocol_versions`,
///   `get_first_epoch_start_block_info_between_epochs`, `get_finalized_epoch_infos` and
///   `prove_finalized_epoch_infos` excludes pool root keys before applying query limits. In
///   `DRIVE_VERIFY_METHOD_VERSIONS_V5`, generation 1 of `verify_finalized_epoch_infos` uses
///   the same bounds. `prove_epochs_infos` stays at generation 0, and generation 1 of
///   `verify_epoch_infos` verifies with the query of generation 0: released clients verify
///   `getEpochsInfo` proofs with that query and refuse many proofs made with another one.
///   Generation 1 of `get_epochs_infos` and of `verify_epoch_infos` lists a descending request
///   newest first.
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
/// * **Expired time range windows** (protocol v16 note 58): `create_initial_state_structure`
///   5 also creates `[Misc, TIME_RANGE_TTL_WINDOWS]`, the queue of the windows of `timeRange`
///   indexes that declare a `ttl`, and the upgrade to protocol v16 inserts it through the
///   same helper (`Drive::insert_time_range_ttl_windows_tree`). The `time_range_ttl` document
///   methods, `None` in every earlier table, are active:
///   `add_time_range_ttl_write_operations` adds a queue entry for every window a document
///   write creates and the prepaid removal of every tree it creates under such an index,
///   and `drain_due_time_range_windows` drops the expired windows the queue names.
///   `update_document_for_contract_operations` 3 lets a changed document's indexes over windows
///   that expire see each other's operations.
/// * **A key that is not unique pays for the hash it is found by** (protocol v16 note 5):
///   `insert_reference_to_non_unique_key` 1 returns the operation that pays for hashing the
///   key, for a key whose hash is computed from its data: an ML_KEM_768, ML_KEM_1024,
///   ML_KEM_768_ECDH_P384, ML_DSA_65_HASH256 or ML_DSA_65_ECDSA_P384_HASH256 key, the key types
///   of protocol v16 that are not unique. Generation 0 built the operation and left it out of
///   what it returned, which cost nothing while the data of every such key was its hash already.
/// * **A unique key pays for the hash it is found by** (protocol v16 note 20):
///   `insert_reference_to_unique_key` 1 returns the same operation for a key of a unique
///   type, whose hash is always computed from its data. Generation 0 built the operation and
///   left it out of what it returned, so no unique key paid for its hash before protocol v16.
/// * **An identity with the keys a request selects** (protocol v16 note 21):
///   `fetch_identity_with_keys` `Some(0)` and `prove_identity_with_keys` `Some(0)`, `None` in
///   every earlier table, read and prove an identity's balance and revision with the keys a
///   request names, or with one page of all its keys.
///   `DRIVE_VERIFY_METHOD_VERSIONS_V5`: `verify_identity_with_keys` `Some(0)`.
/// * **A write in the document owner's name** (protocol v16 note 28):
///   `DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6`: `document_replace_transition` 1 and
///   `document_update_price_transition` 2 write a replace and a price update in the name of
///   the stored document's owner, its storage flags naming whoever holds its storage, and bump
///   the signer's nonce, for the writes document permissions grant to another identity. A write
///   by the owner is written as before, its storage flags naming the owner, whoever held the
///   storage. `estimated_contract_fetch_cost` `Some(0)` (`None` in every earlier table) prices,
///   without reading state, the fetch of a stored contract of the most it can take, which check
///   tx reserves for each other contract a permission role reads.
/// * **Batch final state**: `prove_batch_state_transition` is `Some(0)`.
///   It and verifier generation 2 require a batch limit above one. The singleton
///   layout is the one `prove_state_transition` 1 introduced.
/// * **An identity's proof names its keys** (protocol v16 note 37): `prove_state_transition`
///   2 proves a transition that creates, updates or tops up an identity as the keys the
///   transition names, with the identity's balance and revision where it changes them, where
///   generation 1 proved every key the identity holds. It also proves a claim of a contract's
///   owner fee pot as one set of keys, whatever the contract declares (protocol v16 note 61).
///   Every other kind is proved as by generation 1.
/// * **A token's schedule after a claim** (protocol v16 note 38): `token.fetch`
///   `pre_programmed_distributions` 1 leaves a token's last pre-programmed claims out of the
///   schedule it reads, where generation 0 refused the token once a recipient had claimed.
///   `DRIVE_VERIFY_METHOD_VERSIONS_V5`: `verify_token_pre_programmed_distributions` 1.
/// * **Withdrawal destination** (protocol v16 note 42): `fetch_withdrawal_destination_key`
///   1 selects the enabled TRANSFER key with the highest numeric id and charges for the read.
/// * **An update sets a contract's search entries** (protocol v16 note 51): `contract.update`
///   `update_keywords` 1 builds the deletes of the keywords an update drops knowing the rest of
///   the update, so the delete of a contract's only keyword leaves the trees of the index group
///   the new keywords go into, and the deletes of all of them take the group with them.
///   `update_contract` 4 runs it also for a contract that lists no keywords, and
///   `update_description` 1 for one without a description, to delete what the search contract
///   still holds of them. Both charge the lookups of the entries there are, which generation 0
///   of both reads for nothing. `apply_contract_with_serialization` 2 prices those lookups and
///   those deletes in the estimate. An update with nothing to delete is written as before, for
///   the fee it had plus the lookups.
/// * **Masternode identities found by their keys** (protocol v16 note 53):
///   `create_key_tree_with_keys` 1 lists a new masternode identity under the hashes of its owner
///   and payout keys, where generation 0 listed none of the keys such an identity is created
///   with. The upgrade to protocol v16 adds the entries of those created before
///   (`Drive::add_missing_non_unique_key_hash_references`).
/// * **Removing nothing from a balance** (protocol v16 note 60): `remove_from_identity_balance`
///   1 estimates a removal of 0 credits as one of 1 credit, where generation 0 failed to
///   estimate a removal it applies. Applying, and every other amount, is as in generation 0.
/// * **Fee share holdings**: `contract.insert` `insert_contract` 4 is generation 3,
///   and a contract whose config declares fee shares (`config.feeShares`) also gets its fee
///   shares tree, under key `80` of its other tree: one holding per allocation, an empty tree
///   for offers and what the shareholders were paid out, 0. `update_contract` 4 creates the
///   same for the update that adds fee shares to a contract that had none. The `fee_shares`
///   methods, `None` in every earlier table, are `Some(0)`: they create that tree and read a
///   holding and what was paid out. For a contract that declares no fee shares
///   `insert_contract` 4 writes what generation 3 writes, `update_contract` 4 what it wrote
///   without this, and nothing reaches the `fee_shares` methods.
/// * **The claim of a fee share holding**: four more `fee_shares` methods are
///   `Some(0)`, `None` in every earlier table: `fetch_contract_fee_pot_credits` reads a pot
///   without its last claim, `set_contract_fee_share_holding` and
///   `remove_contract_fee_share_holding` write and remove a holding, and
///   `add_to_contract_fee_shares_paid_out` adds to what the shareholders were paid out.
///   `DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6`'s `contract_fee_claim_transition` 1 builds
///   them for the claim of a holding, and `DRIVE_VERIFY_METHOD_VERSIONS_V5`'s
///   `verify_contract_fee_share_holding` `Some(0)` verifies a holding on its own.
///   What was paid out is stored in 16 bytes and a holding in 28 (its settled index in 16):
///   both count the pot's whole life.
/// * **The fee share queries**: three more `fee_shares` methods are `Some(0)`, `None` in every
///   earlier table: `prove_contract_fee_share_holding_state` proves one identity's holding with
///   the owner pot and what was paid out of it, and `fetch_contract_fee_share_holders` and
///   `prove_contract_fee_share_holders` read and prove one page of a contract's holders. Block
///   execution calls none of them.
/// * **The sale of fee shares**: four more `fee_shares` methods are `Some(0)`,
///   `None` in every earlier table: `fetch_contract_fee_share_offer`,
///   `set_contract_fee_share_offer` and `remove_contract_fee_share_offer` read, write and
///   remove one identity's offer of shares for sale, an item of 12 bytes (the shares in 4,
///   the price of one share in 8) under the seller's id in the offers tree, without storage
///   flags, and `add_estimation_costs_for_contract_fee_share_offers` describes that tree for
///   an estimate. `DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6`'s `share_set_price_transition`
///   and `share_purchase_transition` build them, and its `share_transfer_transition` for the
///   offer a transfer lowers. `DRIVE_VERIFY_METHOD_VERSIONS_V5`'s
///   `verify_contract_fee_share_offer` `Some(0)` verifies an offer on its own.
/// * **The offers query**: two more `fee_shares` methods are `Some(0)`, `None` in every
///   earlier table: `fetch_contract_fee_share_offers` and `prove_contract_fee_share_offers`
///   read and prove one page of a contract's open offers, in seller id order, the only order
///   the offers are stored in. `DRIVE_VERIFY_METHOD_VERSIONS_V5`'s
///   `verify_contract_fee_share_offers` `Some(0)` verifies the page. Block execution calls
///   none of them.
///
/// Everything else matches `DRIVE_VERSION_V10`.
pub const DRIVE_VERSION_V11: DriveVersion = DriveVersion {
    methods: DriveMethodVersions {
        credit_pools: CREDIT_POOL_METHOD_VERSIONS_V2, // changed in v11: archive credits, keyed storage updates, bounded epoch reads and bounded finalized epoch proofs
        prove: DriveProveMethodVersions {
            prove_batch_state_transition: Some(0), // changed in v11: one final-state proof when the batch limit exceeds one
            prove_state_transition: 2, // changed in v11: a transition that creates, updates or tops up an identity proves the keys it names (protocol v16 note 37), and a claim of an owner fee pot one set of keys whatever the contract declares (note 61)
            ..DRIVE_VERSION_V10.methods.prove
        },
        initialization: DriveInitializationMethodVersions {
            create_initial_state_structure: 5, // changed in v11: the emergency switches branch, stored address public keys and archive fee pool
        },
        vote: DRIVE_VOTE_METHOD_VERSIONS_V5, // changed in v11: the emergency switches' flips and statuses; register_identity_vote 2 and remove_all_votes_given_by_identities 2 know a flip
        address_funds: DRIVE_ADDRESS_FUNDS_METHOD_VERSIONS_V3, // changed in v11: the stored public keys of P2pqkh addresses; for_address_balance_update 2 describes their 33 byte keys and the stored keys tree in the layer above
        verify: DRIVE_VERIFY_METHOD_VERSIONS_V5, // changed in v11: emergency switch proofs and generation 1 of verify_finalized_epoch_infos; verify_state_transition_prior_state_with_proof Some(0) reads the state before a block (protocol v16 note 36); verify_token_pre_programmed_distributions 1 leaves a token's last claims out of its schedule (protocol v16 note 38)
        token: DriveTokenMethodVersions {
            fetch: DriveTokenFetchMethodVersions {
                pre_programmed_distributions: 1, // changed in v11: a token's last claims are left out of its schedule (protocol v16 note 38)
                ..DRIVE_VERSION_V10.methods.token.fetch
            },
            ..DRIVE_VERSION_V10.methods.token
        },
        contract: DriveContractMethodVersions {
            apply: DriveContractApplyMethodVersions {
                apply_contract_with_serialization: 2, // changed in v11: an unchanged contract is told by its typed definitions
                ..DRIVE_VERSION_V10.methods.contract.apply
            },
            costs: DriveContractCostsMethodVersions {
                estimated_contract_fetch_cost: Some(0), // changed in v11: check tx reserves the fetch of another contract a permission role reads (note 28)
                ..DRIVE_VERSION_V10.methods.contract.costs
            },
            insert: DriveContractInsertMethodVersions {
                insert_contract: 4, // changed in v11: a contract that declares fee shares gets its fee shares tree
                ..DRIVE_VERSION_V10.methods.contract.insert
            },
            fee_shares: DriveContractFeeShareMethodVersions {
                insert_contract_fee_shares: Some(0), // changed in v11: the fee shares tree of a contract that declares fee shares
                fetch_contract_fee_share_holding: Some(0),
                fetch_contract_fee_shares_paid_out: Some(0),
                add_estimation_costs_for_contract_fee_shares: Some(0),
                fetch_contract_fee_pot_credits: Some(0), // changed in v11: the claim of a fee share holding
                set_contract_fee_share_holding: Some(0),
                remove_contract_fee_share_holding: Some(0),
                add_to_contract_fee_shares_paid_out: Some(0),
                prove_contract_fee_share_holding_state: Some(0),
                fetch_contract_fee_share_holders: Some(0),
                prove_contract_fee_share_holders: Some(0),
                fetch_contract_fee_share_offers: Some(0), // changed in v11: the offers query
                prove_contract_fee_share_offers: Some(0),
                fetch_contract_fee_share_offer: Some(0), // changed in v11: the sale of fee shares
                set_contract_fee_share_offer: Some(0),
                remove_contract_fee_share_offer: Some(0),
                add_estimation_costs_for_contract_fee_share_offers: Some(0),
            },
            update: DriveContractUpdateMethodVersions {
                update_contract: 4, // changed in v11: an update deletes the search entries of what the contract no longer lists, and pays for looking them up (protocol v16 note 51); the update that adds fee shares creates the fee shares tree
                update_description: 1, // changed in v11: a contract without a description has its description entries deleted, and the lookup of the entries is charged (protocol v16 note 51)
                update_keywords: 1, // changed in v11: a contract's only search keyword can be replaced, clearing them all leaves no empty group, and the lookup of the entries is charged (protocol v16 note 51)
            },
            ..DRIVE_VERSION_V10.methods.contract
        },
        document: DriveDocumentMethodVersions {
            query: DriveDocumentQueryMethodVersions {
                aggregate_index_shape: Some(0), // count and sum queries require full filter coverage (note 50)
                composite_sub_query_merge: 1, // changed in v11: each documents sub-query of a composite query walks as it is ordered, and components one proof cannot hold in full are refused (note 67)
                ..DRIVE_VERSION_V10.methods.document.query
            },
            index_uniqueness: DriveDocumentIndexUniquenessMethodVersions {
                validate_uniqueness_of_data: 3, // check every position of a stored unique index (note 50)
                ..DRIVE_VERSION_V10.methods.document.index_uniqueness
            },
            time_range_ttl: DriveDocumentTimeRangeTtlMethodVersions {
                insert_time_range_ttl_windows_tree: Some(0), // the queue of windows (note 58)
                add_time_range_ttl_write_operations: Some(0), // a write prepays the removal of the trees it creates and queues the windows it creates (note 58)
                drain_due_time_range_windows: Some(0), // expired windows are removed after a block's state transitions (note 58)
            },
            update: DriveDocumentUpdateMethodVersions {
                update_document_for_contract_operations: 3, // changed in v11: a changed document's indexes over windows that expire see each other's operations (note 58)
                ..DRIVE_VERSION_V10.methods.document.update
            },
            ..DRIVE_VERSION_V10.methods.document
        },
        identity: DriveIdentityMethodVersions {
            keys: DriveIdentityKeysMethodVersions {
                fetch: DriveIdentityKeysFetchMethodVersions {
                    fetch_withdrawal_destination_key: 1, // changed in v11: choose the highest enabled TRANSFER id from the complete set
                    ..DRIVE_VERSION_V10.methods.identity.keys.fetch
                },
                insert: DriveIdentityKeysInsertMethodVersions {
                    create_key_tree_with_keys: 1, // changed in v11: a masternode identity is created with its owner and payout keys listed under their hashes (protocol v16 note 53)
                    ..DRIVE_VERSION_V10.methods.identity.keys.insert
                },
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
            update: DriveIdentityUpdateMethodVersions {
                remove_from_identity_balance: 1, // changed in v11: an estimate of removing nothing is that of removing one credit (protocol v16 note 60)
                ..DRIVE_VERSION_V10.methods.identity.update
            },
            ..DRIVE_VERSION_V10.methods.identity
        },
        state_transitions: DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6, // changed: a replace and a price update written in the document owner's name
        ..DRIVE_VERSION_V10.methods
    },
    ..DRIVE_VERSION_V10
};
