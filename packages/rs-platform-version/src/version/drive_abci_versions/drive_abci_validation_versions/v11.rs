use super::v10::DRIVE_ABCI_VALIDATION_VERSIONS_V10;
use super::{
    DriveAbciDocumentsStateTransitionValidationVersions,
    DriveAbciStateTransitionCommonValidationVersions, DriveAbciStateTransitionValidationVersion,
    DriveAbciStateTransitionValidationVersions, DriveAbciValidationDataTriggerAndBindingVersions,
    DriveAbciValidationDataTriggerVersions, DriveAbciValidationVersions,
};

/// Drive ABCI validation versions 11, introduced in protocol v15. Differs from v10 in:
///
/// - the identity update `advanced_structure`, 1 rather than 0: an identity update whose added
///   key's proof of possession does not verify (a key whose public key data does not decode fails
///   it too) is refused without a fee and without using the identity's nonce, instead of being
///   charged. The identity's signature does not cover the proofs of possession of the keys it
///   adds. A revision mismatch is still charged.
/// - the identity create `basic_structure`, 1 rather than 0, and `advanced_structure`, 2 rather
///   than 1: the check that the identity id is the one the asset lock's outpoint derives moves
///   from advanced structure to basic structure, as it reads only the transition. A wrong
///   identity id is still refused without a fee, but before the asset lock proof is verified,
///   so a transition with a wrong identity id and an asset lock that is spent or whose proof
///   does not verify is refused for its identity id. An asset lock proof whose structure is
///   invalid is still refused first, for its structure. Advanced structure 2 still charges the
///   double SHA-256 of deriving the identity id, so every identity create costs what it did.
/// - `create_domain_data_trigger` 2, which keeps only the parent domain checks of a DPNS domain
///   create: the DPNS contract v3 (`SYSTEM_DATA_CONTRACT_VERSIONS_V4`) checks the normalized
///   names, the preorder and the identity record with schema keywords.
/// - the data trigger `bindings` 3: v2 without the DashPay bindings, the contact request create
///   and the profile create and replace triggers, as the DashPay contract v3
///   (`SYSTEM_DATA_CONTRACT_VERSIONS_V4`) declares their checks as schema keywords; and with a
///   refusal of a document transition's replace or delete of a token market contract order
///   (`ask` and `bid`), as only the token marketplace transitions write them. That contract
///   exists from protocol version 16, so nothing matches these bindings before it. Bindings 3
///   also bind the delete of a DPNS `domain` to `delete_domain_data_trigger` (`Some(0)`, `None`
///   in every earlier table), where v2 rejected it: the DPNS contract v3 lets a name's owner
///   delete it, and the trigger refuses the delete of a contested name alone, which can only be
///   tombstoned.
/// - the batch `advanced_structure` 2: v1, then the structure checks of token actions protocol
///   v15 introduces, which read only the contract the action carries and so run in check_tx too.
///   A `TokenConfigUpdate` can make a token tradeable only if it is transferable. A document
///   whose byte array the document serializer cannot read (`validate_document` 2) is refused
///   unpaid, where every other advanced structure failure bumps the signer's nonce.
/// - the masternode vote `transform_into_action`, 1 rather than 0: a vote on a yes/no poll looks up
///   the masternode's previous answer on that poll.
/// - the masternode vote `state`, 2 rather than 1: a vote on a contest its end left open
///   (`check_for_ended_vote_polls` 2), which the end date `VOTE_POLLS_LEFT_OPEN_END_DATE` lists,
///   is refused as a vote on a finished contest is, so no vote on it is cast or changed after
///   its end.
/// - the contract update `transform_into_action` 1: v0, then in check_tx and recheck, which run no
///   state validation, the updated contract is held to the compiled size cap with its time fields
///   at their widest, a bound on what a block measures once it restores the stored contract's
///   creation fields. It reads no state, so it covers an update to a contract created earlier in
///   the same block too. Mempool admission only: a block runs v0's state validation.
/// - document create `structure_validation` 2: v1, then a create of the decision proposals
///   contract's `proposal` (protocol version 15) must state exactly the decision proposal fund
///   under the proposal's name, its rule must make a yes/no poll within the system limits, and
///   it must end one to four weeks after the block. The create conversion 1 opens and funds its
///   poll.
/// - document create `state_validation` 3: v2, then a create outside a contest, of a type whose
///   contest reads more than its index values (`fieldMatches` on a property outside the index,
///   which registration refuses from protocol version 15), is refused
///   (`DuplicateUniqueIndexError`) while a contest for the same index values is live: the
///   document would take the unique index entry the contest awards. Only such a type pays the
///   lookup, so a DPNS domain create costs what it did.
/// - `document_reference_validation` 1: v0, but the `refersTo` lookup of a reference declaring
///   `consume` keeps the commitment it finds in the `ConsumedDocument`, so the create conversion 1
///   deletes the commitment from it without reading it again, and a create that opens or joins
///   a contest reads no competitors of a `chooseFirst` the contest decides: the contest is
///   decided by its index values, `validWhen` (as the `findBy` function) reads exactly those
///   values' properties, `by` is `$createdAtBlockHeight` ascending alone, and the reference
///   declares `minimumAgeBlocks`, which the writer's own commitment must still meet. A
///   descending or longer `by`, or no `minimumAgeBlocks`, keeps the scan. Every other lookup
///   reads as v0's does.
/// - `choose_first_reservation` 1: v0, and for each competitor the `chooseFirst` scan may read,
///   the double SHA-256 of the create's `validWhen` preimage, which `document_reference_validation`
///   1 bills in full for every competitor it hashes. Mempool admission only.
/// - the contract user moderation `transform_into_action`, 1 rather than 0: a moderator's
///   document field change reads the stored document with its stored element's storage flags
///   (`query_documents_with_flags`), and the action carries the owner they name, so that the
///   change is written in that identity's name and the document's storage stays with whoever
///   holds it. v0 writes the change in the name of the document's owner, which from protocol
///   version 15 would hand a document a gas sponsor paid for over to its owner at the
///   moderator's cost. A change writing a byte array the document serializer cannot read
///   (`validate_document` 2) is refused unpaid, where every other refusal bumps the moderator's
///   contract nonce. Every other moderation action transforms as v0's does. The state
///   validation, which is the transformation, runs the same generation.
///
/// - the `PrivateDocumentCreateFromShieldedPool` (type 29) `basic_structure`, `Some(0)` rather
///   than `None`: the transition, new at protocol version 15, has its entries, value balance,
///   proof and anchor checked.
/// - `validate_state_transition_identity_signed`, 2 rather than 1: v1, then a signing key that
///   carries a budget or an expiry is refused, unpaid, on a `DataContractCreate` and on a
///   `DataContractUpdate` (`PublicKeyWithLimitsCannotSignDataContractTransitionError`, 20018): a
///   data contract commits its owner beyond the transition that sets it up or changes it.
///
/// - document delete `structure_validation` 2 admits a deletable keep-history type;
///   `document_erase_transition_structure_validation` and
///   `document_erase_transition_state_validation` are `Some(0)`: an erase must name an
///   erasable type and a deleted document, with its owner's authorization to begin.
///   `document_erase_transition_refund_recipient_reservation` is `Some(0)`: check tx reserves,
///   for each erase of a batch whose state it does not validate, the refund work erase state
///   validation bills in the block.
///
/// - document create `state_validation` 3 and document replace `state_validation` 2 (1 before)
///   hold a write to the total its type keeps of its summed property (`documentsSummable` or
///   `documentsAverageable`): a create outside a contest, or a replace raising the property,
///   that would take the total past the most the type's sums hold is refused
///   (`DocumentSumOverflowError`, 40154).
/// - `validate_shielded_proof` 2: v1, except that the token bundle of
///   `TokenShieldedTransferWithShieldedFee`, `TokenUnshieldWithShieldedFee` and
///   `TokenPurchaseFromShieldedPool` is verified over its kind's preimage followed by the fee
///   bundle's Orchard commitment (`dpp.methods.token_pool_paid_fee_binding`), the fee bundle being
///   rebuilt first.
/// - contract create `basic_structure` 3: v2, then every object of the contract's document
///   schemas and `$defs` must list its members at consecutive integer positions in map order,
///   and every `$ref` must point into `$defs` at a schema whose objects do
///   (`InvalidContractStructure`), so the order its members are stored in, the map's, is their
///   position order (v15 note 49).
/// - contract create `transform_into_action` 1 runs `transform_into_action` 0, and `state` 2
///   runs `state` 1; each then requires the parsed contract to have `required` lists a document
///   can meet, each member of a type required exactly when a list names it
///   (`DataContract::validate_gained_requirements`, `DataContractInvalidRequiredFieldsUpdateError`,
///   paid). check_tx builds a create's action in `transform_into_action`, a block in state
///   validation, where the check follows the billed reads of the state, so a block charges a
///   refused contract for them and reports a state refusal first (v15 note 49).
///
/// v10 remains unchanged for `PROTOCOL_VERSION_14` chain replay.
pub const DRIVE_ABCI_VALIDATION_VERSIONS_V11: DriveAbciValidationVersions =
    DriveAbciValidationVersions {
        state_transitions: DriveAbciStateTransitionValidationVersions {
            common_validation_methods: DriveAbciStateTransitionCommonValidationVersions {
                validate_state_transition_identity_signed: 2, // a key with a budget or an expiry signs no contract create or update
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V10
                    .state_transitions
                    .common_validation_methods
            },
            identity_create_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(1), // the identity id is checked before the asset lock proof is verified
                advanced_structure: Some(2), // v1 without the identity id check, which basic structure now makes
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V10
                    .state_transitions
                    .identity_create_state_transition
            },
            identity_update_state_transition: DriveAbciStateTransitionValidationVersion {
                advanced_structure: Some(1), // added key proof of possession failures are refused unpaid
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V10
                    .state_transitions
                    .identity_update_state_transition
            },
            masternode_vote_state_transition: DriveAbciStateTransitionValidationVersion {
                transform_into_action: 1, // a vote on a yes/no poll looks up the masternode's previous answer
                state: 2,                 // refuses a vote on a contest its end left open
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V10
                    .state_transitions
                    .masternode_vote_state_transition
            },
            contract_user_moderation_state_transition: DriveAbciStateTransitionValidationVersion {
                transform_into_action: 1, // a moderator's field change reads who holds the document's storage; a restore is held to the total its type keeps of its summed property
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V10
                    .state_transitions
                    .contract_user_moderation_state_transition
            },
            contract_create_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(3), // every object of a new contract lists its members at consecutive positions
                state: 2, // a block holds the contract to required lists a document can meet
                transform_into_action: 1, // check_tx holds the contract to required lists a document can meet
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V10
                    .state_transitions
                    .contract_create_state_transition
            },
            contract_update_state_transition: DriveAbciStateTransitionValidationVersion {
                transform_into_action: 1, // check_tx holds the update to the compiled size cap
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V10
                    .state_transitions
                    .contract_update_state_transition
            },
            batch_state_transition: DriveAbciDocumentsStateTransitionValidationVersions {
                document_delete_transition_structure_validation: 2, // a keep-history type may be deleted when its deletion flag permits it
                document_delete_transition_state_validation: 1, // the upstream owner, nonce and constraint checks also cover a history delete
                document_erase_transition_structure_validation: Some(0), // an erase requires a permanent erasable history type
                document_erase_transition_state_validation: Some(0), // a deleted document needs owner authorization to start erasure
                document_erase_transition_refund_recipient_reservation: Some(0), // check tx reserves the refund work an erase is billed for
                advanced_structure: 2, // a tradeable token must be transferable, checked in check_tx too
                document_reference_validation: 1, // a consumed commitment keeps what its lookup read; a create its contest decides reads no chooseFirst competitors
                choose_first_reservation: 1, // also each competitor's validWhen hash, which document_reference_validation 1 bills in full
                reference_lookup_reservation: 0,
                permission_reservation: None,
                contract_code_gate: None,
                document_create_transition_structure_validation: 2, // a decision proposal states its fund, a rule within the limits and an end date one to four weeks away; the poll a contested create names is compared with the expected one by what names the index
                document_create_transition_state_validation: 3, // a non-contested create cannot take the values of a live contest its index values do not decide, nor raise the total its type keeps of its summed property past what the type's sums hold
                document_replace_transition_state_validation: 2, // a replace cannot raise the total its type keeps of its summed property past what the type's sums hold
                data_triggers: DriveAbciValidationDataTriggerAndBindingVersions {
                    bindings: 3, // no DashPay bindings (DashPay v3 declares their checks); the DPNS domain delete runs delete_domain_data_trigger, which refuses a contested name alone; also lists the token market order rejects, unreachable before that contract exists (protocol version 18)
                    triggers: DriveAbciValidationDataTriggerVersions {
                        create_domain_data_trigger: 2,
                        delete_domain_data_trigger: Some(0),
                        ..DRIVE_ABCI_VALIDATION_VERSIONS_V10
                            .state_transitions
                            .batch_state_transition
                            .data_triggers
                            .triggers
                    },
                },
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V10
                    .state_transitions
                    .batch_state_transition
            },
            private_document_create_from_shielded_pool_state_transition:
                DriveAbciStateTransitionValidationVersion {
                    basic_structure: Some(0), // a private document create (new in v15) has a basic structure
                    ..DRIVE_ABCI_VALIDATION_VERSIONS_V10
                        .state_transitions
                        .private_document_create_from_shielded_pool_state_transition
                },
            ..DRIVE_ABCI_VALIDATION_VERSIONS_V10.state_transitions
        },
        validate_shielded_proof: 2, // the token bundle of a token pool transition paid from the credit pool binds its fee bundle
        ..DRIVE_ABCI_VALIDATION_VERSIONS_V10
    };
