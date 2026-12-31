use super::v11::DRIVE_ABCI_VALIDATION_VERSIONS_V11;
use super::{
    DriveAbciDocumentsStateTransitionValidationVersions,
    DriveAbciStateTransitionCommonValidationVersions, DriveAbciStateTransitionValidationVersion,
    DriveAbciStateTransitionValidationVersions, DriveAbciValidationConstants,
    DriveAbciValidationVersions,
};

/// Drive ABCI validation versions 12, introduced in protocol version 16 with the emergency
/// switches. Differs from v11 in:
///
/// - Identity credit withdrawal `transform_into_action` 2 charges for resolving the
///   destination, including on refusal. Only a valid withdrawal pays for signing.
/// - Address credit withdrawal `transform_into_action`, 2 rather than 1: a withdrawal that goes
///   on pays for the quorum's threshold signature on its asset unlock transaction
///   (`fee_version.processing.perform_network_threshold_signing`), as an identity withdrawal
///   does. A shielded withdrawal pays the same number inside its flat fee
///   (`compute_shielded_withdrawal_fee` 1, `DPP_METHOD_VERSIONS_V5`).
/// - The processor and CheckTx event builder separate authorization from execution.
///   The identity, asset lock, address, added key and shielded bundle checks therefore
///   consume authorization from the same source for legacy and split transactions.
/// - `validate_emergency_switches`, `Some(0)` rather than `None`: a state transition that a
///   paused or switched-off emergency switch gates is refused without a fee, in check tx and
///   in a block.
/// - `validate_large_withdrawal_total_credits`, `Some(0)` rather than `None`: an identity, an
///   address or a shielded withdrawal that reserves more than the floor of the Core-anchored
///   limit (`core_credit_pool_unlock_limit_floor`) is refused without a fee, in check tx and in
///   a block, while Platform holds fewer total credits than
///   `large_withdrawal_min_total_credits`.
/// - the masternode vote `transform_into_action`, 2 rather than 1: an evonode's flip of an
///   emergency switch is transformed, and held to the rules of a flip (the voter is an evonode
///   that is not banned, the switch exists and is not off, the flip changes, the change limit
///   is not passed, and a flip is not withdrawn during a pause). A vote of either other kind
///   transforms through version 1, unchanged.
/// - the identity update `state`, 2 rather than 1: an added key of a type that is not unique
///   (a hash key, an ML_KEM_768, an ML_KEM_1024 or an ML_KEM_768_ECDH_P384 key) whose data
///   the identity already holds under another key id is refused with a fee
///   (`DuplicatedIdentityPublicKeyStateError`, 40206). Drive lists an identity once under such
///   a key's hash and cannot write it twice.
/// - `validate_address_witnesses`, 2 rather than 0: a witness of a `P2pqkh` address that leaves
///   the public key out is verified with the key stored for the address, which is read before
///   the witnesses are verified. One for an address with no stored key, or naming another key
///   type than the stored key's, is refused without a fee, as a witness that does not verify
///   is. The signature schemes of `P2pqkh` witnesses are charged at their own verification
///   fees, the hashing of a carried public key by its SHA-256 blocks, and each stored key
///   read at `fetch_address_public_key_processing_cost`.
/// - `shielded_unshield_address_storage_bytes`, 246 rather than 222: the flat allowance of an
///   `Unshield` for the balance it writes covers a new `P2pqkh` address, whose key is 33
///   bytes where the earlier address types have 21.
/// - `sha256_block_count`, 1 rather than 0: a hash is charged for the whole SHA-256 blocks of
///   its full length, where version 0 narrowed the length to 16 bits first. The count is the
///   same for every length up to 65,535 bytes. Past it version 0 counted a fraction of the
///   blocks, or none: a transition is held within 16 bits, but a stored document a moderator's
///   deletion or restore hashes is not.
/// - `validate_state_transition_identity_signed`, 3 rather than 2: generation 2's fetch, key
///   checks, refusals and charges, with the signature verified through the authorization
///   argument, which is the transition itself in the legacy form. It also charges for hashing
///   the bytes the signature is checked over, as a double SHA-256 of their whole blocks
///   (`sha256_block_count`): the signable bytes of a transition in the legacy form, the whole
///   transaction of one in the split form. A refusal of the check stays without a fee.
/// - `data_contract_reference_validation`, 1 rather than 0: contract create and update also
///   check the leaves of the contract's shared roles (`config.roles`) against state, as they
///   check the `refersTo` declarations of its document types. For local and foreign
///   references the unique index must cover every `findBy` key, each a stored value.
/// - the batch `revision`, 1 rather than 0: check the item cap before reading any nonces
///   and validate each contract nonce against the window accepted by the Drive merge.
/// - the batch `document_reference_validation`, 2 rather than 1: a document write is checked
///   against a reference reading `$actorId` with the identity signing it, which generation 1
///   is not handed: a `findBy` source, a function param, a `where` equality on the writer and a
///   `notEqual` or `contains` bound naming the actor read it, while every place naming
///   `$ownerId` reads the owner as generation 1 reads the writer. The references of one write
///   read at most `max_referenced_contracts_per_document` different contracts. It also bills the elements
///   of a list an `inList` reference or role leaf collects, `where_list_credits_per_element`
///   each, once per list for a write's references and once for a decision's role leaves,
///   before the value is checked, which generation 1 does not. A role leaf finding a document
///   past its `ttl` does not hold, whether or not the block-end cleanup has removed it.
///   A lookup no index can serve finds no document (note 49). A contract that references name
///   is fetched and billed once per write, and the write's own contract never.
/// - the batch `transform_into_action`, 3 rather than 2: each document transition is transformed
///   by the per-document generation 1. On a document type with `permissions` a replace is not
///   held to the stored owner: it is written in the stored owner's name, carries who holds the
///   document's storage and what the permission decision reads, and is refused before any
///   read when no rule could permit it; a create carries its change set; a delete no rule
///   could permit whoever owns the document is refused before any read; a delete carries the
///   bar contract moderation let it through under; a transfer and a price update are not held
///   to the stored owner, a price update carries who holds the document's storage,
///   and a transfer, a price update and a purchase no rule could permit are refused before
///   any read and carry the stored document. On an `indexOnly` type a replace, a transfer, a
///   price update and a purchase are refused without reading a document, since the type stores
///   none (note 59). Every replace names its stored owner. Everything else is transformed as
///   before.
///   For a key bound to a contract group it also reads the group memberships of the contract
///   issuing a token of another contract that a document action's cost is paid in.
/// - the batch `advanced_structure`, 3 rather than 2: a batch paying a document action's token
///   cost out of the signer's balance in another contract's token is refused, with a fee, unless
///   its signing key could transfer that token: the key is `CRITICAL`, and the token lies
///   inside its contract bounds. Before it checks any document, it charges the batch for
///   matching the texts of its creates, replaces and indexOnly deletes against the patterns of
///   their document types (`DataContract::document_pattern_match_fee`), and refuses, with a
///   fee and before it is matched, a document that would take the batch past
///   `max_state_transition_pattern_match_fee`.
///   It then charges the batch for the list elements the `contains` conditions of the rules
///   judging its document actions may look through
///   (`DocumentTypeV0Methods::property_constraint_list_reads`), before any is judged.
/// - the batch `contract_moderation_gate`, `Some(1)` rather than `Some(0)`: a barred signer's
///   deletion on a document type with permissions carries the bar on.
/// - the batch create structure validation, 3 rather than 2: a create on a document type with
///   permissions that no rule could permit is refused before its state is read.
/// - the batch replace structure validation, 1 rather than 0: its rules and `distinctFrom`
///   read the stored owner as `$ownerId`.
/// - the batch create, replace and delete state validations, 4, 3 and 2 rather than 3, 2 and 1,
///   and the erase state validation, `Some(1)` rather than `Some(0)`: on a document type with
///   permissions the type's rules decide the action first, reading roles and totals billed
///   to the transition, a delete and a first erase whoever owns the document; a permitted
///   replace keeps the document's listing unless the signer may reprice it.
/// - the batch `permission_reservation`, `Some(0)` rather than `None`: check tx reserves, for a
///   document action on a type with permissions whose state it does not validate, an
///   allowance for each role leaf and total the decision may read, and, for each other
///   contract a leaf reads, the fetch of a stored contract of the most it can take, as Drive
///   estimates it without reading state.
/// - the batch transfer, price update and purchase state validations, 1 rather than 0: on a
///   document type with permissions the type's rules decide the action first, as they decide
///   a replace. The price update reads its own slot, which every earlier table sets to 0 as
///   it sets the transfer's.
///   On every document type the transfer's also refuses a recipient that is no identity.
/// - the batch `token_claim_to_pool_transition_structure_validation`, 1 rather than 0:
///   a version 1 claim signs an amount in `1..=i64::MAX`. Version 0 keeps its structure checks.
/// - the contract update `basic_structure`, `Some(3)` rather than `Some(2)`: the token rules a
///   stored token may not meet are left to the state validation, which holds only the tokens
///   the update adds to them (`DataContract::validate_added_tokens`).
/// - the batch `token_config_update_transition_structure_validation`, 1 rather than 0: names
///   and decimals a change sets follow the rules of a new token's, and a change of the
///   recipient of new tokens, or of whether a minter may choose one, leaves the token a
///   possible recipient.
/// - `validate_identity_public_keys_limits`, `Some(1)` rather than `Some(0)`: a temporary
///   classical key, an ECDSA_P384 key that may be added only because it has an expiry, is
///   refused when that expiry is more than
///   `max_temporary_classical_key_lifetime_ms` after the time of the block that adds it.
/// - the identity key limits update state validation and transformation, 1 rather than 0: a
///   temporary classical key, as it will be stored after the update, must have a total budget
///   of at most `max_temporary_classical_key_budget` and expire at most
///   `max_temporary_classical_key_lifetime_ms` after the time of its block.
/// - `validate_minimum_shielded_fee` 1 includes archive storage. The
///   `transform_into_action` generations for `unshield` 1, `identity_top_up_from_shielded_pool` 1,
///   `shielded_withdrawal` 2 and `shield_from_asset_lock` 3 reserve the same charge.
///   `identity_create_from_shielded_pool.state` 2 adds it before capping the fallback penalty.
///   DPP's `validate_withdrawal_structure` 2 leaves the net bounds to the fee gate when enabled.
/// - the private document create from shielded pool `transform_into_action`, 1 rather than 0:
///   an append to a private type that declares `creationRestrictionMode` 2 (nobody creates,
///   which a private type may declare from this protocol version) is refused without a fee.
/// - fee shares: the contract create `basic_structure`, 4 rather than 3, and the
///   contract update `basic_structure` 3 hold a contract's fee shares declaration
///   (`config.feeShares`) to its pure-data rules (`ContractFeeShares::validate`), without a
///   fee. The contract create `state`, 3 rather than 2, and the contract update `state`, 2
///   rather than 1, refuse with a fee a declaration naming an identity that does not exist
///   (`ContractFeeShareIdentityNotFoundError`, 41125): the create for every allocation, the
///   update only when it adds the declaration. For a contract declaring no fee shares each
///   does what the generation before it does.
/// * **The claim of a fee share holding**: the contract fee claim `state` and
///   `transform_into_action`, 1 rather than 0, pay the signer of a claim of the owner pot of a
///   contract that declares fee shares what its own holding is owed, and nobody else: a signer
///   without a holding is refused as not allowed (41113) and one owed nothing as having
///   nothing to claim (41112), each with a fee. No amount is refused for its size: what was
///   paid out and the index count the pot's whole life in 128 bits, and a sum that does not
///   fit is corrupted state, an internal error. The once-per-epoch rule does not apply and
///   the pot's last claim is neither read nor written. The moderators pot,
///   and the owner pot of a contract without fee shares, are claimed as in generation 0, with
///   the same reads billed.
/// * **The transfer of fee shares**: the batch
///   `share_transfer_transition_structure_validation` and
///   `share_transfer_transition_state_validation`, `Some(0)` rather than `None`, judge a
///   `share` item of a batch: its pure-data rules without a fee, and with a fee, while its
///   action is built, that the contract declares fee shares, that the signer holds the shares,
///   that the contract's lock has passed, that the release rule of the signer's original
///   allocation frees them and that the recipient is an identity. It also reads the signer's
///   offer of shares for sale, which the transfer lowers to the shares it leaves the signer
///   with. A batch carrying a `share` item is refused as not active when it is decoded on
///   every protocol version up to 15, so only a network at 16 or later reaches either.
/// * **The sale of fee shares**: the batch
///   `share_set_price_transition_structure_validation`,
///   `share_set_price_transition_state_validation`,
///   `share_purchase_transition_structure_validation` and
///   `share_purchase_transition_state_validation`, `Some(0)` rather than `None`, judge the two
///   other `share` items of a batch. `setPrice` offers some of the signer's shares for sale at
///   a price in credits a share, or withdraws its offer: without a fee, 1 to
///   `max_contract_fee_shares` shares at 1 credit or more each, costing as a whole no more
///   credits than there are; with a fee, that the contract declares fee shares, that its lock
///   has passed and that the signer's free shares cover the offer, and for a withdrawal only
///   that there is an offer. `purchase` buys from another identity's offer: without a fee, 1
///   to `max_contract_fee_shares` shares, not from the signer, for an agreed total between 1
///   credit a share and the most credits there are; with a fee, that the seller has an offer,
///   that it covers the shares, that they cost no more at the seller's price than the buyer
///   agreed to, that the contract's lock has passed and that the seller's free shares cover
///   them. Refused as not active with every other `share` item on protocol versions up to
///   15.
pub const DRIVE_ABCI_VALIDATION_VERSIONS_V12: DriveAbciValidationVersions =
    DriveAbciValidationVersions {
        process_state_transition: 1,
        state_transition_to_execution_event_for_check_tx: 1,
        validate_shielded_proof: 3,
        validate_minimum_shielded_fee: 1,
        state_transitions: DriveAbciStateTransitionValidationVersions {
            identity_credit_withdrawal_state_transition:
                DriveAbciStateTransitionValidationVersion {
                    transform_into_action: 2, // changed: charge the TRANSFER key read even on refusal
                    ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                        .state_transitions
                        .identity_credit_withdrawal_state_transition
                },
            address_credit_withdrawal: DriveAbciStateTransitionValidationVersion {
                transform_into_action: 2, // changed: a valid withdrawal pays for the quorum's signature
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                    .state_transitions
                    .address_credit_withdrawal
            },
            identity_create_state_transition: DriveAbciStateTransitionValidationVersion {
                advanced_structure: Some(3),
                transform_into_action: 1,
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                    .state_transitions
                    .identity_create_state_transition
            },
            identity_top_up_state_transition: DriveAbciStateTransitionValidationVersion {
                transform_into_action: 1,
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                    .state_transitions
                    .identity_top_up_state_transition
            },
            address_funds_from_asset_lock: DriveAbciStateTransitionValidationVersion {
                transform_into_action: 1,
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                    .state_transitions
                    .address_funds_from_asset_lock
            },
            identity_create_from_addresses_state_transition:
                DriveAbciStateTransitionValidationVersion {
                    advanced_structure: Some(2),
                    ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                        .state_transitions
                        .identity_create_from_addresses_state_transition
                },
            shield_from_identity_state_transition: DriveAbciStateTransitionValidationVersion {
                transform_into_action: 1,
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                    .state_transitions
                    .shield_from_identity_state_transition
            },
            unshield_state_transition: DriveAbciStateTransitionValidationVersion {
                transform_into_action: 1,
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                    .state_transitions
                    .unshield_state_transition
            },
            identity_top_up_from_shielded_pool_state_transition:
                DriveAbciStateTransitionValidationVersion {
                    transform_into_action: 1,
                    ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                        .state_transitions
                        .identity_top_up_from_shielded_pool_state_transition
                },
            private_document_create_from_shielded_pool_state_transition:
                DriveAbciStateTransitionValidationVersion {
                    transform_into_action: 1, // refuses an append to a private type closed to new entries
                    ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                        .state_transitions
                        .private_document_create_from_shielded_pool_state_transition
                },
            shielded_withdrawal_state_transition: DriveAbciStateTransitionValidationVersion {
                transform_into_action: 2,
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                    .state_transitions
                    .shielded_withdrawal_state_transition
            },
            shield_from_asset_lock_state_transition: DriveAbciStateTransitionValidationVersion {
                transform_into_action: 3,
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                    .state_transitions
                    .shield_from_asset_lock_state_transition
            },
            identity_create_from_shielded_pool_state_transition:
                DriveAbciStateTransitionValidationVersion {
                    state: 2,
                    ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                        .state_transitions
                        .identity_create_from_shielded_pool_state_transition
                },
            common_validation_methods: DriveAbciStateTransitionCommonValidationVersions {
                validate_identity_public_keys_limits: Some(1), // a temporary classical key expires at most 14 days after the block that adds it
                validate_state_transition_identity_signed: 3, // charges the hash of the signed bytes
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                    .state_transitions
                    .common_validation_methods
            },
            identity_update_state_transition: DriveAbciStateTransitionValidationVersion {
                advanced_structure: Some(2),
                state: 2,
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                    .state_transitions
                    .identity_update_state_transition
            },
            identity_key_limits_update_state_transition:
                DriveAbciStateTransitionValidationVersion {
                    state: 1,                 // holds a temporary classical key to its bounds
                    transform_into_action: 1, // the same: the state validation is the transformation
                    ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                        .state_transitions
                        .identity_key_limits_update_state_transition
                },
            masternode_vote_state_transition: DriveAbciStateTransitionValidationVersion {
                transform_into_action: 2,
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                    .state_transitions
                    .masternode_vote_state_transition
            },
            contract_create_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(4), // holds a fee shares declaration to its pure-data rules
                state: 3,                 // every identity a fee shares declaration names exists
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                    .state_transitions
                    .contract_create_state_transition
            },
            contract_update_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(3), // the state validation checks the tokens an update adds; holds a fee shares declaration to its pure-data rules
                state: 2, // every identity the fee shares declaration an update adds names exists
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                    .state_transitions
                    .contract_update_state_transition
            },
            batch_state_transition: DriveAbciDocumentsStateTransitionValidationVersions {
                basic_structure: 1,
                state: 1,
                token_shield_transition_state_validation: 1,
                token_unshield_transition_state_validation: 1,
                token_shielded_transfer_transition_state_validation: 1,
                token_mint_to_pool_transition_state_validation: 1,
                token_burn_from_pool_transition_state_validation: 1,
                token_claim_to_pool_transition_state_validation: 1,
                token_direct_purchase_to_pool_transition_state_validation: 1,
                identity_minimum_balance_pre_check: 2, // multi-item refusals are funded by the signer
                revision: 1, // check the count before reading contract nonces
                token_claim_to_pool_transition_structure_validation: 1, // bounds the signed amount of a version 1 claim
                token_config_update_transition_structure_validation: 1, // a change follows the rule of a new token it touches
                document_reference_validation: 2, // a reference reading `$actorId` reads the signer
                advanced_structure: 3, // a cost in another contract's token is signed for like a transfer of it; a batch pays for matching its documents' texts against patterns, up to a limit, and for the list elements the rules judging its documents look through
                transform_into_action: 3, // the per-document generation 1 on types with permissions and indexOnly types
                contract_moderation_gate: Some(1), // a barred deletion on a permission type carries the bar
                document_create_transition_structure_validation: 3, // the read-free create refusal
                document_replace_transition_structure_validation: 1, // the stored owner as `$ownerId`
                document_create_transition_state_validation: 4,      // permissions decide a create
                document_replace_transition_state_validation: 3,     // permissions decide a replace
                document_delete_transition_state_validation: 2,      // permissions decide a delete
                document_erase_transition_state_validation: Some(1), // permissions decide a first erase
                document_transfer_transition_state_validation: 1, // permissions decide a transfer, and its recipient is an identity
                document_update_price_transition_state_validation: 1, // permissions decide a price update
                document_purchase_transition_state_validation: 1, // permissions decide a purchase
                permission_reservation: Some(0), // check tx reserves the permission reads
                share_transfer_transition_structure_validation: Some(0), // the pure-data rules of a transfer of fee shares
                share_transfer_transition_state_validation: Some(0), // its state rules and the reads they make, the sender's offer among them
                share_set_price_transition_structure_validation: Some(0), // the pure-data rules of an offer of fee shares for sale
                share_set_price_transition_state_validation: Some(0), // its state rules and the reads they make
                share_purchase_transition_structure_validation: Some(0), // the pure-data rules of a purchase of fee shares
                share_purchase_transition_state_validation: Some(0), // its state rules and the reads they make
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                    .state_transitions
                    .batch_state_transition
            },
            data_contract_reference_validation: 1, // shared role leaves and findBy index coverage
            contract_fee_claim_state_transition: DriveAbciStateTransitionValidationVersion {
                state: 1, // changed: the owner pot of a contract that declares fee shares pays the signer what its holding is owed
                transform_into_action: 1, // changed: the same, for check tx
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                    .state_transitions
                    .contract_fee_claim_state_transition
            },
            ..DRIVE_ABCI_VALIDATION_VERSIONS_V11.state_transitions
        },
        validate_emergency_switches: Some(0),
        validate_large_withdrawal_total_credits: Some(0),
        validate_address_witnesses: 2,
        event_constants: DriveAbciValidationConstants {
            shielded_unshield_address_storage_bytes: 246,
            ..DRIVE_ABCI_VALIDATION_VERSIONS_V11.event_constants
        },
        sha256_block_count: 1,
        ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
    };
